use super::*;
use crate::containers::{fixture_route, inventory::Container, Config};
use parse::parse;

const OID: &str = "0123456789012345678901234567890123456789";
const UNBORN: &str = "# branch.oid (initial)\0# branch.head main\0";

#[test]
fn status_paths_are_nul_framed_and_never_reshape_a_row() {
    let report = format!(
        "# branch.oid {OID}\0# branch.head ветка/\u{202e}test\0# branch.upstream origin/main\0# branch.ab +? -?\0\
        1 AM N... 000000 100644 100644 {OID} {OID}   hello\n世界.txt\0\
        u UU N... 100644 100644 100644 100644 {OID} {OID} {OID} merge me\0\
        1 M. SC.. 160000 160000 160000 {OID} {OID} hidden\0\
        ? folder name/\0? \u{2066}a\r\n\0"
    );
    let snapshot = parse(report.as_bytes()).unwrap();
    assert_eq!(snapshot.head, "ветка/\\u{202e}test · 012345678901");
    assert_eq!(snapshot.staged, ["A    hello\\u{a}世界.txt"]);
    assert_eq!(snapshot.worktree, ["M    hello\\u{a}世界.txt"]);
    assert_eq!(snapshot.conflicts, ["UU  merge me"]);
    assert_eq!(snapshot.untracked, ["folder name/", "\\u{2066}a\\u{d}\\u{a}"]);
    let detached = format!("# branch.oid {OID}\0# branch.head (detached)\0");
    assert_eq!(parse(detached.as_bytes()).unwrap().head, "(detached) · 012345678901");
    assert_eq!(parse(UNBORN.as_bytes()).unwrap().head, "main · no commits");
}

#[test]
fn invalid_or_partial_output_is_never_clean() {
    for bad in [
        "",
        "# branch.head main\0",
        "# branch.oid (initial)\0",
        "# branch.head x\0# branch.oid short\0",
        "# branch.head \0# branch.oid (initial)\0",
    ] {
        assert!(parse(bad.as_bytes()).is_err());
    }
    for bad in [
        "? missing terminator",
        "? \0",
        "1 XX\0",
        "unknown\0",
        "2 R.\0",
        "# branch.head other\0",
        "\0",
    ] {
        assert!(parse(format!("{UNBORN}{bad}").as_bytes()).is_err());
    }
    assert!(parse(&[UNBORN.as_bytes(), b"? \xff\0"].concat()).is_err());
    assert!(parse(format!("{UNBORN}{}", "? x\0".repeat(2001)).as_bytes()).is_err());
    assert!(parse(&vec![0; parse::MAX_BYTES as usize + 1]).is_err());
}

fn target(root: &Path) -> Target {
    Target {
        route: fixture_route(root),
        mount: Mount { folder: "/work space".into(), user: "developer".into() },
    }
}

fn panel(target: Target, session: Weak<()>) -> Box<Panel> {
    Box::new(Panel {
        plan: Plan::fixture(target),
        checked: Instant::now(),
        snapshot: None,
        session,
    })
}

#[test]
fn stale_reviews_and_late_results_do_not_cross_selection_session_or_trust() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.workspace_root = Some(root.to_owned());
    state.folders = vec![(root.to_owned(), "project".into())];
    let expected = target(root);
    let route = &expected.route;
    let list = || {
        vec![Container {
            id: route.id.clone(),
            name: "test".into(),
            image: "image".into(),
            state: "running".into(),
            status: "Up".into(),
        }]
    };
    let mut dialog = Dialog {
        trust: true,
        config: Some(Config {
            path: route.config_path.clone(),
            hash: route.config_hash,
            docker: Some(route.docker.clone()),
            cli: Some(route.cli.clone()),
            language: Ok(expected.mount.clone()),
        }),
        ..Default::default()
    };
    dialog.set_list(list(), None);
    assert_eq!(dialog.git_target(&state, root).unwrap(), expected);
    dialog.inspect_git(&state, &Context::default(), root, Step::Run);
    assert!(dialog.job.is_none(), "Started a check without a review");
    let session = state.git.session();
    let review = || panel(expected.clone(), session.clone());
    dialog.receive_git(&state, root, review());
    assert!(dialog.git.is_some());
    dialog.set_list(list(), None);
    assert!(dialog.git.is_none());
    let mut expired = review();
    expired.checked -= TTL;
    dialog.receive_git(&state, root, expired);
    assert!(dialog.git.is_none());
    dialog.trust = false;
    dialog.receive_git(&state, root, review());
    assert!(dialog.git.is_none());
    dialog.trust = true;
    dialog.selected = Some("b".repeat(64));
    dialog.receive_git(&state, root, review());
    assert!(dialog.git.is_none());
    dialog.selected = Some(route.id.clone());
    dialog.confirm = Some(Action::Stop);
    assert!(dialog.git_target(&state, root).is_err());
    dialog.confirm = None;
    state.workspace_root = Some(root.join("other"));
    assert!(dialog.git_target(&state, root).is_err());
    state.workspace_root = Some(root.to_owned());
    let mut result = review();
    result.snapshot = Some(parse(UNBORN.as_bytes()).unwrap());
    state.git = Default::default();
    dialog.receive_git(&state, root, result);
    assert!(dialog.git.is_none());
    let (tx, rx) = tokio::sync::oneshot::channel();
    dialog.job = Some(rx);
    dialog.reset();
    assert!(tx.send(Ok(Reply::Git(review()))).is_err());
    Ok(())
}

#[test]
fn narrow_container_review_and_snapshot_are_distinct_and_passive() {
    let ctx = Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(236., 760.));
    let mut panel = panel(target(Path::new("/test/\u{202e}project")), Weak::new());
    let render = |panel: &Panel| {
        let out =
            ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(matches!(panel.show(ui), Some(Intent::None)));
                });
            });
        assert!(out.platform_output.commands.is_empty());
        out.shapes
            .iter()
            .filter_map(|s| {
                let egui::Shape::Text(t) = &s.shape else { return None };
                let value = t.galley.text();
                assert!(!value.contains('\u{202e}'));
                screen
                    .intersect(s.clip_rect)
                    .contains(t.visual_bounding_rect().center())
                    .then(|| value.to_owned())
            })
            .collect::<Vec<_>>()
    };
    let review = render(&panel);
    for value in ["Cancel", "Run Git Status", "User  developer"] {
        assert!(review.iter().any(|v| v == value), "{review:?}");
    }
    panel.snapshot = Some(parse(format!("{UNBORN}? {}\0", "a".repeat(512)).as_bytes()).unwrap());
    let result = render(&panel);
    for value in ["Dismiss", "Check Git Status…", "Untracked (1)"] {
        assert!(result.iter().any(|v| v == value), "{result:?}");
    }
    assert!(!result.iter().any(|v| v == "Run Git Status"));
}
