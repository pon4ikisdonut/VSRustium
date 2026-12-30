//! Platform boundary for one reviewed process and its descendants. Acquire
//! ownership at spawn, check the leader without releasing its identity, and
//! terminate the owned group before reaping. A bare PID is not sufficient.
use super::{ChildStdout, Runtime, Task};

pub(super) const SUPPORTED: bool = cfg!(any(windows, target_os = "linux", target_os = "macos"));

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(super) use windows::Process;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) use unix::Process;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use super::*;
    use rustix::process::{kill_process_group, waitid, Pid, Signal, WaitId, WaitIdOptions};
    use std::{process::Stdio, sync::Mutex};
    use tokio::{
        process::{Child, Command},
        runtime::Handle,
    };

    pub(in crate::tasks::background) struct Process {
        child: Mutex<Option<Child>>,
        pid: Pid,
        runtime: Handle,
    }

    impl Process {
        pub(in crate::tasks::background) fn start(
            runtime: &Runtime,
            task: &Task,
        ) -> Result<(Self, ChildStdout), String> {
            let _context = runtime.enter();
            let mut child = Command::new(&task.executable)
                .args(&task.args)
                .current_dir(&task.cwd)
                .envs(task.env.iter().map(|(key, value)| (key, value)))
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .stdout(Stdio::piped())
                .process_group(0)
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| format!("Cannot start background task: {e}"))?;
            let pid = child
                .id()
                .and_then(|id| Pid::from_raw(id as i32))
                .filter(|id| *id != Pid::INIT)
                .ok_or("Missing background process group")?;
            let pipe = child.stdout.take().ok_or("Missing background stdout")?;
            Ok((
                Self { child: Mutex::new(Some(child)), pid, runtime: runtime.handle().clone() },
                pipe,
            ))
        }

        fn exited(&self) -> rustix::io::Result<bool> {
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
            loop {
                match waitid(WaitId::Pid(self.pid), options) {
                    Err(rustix::io::Errno::INTR) => continue,
                    result => return result.map(|status| status.is_some()),
                }
            }
        }

        pub(in crate::tasks::background) fn running(&self) -> Result<bool, String> {
            let child = self.child.lock().unwrap_or_else(|e| e.into_inner());
            Ok(child.is_some()
                && !self.exited().map_err(|e| format!("Cannot check background task: {e}"))?)
        }

        pub(in crate::tasks::background) fn stop(&self) {
            let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
            let Some(mut child) = guard.take() else { return };
            // WNOWAIT keeps the group ID reserved even when the leader exited
            // and another member inherited the pipe. Never signal a reused ID.
            if self.exited() != Err(rustix::io::Errno::CHILD) {
                if let Err(error) = kill_process_group(self.pid, Signal::KILL) {
                    tracing::warn!(%error, "Cannot stop background group");
                    let _ = child.start_kill();
                }
            }
            self.runtime.spawn(async move {
                let _ = child.wait().await;
            });
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(super) struct Process;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
impl Process {
    pub(super) fn start(_: &Runtime, _: &Task) -> Result<(Self, ChildStdout), String> {
        Err("Managed background processes are unavailable on this platform.".into())
    }

    pub(super) fn running(&self) -> Result<bool, String> {
        Ok(false)
    }

    pub(super) fn stop(&self) {}
}
