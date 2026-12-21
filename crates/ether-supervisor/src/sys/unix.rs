//! Unix calls: socket passing (SCM_RIGHTS), the peer of a Unix socket, and
//! the switch to the app's account before exec.

use std::io::{self, IoSlice, IoSliceMut};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;

use nix::sys::socket::{ControlMessage, ControlMessageOwned, MsgFlags, recvmsg, sendmsg};

/// Sends `data` with these descriptors attached.
pub fn send_fds(s: &UnixStream, data: &[u8], fds: &[RawFd]) -> io::Result<()> {
    let iov = [IoSlice::new(data)];
    let cmsg = [ControlMessage::ScmRights(fds)];
    let cmsgs: &[ControlMessage] = if fds.is_empty() { &[] } else { &cmsg };
    let n = sendmsg::<()>(s.as_raw_fd(), &iov, cmsgs, MsgFlags::empty(), None)
        .map_err(io::Error::from)?;
    if n < data.len() {
        // The descriptors went with the first part; the rest is plain.
        use std::io::Write;
        (&*s).write_all(&data[n..])?;
    }
    Ok(())
}

/// Receives bytes and any descriptors that come with them.
pub fn recv_fds(s: &UnixStream, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut iov = [IoSliceMut::new(buf)];
    let mut space = nix::cmsg_space!([RawFd; 16]);
    let msg = recvmsg::<()>(
        s.as_raw_fd(),
        &mut iov,
        Some(&mut space),
        MsgFlags::MSG_CMSG_CLOEXEC_IF_ANY,
    )
    .map_err(io::Error::from)?;
    let mut fds = vec![];
    for c in msg.cmsgs().map_err(io::Error::from)? {
        if let ControlMessageOwned::ScmRights(raw) = c {
            for fd in raw {
                // SAFETY: the kernel gave us these new descriptors; nothing
                // else owns them.
                fds.push(unsafe { OwnedFd::from_raw_fd(fd) });
            }
        }
    }
    Ok((msg.bytes, fds))
}

/// Flags for `recvmsg`: close-on-exec where the OS has it.
trait CloexecIfAny {
    const MSG_CMSG_CLOEXEC_IF_ANY: MsgFlags;
}

impl CloexecIfAny for MsgFlags {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const MSG_CMSG_CLOEXEC_IF_ANY: MsgFlags = MsgFlags::MSG_CMSG_CLOEXEC;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const MSG_CMSG_CLOEXEC_IF_ANY: MsgFlags = MsgFlags::empty();
}

/// The process ID of the peer of a Unix socket.
pub fn peer_pid(s: &UnixStream) -> io::Result<u32> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let c = nix::sys::socket::getsockopt(s, nix::sys::socket::sockopt::PeerCredentials)
            .map_err(io::Error::from)?;
        Ok(c.pid() as u32)
    }
    #[cfg(target_vendor = "apple")]
    {
        let pid = nix::sys::socket::getsockopt(s, nix::sys::socket::sockopt::LocalPeerPid)
            .map_err(io::Error::from)?;
        Ok(pid as u32)
    }
}

/// Makes `cmd` run as `user`, with that user's groups (all of them, so a
/// group such as `kvm` stays).
pub fn run_as(cmd: &mut Command, user: &str) -> io::Result<()> {
    let u = nix::unistd::User::from_name(user)
        .map_err(io::Error::from)?
        .ok_or_else(|| io::Error::other(format!("there is no user {user}")))?;
    #[cfg(target_vendor = "apple")]
    {
        // The app's account has its primary group only.
        cmd.uid(u.uid.as_raw()).gid(u.gid.as_raw());
        Ok(())
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let name = std::ffi::CString::new(user).map_err(io::Error::other)?;
        // The groups are looked up now, before the fork: the closure below
        // only makes system calls.
        let groups = nix::unistd::getgrouplist(&name, u.gid).map_err(io::Error::from)?;
        let (uid, gid) = (u.uid, u.gid);
        // SAFETY: the closure runs between fork and exec and only makes
        // the async-signal-safe calls setgroups, setgid and setuid.
        unsafe {
            cmd.pre_exec(move || {
                nix::unistd::setgroups(&groups).map_err(io::Error::from)?;
                nix::unistd::setgid(gid).map_err(io::Error::from)?;
                nix::unistd::setuid(uid).map_err(io::Error::from)?;
                Ok(())
            });
        }
        Ok(())
    }
}
