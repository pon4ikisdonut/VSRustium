use super::*;
use crate::dap_host::DapHost;
use std::sync::Arc;
use std::time::Duration;
use vsr_lsp::{DapLaunchConfig, DebugAdapterSpec};

#[test]
fn absent_or_false_capabilities_never_permit_a_downgrade() {
    let conditional = DapBreakpointSpec::new(2).with_condition("n > 2");
    let count = DapBreakpointSpec::new(3).with_hit_condition("3");
    let log = DapBreakpointSpec::new(4).with_log_message("{n}");
    let caps = serde_json::json!({
        "supportsConditionalBreakpoints": true,
        "supportsHitConditionalBreakpoints": false,
    });
    assert!(unsupported(&DapBreakpointSpec::new(1), &Value::Null).is_none());
    assert!(unsupported(&conditional, &caps).is_none());
    assert!(unsupported(&count, &caps).is_some());
    assert!(unsupported(&log, &caps).is_some());
    assert!(unsupported(&conditional.with_log_message("combined"), &caps).is_some());
}

#[test]
fn startup_updates_and_continue_send_exact_ordered_replacements() {
    const MOCK: &str = r#"
import json, sys
def read(command):
    n = int(sys.stdin.buffer.readline().split(b':')[1])
    assert not sys.stdin.buffer.readline().strip()
    request = json.loads(sys.stdin.buffer.read(n))
    assert request['command'] == command
    return request
def send(**msg):
    data = json.dumps(msg).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(data) + data)
    sys.stdout.buffer.flush()
def respond(req, body={}):
    send(type='response', success=True, request_seq=req['seq'], body=body)
def points(expected):
    req = read('setBreakpoints')
    assert req['arguments']['source']['path'] == 'file.py'
    assert req['arguments']['breakpoints'] == expected
    respond(req, {'breakpoints':[dict(p, verified=True) for p in expected]})
respond(read('initialize'), {'supportsConfigurationDoneRequest':True,
                             'supportsConditionalBreakpoints':True,
                             'supportsHitConditionalBreakpoints':True})
launch = read('launch')
send(type='event', event='initialized')
points([{'line':1}, {'line':3, 'condition':'n > 2'}, {'line':4, 'hitCondition':'3'}])
respond(read('configurationDone'))
respond(launch)
points([{'line':2, 'condition':'n == 1'}])
points([])
respond(read('continue'))
refused = read('setBreakpoints')
assert refused['arguments']['breakpoints'] == []
send(type='response', success=False, request_seq=refused['seq'], message='clear refused')
points([])
respond(read('disconnect'))
"#;
    let adapter = DebugAdapterSpec {
        id: "mock",
        display_name: "Mock",
        command: if cfg!(windows) { "python" } else { "python3" },
        args: &["-I", "-S", "-u", "-c", MOCK],
        languages: &[],
    };
    let runtime =
        Arc::new(tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut host = DapHost::new(runtime.clone(), tx);
    let path = PathBuf::from("file.py");
    host.start_configured(
        &adapter,
        DapLaunchConfig {
            name: "Run".into(),
            program: path.clone(),
            args: vec![],
            cwd: None,
            stop_on_entry: false,
            env: vec![],
        },
        BTreeMap::from([(path.clone(), vec![DapBreakpointSpec::new(8)])]),
        None,
    );
    // The current-thread runtime has not polled startup yet.
    let log = DapBreakpointSpec::new(2).with_log_message("value {n}");
    host.set_breakpoints_spec(
        &path,
        &[
            DapBreakpointSpec::new(1),
            log.clone(),
            DapBreakpointSpec::new(3).with_condition("n > 2"),
            DapBreakpointSpec::new(4).with_hit_condition("3"),
        ],
    );
    runtime.block_on(async {
        let session = host.session().unwrap();
        assert!(std::path::Path::new(session.adapter_cmd()).is_absolute());
        let mut replies = 0;
        let mut resumed = false;
        let mut refused = false;
        let deadline = vsr_lsp::dap::INITIALIZE_TIMEOUT + Duration::from_secs(20);
        tokio::time::timeout(deadline, async {
            while let Some(msg) = rx.recv().await {
                match msg {
                    DapHostMessage::StateChanged { .. } => {
                        host.set_breakpoints_spec(
                            &path,
                            &[DapBreakpointSpec::new(2).with_condition("n == 1")],
                        );
                        host.set_breakpoints_spec(&path, std::slice::from_ref(&log));
                        host.continue_exec(7);
                        assert!(host.replace_breakpoints(&path, vec![], 41));
                    }
                    DapHostMessage::BreakpointsFailed { revision, source_path, .. } => {
                        assert_eq!(revision, 41);
                        assert_eq!(source_path, path);
                        assert!(resumed && !refused);
                        refused = true;
                        assert!(host.replace_breakpoints(&path, vec![], 42));
                    }
                    DapHostMessage::BreakpointsSet { breakpoints, revision, .. } => {
                        replies += 1;
                        match replies {
                            1 => {
                                assert_eq!(breakpoints.len(), 4);
                                assert!(!breakpoints[1].verified);
                                assert!(breakpoints[1]
                                    .message
                                    .as_deref()
                                    .unwrap()
                                    .contains("logpoints"));
                                assert_eq!(breakpoints.iter().filter(|p| p.verified).count(), 3);
                            }
                            2 => assert!(breakpoints[0].verified),
                            3 => assert!(!breakpoints[0].verified),
                            4 => {
                                assert!(breakpoints.is_empty() && resumed && refused);
                                assert_eq!(revision, 42);
                                break;
                            }
                            _ => panic!("unexpected replacement"),
                        }
                    }
                    DapHostMessage::ControlResult { result, .. } => resumed = result.is_ok(),
                    DapHostMessage::LaunchFailed { message, .. }
                    | DapHostMessage::Error { message, .. } => panic!("{message}"),
                    DapHostMessage::Terminated { .. } => panic!("mock disconnected"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(replies, 4);
        session.shutdown().await.unwrap();
    });
}
