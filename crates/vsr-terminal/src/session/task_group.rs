//! A task can leave a grandchild holding the PTY open. Keep the leader
//! waitable until signalling the group so that its ID cannot be reused.
use portable_pty::Child;
use rustix::process::{
    getpgid, getsid, kill_process_group, waitid, Pid, Signal, WaitId, WaitIdOptions,
};

#[derive(Clone, Copy)]
pub(super) struct Group(Pid);

impl Group {
    pub(super) fn capture(child: &dyn Child) -> Option<Self> {
        // portable-pty calls setsid before exec. Verify the new session and
        // group directly, never use a changing foreground group from the PTY.
        let pid = Pid::from_raw(i32::try_from(child.process_id()?).ok()?)?;
        (pid != Pid::INIT && getpgid(Some(pid)) == Ok(pid) && getsid(Some(pid)) == Ok(pid))
            .then_some(Self(pid))
    }

    // Called with exclusive ownership of the unreaped child. Returning false
    // skips try_wait: the leader could exit between that call and our poll.
    pub(super) fn before_wait(self, cancel: bool) -> bool {
        let opts = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        loop {
            match waitid(WaitId::Pid(self.0), opts) {
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => return true, // Cannot prove ownership. Never signal the group.
                Ok(None) if !cancel => return false,
                Ok(_) => break,
            }
        }
        if let Err(error) = kill_process_group(self.0, Signal::KILL) {
            if error != rustix::io::Errno::SRCH {
                tracing::warn!(%error, "Cannot stop the managed task's PTY group");
            }
        }
        true
    }
}
