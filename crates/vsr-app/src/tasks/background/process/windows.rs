//! Spawn the reviewed command suspended and resume only after the job owns
//! it. Closing the job handles descendants even if the leader exited first.
use super::{ChildStdout, Runtime, Task};
use process_wrap::tokio::{ChildWrapper, CommandWrap, CreationFlags, JobObject, KillOnDrop};
use std::{process::Stdio, sync::Mutex};
use tokio::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(in crate::tasks::background) struct Process {
    job: Mutex<Option<Box<dyn ChildWrapper>>>,
}

impl Process {
    pub(in crate::tasks::background) fn start(
        runtime: &Runtime,
        task: &Task,
    ) -> Result<(Self, ChildStdout), String> {
        let _context = runtime.enter();
        let mut command = Command::new(&task.executable);
        command
            .args(&task.args)
            .current_dir(&task.cwd)
            .envs(task.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped());
        // These wrappers share the creation flags and the kill-on-close
        // policy. There is deliberately no fallback to an unmanaged child.
        let mut job = CommandWrap::from(command)
            .wrap(CreationFlags(CREATE_NO_WINDOW))
            .wrap(KillOnDrop)
            .wrap(JobObject)
            .spawn()
            .map_err(|e| format!("Cannot start background task in a Windows job: {e}"))?;
        let pipe = job.stdout().take().ok_or("Missing background stdout")?;
        Ok((Self { job: Mutex::new(Some(job)) }, pipe))
    }

    pub(in crate::tasks::background) fn running(&self) -> Result<bool, String> {
        let mut guard = self.job.lock().unwrap_or_else(|e| e.into_inner());
        let Some(job) = guard.as_mut() else { return Ok(false) };
        // The job's try_wait waits for *all* members. The readiness signal
        // only remains valid while the original command itself is alive.
        job.inner_mut()
            .try_wait()
            .map(|status| status.is_none())
            .map_err(|e| format!("Cannot check background command: {e}"))
    }

    pub(in crate::tasks::background) fn stop(&self) {
        let mut guard = self.job.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut job) = guard.take() {
            if let Err(error) = job.start_kill() {
                tracing::warn!(%error, "Cannot terminate background job, closing its last handle");
            }
        }
    }
}
