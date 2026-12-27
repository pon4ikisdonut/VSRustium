use crate::jsonc::parse_jsonc;
use serde::{Deserialize, Serialize};
use std::path::Path;
use vsr_core::{CommandId, Result, VsrError};

/// Keyboard modifier flags for a key chord.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Modifiers {
    #[must_use]
    pub const fn none() -> Self {
        Self { ctrl: false, shift: false, alt: false, meta: false }
    }
}

/// A single key chord in VS Code format (e.g., `ctrl+shift+p` or `` ctrl+` ``).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyChord {
    pub modifiers: Modifiers,
    pub key: String,
}

impl KeyChord {
    /// Parses a single chord such as `"ctrl+shift+p"`, `"alt+up"`, or `"ctrl+`"`.
    pub fn parse(input: &str) -> Result<Self> {
        let mut modifiers = Modifiers::default();
        let mut key: Option<String> = None;

        for raw_part in input.split('+') {
            let part = raw_part.trim().to_ascii_lowercase();
            if part.is_empty() {
                // Handle literal `+` key like `ctrl++`.
                key = Some("+".to_owned());
                continue;
            }
            match part.as_str() {
                "ctrl" | "control" => modifiers.ctrl = true,
                "shift" => modifiers.shift = true,
                "alt" | "option" => modifiers.alt = true,
                "meta" | "cmd" | "win" | "super" => modifiers.meta = true,
                other => key = Some(normalize_key(other)),
            }
        }

        let key = key.ok_or_else(|| VsrError::Config(format!("invalid key chord: '{input}'")))?;
        Ok(Self { modifiers, key })
    }

    /// Parses a sequence of space-separated chords (e.g., `"ctrl+k ctrl+s"`).
    pub fn parse_sequence(input: &str) -> Result<Vec<Self>> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(VsrError::Config("empty keybinding sequence".to_owned()));
        }
        trimmed.split_whitespace().map(Self::parse).collect()
    }

    /// Checks whether this chord matches an incoming key event specification.
    #[must_use]
    pub fn matches(&self, event: &KeyEventSpec) -> bool {
        self.modifiers == event.modifiers && self.key == normalize_key(&event.key)
    }
}

fn normalize_key(key: &str) -> String {
    match key.trim().to_ascii_lowercase().as_str() {
        "escape" => "esc".to_owned(),
        "return" => "enter".to_owned(),
        "backquote" | "grave" => "`".to_owned(),
        "comma" => ",".to_owned(),
        "period" => ".".to_owned(),
        "slash" => "/".to_owned(),
        "backslash" => "\\".to_owned(),
        "minus" => "-".to_owned(),
        "equal" => "=".to_owned(),
        "spacebar" => "space".to_owned(),
        other => other.to_owned(),
    }
}

/// Incoming keyboard event used for matching against bound chords.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEventSpec {
    pub modifiers: Modifiers,
    pub key: String,
}

impl KeyEventSpec {
    #[must_use]
    pub fn new(modifiers: Modifiers, key: impl Into<String>) -> Self {
        Self { modifiers, key: key.into() }
    }
}

/// A single entry in VS Code `keybindings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keybinding {
    pub key: String,
    pub command: CommandId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

/// Parsed keybinding rule supporting multi-chord sequences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledKeybinding {
    pub chords: Vec<KeyChord>,
    pub command: CommandId,
    pub when: Option<String>,
}

/// Matches incoming keyboard chords against VS Code-style keybindings.
#[derive(Debug, Clone, Default)]
pub struct KeybindingMatcher {
    rules: Vec<CompiledKeybinding>,
}

impl KeybindingMatcher {
    /// Compiles a list of keybindings into a matcher, skipping unparseable entries.
    #[must_use]
    pub fn from_bindings(bindings: Vec<Keybinding>) -> Self {
        let mut rules = Vec::with_capacity(bindings.len());
        for binding in bindings {
            if let Ok(chords) = KeyChord::parse_sequence(&binding.key) {
                rules.push(CompiledKeybinding {
                    chords,
                    command: binding.command,
                    when: binding.when,
                });
            }
        }
        Self { rules }
    }

    /// Returns the default VS Code-compatible keybindings for VSRustium.
    #[must_use]
    pub fn with_defaults() -> Self {
        let defaults = [
            ("ctrl+shift+p", "workbench.action.showCommands"),
            ("f1", "workbench.action.showCommands"),
            ("ctrl+p", "workbench.action.quickOpen"),
            ("ctrl+s", "workbench.action.files.save"),
            ("ctrl+shift+s", "workbench.action.files.saveAs"),
            ("ctrl+o", "workbench.action.files.openFile"),
            ("ctrl+n", "workbench.action.files.newUntitledFile"),
            ("ctrl+w", "workbench.action.closeActiveEditor"),
            ("ctrl+b", "workbench.action.toggleSidebarVisibility"),
            ("ctrl+j", "workbench.action.togglePanel"),
            ("ctrl+`", "workbench.action.terminal.toggleTerminal"),
            ("ctrl+,", "workbench.action.openSettings"),
            ("ctrl+shift+e", "workbench.view.explorer"),
            ("ctrl+shift+f", "workbench.view.search"),
            ("ctrl+shift+g", "workbench.view.scm"),
            ("ctrl+shift+d", "workbench.view.debug"),
            ("ctrl+shift+x", "workbench.view.extensions"),
            ("ctrl+f", "actions.find"),
            ("ctrl+h", "editor.action.startFindReplaceAction"),
            ("ctrl+/", "editor.action.commentLine"),
            ("ctrl+z", "undo"),
            ("ctrl+y", "redo"),
            ("ctrl+shift+z", "redo"),
            ("ctrl+a", "editor.action.selectAll"),
            ("ctrl+k ctrl+t", "workbench.action.selectTheme"),
            ("ctrl+k ctrl+s", "workbench.action.openGlobalKeybindings"),
            ("f11", "workbench.action.toggleFullScreen"),
        ];

        let bindings = defaults
            .into_iter()
            .map(|(key, cmd)| Keybinding {
                key: key.to_owned(),
                command: CommandId::from_static(cmd),
                when: None,
            })
            .collect();
        Self::from_bindings(bindings)
    }

    /// Merges user overrides on top of existing rules (later entries take precedence).
    pub fn extend_from_jsonc(&mut self, input: &str) -> Result<usize> {
        let user_bindings: Vec<Keybinding> = parse_jsonc(input)?;
        let count = user_bindings.len();
        for binding in user_bindings {
            if let Ok(chords) = KeyChord::parse_sequence(&binding.key) {
                self.rules.push(CompiledKeybinding {
                    chords,
                    command: binding.command,
                    when: binding.when,
                });
            }
        }
        Ok(count)
    }

    /// Matches a single chord (or chord history suffix), returning the last matching command ID.
    #[must_use]
    pub fn match_chords(&self, sequence: &[KeyEventSpec]) -> Option<&CommandId> {
        if sequence.is_empty() {
            return None;
        }
        for rule in self.rules.iter().rev() {
            if rule.chords.len() == sequence.len()
                && rule.chords.iter().zip(sequence.iter()).all(|(chord, ev)| chord.matches(ev))
            {
                return Some(&rule.command);
            }
        }
        None
    }

    /// Returns `true` if `sequence` is a strict prefix of any multi-chord binding.
    #[must_use]
    pub fn has_prefix(&self, sequence: &[KeyEventSpec]) -> bool {
        if sequence.is_empty() {
            return false;
        }
        self.rules.iter().any(|rule| {
            rule.chords.len() > sequence.len()
                && rule.chords.iter().zip(sequence.iter()).all(|(chord, ev)| chord.matches(ev))
        })
    }

    /// Returns the number of compiled rules.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// Returns `true` if there are no compiled rules.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

/// Loads keybindings from a JSONC file, returning defaults if the file does not exist.
pub fn load_keybindings(path: &Path) -> Result<KeybindingMatcher> {
    let mut matcher = KeybindingMatcher::with_defaults();
    if path.exists() {
        let raw = std::fs::read_to_string(path).map_err(|e| VsrError::io_path(path, e))?;
        let _ = matcher.extend_from_jsonc(&raw)?;
    }
    Ok(matcher)
}
