//! Reviewed, add-only shortcut exchange. A shared file is untrusted input.
//! Never evaluate a condition or dispatch a command while comparing rules.
mod panel;
pub(super) use panel::show;
#[cfg(test)]
mod tests;

use super::{Direction, Document, Scope, Snapshot, VsrAppState, PROFILE_LIMIT};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use vsr_config::{CompiledKeybinding, KeyChord, Keybinding, KeybindingMatcher};
use vsr_workspace::EditorWrite;

const FORMAT: &str = "vsrustium.shortcuts.v1";
const SUFFIX: &str = ".vsrustium-shortcuts.json";
const FILE_LIMIT: u64 = 64 * 1024;
const MAX_RULES: usize = 128;
const MAX_LOCAL: usize = 1024;

// Keep this more restrictive than the local profile template. Built-in
// commands can also start processes, modify files, access Git or grant trust.
fn permitted(rule: &Keybinding) -> bool {
    let allowed = matches!(
        rule.command.as_str(),
        "workbench.action.quickOpen"
            | "workbench.action.showCommands"
            | "workbench.action.gotoLine"
            | "workbench.action.openSettings"
            | "workbench.action.openGlobalKeybindings"
            | "workbench.action.toggleSidebarVisibility"
            | "workbench.action.focusFirstEditorGroup"
            | "workbench.action.focusSecondEditorGroup"
            | "workbench.view.explorer"
            | "workbench.view.search"
            | "editor.action.selectAll"
            | "editor.action.toggleWordWrap"
            | "editor.action.toggleMinimap"
            | "actions.find"
    );
    if !allowed {
        return false;
    }
    // Never intercept ordinary typing, editing keys or bare navigation.
    let Ok(keys) = KeyChord::parse_sequence(&rule.key) else { return false };
    let first = &keys[0];
    let m = first.modifiers;
    (m.ctrl
        || m.alt
        || m.meta
        || first.key.strip_prefix('f').is_some_and(|s| s.parse::<u8>().is_ok()))
        && !matches!(first.key.as_str(), "esc" | "enter" | "tab" | "backspace" | "delete")
        && !keys.iter().any(clipboard_chord)
}

// egui-winit can emit a clipboard event instead of a key press even
// mid-sequence and with extra modifiers. Shifted events are only recovered
// in some focus contexts. Exclude all platforms' aliases from shared files.
fn clipboard_chord(chord: &KeyChord) -> bool {
    let m = chord.modifiers;
    match chord.key.as_str() {
        "cut" | "copy" | "paste" => true,
        "x" | "c" | "v" => m.ctrl || m.meta,
        "insert" => m.ctrl || m.shift,
        "delete" => m.shift,
        _ => false,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    format: String,
    shortcuts: Vec<Keybinding>,
}

fn decode(bytes: &[u8]) -> Result<Vec<Keybinding>> {
    ensure!(bytes.len() as u64 <= FILE_LIMIT, "Shortcut file exceeds 64 KiB.");
    // Strict JSON rejects comments. Inspect original members before typed
    // decoding can ignore args or treat an explicit null as an absent field.
    let raw: Value =
        serde_json::from_slice(bytes).context("Expected a JSON shortcut file without comments.")?;
    let items = raw["shortcuts"].as_array().context("Expected a shortcuts array.")?;
    ensure!((1..=MAX_RULES).contains(&items.len()), "Expected 1 to 128 shortcuts.");
    ensure!(
        items.iter().all(|item| item.as_object().is_some_and(|obj| obj
            .iter()
            .all(|(k, v)| matches!(k.as_str(), "key" | "command" | "when") && v.is_string()))),
        "Only key, command and optional when strings are supported."
    );
    // Deserialize the original bytes to catch duplicate object members.
    let exchange: Exchange = serde_json::from_slice(bytes).context("Invalid shortcut fields.")?;
    ensure!(exchange.format == FORMAT, "Unknown shortcut file format.");
    let (checked, skipped) =
        crate::profiles::portable_shortcuts(&serde_json::to_vec(&exchange.shortcuts)?)
            .context("Invalid shortcut in the selected file.")?;
    ensure!(
        skipped == 0 && checked.iter().all(permitted),
        "File contains an unsupported shortcut, command or condition."
    );
    Ok(checked)
}

fn encode(rules: &[Keybinding]) -> Result<Vec<u8>> {
    let mut bytes =
        serde_json::to_vec_pretty(&serde_json::json!({"format":FORMAT,"shortcuts":rules}))?;
    bytes.push(b'\n');
    ensure!(decode(&bytes)? == rules, "Cannot encode these shortcuts safely.");
    Ok(bytes)
}

// Cmd can dispatch a Ctrl rule on macOS. Treat either spelling as a
// potential collision even when the file is prepared on another platform.
fn normalized(chord: &KeyChord) -> (vsr_config::Modifiers, &str) {
    let mut m = chord.modifiers;
    m.ctrl |= m.meta;
    m.meta = false;
    (m, &chord.key)
}

fn overlap(a: &[KeyChord], b: &[KeyChord]) -> bool {
    a.iter().zip(b).all(|(x, y)| normalized(x) == normalized(y))
}

fn compiled(rule: &Keybinding) -> Result<CompiledKeybinding> {
    Ok(CompiledKeybinding {
        chords: KeyChord::parse_sequence(&rule.key)?,
        command: rule.command.clone(),
        when: rule.when.clone(),
    })
}

// context_keys never gives editor and terminal simultaneous focus.
fn independent(a: &CompiledKeybinding, b: &CompiledKeybinding) -> bool {
    let (Some(a), Some(b)) = (a.when.as_deref(), b.when.as_deref()) else { return false };
    matches!(
        (a.trim(), b.trim()),
        ("editorTextFocus", "terminalFocus") | ("terminalFocus", "editorTextFocus")
    ) || vsr_config::context::disjoint_when(a, b)
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Status {
    Add,
    Present,
    Conflict(String),
}

#[derive(Clone, PartialEq, Eq)]
struct Row {
    rule: Keybinding,
    status: Status,
}

// A global binding or a pending prefix consumes the first key before the
// title bar and Find get their turn, including in focused text fields.
fn reserved_alt(first: &KeyChord) -> Option<String> {
    let m = first.modifiers;
    // egui's consume_key(ALT, ...) also matches an extra Shift.
    if !m.alt || m.ctrl || m.meta {
        return None;
    }
    match first.key.as_str() {
        "c" => Some("Find · Match Case".into()),
        "w" => Some("Find · Match Whole Word".into()),
        "r" => Some("Run menu / Find · Use Regular Expression".into()),
        key => crate::ui::title_bar::alt_shortcut(key),
    }
}

fn compare(source: Vec<Keybinding>, destination: &[CompiledKeybinding]) -> Result<Arc<[Row]>> {
    let rules = source.iter().map(compiled).collect::<Result<Vec<_>>>()?;
    // Both sources have passed portable_keys (one or two chords). Keep the
    // first distinct pair per sequence and the first longer binding per
    // prefix, preserving the original conflict order without a pairwise scan.
    let mut sequences = HashMap::new();
    let mut prefixes = HashMap::new();
    let keys: Vec<_> = rules
        .iter()
        .map(|r| {
            debug_assert!((1..=2).contains(&r.chords.len()));
            (normalized(&r.chords[0]), r.chords.get(1).map(normalized))
        })
        .collect();
    for (i, &key) in keys.iter().enumerate() {
        if key.1.is_some() {
            prefixes.entry(key.0).or_insert(i);
        }
        let (first, distinct) = sequences.entry(key).or_insert((i, None));
        if rules[*first] != rules[i] {
            distinct.get_or_insert(i);
        }
    }
    let mut rows = Vec::new();
    for (i, rule) in source.into_iter().enumerate() {
        let current = &rules[i];
        let key = keys[i];
        let (first, distinct) = sequences[&key];
        let exact = if rules[first] == *current { distinct } else { Some(first) };
        let prefix = if key.1.is_some() {
            sequences.get(&(key.0, None)).map(|entry| entry.0)
        } else {
            prefixes.get(&key.0).copied()
        };
        let local = exact.into_iter().chain(prefix).min();
        let other = destination
            .iter()
            .rev()
            .find(|other| *other != current && overlap(&current.chords, &other.chords))
            .or_else(|| local.map(|index| &rules[index]));
        let status = if let Some(other) = other {
            let key = crate::keybindings::format_sequence(&other.chords);
            let description = format!("{key} → {}", other.command);
            Status::Conflict(description.chars().filter(|c| !c.is_control()).take(100).collect())
        } else if destination.contains(current) || first < i {
            Status::Present
        } else {
            reserved_alt(&current.chords[0]).map_or(Status::Add, Status::Conflict)
        };
        rows.push(Row { rule, status });
    }
    Ok(rows.into())
}

fn active_shortcuts(original: &str, matcher: &KeybindingMatcher) -> Result<Vec<Keybinding>> {
    let (mut local, _) = crate::profiles::portable_shortcuts(original.as_bytes())
        .context("Check your shortcut keys and duplicate fields before syncing.")?;
    // Keep the matcher's precedence after unbindings, including non-portable
    // overrides. Limit distinct alternatives per sequence to bound the work
    // even for a whole file of rules on the same key.
    const MAX_ALTERNATIVES: usize = 32;
    let mut groups = HashMap::<_, Vec<_>>::new();
    let mut seen = HashSet::new();
    for rule in matcher.rules().iter().rev() {
        if rule.chords.len() <= 2 && seen.insert((&rule.chords, rule.command.as_str(), &rule.when))
        {
            groups.entry(rule.chords.as_slice()).or_default().push(rule);
        }
    }
    local.retain(|rule| {
        if !permitted(rule) {
            return false;
        }
        let Ok(current) = compiled(rule) else { return false };
        // A single key can consume the first chord before the second arrives.
        if current.chords.len() > 1 {
            if let Some(prefix) = groups.get(&current.chords[..1]) {
                if prefix.len() > MAX_ALTERNATIVES
                    || !prefix.iter().all(|r| independent(&current, r))
                {
                    return false;
                }
            }
        }
        let Some(group) = groups.get(current.chords.as_slice()) else { return false };
        for &other in group.iter().take(MAX_ALTERNATIVES) {
            if other == &current {
                return true;
            }
            if !independent(&current, other) {
                break;
            }
        }
        false
    });
    Ok(local)
}

fn occupied_keys(
    matcher: &KeybindingMatcher,
    removals: Vec<CompiledKeybinding>,
) -> Result<Vec<CompiledKeybinding>> {
    let mut occupied = matcher.rules().to_vec();
    // Respect explicit opt-outs even when the matcher has already
    // removed the corresponding active rule.
    occupied.extend(removals);
    for &(key, command) in crate::app::LEGACY_FALLBACK_SHORTCUTS {
        let chord = KeyChord::parse(key)?;
        if !matcher.fallback_removed(&chord, command)
            && !occupied.iter().any(|r| r.chords.first() == Some(&chord))
        {
            occupied.push(CompiledKeybinding {
                chords: vec![chord],
                command: command.into(),
                when: None,
            });
        }
    }
    Ok(occupied)
}

// A duplicate starts with the application's default bindings. Only offer
// independent additions, so unchecking another row cannot change a rule.
pub(crate) fn duplicate_shortcuts(bytes: &[u8]) -> Result<(Vec<Keybinding>, usize)> {
    let original = std::str::from_utf8(bytes)?;
    let users: Vec<Keybinding> = vsr_config::parse_jsonc(original)?;
    ensure!(users.len() <= MAX_LOCAL, "Too many shortcut entries.");
    let defaults = KeybindingMatcher::with_defaults();
    let occupied = occupied_keys(&defaults, Vec::new())?;
    let mut matcher = defaults;
    matcher.extend_from_jsonc(original)?;
    let rows = compare(active_shortcuts(original, &matcher)?, &occupied)?;
    let bindings: Vec<_> =
        rows.iter().filter(|row| row.status == Status::Add).map(|row| row.rule.clone()).collect();
    let skipped = users.len() - bindings.len();
    Ok((bindings, skipped))
}

#[derive(Clone)]
pub(super) struct Review {
    profile: Snapshot,
    file: Snapshot,
    import: Arc<[Row]>,
    export: Arc<[Row]>,
    skipped: usize,
    direction: Direction,
    selected: BTreeSet<usize>,
}

impl Review {
    fn open(state: &VsrAppState, doc: &Document, path: PathBuf, create: bool) -> Result<Self> {
        Self::read(state, doc, path, create).map(|(review, _)| review)
    }

    fn read(
        state: &VsrAppState,
        doc: &Document,
        path: PathBuf,
        create: bool,
    ) -> Result<(Self, String)> {
        ensure!(
            doc.scope == Scope::User
                && doc.path == state.paths.settings_path()
                && !doc.dirty()
                && !doc.raw
                && doc.error.is_none(),
            "Save or reload User settings first."
        );
        let name = path.file_name().and_then(|v| v.to_str()).unwrap_or_default();
        ensure!(
            name.len() > SUFFIX.len()
                && name.ends_with(SUFFIX)
                && !name.contains(':')
                && !name.chars().any(char::is_control),
            "Choose a file ending in {SUFFIX}."
        );
        let (profile, bytes) = Snapshot::read(&state.paths.keybindings_path(), PROFILE_LIMIT)?;
        let (file, shared) = Snapshot::read(&path, FILE_LIMIT)?;
        ensure!(
            shared.is_none() == create,
            "Open an existing shortcut file or choose an unused file name."
        );
        ensure!(profile.path != file.path, "Select a separate shortcut file.");
        let paths = [&profile.path, &profile.requested, &file.path, &file.requested];
        ensure!(
            !state
                .tabs
                .iter()
                .filter_map(|t| t.file_path())
                .any(|p| paths.iter().any(|q| q.as_path() == p)),
            "Save and close tabs for keybindings.json and the shortcut file first."
        );
        let original = String::from_utf8(bytes.unwrap_or_else(|| b"[]".to_vec()))
            .context("Expected UTF-8 keybindings.json.")?;
        let users: Vec<Keybinding> =
            vsr_config::parse_jsonc(&original).context("Fix keybindings.json before syncing.")?;
        ensure!(
            users.len() <= MAX_LOCAL,
            "A profile can have at most 1,024 shortcut entries for sync."
        );
        let count = users.len();
        let removals = users
            .iter()
            .filter(|r| r.command.as_str().starts_with('-'))
            .filter_map(|r| compiled(r).ok())
            .collect::<Vec<_>>();
        let mut matcher = KeybindingMatcher::with_defaults();
        matcher.extend_from_jsonc(&original)?;
        ensure!(
            matcher == state.keybindings,
            "Shortcuts changed on disk. Reload Keyboard Shortcuts first."
        );
        let local = active_shortcuts(&original, &matcher)?;
        let skipped = count - local.len();
        let shared = shared.as_deref().map(decode).transpose()?.unwrap_or_default();
        let occupied = occupied_keys(&matcher, removals)?;
        let export = compare(local, &shared.iter().map(compiled).collect::<Result<Vec<_>>>()?)?;
        let import = compare(shared, &occupied)?;
        Ok((
            Self {
                profile,
                file,
                import,
                export,
                skipped,
                direction: if create { Direction::Export } else { Direction::Import },
                selected: BTreeSet::new(),
            },
            original,
        ))
    }

    fn rows(&self) -> &[Row] {
        match self.direction {
            Direction::Import => &self.import,
            Direction::Export => &self.export,
        }
    }

    fn apply(&self, state: &VsrAppState, doc: &Document) -> Result<Option<KeybindingMatcher>> {
        ensure!(!self.selected.is_empty(), "Choose shortcuts to add.");
        let profile = EditorWrite::try_begin(&self.profile.path)?;
        let file = EditorWrite::try_begin(&self.file.path)?;
        let (mut current, original) =
            Self::read(state, doc, self.file.requested.clone(), self.file.new_file())?;
        current.direction = self.direction;
        ensure!(
            self.profile == current.profile
                && self.file == current.file
                && self.rows() == current.rows(),
            "Shortcuts changed after preview. Compare again."
        );
        let mut additions = Vec::new();
        for &i in &self.selected {
            let row = current
                .rows()
                .get(i)
                .filter(|r| r.status == Status::Add)
                .context("Cannot add a conflicting or unchanged shortcut.")?;
            additions.push(row.rule.clone());
        }
        match self.direction {
            Direction::Import => {
                ensure!(!self.file.new_file(), "No shortcut file selected.");
                let updated = crate::keybindings::append_rules(&original, &additions)?;
                ensure!(updated.len() as u64 <= PROFILE_LIMIT, "User shortcuts exceed 1 MiB.");
                let mut matcher = KeybindingMatcher::with_defaults();
                let count = matcher.extend_from_jsonc(&updated)?;
                ensure!(count <= MAX_LOCAL, "User shortcuts exceed 1,024 entries.");
                let mut expected = state.keybindings.clone();
                expected.extend_from_jsonc(&serde_json::to_string(&additions)?)?;
                ensure!(matcher == expected, "Could not preserve existing shortcuts.");
                self.profile.commit(profile, updated.as_bytes())?;
                Ok(Some(matcher))
            }
            Direction::Export => {
                let mut merged: Vec<_> = current.import.iter().map(|r| r.rule.clone()).collect();
                merged.extend(additions);
                self.file.commit(file, &encode(&merged)?)?;
                Ok(None)
            }
        }
    }
}
