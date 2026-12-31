//! `eframe::App` shell wiring global shortcuts, theme visuals, async drainage, and layout panels.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use vsr_core::command::terminal;

use egui::{Context, Event, Key};
use vsr_config::{
    ContextKeys, KeyChord, KeyEventSpec, KeybindingMatcher, Modifiers as KeybindingModifiers,
};

use crate::actions::execute_command;
use crate::fonts::install_fonts;
use crate::state::{navigation, Overlay, PanelTab, VsrAppState};
use crate::theme::apply_egui_visuals;
use crate::ui::{activity_bar, editor_area, overlays, panel, sidebar, status_bar, title_bar};

mod autosave;
mod input_queue;
pub(crate) mod mru;
pub(crate) mod surface;
pub(crate) mod zen;

const KEY_CHORD_TIMEOUT: Duration = Duration::from_secs(2);

// These shortcuts existed before the default keybinding table was complete. Defaults
// always take precedence; this list is only a compatibility fallback for the others.
pub(crate) const LEGACY_FALLBACK_SHORTCUTS: &[(&str, &str)] = &[
    ("ctrl+shift+m", "workbench.actions.view.problems"),
    ("ctrl+shift+`", "workbench.action.terminal.new"),
    ("ctrl+\\", "workbench.action.splitEditor"),
    ("ctrl+=", "workbench.action.zoomIn"),
    ("ctrl+-", "workbench.action.zoomOut"),
    ("ctrl+0", "workbench.action.zoomReset"),
    ("ctrl+q", "workbench.action.quit"),
    ("alt+z", "editor.action.toggleWordWrap"),
];

/// Top-level `eframe::App` holding the headless [`VsrAppState`].
pub struct VsrApp {
    pub state: VsrAppState,
    last_theme_name: String,
    default_keybindings: KeybindingMatcher,
    pending_chords: Vec<KeyEventSpec>,
    pending_chord_since: Option<Instant>,
    input: input_queue::OrderedInput,
    desktop: bool,
    session_remote: bool,
    session_root: Option<std::path::PathBuf>,
    session_preference: crate::session::Preference,
    saved_session: u64,
    last_checkpoint: Instant,
    autosave: autosave::Tracker,
    updates: crate::updates::Controller,
}

impl VsrApp {
    pub fn new_desktop(cc: &eframe::CreationContext<'_>, mut state: VsrAppState) -> Self {
        crate::session::begin(&mut state);
        let mut app = Self::new(cc, state);
        app.desktop = true;
        app
    }

    fn sync_workspace(&mut self) {
        if !self.desktop {
            return;
        }
        let remote = self.state.remote.is_mounted();
        if self.session_root.as_ref() != self.state.workspace_id() || remote != self.session_remote
        {
            self.session_remote = remote;
            crate::session::begin(&mut self.state);
            self.session_root = self.state.workspace_id().cloned();
            self.session_preference = crate::session::Preference::new(&self.state);
            self.saved_session = 0;
        } else if self.session_preference.sync(&mut self.state) {
            self.saved_session = 0;
        }
    }

    fn checkpoint(&mut self, ctx: &Context) {
        if !self.state.hot_exit_enabled || self.state.should_quit {
            return;
        }
        if let Err(err) = self.update_checkpoint(ctx) {
            self.state.hot_exit_enabled = false;
            self.state
                .toast(vsr_core::NotificationLevel::Error, format!("Hot exit disabled: {err}"));
        }
    }

    fn update_checkpoint(&mut self, ctx: &Context) -> anyhow::Result<()> {
        use crate::session::Progress;
        let interval = Duration::from_secs(2);
        if let Some(owner) = &self.state.session_lock {
            match owner.poll()? {
                Progress::Idle => {}
                Progress::Saved(key) => self.saved_session = key,
                Progress::Writing => {
                    // A completed writer repaints immediately. Recover even if
                    // the worker stopped before it could send the notification.
                    ctx.request_repaint_after(interval);
                    return Ok(());
                }
            }
        }
        let key = crate::session::fingerprint(&self.state);
        if key == self.saved_session {
            return Ok(());
        }
        if let Some(wait) = interval.checked_sub(self.last_checkpoint.elapsed()) {
            ctx.request_repaint_after(wait);
            return Ok(());
        }
        crate::session::start_checkpoint(&self.state, ctx, key)?;
        self.last_checkpoint = Instant::now();
        self.state.checkpoint_breakpoints(true);
        ctx.request_repaint_after(interval);
        Ok(())
    }

    /// Creates a new `VsrApp`, installing system fonts, theme visuals, and repaint hook.
    pub fn new(cc: &eframe::CreationContext<'_>, mut state: VsrAppState) -> Self {
        state.open_startup_editor();
        let preferred_mono = state.settings.editor_font_family.as_deref();
        let loaded = install_fonts(&cc.egui_ctx, preferred_mono);
        if let Some(mono) = loaded.mono_path {
            state
                .log_buffer
                .push_info("fonts", format!("Loaded monospace font {}", mono.display()));
        }

        let ctx_clone = cc.egui_ctx.clone();
        state.set_repaint_callback(Arc::new(move || {
            ctx_clone.request_repaint();
        }));

        apply_egui_visuals(&cc.egui_ctx, &state.palette);
        let last_theme_name = state.theme.name.clone();
        Self {
            desktop: false,
            session_remote: state.remote.is_mounted(),
            session_root: state.workspace_id().cloned(),
            session_preference: crate::session::Preference::new(&state),
            state,
            last_theme_name,
            default_keybindings: KeybindingMatcher::with_defaults(),
            pending_chords: Vec::new(),
            pending_chord_since: None,
            input: input_queue::OrderedInput::default(),
            saved_session: 0,
            last_checkpoint: Instant::now(),
            autosave: autosave::Tracker::default(),
            updates: crate::updates::Controller::default(),
        }
    }

    fn handle_global_shortcuts(&mut self, ctx: &Context) {
        self.input.restore_tab(ctx);
        let preview_release = self.input.unpaired_preview_release(ctx);
        if modal_input_active(&self.state, ctx) || crate::keybindings::capture(&self.state, ctx) {
            self.cancel_zen_escape();
            self.state.mru.cancel();
            self.pending_chords.clear();
            self.pending_chord_since = None;
            return;
        }
        if self.state.editor_focused
            && !self.state.terminal_focused
            && !self.state.find_bar.open
            && self.state.dragged_tab_id.is_none()
            && !editing_text_field(ctx)
            && crate::state::markers::details(&self.state).is_some()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            crate::state::markers::dismiss(&mut self.state);
            self.cancel_zen_escape();
        }
        self.begin_switch(ctx);
        if sidebar::explorer_focused(&self.state, ctx) {
            self.cancel_zen_escape();
        } else {
            self.zen_escape(ctx);
        }
        // Cancel the drag before Escape reaches a keybinding or an open find field.
        if self.state.dragged_tab_id.is_some()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            self.state.dragged_tab_id = None;
        }
        if self.pending_chord_since.is_some_and(|since| since.elapsed() > KEY_CHORD_TIMEOUT) {
            self.pending_chords.clear();
            self.pending_chord_since = None;
        }
        self.resolve_chord_copy(ctx);

        let (events, frame_modifiers) = ctx.input(|input| (input.events.clone(), input.modifiers));
        let mut consumed = vec![false; events.len()];

        for (index, event) in events.iter().enumerate() {
            // The previous shortcut in this batch may have opened a dialog.
            if self.state.overlay != Overlay::None || self.state.lsp_picker_open() {
                break;
            }
            // Only recover the Markdown preview shortcut. A release must
            // never run a different binding, start a chord or emulate Paste.
            if preview_release == Some(index) {
                let Event::Key { key: Key::V, pressed: false, modifiers, .. } = event else {
                    continue;
                };
                if !self.pending_chords.is_empty()
                    || self.state.dragged_tab_id.is_some()
                    || editing_text_field(ctx)
                    || self
                        .state
                        .active_doc()
                        .is_none_or(|doc| doc.language != vsr_core::LanguageId::Markdown)
                {
                    continue;
                }
                let context = context_keys(&self.state);
                let key = key_event_spec(Key::V, *modifiers);
                if context.is_truthy("editorTextFocus")
                    && self
                        .state
                        .keybindings
                        .match_chords_with_context(&[key], &context)
                        .is_some_and(|command| command.as_str() == "markdown.showPreview")
                {
                    execute_command(&mut self.state, ctx, "markdown.showPreview");
                    consumed[index] = true;
                }
                continue;
            }
            let (key, modifiers) = match event {
                Event::Key { key, pressed: true, modifiers, .. } => (*key, *modifiers),
                _ if shifted_clipboard(frame_modifiers) => {
                    let Some(key) = input_queue::clipboard_key(event) else { continue };
                    if editing_text_field(ctx) {
                        continue;
                    }
                    (key, frame_modifiers)
                }
                _ => continue,
            };

            let mut candidates = key_event_specs(key, modifiers);
            let files = sidebar::explorer_focused(&self.state, ctx);
            let mut context = context_keys(&self.state)
                .with_bool("filesExplorerFocus", files)
                .with_bool("explorerViewletFocus", files)
                .with_bool("listFocus", files);
            if editing_text_field(ctx) {
                context =
                    context.with_bool("editorTextFocus", false).with_bool("terminalFocus", false);
            }
            if let Some(base) =
                bracket_shortcut(event).filter(|_| context.is_truthy("editorTextFocus"))
            {
                // Keep explicit logical-key bindings ahead of a physical fallback.
                // An explicit Cmd binding also wins over the Ctrl alias on macOS.
                let mut unshifted = key_event_specs(base, modifiers);
                if modifiers.mac_cmd && !modifiers.ctrl {
                    unshifted.reverse();
                }
                if key == base {
                    candidates = unshifted;
                } else {
                    candidates.extend(unshifted);
                }
            }
            let pending = self.pending_chords.clone();
            let Some(dispatch) =
                find_dispatch(&self.state.keybindings, &pending, &candidates, &context)
            else {
                self.pending_chords.clear();
                self.pending_chord_since = None;
                if let Some(command) =
                    legacy_command(&candidates, &self.state.keybindings, &self.default_keybindings)
                {
                    execute_command(&mut self.state, ctx, command);
                    mark_consumed(&events, &mut consumed, index);
                } else if !matches!(event, Event::Paste(_) | Event::Copy)
                    && should_consume_inactive_editor_chord(
                        &candidates,
                        &self.default_keybindings,
                        &context,
                    )
                {
                    // The editor widget has legacy editing handlers of its own. Do not
                    // let an unbound or inactive default chord bypass the matcher, but
                    // leave terminal/find/overlay input alone.
                    mark_consumed(&events, &mut consumed, index);
                }
                continue;
            };

            match dispatch {
                Dispatch::Command(command) => {
                    self.pending_chords.clear();
                    self.pending_chord_since = None;
                    // A held split shortcut must not spawn a process per repeat.
                    if command == terminal::SPLIT
                        && matches!(event, Event::Key { repeat: true, .. })
                    {
                        mark_consumed(&events, &mut consumed, index);
                        continue;
                    }
                    if matches!(command.as_str(), navigation::BACK | navigation::FORWARD)
                        && !self.can_switch(ctx)
                    {
                        continue;
                    }
                    if mru::is_tab(event) && mru::command(&command) {
                        if self.input.tab_owned_by_widget || !self.can_switch(ctx) {
                            continue;
                        }
                        mru::step(&mut self.state, &command);
                    } else {
                        self.state.mru.cancel();
                        execute_command(&mut self.state, ctx, &command);
                    }
                    mark_consumed(&events, &mut consumed, index);
                }
                Dispatch::Prefix(sequence) => {
                    self.state.mru.cancel();
                    self.input.begin_chord(&self.state, &sequence, &context);
                    self.pending_chords = sequence;
                    self.pending_chord_since = Some(Instant::now());
                    mark_consumed(&events, &mut consumed, index);
                }
            }
        }

        if consumed.iter().any(|value| *value) {
            ctx.input_mut(|input| retain_unconsumed_events(&mut input.events, &consumed));
        }

        self.finish_switch(ctx);
        // Escape closes floating find bar when no modal overlay is active
        if self.state.find_bar.open
            && self.state.terminal_find.is_none()
            && matches!(self.state.overlay, Overlay::None)
            && ctx.input(|i| i.key_pressed(Key::Escape))
        {
            self.state.find_bar.open = false;
            self.state.editor_focused = true;
        }
    }
}

// On macOS egui's command is Cmd. Physical Ctrl produces regular key events.
pub(crate) fn shifted_clipboard(modifiers: egui::Modifiers) -> bool {
    modifiers.command && modifiers.shift && !modifiers.alt
}

#[derive(Debug, PartialEq, Eq)]
enum Dispatch {
    Command(String),
    Prefix(Vec<KeyEventSpec>),
}

pub(crate) fn terminal_pane_chord(command: &str) -> bool {
    matches!(command, terminal::SPLIT | terminal::NEXT_PANE | terminal::PREVIOUS_PANE)
}

/// These defaults must not preempt longer user bindings. The menu and
/// palette also consult this rule before advertising the shorter binding.
pub(crate) fn prefers_longer_chord(command: &str) -> bool {
    matches!(
        command,
        zen::TOGGLE | "editor.action.goToImplementation" | "editor.action.peekImplementation"
    ) || crate::ui::code_editor::commands::is_fold_chord(command)
        || vsr_core::command::editor_groups::has_chord(command)
        || terminal_pane_chord(command)
}

/// Finds an exact binding or an active prefix for the current chord candidates.
///
/// A pending prefix is tried first. If it cannot be completed, the current chord is
/// also considered on its own so a failed chord does not swallow a new shortcut.
fn find_dispatch(
    matcher: &KeybindingMatcher,
    pending: &[KeyEventSpec],
    candidates: &[KeyEventSpec],
    context: &ContextKeys,
) -> Option<Dispatch> {
    for candidate in candidates {
        let sequence = chord_sequence(pending, candidate);
        if let Some(command) = matched_command(matcher, &sequence, context) {
            let longer = prefers_longer_chord(&command);
            if !pending.is_empty() && longer && matcher.has_prefix_with_context(&sequence, context)
            {
                return Some(Dispatch::Prefix(sequence));
            }
            // Existing user chords can predate these single-key defaults.
            // On macOS a Cmd+F event may start a binding spelled Ctrl+F.
            if pending.is_empty()
                && (longer
                    || (candidate.key == "tab" && mru::command(&command))
                    || matches!(
                        (candidate.key.as_str(), command.as_str()),
                        ("\\", "editor.action.jumpToBracket")
                            | ("[", "editor.fold")
                            | ("]", "editor.unfold")
                    )
                    || (candidate.modifiers.alt
                        && matches!(
                            (candidate.key.as_str(), command.as_str()),
                            ("left", navigation::BACK) | ("right", navigation::FORWARD)
                        ))
                    || (candidate.key == "f" && command == "workbench.action.terminal.focusFind")
                    || (candidate.key == "f" && command == "workbench.view.search")
                    || (candidate.key == "h" && command == "workbench.action.replaceInFiles"))
            {
                if let Some(prefix) = candidates.iter().find(|&key| {
                    matcher.has_prefix_with_context(std::slice::from_ref(key), context)
                }) {
                    return Some(Dispatch::Prefix(vec![prefix.clone()]));
                }
            }
            return Some(Dispatch::Command(command));
        }
    }

    let active_prefix = |start: &[KeyEventSpec]| {
        candidates.iter().find_map(|candidate| {
            let sequence = chord_sequence(start, candidate);
            matcher
                .has_prefix_with_context(&sequence, context)
                .then_some(Dispatch::Prefix(sequence))
        })
    };
    if !pending.is_empty() {
        for candidate in candidates {
            if let Some(command) =
                matched_command(matcher, std::slice::from_ref(candidate), context)
            {
                // A failed chord must not launch a new shell or redirect
                // input while a user chord can still continue or restart.
                if terminal_pane_chord(&command) {
                    if let Some(prefix) = active_prefix(pending).or_else(|| active_prefix(&[])) {
                        return Some(prefix);
                    }
                }
                return Some(Dispatch::Command(command));
            }
        }
    }

    active_prefix(pending).or_else(|| if pending.is_empty() { None } else { active_prefix(&[]) })
}

fn matched_command(
    matcher: &KeybindingMatcher,
    sequence: &[KeyEventSpec],
    context: &ContextKeys,
) -> Option<String> {
    matcher.match_chords_with_context(sequence, context).map(|command| command.as_str().to_owned())
}

fn chord_sequence(pending: &[KeyEventSpec], candidate: &KeyEventSpec) -> Vec<KeyEventSpec> {
    let mut sequence = Vec::with_capacity(pending.len() + 1);
    sequence.extend_from_slice(pending);
    sequence.push(candidate.clone());
    sequence
}

/// Converts an egui key and its modifiers to the configuration crate's representation.
///
/// Egui's `command` is treated as Ctrl for the existing VS Code-style shortcuts, while
/// `mac_cmd` is preserved as `meta`. Dispatch also tries platform aliases where needed.
fn key_event_spec(key: Key, modifiers: egui::Modifiers) -> KeyEventSpec {
    KeyEventSpec::new(
        KeybindingModifiers {
            ctrl: modifiers.ctrl || modifiers.command,
            shift: modifiers.shift,
            alt: modifiers.alt,
            meta: modifiers.mac_cmd,
        },
        keybinding_key(key),
    )
}

// A shifted key may arrive as |, {, } or another layout's logical key.
// Never infer an ANSI key from a known different physical key or AltGr.
fn bracket_shortcut(event: &Event) -> Option<Key> {
    let Event::Key { key, physical_key, pressed: true, modifiers, .. } = *event else {
        return None;
    };
    if (!modifiers.ctrl && !modifiers.command) || !modifiers.shift || modifiers.alt {
        return None;
    }
    match (key, physical_key) {
        (Key::Backslash | Key::OpenBracket | Key::CloseBracket, _) => Some(key),
        (_, Some(base @ (Key::Backslash | Key::OpenBracket | Key::CloseBracket))) => Some(base),
        (Key::Pipe, None) => Some(Key::Backslash),
        (Key::OpenCurlyBracket, None) => Some(Key::OpenBracket),
        (Key::CloseCurlyBracket, None) => Some(Key::CloseBracket),
        _ => None,
    }
}

fn key_event_specs(key: Key, modifiers: egui::Modifiers) -> Vec<KeyEventSpec> {
    let key_name = keybinding_key(key);
    let mut specs = Vec::new();

    if modifiers.mac_cmd && !modifiers.ctrl {
        // On macOS Cmd is both egui's `command` and `mac_cmd`. Existing defaults use
        // Ctrl, whereas custom bindings may explicitly use Cmd/meta; try both without
        // inventing a Ctrl+Cmd chord that the user did not press. Ctrl+Tab
        // uses physical Control and must not shadow a user's Cmd+Tab.
        if key != Key::Tab {
            specs.push(KeyEventSpec::new(
                KeybindingModifiers {
                    ctrl: true,
                    shift: modifiers.shift,
                    alt: modifiers.alt,
                    meta: false,
                },
                key_name.clone(),
            ));
        }
        specs.push(KeyEventSpec::new(
            KeybindingModifiers {
                ctrl: false,
                shift: modifiers.shift,
                alt: modifiers.alt,
                meta: true,
            },
            key_name,
        ));
    } else {
        specs.push(key_event_spec(key, modifiers));
        if modifiers.mac_cmd {
            let alternate = KeyEventSpec::new(
                KeybindingModifiers {
                    ctrl: modifiers.ctrl,
                    shift: modifiers.shift,
                    alt: modifiers.alt,
                    meta: true,
                },
                key_name,
            );
            if !specs.contains(&alternate) {
                specs.push(alternate);
            }
        }
    }

    specs
}

/// Uses VS Code spellings for punctuation, where egui's `Key::name` is descriptive.
pub(crate) fn keybinding_key(key: Key) -> String {
    let name = match key {
        Key::ArrowDown => "down",
        Key::ArrowLeft => "left",
        Key::ArrowRight => "right",
        Key::ArrowUp => "up",
        Key::Num0 => "0",
        Key::Escape => "esc",
        Key::Space => "space",
        Key::Colon => ":",
        Key::Comma => ",",
        Key::Minus => "-",
        Key::Period => ".",
        Key::Plus => "+",
        Key::Equals => "=",
        Key::Semicolon => ";",
        Key::Backslash => "\\",
        Key::Slash => "/",
        Key::Pipe => "|",
        Key::Questionmark => "?",
        Key::Exclamationmark => "!",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::OpenCurlyBracket => "{",
        Key::CloseCurlyBracket => "}",
        Key::Backtick => "`",
        Key::Quote => "'",
        _ => return key.name().to_ascii_lowercase(),
    };
    name.to_owned()
}

/// The title bar and editor render before dialogs, which own the same input queue.
pub(crate) fn modal_input_active(state: &VsrAppState, ctx: &Context) -> bool {
    state.overlay != Overlay::None
        || state.lsp_picker_open()
        || ctx.memory(|memory| memory.top_modal_layer().is_some())
}

/// A sidebar or popup field may have claimed focus since the last editor click.
pub(crate) fn editing_text_field(ctx: &Context) -> bool {
    ctx.memory(|m| m.focused()).is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some())
}

// Moving between the source and its live preview stays within the
// editor area and must not trigger files.autoSave = onFocusChange.
fn editor_area_focused(state: &VsrAppState, ctx: &Context) -> bool {
    (state.editor_focused || crate::preview::side::focused(state))
        && !state.terminal_focused
        && !state.debug_console_focused
        && !editing_text_field(ctx)
        && state.active_doc().is_some()
}

/// Builds the context keys understood by VS Code-style `when` expressions.
fn context_keys(state: &VsrAppState) -> ContextKeys {
    let lsp_picker_open = state.lsp_picker_open();
    let overlay_open = !matches!(state.overlay, Overlay::None) || lsp_picker_open;
    let terminal_focus = state.terminal_focused
        && state.panel_visible
        && state.active_panel_tab == PanelTab::Terminal
        && !overlay_open;
    let debug_console_focus = state.debug_console_focused
        && state.panel_visible
        && state.active_panel_tab == PanelTab::DebugConsole
        && !overlay_open;
    let editor_focus = state.editor_focused
        && !state.terminal_focused
        && !debug_console_focus
        && !state.find_bar.open
        && !overlay_open
        && state.active_doc().is_some();
    let in_quick_open = matches!(
        state.overlay,
        Overlay::QuickOpen
            | Overlay::QuickOpenRoots(_)
            | Overlay::QuickOpenFolder(_)
            | Overlay::SwitchTerminal(_)
            | Overlay::CommandPalette
    );

    let mut keys = ContextKeys::new()
        .with_bool("inZenMode", state.zen.is_some())
        .with_bool("inDebugMode", state.dap_host.has_session() || state.task_runner.prelaunch())
        .with_str(
            "debugState",
            match (state.dap_host.has_session(), state.debug.dap_state) {
                (false, _) if state.task_runner.prelaunch() => "initializing",
                (false, _) => "inactive",
                (true, Some(vsr_lsp::DapState::Stopped)) => "stopped",
                (true, Some(vsr_lsp::DapState::Running)) => "running",
                _ => "initializing",
            },
        )
        .with_bool("parameterHintsVisible", state.signature_help.as_ref().is_some_and(|s| s.open))
        .with_bool("editorTextFocus", editor_focus)
        .with_bool("multipleEditorGroups", state.split_editor)
        .with_bool("terminalFocus", terminal_focus)
        .with_bool(
            "terminalSplitPaneActive",
            state
                .terminal_manager
                .active_id()
                .is_some_and(|id| state.terminal_manager.panes(id).is_some()),
        )
        .with_bool(
            "terminalAltBuffer",
            terminal_focus
                && state
                    .terminal_manager
                    .active()
                    .is_some_and(|tab| tab.session.alternate_screen()),
        )
        .with_bool("debugConsoleFocus", debug_console_focus)
        .with_bool("findWidgetVisible", state.find_bar.open && state.terminal_find.is_none())
        .with_bool("inQuickOpen", in_quick_open)
        .with_bool("inCommandsPicker", matches!(state.overlay, Overlay::CommandPalette))
        .with_bool("overlayVisible", overlay_open)
        .with_bool("lspPickerVisible", lsp_picker_open)
        .with_bool("sideBarVisible", state.sidebar_visible)
        .with_bool("panelVisible", state.panel_visible)
        .with_bool(
            "terminalPanelVisible",
            state.panel_visible && state.active_panel_tab == PanelTab::Terminal,
        );

    keys.set_str(
        "activePanelTab",
        match state.active_panel_tab {
            PanelTab::Terminal => "terminal",
            PanelTab::Problems => "problems",
            PanelTab::Output => "output",
            PanelTab::DebugConsole => "debugConsole",
        },
    );

    // Always define resource keys, including for untitled/settings tabs, so a
    // previous tab cannot leave stale values in a when-clause evaluation.
    for key in [
        "activeEditor",
        "editorLangId",
        "resourceLangId",
        "resourceScheme",
        "resourcePath",
        "resourceFilename",
        "resourceExtname",
        "resourceDirname",
    ] {
        keys.set_str(key, "");
    }

    if let Some(tab) = state.active_tab_ref() {
        let language = tab.language();
        keys.set_str("editorLangId", language.as_str());
        keys.set_str("resourceLangId", language.as_str());
        let title = tab.title();
        keys.set_str("activeEditor", title.clone());
        if let Some(path) = tab.file_path() {
            set_resource_context(&mut keys, path);
        } else {
            keys.set_str("resourceScheme", "untitled");
            keys.set_str("resourceFilename", title.clone());
            keys.set_str("resourcePath", title);
        }
    }

    keys
}

fn set_resource_context(keys: &mut ContextKeys, path: &Path) {
    keys.set_str("resourceScheme", "file");
    keys.set_str("resourcePath", path.to_string_lossy().into_owned());
    if let Some(filename) = path.file_name() {
        keys.set_str("resourceFilename", filename.to_string_lossy().into_owned());
    }
    if let Some(extension) = path.extension() {
        keys.set_str("resourceExtname", format!(".{}", extension.to_string_lossy()));
    }
    if let Some(parent) = path.parent() {
        keys.set_str("resourceDirname", parent.to_string_lossy().into_owned());
    }
}

/// Returns a legacy command only when no default or custom rule owns the chord.
fn legacy_command(
    candidates: &[KeyEventSpec],
    matcher: &KeybindingMatcher,
    defaults: &KeybindingMatcher,
) -> Option<&'static str> {
    if candidates.iter().any(|candidate| {
        let sequence = std::slice::from_ref(candidate);
        has_rule_or_prefix(matcher, sequence) || has_rule_or_prefix(defaults, sequence)
    }) {
        return None;
    }

    candidates.iter().find_map(|candidate| {
        LEGACY_FALLBACK_SHORTCUTS.iter().find_map(|&(key, command)| {
            let chord = KeyChord::parse(key).ok()?;
            (chord.matches(candidate) && !matcher.fallback_removed(&chord, command))
                .then_some(command)
        })
    })
}

fn has_rule_or_prefix(matcher: &KeybindingMatcher, sequence: &[KeyEventSpec]) -> bool {
    matcher.match_chords(sequence).is_some() || matcher.has_prefix(sequence)
}

fn should_consume_inactive_editor_chord(
    candidates: &[KeyEventSpec],
    defaults: &KeybindingMatcher,
    context: &ContextKeys,
) -> bool {
    context.is_truthy("editorTextFocus")
        && candidates
            .iter()
            .any(|candidate| has_rule_or_prefix(defaults, std::slice::from_ref(candidate)))
}

/// Marks a consumed key and its immediately following text input, if egui emitted one.
fn mark_consumed(events: &[Event], consumed: &mut [bool], index: usize) {
    if index >= consumed.len() {
        return;
    }
    consumed[index] = true;
    if matches!(events.get(index), Some(Event::Key { key, modifiers, .. })
        if input_queue::can_emit_text(*key, *modifiers))
        && matches!(events.get(index + 1), Some(Event::Text(_)))
    {
        consumed[index + 1] = true;
    }
}

/// Derives whether the Debug Console REPL input actually holds keyboard focus,
/// using egui's focus state rather than merely the visible panel tab.
fn derive_debug_console_focus(state: &VsrAppState, ctx: &Context) -> bool {
    state.panel_visible
        && state.active_panel_tab == PanelTab::DebugConsole
        && state.debug_console_repl_id.is_some_and(|id| ctx.memory(|mem| mem.focused() == Some(id)))
}

fn retain_unconsumed_events(events: &mut Vec<Event>, consumed: &[bool]) {
    let mut consumed = consumed.iter();
    events.retain(|_| !consumed.next().copied().unwrap_or(false));
}

impl eframe::App for VsrApp {
    fn raw_input_hook(&mut self, ctx: &Context, input: &mut egui::RawInput) {
        self.input.prepare(input, &self.state.keybindings);
        if input.events.iter().any(mru::is_tab) {
            // TextEdit may surrender focus as egui processes Tab. Preserve
            // ownership from before the focus change as well as after it.
            self.input.tab_owned_by_widget = self.widget_owns_tab(ctx);
            if !self.input.tab_owned_by_widget {
                self.input.park_tab(input);
            }
        }
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        // Apply watched settings changes before deciding whether closing is safe.
        self.state.drain_async_messages();
        self.sync_workspace();
        self.checkpoint(ctx);
        crate::host::poll(&mut self.state, ctx);
        crate::marketplace::poll_background(&mut self.state, ctx);
        crate::testing::poll(&mut self.state, ctx);
        crate::remote::poll(&mut self.state, ctx);
        self.state.drain_dap_messages();
        crate::state::markers::poll(&mut self.state, ctx);
        if self.desktop && !self.state.should_quit {
            self.state.poll_tool_discovery(ctx);
        }

        if self.state.theme.name != self.last_theme_name {
            apply_egui_visuals(ctx, &self.state.palette);
            self.last_theme_name = self.state.theme.name.clone();
        }

        self.handle_global_shortcuts(ctx);

        // Top Title Bar / Command Center
        egui::TopBottomPanel::top("vsr_title_bar")
            .exact_height(35.0)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                title_bar::show(&mut self.state, ui);
            });

        let inset = surface::inset(&self.state, ctx);
        let outside = self.state.palette.title_bar_bg;
        if self.state.zen.is_none() {
            egui::TopBottomPanel::bottom("vsr_status_bar")
                .exact_height(if inset { surface::STATUS } else { 22.0 })
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    status_bar::show(&mut self.state, ui);
                });

            // The outside margin is part of the 48-point column.
            egui::SidePanel::left("vsr_activity_bar")
                .exact_width(activity_bar::ACTIVITY_BAR_WIDTH)
                .resizable(false)
                .frame(if inset {
                    egui::Frame::NONE
                        .fill(outside)
                        .inner_margin(egui::Margin { left: surface::GAP, ..Default::default() })
                } else {
                    egui::Frame::NONE
                })
                .show(ctx, |ui| {
                    activity_bar::show(&mut self.state, ui);
                });
        }

        // Resizable Primary Side Bar
        if self.state.sidebar_visible {
            egui::SidePanel::left("vsr_primary_sidebar")
                // Constrain the initial size only. A manual resize still owns
                // the panel on subsequent frames, including a split layout.
                .default_width(
                    self.state.sidebar_width.min((ctx.screen_rect().width() * 0.28).max(170.0)),
                )
                .width_range(170.0..=520.0)
                .resizable(true)
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    sidebar::show(&mut self.state, ui);
                    self.state.sidebar_width = ui.max_rect().width();
                });
        }

        if inset {
            let screen = ctx.screen_rect();
            let rest = ctx.available_rect();
            let left = egui::Rect::from_min_max(
                egui::pos2(screen.left() + f32::from(surface::GAP), rest.top()),
                rest.left_bottom(),
            );
            surface::edge(
                &ctx.layer_painter(egui::LayerId::background()),
                left,
                outside,
                self.state.palette.side_bar_border,
            );
        }

        // Resizable Integrated Bottom Panel
        if self.state.panel_visible {
            egui::TopBottomPanel::bottom("vsr_bottom_panel")
                .default_height(self.state.panel_height)
                .height_range(120.0..=560.0)
                .resizable(true)
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    panel::show(&mut self.state, ui);
                    self.state.panel_height = ui.max_rect().height();
                });
        }

        // Central Editor Area
        let editor_bg = self.state.palette.editor_bg;
        let frame = if inset {
            egui::Frame::NONE.fill(outside).inner_margin(egui::Margin::symmetric(surface::GAP, 0))
        } else {
            egui::Frame::NONE.fill(editor_bg)
        };
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            let rect = ui.max_rect();
            if inset {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                ui.painter().rect_filled(rect, 7, editor_bg);
            }
            editor_area::show(&mut self.state, ui);
            if inset {
                surface::edge(ui.painter(), rect, outside, self.state.palette.side_bar_border);
            }
        });

        // Floating overlays (Command Palette, Quick Open, Theme Picker, Modals)
        if self.desktop {
            self.updates.update(&mut self.state, ctx);
        }
        overlays::show(&mut self.state, ctx);
        mru::show(&self.state, ctx);
        if cfg!(any(target_os = "windows", target_os = "linux")) {
            resize_window_at_edge(ctx);
        }

        // Derive Debug Console REPL focus from egui's actual keyboard focus
        // instead of inferring it from the visible panel tab. This keeps
        // `debugConsoleFocus` truthful, so `editorTextFocus` (and therefore
        // F2 / Ctrl+. / references / symbols / find, ...) works whenever the
        // editor really has focus even with the Debug Console tab open.
        self.state.debug_console_focused = derive_debug_console_focus(&self.state, ctx);
        let focused = ctx.input(|i| i.focused);
        let editor = focused && editor_area_focused(&self.state, ctx);
        self.autosave.protected_tab = if self.state.overlay == Overlay::MergeEditor {
            crate::merge::protected_tab(ctx).or(self.state.active_tab)
        } else {
            None
        };
        if let Some(wait) = self.autosave.update(&mut self.state, focused, editor, Instant::now()) {
            ctx.request_repaint_after(wait);
        }
        self.input.finish(ctx, &mut self.state);
        crate::tasks::poll(&mut self.state, ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.updates = crate::updates::Controller::default();
        let mut keep_drafts = false;
        // A periodic error disables automatic recovery but leaves our lock in
        // place. Honor an explicit discard even when the last checkpoint failed.
        let discard = self.state.should_quit && self.state.has_dirty_tabs();
        if (self.state.hot_exit_enabled || (discard && self.state.session_lock.is_some()))
            && self.session_root.as_ref() == self.state.workspace_id()
        {
            let result = if discard {
                crate::session::discard(&self.state)
            } else {
                crate::session::save(&self.state)
            };
            if let Err(err) = result {
                tracing::error!("Could not finalize session: {err}");
            } else {
                keep_drafts = !self.state.should_quit;
            }
        }
        self.state.checkpoint_breakpoints(keep_drafts);
        self.state.terminal_manager.close_all();
        self.state.lsp_host.shutdown_all();
        self.state.dap_host.shutdown();
    }
}

fn resize_edge(
    rect: egui::Rect,
    pos: egui::Pos2,
) -> Option<(egui::ResizeDirection, egui::CursorIcon)> {
    use egui::{CursorIcon as C, ResizeDirection as D};
    let (x, y) = (pos.x - rect.left(), pos.y - rect.top());
    let (right, bottom) = (rect.right() - pos.x, rect.bottom() - pos.y);
    if !rect.contains(pos) || x.min(y).min(right).min(bottom) > 4.0 {
        return None;
    }
    Some(match (x < 10., right < 10., y < 10., bottom < 10.) {
        (true, _, true, _) => (D::NorthWest, C::ResizeNwSe),
        (_, true, true, _) => (D::NorthEast, C::ResizeNeSw),
        (true, _, _, true) => (D::SouthWest, C::ResizeNeSw),
        (_, true, _, true) => (D::SouthEast, C::ResizeNwSe),
        (true, _, _, _) => (D::West, C::ResizeHorizontal),
        (_, true, _, _) => (D::East, C::ResizeHorizontal),
        (_, _, true, _) => (D::North, C::ResizeVertical),
        _ => (D::South, C::ResizeVertical),
    })
}

fn resize_window_at_edge(ctx: &Context) {
    let edge = ctx.input(|input| {
        let viewport = input.viewport();
        if viewport.maximized == Some(true) || viewport.fullscreen == Some(true) {
            return None;
        }
        resize_edge(input.screen_rect(), input.pointer.hover_pos()?)
    });
    if let Some((direction, cursor)) = edge {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_config::eval_when;

    #[test]
    fn numbered_group_shortcuts_keep_both_drafts_and_respect_context() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let first = state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("left");
        let ctx = Context::default();
        let mut app = VsrApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), state);
        let press = |app: &mut VsrApp, key| {
            let modifiers = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
            let event =
                |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
            let input = egui::RawInput {
                events: vec![event(true), event(false)],
                modifiers,
                ..Default::default()
            };
            let _ = ctx.run(input, |cx| app.handle_global_shortcuts(cx));
        };
        app.state.overlay = Overlay::CommandPalette;
        press(&mut app, Key::Num2);
        assert!(!app.state.split_editor);
        app.state.overlay = Overlay::None;
        press(&mut app, Key::Num2);
        assert_eq!(app.state.split_tabs(), Some([first, first]));
        assert!(app.state.right_pane_active);
        let second = app.state.new_untitled_tab();
        app.state.active_doc_mut().unwrap().insert_text("right");
        press(&mut app, Key::Num2);
        assert_eq!(app.state.active_tab, Some(second));
        press(&mut app, Key::Num1);
        assert_eq!(app.state.split_tabs(), Some([first, second]));
        assert_eq!(app.state.active_doc().unwrap().buffer.text(), "left");
        app.state.panel_visible = true;
        app.state.active_panel_tab = PanelTab::Terminal;
        app.state.terminal_focused = true;
        press(&mut app, Key::Num2);
        assert_eq!(app.state.active_tab, Some(first));
        app.state.terminal_focused = false;
        press(&mut app, Key::Num2);
        assert_eq!(app.state.active_doc().unwrap().buffer.text(), "right");
        execute_command(&mut app.state, &ctx, "workbench.action.joinAllGroups");
        assert!(!app.state.split_editor && app.state.active_tab == Some(second));
        assert_eq!(app.state.tabs.iter().filter(|t| t.is_dirty()).count(), 2);
        Ok(())
    }

    #[test]
    fn live_hot_exit_changes_prompt_on_quit_and_preserve_current_tabs() -> anyhow::Result<()> {
        use std::fs;

        let dir = tempfile::tempdir()?;
        let root = dir.path().join("project");
        fs::create_dir_all(root.join(".vscode"))?;
        let settings = root.join(".vscode/settings.json");
        let file = root.join("notes.txt");
        fs::write(&file, "disk")?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            dir.path().join("config"),
            dir.path().join("data"),
            dir.path().join("cache"),
        );
        let mut state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths.clone())?;
        state.workspace_root = Some(root.clone());
        let named = state.open_file(&file).unwrap();
        let ctx = Context::default();
        let mut app =
            VsrApp::new_desktop(&eframe::CreationContext::_new_kittest(ctx.clone()), state);
        app.state.active_doc_mut().unwrap().insert_text("draft ");
        let untitled = app.state.new_untitled_tab();
        app.state.active_doc_mut().unwrap().insert_text("first");
        app.state.split_editor = true;
        app.state.secondary_tab = Some(named);
        crate::session::save(&app.state)?;
        app.saved_session = crate::session::fingerprint(&app.state);

        fs::write(&settings, r#"{"files.hotExit":"off"}"#)?;
        app.state.reload_changed_settings(std::slice::from_ref(&settings));
        assert!(crate::session::save(&app.state).is_err(), "quit before the next frame");
        app.sync_workspace();
        assert!(!app.state.hot_exit_enabled && app.state.session_lock.is_none());
        assert_eq!(app.saved_session, 0);
        app.state.active_doc_mut().unwrap().insert_text(" latest");
        let version = app.state.active_doc().unwrap().version;
        execute_command(&mut app.state, &ctx, "workbench.action.quit");
        assert!(matches!(app.state.overlay, Overlay::ConfirmQuit));
        assert!(!app.state.should_quit);
        app.state.overlay = Overlay::None;

        fs::write(&settings, r#"{"files.hotExit":"onExit"}"#)?;
        app.state.reload_changed_settings(&[settings]);
        app.sync_workspace();
        assert!(app.state.hot_exit_enabled && app.state.session_lock.is_some());
        assert_eq!(app.state.tabs.len(), 2);
        assert_eq!(app.state.active_tab, Some(untitled));
        assert_eq!(app.state.secondary_tab, Some(named));
        assert!(app.state.split_editor && app.state.tabs.iter().all(|t| t.is_dirty()));
        let doc = app.state.active_doc().unwrap();
        assert_eq!(doc.version, version);
        assert_eq!(doc.buffer.text(), "first latest");
        crate::session::save(&app.state)?;
        drop(app);

        let mut reopened = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        reopened.workspace_root = Some(root);
        crate::session::begin(&mut reopened);
        assert_eq!(reopened.tabs.len(), 2);
        assert_eq!(reopened.active_doc().unwrap().buffer.text(), "first latest");
        reopened.active_tab = reopened.secondary_tab;
        assert_eq!(reopened.active_doc().unwrap().buffer.text(), "draft disk");
        assert_eq!(fs::read_to_string(file)?, "disk");
        Ok(())
    }

    #[test]
    fn hot_exit_discard_after_a_failed_write_does_not_reopen_a_previous_draft() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            dir.path().join("config"),
            dir.path().join("data"),
            dir.path().join("cache"),
        );
        let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths.clone())?;
        let ctx = Context::default();
        let mut app =
            VsrApp::new_desktop(&eframe::CreationContext::_new_kittest(ctx.clone()), state);
        app.state.new_untitled_tab();
        app.state.active_doc_mut().unwrap().insert_text("older");
        crate::session::save(&app.state)?;
        app.state.active_doc_mut().unwrap().insert_text(" changed");
        // Keep the same recovery lock as after a periodic checkpoint error.
        app.state.hot_exit_enabled = false;
        app.state.should_quit = true;
        eframe::App::on_exit(&mut app, None);
        drop(app);
        let mut reopened = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        crate::session::begin(&mut reopened);
        assert!(reopened.hot_exit_enabled);
        assert!(!reopened.has_dirty_tabs());
        Ok(())
    }

    fn ctrl_key(key: &str) -> KeyEventSpec {
        KeyEventSpec::new(KeybindingModifiers { ctrl: true, ..KeybindingModifiers::none() }, key)
    }

    fn key_event(key: Key, pressed: bool) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn undecorated_edges_only_capture_the_resize_border() {
        use egui::{pos2, ResizeDirection};
        let rect = egui::Rect::from_min_max(pos2(0., 0.), pos2(900., 650.));
        assert!(resize_edge(rect, pos2(5., 5.)).is_none());
        assert!(resize_edge(rect, pos2(-1., 30.)).is_none());
        for (pos, expected) in [
            (pos2(0., 9.), ResizeDirection::NorthWest),
            (pos2(620., 2.), ResizeDirection::North),
            (pos2(899., 525.), ResizeDirection::East),
            (pos2(895., 647.), ResizeDirection::SouthEast),
        ] {
            assert_eq!(resize_edge(rect, pos).map(|p| p.0), Some(expected));
        }
    }

    #[test]
    fn egui_keys_match_vscode_chords() {
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..egui::Modifiers::default() };
        let backtick = key_event_spec(Key::Backtick, ctrl);
        assert_eq!(backtick.key, "`");
        assert!(KeyChord::parse("ctrl+`").expect("valid backtick chord").matches(&backtick));

        let equals = key_event_spec(Key::Equals, ctrl);
        assert!(KeyChord::parse("ctrl+=").expect("valid equals chord").matches(&equals));

        let up = key_event_spec(
            Key::ArrowUp,
            egui::Modifiers { alt: true, ..egui::Modifiers::default() },
        );
        assert!(KeyChord::parse("alt+up").expect("valid arrow chord").matches(&up));

        let escape = key_event_spec(Key::Escape, egui::Modifiers::default());
        assert!(KeyChord::parse("escape").expect("valid escape chord").matches(&escape));
    }

    #[test]
    fn mac_command_has_ctrl_and_meta_representations() {
        let modifiers =
            egui::Modifiers { command: true, mac_cmd: true, ..egui::Modifiers::default() };
        assert!(key_event_spec(Key::P, modifiers).modifiers.meta);
        let specs = key_event_specs(Key::P, modifiers);
        assert!(specs.iter().any(|spec| spec.modifiers.ctrl && !spec.modifiers.meta));
        assert!(specs.iter().any(|spec| !spec.modifiers.ctrl && spec.modifiers.meta));
    }

    #[test]
    fn terminal_pane_shortcuts_respect_focus_alternate_screen_and_user_chords() {
        let mut matcher = KeybindingMatcher::with_defaults();
        let shell = ContextKeys::new().with_bool("terminalFocus", true);
        let split = shell.clone().with_bool("terminalSplitPaneActive", true);
        let full_screen = split.clone().with_bool("terminalAltBuffer", true);
        let mac = cfg!(target_os = "macos");
        let split_key = key_event_specs(
            Key::Num5,
            egui::Modifiers { ctrl: true, command: !mac, shift: true, ..Default::default() },
        );
        assert_eq!(
            find_dispatch(&matcher, &[], &split_key, &shell),
            Some(Dispatch::Command(terminal::SPLIT.into()))
        );
        assert_eq!(find_dispatch(&matcher, &[], &split_key, &full_screen), None);
        let split_hint = |matcher: &KeybindingMatcher| {
            crate::keybindings::hint(matcher, terminal::SPLIT, terminal::SPLIT_KEY)
        };
        assert_eq!(split_hint(&matcher).as_deref(), Some(terminal::SPLIT_KEY));
        for (key, command) in [
            (Key::ArrowRight, terminal::NEXT_PANE),
            (Key::ArrowDown, terminal::NEXT_PANE),
            (Key::ArrowLeft, terminal::PREVIOUS_PANE),
            (Key::ArrowUp, terminal::PREVIOUS_PANE),
        ] {
            let candidates = key_event_specs(
                key,
                egui::Modifiers { alt: true, mac_cmd: mac, command: mac, ..Default::default() },
            );
            assert_eq!(
                find_dispatch(&matcher, &[], &candidates, &split),
                Some(Dispatch::Command(command.into()))
            );
            assert_eq!(find_dispatch(&matcher, &[], &candidates, &shell), None);
            assert_eq!(find_dispatch(&matcher, &[], &candidates, &full_screen), None);
            assert_ne!(
                find_dispatch(&matcher, &[], &candidates, &ContextKeys::new()),
                Some(Dispatch::Command(command.into()))
            );
        }
        matcher
            .extend_from_jsonc(
                r#"[{"key":"ctrl+shift+5 x","command":"mine","when":"terminalFocus"}]"#,
            )
            .unwrap();
        assert!(matches!(
            find_dispatch(&matcher, &[], &split_key, &shell),
            Some(Dispatch::Prefix(_))
        ));
        assert_eq!(split_hint(&matcher), None);
        let pending = key_event_specs(Key::F6, egui::Modifiers::NONE);
        matcher.extend_from_jsonc(r#"[{"key":"f6 y","command":"other"}]"#).unwrap();
        assert_eq!(
            find_dispatch(&matcher, &pending, &split_key, &shell),
            Some(Dispatch::Prefix(split_key.clone()))
        );
        matcher.extend_from_jsonc(r#"[{"key":"f6 ctrl+shift+5 x","command":"longer"}]"#).unwrap();
        assert_eq!(
            find_dispatch(&matcher, &pending, &split_key, &shell),
            Some(Dispatch::Prefix(chord_sequence(&pending, &split_key[0])))
        );
    }

    #[test]
    fn terminal_find_yields_to_user_prefixes_without_changing_editor_find() {
        let mut matcher = KeybindingMatcher::with_defaults();
        let mac = cfg!(target_os = "macos");
        let candidates = key_event_specs(
            Key::F,
            egui::Modifiers { command: true, ctrl: !mac, mac_cmd: mac, ..Default::default() },
        );
        let terminal = ContextKeys::new().with_bool("terminalFocus", true);
        let editor = ContextKeys::new().with_bool("editorTextFocus", true);
        matcher
            .extend_from_jsonc(r#"[{"key":"ctrl+f x","command":"mine","when":"terminalFocus"}]"#)
            .expect("valid custom binding");
        assert_eq!(
            find_dispatch(&matcher, &[], &candidates, &terminal),
            Some(Dispatch::Prefix(vec![ctrl_key("f")]))
        );
        assert_eq!(
            find_dispatch(&matcher, &[], &candidates, &editor),
            Some(Dispatch::Command("actions.find".to_owned()))
        );
    }

    #[test]
    fn dispatch_honors_context_and_multi_chord_prefixes() {
        let mut matcher = KeybindingMatcher::with_defaults();
        matcher
            .extend_from_jsonc(
                r#"[{"key":"ctrl+e ctrl+d","command":"editor.action.formatDocument","when":"editorTextFocus && editorLangId == 'rust'"}]"#,
            )
            .expect("valid custom binding");
        let first = ctrl_key("e");
        let second = ctrl_key("d");
        let rust_editor =
            ContextKeys::new().with_bool("editorTextFocus", true).with_str("editorLangId", "rust");
        let terminal =
            ContextKeys::new().with_bool("editorTextFocus", false).with_bool("terminalFocus", true);

        assert_eq!(
            find_dispatch(&matcher, &[], std::slice::from_ref(&first), &rust_editor),
            Some(Dispatch::Prefix(vec![first.clone()]))
        );
        assert_eq!(find_dispatch(&matcher, &[], std::slice::from_ref(&first), &terminal), None);
        assert_eq!(
            find_dispatch(
                &matcher,
                std::slice::from_ref(&first),
                std::slice::from_ref(&second),
                &rust_editor,
            ),
            Some(Dispatch::Command("editor.action.formatDocument".to_owned()))
        );
    }

    #[test]
    fn legacy_fallback_yields_to_custom_rules() {
        let defaults = KeybindingMatcher::with_defaults();
        let problems = KeyEventSpec::new(
            KeybindingModifiers { ctrl: true, shift: true, ..KeybindingModifiers::none() },
            "m",
        );
        assert_eq!(
            legacy_command(std::slice::from_ref(&problems), &defaults, &defaults),
            Some("workbench.actions.view.problems")
        );

        let mut custom = defaults.clone();
        custom
            .extend_from_jsonc(
                r#"[{"key":"ctrl+shift+m","command":"workbench.action.openSettings","when":"terminalFocus"}]"#,
            )
            .expect("valid custom binding");
        assert_eq!(legacy_command(std::slice::from_ref(&problems), &custom, &defaults), None);
        let mut removed = defaults.clone();
        removed
            .extend_from_jsonc(
                r#"[{"key":"ctrl+shift+m","command":"-workbench.actions.view.problems"}]"#,
            )
            .unwrap();
        assert_eq!(legacy_command(&[problems], &removed, &defaults), None);
        assert_eq!(
            legacy_command(&[ctrl_key("q")], &removed, &defaults),
            Some("workbench.action.quit")
        );
    }

    #[test]
    fn inactive_default_chords_are_consumed_only_for_editor_focus() {
        let defaults = KeybindingMatcher::with_defaults();
        let slash = ctrl_key("/");
        let editor = ContextKeys::new().with_bool("editorTextFocus", true);
        let terminal =
            ContextKeys::new().with_bool("editorTextFocus", false).with_bool("terminalFocus", true);
        assert!(should_consume_inactive_editor_chord(
            std::slice::from_ref(&slash),
            &defaults,
            &editor,
        ));
        assert!(!should_consume_inactive_editor_chord(&[slash], &defaults, &terminal));
    }

    #[test]
    fn resource_context_uses_vscode_names() {
        let mut keys = ContextKeys::new();
        set_resource_context(&mut keys, Path::new("/tmp/main.rs"));
        assert!(eval_when(
            "resourceScheme == 'file' && resourceExtname == '.rs' && resourceFilename == 'main.rs'",
            &keys,
        ));
    }

    #[test]
    fn consumed_key_removes_adjacent_text_but_preserves_other_events() {
        let events = vec![
            key_event(Key::A, true),
            Event::Text("a".to_owned()),
            key_event(Key::A, false),
            Event::Text("b".to_owned()),
        ];
        let mut consumed = vec![false; events.len()];
        mark_consumed(&events, &mut consumed, 0);
        assert_eq!(consumed, vec![true, true, false, false]);

        let mut remaining = events;
        retain_unconsumed_events(&mut remaining, &consumed);
        assert_eq!(remaining, vec![key_event(Key::A, false), Event::Text("b".to_owned())]);
    }

    #[test]
    fn focused_input_has_priority_over_the_custom_editor() {
        let ctx = Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.text_edit_singleline(&mut String::new());
                response.request_focus();
                assert!(editing_text_field(ctx));
                response.surrender_focus();
                assert!(!editing_text_field(ctx));
            });
        });
    }

    fn state_with_open_editor() -> VsrAppState {
        let mut state =
            VsrAppState::new(None, crate::log_buffer::LogBuffer::default()).expect("state init");
        let doc = vsr_editor::EditorDocument::from_bytes(
            vsr_core::DocumentId(1),
            Some(std::path::PathBuf::from("/tmp/main.rs")),
            b"fn main() {}",
        );
        state.tabs.push(crate::state::EditorTab {
            id: 1,
            content: crate::state::TabContent::Editor(Box::new(doc)),
        });
        state.active_tab = Some(1);
        state
    }

    #[test]
    fn breadcrumb_shortcut_is_distinct_from_quick_fix_and_respects_focus() {
        let matcher = KeybindingMatcher::with_defaults();
        let resolve = |modifiers, editor| {
            let keys = ContextKeys::new().with_bool("editorTextFocus", editor);
            find_dispatch(&matcher, &[], &key_event_specs(Key::Period, modifiers), &keys)
        };
        let chord = egui::Modifiers::CTRL | egui::Modifiers::SHIFT;
        assert!(vsr_core::find_command("breadcrumbs.focusAndSelect").is_some());
        assert_eq!(
            resolve(chord, true),
            Some(Dispatch::Command("breadcrumbs.focusAndSelect".into()))
        );
        assert_eq!(resolve(chord, false), None);
        assert_eq!(
            resolve(egui::Modifiers::CTRL, true),
            Some(Dispatch::Command("editor.action.quickFix".into()))
        );
    }

    #[test]
    fn debug_keys_respect_session_state_terminal_and_custom_bindings() {
        let state = state_with_open_editor();
        let mut matcher = KeybindingMatcher::with_defaults();
        let idle = context_keys(&state).with_bool("editorTextFocus", true);
        let running = idle.clone().with_bool("inDebugMode", true).with_str("debugState", "running");
        let stopped = running.clone().with_str("debugState", "stopped");
        let dispatch = |matcher: &KeybindingMatcher, key, mods, context: &ContextKeys| {
            find_dispatch(matcher, &[], &key_event_specs(key, mods), context)
        };
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers::SHIFT;
        for (keys, key, mods, command) in [
            (&idle, Key::F5, none, "workbench.action.debug.start"),
            (&idle, Key::F11, none, "workbench.action.toggleFullScreen"),
            (&idle, Key::F9, none, "editor.debug.action.toggleBreakpoint"),
            (&stopped, Key::F5, none, "workbench.action.debug.continue"),
            (&running, Key::F5, shift, "workbench.action.debug.stop"),
            (&stopped, Key::F10, none, "workbench.action.debug.stepOver"),
            (&stopped, Key::F11, none, "workbench.action.debug.stepInto"),
            (&stopped, Key::F11, shift, "workbench.action.debug.stepOut"),
            (
                &idle,
                Key::Space,
                shift | egui::Modifiers::CTRL,
                "editor.action.triggerSignatureHelp",
            ),
        ] {
            assert!(vsr_core::find_command(command).is_some());
            assert_eq!(
                dispatch(&matcher, key, mods, keys),
                Some(Dispatch::Command(command.to_owned()))
            );
            let terminal =
                keys.clone().with_bool("terminalFocus", true).with_bool("editorTextFocus", false);
            assert_eq!(dispatch(&matcher, key, mods, &terminal), None);
        }
        for key in [Key::F5, Key::F10, Key::F11] {
            assert_eq!(dispatch(&matcher, key, none, &running), None);
        }
        matcher
            .extend_from_jsonc(r#"[{"key":"f5","command":"-workbench.action.debug.start"}]"#)
            .expect("custom keybinding");
        assert_eq!(dispatch(&matcher, Key::F5, none, &idle), None);
        assert!(dispatch(&matcher, Key::F5, none, &stopped).is_some());
    }

    #[test]
    fn breakpoint_command_toggles_the_current_line() {
        let mut state = state_with_open_editor();
        let ctx = egui::Context::default();
        for expected in [true, false] {
            execute_command(&mut state, &ctx, "editor.debug.action.toggleBreakpoint");
            assert_eq!(state.active_doc().expect("editor").breakpoints.contains(&0), expected);
        }
    }

    #[test]
    fn debug_console_tab_visible_keeps_editor_text_focus() {
        // Regression: merely having the Debug Console tab visible used to
        // disable editorTextFocus, breaking F2 / Ctrl+. / references / etc.
        let mut state = state_with_open_editor();
        state.panel_visible = true;
        state.active_panel_tab = PanelTab::DebugConsole;
        state.editor_focused = true;
        state.terminal_focused = false;
        state.debug_console_focused = false;

        let keys = context_keys(&state);
        assert!(keys.is_truthy("editorTextFocus"));
        assert!(!keys.is_truthy("debugConsoleFocus"));
    }

    #[test]
    fn repl_focus_disables_editor_text_focus() {
        let mut state = state_with_open_editor();
        state.panel_visible = true;
        state.active_panel_tab = PanelTab::DebugConsole;
        state.editor_focused = false;
        state.terminal_focused = false;
        state.debug_console_focused = true;

        let keys = context_keys(&state);
        assert!(!keys.is_truthy("editorTextFocus"));
        assert!(keys.is_truthy("debugConsoleFocus"));
    }

    #[test]
    fn terminal_focus_behavior_preserved() {
        let mut state = state_with_open_editor();
        state.panel_visible = true;
        state.active_panel_tab = PanelTab::Terminal;
        state.editor_focused = false;
        state.terminal_focused = true;
        state.debug_console_focused = false;

        let keys = context_keys(&state);
        assert!(keys.is_truthy("terminalFocus"));
        assert!(!keys.is_truthy("editorTextFocus"));
        assert!(!keys.is_truthy("debugConsoleFocus"));
    }

    #[test]
    fn debug_console_focus_derived_from_egui_focus() {
        let mut state = state_with_open_editor();
        state.panel_visible = true;
        state.active_panel_tab = PanelTab::DebugConsole;
        let repl_id = egui::Id::new("vsr_debug_console_repl");
        state.debug_console_repl_id = Some(repl_id);
        let ctx = egui::Context::default();

        // No egui focus yet -> REPL not focused.
        assert!(!derive_debug_console_focus(&state, &ctx));

        ctx.memory_mut(|mem| mem.request_focus(repl_id));
        assert!(derive_debug_console_focus(&state, &ctx));

        // Switching to another panel tab clears it even if egui focus lingers.
        state.active_panel_tab = PanelTab::Terminal;
        assert!(!derive_debug_console_focus(&state, &ctx));

        // Hiding the panel clears it too.
        state.active_panel_tab = PanelTab::DebugConsole;
        state.panel_visible = false;
        assert!(!derive_debug_console_focus(&state, &ctx));
    }
}
