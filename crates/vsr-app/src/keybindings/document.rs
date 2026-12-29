//! Patch only the selected keybinding. Never serialize the whole user file.
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use vsr_config::{parse_jsonc, KeyChord, Keybinding, KeybindingMatcher, Modifiers};
use vsr_core::{builtin_commands, CommandId};

use crate::app::{keybinding_key, LEGACY_FALLBACK_SHORTCUTS};
use crate::jsonc::{array_layout, member_range};
use crate::VsrAppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    User(usize),
    Default,
    Fallback,
    Unassigned,
}
impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Self::User(_) => "User",
            Self::Default => "Default",
            Self::Fallback => "Built-in",
            Self::Unassigned => "Unassigned",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Row {
    pub command: CommandId,
    pub label: String,
    pub sequence: Vec<KeyChord>,
    pub keys: String,
    pub when: Option<String>,
    pub source: Source,
    pub customized: bool,
    pub searchable: String,
}

#[derive(Clone)]
pub(super) struct Document {
    pub path: PathBuf,
    resolved: PathBuf,
    original: Option<String>,
    users: Vec<Keybinding>,
    pub matcher: KeybindingMatcher,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Change {
    Assign(String),
    Remove,
    Reset,
}

pub(crate) fn format_sequence(seq: &[KeyChord]) -> String {
    seq.iter()
        .map(|c| {
            let mut out = String::new();
            for (yes, name) in [
                (c.modifiers.ctrl, "Ctrl+"),
                (c.modifiers.shift, "Shift+"),
                (c.modifiers.alt, "Alt+"),
                (c.modifiers.meta, "Meta+"),
            ] {
                if yes {
                    out.push_str(name);
                }
            }
            let mut chars = c.key.chars();
            if let Some(ch) = chars.next() {
                out.push(ch.to_ascii_uppercase());
                out.push_str(chars.as_str());
            }
            out
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn record_key(key: egui::Key, m: egui::Modifiers) -> KeyChord {
    KeyChord {
        key: keybinding_key(key),
        modifiers: Modifiers {
            ctrl: m.ctrl || (m.command && !m.mac_cmd),
            alt: m.alt,
            shift: m.shift,
            meta: m.mac_cmd,
        },
    }
}

// The permissive JSON loader also accepts foreign platforms and keyboard names.
// Only offer a new binding when the native window can actually produce it.
pub(super) fn parse_keys(input: &str) -> Result<Vec<KeyChord>> {
    let seq = KeyChord::parse_sequence(input)?;
    for (part, c) in input.split_whitespace().zip(&seq) {
        let suffix = part.rsplit_once('+').map_or(part, |(_, s)| s);
        let mods = if part == "+" {
            ""
        } else if let Some(prefix) = part.strip_suffix("++") {
            prefix
        } else {
            ensure!(!suffix.is_empty(), "Use ++ for a literal plus key.");
            part.rsplit_once('+').map_or("", |(s, _)| s)
        };
        if !mods.is_empty() {
            for flag in mods.split('+') {
                ensure!(
                    matches!(
                        flag.to_ascii_lowercase().as_str(),
                        "ctrl"
                            | "control"
                            | "alt"
                            | "option"
                            | "shift"
                            | "cmd"
                            | "meta"
                            | "super"
                            | "win"
                    ),
                    "Unknown modifier: {flag}"
                );
            }
        }
        ensure!(!part.starts_with('+') || part == "+", "Use a single + for the plus key.");
        ensure!(
            egui::Key::ALL.iter().any(|key| keybinding_key(*key) == c.key),
            "Unknown key: {}",
            c.key
        );
    }
    Ok(seq)
}

fn command_of(binding: &Keybinding) -> &str {
    let cmd = binding.command.as_str();
    cmd.strip_prefix('-').unwrap_or(cmd)
}

fn build_rows(matcher: &KeybindingMatcher, users: &[Keybinding]) -> Vec<Row> {
    let builtins = builtin_commands();
    let labels: HashMap<_, _> = builtins.iter().map(|c| (c.id.clone(), c.label())).collect();
    let mut origins: HashMap<_, Vec<usize>> = HashMap::new();
    let mut customized = HashSet::new();
    for (idx, b) in users.iter().enumerate() {
        customized.insert(command_of(b));
        if !b.command.as_str().starts_with('-') {
            if let Ok(seq) = KeyChord::parse_sequence(&b.key) {
                origins.entry((b.command.clone(), seq, b.when.clone())).or_default().push(idx);
            }
        }
    }
    let mut rows = Vec::new();
    let mut push =
        |command: CommandId, sequence: Vec<KeyChord>, when: Option<String>, source: Source| {
            let keys = format_sequence(&sequence);
            let label =
                labels.get(&command).cloned().unwrap_or_else(|| command.as_str().to_owned());
            let searchable = format!(
                "{} {} {} {} {}",
                label,
                command,
                keys,
                when.as_deref().unwrap_or_default(),
                source.name()
            )
            .to_lowercase();
            rows.push(Row {
                customized: customized.contains(command.as_str()),
                command,
                label,
                sequence,
                keys,
                when,
                source,
                searchable,
            });
        };
    // Bindings are resolved last-to-first. Map equal user rows from the end,
    // even if an earlier entry was removed with a negative command.
    let mut present = HashSet::new();
    for rule in matcher.rules().iter().rev() {
        present.insert(rule.command.clone());
        let key = (rule.command.clone(), rule.chords.clone(), rule.when.clone());
        let source =
            origins.get_mut(&key).and_then(Vec::pop).map(Source::User).unwrap_or(Source::Default);
        push(key.0, key.1, key.2, source);
    }
    for &(key, id) in LEGACY_FALLBACK_SHORTCUTS {
        let Ok(seq) = KeyChord::parse_sequence(key) else { continue };
        if matcher.fallback_removed(&seq[0], id)
            || matcher.rules().iter().any(|r| r.chords.starts_with(&seq))
        {
            continue;
        }
        let cmd = CommandId::from_static(id);
        present.insert(cmd.clone());
        push(cmd, seq, None, Source::Fallback);
    }
    for desc in builtins {
        if !present.contains(&desc.id) {
            push(desc.id, Vec::new(), None, Source::Unassigned);
        }
    }
    rows.sort_by(|a, b| a.label.cmp(&b.label).then(a.keys.cmp(&b.keys)));
    rows
}

fn resolve(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().context("No keyboard shortcuts directory.")?;
    ensure!(
        crate::file_access::regular(&parent.symlink_metadata()?, true),
        "Expected a regular keyboard shortcuts directory."
    );
    Ok(parent.canonicalize()?.join(path.file_name().context("No filename.")?))
}

fn read(path: &Path) -> Result<Option<String>> {
    use io::Read;
    use vsr_config::MAX_CONFIG_BYTES;
    let file = match crate::file_access::open_regular(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "Open the hard-linked file in the JSON editor.");
    }
    ensure!(meta.len() <= MAX_CONFIG_BYTES, "Keyboard shortcuts exceed 1 MiB.");
    let mut text = String::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= MAX_CONFIG_BYTES, "Keyboard shortcuts exceed 1 MiB.");
    Ok(Some(text))
}

impl Document {
    pub fn load(path: PathBuf) -> Result<Self> {
        let resolved = resolve(&path)?;
        let original = read(&resolved)?;
        Self::parse(path, resolved, original)
    }

    fn parse(path: PathBuf, resolved: PathBuf, original: Option<String>) -> Result<Self> {
        let raw = original.as_deref().unwrap_or(super::TEMPLATE);
        ensure!(
            raw.len() as u64 <= vsr_config::MAX_CONFIG_BYTES,
            "Keyboard shortcuts exceed 1 MiB."
        );
        let users: Vec<Keybinding> = parse_jsonc(raw)?;
        let mut matcher = KeybindingMatcher::with_defaults();
        matcher.extend_from_jsonc(raw)?;
        let rows = build_rows(&matcher, &users);
        Ok(Self { path, resolved, original, users, matcher, rows })
    }

    pub fn conflicts(&self, index: usize, keys: &[KeyChord]) -> Vec<&Row> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                (i != index
                    && !row.sequence.is_empty()
                    && (row.sequence.starts_with(keys) || keys.starts_with(&row.sequence)))
                .then_some(row)
            })
            .collect()
    }

    fn patched(&self, row: &Row, change: Change) -> Result<String> {
        let text = self.original.as_deref().unwrap_or(super::TEMPLATE);
        let layout = array_layout(text)?;
        ensure!(layout.items.len() == self.users.len(), "Keybinding list changed. Reload it.");
        let mut out = text.to_owned();
        let mut deleted = Vec::new();
        let mut append = Vec::new();
        let unbind = || Keybinding {
            key: row.keys.to_ascii_lowercase(),
            command: CommandId::new(format!("-{}", row.command)),
            when: row.when.clone(),
        };
        match change {
            Change::Assign(keys) => {
                let sequence = parse_keys(&keys)?;
                ensure!(sequence != row.sequence, "The binding has not changed.");
                let key = format_sequence(&sequence).to_ascii_lowercase();
                if let Source::User(index) = row.source {
                    let value = layout.items[index].value.clone();
                    let span = member_range(&text[value.clone()], "key")?.context("Missing key")?;
                    out.replace_range(
                        value.start + span.start..value.start + span.end,
                        &serde_json::to_string(&key)?,
                    );
                } else {
                    if matches!(row.source, Source::Default | Source::Fallback) {
                        append.push(unbind());
                    }
                    append.push(Keybinding {
                        key,
                        command: row.command.clone(),
                        when: row.when.clone(),
                    });
                }
            }
            Change::Remove => match row.source {
                Source::User(idx) => deleted.push(idx),
                Source::Default | Source::Fallback => append.push(unbind()),
                Source::Unassigned => bail!("No shortcut is assigned."),
            },
            Change::Reset => {
                for (index, b) in self.users.iter().enumerate() {
                    if command_of(b) == row.command.as_str() {
                        deleted.push(index);
                    }
                }
                ensure!(!deleted.is_empty(), "No overrides to reset.");
            }
        }
        // Trailing commas are allowed. Keep comments between entries and
        // trailing comments on the last existing line in their original place.
        for idx in deleted.into_iter().rev() {
            let item = &layout.items[idx];
            if let Some(comma) = item.comma {
                out.remove(comma);
            }
            out.replace_range(item.value.clone(), "");
        }
        if !append.is_empty() {
            return append_rules(text, &append);
        }
        Ok(out)
    }

    pub fn apply(&mut self, state: &mut VsrAppState, index: usize, change: Change) -> Result<()> {
        ensure!(state.paths.keybindings_path() == self.path, "Profile changed. Reload shortcuts.");
        let row = self.rows.get(index).context("Select a shortcut first.")?;
        let requested =
            if let Change::Assign(keys) = &change { Some(parse_keys(keys)?) } else { None };
        let output = self.patched(row, change)?;
        let new = Self::parse(self.path.clone(), self.resolved.clone(), Some(output))?;
        if let Some(keys) = requested {
            ensure!(
                new.matcher.rules().iter().any(|rule| rule.command == row.command
                    && rule.chords == keys
                    && rule.when == row.when),
                "A later removal cancels this binding. Review the JSON file."
            );
        }
        let path = resolve(&self.path)?;
        ensure!(path == self.resolved, "Keyboard shortcuts directory changed. Reload shortcuts.");
        ensure!(
            !state.tabs.iter().any(|tab| tab.is_dirty()
                && tab.file_path().is_some_and(|p| p == path || p == self.path)),
            "Save or revert the open keybindings.json first, then reload shortcuts."
        );
        let guard = vsr_workspace::EditorWrite::try_begin(&path)?;
        ensure!(
            read(&path)? == self.original,
            "Keyboard shortcuts changed on disk. Reload before editing."
        );
        guard.commit(new.original.as_deref().context("Missing edited shortcuts.")?.as_bytes())?;
        state.keybindings = new.matcher.clone();
        state.reload_clean_buffer(&path);
        *self = new;
        Ok(())
    }
}

/// Append validated entries without serializing existing JSONC, including
/// comments, unknown properties, trailing commas, BOM and line endings.
pub(crate) fn append_rules(text: &str, append: &[Keybinding]) -> Result<String> {
    let layout = array_layout(text)?;
    let mut out = text.to_owned();
    if !append.is_empty() {
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let indent = layout
            .items
            .first()
            .and_then(|first| text[layout.open..first.value.start].rsplit_once('\n'))
            .map(|(_, indent)| indent)
            .filter(|s| s.chars().all(|c| matches!(c, ' ' | '\t')))
            .unwrap_or("    ");
        let mut addition = String::new();
        if !text[..layout.close].ends_with('\n') {
            addition.push_str(newline);
        }
        for (i, binding) in append.iter().enumerate() {
            addition.push_str(indent);
            addition.push_str(&serde_json::to_string(binding)?);
            if i + 1 < append.len() {
                addition.push(',');
            }
            addition.push_str(newline);
        }
        out.insert_str(layout.close, &addition);
        if let Some(last) = layout.items.last().filter(|item| item.comma.is_none()) {
            out.insert(last.value.end, ',');
        }
    }
    Ok(out)
}
