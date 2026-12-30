//! A FIFO inherited by the leader and its child proves both stopped.
//! A second FIFO lets the test decide exactly when readiness is reported.
use super::*;
use rustix::fs::{mkfifoat, Mode, OFlags, CWD};
use std::{
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
};

struct Gate {
    held: fs::File,
    release: fs::File,
}

impl Gate {
    fn fifo(f: &Fixture, name: &str, write: bool) -> fs::File {
        let path = f.root.join(name);
        mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR).unwrap();
        fs::OpenOptions::new()
            .read(true)
            .write(write)
            .custom_flags(OFlags::NONBLOCK.bits() as i32)
            .open(path)
            .unwrap()
    }

    fn start(f: &mut Fixture, mut foreground: Value, script: &str) -> Self {
        let mut gate =
            Self { held: Self::fifo(f, "held", false), release: Self::fifo(f, "release", true) };
        let command = format!(
            "exec 3>held; sleep 40 & printf X >&3; echo Starting; read gate <release; {script}"
        );
        foreground["dependsOn"] = json!("service");
        foreground["group"] = json!("build");
        fs::write(
            f.root.join(".vscode/tasks.json"),
            json!({
                "version":"2.0.0","tasks":[service(&command),foreground]
            })
            .to_string(),
        )
        .unwrap();
        let workspace = Arc::new(Workspace::snapshot(&f.state).unwrap());
        let mut picker = Picker::load(&workspace, Group::Build, || false).unwrap();
        assert!(picker.approved().is_none());
        picker.trusted = true;
        let plan = picker.approved().unwrap();
        let checked = f.state.runtime.block_on(picker::checked(plan, 0)).unwrap();
        runner::start(&mut f.state, workspace, checked).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let mut byte = [0];
            match gate.held.read(&mut byte) {
                Ok(1) => {
                    assert_eq!(byte, [b'X']);
                    break;
                }
                Ok(0) => (),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                result => panic!("Unexpected startup signal {result:?}"),
            }
            assert!(Instant::now() < deadline, "service did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = f.ctx.run(Default::default(), |ctx| poll(&mut f.state, ctx));
        assert!(f.state.task_runner.busy());
        assert!(!f.root.join("trace.txt").exists());
        gate
    }

    fn signal(&mut self) {
        self.release.write_all(b"go\n").unwrap();
    }

    fn closed(&mut self) {
        Self::assert_closed(&mut self.held);
    }

    fn assert_closed(pipe: &mut fs::File) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match pipe.read(&mut [0]) {
                Ok(0) => return,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                result => panic!("Unexpected shutdown signal {result:?}"),
            }
            assert!(Instant::now() < deadline, "a task process still holds the FIFO");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn background_requires_readiness_then_stops_the_group_on_success_or_failure() {
    for status in [0, 7] {
        let mut f = Fixture::new();
        let mut gate = Gate::start(&mut f, marker("last", status), "echo Ready; wait");
        assert!(f.state.terminal_manager.is_empty());
        gate.signal();
        f.drain();
        gate.closed();
        assert_eq!(f.trace(), ["last"]);
        assert_eq!(f.state.terminal_manager.len(), 1);
        assert_eq!(
            f.state.terminal_manager.tabs()[0].session.exit_status().unwrap().exit_code,
            u32::from(status)
        );
        let workspace = Workspace::snapshot(&f.state).unwrap();
        let mut picker = Picker::load(&workspace, Group::All, || false).unwrap();
        f.state.task_runner.last.as_ref().unwrap().select(&mut picker, &workspace).unwrap();
        assert!(picker.preview.is_ok() && !picker.trusted && picker.approved().is_none());
    }
}

#[test]
fn background_exit_without_readiness_config_change_and_cancellation_never_launch_parent() {
    for mode in ["exit", "edited", "dirty", "cancel", "session"] {
        let mut f = Fixture::new();
        let script = if mode == "exit" { "exit 0" } else { "echo Ready; wait" };
        let mut gate = Gate::start(&mut f, marker("last", 0), script);
        match mode {
            "cancel" => terminate(&mut f.state),
            "edited" => f.write(marker("different", 0)),
            "dirty" => {
                f.state.open_file(&f.root.join(".vscode/tasks.json")).unwrap();
                f.state.active_doc_mut().unwrap().insert_text("draft");
            }
            "session" => f.state.git = Default::default(),
            _ => (),
        }
        gate.signal();
        f.drain();
        gate.closed();
        assert!(!f.root.join("trace.txt").exists(), "{mode}");
        assert!(f.state.terminal_manager.is_empty());
        if mode == "edited" {
            assert!(f.state.status_toast.as_ref().unwrap().message.contains("changed"));
        } else if mode == "dirty" {
            assert!(f.state.status_toast.as_ref().unwrap().message.contains("Save tasks.json"));
        }
    }
}

#[test]
fn background_loss_or_termination_stops_the_owned_foreground_pty_only() {
    use rustix::process::{getpgid, getsid, Pid};
    for mode in ["cancel", "exit", "restart", "close", "finish"] {
        let mut f = Fixture::new();
        let user = f.unrelated_terminal();
        let script = if mode == "restart" {
            "echo Ready; read second <release; echo Starting; wait"
        } else {
            "echo Ready; read second <release; exit 0"
        };
        // The foreground shell and its child keep this second FIFO open.
        // Ignore HUP so that closing the PTY alone cannot pass the test.
        let mut held = Gate::fifo(&f, "foreground", false);
        let foreground = json!({
            "label":"wait", "type":"process", "command":"/bin/sh",
            "args":["-c", "exec 4>foreground; trap '' HUP; sleep 40 & echo \"$$ $!\" >&4; read reply; exit 0"]
        });
        let mut gate = Gate::start(&mut f, foreground, script);
        assert_eq!(f.state.terminal_manager.len(), 1);
        gate.signal();
        let deadline = Instant::now() + Duration::from_secs(10);
        while f.state.terminal_manager.len() == 1 {
            let _ = f.ctx.run(Default::default(), |ctx| poll(&mut f.state, ctx));
            assert!(
                f.state.task_runner.busy() && Instant::now() < deadline,
                "parent did not start"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(f.state.status_toast.as_ref().unwrap().message.contains("Background task ready"));
        let parent = f.state.terminal_manager.tabs().iter().find(|t| t.id != user).unwrap().id;
        let mut buf = [0; 64];
        let pids = loop {
            match held.read(&mut buf) {
                Ok(0) => (),
                Ok(n) => break std::str::from_utf8(&buf[..n]).unwrap().trim(),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                result => panic!("Unexpected foreground signal {result:?}"),
            }
            assert!(Instant::now() < deadline, "foreground child did not start");
            std::thread::sleep(Duration::from_millis(10));
        };
        let pid = |s: &str| Pid::from_raw(s.parse().unwrap()).unwrap();
        let (leader, member) = pids.split_once(' ').unwrap();
        let (leader, member) = (pid(leader), pid(member));
        assert_ne!(leader, member);
        assert_eq!(getsid(Some(member)), Ok(leader));
        assert_eq!(getpgid(Some(member)), Ok(leader));
        match mode {
            "cancel" => terminate(&mut f.state),
            "finish" => {
                f.state.terminal_manager.get(parent).unwrap().session.write_str("\n").unwrap()
            }
            "close" => {
                assert!(f.state.terminal_manager.close(parent));
            }
            _ => gate.signal(),
        }
        f.drain();
        gate.closed();
        Gate::assert_closed(&mut held);
        let tab = f.state.terminal_manager.get(parent);
        if mode == "finish" {
            assert!(tab.unwrap().session.exit_status().unwrap().success());
        } else {
            assert!(tab.is_none());
        }
        assert!(f.state.terminal_manager.get(user).unwrap().session.is_alive());
        f.state.terminal_manager.close_all();
    }
}
