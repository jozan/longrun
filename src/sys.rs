//! The few system calls std has no safe API for: signals and process groups.
#![allow(unsafe_code, reason = "std can not catch signals or signal a group")]

pub use libc::{SIGHUP, SIGINT, SIGKILL, SIGTERM};

/// Sends `sig` to process group `group`. A group id of 1 or less is refused:
/// `kill(-1)` would reach every process, and `kill(0)` our own group.
/// It keeps `errno` as it was: the signal handler calls it too, and must not
/// change `errno` under the code it interrupts.
pub fn kill_group(group: i32, sig: i32) {
    if group > 1 {
        // SAFETY: __error() only returns the address of this thread's errno.
        let errno = unsafe { libc::__error() };
        // SAFETY: errno points to this thread's errno, valid while it runs.
        let saved = unsafe { *errno };
        // SAFETY: kill() reads no memory of ours. A negative pid names a group.
        unsafe { libc::kill(-group, sig) };
        // SAFETY: as above, errno is this thread's errno.
        unsafe { *errno = saved };
    }
}

/// Sends `sig` to group `group` only if the group still runs. A group id
/// that is free again could later name another group. Returns whether it
/// sent the signal.
pub fn kill_group_if_alive(group: i32, sig: i32) -> bool {
    let alive = group_alive(group);
    if alive {
        kill_group(group, sig);
    }
    alive
}

/// Whether any process is left in group `group`.
pub fn group_alive(group: i32) -> bool {
    if group <= 1 {
        return false;
    }
    // SAFETY: signal 0 only checks that the group exists.
    let r = unsafe { libc::kill(-group, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Calls `handler` on SIGTERM, SIGINT and SIGHUP. The handler must only do
/// what is safe in a signal handler: atomics and `kill_group`.
pub fn on_stop_signals(handler: extern "C" fn(i32)) {
    for sig in [SIGTERM, SIGINT, SIGHUP] {
        // SAFETY: the handler is a plain function that stays valid for the
        // whole run. On macOS, signal() keeps the handler and restarts
        // interrupted system calls.
        unsafe { libc::signal(sig, handler as libc::sighandler_t) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::{CommandExt, ExitStatusExt};

    fn errno() -> Option<i32> {
        std::io::Error::last_os_error().raw_os_error()
    }

    #[test]
    fn kill_if_alive_only_signals_a_group_that_runs() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let group = i32::try_from(child.id()).unwrap();
        assert!(kill_group_if_alive(group, SIGKILL));
        assert_eq!(child.wait().unwrap().signal(), Some(SIGKILL));
        // Gone: nothing is sent.
        assert!(!kill_group_if_alive(group, SIGKILL));
    }

    #[test]
    fn kill_group_keeps_errno() {
        // SAFETY: closing a file descriptor that is not open does nothing,
        // and sets errno to EBADF.
        unsafe { libc::close(-1) };
        assert_eq!(errno(), Some(libc::EBADF));
        // No such group: kill() fails with ESRCH.
        kill_group(i32::MAX, 0);
        assert_eq!(errno(), Some(libc::EBADF));
    }
}
