use super::*;
use crate::containers::{inventory::Container, Reply};
use serde_json::{json, Value};

fn response() -> Value {
    json!({
        "id":"a".repeat(64), "status":"running", "started":"2026-01-02T03:04:05Z", "pid": 42,
        "folder":"项目 A", "config":"项目 A/.devcontainer.json",
        "ports":{
            "80/tcp":null, "81/tcp":[],
            "53/udp":[{"HostIp":"::1","HostPort":"65535"}],
            "8080/tcp":[{"HostIp":"127.0.0.2","HostPort":"8081"},
                        {"HostIp":"0.0.0.0","HostPort":"8081"},
                        {"HostIp":"::","HostPort":"8081"}],
            "8081/sctp":[{"HostIp":"192.0.2.1","HostPort":"80"}]
        }
    })
}

fn decode(data: &Value) -> Result<Vec<Port>, String> {
    parse(
        &serde_json::to_vec(data).unwrap(),
        Path::new("项目 A"),
        Path::new("项目 A/.devcontainer.json"),
        &"a".repeat(64),
    )?
    .rows()
}

fn snapshot() -> Snapshot {
    Snapshot {
        root: "项目 A".into(),
        config_hash: [7; 32],
        id: "a".repeat(64),
        endpoint: "unix:///var/run/docker.sock".into(),
        socket: (4, 8),
        pid: 42,
        started: "first".into(),
        rows: decode(&response()).unwrap(),
    }
}

#[test]
fn literal_inspect_argv_and_only_numeric_loopback_addresses() {
    let ports = snapshot();
    assert_eq!(ports.rows.len(), 5);
    assert_eq!(ports.rows[0].protocol, "udp");
    assert_eq!(ports.rows[0].container, 53);
    let allowed: Vec<_> =
        (0..=ports.rows.len()).filter_map(|i| ports.address(i)).map(|a| a.to_string()).collect();
    assert_eq!(allowed, ["[::1]:65535", "127.0.0.2:8081"]);
    let exe = std::env::current_exe().unwrap();
    let cmd = command(&exe, &ports.endpoint, &ports.id).unwrap();
    let args: Vec<_> = cmd.as_std().get_args().map(|s| s.to_str().unwrap()).collect();
    assert_eq!(
        args,
        ["--host", &ports.endpoint, "container", "inspect", "--format", FORMAT, &ports.id]
    );
    assert!(!FORMAT.contains(".Env") && FORMAT.contains(".NetworkSettings.Ports"));
    for id in ["--help", "abc", &"x".repeat(64)] {
        assert!(command(&exe, &ports.endpoint, id).is_err());
    }
}

#[test]
fn stale_labels_unsafe_values_and_oversized_responses_are_rejected() {
    for (field, bad) in [
        ("id", json!("b".repeat(64))),
        ("status", json!("exited")),
        ("pid", json!(0)),
        ("started", json!("")),
        ("folder", json!("项目 B")),
        ("config", json!("")),
        ("config", json!("项目 A/.devcontainer/other.json")),
    ] {
        let mut data = response();
        data[field] = bad;
        assert!(decode(&data).is_err(), "{field}");
    }
    for (spec, ip, port) in [
        ("65536/tcp", "::1", "1"),
        ("0/tcp", "::1", "1"),
        ("80/tcp\n", "::1", "1"),
        ("80/tcp", "localhost", "5"),
        ("80/tcp", "[::1]", "80"),
        ("80/tcp", "::1", "80\n"),
        ("80/tcp", "127.0.0.1;echo", "1"),
        ("80/tcp", "::1", "+1"),
        ("80/tcp", "::1", "0"),
        ("80/tcp", "::1", "01"),
        ("80/tcp", "::1", "65536"),
        ("80/tcp", "::1", "9\u{202e}"),
    ] {
        let mut data = response();
        data["ports"] = json!({ (spec): [{"HostIp":ip,"HostPort":port}] });
        assert!(decode(&data).is_err(), "{spec} {ip} {port}");
    }
    let mut data = response();
    let mut bindings: Vec<_> =
        (1..=LIMIT).map(|p| json!({"HostIp":"::1","HostPort":p.to_string()})).collect();
    data["ports"] = json!({"9/tcp":bindings});
    assert_eq!(decode(&data).unwrap().len(), LIMIT);
    bindings.push(json!({"HostIp":"::1","HostPort":"99"}));
    data["ports"] = json!({"9/tcp":bindings});
    assert!(decode(&data).is_err());
    data["ports"] = json!({});
    data["started"] = json!("s".repeat(65536));
    assert!(decode(&data).unwrap_err().contains("64 KiB"));
}

#[test]
fn recheck_refuses_restart_remapping_expiry_and_non_loopback() {
    let fresh = || snapshot().checked(None, None).unwrap();
    let mut stale = fresh();
    stale.checked -= TTL;
    assert!(snapshot().checked(Some(stale), Some(0)).is_err());
    let mut restarted = fresh();
    restarted.snapshot.started = "changed".into();
    assert!(snapshot().checked(Some(restarted), Some(0)).is_err());
    let mut remapped = fresh();
    remapped.snapshot.rows[0].host.set_port(5);
    assert!(snapshot().checked(Some(remapped), Some(0)).is_err());
    let mut changed_config = fresh();
    changed_config.snapshot.config_hash = [8; 32];
    assert!(snapshot().checked(Some(changed_config), Some(0)).is_err());
    let mut replaced = fresh();
    replaced.snapshot.socket.1 += 1;
    assert!(snapshot().checked(Some(replaced), Some(0)).is_err());
    assert!(snapshot().checked(Some(fresh()), Some(4)).is_err());
    assert!(snapshot().checked(Some(fresh()), Some(0)).is_ok());
}

#[test]
fn trust_and_active_root_guard_clipboard_and_refresh_discards_results() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let ctx = Context::default();
    let list = || {
        vec![Container {
            id: "a".repeat(64),
            name: "test".into(),
            state: "running".into(),
            image: "test".into(),
            status: "Up".into(),
        }]
    };
    let mut dialog = Dialog {
        config: Some(Config {
            path: "项目 A/.devcontainer.json".into(),
            hash: [7; 32],
            docker: Some(std::env::current_exe()?),
            cli: None,
            language: Err("not needed".into()),
        }),
        ..Default::default()
    };
    for (trusted, active, copied) in
        [(true, false, false), (false, true, false), (true, true, true)]
    {
        state.workspace_root = active.then(|| snapshot().root);
        dialog.trust = trusted;
        dialog.set_list(list(), None);
        let mut result = Some(
            snapshot().checked(Some(snapshot().checked(None, None).unwrap()), Some(0)).unwrap(),
        );
        let output = ctx.run(Default::default(), |ctx| {
            if let Some(report) = result.take() {
                dialog.receive_ports(&mut state, ctx, report);
            }
        });
        assert_eq!(!output.platform_output.commands.is_empty(), copied);
        assert_eq!(dialog.ports.is_some(), copied);
    }
    dialog.set_list(list(), None);
    assert!(dialog.ports.is_none());
    let (tx, rx) = tokio::sync::oneshot::channel();
    dialog.job = Some(rx);
    dialog.reset();
    assert!(tx.send(Ok(Reply::Ports(snapshot().checked(None, None).unwrap()))).is_err());
    Ok(())
}

#[test]
fn narrow_port_rows_show_exact_addresses_and_only_two_copy_controls() {
    let ctx = Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(236., 480.));
    let mut report = Some(snapshot().checked(None, None).unwrap());
    let output =
        ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(matches!(Report::controls(&mut report, ui, &"a".repeat(64)), Intent::None));
            });
        });
    let count = |label: &str| {
        output
            .shapes
            .iter()
            .filter(|s| {
                let egui::Shape::Text(t) = &s.shape else { return false };
                t.galley.text() == label
                    && screen.intersect(s.clip_rect).contains(t.visual_bounding_rect().center())
            })
            .count()
    };
    for label in ["[::1]:65535", "127.0.0.2:8081", "[::]:8081", "→ 53/udp", "Refresh Ports"] {
        assert_eq!(count(label), 1, "{label}");
    }
    assert_eq!(count("Copy"), 2);
    assert!(output.platform_output.commands.is_empty());
}
