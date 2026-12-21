//! Windows calls with no safe wrapper: the named pipe with its access list
//! and client PID, socket duplication into the app, and waiting on a
//! process that is not our child (a slot service).

use std::io;
use std::net::TcpListener;
use std::os::windows::io::{AsRawHandle, AsRawSocket, FromRawHandle, FromRawSocket, OwnedHandle};

use windows_sys::Win32::Foundation::{
    ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
};
use windows_sys::Win32::Networking::WinSock::{
    FROM_PROTOCOL_INFO, INVALID_SOCKET, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED, WSADATA,
    WSADuplicateSocketW, WSAGetLastError, WSAPROTOCOL_INFOW, WSASocketW, WSAStartup,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A security descriptor from SDDL, freed on drop.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn from_sddl(sddl: &str) -> io::Result<Descriptor> {
        let w = wide(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `w` is a NUL-terminated wide string that lives across the
        // call; `sd` receives a LocalAlloc'd descriptor that Drop frees.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Descriptor(sd))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: the descriptor was allocated by the conversion above.
        unsafe {
            LocalFree(self.0);
        }
    }
}

/// Creates one instance of a named pipe with this access list (SDDL).
/// `first` makes the call fail if the name exists already, so another
/// process cannot hold the name first.
pub fn pipe_create(name: &str, first: bool, sddl: &str) -> io::Result<OwnedHandle> {
    let sd = Descriptor::from_sddl(sddl)?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    let w = wide(name);
    let mut mode = PIPE_ACCESS_DUPLEX;
    if first {
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    // SAFETY: the name and the attributes live across the call; the handle
    // returned is owned by the OwnedHandle below.
    let h = unsafe {
        CreateNamedPipeW(
            w.as_ptr(),
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            &sa,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `h` is a valid handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(h as _) })
}

/// Waits for a client on a pipe instance.
pub fn pipe_connect(h: &OwnedHandle) -> io::Result<()> {
    // SAFETY: the handle is a pipe instance opened for blocking use.
    let ok = unsafe { ConnectNamedPipe(h.as_raw_handle() as HANDLE, std::ptr::null_mut()) };
    if ok == 0 {
        // SAFETY: reads the thread's last error.
        let e = unsafe { GetLastError() };
        if e != ERROR_PIPE_CONNECTED {
            return Err(io::Error::from_raw_os_error(e as i32));
        }
    }
    Ok(())
}

/// The process ID of a pipe's client.
pub fn pipe_client_pid(h: &impl AsRawHandle) -> io::Result<u32> {
    let mut pid = 0u32;
    // SAFETY: the handle is a connected pipe; `pid` is a valid out pointer.
    let ok = unsafe { GetNamedPipeClientProcessId(h.as_raw_handle() as HANDLE, &mut pid) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

/// Waits until an instance of the pipe is free (for a client that found
/// all instances busy). False if none came within the time.
pub fn pipe_wait(name: &str, ms: u32) -> bool {
    let w = wide(name);
    // SAFETY: `w` is NUL-terminated and lives across the call.
    unsafe { WaitNamedPipeW(w.as_ptr(), ms) != 0 }
}

fn wsa_start() -> io::Result<()> {
    // SAFETY: WSAStartup is reference counted; `data` is a valid out value.
    let mut data: WSADATA = unsafe { std::mem::zeroed() };
    let r = unsafe { WSAStartup(0x202, &mut data) };
    if r != 0 {
        return Err(io::Error::from_raw_os_error(r));
    }
    Ok(())
}

/// The protocol info (as bytes) that lets process `pid` open its own copy
/// of a listening socket.
pub fn socket_share(l: &TcpListener, pid: u32) -> io::Result<Vec<u8>> {
    // SAFETY: zeroed is a valid value of this plain C struct.
    let mut info: WSAPROTOCOL_INFOW = unsafe { std::mem::zeroed() };
    // SAFETY: the socket is valid while `l` lives; `info` is a valid out.
    let r = unsafe { WSADuplicateSocketW(l.as_raw_socket() as usize, pid, &mut info) };
    if r != 0 {
        // SAFETY: reads the thread's last socket error.
        return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
    }
    let size = std::mem::size_of::<WSAPROTOCOL_INFOW>();
    // SAFETY: `info` is a plain struct of `size` bytes.
    let bytes = unsafe {
        std::slice::from_raw_parts((&info as *const WSAPROTOCOL_INFOW).cast::<u8>(), size)
    };
    Ok(bytes.to_vec())
}

/// Opens a socket shared by [`socket_share`].
pub fn socket_take(bytes: &[u8]) -> io::Result<TcpListener> {
    if bytes.len() != std::mem::size_of::<WSAPROTOCOL_INFOW>() {
        return Err(io::Error::other(
            "the shared socket info has the wrong size",
        ));
    }
    wsa_start()?;
    // SAFETY: the length is checked; the struct is plain data.
    let info: WSAPROTOCOL_INFOW =
        unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<WSAPROTOCOL_INFOW>()) };
    // SAFETY: `info` is valid for the call; the socket returned is owned by
    // the listener below.
    let s = unsafe {
        WSASocketW(
            FROM_PROTOCOL_INFO,
            FROM_PROTOCOL_INFO,
            FROM_PROTOCOL_INFO,
            &info,
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if s == INVALID_SOCKET {
        // SAFETY: reads the thread's last socket error.
        return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
    }
    // SAFETY: `s` is a valid socket that nothing else owns.
    Ok(unsafe { TcpListener::from_raw_socket(s as _) })
}

/// A process that is not our child, to wait for and to end.
pub struct Process(OwnedHandle);

impl Process {
    pub fn from_handle(h: OwnedHandle) -> Process {
        Process(h)
    }

    /// True if the process has ended.
    pub fn ended(&self) -> bool {
        // SAFETY: a zero wait on a process handle with SYNCHRONIZE access.
        unsafe { WaitForSingleObject(self.0.as_raw_handle() as HANDLE, 0) == WAIT_OBJECT_0 }
    }

    pub fn open(pid: u32) -> io::Result<Process> {
        // SAFETY: OpenProcess returns a new handle or null.
        let h = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                0,
                pid,
            )
        };
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `h` is a valid handle that nothing else owns.
        Ok(Process(unsafe { OwnedHandle::from_raw_handle(h as _) }))
    }

    /// Waits for the process to end; its exit code.
    pub fn wait(&self) -> io::Result<u32> {
        let h = self.0.as_raw_handle() as HANDLE;
        // SAFETY: the handle has SYNCHRONIZE access.
        if unsafe { WaitForSingleObject(h, INFINITE) } != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        let mut code = 0u32;
        // SAFETY: the handle has query access; `code` is a valid out.
        if unsafe { GetExitCodeProcess(h, &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(code)
    }

    pub fn terminate(&self) -> io::Result<()> {
        // SAFETY: the handle has PROCESS_TERMINATE access.
        if unsafe { TerminateProcess(self.0.as_raw_handle() as HANDLE, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn try_clone(&self) -> io::Result<Process> {
        Ok(Process(self.0.try_clone()?))
    }
}
