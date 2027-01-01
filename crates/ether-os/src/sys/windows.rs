//! Windows calls with no safe wrapper: a pipe for one user only, the console,
//! and the free memory.

use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, LocalFree, SetHandleInformation,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Console::{
    CONSOLE_SCREEN_BUFFER_INFO, GetConsoleCP, GetConsoleMode, GetConsoleOutputCP,
    GetConsoleScreenBufferInfo, ReadConsoleW, SetConsoleCP, SetConsoleMode, SetConsoleOutputCP,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Memory that Windows gave with `LocalAlloc`.
struct Local(*mut core::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: only the calls below fill it, with `LocalAlloc` memory.
        unsafe {
            LocalFree(self.0);
        }
    }
}

/// # Safety
/// `sid` is a valid SID.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    let mut s: *mut u16 = std::ptr::null_mut();
    // SAFETY: the caller gives a valid SID; `s` gets a NUL-terminated string.
    unsafe {
        if ConvertSidToStringSidW(sid, &mut s) == 0 {
            return Err(io::Error::last_os_error());
        }
        let _free = Local(s.cast());
        let len = (0..).take_while(|i| *s.add(*i) != 0).count();
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(s, len)))
    }
}

/// What is left of the commit limit, in bytes.
pub fn free_commit() -> Option<u64> {
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `m` lives for the call and says its own size.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(m.ullAvailPageFile)
}

/// A process that this one starts does not get `h` by itself any more.
pub fn keep(h: BorrowedHandle) {
    // SAFETY: the handle is open while it is borrowed, and only a flag of it
    // changes. An error leaves it as it was.
    unsafe {
        SetHandleInformation(h.as_raw_handle() as _, HANDLE_FLAG_INHERIT, 0);
    }
}

/// The SID of the user of this process.
fn user() -> io::Result<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the handle of this process is always valid; `token` is an out
    // value that the `OwnedHandle` then owns.
    let token = unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(token as _)
    };
    // A TOKEN_USER and its SID (68 bytes at most), with the right alignment.
    let mut buf = [0u64; 32];
    let mut len = 0;
    // SAFETY: the buffer has the size that the call is told. After success it
    // starts with a TOKEN_USER whose SID is in the same buffer.
    unsafe {
        let ok = GetTokenInformation(
            token.as_raw_handle() as HANDLE,
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut len,
        );
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        sid_text((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

/// One end of a pipe that belongs to the user of this process, and that only
/// this user can open.
pub fn user_pipe(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let me = user()?;
    let sddl: Vec<u16> = format!("O:{me}D:P(A;;GA;;;{me})\0")
        .encode_utf16()
        .collect();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `sddl` ends with NUL and lives across the call; `sd` gets a
    // descriptor that `Local` frees after the pipe exists. The attributes
    // live across `create`.
    unsafe {
        let ok = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        );
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let _free = Local(sd);
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, (&raw mut attributes).cast())
    }
}

/// The pipe belongs to the user of this process: no other user made it.
pub fn is_of_user(pipe: &impl AsRawHandle) -> io::Result<bool> {
    let mut owner: PSID = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: the handle is open; `owner` points into `sd`, which lives until
    // the end of the block.
    let owner = unsafe {
        let e = GetSecurityInfo(
            pipe.as_raw_handle() as HANDLE,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        if e != 0 {
            return Err(io::Error::from_raw_os_error(e as i32));
        }
        let _free = Local(sd);
        sid_text(owner)?
    };
    Ok(owner == user()?)
}

pub fn mode(h: BorrowedHandle) -> io::Result<u32> {
    let mut m = 0;
    // SAFETY: the handle is open; `m` is an out value.
    match unsafe { GetConsoleMode(h.as_raw_handle() as HANDLE, &mut m) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(m),
    }
}

pub fn set_mode(h: BorrowedHandle, mode: u32) -> io::Result<()> {
    // SAFETY: the handle is open.
    match unsafe { SetConsoleMode(h.as_raw_handle() as HANDLE, mode) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// The code pages of the console: input, output.
pub fn code_pages() -> (u32, u32) {
    // SAFETY: calls with no arguments.
    unsafe { (GetConsoleCP(), GetConsoleOutputCP()) }
}

pub fn set_code_pages((input, output): (u32, u32)) {
    // SAFETY: calls with plain numbers.
    unsafe {
        SetConsoleCP(input);
        SetConsoleOutputCP(output);
    }
}

/// The columns and rows of the window of the console.
pub fn size(output: BorrowedHandle) -> io::Result<(u16, u16)> {
    // SAFETY: zero is a valid value of this plain struct; the handle is open.
    let i = unsafe {
        let mut i: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(output.as_raw_handle() as HANDLE, &mut i) == 0 {
            return Err(io::Error::last_os_error());
        }
        i.srWindow
    };
    let of = |a: i16, b: i16| u16::try_from(b - a + 1).unwrap_or(1);
    Ok((of(i.Left, i.Right), of(i.Top, i.Bottom)))
}

/// Waits for input of the console, in UTF-16.
pub fn read(input: BorrowedHandle, buf: &mut [u16]) -> io::Result<usize> {
    let mut n = 0;
    // SAFETY: the handle is open; the buffer has the size that the call is
    // told.
    let ok = unsafe {
        ReadConsoleW(
            input.as_raw_handle() as HANDLE,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut n,
            std::ptr::null(),
        )
    };
    match ok {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(n as usize),
    }
}

/// The owner and the access list of a pipe, as SDDL.
#[cfg(test)]
pub fn access_of(pipe: &impl AsRawHandle) -> io::Result<String> {
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let mut s: *mut u16 = std::ptr::null_mut();
    // SAFETY: the handle is open; both results are freed by `Local`, and the
    // text ends with NUL.
    unsafe {
        let e = GetSecurityInfo(
            pipe.as_raw_handle() as HANDLE,
            SE_KERNEL_OBJECT,
            what,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        if e != 0 {
            return Err(io::Error::from_raw_os_error(e as i32));
        }
        let _sd = Local(sd);
        let ok = ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            what,
            &mut s,
            std::ptr::null_mut(),
        );
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let _s = Local(s.cast());
        let len = (0..).take_while(|i| *s.add(*i) != 0).count();
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(s, len)))
    }
}
