//! A terminal can supply text, never an opener or a command. Resolve it
//! against the original local shell root and load the checked bytes once.
use super::{PanelTab, TabContent, VsrAppState};
use egui::{Context, Event};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::sync::oneshot;
use vsr_core::{NotificationLevel, Position};
use vsr_terminal::TerminalId;
use vsr_workspace::FileSnapshot;

const LIMIT: u64 = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) path: PathBuf,
    root: PathBuf,
    position: Position,
}

fn coordinate(value: &str) -> Option<usize> {
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u32>().ok()?.checked_sub(1).map(|v| v as usize)
}

impl Target {
    pub(crate) fn parse(text: &str, root: &Path) -> Option<Self> {
        if !root.is_absolute() || text.len() > 4096 || text.is_empty() {
            return None;
        }
        #[cfg(windows)]
        let drive = usize::from(
            text.as_bytes().get(1) == Some(&b':')
                && text.as_bytes()[0].is_ascii_alphabetic()
                && matches!(text.as_bytes().get(2), Some(b'/' | b'\\')),
        ) * 2;
        #[cfg(not(windows))]
        let drive = 0;
        let mut parts = text[drive..].split(':');
        let raw = &text[..drive + parts.next()?.len()];
        let mut position = Position::new(0, 0);
        if let Some(line) = parts.next() {
            position.line = coordinate(line)?;
            if let Some(column) = parts.next() {
                position.character = coordinate(column)?;
            }
        }
        if parts.next().is_some()
            || !raw.contains(['.', '/', '\\'])
            || !raw.chars().all(|ch| {
                ch.is_alphanumeric()
                    || matches!(ch, '/' | '.' | '_' | '+' | '-')
                    || (cfg!(windows) && matches!(ch, '\\' | ':'))
            })
        {
            return None;
        }
        #[cfg(windows)]
        let normalized = raw.replace('/', "\\");
        #[cfg(windows)]
        let (raw, base) = {
            use std::path::Prefix;
            if !matches!(root.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            {
                return None;
            }
            if drive == 0 && normalized.starts_with('\\') {
                return None;
            }
            let root = root.to_str()?;
            (normalized.as_str(), Path::new(root.strip_prefix(r"\\?\").unwrap_or(root)))
        };
        #[cfg(not(windows))]
        let base = root;
        let separator = std::path::MAIN_SEPARATOR;
        if raw.ends_with(separator)
            || raw.contains("//")
            || raw.contains(r"\\")
            || raw.split(separator).enumerate().any(|(i, s)| s == ".." || (i != 0 && s == "."))
        {
            return None;
        }
        let path = Path::new(raw);
        let relative = if path.is_absolute() { path.strip_prefix(base).ok()? } else { path };
        let relative = relative.strip_prefix(".").unwrap_or(relative);
        if relative.as_os_str().is_empty()
            || relative.components().count() > 96
            || !relative.components().all(|c| {
                matches!(c, Component::Normal(s)
                if s.to_str().is_some_and(super::rename::valid_name))
            })
        {
            return None;
        }
        Some(Self { path: root.join(relative), root: root.to_owned(), position })
    }

    fn current(&self, state: &VsrAppState, id: TerminalId) -> bool {
        let mut roots = state
            .folders
            .iter()
            .map(|(root, _)| root)
            .chain(state.workspace_root.iter().filter(|_| state.folders.is_empty()))
            .filter(|root| self.path.starts_with(root));
        !state.remote.is_mounted()
            && state.container_shell.is_none()
            && roots.next() == Some(&self.root)
            && roots.next().is_none()
            && state.terminal_manager.active().is_some_and(|tab| {
                tab.id == id
                    && tab.session.link_root() == Some(self.root.as_path())
                    && !tab.session.alternate_screen()
            })
    }

    pub(crate) fn open(self, state: &mut VsrAppState, ctx: &Context, id: TerminalId) {
        if !state.terminal_focused
            || state.terminal_find.is_some()
            || crate::app::editing_text_field(ctx)
            || crate::app::modal_input_active(state, ctx)
            || !self.current(state, id)
            || state.terminal_link.is_some()
        {
            return;
        }
        let (tx, rx) = oneshot::channel();
        let path = self.path.clone();
        state.terminal_link = Some(Pending {
            target: self,
            id,
            rx,
            origin: state.active_tab,
            pass: ctx.cumulative_pass_nr(),
            started: Instant::now(),
        });
        ctx.request_repaint_after(TIMEOUT);
        let ctx = ctx.clone();
        state.runtime.spawn_blocking(move || {
            if tx.send(read(&path)).is_ok() {
                ctx.request_repaint();
            }
        });
    }
}

#[cfg(unix)]
fn open(path: &Path) -> Option<std::fs::File> {
    use rustix::fs::{open, openat, statat, AtFlags, FileType, Mode, OFlags};
    // Pin each directory separately, including the workspace root. Never
    // follow a link swapped in between checking a name and opening the leaf.
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let directory = flags | OFlags::DIRECTORY;
    let mut dir = open("/", directory, Mode::empty()).ok()?;
    for component in path.parent()?.strip_prefix("/").ok()?.components() {
        let Component::Normal(name) = component else { return None };
        dir = openat(&dir, name, directory, Mode::empty()).ok()?;
    }
    let leaf = path.file_name()?;
    let stat = statat(&dir, leaf, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return None;
    }
    let file = openat(dir, leaf, flags | OFlags::NOCTTY, Mode::empty()).ok()?;
    Some(file.into())
}

#[cfg(not(unix))]
fn open(path: &Path) -> Option<std::fs::File> {
    use vsr_workspace::snapshot::{open_regular_nofollow, regular_metadata};
    for p in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !regular_metadata(&p.symlink_metadata().ok()?, p != path) {
            return None;
        }
    }
    let file = open_regular_nofollow(path).ok()?;
    (path.canonicalize().ok()? == path).then_some(file)
}

fn read(path: &Path) -> Option<(Vec<u8>, FileSnapshot)> {
    let file = open(path)?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != meta.len()
        || bytes.contains(&0)
        || std::str::from_utf8(&bytes).is_err()
    {
        return None;
    }
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    let snapshot = FileSnapshot::from_bytes(&bytes, mtime);
    Some((bytes, snapshot))
}

pub(crate) struct Pending {
    target: Target,
    id: TerminalId,
    origin: Option<u64>,
    pass: u64,
    started: Instant,
    rx: oneshot::Receiver<Option<(Vec<u8>, FileSnapshot)>>,
}

pub(crate) fn poll(state: &mut VsrAppState, ctx: &Context) {
    let Some(mut pending) = state.terminal_link.take() else { return };
    let pass = ctx.cumulative_pass_nr();
    if pass > pending.pass + 1
        || !state.terminal_focused
        || !state.panel_visible
        || state.active_panel_tab != PanelTab::Terminal
        || state.terminal_find.is_some()
        || state.active_tab != pending.origin
        || !pending.target.current(state, pending.id)
        || crate::app::editing_text_field(ctx)
        || crate::app::modal_input_active(state, ctx)
        || ctx.input(|i| {
            !i.focused
                || i.pointer.any_pressed()
                || i.events.iter().any(|e| {
                    matches!(
                        e,
                        Event::Key { pressed: true, .. }
                            | Event::Text(_)
                            | Event::Paste(_)
                            | Event::Ime(_)
                    )
                })
        })
    {
        return;
    }
    match pending.rx.try_recv() {
        Ok(Some((bytes, snapshot))) => {
            let path = pending.target.path;
            if let Some(id) = state.tabs.iter().find_map(|tab| match &tab.content {
                TabContent::Editor(doc) if doc.path.as_ref() == Some(&path) => Some(tab.id),
                _ => None,
            }) {
                state.select_tab(id);
            } else {
                state.register_file(path, &bytes, snapshot);
            }
            state.jump_to(pending.origin, pending.target.position);
        }
        Err(oneshot::error::TryRecvError::Empty) if pending.started.elapsed() < TIMEOUT => {
            pending.pass = pass;
            state.terminal_link = Some(pending);
        }
        _ => state.toast(NotificationLevel::Warning,
            "Cannot open terminal link. Choose a regular UTF-8 file up to 2 MiB in the original folder."),
    }
}
