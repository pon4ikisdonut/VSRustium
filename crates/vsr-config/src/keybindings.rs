use crate::context::{eval_when, ContextKeys};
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
        let invalid = || VsrError::Config(format!("invalid key chord: '{input}'"));
        let mut modifiers = Modifiers::default();
        let input = input.trim();
        if input == "+" {
            return Ok(Self { modifiers, key: "+".to_owned() });
        }
        let (parts, mut key) = match input.strip_suffix("++") {
            Some(prefix) => (prefix, Some("+".to_owned())),
            None => (input, None),
        };

        for raw_part in parts.split('+') {
            let part = raw_part.trim().to_ascii_lowercase();
            match part.as_str() {
                "ctrl" | "control" => modifiers.ctrl = true,
                "shift" => modifiers.shift = true,
                "alt" | "option" => modifiers.alt = true,
                "meta" | "cmd" | "win" | "super" => modifiers.meta = true,
                "" => return Err(invalid()),
                other if key.is_none() => key = Some(normalize_key(other)),
                _ => return Err(invalid()),
            }
        }

        let key = key.ok_or_else(invalid)?;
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
///
/// Prefixing `command` with `-` (e.g. `"-workbench.action.quickOpen"`) removes any
/// earlier matching rule for that command (matching VS Code unbinding semantics).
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeybindingMatcher {
    rules: Vec<CompiledKeybinding>,
    // Workbench fallbacks are evaluated only when the matcher has neither a
    // rule nor a prefix. Keep unconditional removals for that final step.
    removed: std::collections::HashSet<(KeyChord, String)>,
}

impl KeybindingMatcher {
    /// Compiles a list of keybindings into a matcher, applying `-command` unbindings
    /// and skipping unparseable entries.
    #[must_use]
    pub fn from_bindings(bindings: Vec<Keybinding>) -> Self {
        let mut matcher = Self::default();
        for binding in bindings {
            matcher.apply_binding(binding);
        }
        matcher
    }

    fn apply_binding(&mut self, binding: Keybinding) {
        let Ok(chords) = KeyChord::parse_sequence(&binding.key) else {
            return;
        };
        if let Some(target_cmd) = binding.command.as_str().strip_prefix('-') {
            if binding.when.is_none() && chords.len() == 1 {
                self.removed.insert((chords[0].clone(), target_cmd.to_owned()));
            }
            self.rules.retain(|rule| {
                let same_cmd = rule.command.as_str() == target_cmd;
                let same_chords = rule.chords == chords;
                let same_when = match &binding.when {
                    Some(w) => rule.when.as_deref() == Some(w.as_str()),
                    None => true,
                };
                !(same_cmd && same_chords && same_when)
            });
        } else {
            self.rules.push(CompiledKeybinding {
                chords,
                command: binding.command,
                when: binding.when,
            });
        }
    }

    /// Returns the default VS Code-compatible keybindings for VSRustium.
    #[must_use]
    pub fn with_defaults() -> Self {
        use vsr_core::command::{
            editor_groups as group, navigation_keys, selection_keys, terminal,
        };
        let split = Some("editorTextFocus && multipleEditorGroups");
        let panes = Some("terminalFocus && terminalSplitPaneActive && !terminalAltBuffer");
        let debug_stopped = Some("debugState == 'stopped' && !terminalFocus && !overlayVisible");
        let files_search = Some("!terminalFocus && !debugConsoleFocus && !overlayVisible");
        let switch_editor =
            Some("!terminalFocus && !debugConsoleFocus && !findWidgetVisible && !overlayVisible");
        let defaults = [
            ("ctrl+shift+p", "workbench.action.showCommands", None),
            ("f1", "workbench.action.showCommands", None),
            ("ctrl+p", "workbench.action.quickOpen", None),
            ("ctrl+shift+.", "breadcrumbs.focusAndSelect", Some("editorTextFocus")),
            ("ctrl+r", "workbench.action.openRecent", Some("!terminalFocus && !overlayVisible")),
            (
                "ctrl+shift+t",
                "workbench.action.reopenClosedEditor",
                Some("!terminalFocus && !overlayVisible"),
            ),
            ("ctrl+tab", "workbench.action.quickOpenPreviousRecentlyUsedEditor", switch_editor),
            ("ctrl+shift+tab", "workbench.action.quickOpenLeastRecentlyUsedEditor", switch_editor),
            ("alt+left", "workbench.action.navigateBack", switch_editor),
            ("alt+right", "workbench.action.navigateForward", switch_editor),
            ("ctrl+g", "workbench.action.gotoLine", None),
            ("ctrl+shift+o", "workbench.action.gotoSymbol", Some("editorTextFocus")),
            ("ctrl+t", "workbench.action.showAllSymbols", Some("editorTextFocus")),
            ("ctrl+s", "workbench.action.files.save", Some("!terminalFocus")),
            ("ctrl+shift+s", "workbench.action.files.saveAs", None),
            ("ctrl+o", "workbench.action.files.openFile", None),
            ("ctrl+k ctrl+o", "workbench.action.files.openFolder", Some("!terminalFocus")),
            ("ctrl+k s", "workbench.action.files.saveAll", Some("!terminalFocus")),
            (
                "ctrl+1",
                "workbench.action.focusFirstEditorGroup",
                Some("!terminalFocus && !overlayVisible"),
            ),
            (
                "ctrl+2",
                "workbench.action.focusSecondEditorGroup",
                Some("!terminalFocus && !overlayVisible"),
            ),
            (
                if cfg!(target_os = "macos") { "cmd+alt+0" } else { "shift+alt+0" },
                "workbench.action.toggleEditorGroupLayout",
                Some("editorTextFocus"),
            ),
            ("ctrl+k =", group::RESET, split),
            ("ctrl+k ctrl+m", group::MAXIMIZE, split),
            ("ctrl+k left", group::LEFT, split),
            ("ctrl+k right", group::RIGHT, split),
            ("ctrl+k up", group::UP, split),
            ("ctrl+k down", group::DOWN, split),
            ("ctrl+k ctrl+w", "workbench.action.closeAllEditors", Some("!terminalFocus")),
            ("ctrl+k u", "workbench.action.closeSavedEditors", Some("!terminalFocus")),
            ("ctrl+n", "workbench.action.files.newUntitledFile", None),
            ("ctrl+w", "workbench.action.closeActiveEditor", None),
            ("ctrl+b", "workbench.action.toggleSidebarVisibility", None),
            (
                "ctrl+shift+v",
                "markdown.showPreview",
                Some("editorTextFocus && editorLangId == 'markdown'"),
            ),
            (
                "ctrl+k v",
                "markdown.showPreviewToSide",
                Some("editorTextFocus && editorLangId == 'markdown'"),
            ),
            (
                "ctrl+shift+b",
                "workbench.action.tasks.build",
                Some("!terminalFocus && !overlayVisible"),
            ),
            ("ctrl+j", "workbench.action.togglePanel", None),
            (terminal::SPLIT_KEY, terminal::SPLIT, Some("terminalFocus && !terminalAltBuffer")),
            (terminal::NEXT_KEY, terminal::NEXT_PANE, panes),
            (terminal::PREVIOUS_KEY, terminal::PREVIOUS_PANE, panes),
            (if cfg!(target_os = "macos") { "Cmd+Alt+Down" } else { "Alt+Down" }, terminal::NEXT_PANE, panes),
            (if cfg!(target_os = "macos") { "Cmd+Alt+Up" } else { "Alt+Up" }, terminal::PREVIOUS_PANE, panes),
            ("ctrl+`", "workbench.action.terminal.toggleTerminal", None),
            (
                if cfg!(target_os = "macos") { "cmd+f" } else { "ctrl+f" },
                "workbench.action.terminal.focusFind",
                Some("terminalFocus && !terminalAltBuffer"),
            ),
            ("ctrl+,", "workbench.action.openSettings", None),
            ("ctrl+shift+e", "workbench.view.explorer", files_search),
            // Enter already opens the focused Explorer row on every platform.
            ("f2", "renameFile", Some("filesExplorerFocus")),
            // Retain the original command ID so existing unbindings still apply.
            ("ctrl+shift+f", "workbench.view.search", files_search),
            ("ctrl+shift+h", "workbench.action.replaceInFiles", files_search),
            ("ctrl+shift+g", "workbench.view.scm", None),
            ("ctrl+shift+d", "workbench.view.debug", None),
            ("ctrl+shift+x", "workbench.view.extensions", None),
            (
                "ctrl+f",
                "actions.find",
                Some("editorTextFocus || (findWidgetVisible && !terminalFocus && !overlayVisible)"),
            ),
            (
                selection_keys::FIND_IN_SELECTION,
                "toggleFindInSelection",
                Some("editorTextFocus || (findWidgetVisible && !terminalFocus && !debugConsoleFocus && !overlayVisible)"),
            ),
            (
                "ctrl+h",
                "editor.action.startFindReplaceAction",
                Some("editorTextFocus || (findWidgetVisible && !terminalFocus && !overlayVisible)"),
            ),
            ("ctrl+/", "editor.action.commentLine", Some("editorTextFocus")),
            ("ctrl+k ctrl+c", "editor.action.addCommentLine", Some("editorTextFocus")),
            ("ctrl+k ctrl+u", "editor.action.removeCommentLine", Some("editorTextFocus")),
            ("ctrl+shift+a", "editor.action.blockComment", Some("editorTextFocus")),
            ("shift+alt+a", "editor.action.blockComment", Some("editorTextFocus")),
            ("ctrl+shift+k", "editor.action.deleteLines", Some("editorTextFocus")),
            ("ctrl+l", "editor.action.selectLine", Some("editorTextFocus")),
            ("ctrl+shift+\\", "editor.action.jumpToBracket", Some("editorTextFocus")),
            ("ctrl+shift+[", "editor.fold", Some("editorTextFocus")),
            ("ctrl+shift+]", "editor.unfold", Some("editorTextFocus")),
            ("ctrl+k ctrl+[", "editor.foldRecursively", Some("editorTextFocus")),
            ("ctrl+k ctrl+]", "editor.unfoldRecursively", Some("editorTextFocus")),
            ("ctrl+k ctrl+1", "editor.foldLevel1", Some("editorTextFocus")),
            ("ctrl+k ctrl+2", "editor.foldLevel2", Some("editorTextFocus")),
            ("ctrl+k ctrl+3", "editor.foldLevel3", Some("editorTextFocus")),
            ("ctrl+k ctrl+4", "editor.foldLevel4", Some("editorTextFocus")),
            ("ctrl+k ctrl+5", "editor.foldLevel5", Some("editorTextFocus")),
            ("ctrl+k ctrl+6", "editor.foldLevel6", Some("editorTextFocus")),
            ("ctrl+k ctrl+7", "editor.foldLevel7", Some("editorTextFocus")),
            ("ctrl+k ctrl+0", "editor.foldAll", Some("editorTextFocus")),
            ("ctrl+k ctrl+j", "editor.unfoldAll", Some("editorTextFocus")),
            ("alt+up", "editor.action.moveLinesUpAction", Some("editorTextFocus")),
            ("alt+down", "editor.action.moveLinesDownAction", Some("editorTextFocus")),
            (selection_keys::COPY_UP, "editor.action.copyLinesUpAction", Some("editorTextFocus")),
            (selection_keys::EXPAND, "editor.action.smartSelect.expand", Some("editorTextFocus")),
            (selection_keys::SHRINK, "editor.action.smartSelect.shrink", Some("editorTextFocus")),
            (
                selection_keys::COPY_DOWN,
                "editor.action.copyLinesDownAction",
                Some("editorTextFocus"),
            ),
            (selection_keys::ABOVE, "editor.action.insertCursorAbove", Some("editorTextFocus")),
            (selection_keys::BELOW, "editor.action.insertCursorBelow", Some("editorTextFocus")),
            (
                selection_keys::ENDS,
                "editor.action.insertCursorAtEndOfEachLineSelected",
                Some("editorTextFocus"),
            ),
            #[cfg(target_os = "linux")]
            ("ctrl+shift+up", "editor.action.insertCursorAbove", Some("editorTextFocus")),
            #[cfg(target_os = "linux")]
            ("ctrl+shift+down", "editor.action.insertCursorBelow", Some("editorTextFocus")),
            ("ctrl+enter", "editor.action.insertLineAfter", Some("editorTextFocus")),
            ("ctrl+shift+enter", "editor.action.insertLineBefore", Some("editorTextFocus")),
            ("ctrl+d", "editor.action.addSelectionToNextFindMatch", Some("editorTextFocus")),
            (selection_keys::ALL, "editor.action.selectHighlights", Some("editorTextFocus")),
            (selection_keys::CHANGE_ALL, "editor.action.changeAll", Some("editorTextFocus")),
            ("ctrl+space", "editor.action.triggerSuggest", Some("editorTextFocus")),
            ("ctrl+shift+space", "editor.action.triggerSignatureHelp", Some("editorTextFocus")),
            ("ctrl+.", "editor.action.quickFix", Some("editorTextFocus")),
            ("f12", "editor.action.revealDefinition", Some("editorTextFocus")),
            ("alt+f12", "editor.action.peekDefinition", Some("editorTextFocus")),
            (navigation_keys::IMPLEMENTATION, "editor.action.goToImplementation", Some("editorTextFocus")),
            (navigation_keys::PEEK_IMPLEMENTATION, "editor.action.peekImplementation", Some("editorTextFocus")),
            ("f2", "editor.action.rename", Some("editorTextFocus")),
            ("shift+f12", "editor.action.findReferences", Some("editorTextFocus")),
            ("shift+alt+f", "editor.action.formatDocument", Some("editorTextFocus")),
            ("ctrl+z", "undo", Some("editorTextFocus")),
            ("ctrl+y", "redo", Some("editorTextFocus")),
            ("ctrl+shift+z", "redo", Some("editorTextFocus")),
            ("ctrl+a", "editor.action.selectAll", Some("editorTextFocus")),
            ("ctrl+k ctrl+t", "workbench.action.selectTheme", None),
            (
                "ctrl+k z",
                "workbench.action.toggleZenMode",
                Some("!terminalFocus && !overlayVisible"),
            ),
            (
                "f5",
                "workbench.action.debug.start",
                Some("!inDebugMode && !terminalFocus && !overlayVisible"),
            ),
            ("f5", "workbench.action.debug.continue", debug_stopped),
            (
                "shift+f5",
                "workbench.action.debug.stop",
                Some("inDebugMode && !terminalFocus && !overlayVisible"),
            ),
            ("f8", "editor.action.marker.nextInFiles", Some("editorTextFocus")),
            ("shift+f8", "editor.action.marker.prevInFiles", Some("editorTextFocus")),
            ("alt+f8", "editor.action.marker.next", Some("editorTextFocus")),
            ("shift+alt+f8", "editor.action.marker.prev", Some("editorTextFocus")),
            ("f9", "editor.debug.action.toggleBreakpoint", Some("editorTextFocus")),
            ("f10", "workbench.action.debug.stepOver", debug_stopped),
            ("f11", "workbench.action.debug.stepInto", debug_stopped),
            ("shift+f11", "workbench.action.debug.stepOut", debug_stopped),
            (
                "f11",
                "workbench.action.toggleFullScreen",
                Some("!inDebugMode && !terminalFocus && !overlayVisible"),
            ),
        ];

        let mut bindings: Vec<Keybinding> = defaults
            .into_iter()
            .map(|(key, cmd, when)| Keybinding {
                key: key.to_owned(),
                command: CommandId::from_static(cmd),
                when: when.map(str::to_owned),
            })
            .collect();
        bindings.push(Keybinding {
            key: "ctrl+k ctrl+s".to_owned(),
            command: CommandId::from_static("workbench.action.openGlobalKeybindings"),
            when: None,
        });
        Self::from_bindings(bindings)
    }

    /// Merges user overrides (including `-command` unbinding entries) on top of existing rules.
    pub fn extend_from_jsonc(&mut self, input: &str) -> Result<usize> {
        let user_bindings: Vec<Keybinding> = parse_jsonc(input)?;
        let count = user_bindings.len();
        for binding in user_bindings {
            self.apply_binding(binding);
        }
        Ok(count)
    }

    /// Matches a chord sequence ignoring `when` clauses (backwards-compatible helper).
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

    /// Matches a chord sequence enforcing VS Code `when` clauses via [`eval_when`].
    #[must_use]
    pub fn match_chords_with_context(
        &self,
        sequence: &[KeyEventSpec],
        ctx: &ContextKeys,
    ) -> Option<&CommandId> {
        if sequence.is_empty() {
            return None;
        }
        for rule in self.rules.iter().rev() {
            if rule.chords.len() != sequence.len() {
                continue;
            }
            if !rule.chords.iter().zip(sequence.iter()).all(|(chord, ev)| chord.matches(ev)) {
                continue;
            }
            if let Some(when_expr) = rule.when.as_deref() {
                if !eval_when(when_expr, ctx) {
                    continue;
                }
            }
            return Some(&rule.command);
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

    /// Returns `true` if `sequence` is a strict prefix of any active binding matching `ctx`.
    #[must_use]
    pub fn has_prefix_with_context(&self, sequence: &[KeyEventSpec], ctx: &ContextKeys) -> bool {
        if sequence.is_empty() {
            return false;
        }
        self.rules.iter().any(|rule| {
            if rule.chords.len() <= sequence.len() {
                return false;
            }
            if !rule.chords.iter().zip(sequence.iter()).all(|(chord, ev)| chord.matches(ev)) {
                return false;
            }
            rule.when.as_deref().is_none_or(|expr| eval_when(expr, ctx))
        })
    }

    /// Whether an unconditional negative command also suppresses a built-in
    /// fallback for this exact chord. Later positive rules still take priority.
    #[must_use]
    pub fn fallback_removed(&self, chord: &KeyChord, command: &str) -> bool {
        !self.removed.is_empty() && self.removed.contains(&(chord.clone(), command.to_owned()))
    }

    /// Returns all currently compiled rules (useful for Keyboard Shortcuts UI).
    #[must_use]
    pub fn rules(&self) -> &[CompiledKeybinding] {
        &self.rules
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
    if let Some(raw) = crate::files::optional(path)? {
        let _ = matcher.extend_from_jsonc(&raw)?;
    }
    Ok(matcher)
}

/// Saves user keybinding entries as pretty-printed JSON, creating parent directories if needed.
pub fn save_keybindings(path: &Path, bindings: &[Keybinding]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| VsrError::io_path(parent, e))?;
    }
    let json = serde_json::to_string_pretty(bindings).map_err(|e| VsrError::Json(e.to_string()))?;
    std::fs::write(path, format!("{json}\n")).map_err(|e| VsrError::io_path(path, e))
}
