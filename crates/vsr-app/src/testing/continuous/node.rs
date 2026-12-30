//! A reviewed node:test selection is narrower than its static file catalog.
//! Keep both. A different sibling can make an exact name pattern ambiguous.
use super::{
    command_path, coverage, current, debug, local, text, Arc, Explorer, Interpreter, LanguageId,
    Path, Provider, Report, Session, Sha256, Ui, VsrAppState, CHANGED,
};
use crate::testing::{runner::node::discovery, Cases, Status, Target};
use sha2::Digest;
use std::io::{self, Read};
use tokio::sync::oneshot;

const STATIC: &str =
    "Discover uniquely named, direct node:test calls with literal names in the active file.";
const BINARY_CHANGED: &str = "Node.js executable changed. Review Continuous Run again.";

pub(super) fn language(root: &Path, path: &Path) -> Option<LanguageId> {
    discovery::language(path.strip_prefix(root).ok()?)
}

pub(super) fn eligible(model: &Explorer, state: &VsrAppState) -> Result<(), &'static str> {
    if model.provider == Provider::Node {
        if !model.can_discover_local(state) {
            return Err("Wait for local discovery to finish.");
        }
        if !model.tree.filter.is_empty() || !model.tree.has_selection() {
            return Err("Clear the filter and select a test or group in the active file.");
        }
    }
    Ok(())
}

pub(super) fn capture(
    model: &Explorer,
    state: &VsrAppState,
    plan: &mut current::Plan,
) -> Result<(), &'static str> {
    eligible(model, state)?;
    let catalog = plan.selection.node.as_ref().ok_or(STATIC)?;
    let doc = state.active_doc().ok_or(CHANGED)?;
    if language(&model.root, &plan.path) != Some(doc.language) {
        return Err(STATIC);
    }
    if catalog.lines.len() > 128 {
        return Err("Continuous Run supports up to 128 tests in the active file.");
    }
    for (id, line) in &catalog.lines {
        let Target::Node { suite, .. } = &id.target else { return Err(STATIC) };
        let call = model.tests.get(id).and_then(|case| case.node_call).ok_or(STATIC)?;
        if call.count as usize != catalog.lines.len() || call.line as usize != *line {
            return Err(STATIC);
        }
        if id.name.len() + suite.iter().map(String::len).sum::<usize>() > 512 {
            return Err("Continuous Run supports Node test paths up to 512 bytes.");
        }
    }
    let selected = coverage::Selection::capture(model, state)?;
    if selected.ids.iter().any(|id| !catalog.lines.contains_key(id)) {
        return Err("Select a test or group in the active file.");
    }
    plan.node_catalog = Some(std::mem::replace(&mut plan.selection, Arc::new(selected)));
    Ok(())
}

pub(super) fn show(ui: &mut Ui, node: &coverage::NodeSource) {
    for (id, line) in &node.lines {
        let Target::Node { suite, .. } = &id.target else { continue };
        let path = suite
            .iter()
            .map(String::as_str)
            .chain([id.name.as_ref()])
            .map(|s| format!("{:?}", text(s)))
            .collect::<Vec<_>>()
            .join(" › ");
        ui.label(format!("Line {line} · {path}"));
    }
}

// Node distributions frequently exceed the Python executable size limit.
// Stream a bounded digest on a worker, checking the same regular file handle.
fn capture_binary(
    root: &Path,
    program: &str,
    cancelled: impl Fn() -> bool,
) -> io::Result<Interpreter> {
    const LIMIT: u64 = 256 * 1024 * 1024;
    let path = Path::new(program);
    if !local(path) {
        return Err(io::Error::other("Choose a local Node.js executable on PATH."));
    }
    let target = path.canonicalize()?;
    let parent = path.parent().ok_or_else(|| io::Error::other(BINARY_CHANGED))?.canonicalize()?;
    let cwd = command_path(root).map_err(io::Error::other)?;
    if !local(&target)
        || root.canonicalize()? != root
        || target.starts_with(root)
        || parent.starts_with(root)
        || path.starts_with(Path::new(cwd.as_ref()))
    {
        return Err(io::Error::other("Use a local Node.js executable outside the test folder."));
    }
    let meta = target.symlink_metadata()?;
    if !crate::file_access::regular(&meta, false) || !(1..=LIMIT).contains(&meta.len()) {
        return Err(io::Error::other("Expected a regular Node.js executable up to 256 MiB."));
    }
    let file = crate::file_access::open_regular(&target)?;
    let mut reader = (&file).take(meta.len() + 1);
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut size = 0;
    loop {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
        size += n as u64;
    }
    crate::file_access::verify_file(&target, &meta, &file).map_err(io::Error::other)?;
    if size != meta.len() || path.canonicalize()? != target {
        return Err(io::Error::other(BINARY_CHANGED));
    }
    Ok(Interpreter { program: program.into(), target, digest: digest.finalize().into() })
}

impl Interpreter {
    pub(in crate::testing) fn verify_node(
        &self,
        root: &Path,
        program: &str,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<()> {
        if self.program != program || capture_binary(root, program, cancelled)? != *self {
            return Err(io::Error::other(BINARY_CHANGED));
        }
        Ok(())
    }
}

pub(super) struct Check {
    result: oneshot::Receiver<Result<Arc<Interpreter>, String>>,
    pub expected: Option<Arc<Interpreter>>,
}

impl Check {
    pub(super) fn start(state: &VsrAppState, root: &Path) -> Self {
        let root = root.to_path_buf();
        let repaint = state.repaint_cb.clone();
        let (tx, result) = oneshot::channel();
        state.runtime.spawn_blocking(move || {
            let check = || {
                let program = debug::executable("node", &root)?;
                capture_binary(&root, &program, || tx.is_closed())
                    .map(Arc::new)
                    .map_err(|e| e.to_string())
            };
            let value = check();
            if tx.send(value).is_ok() {
                if let Some(repaint) = repaint {
                    repaint();
                }
            }
        });
        Self { result, expected: None }
    }
}

impl Session {
    pub(super) fn poll_node(&mut self) -> Result<(), String> {
        let Some(check) = self.node_check.as_mut() else { return Ok(()) };
        let binary = match check.result.try_recv() {
            Ok(result) => result?,
            Err(oneshot::error::TryRecvError::Empty) => return Ok(()),
            Err(_) => return Err(CHANGED.into()),
        };
        if check.expected.as_ref().is_some_and(|old| old != &binary) {
            return Err(BINARY_CHANGED.into());
        }
        let plan = Arc::get_mut(&mut self.plan).ok_or(CHANGED)?;
        plan.verify().map_err(|_| CHANGED)?;
        plan.interpreter = Some(binary);
        self.enabled = check.expected.is_some();
        self.node_check = None;
        Ok(())
    }
}

// Only commit new byte offsets after the entire result and catalog passed
// validation. Never carry unexecuted siblings' badges across a changed file.
pub(super) fn advance(plan: &current::Plan, report: &Report, tests: &mut Cases) -> bool {
    let Some(catalog) = plan.node_catalog.as_ref().and_then(|c| c.node.as_ref()) else {
        return false;
    };
    if !catalog.lines.keys().eq(report.node_calls.keys())
        || report.node_calls.keys().any(|id| !tests.contains_key(id))
    {
        return false;
    }
    let digest = Arc::new(plan.revision);
    for (id, call) in &report.node_calls {
        let case = tests.get_mut(id).unwrap();
        case.node_revision = Some(digest.clone());
        case.node_call = Some(*call);
        case.status = Status::Ready;
        case.failure = None;
    }
    true
}

#[test]
fn node_manual_review_pins_the_binary_and_rejects_project_executables() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("project");
    std::fs::create_dir(&root).unwrap();
    let local = root.join("node.exe");
    let system = temp.path().join("node.exe");
    std::fs::write(&local, b"example").unwrap();
    std::fs::write(&system, b"example").unwrap();
    let program = system.to_str().unwrap();
    assert!(capture_binary(&root, local.to_str().unwrap(), || false).is_err());
    let binary = capture_binary(&root, program, || false).unwrap();
    binary.verify_node(&root, program, || false).unwrap();
    assert_eq!(
        binary.verify_node(&root, program, || true).unwrap_err().kind(),
        io::ErrorKind::Interrupted,
    );
    std::fs::write(&system, b"changed").unwrap();
    assert!(binary.verify_node(&root, program, || false).is_err());
}
