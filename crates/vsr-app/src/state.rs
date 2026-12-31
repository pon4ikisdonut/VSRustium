//! Headless-constructible application state shared by the GUI loop and `--smoke-test`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use vsr_config::{find_theme, ColorTheme, KeybindingMatcher, Settings, Snippet, SnippetContext};
use vsr_core::{
    AppPaths, Diagnostic, DocumentId, LanguageId, LspServerState, NotificationLevel, Position,
    Range, TextEdit,
};
use vsr_editor::{EditorDocument, FindOptions, GitDiffMarker, TextBuffer};
use vsr_git::{GutterMark, GutterMarkKind};
use vsr_lsp::{
    DapLaunchConfig, DapScope, DapStackFrame, DapState, DapThread, DapVariable, DiscoveredServer,
    ExtensionRegistry, LspCodeAction, LspDocumentSymbol, LspLocation, LspSignatureHelp,
    LspWorkspaceEdit,
};
use vsr_syntax::SyntaxHighlighter;
use vsr_terminal::TerminalManager;
use vsr_workspace::{
    check_external_modification, preview_replacements, CheckedReplaceApplySummary,
    ExternalChangeStatus, FileSnapshot, FileTree, RecentChange, RecentWorkspaces, ReplacePlan,
    ReplacePreview, SearchOptions, SearchSummary, WorkspaceWatcher, WorkspaceWatcherHandle,
};

use crate::git_roots::hunk::Preview as GitPreview;
use crate::log_buffer::LogBuffer;
use crate::snippets::{
    apply_expansion, cycle_snippet_tabstop, find_snippet_match, SnippetCycleResult, SnippetSession,
};
use crate::theme::ThemePalette;

pub(crate) mod activity_bar;
pub(crate) mod breakpoints;
mod debug_console;
pub(crate) mod definition;
pub(crate) mod document_symbols;
mod local_text;
pub(crate) mod markers;
pub(crate) mod navigation;
pub(crate) mod quick_open;
pub use debug_console::DebugConsole;
mod rename;
mod saving;
pub(crate) mod split;
pub(crate) mod terminal_link;
mod tool_discovery;
pub(crate) mod watches;

/// Active view shown in the Primary Side Bar.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ActivityView {
    #[default]
    Explorer,
    Search,
    SourceControl,
    Debug,
    Testing,
    Extensions,
    ExtensionViews,
}

/// Active tab in the bottom panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelTab {
    #[default]
    Terminal,
    Problems,
    Output,
    DebugConsole,
}

/// Modal or floating overlay currently active.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Overlay {
    #[default]
    None,
    CommandPalette,
    QuickOpen,
    QuickOpenRoots(quick_open::RootPicker),
    QuickOpenFolder(quick_open::FolderScope),
    RecentFolders,
    ThemePicker,
    IconThemePicker,
    BranchPicker,
    CreateBranch,
    RenameTerminal(vsr_terminal::TerminalId),
    Tasks,
    MarkdownPreview,
    Marketplace,
    Testing,
    Containers,
    Profiles,
    Notebook,
    RemoteSsh,
    LanguageTrust {
        generation: u64,
    },
    ExtensionTrust,
    ExtensionQuickPick,
    MergeEditor,
    LocalHistory,
    StashDiff,
    CompareSaved {
        tab_id: u64,
    },
    GoToLine,
    About,
    CreateEntry {
        parent_dir: PathBuf,
        is_dir: bool,
    },
    RenameEntry {
        path: PathBuf,
    },
    RenameWorkspaceFolder {
        path: PathBuf,
    },
    ConfirmDelete {
        path: PathBuf,
        is_dir: bool,
    },
    ConfirmCloseTab {
        tab_id: u64,
        remaining: Vec<u64>,
        // A bulk close may be waiting on its last tab. An explicit close
        // has an empty stack too, but is allowed to close a pinned editor.
        bulk: bool,
    },
    ConfirmAmend {
        root: PathBuf,
        message: Option<String>,
    },
    ConfirmQuit,
    ConfirmWorkspace,
}

/// Text selection inside the integrated terminal grid (`(row, col)` inclusive-exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSelection {
    pub anchor: (u16, u16),
    pub head: (u16, u16),
}

impl TerminalSelection {
    /// Returns ordered `(start, end)` cell coordinates.
    pub fn ordered(self) -> ((u16, u16), (u16, u16)) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// Returns whether `(row, col)` falls inside the selection range.
    pub fn contains(self, row: u16, col: u16) -> bool {
        let (s, e) = self.ordered();
        let cur = (row, col);
        cur >= s && cur <= e
    }
}

/// A single open tab inside an editor group.
#[derive(Debug, Clone)]
pub enum TabContent {
    Editor(Box<EditorDocument>),
    Diff { path: PathBuf, rel_path: String, staged: bool, diff: Arc<GitPreview> },
    Settings,
    Shortcuts,
    Welcome,
}

/// Tab metadata + content.
#[derive(Debug, Clone)]
pub struct EditorTab {
    pub id: u64,
    pub content: TabContent,
}

impl EditorTab {
    /// Tab title shown in the tab bar.
    pub fn title(&self) -> String {
        match &self.content {
            TabContent::Editor(doc) => doc.display_name(),
            TabContent::Diff { rel_path, staged, .. } => {
                let name = Path::new(rel_path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| rel_path.clone());
                if *staged {
                    format!("{name} (Staged Diff)")
                } else {
                    format!("{name} (Working Diff)")
                }
            }
            TabContent::Settings => "Settings".to_owned(),
            TabContent::Shortcuts => "Keyboard Shortcuts".to_owned(),
            TabContent::Welcome => "Welcome".to_owned(),
        }
    }

    /// Whether the tab has unsaved edits.
    pub fn is_dirty(&self) -> bool {
        match &self.content {
            TabContent::Editor(doc) => doc.is_dirty(),
            TabContent::Diff { .. }
            | TabContent::Settings
            | TabContent::Shortcuts
            | TabContent::Welcome => false,
        }
    }

    /// Language associated with the tab icon.
    pub fn language(&self) -> LanguageId {
        match &self.content {
            TabContent::Editor(doc) => doc.language,
            TabContent::Diff { path, .. } => LanguageId::from_path(path),
            TabContent::Settings | TabContent::Shortcuts => LanguageId::Jsonc,
            TabContent::Welcome => LanguageId::PlainText,
        }
    }

    /// Backing file path if applicable.
    pub fn file_path(&self) -> Option<&Path> {
        match &self.content {
            TabContent::Editor(doc) => doc.path.as_deref(),
            TabContent::Diff { path, .. } => Some(path.as_path()),
            TabContent::Settings | TabContent::Shortcuts | TabContent::Welcome => None,
        }
    }
}

/// State of the in-editor floating Find / Replace widget (`Ctrl+F` / `Ctrl+H`).
#[derive(Debug, Clone, Default)]
pub struct FindBarState {
    pub(crate) selection: crate::ui::code_editor::find::Selection,
    pub open: bool,
    pub show_replace: bool,
    pub query: String,
    pub replace_text: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub current_match: usize,
    pub total_matches: usize,
    pub request_focus: bool,
    pub error: Option<String>,
}

impl FindBarState {
    /// Converts widget toggles into `vsr_editor::FindOptions`.
    pub fn options(&self) -> FindOptions {
        FindOptions {
            query: self.query.clone(),
            case_sensitive: self.case_sensitive,
            whole_word: self.whole_word,
            use_regex: self.use_regex,
        }
    }
}

/// State of the workspace-wide Search sidebar panel.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceSearchState {
    pub query: String,
    pub folder_scope: Option<PathBuf>,
    pub request_focus: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub include_glob: String,
    pub exclude_glob: String,
    pub running: bool,
    pub summary: SearchSummary,
    pub error: Option<String>,
    /// Cancellation flag for the workspace search operation.
    pub search_cancel_flag: Option<Arc<AtomicBool>>,
    pub last_generation: u64,
    // Replace-in-Files
    pub replace_text: String,
    pub show_replace: bool,
    pub replace_preview: Vec<ReplacePreview>,
    pub replace_running: bool,
    pub replace_applied: Option<CheckedReplaceApplySummary>,
    pub replace_error: Option<String>,
    pub replace_generation: u64,
    /// Generation counter for the replace *apply* operation. Invalidating the
    /// preview never bumps this counter, so an in-flight Replace All runs to
    /// completion and its (possibly partial or cancelled) summary is always
    /// surfaced instead of being silently dropped.
    pub replace_apply_generation: u64,
    /// Whether a replace apply is currently in flight.
    pub replace_apply_running: bool,
    /// Cancellation flag for the replace preview operation.
    pub replace_preview_cancel_flag: Option<Arc<AtomicBool>>,
    /// Cancellation flag for the replace apply operation.
    pub replace_apply_cancel_flag: Option<Arc<AtomicBool>>,
    /// File snapshots captured when the preview was generated, used as
    /// `expected` snapshots for the checked apply.
    pub expected_snapshots: BTreeMap<PathBuf, FileSnapshot>,
    pub preview_sibling_filters: BTreeMap<PathBuf, vsr_workspace::GlobFilter>,
}

/// Non-destructive conflict state for a file that was modified/deleted externally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictState {
    /// File was modified externally; carries the fresh snapshot from disk.
    Modified(FileSnapshot),
    /// File was deleted externally.
    Deleted,
    /// An error occurred while checking the file state.
    Error(String),
}

/// A transient toast / status message shown briefly.
#[derive(Debug, Clone)]
pub struct StatusToast {
    pub level: NotificationLevel,
    pub message: String,
    pub expires_at: std::time::Instant,
}

/// Messages sent from background Tokio tasks back to the UI thread.
pub enum AsyncMessage {
    FileIndexReady {
        request: Weak<AtomicBool>,
        filters: std::collections::BTreeMap<PathBuf, vsr_workspace::GlobFilter>,
        files: Vec<PathBuf>,
    },
    SearchFinished {
        generation: u64,
        result: Result<SearchSummary, String>,
    },
    ReplacePreviewFinished {
        generation: u64,
        result: Result<ReplacePlan, String>,
    },
    ReplaceApplied {
        generation: u64,
        result: Result<CheckedReplaceApplySummary, String>,
    },
    GitDiscovered {
        session: Weak<()>,
        roots: Vec<(PathBuf, String)>,
    },
    GitStatusReady {
        session: Weak<()>,
        root: PathBuf,
        result: Result<Box<crate::git_roots::Snapshot>, String>,
    },
    GitStash(Box<crate::git_roots::stash::Reply>),
    GitBranch(Box<crate::git_roots::branch::Reply>),
    GitBlameReady {
        session: Weak<()>,
        path: PathBuf,
        lines: Vec<vsr_git::BlameLine>,
    },
    GitDiffReady {
        session: Weak<()>,
        path: PathBuf,
        rel_path: String,
        staged: bool,
        replace: Option<Weak<GitPreview>>,
        result: Result<Box<GitPreview>, String>,
    },
    GitHunk(Box<crate::git_roots::hunk::Reply>),
    GitGutterReady {
        session: Weak<()>,
        path: PathBuf,
        marks: Vec<GutterMark>,
    },
    GitActionDone {
        session: Weak<()>,
        root: PathBuf,
        submitted: Option<String>,
        reload: bool,
        ok: bool,
        message: String,
    },
    WatcherReady {
        session: Weak<()>,
        result: Result<WorkspaceWatcher, String>,
    },
    WatcherChanged {
        session: Weak<()>,
        paths: Vec<PathBuf>,
    },
    LspStateChanged {
        session: crate::lsp_host::LspSession,
        state: LspServerState,
    },
    LspClientReady {
        session: crate::lsp_host::LspSession,
        server_name: String,
        client: Arc<vsr_lsp::LspClient>,
    },
    LspDiagnosticsBatch {
        session: crate::lsp_host::LspSession,
        updates: Vec<(PathBuf, Vec<Diagnostic>)>,
    },
    LspHoverReady {
        session: crate::lsp_host::LspSession,
        path: PathBuf,
        pos: vsr_core::Position,
        text: String,
    },
    LspCompletionReady {
        pos: Position,
        version: u64,
        session: crate::lsp_host::LspSession,
        path: PathBuf,
        items: Vec<vsr_lsp::LspCompletionItem>,
    },
    LspGotoDefReady {
        session: crate::lsp_host::LspSession,
        request_id: u64,
        path: PathBuf,
        result: Result<Vec<LspLocation>, String>,
    },
    LspFormattingReady {
        session: crate::lsp_host::LspSession,
        document_id: DocumentId,
        document_version: u64,
        path: PathBuf,
        edits: Vec<vsr_core::TextEdit>,
    },
    LspSignatureHelpReady {
        request_id: u64,
        path: PathBuf,
        document_version: u64,
        result: Result<Option<LspSignatureHelp>, String>,
    },
    LspReferencesReady {
        request_id: u64,
        path: PathBuf,
        document_version: u64,
        result: Result<Vec<LspLocation>, String>,
    },
    LspRenameReady {
        request_id: u64,
        path: PathBuf,
        document_version: u64,
        new_name: String,
        result: Result<Option<LspWorkspaceEdit>, String>,
    },
    LspCodeActionReady {
        request_id: u64,
        path: PathBuf,
        document_version: u64,
        result: Result<Vec<LspCodeAction>, String>,
    },
    LspDocumentSymbolReady {
        request_id: u64,
        path: PathBuf,
        document_version: u64,
        result: Result<Vec<LspDocumentSymbol>, String>,
    },
}

/// The advanced LSP operation associated with a pending request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LspRequestKind {
    SignatureHelp,
    References,
    Rename,
    CodeAction,
    DocumentSymbol,
}

/// Metadata retained until an advanced LSP response arrives. `document_version`
/// is the editor's monotonic `u64` version, not the wire `i32` version.
#[derive(Debug, Clone)]
pub struct PendingLspRequest {
    pub request_id: u64,
    pub kind: LspRequestKind,
    pub path: PathBuf,
    pub document_version: u64,
    /// Versions of all open editors when the request was issued. Responses are
    /// rejected if any of these documents changed while the request was running.
    pub expected_versions: HashMap<PathBuf, u64>,
    pub new_name: Option<String>,
}

/// A workspace edit whose ranges have been converted to editor coordinates and
/// validated against a snapshot of every target document.
#[derive(Debug, Clone, Default)]
pub struct ValidatedWorkspaceEdit {
    pub documents: Vec<ValidatedDocumentEdit>,
}

/// One validated document in a [`ValidatedWorkspaceEdit`].
#[derive(Debug, Clone)]
pub struct ValidatedDocumentEdit {
    pub path: PathBuf,
    pub expected_version: Option<u64>,
    pub expected_snapshot: Option<FileSnapshot>,
    pub original_text: String,
    pub updated_text: String,
    /// Editor-coordinate edits, retained for previews and tests.
    pub edits: Vec<TextEdit>,
    /// Byte ranges in original_text, computed once with the validated source buffer.
    preview_ranges: Vec<std::ops::Range<usize>>,
}

impl ValidatedDocumentEdit {
    pub(crate) fn preview_edits(&self) -> impl Iterator<Item = (&TextEdit, &str)> {
        self.edits
            .iter()
            .zip(&self.preview_ranges)
            .map(|(edit, range)| (edit, &self.original_text[range.clone()]))
    }
}

/// Signature-help response state for the next UI layer.
#[derive(Debug, Clone)]
pub struct SignatureHelpState {
    pub request_id: u64,
    pub path: PathBuf,
    pub document_version: u64,
    pub open: bool,
    pub loading: bool,
    pub help: Option<LspSignatureHelp>,
    pub error: Option<String>,
}

/// References picker. Locations use editor (Unicode scalar) coordinates.
#[derive(Debug, Clone)]
pub struct ReferencesPickerState {
    pub request_id: u64,
    pub path: PathBuf,
    pub document_version: u64,
    pub loading: bool,
    pub locations: Vec<LspLocation>,
    pub error: Option<String>,
}

/// Rename input/loading/preview state. The optional edit is a validated plan;
/// applying it revalidates the current buffers before changing anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenamePickerPhase {
    Input,
    Loading,
    Preview,
}

#[derive(Debug, Clone)]
pub struct RenamePickerState {
    pub path: PathBuf,
    pub document_version: u64,
    pub new_name: String,
    pub request_id: Option<u64>,
    pub phase: RenamePickerPhase,
    pub edit: Option<ValidatedWorkspaceEdit>,
    pub error: Option<String>,
}

/// A code action with any workspace edit already converted and validated.
/// Command-only actions remain in this list with `edit == None` and their
/// original command JSON in `command`.
#[derive(Debug, Clone)]
pub struct CodeActionItem {
    pub title: String,
    pub kind: Option<String>,
    pub is_preferred: bool,
    pub edit: Option<ValidatedWorkspaceEdit>,
    pub command: Option<serde_json::Value>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CodeActionPickerState {
    pub request_id: u64,
    pub path: PathBuf,
    pub document_version: u64,
    pub loading: bool,
    pub actions: Vec<CodeActionItem>,
    pub error: Option<String>,
}

/// Result of applying a code action. Command JSON is returned to the UI rather
/// than discarded when an action has no workspace edit.
#[derive(Debug, Clone, PartialEq)]
pub enum CodeActionOutcome {
    Applied,
    CommandOnly(serde_json::Value),
    AppliedAndCommand(serde_json::Value),
}

/// Document-symbol picker. Symbol ranges use editor (Unicode scalar) coordinates.
#[derive(Debug, Clone)]
pub struct DocumentSymbolPickerState {
    pub request_id: u64,
    /// Local syntax or breadcrumb snapshot and initially selected symbol. No LSP request.
    pub(crate) local: Option<(DocumentId, LanguageId, usize)>,
    pub path: PathBuf,
    pub document_version: u64,
    pub loading: bool,
    pub symbols: Vec<LspDocumentSymbol>,
    pub error: Option<String>,
}

struct ActiveLspContext {
    path: PathBuf,
    language: LanguageId,
    version: u64,
    buffer: TextBuffer,
    cursor: Position,
    selection: Range,
    diagnostics: Vec<Diagnostic>,
}

/// Floating autocomplete popup state triggered by `Ctrl+Space` or `.`/`::`.
#[derive(Debug, Clone, Default)]
pub struct CompletionPopupState {
    pub open: bool,
    pub path: Option<PathBuf>,
    pub items: Vec<vsr_lsp::LspCompletionItem>,
    pub selected: usize,
}

/// Floating LSP hover documentation popup.
#[derive(Debug, Clone)]
pub struct HoverPopupState {
    pub path: PathBuf,
    pub pos: vsr_core::Position,
    pub text: String,
}

/// Persistent Run & Debug panel state (wired to live `DapHost` session).
#[derive(Debug, Clone, Default)]
pub struct DebugPanelState {
    pub(crate) launch: crate::launch::LaunchProfiles,
    pub(crate) container: crate::containers::debug::Controller,
    pub(crate) breakpoints: breakpoints::State,
    pub(crate) watches: watches::Watches,
    revision: u64,
    resume_pending: bool,
    pub selected_adapter: String,
    pub(crate) adapter_pinned: bool,
    pub program_path: String,
    pub args_text: String,
    pub status_message: String,
    pub running: bool,
    pub console_lines: DebugConsole,
    /// Current REPL input text in the Debug Console.
    pub console_input: String,
    /// DAP session lifecycle state.
    pub dap_state: Option<DapState>,
    /// Current debug threads.
    pub threads: Vec<DapThread>,
    /// Currently selected thread ID.
    pub selected_thread: Option<i64>,
    /// Stack frames for the selected thread.
    pub stack_frames: Vec<DapStackFrame>,
    /// Currently selected stack frame ID.
    pub selected_frame: Option<i64>,
    /// Scopes for the selected frame.
    pub scopes: Vec<DapScope>,
    /// Variables keyed by variables_reference.
    pub variables: HashMap<i64, Vec<DapVariable>>,
    /// Expanded variable references (for nested display).
    pub expanded_vars: std::collections::BTreeSet<i64>,
}

impl DebugPanelState {
    fn manual_config(
        &self,
        workspace: Option<&Path>,
    ) -> Result<(&'static vsr_lsp::DebugAdapterSpec, DapLaunchConfig), String> {
        let program = self.program_path.trim();
        if program.is_empty() {
            return Err("Program path is required".to_owned());
        }
        let adapter = crate::launch::adapter(self.selected_adapter.trim())?;
        let program = workspace.map_or_else(|| PathBuf::from(program), |root| root.join(program));
        Ok((
            adapter,
            DapLaunchConfig {
                name: format!("Debug {}", program.display()),
                program,
                args: self.args_text.split_whitespace().map(ToOwned::to_owned).collect(),
                cwd: workspace.map(Path::to_path_buf),
                stop_on_entry: false,
                env: Vec::new(),
            },
        ))
    }

    pub(crate) fn report_error(&mut self, message: String) {
        self.console_lines.push(format!("[error] {message}"));
        self.status_message = message;
    }

    fn clear_frames(&mut self) {
        self.watches.invalidate();
        self.selected_frame = None;
        self.stack_frames.clear();
        self.scopes.clear();
        self.variables.clear();
        self.expanded_vars.clear();
    }

    fn resumed(&mut self) {
        self.resume_pending = false;
        self.running = true;
        self.dap_state = Some(DapState::Running);
        self.status_message = "DAP state: Running".to_owned();
        self.clear_frames();
    }

    pub(crate) fn reset_session(&mut self) {
        self.container.reset();
        self.watches = watches::Watches::default();
        self.revision = 0;
        self.resume_pending = false;
        self.running = false;
        self.dap_state = Some(DapState::Terminated);
        self.threads.clear();
        self.selected_thread = None;
        self.breakpoints.reset_session();
        self.clear_frames();
    }
}

/// Full application state — decoupled from `eframe::App` so it can be constructed headlessly.
pub struct VsrAppState {
    pub runtime: Arc<Runtime>,
    pub paths: AppPaths,
    pub settings: Settings,
    pub(crate) folder_settings: crate::folder_settings::Cache,
    /// One-shot request from the Open User Settings (JSON) command.
    pub settings_json_requested: bool,
    pub raw_settings_draft: String,
    pub raw_settings_error: Option<String>,
    pub theme: ColorTheme,
    pub(crate) theme_before_preview: Option<ColorTheme>,
    pub palette: ThemePalette,
    pub keybindings: KeybindingMatcher,
    pub log_buffer: LogBuffer,

    // Workspace
    pub workspace_root: Option<PathBuf>,
    pub(crate) container_shell: Option<crate::containers::Route>,
    pub(crate) workspace_file: Option<PathBuf>,
    // Keep an untitled workspace's recovery lock when its first row moves.
    pub(crate) untitled_origin: Option<PathBuf>,
    pub(crate) saved_folders: Vec<(PathBuf, serde_json::Value)>,
    pub(crate) folders: Vec<(PathBuf, String)>,
    pub file_tree: Option<FileTree>,
    pub file_index: Arc<Vec<PathBuf>>,
    pub(crate) file_ranking: quick_open::Cache,
    index_cancel: Arc<AtomicBool>,
    pub recent_workspaces: RecentWorkspaces,
    pub watcher: Option<WorkspaceWatcherHandle>,
    watcher_session: Arc<()>,
    pub(crate) test_watch: crate::testing::Watch,

    // Editor, syntax & snippets
    pub highlighter: SyntaxHighlighter,
    pub snippets: BTreeMap<String, Snippet>,
    pub snippet_session: Option<SnippetSession>,
    pub tabs: Vec<EditorTab>,
    pinned_tabs: BTreeSet<u64>,
    pub(crate) mru: crate::app::mru::History,
    pub(crate) navigation: navigation::History,
    closed_files: Vec<(PathBuf, Position, bool)>,
    pub active_tab: Option<u64>,
    /// The tab in the unfocused pane. Mirrors share an ID, buffer and undo history.
    pub secondary_tab: Option<u64>,
    pub split_editor: bool,
    pub(crate) split_layout: split::Layout,
    /// Hide only the other view. The persisted split ratio stays untouched.
    pub(crate) group_maximized: bool,
    /// A read-only view of an open tab, separate from editor groups and Hot Exit.
    pub(crate) markdown_side: Option<crate::preview::side::Side>,
    /// The second group is on the right, or below when stacked.
    pub(crate) right_pane_active: bool,
    pub diff_side_by_side: bool,
    pub dragged_tab_id: Option<u64>,
    pub next_tab_id: u64,
    pub next_doc_id: u64,
    pub next_untitled_num: usize,
    pub find_bar: FindBarState,
    pub editor_focused: bool,
    pub cursor_blink_epoch: std::time::Instant,
    pub workspace_diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,
    pub(crate) markers: markers::Markers,
    /// Captured FileSnapshot for each open file path, used to detect external modifications.
    pub file_snapshots: HashMap<PathBuf, FileSnapshot>,
    /// Non-destructive conflict state for files modified/deleted externally.
    pub conflict_states: HashMap<PathBuf, ConflictState>,

    // Layout chrome
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    pub active_view: ActivityView,
    pub(crate) activity_bar: activity_bar::Layout,
    pub panel_visible: bool,
    pub panel_height: f32,
    pub active_panel_tab: PanelTab,
    pub full_screen: bool,
    pub(crate) zen: Option<crate::app::zen::Mode>,
    pub hot_exit_enabled: bool,
    pub(crate) session_lock: Option<crate::session::Owner>,
    pub(crate) recovery_history: crate::session::History,
    /// True only after the user explicitly chooses to discard changes on exit.
    pub should_quit: bool,

    // Overlays & quick inputs
    pub overlay: Overlay,
    pub(crate) host: crate::host::Host,
    pub(crate) remote: crate::remote::Session,
    pub overlay_query: String,
    pub overlay_selected_idx: usize,
    pub overlay_focus_requested: bool,
    pub status_toast: Option<StatusToast>,

    // Search
    pub search: WorkspaceSearchState,

    // Source Control
    pub git: crate::git_roots::WorkspaceGit,
    pub git_blame_enabled: bool,
    pub git_blame_cache: HashMap<PathBuf, Vec<vsr_git::BlameLine>>,

    // Terminal
    pub terminal_manager: TerminalManager,
    pub(crate) terminal_link: Option<terminal_link::Pending>,
    pub(crate) task_runner: crate::tasks::Runner,
    pub terminal_focused: bool,
    pub(crate) terminal_find: Option<crate::ui::panel::terminal_find::FindBar>,
    /// Egui Id of the Debug Console REPL input while it is visible. Used to
    /// derive actual REPL keyboard focus each frame (see `debug_console_focused`).
    pub debug_console_repl_id: Option<egui::Id>,
    /// Whether the Debug Console REPL input actually holds keyboard focus.
    /// Derived from egui focus in `VsrApp::update` rather than inferred from the
    /// visible panel tab, so `debugConsoleFocus` reflects reality and editor
    /// shortcuts (F2, Ctrl+., references, ...) keep working while the Debug
    /// Console tab is merely open.
    pub debug_console_focused: bool,
    pub terminal_last_size: (u16, u16),
    pub terminal_selection: Option<TerminalSelection>,
    pub terminal_selecting: bool,

    // LSP, DAP & Extensions
    pub lsp_host: crate::lsp_host::LspHost,
    pub dap_host: crate::dap_host::DapHost,
    pub completion_popup: CompletionPopupState,
    pub hover_popup: Option<HoverPopupState>,
    /// Pending advanced LSP requests, keyed by the host-generated request ID.
    pub pending_lsp_requests: HashMap<u64, PendingLspRequest>,
    pub signature_help: Option<SignatureHelpState>,
    pub(crate) definition_picker: Option<definition::Picker>,
    pub(crate) lens_picker: Option<crate::lsp_host::lens::Picker>,
    pub(crate) workspace_symbols: Option<definition::symbols::Picker>,
    /// One-shot navigation. Only the painted pane knows the actual cell and viewport widths.
    pub(crate) reveal_target: Option<(DocumentId, u64, Position)>,
    pub references_picker: Option<ReferencesPickerState>,
    pub rename_picker: Option<RenamePickerState>,
    pub code_action_picker: Option<CodeActionPickerState>,
    pub document_symbol_picker: Option<DocumentSymbolPickerState>,
    pub discovered_servers: Vec<DiscoveredServer>,
    pub(crate) tools: tool_discovery::Discovery,
    pub lsp_states: HashMap<LanguageId, LspServerState>,
    pub debug: DebugPanelState,
    pub extensions: ExtensionRegistry,
    pub(crate) extension_scope_error: Option<String>,
    pub extensions_query: String,
    pub extensions_selected_id: Option<String>,
    pub include_vscode_extensions: bool,
    pub vscode_settings_detected: Option<PathBuf>,

    // Async bridge
    pub async_tx: mpsc::UnboundedSender<AsyncMessage>,
    pub async_rx: mpsc::UnboundedReceiver<AsyncMessage>,
    pub dap_tx: mpsc::UnboundedSender<crate::dap_host::DapHostMessage>,
    pub dap_rx: mpsc::UnboundedReceiver<crate::dap_host::DapHostMessage>,
    pub repaint_cb: Option<Arc<dyn Fn() + Send + Sync>>,
    // The initial workspace can start loading before eframe supplies its callback.
    startup_repaint: Arc<OnceLock<Arc<dyn Fn() + Send + Sync>>>,
}

impl VsrAppState {
    pub(crate) fn active_root(&self) -> Option<&PathBuf> {
        self.active_doc()
            .and_then(|d| d.path.as_ref())
            .and_then(|path| {
                self.folders.iter().find(|(root, _)| path.starts_with(root)).map(|(root, _)| root)
            })
            .or(self.workspace_root.as_ref())
    }
    /// Constructs a fully wired `VsrAppState` without requiring a display server.
    pub fn new(initial_path: Option<PathBuf>, log_buffer: LogBuffer) -> anyhow::Result<Self> {
        Self::new_with_paths(initial_path, log_buffer, AppPaths::discover())
    }

    /// All profile-scoped services use the same paths from startup onward.
    pub fn new_with_paths(
        initial_path: Option<PathBuf>,
        log_buffer: LogBuffer,
        paths: AppPaths,
    ) -> anyhow::Result<Self> {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?,
        );

        let _ = paths.ensure_dirs();

        let settings_path = paths.settings_path();
        let settings = if settings_path.is_file() {
            match Settings::load_from_file(&settings_path) {
                Ok(s) => {
                    log_buffer.push_info("config", format!("Loaded {}", settings_path.display()));
                    s
                }
                Err(err) => {
                    log_buffer.push_error("config", format!("Settings parse error: {err}"));
                    Settings::default()
                }
            }
        } else {
            Settings::default()
        };

        let raw_settings_draft = settings.to_json_pretty().unwrap_or_else(|_| "{}".to_owned());
        let theme = find_theme(&settings.workbench_color_theme);
        let palette = ThemePalette::for_settings(&theme, &settings);

        let keybindings =
            vsr_config::load_keybindings(&paths.keybindings_path()).unwrap_or_else(|err| {
                log_buffer.push_error("config", format!("Failed to load keybindings: {err}"));
                KeybindingMatcher::with_defaults()
            });

        let snippets = match vsr_config::load_snippets_dir(&paths.snippets_dir()) {
            Ok(snippets) => {
                log_buffer.push_info("snippets", format!("Loaded {} snippet(s)", snippets.len()));
                snippets
            }
            Err(err) => {
                log_buffer.push_error("snippets", format!("Snippet load error: {err}"));
                BTreeMap::new()
            }
        };

        let recent_workspaces = RecentWorkspaces::load_or_default(&paths.recent_workspaces_path());
        // Headless callers only need the catalog. Resolve PATH after the
        // desktop has painted, leaving status entries vacant until then.
        let discovered_servers = vsr_lsp::DEFAULT_SERVERS
            .iter()
            .cloned()
            .map(|spec| DiscoveredServer { spec, executable: None })
            .collect();

        let mut extensions = ExtensionRegistry::new();
        extensions.scan_default_dirs(&paths.extensions_dir(), false);
        let vscode_settings_detected = AppPaths::detect_vscode_settings();

        let (async_tx, async_rx) = mpsc::unbounded_channel();
        let (dap_tx, dap_rx) = mpsc::unbounded_channel();
        let lsp_host = crate::lsp_host::LspHost::new(Arc::clone(&runtime), async_tx.clone());
        let dap_host = crate::dap_host::DapHost::new(Arc::clone(&runtime), dap_tx.clone());

        let debug = DebugPanelState {
            selected_adapter: tool_discovery::FALLBACK.to_owned(),
            status_message: "Idle — DAP session ready".to_owned(),
            console_lines: [
                "VSRustium Debug Console (live DAP)".to_owned(),
                "Select a launch configuration or enter a program path in Run and Debug."
                    .to_owned(),
            ]
            .into_iter()
            .collect(),
            ..DebugPanelState::default()
        };

        let startup_repaint = Arc::<OnceLock<Arc<dyn Fn() + Send + Sync>>>::default();
        let mut state = Self {
            runtime,
            paths,
            settings,
            folder_settings: Default::default(),
            raw_settings_draft,
            settings_json_requested: false,
            raw_settings_error: None,
            theme,
            theme_before_preview: None,
            palette,
            keybindings,
            log_buffer,

            workspace_root: None,
            container_shell: None,
            workspace_file: None,
            untitled_origin: None,
            saved_folders: Vec::new(),
            folders: Vec::new(),
            file_tree: None,
            file_index: Arc::default(),
            file_ranking: quick_open::Cache::default(),
            index_cancel: Arc::default(),
            recent_workspaces,
            watcher: None,
            watcher_session: Arc::default(),
            test_watch: crate::testing::Watch::default(),

            highlighter: SyntaxHighlighter::new(),
            snippets,
            snippet_session: None,
            tabs: Vec::new(),
            pinned_tabs: BTreeSet::new(),
            mru: Default::default(),
            navigation: Default::default(),
            closed_files: Vec::new(),
            active_tab: None,
            secondary_tab: None,
            split_editor: false,
            split_layout: Default::default(),
            group_maximized: false,
            markdown_side: None,
            right_pane_active: false,
            diff_side_by_side: false,
            dragged_tab_id: None,
            next_tab_id: 1,
            next_doc_id: 1,
            next_untitled_num: 1,
            find_bar: FindBarState::default(),
            editor_focused: true,
            cursor_blink_epoch: std::time::Instant::now(),
            workspace_diagnostics: HashMap::new(),
            markers: Default::default(),
            file_snapshots: HashMap::new(),
            conflict_states: HashMap::new(),

            sidebar_visible: true,
            sidebar_width: 300.0,
            active_view: ActivityView::Explorer,
            activity_bar: activity_bar::Layout::default(),
            panel_visible: false,
            panel_height: 220.0,
            active_panel_tab: PanelTab::Terminal,
            full_screen: false,
            zen: None,
            hot_exit_enabled: false,
            session_lock: None,
            recovery_history: crate::session::History::default(),
            should_quit: false,

            overlay: Overlay::None,
            host: Default::default(),
            remote: Default::default(),
            overlay_query: String::new(),
            overlay_selected_idx: 0,
            overlay_focus_requested: false,
            status_toast: None,

            search: WorkspaceSearchState::default(),

            git: Default::default(),
            git_blame_enabled: false,
            git_blame_cache: HashMap::new(),

            terminal_manager: TerminalManager::new(),
            terminal_link: None,
            task_runner: Default::default(),
            terminal_focused: false,
            terminal_find: None,
            debug_console_repl_id: None,
            debug_console_focused: false,
            terminal_last_size: (24, 80),
            terminal_selection: None,
            terminal_selecting: false,

            lsp_host,
            dap_host,
            completion_popup: CompletionPopupState::default(),
            hover_popup: None,
            pending_lsp_requests: HashMap::new(),
            signature_help: None,
            definition_picker: None,
            lens_picker: None,
            workspace_symbols: None,
            reveal_target: None,
            references_picker: None,
            rename_picker: None,
            code_action_picker: None,
            document_symbol_picker: None,
            discovered_servers,
            tools: Default::default(),
            lsp_states: HashMap::new(),
            debug,
            extensions,
            extension_scope_error: None,
            extensions_query: String::new(),
            extensions_selected_id: None,
            include_vscode_extensions: false,
            vscode_settings_detected,

            async_tx,
            async_rx,
            dap_tx,
            dap_rx,
            repaint_cb: Some({
                let startup_repaint = Arc::clone(&startup_repaint);
                Arc::new(move || {
                    if let Some(cb) = startup_repaint.get() {
                        cb();
                    }
                })
            }),
            startup_repaint,
        };

        state.log_buffer.push_info(
            "vsr-app",
            format!(
                "VSRustium v{} initialized (theme: {})",
                env!("CARGO_PKG_VERSION"),
                state.theme.name
            ),
        );

        if let Some(path) = initial_path {
            if path.is_file() && path.extension().is_some_and(|ext| ext == "code-workspace") {
                state.open_workspace(&path);
            } else if path.is_dir() {
                state.open_folder(&path);
            } else if path.is_file() {
                if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    state.open_folder(parent);
                }
                state.open_file(&path);
            }
        }

        // A workspace loads its theme after applying its extension exclusions.
        if state.workspace_root.is_none() {
            let configured = state.settings.workbench_color_theme.clone();
            state.set_theme(&configured);
        }
        Ok(state)
    }

    /// Registers an optional repaint callback (called from background tasks/PTY threads).
    pub fn set_repaint_callback(&mut self, cb: Arc<dyn Fn() + Send + Sync>) {
        self.lsp_host.set_repaint_callback(Arc::clone(&cb));
        self.dap_host.set_repaint_callback(Arc::clone(&cb));
        let _ = self.startup_repaint.set(Arc::clone(&cb));
        self.repaint_cb = Some(cb);
    }

    /// Signals the UI framework to repaint if a callback is installed.
    pub fn request_repaint(&self) {
        if let Some(cb) = &self.repaint_cb {
            cb();
        }
    }

    /// Displays a transient notification message in the bottom-right corner / status log.
    pub fn toast(&mut self, level: NotificationLevel, message: impl Into<String>) {
        let msg = message.into();
        match level {
            NotificationLevel::Error => self.log_buffer.push_error("notify", &msg),
            _ => self.log_buffer.push_info("notify", &msg),
        }
        self.status_toast = Some(StatusToast {
            level,
            message: msg,
            expires_at: std::time::Instant::now() + std::time::Duration::from_secs(4),
        });
        self.request_repaint();
    }

    /// Switches active color theme and persists the setting in memory.
    pub fn set_theme(&mut self, name_or_id: &str) {
        let external = self
            .extensions
            .all_themes()
            .into_iter()
            .find(|(_, entry)| entry.label == name_or_id)
            .and_then(|(ext, entry)| {
                vsr_config::load_extension_theme(&ext.path, entry.path.as_ref()).ok()
            });
        let mut theme = if let Some(mut loaded) = external {
            loaded.name = name_or_id.to_owned();
            loaded
        } else {
            find_theme(name_or_id)
        };
        theme.customize(&self.settings.extra);
        self.settings.workbench_color_theme = theme.name.clone();
        self.palette = ThemePalette::for_settings(&theme, &self.settings);
        self.theme = theme;
        self.raw_settings_draft =
            self.settings.to_json_pretty().unwrap_or_else(|_| self.raw_settings_draft.clone());
        self.log_buffer.push_info("theme", format!("Switched theme to {}", self.theme.name));
    }

    /// Opens a workspace folder, builds the explorer tree, starts watcher, indexes files, and probes Git.
    pub fn open_folder(&mut self, folder: &Path) {
        self.try_open_folder(folder);
    }

    /// Report success so pending settings drafts survive a failed switch.
    pub(crate) fn try_open_folder(&mut self, folder: &Path) -> bool {
        if folder.extension().is_some_and(|ext| ext == "code-workspace") && folder.is_file() {
            return self.open_workspace(folder);
        }
        let canonical = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
        if !canonical.is_dir() {
            self.toast(
                NotificationLevel::Error,
                format!("Not a directory: {}", canonical.display()),
            );
            return false;
        }

        let name =
            canonical.file_name().unwrap_or(canonical.as_os_str()).to_string_lossy().to_string();
        self.activate_folders(vec![(canonical, name)], None)
    }

    pub(crate) fn activate_folders(
        &mut self,
        folders: Vec<(PathBuf, String)>,
        file: Option<PathBuf>,
    ) -> bool {
        self.set_folders(folders, file, false)
    }

    pub(crate) fn set_folders(
        &mut self,
        folders: Vec<(PathBuf, String)>,
        file: Option<PathBuf>,
        editing_workspace: bool,
    ) -> bool {
        let Some((canonical, _)) = folders.first().cloned() else { return false };
        // Invalidate any replace preview/apply state from a previous root.
        self.invalidate_replace_preview();
        self.clear_search_results();

        let excludes = self.settings.active_exclude_globs();
        match if folders.len() > 1 || file.is_some() {
            FileTree::from_folders(&folders, &excludes)
        } else {
            FileTree::new(&canonical, &excludes)
        } {
            Ok(tree) => self.file_tree = Some(tree),
            Err(err) => {
                self.toast(NotificationLevel::Error, format!("Explorer error: {err}"));
                return false;
            }
        }

        if !editing_workspace
            || self
                .search
                .folder_scope
                .as_ref()
                .is_some_and(|scope| !folders.iter().any(|(root, _)| scope.starts_with(root)))
        {
            self.search.folder_scope = None;
        }
        if self.workspace_root.as_deref() != Some(&canonical) {
            self.debug.launch = crate::launch::LaunchProfiles::default();
        }
        self.mru.cancel();
        if !editing_workspace {
            self.navigation = Default::default();
            self.markers = Default::default();
        }
        self.file_ranking.clear();
        self.file_index = Arc::default();
        if self.workspace_file != file {
            self.lsp_host.invalidate_workspace();
            self.saved_folders.clear();
        }
        crate::tasks::reset(self);
        self.stop_container_debug();
        self.stop_container_language();
        if !editing_workspace
            || file.is_some()
            || folders.len() == 1
            || !folders.iter().any(|(path, _)| Some(path) == self.untitled_origin.as_ref())
        {
            if self.workspace_id() != Some(file.as_ref().unwrap_or(&canonical)) {
                crate::session::flush_activity_bar(self);
            }
            self.untitled_origin = None;
        }
        self.workspace_file = file;
        self.container_shell = None;
        self.folders = folders;
        self.workspace_root = Some(canonical.clone());
        self.switch_breakpoint_workspace(editing_workspace);
        self.reload_extension_scope();
        self.reload_launch_profiles();
        self.reset_lsp_folders();

        self.reload_workspace_settings();
        self.record_workspace();
        self.log_buffer.push_info("workspace", format!("Opened folder {}", canonical.display()));

        self.start_watcher(&canonical);
        self.reset_git_workspace();
        true
    }

    /// Starts or restarts the debounced filesystem watcher for `root`.
    fn start_watcher(&mut self, root: &Path) {
        self.watcher = None;
        self.watcher_session = Arc::new(());
        let session = Arc::downgrade(&self.watcher_session);
        let roots = if self.folders.len() > 1 { self.roots() } else { vec![root.to_path_buf()] };
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn_blocking(move || {
            if session.strong_count() == 0 {
                return;
            }
            let result = WorkspaceWatcher::start_many(
                &roots.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
                std::time::Duration::from_millis(180),
            )
            .map_err(|err| err.to_string());
            if session.strong_count() == 0 {
                return;
            }
            let _ = tx.send(AsyncMessage::WatcherReady { session, result });
            if let Some(cb) = repaint {
                cb();
            }
        });
    }

    fn attach_watcher(&mut self, watcher: WorkspaceWatcher) {
        let (handle, rx) = watcher.into_parts();
        self.watcher = Some(handle);
        let Some(mut rx) = rx else { return };
        let session = Arc::downgrade(&self.watcher_session);
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            while let Some(batch) = rx.recv().await {
                let paths = batch.into_iter().map(|ev| ev.path).collect();
                if tx
                    .send(AsyncMessage::WatcherChanged { session: session.clone(), paths })
                    .is_err()
                {
                    break;
                }
                if let Some(cb) = &repaint {
                    cb();
                }
            }
        });
    }

    pub(crate) fn record_workspace(&mut self) {
        if let Some(path) = self.workspace_id().cloned() {
            // SSHFS mount points expire on disconnect and cannot be reopened.
            if self.remote.contains_path(&path) {
                return;
            }
            if let Err(err) = self.recent_workspaces.apply(&self.paths, RecentChange::Opened(path))
            {
                tracing::warn!("Could not record the recently opened workspace: {err}");
            }
        }
    }

    /// Cancel the previous scan and publish only the newest Quick Open index.
    pub fn spawn_file_index(&mut self, root: &Path) {
        self.index_cancel.store(true, Ordering::Relaxed);
        self.index_cancel = Arc::default();
        let cancel = Arc::clone(&self.index_cancel);
        let roots = if self.folders.len() > 1 { self.roots() } else { vec![root.to_path_buf()] };
        let excludes = self.settings.files_exclude.clone();
        let cache = self.folder_settings.clone();
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn_blocking(move || {
            let mut files = Vec::new();
            let filters = cache.filters(&cancel);
            let base = crate::folder_settings::exclusion_filter(&excludes);
            for root in roots {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(filter) = filters.get(&root).or_else(|| base.as_ref().ok()) {
                    files.extend(
                        vsr_workspace::index_workspace_files_filtered(
                            &root,
                            filter,
                            10_000,
                            Some(&cancel),
                        )
                        .unwrap_or_default(),
                    );
                }
            }
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let _ = tx.send(AsyncMessage::FileIndexReady {
                request: Arc::downgrade(&cancel),
                files,
                filters,
            });
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Fetches `git blame --porcelain` for `file_path` asynchronously.
    pub fn spawn_git_blame(&self, file_path: &Path) {
        let Some((repo, _)) = self.git.for_path(file_path) else {
            return;
        };
        let repo = repo.clone();
        let session = self.git.session();
        let Ok(rel) = file_path.strip_prefix(&repo) else {
            return;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let full_path = file_path.to_path_buf();
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            if let Ok(lines) = vsr_git::blame(&repo, &rel_str).await {
                let _ = tx.send(AsyncMessage::GitBlameReady { session, path: full_path, lines });
                if let Some(cb) = &repaint {
                    cb();
                }
            }
        });
    }

    /// Fetches line gutter diff markers for an open file.
    pub fn spawn_git_gutter(&self, file_path: &Path) {
        let Some((repo, _)) = self.git.for_path(file_path) else {
            return;
        };
        let repo = repo.clone();
        let session = self.git.session();
        let Ok(rel) = file_path.strip_prefix(&repo) else {
            return;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let full_path = file_path.to_path_buf();
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            if let Ok(marks) = vsr_git::line_gutter_diff(&repo, &rel_str).await {
                let _ = tx.send(AsyncMessage::GitGutterReady { session, path: full_path, marks });
                if let Some(cb) = &repaint {
                    cb();
                }
            }
        });
    }

    /// Builds identical `SearchOptions` for search, preview, and apply.
    /// The `cancel` flag is set by the caller.
    pub fn build_search_options(&self, cancel: Option<Arc<AtomicBool>>) -> SearchOptions {
        let include_globs = split_globs(&self.search.include_glob);
        let mut exclude_globs = self.settings.active_exclude_globs();
        exclude_globs.extend(split_globs(&self.search.exclude_glob));

        SearchOptions {
            query: self.search.query.clone(),
            folder_scope: self.search.folder_scope.clone(),
            case_sensitive: self.search.case_sensitive,
            whole_word: self.search.whole_word,
            is_regex: self.search.use_regex,
            include_globs,
            exclude_globs,
            sibling_exclude_globs: self.settings.sibling_exclude_globs(),
            cancel,
            ..SearchOptions::default()
        }
    }

    /// Invalidates any in-flight or displayed replace preview. Called when the
    /// query, options, root, or replacement text changes.
    ///
    /// Only the replace *preview* is cancelled here. An in-flight Replace All
    /// is deliberately allowed to run to completion: its apply generation and
    /// cancel flag are left untouched so the final summary — including a
    /// partial or `cancelled` one — is always surfaced instead of the message
    /// being dropped by a generation mismatch. The busy flag stays set while an
    /// apply is in flight so the sidebar keeps its inputs disabled.
    pub fn invalidate_replace_preview(&mut self) {
        self.search.replace_generation += 1;
        if let Some(flag) = self.search.replace_preview_cancel_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.search.replace_preview.clear();
        self.search.replace_applied = None;
        self.search.replace_error = None;
        self.search.expected_snapshots.clear();
        self.search.preview_sibling_filters.clear();
        if !self.search.replace_apply_running {
            self.search.replace_running = false;
        }
    }

    fn clear_search_results(&mut self) {
        if let Some(prev) = self.search.search_cancel_flag.take() {
            prev.store(true, Ordering::Relaxed);
        }
        // Even a cleared query or closed workspace must reject queued replies.
        self.search.last_generation += 1;
        self.search.running = false;
        self.search.summary = SearchSummary::default();
        self.search.error = None;
    }

    fn search_roots(&self) -> Vec<PathBuf> {
        let mut roots = self.roots();
        if let Some(scope) = &self.search.folder_scope {
            roots.retain(|root| scope.starts_with(root));
            if roots.len() != 1 || self.remote.is_mounted() {
                roots.clear();
            }
        }
        roots
    }

    /// Runs workspace-wide parallel content search on Tokio's blocking pool.
    pub fn trigger_workspace_search(&mut self) {
        self.clear_search_results();
        let roots = self.search_roots();
        if roots.is_empty() || self.search.query.is_empty() {
            if roots.is_empty() && self.search.folder_scope.is_some() {
                self.search.error = Some("Choose a folder in the current workspace.".into());
            }
            return;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.search.search_cancel_flag = Some(Arc::clone(&cancel));
        let generation = self.search.last_generation;
        self.search.running = true;

        let mut opts = self.build_search_options(Some(cancel));
        let cache = self.folder_settings.clone();
        let extra = split_globs(&self.search.exclude_glob);

        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let mut summary = SearchSummary::default();
                cache.apply_filters(&mut opts, &extra);
                for root in roots {
                    if opts.max_results == 0 {
                        summary.truncated = true;
                        break;
                    }
                    let part = vsr_workspace::search_workspace(&root, &opts)?;
                    opts.max_results = opts.max_results.saturating_sub(part.results.len());
                    summary.files_searched += part.files_searched;
                    summary.results.extend(part.results);
                    summary.truncated |= part.truncated;
                    summary.cancelled |= part.cancelled;
                    if summary.cancelled {
                        break;
                    }
                }
                Ok::<_, vsr_workspace::WorkspaceError>(summary)
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
            let _ = tx.send(AsyncMessage::SearchFinished { generation, result: res });
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Spawns an async workspace-wide replace preview. Captures FileSnapshots
    /// for all previewed files so the apply can use checked replacements.
    pub fn trigger_replace_preview(&mut self) {
        if self.search.replace_apply_running {
            return;
        }
        self.invalidate_replace_preview();
        let roots = self.search_roots();
        if roots.is_empty() || self.search.query.is_empty() {
            return;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.search.replace_preview_cancel_flag = Some(Arc::clone(&cancel));
        let generation = self.search.replace_generation;
        self.search.replace_running = true;
        self.search.replace_error = None;
        self.search.replace_applied = None;

        let mut opts = self.build_search_options(Some(cancel));
        let cache = self.folder_settings.clone();
        let extra = split_globs(&self.search.exclude_glob);
        let replacement = self.search.replace_text.clone();

        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                cache.apply_filters(&mut opts, &extra);
                preview_replacements(&roots, &opts, &replacement).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let _ = tx.send(AsyncMessage::ReplacePreviewFinished { generation, result: res });
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Spawns an async workspace-wide replace apply using checked replacements
    /// with expected snapshots captured at preview time.
    ///
    /// Conservatively refuses to apply while any dirty editor under the root exists.
    pub fn trigger_replace_all(&mut self) {
        if self.workspace_root.is_none() {
            return;
        }
        if self.search.folder_scope.is_some() && self.search_roots().is_empty() {
            self.search.replace_error = Some("Choose a folder in the current workspace.".into());
            return;
        }

        // Conservatively refuse while any dirty editor is open under the root.
        if self.has_dirty_editor_under_root() {
            self.search.replace_error = Some(
                "Cannot replace while dirty editors are open. Save or close them first.".to_owned(),
            );
            return;
        }

        if self.search.query.is_empty()
            || self.search.replace_preview.is_empty()
            || self.search.replace_preview_cancel_flag.is_some()
        {
            self.search.replace_error =
                Some("Run a preview first; there is nothing to apply.".to_owned());
            return;
        }

        // Never supersede an in-flight apply: its ReplaceApplied message must
        // always be surfaced, even when it reports a partial/cancelled apply.
        if self.search.replace_apply_running {
            self.search.replace_error = Some("A replace apply is already in progress.".to_owned());
            return;
        }

        if let Some(prev) = self.search.replace_apply_cancel_flag.take() {
            prev.store(true, Ordering::Relaxed);
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.search.replace_apply_cancel_flag = Some(Arc::clone(&cancel));
        self.search.replace_apply_generation += 1;
        let generation = self.search.replace_apply_generation;
        self.search.replace_apply_running = true;
        self.search.replace_running = true;
        self.search.replace_error = None;

        // Move the reviewed rows to the worker. Never run a second search
        // with mutable fields from the panel or consume an unreviewed row.
        let plan = ReplacePlan {
            folder_scope: self.search.folder_scope.clone(),
            changes: std::mem::take(&mut self.search.replace_preview),
            snapshots: std::mem::take(&mut self.search.expected_snapshots),
            sibling_filters: std::mem::take(&mut self.search.preview_sibling_filters),
        };

        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || plan.apply(Some(&cancel)))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()));
            let _ = tx.send(AsyncMessage::ReplaceApplied { generation, result: res });
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Returns `true` if any open editor tab under the workspace root is dirty.
    pub fn has_dirty_editor_under_root(&self) -> bool {
        let Some(root) = &self.workspace_root else {
            return false;
        };
        self.tabs.iter().any(|tab| {
            if !tab.is_dirty() {
                return false;
            }
            match tab.file_path() {
                Some(p) => {
                    p.starts_with(root) || self.folders.iter().any(|(dir, _)| p.starts_with(dir))
                }
                None => true, // untitled buffers are conservatively treated as under-root
            }
        })
    }

    /// Captures a FileSnapshot for `path` and stores it. Called when opening files.
    pub fn capture_file_snapshot(&mut self, path: &Path) {
        if let Ok(snapshot) = FileSnapshot::capture(path) {
            self.file_snapshots.insert(path.to_path_buf(), snapshot);
            self.conflict_states.remove(path);
        }
    }

    /// Refreshes the stored FileSnapshot for `path` after a successful save.
    pub fn refresh_file_snapshot(&mut self, path: &Path) {
        self.capture_file_snapshot(path);
    }

    /// Removes the snapshot and conflict state for a closed file.
    pub fn remove_file_snapshot(&mut self, path: &Path) {
        self.file_snapshots.remove(path);
        self.conflict_states.remove(path);
    }

    /// Checks whether `path` has been modified or deleted externally relative to
    /// its captured snapshot. Updates `conflict_states` accordingly.
    /// Returns `true` if a conflict was detected.
    pub fn check_file_conflict(&mut self, path: &Path) -> bool {
        let Some(snapshot) = self.file_snapshots.get(path).copied() else {
            return false;
        };
        match check_external_modification(path, &snapshot) {
            Ok(ExternalChangeStatus::Unchanged) => {
                self.conflict_states.remove(path);
                false
            }
            Ok(ExternalChangeStatus::Modified(fresh)) => {
                self.conflict_states.insert(path.to_path_buf(), ConflictState::Modified(fresh));
                true
            }
            Ok(ExternalChangeStatus::Deleted) => {
                self.conflict_states.insert(path.to_path_buf(), ConflictState::Deleted);
                true
            }
            Err(err) => {
                self.conflict_states
                    .insert(path.to_path_buf(), ConflictState::Error(err.to_string()));
                true
            }
        }
    }

    /// Checks all open file paths for external modifications. Called from WatcherChanged.
    pub fn check_open_file_conflicts(&mut self, changed_paths: &[PathBuf]) {
        let open_paths: Vec<PathBuf> =
            self.tabs.iter().filter_map(|t| t.file_path().map(Path::to_path_buf)).collect();
        for path in &open_paths {
            // Only check files that were actually changed by the watcher, or all open files
            // if the watcher batch is empty (conservative).
            if changed_paths.is_empty() || changed_paths.iter().any(|p| p == path) {
                self.check_file_conflict(path);
            }
        }
    }

    /// Reloads a clean (non-dirty) buffer from disk. Never auto-reloads dirty content.
    /// Returns `true` if the reload succeeded.
    pub fn reload_clean_buffer(&mut self, path: &Path) -> bool {
        // `open_file` stores the canonical path in the tab (on Windows this is
        // often the extended `\\?\` form), so canonicalize the incoming path
        // the same way before the tab lookup, read, snapshot, and LSP
        // notification; otherwise a non-canonical path (e.g. a plain temp
        // path) never matches the tab.
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let path = canonical.as_path();
        // An older Git diff tab can have the same path as the live editor.
        let Some(tab_idx) = self.tabs.iter().position(|tab| {
            matches!(&tab.content, TabContent::Editor(doc) if doc.path.as_deref() == Some(path))
        }) else {
            return false;
        };
        // The notebook modal keeps unapplied cells, results and its kernel
        // outside the document, keyed by version. Preserve the old snapshot
        // too, so Save still detects a concurrent change on disk.
        if self.tabs[tab_idx].is_dirty()
            || (self.overlay == Overlay::Notebook && self.active_tab == Some(self.tabs[tab_idx].id))
        {
            return false;
        }
        let Ok((bytes, snapshot)) = FileSnapshot::read(path) else {
            return false;
        };
        let doc_id = {
            let TabContent::Editor(doc) = &mut self.tabs[tab_idx].content else {
                return false;
            };
            doc.id
        };
        let mut new_doc = EditorDocument::from_bytes(doc_id, Some(path.to_path_buf()), &bytes);
        // Preserve settings
        if let TabContent::Editor(doc) = &mut self.tabs[tab_idx].content {
            new_doc.tab_size = doc.tab_size;
            new_doc.insert_spaces = doc.insert_spaces;
            new_doc.auto_closing_brackets = doc.auto_closing_brackets;
            new_doc.breakpoints = std::mem::take(&mut doc.breakpoints);
            new_doc.breakpoints.truncate(new_doc.buffer.len_lines());
            if self.file_snapshots.get(path).is_none_or(|old| {
                old.size != snapshot.size || old.fnv1a_hash != snapshot.fnv1a_hash
            }) {
                new_doc.breakpoints.require_review();
            }
            // LSP versions must stay monotonic across the reload: the server has
            // already seen `doc.version`, so the reloaded buffer continues at
            // `doc.version + 1` instead of restarting at 1 (which would regress
            // the wire version and desync the server, e.g. after Replace All).
            new_doc.version = doc.version.saturating_add(1);
        }
        self.lsp_host.did_change_lazy(
            path,
            new_doc.language,
            new_doc.version as i32,
            Vec::new(),
            || new_doc.buffer.text(),
        );
        self.tabs[tab_idx].content = TabContent::Editor(Box::new(new_doc));
        self.file_snapshots.insert(path.to_owned(), snapshot);
        self.conflict_states.remove(path);
        self.sync_breakpoints_for_file(path);
        self.invalidate_snippet_session();
        true
    }

    /// Returns the conflict state for `path`, if any.
    pub fn conflict_state(&self, path: &Path) -> Option<&ConflictState> {
        self.conflict_states.get(path)
    }

    /// Clears the conflict state for `path` (e.g. after user confirmation to overwrite).
    pub fn clear_conflict(&mut self, path: &Path) {
        self.conflict_states.remove(path);
    }

    /// Explicitly allows overwriting a file that was modified externally.
    /// Accepts only the revision shown in the conflict. A later change still
    /// blocks the next save. Only applicable to `Modified` conflicts.
    pub fn overwrite_conflict_anyway(&mut self, path: &Path) -> bool {
        match self.conflict_states.get(path) {
            Some(ConflictState::Modified(reviewed)) => {
                self.file_snapshots.insert(path.to_owned(), *reviewed);
                self.conflict_states.remove(path);
                true
            }
            _ => false,
        }
    }

    /// Reloads clean (non-dirty) open buffers that were modified by a workspace apply.
    /// Only reloads buffers whose paths appear in the apply summary with an
    /// `Applied` outcome. Never touches dirty buffers.
    fn reload_clean_buffers_after_apply(&mut self, summary: &CheckedReplaceApplySummary) {
        let modified_paths: std::collections::BTreeSet<PathBuf> = summary
            .results
            .iter()
            .filter(|r| matches!(r.outcome, vsr_workspace::ReplaceFileOutcome::Applied { .. }))
            .map(|r| r.path.clone())
            .collect();
        let paths: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter_map(|t| {
                let path = t.file_path()?.to_path_buf();
                if !t.is_dirty() && modified_paths.contains(&path) {
                    Some(path)
                } else {
                    None
                }
            })
            .collect();
        for path in paths {
            self.reload_clean_buffer(&path);
        }
    }

    /// Respawns the file index if a workspace root is set.
    fn spawn_file_index_if_root(&mut self) {
        if let Some(root) = self.workspace_root.clone() {
            self.spawn_file_index(&root);
        }
    }

    pub(crate) fn hide_panel(&mut self) {
        self.terminal_find = None;
        self.panel_visible = false;
        self.terminal_focused = false;
        self.debug_console_focused = false;
        self.debug_console_repl_id = None;
        self.editor_focused = self.active_doc().is_some();
    }

    /// Creates a new untitled editor tab and activates it.
    pub fn new_untitled_tab(&mut self) -> u64 {
        let doc_id = DocumentId(self.next_doc_id);
        self.next_doc_id += 1;
        let name = format!("Untitled-{}", self.next_untitled_num);
        self.next_untitled_num += 1;
        let mut doc = EditorDocument::new_untitled(doc_id, name);
        doc.tab_size = self.settings.editor_tab_size;
        doc.insert_spaces = self.settings.editor_insert_spaces;
        doc.auto_closing_brackets = !matches!(
            self.settings.editor_auto_closing_brackets,
            vsr_config::AutoClosingBrackets::Never
        );

        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(EditorTab { id: tab_id, content: TabContent::Editor(Box::new(doc)) });
        self.select_tab(tab_id);
        tab_id
    }

    /// Opens a file from disk (or focuses its tab if already open).
    pub fn open_file(&mut self, path: &Path) -> Option<u64> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(existing) = self.tabs.iter().find(|tab| {
            matches!(&tab.content, TabContent::Editor(doc) if doc.path.as_deref() == Some(canonical.as_path()))
        }) {
            let id = existing.id;
            self.select_tab(id);
            return Some(id);
        }

        let (bytes, snapshot) = match FileSnapshot::read(&canonical) {
            Ok(loaded) => loaded,
            Err(err) => {
                self.toast(
                    NotificationLevel::Error,
                    format!("Failed to open {}: {err}", canonical.display()),
                );
                return None;
            }
        };

        Some(self.register_file(canonical, &bytes, snapshot))
    }

    // Both open paths supply bytes and the conflict baseline from the same
    // handle, after checking that no editor already owns the target path.
    fn register_file(&mut self, canonical: PathBuf, bytes: &[u8], snapshot: FileSnapshot) -> u64 {
        let doc_id = DocumentId(self.next_doc_id);
        self.next_doc_id += 1;
        let mut doc = EditorDocument::from_bytes(doc_id, Some(canonical.clone()), bytes);
        self.resource_options(&canonical).apply(&mut doc);
        self.debug.breakpoints.catalog.attach(&mut doc, snapshot);
        crate::tasks::problems::opened(self, &canonical, &snapshot);
        if let Some(diags) = self.workspace_diagnostics.get(&canonical) {
            doc.set_diagnostics(diags.clone());
        }

        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;
        let doc_lang = doc.language;
        let doc_ver = doc.version as i32;
        self.lsp_host.ensure_for(&canonical, doc_lang);
        if self.lsp_host.client(doc_lang).is_some_and(|client| !client.accepts_document(&canonical))
        {
            self.toast(NotificationLevel::Warning, "This file is outside the mounted project. It will not be sent to the container language server.");
        }
        // Newly starting servers receive didOpen for matching tabs on LspClientReady.
        self.lsp_host.did_open_lazy(&canonical, doc_lang, doc_ver, || doc.buffer.text());
        self.tabs.push(EditorTab { id: tab_id, content: TabContent::Editor(Box::new(doc)) });
        self.select_tab(tab_id);
        self.file_snapshots.insert(canonical.clone(), snapshot);
        self.conflict_states.remove(&canonical);
        self.spawn_git_gutter(&canonical);
        tab_id
    }

    /// Opens a file and places the cursor on a 1-based `(line, column)`.
    pub fn open_file_at(&mut self, path: &Path, line_1based: usize, col_1based: usize) {
        let origin = self.active_tab;
        if self.open_file(path).is_some() {
            self.jump_to(
                origin,
                Position::new(line_1based.saturating_sub(1), col_1based.saturating_sub(1)),
            );
        }
    }

    fn navigate_to(&mut self, pos: Position) {
        let Some(doc) = self.active_doc_mut() else { return };
        let pos = doc.buffer.clamp_position(pos);
        doc.set_cursor_position(pos);
        doc.scroll.first_visible_line = pos.line.saturating_sub(5);
        doc.scroll.offset_x = 0.;
        self.reveal_target = Some((doc.id, doc.version, pos));
        self.request_repaint();
    }

    /// Called once by the desktop shell, after opening any command-line file.
    pub fn open_startup_editor(&mut self) {
        if !self.tabs.is_empty() {
            return;
        }
        match self.settings.extra.get("workbench.startupEditor").and_then(|v| v.as_str()) {
            Some("none") => {}
            Some("newUntitledFile") => {
                self.new_untitled_tab();
            }
            Some("welcomePageInEmptyWorkbench") if self.workspace_root.is_some() => {}
            _ => self.open_welcome_tab(),
        }
    }

    /// Opens the Welcome editor or focuses the existing instance.
    pub fn open_welcome_tab(&mut self) {
        let id = self.tabs.iter().find(|t| matches!(t.content, TabContent::Welcome)).map(|t| t.id);
        let id = id.unwrap_or_else(|| {
            let id = self.next_tab_id;
            self.next_tab_id += 1;
            self.tabs.push(EditorTab { id, content: TabContent::Welcome });
            id
        });
        self.select_tab(id);
    }

    /// Opens one Keyboard Shortcuts tab per window.
    pub(crate) fn open_shortcuts_tab(&mut self) {
        let existing = self.tabs.iter().find(|t| matches!(t.content, TabContent::Shortcuts));
        let id = if let Some(tab) = existing {
            tab.id
        } else {
            let id = self.next_tab_id;
            self.next_tab_id += 1;
            self.tabs.push(EditorTab { id, content: TabContent::Shortcuts });
            id
        };
        self.select_tab(id);
    }

    /// Opens or focuses the interactive Settings tab.
    pub fn open_settings_tab(&mut self) {
        if let Some(existing) = self.tabs.iter().find(|t| matches!(t.content, TabContent::Settings))
        {
            self.select_tab(existing.id);
            return;
        }
        self.raw_settings_draft =
            self.settings.to_json_pretty().unwrap_or_else(|_| "{}".to_owned());
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(EditorTab { id, content: TabContent::Settings });
        self.select_tab(id);
    }

    /// Opens or focuses a Git diff tab.
    pub fn open_diff_tab(
        &mut self,
        path: PathBuf,
        rel_path: String,
        staged: bool,
        diff: impl Into<GitPreview>,
    ) {
        let diff = Arc::new(diff.into());
        if let Some(existing) = self.tabs.iter_mut().find(|t| {
            matches!(&t.content, TabContent::Diff { path: p, staged: s, .. } if p == &path && *s == staged)
        }) {
            existing.content = TabContent::Diff { path, rel_path, staged, diff };
            let id = existing.id;
            self.select_tab(id);
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs
            .push(EditorTab { id, content: TabContent::Diff { path, rel_path, staged, diff } });
        self.select_tab(id);
    }

    pub(crate) fn tab_pinned(&self, id: u64) -> bool {
        self.pinned_tabs.contains(&id)
    }

    /// Both panes share the strip. Only move the requested tab across the
    /// boundary so the order of its neighbors and physical pane IDs stay put.
    pub(crate) fn set_tab_pinned(&mut self, id: u64, pinned: bool) {
        let Some(from) = self.tabs.iter().position(|tab| tab.id == id) else { return };
        if pinned == self.tab_pinned(id) {
            return;
        }
        let to = if pinned {
            // The tab menu stays accessible while the save prompt is open.
            // Cancel rather than redirecting an imminent discard click to a
            // different editor. A pin on a later tab only removes that ID.
            if let Overlay::ConfirmCloseTab { tab_id, remaining, bulk: true } = &mut self.overlay {
                if *tab_id == id {
                    self.overlay = Overlay::None;
                } else {
                    remaining.retain(|candidate| *candidate != id);
                }
            }
            let boundary = self.pinned_tabs.len();
            self.pinned_tabs.insert(id);
            boundary
        } else {
            self.pinned_tabs.remove(&id);
            self.pinned_tabs.len()
        };
        if from != to {
            let tab = self.tabs.remove(from);
            self.tabs.insert(to, tab);
        }
        self.request_repaint();
    }

    /// Closes a tab immediately, updating active and secondary pane selections.
    pub fn close_tab(&mut self, tab_id: u64) {
        if self.active_tab == Some(tab_id) || self.secondary_tab == Some(tab_id) {
            self.invalidate_snippet_session();
        }
        let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let removed = self.tabs.remove(pos);
        self.mru.closed(tab_id);
        self.navigation.closed(tab_id);
        if self.markdown_side.as_ref().is_some_and(|side| side.tab == tab_id) {
            crate::preview::side::close(self);
        }
        let pinned = self.pinned_tabs.remove(&tab_id);
        if let TabContent::Editor(doc) = removed.content {
            if self.debug.breakpoints.draft.as_ref().is_some_and(|draft| draft.id == doc.id) {
                self.debug.breakpoints.draft = None;
            }
            if let Some(path) = &doc.path {
                self.close_breakpoint_editor(&doc);
                self.closed_files.retain(|(file, ..)| file != path);
                if self.closed_files.len() >= 32 {
                    self.closed_files.remove(0);
                }
                self.closed_files.push((path.clone(), doc.cursor_position(), pinned));
                self.lsp_host.did_close(path, doc.language);
                self.pending_lsp_requests.retain(|_, request| request.path != *path);
                self.remove_file_snapshot(path);
            }
            self.highlighter.remove_document(doc.id);
        }
        if self.active_tab == Some(tab_id) {
            // On close, prefer the currently visible neighbor.
            self.definition_picker = None;
            self.lens_picker = None;
            self.workspace_symbols = None;
            let other = self.secondary_tab.filter(|id| self.split_editor && *id != tab_id);
            self.join_editors();
            if let Some(next) =
                other.or_else(|| self.tabs.get(pos).or(self.tabs.last()).map(|t| t.id))
            {
                self.select_tab(next);
            } else {
                self.active_tab = None;
                self.editor_focused = false;
            }
        } else if self.secondary_tab == Some(tab_id) {
            self.join_editors();
        }
    }

    /// SSHFS mount paths are temporary. Never reopen an editor against the
    /// local directory or a different mount that took its place.
    pub(crate) fn close_remote_tabs(&mut self, root: &Path) {
        let ids = self
            .tabs
            .iter()
            .filter(|t| !t.is_dirty() && t.file_path().is_some_and(|p| p.starts_with(root)))
            .map(|t| t.id)
            .collect::<Vec<_>>();
        // A large remote session must not evict local entries from the
        // bounded Reopen Closed Editor history.
        let mut history = std::mem::take(&mut self.closed_files);
        history.retain(|(file, ..)| !file.starts_with(root));
        for id in ids {
            self.close_tab(id);
        }
        self.closed_files = history;
    }

    /// Restore the last closed file from disk, skipping stale history entries.
    pub fn reopen_closed_file(&mut self) {
        while let Some((path, pos, pinned)) = self.closed_files.pop() {
            // A stale alias must not transfer its pin or cursor to another
            // open editor if this name now points to a different file.
            if path.canonicalize().as_ref().ok() != Some(&path) {
                continue;
            }
            if self
                .tabs
                .iter()
                .any(|t| matches!(&t.content,TabContent::Editor(d) if d.path.as_ref()==Some(&path)))
                || !path.is_file()
            {
                continue;
            }
            if let Some(id) = self.open_file(&path) {
                if pinned {
                    self.set_tab_pinned(id, true);
                }
                self.navigate_to(pos);
            }
            return;
        }
        self.toast(NotificationLevel::Info, "No recently closed files to reopen");
    }

    /// Requests closing a tab, prompting for confirmation if it has unsaved changes.
    pub fn request_close_tab(&mut self, tab_id: u64) {
        // Closing just one view of a mirror leaves the shared buffer open.
        if self.split_tabs() == Some([tab_id, tab_id]) {
            self.join_editors();
            return;
        }
        self.close_stack(vec![tab_id], false);
    }

    /// Process a stack of tab IDs, pausing at each unsaved editor. Cancelling
    /// the confirmation drops the rest of the stack without closing anything else.
    pub fn request_close_tabs(&mut self, remaining: Vec<u64>) {
        self.close_stack(remaining, true);
    }

    fn close_stack(&mut self, mut remaining: Vec<u64>, bulk: bool) {
        while let Some(tab_id) = remaining.pop() {
            if bulk && self.tab_pinned(tab_id) {
                continue;
            }
            if self.tabs.iter().any(|t| t.id == tab_id && t.is_dirty()) {
                self.overlay = Overlay::ConfirmCloseTab { tab_id, remaining, bulk };
                break;
            }
            self.close_tab(tab_id);
        }
    }

    /// Close commands protect pins. Explicit Close, shutdown and workspace
    /// changes use their existing confirmation paths for every dirty buffer.
    pub(crate) fn close_unpinned_tabs(&mut self) {
        let ids = self.tabs.iter().rev().filter(|t| !self.tab_pinned(t.id)).map(|t| t.id).collect();
        self.request_close_tabs(ids);
    }

    /// Closes unpinned tabs except `keep_id`, confirming unsaved edits individually.
    pub fn close_other_tabs(&mut self, keep_id: u64) {
        self.invalidate_snippet_session();
        let ids = self
            .tabs
            .iter()
            .rev()
            .filter(|t| t.id != keep_id && !self.tab_pinned(t.id))
            .map(|t| t.id)
            .collect();
        self.select_tab(keep_id);
        self.request_close_tabs(ids);
    }

    /// Closes all unpinned, saved (non-dirty) tabs.
    pub fn close_saved_tabs(&mut self) {
        let ids: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| !t.is_dirty() && !self.tab_pinned(t.id))
            .map(|t| t.id)
            .collect();
        for id in ids {
            self.close_tab(id);
        }
    }

    /// Moves tab `drag_id` to the position currently occupied by `target_id`.
    pub fn reorder_tab(&mut self, drag_id: u64, target_id: u64) {
        if drag_id == target_id || self.tab_pinned(drag_id) != self.tab_pinned(target_id) {
            return;
        }
        let Some(from) = self.tabs.iter().position(|t| t.id == drag_id) else {
            return;
        };
        let Some(to) = self.tabs.iter().position(|t| t.id == target_id) else {
            return;
        };
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
    }

    /// Returns `true` if any open tab has unsaved modifications.
    pub fn has_dirty_tabs(&self) -> bool {
        self.tabs.iter().any(EditorTab::is_dirty)
    }

    /// Returns a reference to the active tab.
    pub fn active_tab_ref(&self) -> Option<&EditorTab> {
        let id = self.active_tab?;
        self.tabs.iter().find(|t| t.id == id)
    }

    /// Returns a mutable reference to the active `EditorDocument`, if any.
    pub fn active_doc_mut(&mut self) -> Option<&mut EditorDocument> {
        let id = self.active_tab?;
        let tab = self.tabs.iter_mut().find(|t| t.id == id)?;
        match &mut tab.content {
            TabContent::Editor(doc) => Some(doc.as_mut()),
            _ => None,
        }
    }

    /// Returns a reference to the active `EditorDocument`, if any.
    pub fn active_doc(&self) -> Option<&EditorDocument> {
        match &self.active_tab_ref()?.content {
            TabContent::Editor(doc) => Some(doc.as_ref()),
            _ => None,
        }
    }

    /// Ends snippet tabstop navigation without changing the document.
    pub fn invalidate_snippet_session(&mut self) {
        self.snippet_session = None;
    }

    /// Called after an editor edit to reconcile the active snippet session.
    ///
    /// If the edit was within the active tabstop, the session remains alive with
    /// shifted tabstop offsets. Otherwise, the session is invalidated.
    /// `cursors_before` must be the cursor state immediately before the edit.
    pub fn update_snippet_session_after_edit(
        &mut self,
        tab_idx: usize,
        cursors_before: &[vsr_editor::Cursor],
    ) {
        let Some(mut session) = self.snippet_session.take() else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            self.snippet_session = Some(session);
            return;
        };
        if self.active_tab != Some(tab.id) || tab.id != session.tab_id {
            return; // Session is for a different tab; drop it.
        }
        let TabContent::Editor(doc) = &mut tab.content else {
            return; // Not an editor tab; drop the session.
        };
        if session.on_edit(doc, cursors_before) {
            self.snippet_session = Some(session);
        }
        // If on_edit returns false, the session is dropped (invalidated).
    }

    /// Keep a single cursor inside the active field, including after a
    /// same-text replacement or skipping an auto-inserted closing delimiter.
    pub fn validate_snippet_session(&mut self, tab_idx: usize) {
        let Some(session) = self.snippet_session.as_mut() else {
            return;
        };
        let valid = self.tabs.get(tab_idx).is_some_and(|tab| {
            if self.active_tab != Some(tab.id) || tab.id != session.tab_id {
                return false;
            }
            let TabContent::Editor(doc) = &tab.content else { return false };
            let Some(stop) = session.tabstops.get(session.current) else { return false };
            if doc.id != session.doc_id
                || doc.version != session.version
                || doc.cursors.len() != 1
                || doc.primary_cursor().start() < stop.start_char
                || doc.primary_cursor().end() > stop.end_char
            {
                return false;
            }
            session.expected_cursors.clone_from(&doc.cursors);
            true
        });
        if !valid {
            self.snippet_session = None;
        }
    }

    /// Validates the session belonging to the currently active tab. This is
    /// called before each UI frame so direct tab-switch code cannot leave a
    /// stale session behind.
    pub fn validate_active_snippet_session(&mut self) {
        let Some(session) = self.snippet_session.as_ref() else {
            return;
        };
        if self.active_tab != Some(session.tab_id) {
            self.snippet_session = None;
            return;
        }
        let Some(tab_idx) = self.tabs.iter().position(|tab| tab.id == session.tab_id) else {
            self.snippet_session = None;
            return;
        };
        self.validate_snippet_session(tab_idx);
    }

    /// Handles Tab/Shift+Tab for snippet expansion or tabstop navigation.
    /// Returns `false` when the editor should perform its normal indent/dedent.
    pub fn handle_snippet_tab(&mut self, tab_idx: usize, reverse: bool) -> bool {
        self.handle_snippet_tab_with_clipboard(tab_idx, reverse, "")
    }

    /// Handles Tab with clipboard text available to `$CLIPBOARD` expansion.
    pub fn handle_snippet_tab_with_clipboard(
        &mut self,
        tab_idx: usize,
        reverse: bool,
        clipboard: &str,
    ) -> bool {
        self.validate_snippet_session(tab_idx);
        if self.completion_popup.open && !self.completion_popup.items.is_empty() {
            return false;
        }
        let Some(tab_id) = self.tabs.get(tab_idx).map(|tab| tab.id) else {
            return false;
        };
        if self.active_tab != Some(tab_id) {
            self.snippet_session = None;
            return false;
        }

        if let Some(mut session) = self.snippet_session.take() {
            let result = {
                let Some(TabContent::Editor(doc)) =
                    self.tabs.get_mut(tab_idx).map(|tab| &mut tab.content)
                else {
                    return false;
                };
                cycle_snippet_tabstop(&mut session, doc, reverse)
            };
            return match result {
                SnippetCycleResult::Moved => {
                    self.snippet_session = Some(session);
                    true
                }
                SnippetCycleResult::Finished => {
                    self.snippet_session = None;
                    true
                }
                SnippetCycleResult::Fallback => {
                    self.snippet_session = None;
                    false
                }
            };
        }

        // Shift+Tab is only for navigating an existing snippet backwards.
        // With no active session it must retain the editor's dedent behavior.
        if reverse {
            return false;
        }

        let (matched, line_start_char, ctx) = {
            let Some(tab) = self.tabs.get(tab_idx) else {
                return false;
            };
            let TabContent::Editor(doc) = &tab.content else {
                return false;
            };
            let cursor = doc.primary_cursor();
            if doc.cursors.len() != 1 || !cursor.is_collapsed() {
                return false;
            }
            let position = doc.cursor_position();
            let line = doc.buffer.line_content(position.line);
            let line_start_char = doc.buffer.line_to_char(position.line);
            let Some(matched) =
                find_snippet_match(&self.snippets, &line, position.character, doc.language)
            else {
                return false;
            };
            let ctx = SnippetContext::from_file(
                doc.path.as_deref(),
                position.line.saturating_add(1),
                clipboard,
            );
            (matched, line_start_char, ctx)
        };

        let session = {
            let Some(TabContent::Editor(doc)) =
                self.tabs.get_mut(tab_idx).map(|tab| &mut tab.content)
            else {
                return false;
            };
            apply_expansion(doc, tab_id, &matched, line_start_char, &ctx)
        };
        let Some(session) = session else {
            return false;
        };
        self.snippet_session = if session.tabstops.is_empty() { None } else { Some(session) };
        true
    }

    /// Saves current `settings` to `AppPaths::settings_path()` atomically.
    pub fn persist_settings(&mut self) {
        let path = self.paths.settings_path();
        match self.settings.save_to_file(&path) {
            Ok(()) => {
                self.raw_settings_draft = self
                    .settings
                    .to_json_pretty()
                    .unwrap_or_else(|_| self.raw_settings_draft.clone());
                self.raw_settings_error = None;
                self.apply_settings_to_open_docs();
                self.toast(NotificationLevel::Info, "Settings saved");
            }
            Err(err) => {
                self.toast(NotificationLevel::Error, format!("Settings save error: {err}"));
            }
        }
    }

    pub(crate) fn invalidate_folder_results(&mut self) {
        self.file_ranking.clear();
        self.file_index = Arc::default();
        // Settings changes (e.g. exclude globs) affect search/replace results,
        // so invalidate any stale replace preview/apply state.
        self.invalidate_replace_preview();
        self.clear_search_results();
    }

    /// Synchronizes tab size, spaces, and auto-closing brackets to open editor tabs.
    pub fn apply_settings_to_open_docs(&mut self) {
        self.invalidate_folder_results();
        self.apply_resource_settings();
        if let Some(root) = self.workspace_root.clone() {
            if let Some(tree) = &mut self.file_tree {
                if let Err(error) =
                    crate::folder_settings::exclusion_filter(&self.settings.files_exclude)
                        .and_then(|filter| tree.set_exclude_filter(filter))
                {
                    self.toast(NotificationLevel::Warning, format!("Explorer filter: {error}"));
                }
            }
            self.spawn_file_index(&root);
        }
    }

    /// Signature help is non-modal. The other pickers own keyboard input while visible.
    pub fn lsp_picker_open(&self) -> bool {
        self.definition_picker.is_some()
            || self.lens_picker.is_some()
            || self.workspace_symbols.is_some()
            || self.references_picker.is_some()
            || self.rename_picker.is_some()
            || self.code_action_picker.is_some()
            || self.document_symbol_picker.is_some()
    }

    fn active_lsp_context(&self) -> Option<ActiveLspContext> {
        let doc = self.active_doc()?;
        let selection = doc
            .core_selections()
            .first()
            .map(|selection| selection.range())
            .unwrap_or_else(|| Range::empty_at(doc.cursor_position()));
        Some(ActiveLspContext {
            path: doc.path.clone()?,
            language: doc.language,
            version: doc.version,
            buffer: doc.buffer.clone(),
            cursor: doc.cursor_position(),
            selection,
            diagnostics: doc.diagnostics.clone(),
        })
    }

    fn open_document_versions(&self) -> HashMap<PathBuf, u64> {
        self.tabs
            .iter()
            .filter_map(|tab| match &tab.content {
                TabContent::Editor(doc) => {
                    doc.path.as_ref().map(|path| (path.clone(), doc.version))
                }
                _ => None,
            })
            .collect()
    }

    fn prepare_pending_request(
        &mut self,
        kind: LspRequestKind,
        path: &Path,
    ) -> HashMap<PathBuf, u64> {
        // Only the newest request of a given kind/path can drive its picker.
        self.pending_lsp_requests
            .retain(|_, pending| !(pending.kind == kind && pending.path == path));
        self.open_document_versions()
    }

    fn wire_version(version: u64) -> i32 {
        i32::try_from(version).unwrap_or(i32::MAX)
    }

    // Both workspace edits and formatting can arrive before another editor
    // frame. Flush the entire pending journal once, in application order.
    fn apply_lsp_replacement(
        &mut self,
        tab_index: usize,
        path: &Path,
        updated: &str,
    ) -> Result<(), String> {
        let TabContent::Editor(doc) = &mut self.tabs[tab_index].content else {
            return Err("Workspace edit target is no longer an editor".to_owned());
        };
        let before = doc.version;
        doc.replace_all_text(updated);
        // Normalizing a formatter's line endings may leave the text unchanged.
        // Keep any earlier command edits pending for their ordinary flush.
        if doc.version != before {
            let journal = doc.take_journal();
            if self.lsp_host.document_client(path, doc.language).is_some() {
                self.lsp_host.did_change_lazy(
                    path,
                    doc.language,
                    Self::wire_version(doc.version),
                    crate::lsp_host::journal_to_wire(journal),
                    || doc.buffer.text(),
                );
            }
        }
        Ok(())
    }

    /// Requests signature help for the active editor. The cursor is converted
    /// from scalar columns to UTF-16 before crossing the LSP client boundary.
    pub fn request_signature_help(&mut self) -> Option<u64> {
        let context = self.active_lsp_context()?;
        let Some(pos) = crate::lsp_host::position_to_lsp(&context.buffer, context.cursor) else {
            self.toast(NotificationLevel::Error, "Signature help position is outside the document");
            return None;
        };
        self.lsp_host.ensure_for(&context.path, context.language);
        let expected_versions =
            self.prepare_pending_request(LspRequestKind::SignatureHelp, &context.path);
        let request_id = self.lsp_host.request_signature_help(
            &context.path,
            context.language,
            pos,
            context.version,
        );
        self.pending_lsp_requests.insert(
            request_id,
            PendingLspRequest {
                request_id,
                kind: LspRequestKind::SignatureHelp,
                path: context.path.clone(),
                document_version: context.version,
                expected_versions,
                new_name: None,
            },
        );
        self.signature_help = Some(SignatureHelpState {
            request_id,
            path: context.path,
            document_version: context.version,
            open: true,
            loading: true,
            help: None,
            error: None,
        });
        Some(request_id)
    }

    /// Requests references for the active editor and opens a picker on response.
    pub fn request_references(&mut self) -> Option<u64> {
        let context = self.active_lsp_context()?;
        let Some(pos) = crate::lsp_host::position_to_lsp(&context.buffer, context.cursor) else {
            self.toast(NotificationLevel::Error, "Reference position is outside the document");
            return None;
        };
        self.lsp_host.ensure_for(&context.path, context.language);
        let expected_versions =
            self.prepare_pending_request(LspRequestKind::References, &context.path);
        let request_id = self.lsp_host.request_references(
            &context.path,
            context.language,
            pos,
            true,
            context.version,
        );
        self.pending_lsp_requests.insert(
            request_id,
            PendingLspRequest {
                request_id,
                kind: LspRequestKind::References,
                path: context.path.clone(),
                document_version: context.version,
                expected_versions,
                new_name: None,
            },
        );
        self.references_picker = Some(ReferencesPickerState {
            request_id,
            path: context.path,
            document_version: context.version,
            loading: true,
            locations: Vec::new(),
            error: None,
        });
        Some(request_id)
    }

    /// Enters rename input mode. The UI calls [`VsrAppState::request_rename`]
    /// with the confirmed new name; no empty rename is sent to a server.
    pub fn begin_rename(&mut self) -> bool {
        let (path, version) = {
            let Some(doc) = self.active_doc() else {
                return false;
            };
            let Some(path) = doc.path.clone() else {
                self.toast(NotificationLevel::Info, "Rename requires a file-backed editor");
                return false;
            };
            (path, doc.version)
        };
        self.pending_lsp_requests
            .retain(|_, pending| !(pending.kind == LspRequestKind::Rename && pending.path == path));
        self.rename_picker = Some(RenamePickerState {
            path,
            document_version: version,
            new_name: String::new(),
            request_id: None,
            phase: RenamePickerPhase::Input,
            edit: None,
            error: None,
        });
        true
    }

    /// Requests a rename preview for the active editor using `new_name`.
    pub fn request_rename(&mut self, new_name: impl Into<String>) -> Option<u64> {
        let new_name = new_name.into();
        if new_name.trim().is_empty() {
            if let Some(picker) = &mut self.rename_picker {
                picker.error = Some("Rename name cannot be empty".to_owned());
            }
            return None;
        }
        let context = self.active_lsp_context()?;
        let Some(pos) = crate::lsp_host::position_to_lsp(&context.buffer, context.cursor) else {
            self.toast(NotificationLevel::Error, "Rename position is outside the document");
            return None;
        };
        self.lsp_host.ensure_for(&context.path, context.language);
        let expected_versions = self.prepare_pending_request(LspRequestKind::Rename, &context.path);
        let request_id = self.lsp_host.request_rename(
            &context.path,
            context.language,
            pos,
            new_name.clone(),
            context.version,
        );
        self.pending_lsp_requests.insert(
            request_id,
            PendingLspRequest {
                request_id,
                kind: LspRequestKind::Rename,
                path: context.path.clone(),
                document_version: context.version,
                expected_versions,
                new_name: Some(new_name.clone()),
            },
        );
        self.rename_picker = Some(RenamePickerState {
            path: context.path,
            document_version: context.version,
            new_name,
            request_id: Some(request_id),
            phase: RenamePickerPhase::Loading,
            edit: None,
            error: None,
        });
        Some(request_id)
    }

    /// Requests code actions for the active selection and its diagnostics.
    pub fn request_code_actions(&mut self) -> Option<u64> {
        let context = self.active_lsp_context()?;
        let Some(range) = crate::lsp_host::range_to_lsp(&context.buffer, context.selection) else {
            self.toast(NotificationLevel::Error, "Code-action range is outside the document");
            return None;
        };
        // Diagnostics stored by the editor use scalar coordinates. Convert a
        // copy for the wire request without mutating the editor's diagnostics.
        let diagnostics = context
            .diagnostics
            .iter()
            .filter_map(|diagnostic| {
                let range = crate::lsp_host::range_to_lsp(&context.buffer, diagnostic.range)?;
                let mut diagnostic = diagnostic.clone();
                diagnostic.range = range;
                Some(diagnostic)
            })
            .collect();
        self.lsp_host.ensure_for(&context.path, context.language);
        let expected_versions =
            self.prepare_pending_request(LspRequestKind::CodeAction, &context.path);
        let request_id = self.lsp_host.request_code_action(
            &context.path,
            context.language,
            range,
            diagnostics,
            context.version,
        );
        self.pending_lsp_requests.insert(
            request_id,
            PendingLspRequest {
                request_id,
                kind: LspRequestKind::CodeAction,
                path: context.path.clone(),
                document_version: context.version,
                expected_versions,
                new_name: None,
            },
        );
        self.code_action_picker = Some(CodeActionPickerState {
            request_id,
            path: context.path,
            document_version: context.version,
            loading: true,
            actions: Vec::new(),
            error: None,
        });
        Some(request_id)
    }

    /// Requests the active document's symbol tree for the symbol picker.
    pub fn request_document_symbols(&mut self) -> Option<u64> {
        let context = self.active_lsp_context()?;
        self.lsp_host.ensure_for(&context.path, context.language);
        let expected_versions =
            self.prepare_pending_request(LspRequestKind::DocumentSymbol, &context.path);
        let request_id = self.lsp_host.request_document_symbols(
            &context.path,
            context.language,
            context.version,
        );
        self.pending_lsp_requests.insert(
            request_id,
            PendingLspRequest {
                request_id,
                kind: LspRequestKind::DocumentSymbol,
                path: context.path.clone(),
                document_version: context.version,
                expected_versions,
                new_name: None,
            },
        );
        self.document_symbol_picker = Some(DocumentSymbolPickerState {
            request_id,
            local: None,
            path: context.path,
            document_version: context.version,
            loading: true,
            symbols: Vec::new(),
            error: None,
        });
        Some(request_id)
    }

    fn open_tab_index(&self, path: &Path) -> Option<usize> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.tabs.iter().position(|tab| {
            tab.file_path().is_some_and(|candidate| candidate == path || candidate == canonical)
        })
    }

    fn buffer_for_path(&self, path: &Path) -> Option<TextBuffer> {
        if let Some(index) = self.open_tab_index(path) {
            if let TabContent::Editor(doc) = &self.tabs[index].content {
                return Some(doc.buffer.clone());
            }
        }
        let bytes = std::fs::read(path).ok()?;
        let text = String::from_utf8(bytes).ok()?;
        Some(TextBuffer::from_text(&text))
    }

    fn location_from_lsp_for_path(&self, location: &LspLocation) -> Option<LspLocation> {
        let path = crate::lsp_host::file_uri_to_path(&location.uri)?;
        let buffer = self.buffer_for_path(&path)?;
        crate::lsp_host::location_from_lsp(&buffer, location)
    }

    /// Converts and validates a raw LSP workspace edit against current open
    /// buffers (or fresh UTF-8 snapshots for unopened files). No state is mutated.
    /// `expected_versions` is the open-document version snapshot from request time.
    pub fn validate_workspace_edit(
        &self,
        edit: &LspWorkspaceEdit,
        expected_versions: &HashMap<PathBuf, u64>,
    ) -> Result<ValidatedWorkspaceEdit, String> {
        let convert_edits =
            |buffer: &TextBuffer, edits: &[TextEdit]| -> Result<Vec<TextEdit>, String> {
                edits
                    .iter()
                    .map(|edit| {
                        let range = crate::lsp_host::range_from_lsp(buffer, edit.range)
                            .ok_or_else(|| "LSP edit has an invalid UTF-16 range".to_owned())?;
                        Ok(TextEdit::new(range, edit.new_text.clone()))
                    })
                    .collect()
            };
        let preview_ranges = |buffer: &TextBuffer, edits: &[TextEdit]| {
            edits
                .iter()
                .map(|edit| {
                    buffer.pos_to_byte(edit.range.start)..buffer.pos_to_byte(edit.range.end)
                })
                .collect()
        };
        let mut documents = Vec::new();
        for (uri, raw_edits) in &edit.changes {
            if raw_edits.is_empty() {
                continue;
            }
            let path = crate::lsp_host::file_uri_to_path(uri)
                .ok_or_else(|| format!("Unsupported workspace edit URI: {uri}"))?;
            if let Some(tab_index) = self.open_tab_index(&path) {
                let TabContent::Editor(doc) = &self.tabs[tab_index].content else {
                    return Err(format!(
                        "Workspace edit target is not an editor: {}",
                        path.display()
                    ));
                };
                if let Some(expected) = doc
                    .path
                    .as_ref()
                    .and_then(|open_path| expected_versions.get(open_path))
                    .or_else(|| expected_versions.get(&path))
                {
                    if *expected != doc.version {
                        return Err(format!("Stale workspace edit for {}", path.display()));
                    }
                }
                let buffer = doc.buffer.clone();
                let original_text = buffer.text();
                let edits = convert_edits(&buffer, raw_edits)?;
                let updated_text = crate::lsp_host::apply_char_text_edits(&buffer, &edits)?;
                documents.push(ValidatedDocumentEdit {
                    path: doc.path.clone().unwrap_or(path),
                    expected_version: Some(doc.version),
                    expected_snapshot: None,
                    original_text,
                    updated_text,
                    preview_ranges: preview_ranges(&buffer, &edits),
                    edits,
                });
            } else {
                let canonical = std::fs::canonicalize(&path)
                    .map_err(|err| format!("Cannot resolve {}: {err}", path.display()))?;
                // A document that was open at request time but has since closed
                // must not be silently replaced from an unrelated disk snapshot.
                if expected_versions.contains_key(&path)
                    || expected_versions.contains_key(&canonical)
                {
                    return Err(format!("Stale workspace edit for closed {}", path.display()));
                }
                let path = canonical;
                let before = FileSnapshot::capture(&path)
                    .map_err(|err| format!("Cannot snapshot {}: {err}", path.display()))?;
                let bytes = std::fs::read(&path)
                    .map_err(|err| format!("Cannot read {}: {err}", path.display()))?;
                let after = FileSnapshot::capture(&path)
                    .map_err(|err| format!("Cannot snapshot {}: {err}", path.display()))?;
                if before != after {
                    return Err(format!("File changed while validating {}", path.display()));
                }
                let text = String::from_utf8(bytes).map_err(|_| {
                    format!("Workspace edit target is not UTF-8: {}", path.display())
                })?;
                let buffer = TextBuffer::from_text(&text);
                let edits = convert_edits(&buffer, raw_edits)?;
                let updated_text = crate::lsp_host::apply_char_text_edits(&buffer, &edits)?;
                documents.push(ValidatedDocumentEdit {
                    path,
                    expected_version: None,
                    expected_snapshot: Some(after),
                    original_text: text,
                    updated_text,
                    preview_ranges: preview_ranges(&buffer, &edits),
                    edits,
                });
            }
        }
        documents.sort_by(|a, b| a.path.cmp(&b.path));
        if documents.windows(2).any(|pair| pair[0].path == pair[1].path) {
            return Err("Workspace edit contains duplicate target documents".to_owned());
        }
        Ok(ValidatedWorkspaceEdit { documents })
    }

    /// Applies a previously validated plan only if every target still has the
    /// exact version/snapshot and text used to build it. This second check is
    /// what makes a delayed rename/code-action confirmation safe.
    pub fn apply_validated_workspace_edit(
        &mut self,
        plan: &ValidatedWorkspaceEdit,
    ) -> Result<(), String> {
        if plan.documents.is_empty() {
            return Err("Workspace edit contains no document edits".to_owned());
        }
        for document in &plan.documents {
            if let Some(tab_index) = self.open_tab_index(&document.path) {
                let TabContent::Editor(doc) = &self.tabs[tab_index].content else {
                    return Err("Workspace edit target is no longer an editor".to_owned());
                };
                if document.expected_version != Some(doc.version)
                    || doc.buffer.text() != document.original_text
                {
                    return Err(format!("Stale workspace edit for {}", document.path.display()));
                }
            } else {
                self.remote.check_write(&document.path)?;
                let current_path = std::fs::canonicalize(&document.path)
                    .map_err(|err| format!("Cannot resolve {}: {err}", document.path.display()))?;
                if current_path != document.path {
                    return Err(format!(
                        "Workspace edit target moved: {}",
                        document.path.display()
                    ));
                }
                let Some(expected) = document.expected_snapshot else {
                    return Err("Workspace edit has no file snapshot".to_owned());
                };
                let current = FileSnapshot::capture(&document.path)
                    .map_err(|err| format!("Cannot snapshot {}: {err}", document.path.display()))?;
                if current != expected {
                    return Err(format!("Stale workspace edit for {}", document.path.display()));
                }
                let bytes = std::fs::read(&document.path)
                    .map_err(|err| format!("Cannot read {}: {err}", document.path.display()))?;
                if bytes != document.original_text.as_bytes() {
                    return Err(format!("Stale workspace edit for {}", document.path.display()));
                }
            }
        }

        for document in &plan.documents {
            if let Some(tab_index) = self.open_tab_index(&document.path) {
                self.apply_lsp_replacement(tab_index, &document.path, &document.updated_text)?;
            } else {
                vsr_workspace::atomic_write(&document.path, document.updated_text.as_bytes())
                    .map_err(|err| format!("Cannot write {}: {err}", document.path.display()))?;
            }
        }
        self.spawn_file_index_if_root();
        self.spawn_git_status();
        Ok(())
    }

    /// Applies the confirmed rename preview, or records a stale/error state.
    pub fn apply_rename(&mut self) -> Result<(), String> {
        let picker =
            self.rename_picker.clone().ok_or_else(|| "No rename picker is active".to_owned())?;
        if picker.phase != RenamePickerPhase::Preview {
            return Err("Rename preview is not ready".to_owned());
        }
        let plan =
            picker.edit.clone().ok_or_else(|| "Rename preview has no workspace edit".to_owned())?;
        match self.apply_validated_workspace_edit(&plan) {
            Ok(()) => {
                self.rename_picker = None;
                Ok(())
            }
            Err(err) => {
                if let Some(picker) = &mut self.rename_picker {
                    picker.error = Some(err.clone());
                }
                Err(err)
            }
        }
    }

    /// Applies a code action by picker index. Command-only actions return their
    /// command JSON to the UI; they are never treated as successful no-ops.
    pub fn apply_code_action(&mut self, index: usize) -> Result<CodeActionOutcome, String> {
        let picker = self
            .code_action_picker
            .clone()
            .ok_or_else(|| "No code-action picker is active".to_owned())?;
        let item = picker
            .actions
            .get(index)
            .cloned()
            .ok_or_else(|| "Code-action index is out of range".to_owned())?;
        if let Some(plan) = item.edit.clone() {
            if let Err(err) = self.apply_validated_workspace_edit(&plan) {
                if let Some(picker) = &mut self.code_action_picker {
                    picker.error = Some(err.clone());
                }
                return Err(err);
            }
            self.code_action_picker = None;
            return Ok(match item.command {
                Some(command) => CodeActionOutcome::AppliedAndCommand(command),
                None => CodeActionOutcome::Applied,
            });
        }
        if let Some(command) = item.command {
            return Ok(CodeActionOutcome::CommandOnly(command));
        }
        Err(item.error.unwrap_or_else(|| "Code action has no edit or command".to_owned()))
    }

    fn take_current_lsp_request(
        &mut self,
        request_id: u64,
        path: &Path,
        document_version: u64,
        kind: LspRequestKind,
    ) -> Option<PendingLspRequest> {
        let pending = self.pending_lsp_requests.get(&request_id)?;
        if pending.path != path
            || pending.document_version != document_version
            || pending.kind != kind
        {
            return None;
        }
        let current_version = self.open_tab_index(path).and_then(|index| {
            if let TabContent::Editor(doc) = &self.tabs[index].content {
                Some(doc.version)
            } else {
                None
            }
        });
        if current_version != Some(document_version) {
            self.pending_lsp_requests.remove(&request_id);
            return None;
        }
        self.pending_lsp_requests.remove(&request_id)
    }

    /// Drains all completed background messages from Tokio tasks.
    pub fn drain_async_messages(&mut self) {
        self.debug.launch.poll();
        self.validate_active_snippet_session();
        let now = std::time::Instant::now();
        if let Some(toast) = &self.status_toast {
            if now >= toast.expires_at {
                self.status_toast = None;
            }
        }

        while let Ok(msg) = self.async_rx.try_recv() {
            if !self.lsp_host.accepts(&msg) {
                continue;
            }
            match msg {
                AsyncMessage::FileIndexReady { request, files, filters } => {
                    if request.ptr_eq(&Arc::downgrade(&self.index_cancel)) {
                        self.file_ranking.clear();
                        self.file_index = Arc::new(files);
                        self.update_folder_filters(filters);
                    }
                }
                AsyncMessage::SearchFinished { generation, result } => {
                    if generation != self.search.last_generation {
                        continue;
                    }
                    self.search.running = false;
                    match result {
                        Ok(summary) => {
                            self.search.summary = summary;
                            self.search.error = None;
                        }
                        Err(err) => {
                            self.search.error = Some(err);
                        }
                    }
                }
                AsyncMessage::ReplacePreviewFinished { generation, result } => {
                    if generation != self.search.replace_generation {
                        continue;
                    }
                    // The preview is done; the busy flag stays set only if an
                    // apply is still in flight.
                    self.search.replace_running = self.search.replace_apply_running;
                    if let Some(flag) = self.search.replace_preview_cancel_flag.take() {
                        flag.store(true, Ordering::Relaxed);
                    }
                    match result {
                        Ok(plan) if plan.folder_scope == self.search.folder_scope => {
                            self.search.expected_snapshots = plan.snapshots;
                            self.search.preview_sibling_filters = plan.sibling_filters;
                            self.search.replace_preview = plan.changes;
                            self.search.replace_error = None;
                        }
                        Ok(_) => self.invalidate_replace_preview(),
                        Err(err) => {
                            self.search.replace_error = Some(err);
                        }
                    }
                }
                AsyncMessage::ReplaceApplied { generation, result } => {
                    if generation != self.search.replace_apply_generation {
                        // Superseded by a newer apply; only that case may drop
                        // the message. Invalidating the preview never bumps the
                        // apply generation, so an in-flight apply always lands.
                        continue;
                    }
                    self.search.replace_apply_running = false;
                    // Keep the busy flag set if a preview is still running.
                    self.search.replace_running = self.search.replace_preview_cancel_flag.is_some();
                    if let Some(flag) = self.search.replace_apply_cancel_flag.take() {
                        flag.store(true, Ordering::Relaxed);
                    }
                    match result {
                        Ok(summary) => {
                            self.search.replace_applied = Some(summary.clone());
                            self.search.replace_error = None;
                            // Clear preview and snapshots after apply
                            self.search.replace_preview.clear();
                            self.search.expected_snapshots.clear();
                            // Reload clean open buffers that were actually modified
                            self.reload_clean_buffers_after_apply(&summary);
                            self.spawn_file_index_if_root();
                            self.spawn_git_status();
                        }
                        Err(err) => {
                            self.search.replace_error = Some(err);
                        }
                    }
                }
                AsyncMessage::GitDiscovered { session, roots } => {
                    self.git_discovered(session, roots)
                }
                AsyncMessage::GitStatusReady { session, root, result } => {
                    self.git_status_ready(session, root, result)
                }
                AsyncMessage::GitStash(reply) => reply.deliver(self),
                AsyncMessage::GitBranch(reply) => reply.deliver(self),
                AsyncMessage::GitBlameReady { session, path, lines } => {
                    if !self.git.valid(&session) {
                        continue;
                    }
                    self.git_blame_cache.insert(path, lines);
                }
                AsyncMessage::GitHunk(reply) => crate::git_roots::hunk::deliver(self, *reply),
                AsyncMessage::GitDiffReady { session, path, rel_path, staged, replace, result } => {
                    if !self.git.valid(&session)
                        || !self
                            .git
                            .current
                            .root
                            .as_ref()
                            .is_some_and(|root| root.join(&rel_path) == path)
                    {
                        continue;
                    }
                    match result {
                        Ok(diff) => {
                            if let Some(old) = replace {
                                for tab in &mut self.tabs {
                                    if let TabContent::Diff { diff: current, .. } = &mut tab.content
                                    {
                                        if old.ptr_eq(&Arc::downgrade(current)) {
                                            *current = Arc::from(diff);
                                            break;
                                        }
                                    }
                                }
                            } else {
                                self.open_diff_tab(path, rel_path, staged, *diff);
                            }
                        }
                        Err(err) => {
                            self.toast(NotificationLevel::Error, format!("Diff error: {err}"))
                        }
                    }
                }
                AsyncMessage::GitGutterReady { session, path, marks } => {
                    if !self.git.valid(&session) {
                        continue;
                    }
                    if let Some(TabContent::Editor(doc)) = self
                        .tabs
                        .iter_mut()
                        .find(|t| t.file_path() == Some(path.as_path()))
                        .map(|t| &mut t.content)
                    {
                        let mut map = std::collections::BTreeMap::new();
                        for m in marks {
                            let marker = match m.kind {
                                GutterMarkKind::Added => GitDiffMarker::Added,
                                GutterMarkKind::Modified => GitDiffMarker::Modified,
                                GutterMarkKind::Deleted => GitDiffMarker::Deleted,
                            };
                            let start = m.start_line.saturating_sub(1);
                            let end = m.end_line.saturating_sub(1).max(start);
                            for line in start..=end {
                                map.insert(line, marker);
                            }
                        }
                        doc.set_git_markers(map);
                    }
                }
                AsyncMessage::GitActionDone { session, root, ok, message, submitted, reload } => {
                    if !self.git.valid(&session) {
                        continue;
                    }
                    // A switch and its post-check can have different outcomes.
                    // Reconcile actual disk changes, keeping any new drafts.
                    if reload {
                        crate::git_roots::branch::refresh_editors(self, &root);
                    }
                    if let Some(draft) = submitted.filter(|_| ok) {
                        self.git.commit_completed(&root, &draft);
                    }
                    self.toast(
                        if ok { NotificationLevel::Info } else { NotificationLevel::Error },
                        if self.git.multiple() {
                            let name = self
                                .git
                                .for_path(&root)
                                .map(|(_, r)| r.label.as_str())
                                .unwrap_or("Git");
                            format!("{}: {message}", crate::ui::review::text(name))
                        } else {
                            message
                        },
                    );
                    self.refresh_git(Some(&root));
                    if let Some(doc_path) = self
                        .active_doc()
                        .and_then(|d| d.path.as_deref())
                        .filter(|p| p.starts_with(&root))
                    {
                        self.spawn_git_gutter(doc_path);
                    }
                }
                AsyncMessage::WatcherReady { session, result } => {
                    if !session.ptr_eq(&Arc::downgrade(&self.watcher_session)) {
                        continue;
                    }
                    match result {
                        Ok(watcher) => self.attach_watcher(watcher),
                        Err(err) => self
                            .log_buffer
                            .push_info("watcher", format!("File watcher unavailable: {err}")),
                    }
                }
                AsyncMessage::WatcherChanged { session, paths } => {
                    if !session.ptr_eq(&Arc::downgrade(&self.watcher_session)) {
                        continue;
                    }
                    self.test_watch.changed(&paths);
                    crate::tasks::problems::changed(self, &paths);
                    let previous_index = Arc::downgrade(&self.index_cancel);
                    self.reload_changed_settings(&paths);
                    // Check open files for external modifications
                    self.check_open_file_conflicts(&paths);
                    self.refresh_breakpoint_sources(&paths);
                    if let (Some(root), Some(tree)) =
                        (self.workspace_root.clone(), &mut self.file_tree)
                    {
                        let _ = tree.refresh_dir(&root);
                        if previous_index.ptr_eq(&Arc::downgrade(&self.index_cancel)) {
                            self.spawn_file_index(&root);
                        }
                    }
                    self.spawn_git_status();
                }
                AsyncMessage::LspStateChanged { session, state } => {
                    let language = session.language;
                    if let LspServerState::Failed { error } = &state {
                        if self
                            .workspace_root
                            .as_deref()
                            .and_then(|root| self.lsp_host.container_language(root))
                            == Some(language)
                        {
                            self.toast(NotificationLevel::Error, format!("Container language server: {error} No local fallback. Review Dev Containers to retry."));
                        }
                        self.lsp_session_failed(&session);
                    }
                    self.set_lsp_state(&session, state);
                }
                AsyncMessage::LspClientReady { session, server_name, client } => {
                    let language = session.language;
                    self.lsp_host.register_client(&session, client);
                    self.set_lsp_state(
                        &session,
                        LspServerState::Running { server_name: server_name.clone() },
                    );
                    self.log_buffer.push_info(
                        "lsp",
                        format!("{server_name} ready for {}", language.display_name()),
                    );
                    for tab in &mut self.tabs {
                        let TabContent::Editor(doc) = &mut tab.content else { continue };
                        let Some(path) = &doc.path else { continue };
                        if doc.language == language
                            && self.lsp_host.tracks(path, language)
                            && self.lsp_host.owns(&session, path)
                        {
                            self.lsp_host.open_document(doc);
                        }
                    }
                }
                AsyncMessage::LspDiagnosticsBatch { session, updates } => {
                    for (path, diags) in updates {
                        if !self.lsp_host.owns(&session, &path) {
                            continue;
                        }
                        self.remember_diagnostics(&session, &path);
                        let buffer = self.buffer_for_path(&path);
                        let converted = diags
                            .into_iter()
                            .filter_map(|mut diagnostic| {
                                let range = crate::lsp_host::range_from_lsp(
                                    buffer.as_ref()?,
                                    diagnostic.range,
                                )?;
                                diagnostic.range = range;
                                Some(diagnostic)
                            })
                            .collect::<Vec<_>>();
                        let converted = crate::testing::merge_diagnostics(
                            self.workspace_diagnostics.get(&path),
                            converted,
                        );
                        self.workspace_diagnostics.insert(path.clone(), converted.clone());
                        if let Some(tab_index) = self.open_tab_index(&path) {
                            if let TabContent::Editor(doc) = &mut self.tabs[tab_index].content {
                                doc.set_diagnostics(converted);
                            }
                        }
                    }
                }
                AsyncMessage::LspHoverReady { path, pos, text, .. } => {
                    self.hover_popup = Some(HoverPopupState { path, pos, text });
                }
                AsyncMessage::LspCompletionReady { path, items, pos, version, .. } => {
                    if !self.active_doc().is_some_and(|doc| {
                        doc.path.as_ref() == Some(&path)
                            && doc.version == version
                            && crate::lsp_host::position_to_lsp(&doc.buffer, doc.cursor_position())
                                == Some(pos)
                    }) {
                        continue;
                    }
                    self.completion_popup =
                        CompletionPopupState { open: true, path: Some(path), items, selected: 0 };
                }
                AsyncMessage::LspGotoDefReady { request_id, path, result, .. } => {
                    self.receive_definitions(request_id, &path, result);
                }
                AsyncMessage::LspFormattingReady {
                    session,
                    document_id,
                    document_version,
                    path,
                    edits,
                } => {
                    if let Some(tab_index) = self.open_tab_index(&path) {
                        let updated = {
                            let TabContent::Editor(doc) = &self.tabs[tab_index].content else {
                                continue;
                            };
                            if doc.id != document_id
                                || doc.version != document_version
                                || doc.language != session.language
                            {
                                continue;
                            }
                            let buffer = doc.buffer.clone();
                            let converted = edits
                                .iter()
                                .map(|edit| {
                                    crate::lsp_host::range_from_lsp(&buffer, edit.range)
                                        .map(|range| TextEdit::new(range, edit.new_text.clone()))
                                        .ok_or_else(|| {
                                            "Formatting returned an invalid UTF-16 range".to_owned()
                                        })
                                })
                                .collect::<Result<Vec<_>, _>>();
                            converted.and_then(|converted| {
                                crate::lsp_host::apply_char_text_edits(&buffer, &converted)
                            })
                        };
                        if let Err(err) = updated
                            .and_then(|text| self.apply_lsp_replacement(tab_index, &path, &text))
                        {
                            self.toast(NotificationLevel::Error, err);
                        }
                    }
                }
                AsyncMessage::LspSignatureHelpReady {
                    request_id,
                    path,
                    document_version,
                    result,
                } => {
                    let Some(_) = self.take_current_lsp_request(
                        request_id,
                        &path,
                        document_version,
                        LspRequestKind::SignatureHelp,
                    ) else {
                        if let Some(state) = &mut self.signature_help {
                            if state.request_id == request_id && state.loading {
                                state.loading = false;
                                state.open = false;
                                state.error = Some("Signature-help request is stale".to_owned());
                            }
                        }
                        continue;
                    };
                    let Some(mut state) = self.signature_help.clone() else {
                        continue;
                    };
                    if state.request_id != request_id {
                        continue;
                    }
                    state.loading = false;
                    match result {
                        Ok(help) => {
                            state.open = help.is_some();
                            state.help = help;
                            state.error = None;
                        }
                        Err(err) => {
                            state.open = false;
                            state.error = Some(err);
                        }
                    }
                    self.signature_help = Some(state);
                }
                AsyncMessage::LspReferencesReady { request_id, path, document_version, result } => {
                    let Some(_) = self.take_current_lsp_request(
                        request_id,
                        &path,
                        document_version,
                        LspRequestKind::References,
                    ) else {
                        if let Some(picker) = &mut self.references_picker {
                            if picker.request_id == request_id && picker.loading {
                                picker.loading = false;
                                picker.error = Some("References request is stale".to_owned());
                            }
                        }
                        continue;
                    };
                    let Some(mut picker) = self.references_picker.clone() else {
                        continue;
                    };
                    if picker.request_id != request_id {
                        continue;
                    }
                    picker.loading = false;
                    match result {
                        Ok(locations) => {
                            let total = locations.len();
                            picker.locations = locations
                                .iter()
                                .filter_map(|location| self.location_from_lsp_for_path(location))
                                .collect();
                            picker.error = (picker.locations.len() != total)
                                .then(|| "Some references had invalid target ranges".to_owned());
                        }
                        Err(err) => {
                            picker.locations.clear();
                            picker.error = Some(err);
                        }
                    }
                    self.references_picker = Some(picker);
                }
                AsyncMessage::LspRenameReady {
                    request_id,
                    path,
                    document_version,
                    new_name,
                    result,
                } => {
                    let Some(pending) = self.take_current_lsp_request(
                        request_id,
                        &path,
                        document_version,
                        LspRequestKind::Rename,
                    ) else {
                        if let Some(picker) = &mut self.rename_picker {
                            if picker.request_id == Some(request_id)
                                && picker.phase == RenamePickerPhase::Loading
                            {
                                picker.phase = RenamePickerPhase::Input;
                                picker.error = Some("Rename request is stale".to_owned());
                            }
                        }
                        continue;
                    };
                    let Some(mut picker) = self.rename_picker.clone() else {
                        continue;
                    };
                    if picker.request_id != Some(request_id) {
                        continue;
                    }
                    let new_name = pending.new_name.unwrap_or(new_name);
                    picker.new_name = new_name;
                    match result {
                        Ok(Some(workspace_edit)) => {
                            match self.validate_workspace_edit(
                                &workspace_edit,
                                &pending.expected_versions,
                            ) {
                                Ok(plan) if !plan.documents.is_empty() => {
                                    picker.phase = RenamePickerPhase::Preview;
                                    picker.edit = Some(plan);
                                    picker.error = None;
                                }
                                Ok(_) => {
                                    picker.phase = RenamePickerPhase::Input;
                                    picker.edit = None;
                                    picker.error =
                                        Some("Rename returned no workspace edits".to_owned());
                                }
                                Err(err) => {
                                    picker.phase = RenamePickerPhase::Input;
                                    picker.edit = None;
                                    picker.error = Some(err);
                                }
                            }
                        }
                        Ok(None) => {
                            picker.phase = RenamePickerPhase::Input;
                            picker.edit = None;
                            picker.error = Some("Rename returned no workspace edit".to_owned());
                        }
                        Err(err) => {
                            picker.phase = RenamePickerPhase::Input;
                            picker.edit = None;
                            picker.error = Some(err);
                        }
                    }
                    self.rename_picker = Some(picker);
                }
                AsyncMessage::LspCodeActionReady { request_id, path, document_version, result } => {
                    let Some(pending) = self.take_current_lsp_request(
                        request_id,
                        &path,
                        document_version,
                        LspRequestKind::CodeAction,
                    ) else {
                        if let Some(picker) = &mut self.code_action_picker {
                            if picker.request_id == request_id && picker.loading {
                                picker.loading = false;
                                picker.error = Some("Code-action request is stale".to_owned());
                            }
                        }
                        continue;
                    };
                    let Some(mut picker) = self.code_action_picker.clone() else {
                        continue;
                    };
                    if picker.request_id != request_id {
                        continue;
                    }
                    picker.loading = false;
                    match result {
                        Ok(actions) => {
                            picker.actions = actions
                                .into_iter()
                                .map(|action| {
                                    let (edit, error) = match action.edit {
                                        Some(workspace_edit) => {
                                            match self.validate_workspace_edit(
                                                &workspace_edit,
                                                &pending.expected_versions,
                                            ) {
                                                Ok(plan) if !plan.documents.is_empty() => {
                                                    (Some(plan), None)
                                                }
                                                Ok(_) => (
                                                    None,
                                                    Some(
                                                        "Code action returned no edits".to_owned(),
                                                    ),
                                                ),
                                                Err(err) => (None, Some(err)),
                                            }
                                        }
                                        None => (None, None),
                                    };
                                    CodeActionItem {
                                        title: action.title,
                                        kind: action.kind,
                                        is_preferred: action.is_preferred,
                                        edit,
                                        command: action.command,
                                        error,
                                    }
                                })
                                .collect();
                            picker.error = None;
                        }
                        Err(err) => {
                            picker.actions.clear();
                            picker.error = Some(err);
                        }
                    }
                    self.code_action_picker = Some(picker);
                }
                AsyncMessage::LspDocumentSymbolReady {
                    request_id,
                    path,
                    document_version,
                    result,
                } => {
                    let Some(_) = self.take_current_lsp_request(
                        request_id,
                        &path,
                        document_version,
                        LspRequestKind::DocumentSymbol,
                    ) else {
                        if let Some(picker) = &mut self.document_symbol_picker {
                            if picker.request_id == request_id && picker.loading {
                                picker.loading = false;
                                picker.error = Some("Document-symbol request is stale".to_owned());
                            }
                        }
                        continue;
                    };
                    let Some(mut picker) = self.document_symbol_picker.clone() else {
                        continue;
                    };
                    if picker.request_id != request_id {
                        continue;
                    }
                    picker.loading = false;
                    match result {
                        Ok(symbols) => {
                            if let Some(buffer) = self.buffer_for_path(&path) {
                                picker.symbols = symbols
                                    .iter()
                                    .filter_map(|symbol| {
                                        crate::lsp_host::document_symbol_from_lsp(&buffer, symbol)
                                    })
                                    .collect();
                                picker.error = None;
                            } else {
                                picker.symbols.clear();
                                picker.error =
                                    Some("Document symbol target is unavailable".to_owned());
                            }
                        }
                        Err(err) => {
                            picker.symbols.clear();
                            picker.error = Some(err);
                        }
                    }
                    self.document_symbol_picker = Some(picker);
                }
            }
        }
    }

    /// Drains all DAP host messages from background tasks into DebugPanelState.
    /// Messages carry a generation ID; stale messages are discarded.
    pub fn drain_dap_messages(&mut self) {
        self.poll_container_debug();
        self.sync_all_breakpoints();
        while let Ok(msg) = self.dap_rx.try_recv() {
            let generation = match &msg {
                crate::dap_host::DapHostMessage::Status { generation, .. }
                | crate::dap_host::DapHostMessage::StateChanged { generation, .. }
                | crate::dap_host::DapHostMessage::Event { generation, .. }
                | crate::dap_host::DapHostMessage::BreakpointsSet { generation, .. }
                | crate::dap_host::DapHostMessage::BreakpointsFailed { generation, .. }
                | crate::dap_host::DapHostMessage::ThreadsReady { generation, .. }
                | crate::dap_host::DapHostMessage::StackTraceReady { generation, .. }
                | crate::dap_host::DapHostMessage::ScopesReady { generation, .. }
                | crate::dap_host::DapHostMessage::VariablesReady { generation, .. }
                | crate::dap_host::DapHostMessage::EvaluateReady { generation, .. }
                | crate::dap_host::DapHostMessage::WatchReady { generation, .. }
                | crate::dap_host::DapHostMessage::ControlResult { generation, .. }
                | crate::dap_host::DapHostMessage::Error { generation, .. }
                | crate::dap_host::DapHostMessage::LaunchFailed { generation, .. }
                | crate::dap_host::DapHostMessage::Terminated { generation } => *generation,
            };
            // Discard stale messages from previous sessions. All message types,
            // including Terminated, are generation-checked so an old session
            // cannot clobber a newer session's state.
            if generation != self.dap_host.generation() {
                continue;
            }
            // A thread, frame or variablesReference can be reused at the very
            // next stop, including a stop before the adapter replies to step.
            match &msg {
                crate::dap_host::DapHostMessage::ThreadsReady { revision, .. }
                | crate::dap_host::DapHostMessage::StackTraceReady { revision, .. }
                | crate::dap_host::DapHostMessage::ScopesReady { revision, .. }
                | crate::dap_host::DapHostMessage::VariablesReady { revision, .. }
                | crate::dap_host::DapHostMessage::WatchReady { revision, .. }
                    if *revision != self.debug.revision
                        || *revision != self.dap_host.revision() =>
                {
                    continue;
                }
                _ => {}
            }
            match msg {
                crate::dap_host::DapHostMessage::Status { message, .. } => {
                    self.debug.console_lines.push(format!("[info] {message}"));
                    self.debug.status_message = message.to_owned();
                }
                crate::dap_host::DapHostMessage::StateChanged { state, .. } => {
                    self.debug.dap_state = Some(state);
                    self.debug.running = matches!(state, DapState::Running | DapState::Stopped);
                    self.debug.status_message = format!("DAP state: {state:?}");
                    if state == DapState::Running {
                        self.dap_host.request_threads();
                    }
                }
                crate::dap_host::DapHostMessage::Event { event, revision, .. } => {
                    if event.event != "output" {
                        self.debug
                            .console_lines
                            .push(format!("[event] {}: {}", event.event, event.body));
                    }
                    match event.event.as_str() {
                        "stopped" => {
                            self.debug.revision = revision;
                            self.debug.resume_pending = false;
                            self.debug.dap_state = Some(DapState::Stopped);
                            self.debug.running = true;
                            self.debug.status_message = "DAP state: Stopped".to_owned();
                            self.debug.selected_thread = event.body["threadId"].as_i64();
                            self.debug.threads.clear();
                            self.debug.clear_frames();
                            if self.debug_paused() {
                                self.dap_host.request_threads();
                                if let Some(tid) = self.debug.selected_thread {
                                    self.dap_host.request_stack_trace(tid);
                                }
                            }
                        }
                        "continued" => {
                            self.debug.revision = revision;
                            self.debug.resumed();
                        }
                        "terminated" | "exited" => {
                            self.debug.reset_session();
                            self.debug.status_message = "Debug session terminated".to_owned();
                        }
                        "output" if event.body["category"] != "telemetry" => {
                            if let Some(output) = event.body["output"].as_str() {
                                self.debug.console_lines.append_output(output);
                            }
                        }
                        _ => {}
                    }
                }
                crate::dap_host::DapHostMessage::BreakpointsSet {
                    source_path,
                    requested,
                    breakpoints,
                    revision,
                    ..
                } => {
                    self.record_breakpoints(source_path, revision, requested, breakpoints);
                }
                crate::dap_host::DapHostMessage::BreakpointsFailed {
                    source_path,
                    revision,
                    message,
                    ..
                } => {
                    self.breakpoint_failure(source_path, revision, message);
                }
                crate::dap_host::DapHostMessage::ThreadsReady { threads, .. } => {
                    self.debug.threads = threads;
                    if self.debug.selected_thread.is_none() {
                        if let Some(t) = self.debug.threads.first() {
                            self.debug.selected_thread = Some(t.id);
                            if self.debug_paused() {
                                self.dap_host.request_stack_trace(t.id);
                            }
                        }
                    }
                }
                crate::dap_host::DapHostMessage::StackTraceReady { thread_id, frames, .. } => {
                    if self.debug_paused()
                        && self.debug.selected_thread == Some(thread_id)
                        && self.debug.selected_frame.is_none()
                    {
                        self.debug.stack_frames = frames;
                        if let Some(frame) = self.debug.stack_frames.first() {
                            self.select_debug_frame(frame.id);
                        }
                    }
                }
                crate::dap_host::DapHostMessage::ScopesReady { frame_id, scopes, .. } => {
                    if self.debug.selected_frame == Some(frame_id) {
                        self.debug.scopes = scopes;
                        // Auto-fetch variables for the first scope.
                        if let Some(scope) = self.debug.scopes.first() {
                            if scope.variables_reference > 0 {
                                self.dap_host.request_variables(scope.variables_reference);
                            }
                        }
                    }
                }
                crate::dap_host::DapHostMessage::VariablesReady {
                    variables_reference,
                    variables,
                    ..
                } => {
                    if self.debug.dap_state == Some(DapState::Stopped) {
                        self.debug.variables.insert(variables_reference, variables);
                    }
                }
                crate::dap_host::DapHostMessage::EvaluateReady { expression, result, .. } => {
                    let result_str = match &result.kind {
                        Some(kind) => format!("{expression} => {result:?} ({kind})"),
                        None => format!("{expression} => {result:?}"),
                    };
                    self.debug.console_lines.push(result_str);
                }
                crate::dap_host::DapHostMessage::WatchReady { ticket, result, .. } => {
                    if self.debug_paused() && self.debug.selected_frame.is_some() {
                        self.debug.watches.receive(&ticket, result);
                    }
                }
                crate::dap_host::DapHostMessage::ControlResult {
                    command,
                    revision,
                    result,
                    ..
                } => {
                    // A successful resume need not emit a continued event.
                    // A newer stop always takes precedence over a late reply.
                    if command != "pause"
                        && self.debug.resume_pending
                        && revision == self.debug.revision
                        && revision == self.dap_host.revision()
                    {
                        self.debug.resume_pending = false;
                        if result.is_ok() {
                            self.debug.resumed();
                        } else if self.debug.selected_frame.is_none() {
                            if let Some(thread) = self.debug.selected_thread {
                                self.dap_host.request_stack_trace(thread);
                            }
                        }
                    }
                    match result {
                        Ok(()) => {
                            self.debug.console_lines.push(format!("[{command}] OK"));
                        }
                        Err(err) => {
                            self.debug.console_lines.push(format!("[{command}] ERROR: {err}"));
                        }
                    }
                }
                crate::dap_host::DapHostMessage::Error { message, .. } => {
                    self.debug.console_lines.push(format!("[error] {message}"));
                    self.debug.status_message = message;
                }
                crate::dap_host::DapHostMessage::LaunchFailed { message, .. } => {
                    let message = if let Some(label) = self.debug.container.label() {
                        format!("{label}: {message}. Check that debugpy-adapter is on PATH in the container.")
                    } else {
                        message
                    };
                    self.dap_host.shutdown_session();
                    self.debug.reset_session();
                    self.debug.report_error(message);
                }
                crate::dap_host::DapHostMessage::Terminated { .. } => {
                    self.dap_host.shutdown_session();
                    self.debug.reset_session();
                    self.debug.status_message = "Debug session ended".to_owned();
                }
            }
        }
        self.dispatch_watch();
    }

    /// Starts a DAP debug session using the selected profile or the manual fields.
    pub fn start_debug_session(&mut self) {
        if self.dap_host.has_session() || self.task_runner.prelaunch() {
            return;
        }
        if self.debug.container.selected {
            self.review_container_debug();
            return;
        }
        use crate::launch::Start;
        let result = match self.resolve_launch_profile() {
            Ok(Start::Pending) => return,
            Ok(Start::Approved(config)) => Ok(config),
            Ok(Start::Manual) => {
                self.debug.adapter_pinned = true;
                self.debug.manual_config(self.active_root().map(PathBuf::as_path))
            }
            Err(error) => Err(error),
        };
        let (spec, config) = match result {
            Ok(config) => config,
            Err(error) => {
                self.debug.report_error(error);
                return;
            }
        };
        self.launch_debug_target(spec, config, None);
    }

    pub(crate) fn launch_debug_target(
        &mut self,
        spec: &vsr_lsp::DebugAdapterSpec,
        config: DapLaunchConfig,
        python: Option<crate::dap_host::PythonCode>,
    ) {
        if self.dap_host.has_session() {
            return;
        }
        let breakpoints = self.prepare_debug_target(&config, spec.command, python.is_some());
        self.dap_host.start_configured(spec, config, breakpoints, python);
    }

    pub(crate) fn prepare_debug_target(
        &mut self,
        config: &DapLaunchConfig,
        adapter: &str,
        interpreter: bool,
    ) -> BTreeMap<PathBuf, Vec<vsr_lsp::DapBreakpointSpec>> {
        self.debug.reset_session();
        let breakpoints = self.debug_breakpoints();
        self.debug.dap_state = Some(DapState::Initializing);
        self.debug.status_message = format!("Starting {adapter}...");
        self.debug.console_lines.push(format!("Starting {} with {adapter}", config.name));
        let target = if interpreter { "Interpreter" } else { "Program" };
        self.debug.console_lines.push(format!("{target}: {}", config.program.display()));
        self.panel_visible = true;
        self.active_panel_tab = PanelTab::DebugConsole;
        breakpoints
    }

    /// Stops the current DAP debug session.
    pub fn stop_debug_session(&mut self) {
        self.debug.launch.cancel_review();
        if self.task_runner.prelaunch() {
            crate::tasks::terminate(self);
            if !self.dap_host.has_session() {
                return;
            }
        }
        let active = self.dap_host.has_session();
        self.dap_host.stop_session();
        self.debug.reset_session();
        self.debug.status_message =
            if active { "Stopping..." } else { "No active debug session." }.to_owned();
        if active {
            self.debug.console_lines.push("[info] Stopping debug session".to_owned());
        }
    }

    /// Evaluates an expression in the debuggee (Debug Console REPL).
    pub fn evaluate_debug_expression(&mut self) {
        let expr = self.debug.console_input.trim().to_owned();
        if expr.is_empty() {
            return;
        }
        self.debug.console_lines.push(format!("> {expr}"));
        self.debug.console_input.clear();
        let frame_id = self.debug.selected_frame;
        self.dap_host.evaluate(&expr, frame_id, Some("repl"));
    }

    /// Sends a debug control command (continue, next, stepIn, stepOut, pause).
    pub fn debug_control(&mut self, command: &str) {
        self.sync_all_breakpoints();
        let Some(tid) = self.debug.selected_thread else {
            self.debug.console_lines.push(format!("[error] No thread selected for {command}"));
            return;
        };
        let commands = ["continue", "next", "stepIn", "stepOut", "pause"];
        let Some(command) = commands.into_iter().find(|name| *name == command) else {
            self.debug.console_lines.push(format!("[error] Unknown command: {command}"));
            return;
        };
        if command != "pause" {
            if !self.debug_paused() || !self.dap_host.has_session() {
                return;
            }
            self.debug.resume_pending = true;
            self.debug.watches.invalidate();
        }
        self.dap_host.control_at(command, tid, self.debug.revision);
    }

    /// Computes total `(errors, warnings)` across open documents and workspace diagnostics.
    pub fn total_diagnostics(&self) -> (usize, usize) {
        let mut errors = 0usize;
        let mut warnings = 0usize;
        let mut open = std::collections::HashSet::new();
        for tab in &self.tabs {
            if let TabContent::Editor(doc) = &tab.content {
                let (e, w) = doc.diagnostic_counts();
                errors += e;
                warnings += w;
                if !self.workspace_diagnostics.is_empty() {
                    if let Some(path) = &doc.path {
                        open.insert(path);
                    }
                }
            }
        }
        for (path, diagnostics) in &self.workspace_diagnostics {
            if !open.contains(path) {
                let counts = vsr_core::DiagnosticCounts::from_slice(diagnostics);
                errors += counts.errors;
                warnings += counts.warnings;
            }
        }
        (errors, warnings)
    }

    /// Refreshes the extension registry, optionally including `~/.vscode/extensions` read-only.
    pub fn refresh_extensions(&mut self) {
        let active_theme =
            self.extensions.all_themes().iter().any(|(_, t)| t.label == self.theme.name);
        let mut registry = ExtensionRegistry::new();
        registry.scan_default_dirs(&self.paths.extensions_dir(), self.include_vscode_extensions);
        self.extensions = registry;
        self.reload_extension_scope();
        if active_theme {
            self.refresh_extension_theme();
        }
        self.log_buffer.push_info(
            "extensions",
            format!("Scanned {} extension(s)", self.extensions.extensions().len()),
        );
    }

    pub(crate) fn refresh_extension_theme(&mut self) {
        // Keep an unsaved settings draft intact when reloading or falling back from a theme.
        let draft = std::mem::take(&mut self.raw_settings_draft);
        let name = self.theme.name.clone();
        self.set_theme(&name);
        self.raw_settings_draft = draft;
    }

    /// Spawns a new integrated terminal tab configured with the current workspace root and font/shell.
    pub fn spawn_terminal_tab(&mut self) {
        if let Some(route) =
            self.container_shell.as_ref().filter(|r| self.active_root() == Some(&r.root))
        {
            match route.shell() {
                Ok(opts) => self.start_terminal(opts, Some("Dev Container".into())),
                Err(err) => self.toast(NotificationLevel::Error, err),
            }
            return;
        }
        self.spawn_local_terminal();
    }

    pub(crate) fn start_terminal(
        &mut self,
        opts: vsr_terminal::TerminalSpawnOptions,
        title: Option<String>,
    ) {
        if let Err(error) = self.try_start_terminal(opts, title, true) {
            self.toast(NotificationLevel::Error, error);
        }
    }

    /// Return the ID of the newly created PTY. A later task step must neither
    /// write to an existing shell nor take focus from an unrelated terminal.
    pub(crate) fn try_start_terminal(
        &mut self,
        mut opts: vsr_terminal::TerminalSpawnOptions,
        title: Option<String>,
        reveal: bool,
    ) -> Result<vsr_terminal::TerminalId, String> {
        let (rows, cols) = self.terminal_last_size;
        opts = opts.with_size(rows.max(4), cols.max(10));
        if let Some(cb) = &self.repaint_cb {
            let cb_clone = Arc::clone(cb);
            opts = opts.with_on_output(Arc::new(move || cb_clone()));
        }

        let previous = self.terminal_manager.active_id();
        let id = self
            .terminal_manager
            .create(opts, title)
            .map_err(|e| format!("Terminal spawn failed: {e}"))?;
        if reveal {
            self.panel_visible = true;
            self.active_panel_tab = PanelTab::Terminal;
            self.terminal_focused = true;
            self.editor_focused = false;
            self.debug_console_focused = false;
            self.terminal_selection = None;
            self.terminal_selecting = false;
        } else if let Some(active) = previous {
            self.terminal_manager.switch(active);
        }
        self.log_buffer.push_info("terminal", format!("Spawned {id}"));
        Ok(id)
    }

    /// Runs a headless end-to-end smoke test validating core, config, syntax, editor, workspace,
    /// terminal manager, and LSP/extension discovery without requiring a display server.
    pub fn run_smoke_test() -> anyhow::Result<String> {
        Self::run_smoke_test_with_paths(AppPaths::discover())
    }

    pub fn run_smoke_test_with_paths(paths: AppPaths) -> anyhow::Result<String> {
        let log_buffer = LogBuffer::default();
        let mut state = Self::new_with_paths(None, log_buffer, paths)?;

        // Verify Dark+ & Dark Modern themes load cleanly
        state.set_theme("Default Dark+");
        if state.theme.name != "Default Dark+" {
            anyhow::bail!("failed to switch to Default Dark+");
        }
        state.set_theme("Default Dark Modern");
        if state.theme.name != "Default Dark Modern" {
            anyhow::bail!("failed to restore Default Dark Modern");
        }

        // Verify settings JSONC round-trip with partial update semantics
        let raw = state.settings.to_json_pretty()?;
        let reloaded = Settings::from_jsonc(&raw)?;
        if reloaded.editor_tab_size != state.settings.editor_tab_size {
            anyhow::bail!("settings round-trip mismatch");
        }

        // Verify rope buffer + tree-sitter highlighting
        let tab_id = state.new_untitled_tab();
        let sample_rs = "fn main() {\n    let x: i32 = 42;\n    println!(\"{x}\");\n}\n";
        if let Some(TabContent::Editor(doc)) =
            state.tabs.iter_mut().find(|t| t.id == tab_id).map(|t| &mut t.content)
        {
            doc.language = LanguageId::Rust;
            doc.insert_text(sample_rs);
            let text = doc.buffer.text();
            let spans = state.highlighter.highlight_document_range(
                doc.id,
                doc.version,
                doc.language,
                &text,
                0,
                text.len(),
            );
            if spans.is_empty() {
                anyhow::bail!("expected non-empty Rust highlight spans");
            }
        } else {
            anyhow::bail!("untitled tab missing");
        }

        // Verify the built-in LSP catalog and terminal manager initialized cleanly.
        let lsp_count = state.discovered_servers.len();
        let theme_count = vsr_config::builtin_themes().len();
        let cmd_count = vsr_core::builtin_commands().len();

        state.close_tab(tab_id);
        state.terminal_manager.close_all();

        let report = format!(
            "OK (themes={theme_count}, commands={cmd_count}, lsp_specs={lsp_count}, extensions={})",
            state.extensions.extensions().len()
        );
        #[cfg(target_os = "linux")]
        let report = format!("{report}\nUpdate offer: {}", crate::updates::package_label());
        Ok(report)
    }
}

fn split_globs(input: &str) -> Vec<String> {
    input.split(',').map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_switch_cancels_index_and_ignores_late_watcher_messages() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let mut state =
            VsrAppState::new(Some(first.path().to_owned()), LogBuffer::default()).unwrap();
        let previous = Arc::clone(&state.index_cancel);
        let session = Arc::downgrade(&state.watcher_session);
        let old_path = first.path().join("old.txt");
        Arc::make_mut(&mut state.file_index).push(old_path.clone());
        state.open_folder(second.path());
        assert!(state.file_index.is_empty());
        assert!(previous.load(Ordering::Relaxed));
        assert!(session.upgrade().is_none());
        let current = Arc::downgrade(&state.index_cancel);
        let watcher = WorkspaceWatcher::start(first.path(), std::time::Duration::ZERO).unwrap();
        for message in [
            AsyncMessage::FileIndexReady {
                request: Arc::downgrade(&previous),
                filters: Default::default(),
                files: vec![old_path.clone()],
            },
            AsyncMessage::WatcherReady { session: session.clone(), result: Ok(watcher) },
            AsyncMessage::WatcherChanged { session, paths: vec![old_path] },
        ] {
            state.async_tx.send(message).unwrap();
        }
        state.drain_async_messages();
        assert!(state.file_index.is_empty());
        assert!(current.ptr_eq(&Arc::downgrade(&state.index_cancel)));
    }

    #[test]
    fn workspace_startup_indexes_files_and_watches_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let initial = root.join("initial.txt");
        std::fs::write(&initial, "initial").unwrap();
        let mut state = VsrAppState::new(Some(root.clone()), LogBuffer::default()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        state.set_repaint_callback(Arc::new(move || {
            let _ = tx.send(());
        }));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut wait_until = |ready: &dyn Fn(&VsrAppState) -> bool| {
            state.drain_async_messages();
            while !ready(&state) {
                rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                    .expect("workspace update timed out");
                state.drain_async_messages();
            }
        };
        wait_until(&|state| state.watcher.is_some() && state.file_index.contains(&initial));
        let added = root.join("new.txt");
        std::fs::write(&added, "new").unwrap();
        wait_until(&|state| state.file_index.contains(&added));
    }

    #[test]
    fn build_search_options_produces_identical_options() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        state.search.query = "foo".to_owned();
        state.search.case_sensitive = true;
        state.search.whole_word = false;
        state.search.use_regex = true;
        state.search.include_glob = "*.rs,*.toml".to_owned();
        state.search.exclude_glob = "target".to_owned();

        let opts1 = state.build_search_options(None);
        let opts2 = state.build_search_options(None);

        assert_eq!(opts1.query, opts2.query);
        assert_eq!(opts1.case_sensitive, opts2.case_sensitive);
        assert_eq!(opts1.whole_word, opts2.whole_word);
        assert_eq!(opts1.is_regex, opts2.is_regex);
        assert_eq!(opts1.include_globs, opts2.include_globs);
        assert_eq!(opts1.exclude_globs, opts2.exclude_globs);
        assert!(opts1.include_globs.contains(&"*.rs".to_owned()));
        assert!(opts1.include_globs.contains(&"*.toml".to_owned()));
        assert!(opts1.exclude_globs.contains(&"target".to_owned()));
    }

    #[test]
    fn invalidate_replace_preview_clears_state() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        state.search.replace_preview = vec![ReplacePreview {
            path: PathBuf::from("/tmp/test.rs"),
            line: 1,
            old_line: "old".to_owned(),
            new_line: "new".to_owned(),
            replacement_count: 1,
        }];
        state.search.replace_applied = Some(CheckedReplaceApplySummary::default());
        state.search.replace_error = Some("error".to_owned());
        state
            .search
            .expected_snapshots
            .insert(PathBuf::from("/tmp/test.rs"), FileSnapshot::from_bytes(b"old", 0));
        let gen_before = state.search.replace_generation;

        state.invalidate_replace_preview();

        assert!(state.search.replace_preview.is_empty());
        assert!(state.search.replace_applied.is_none());
        assert!(state.search.replace_error.is_none());
        assert!(state.search.expected_snapshots.is_empty());
        assert_eq!(state.search.replace_generation, gen_before + 1);
    }

    #[test]
    fn invalidate_during_apply_keeps_apply_alive() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        // Simulate an in-flight Replace All.
        let apply_flag = Arc::new(AtomicBool::new(false));
        state.search.replace_apply_cancel_flag = Some(Arc::clone(&apply_flag));
        state.search.replace_apply_running = true;
        state.search.replace_running = true;
        state.search.replace_preview = vec![ReplacePreview {
            path: PathBuf::from("/tmp/test.rs"),
            line: 1,
            old_line: "old".to_owned(),
            new_line: "new".to_owned(),
            replacement_count: 1,
        }];
        let apply_gen_before = state.search.replace_apply_generation;

        state.invalidate_replace_preview();

        // The preview is invalidated, but the in-flight apply is untouched.
        assert!(state.search.replace_preview.is_empty());
        assert!(state.search.replace_apply_running);
        assert!(state.search.replace_running);
        assert_eq!(state.search.replace_apply_generation, apply_gen_before);
        assert!(!apply_flag.load(Ordering::Relaxed));
    }

    #[test]
    fn replace_applied_after_invalidate_is_surfaced() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        // Simulate an in-flight Replace All whose preview got invalidated.
        state.search.replace_apply_running = true;
        state.search.replace_running = true;
        state.invalidate_replace_preview();
        assert!(state.search.replace_apply_running);

        // The apply completes with a partial/cancelled summary; it must not be
        // dropped by a generation mismatch.
        let summary = CheckedReplaceApplySummary {
            cancelled: true,
            files_modified: 2,
            replacements_applied: 5,
            ..Default::default()
        };
        let generation = state.search.replace_apply_generation;
        state
            .async_tx
            .send(AsyncMessage::ReplaceApplied { generation, result: Ok(summary) })
            .expect("send apply result");
        state.drain_async_messages();

        let applied = state.search.replace_applied.expect("apply summary must be surfaced");
        assert!(applied.cancelled);
        assert_eq!(applied.files_modified, 2);
        assert_eq!(applied.replacements_applied, 5);
        assert!(!state.search.replace_apply_running);
        assert!(!state.search.replace_running);
    }

    #[test]
    fn replace_applied_with_stale_generation_is_dropped() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        state.search.replace_apply_running = true;
        state.search.replace_running = true;
        // A newer apply superseded this one.
        state.search.replace_apply_generation += 1;

        state
            .async_tx
            .send(AsyncMessage::ReplaceApplied {
                generation: state.search.replace_apply_generation - 1,
                result: Ok(CheckedReplaceApplySummary::default()),
            })
            .expect("send apply result");
        state.drain_async_messages();

        assert!(state.search.replace_applied.is_none());
        assert!(state.search.replace_apply_running);
    }

    #[test]
    fn trigger_replace_all_refuses_while_apply_in_flight() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        state.workspace_root = Some(std::env::temp_dir());
        state.search.query = "foo".to_owned();
        state.search.replace_preview = vec![ReplacePreview {
            path: PathBuf::from("/tmp/test.rs"),
            line: 1,
            old_line: "old".to_owned(),
            new_line: "new".to_owned(),
            replacement_count: 1,
        }];
        state.search.replace_apply_running = true;
        state.search.replace_running = true;

        state.trigger_replace_all();

        assert!(state.search.replace_error.is_some());
    }

    #[test]
    fn capture_and_remove_file_snapshot() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let path = PathBuf::from("/tmp/nonexistent_test_file.rs");

        // Capture on nonexistent file should not insert
        state.capture_file_snapshot(&path);
        assert!(!state.file_snapshots.contains_key(&path));

        // Create a real temp file and capture
        let tmp_dir = std::env::temp_dir();
        let real_path = tmp_dir.join("vsr_test_snapshot.rs");
        std::fs::write(&real_path, b"hello world").expect("write temp file");

        state.capture_file_snapshot(&real_path);
        assert!(state.file_snapshots.contains_key(&real_path));

        // Refresh should update
        std::fs::write(&real_path, b"hello rust").expect("rewrite temp file");
        state.refresh_file_snapshot(&real_path);
        assert!(state.file_snapshots.contains_key(&real_path));

        // Remove should clean up
        state.remove_file_snapshot(&real_path);
        assert!(!state.file_snapshots.contains_key(&real_path));

        let _ = std::fs::remove_file(&real_path);
    }

    #[test]
    fn check_file_conflict_detects_modification() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let tmp_dir = std::env::temp_dir();
        let path = tmp_dir.join("vsr_test_conflict.rs");
        std::fs::write(&path, b"original content").expect("write temp file");

        state.capture_file_snapshot(&path);
        assert!(!state.check_file_conflict(&path));
        assert!(state.conflict_states.is_empty());

        // Modify the file externally
        std::fs::write(&path, b"externally modified content").expect("rewrite temp file");

        assert!(state.check_file_conflict(&path));
        assert!(matches!(state.conflict_states.get(&path), Some(ConflictState::Modified(_))));

        // Clear conflict
        state.clear_conflict(&path);
        assert!(!state.conflict_states.contains_key(&path));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn check_file_conflict_detects_deletion() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let tmp_dir = std::env::temp_dir();
        let path = tmp_dir.join("vsr_test_deleted.rs");
        std::fs::write(&path, b"content").expect("write temp file");

        state.capture_file_snapshot(&path);

        // Delete the file externally
        std::fs::remove_file(&path).expect("delete temp file");

        assert!(state.check_file_conflict(&path));
        assert!(matches!(state.conflict_states.get(&path), Some(ConflictState::Deleted)));
    }

    #[test]
    fn has_dirty_editor_under_root_detects_dirty_tabs() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");

        // No workspace root — should return false
        assert!(!state.has_dirty_editor_under_root());

        // Create a workspace root and a dirty tab
        let tmp_dir = std::env::temp_dir();
        state.workspace_root = Some(tmp_dir.clone());

        let tab_id = state.new_untitled_tab();
        assert!(!state.has_dirty_editor_under_root()); // not dirty yet

        // Make it dirty
        if let Some(doc) = state.active_doc_mut() {
            doc.insert_text("hello");
        }
        assert!(state.has_dirty_editor_under_root());

        state.close_tab(tab_id);
        assert!(!state.has_dirty_editor_under_root());
    }

    #[test]
    fn reload_clean_buffer_never_reloads_dirty() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let tmp_dir = std::env::temp_dir();
        let path = tmp_dir.join("vsr_test_reload.rs");
        std::fs::write(&path, b"original").expect("write temp file");

        state.open_file(&path);
        let tab_id = state.active_tab.expect("active tab");

        // Make the buffer dirty
        if let Some(doc) = state.active_doc_mut() {
            doc.insert_text(" modified");
        }
        assert!(state.tabs.iter().find(|t| t.id == tab_id).expect("tab").is_dirty());

        // External modification
        std::fs::write(&path, b"external change").expect("rewrite temp file");

        // Reload should fail for dirty buffer
        assert!(!state.reload_clean_buffer(&path));

        // Mark as saved (clean)
        if let Some(doc) = state.active_doc_mut() {
            doc.mark_saved();
        }
        assert!(!state.tabs.iter().find(|t| t.id == tab_id).expect("tab").is_dirty());

        // Now reload should succeed
        assert!(state.reload_clean_buffer(&path));
        let doc = state.active_doc().expect("active doc");
        assert_eq!(doc.buffer.text(), "external change");

        let _ = std::fs::remove_file(&path);
    }

    /// Regression: `open_file` stores the canonical path in the tab, so
    /// `reload_clean_buffer` must canonicalize its input the same way;
    /// otherwise a non-canonical path (symlinked directory here, plain temp
    /// path vs `\\?\` extended path on Windows) never matches the tab and the
    /// reload silently does nothing.
    #[cfg(unix)]
    #[test]
    fn reload_clean_buffer_canonicalizes_input_like_open_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("create real dir");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");

        let path = real.join("reload_canon.rs");
        std::fs::write(&path, b"original").expect("write temp file");

        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        state.open_file(&path);
        let stored = state.active_doc().and_then(|doc| doc.path.clone()).expect("doc path");
        assert_eq!(stored, std::fs::canonicalize(&path).expect("canonicalize temp path"));

        // External modification on disk.
        std::fs::write(&path, b"external change").expect("rewrite temp file");

        // Reload through the symlinked (non-canonical) path.
        assert!(state.reload_clean_buffer(&link.join("reload_canon.rs")));
        let doc = state.active_doc().expect("active doc");
        assert_eq!(doc.buffer.text(), "external change");
    }

    /// Regression: `reload_clean_buffer` used to recreate the document at
    /// version 1 even though the LSP server had already seen higher versions,
    /// regressing the wire version and desyncing the server. The reloaded
    /// buffer must continue the version sequence at old version + 1.
    #[test]
    fn reload_clean_buffer_keeps_lsp_version_monotonic() {
        let (_dir, mut state, path) = state_with_plain_text("hello");
        let path = std::fs::canonicalize(&path).expect("canonicalize temp path");
        {
            let doc = state.active_doc_mut().expect("active doc");
            doc.insert_text(" world");
            doc.insert_text("!");
            doc.mark_saved();
        }
        let version_before = state.active_doc().expect("active doc").version;
        assert!(version_before > 1, "edits must bump the version");

        // External modification on disk, then reload the clean buffer.
        std::fs::write(&path, b"hello from disk").expect("rewrite temp file");
        assert!(state.reload_clean_buffer(&path));

        let doc = state.active_doc().expect("active doc");
        assert_eq!(doc.buffer.text(), "hello from disk");
        assert_eq!(
            doc.version,
            version_before.saturating_add(1),
            "reload must continue the LSP version sequence, not restart at 1"
        );
    }

    /// Regression: Replace All rewrites clean open buffers on disk and reloads
    /// them via `reload_clean_buffers_after_apply`; the reload must preserve
    /// the monotonic LSP version just like a manual reload.
    #[test]
    fn reload_after_replace_all_keeps_lsp_version_monotonic() {
        let (_dir, mut state, path) = state_with_plain_text("hello hello");
        let path = std::fs::canonicalize(&path).expect("canonicalize temp path");
        {
            let doc = state.active_doc_mut().expect("active doc");
            doc.insert_text("!");
            doc.mark_saved();
        }
        let version_before = state.active_doc().expect("active doc").version;

        // Simulate Replace All rewriting the file on disk.
        std::fs::write(&path, b"goodbye").expect("rewrite temp file");
        let summary = CheckedReplaceApplySummary {
            results: vec![vsr_workspace::ReplaceFileResult {
                path: path.clone(),
                outcome: vsr_workspace::ReplaceFileOutcome::Applied { replacements: 2 },
            }],
            files_modified: 1,
            replacements_applied: 2,
            cancelled: false,
        };
        state.reload_clean_buffers_after_apply(&summary);

        let doc = state.active_doc().expect("active doc");
        assert_eq!(doc.buffer.text(), "goodbye");
        assert_eq!(
            doc.version,
            version_before.saturating_add(1),
            "post-Replace-All reload must not regress the LSP version"
        );
    }

    fn state_with_plain_text(text: &str) -> (tempfile::TempDir, VsrAppState, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plain.txt");
        std::fs::write(&path, text).expect("write test document");
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        state.open_file(&path);
        (dir, state, path)
    }

    fn insert_test_pending(
        state: &mut VsrAppState,
        request_id: u64,
        kind: LspRequestKind,
        path: &Path,
        document_version: u64,
    ) {
        let expected_versions = state.open_document_versions();
        state.pending_lsp_requests.insert(
            request_id,
            PendingLspRequest {
                request_id,
                kind,
                path: path.to_path_buf(),
                document_version,
                expected_versions,
                new_name: None,
            },
        );
    }

    #[test]
    fn lsp_replacement_noop_preserves_pending_edits_after_line_ending_normalization() {
        let (_dir, mut state, path) = state_with_plain_text("a\r\nb");
        let index = state.open_tab_index(&path).expect("open tab");
        let doc = state.active_doc_mut().expect("editor");
        doc.insert_text("🌍");
        let version = doc.version;
        state.apply_lsp_replacement(index, &path, "🌍a\nb").expect("normalized no-op");
        let doc = state.active_doc_mut().expect("editor");
        assert_eq!(doc.version, version);
        assert_eq!(doc.history.undo_len(), 1);
        let changes = crate::lsp_host::journal_to_wire(doc.take_journal());
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].new_text, "🌍");
        state.apply_lsp_replacement(index, &path, "new\ntext").expect("changed");
        let doc = state.active_doc().expect("editor");
        assert_eq!(doc.version, version + 1);
        assert_eq!(doc.buffer.text(), "new\r\ntext");
        assert!(!doc.has_journal());
        assert!(doc.has_pending_syntax_edits());
    }

    #[test]
    fn advanced_lsp_request_ids_and_stale_responses() {
        let (_dir, mut state, path) = state_with_plain_text("hello");
        let first = state.request_document_symbols().expect("first request id");
        let second = state.request_document_symbols().expect("second request id");
        assert!(second > first);
        let requested_version = state.pending_lsp_requests[&second].document_version;
        state.active_doc_mut().expect("active doc").insert_text(" changed");
        state
            .async_tx
            .send(AsyncMessage::LspDocumentSymbolReady {
                request_id: second,
                path: path.clone(),
                document_version: requested_version,
                result: Ok(Vec::new()),
            })
            .expect("send stale response");
        state.drain_async_messages();
        assert!(!state.pending_lsp_requests.contains_key(&second));
        assert!(state.document_symbol_picker.as_ref().is_some_and(|picker| picker
            .error
            .as_deref()
            .is_some_and(|error| error.contains("stale"))));
    }

    #[test]
    fn advanced_lsp_command_dispatch_transitions_pickers() {
        let (_dir, mut state, _path) = state_with_plain_text("hello");
        let ctx = egui::Context::default();
        crate::actions::execute_command(&mut state, &ctx, "editor.action.findReferences");
        assert!(state.references_picker.is_some());
        crate::actions::execute_command(&mut state, &ctx, "editor.action.quickFix");
        assert!(state.code_action_picker.is_some());
        crate::actions::execute_command(&mut state, &ctx, "workbench.action.gotoSymbol");
        assert!(state.document_symbol_picker.is_some());

        crate::actions::execute_command(&mut state, &ctx, "editor.action.rename");
        assert!(state
            .rename_picker
            .as_ref()
            .is_some_and(|picker| picker.phase == RenamePickerPhase::Input));
        if let Some(picker) = &mut state.rename_picker {
            picker.new_name = "renamed".to_owned();
        }
        crate::actions::execute_command(&mut state, &ctx, "editor.action.rename");
        assert!(state.rename_picker.as_ref().is_some_and(|picker| picker.phase
            == RenamePickerPhase::Loading
            && picker.request_id.is_some()));
    }

    #[test]
    fn rename_preview_preserves_unicode_and_multiline_ranges() {
        let (_dir, state, path) = state_with_plain_text("first\r\n😀old value\r\nβeta\r\n");
        let edits = vec![
            TextEdit::new(Range::new(Position::new(1, 2), Position::new(1, 5)), "new"),
            TextEdit::new(Range::new(Position::new(1, 6), Position::new(2, 1)), "suffix"),
        ];
        let changes = HashMap::from([(vsr_lsp::path_to_file_uri(&path), edits)]);
        let plan = state
            .validate_workspace_edit(&LspWorkspaceEdit { changes }, &state.open_document_versions())
            .expect("valid workspace edit");
        let doc = &plan.documents[0];
        let preview: Vec<_> = doc.preview_edits().map(|(_, old)| old).collect();
        assert_eq!(preview, ["old", "value\r\nβ"]);
        assert_eq!(doc.updated_text, "first\r\n😀new suffixeta\r\n");
    }

    #[test]
    fn workspace_edits_convert_utf16_and_reject_stale_apply() {
        let (_dir, mut state, path) = state_with_plain_text("a😀b\n");
        let raw_edit = TextEdit::new(Range::new(Position::new(0, 1), Position::new(0, 3)), "X");
        let mut changes = HashMap::new();
        changes.insert(vsr_lsp::path_to_file_uri(&path), vec![raw_edit]);
        let workspace_edit = LspWorkspaceEdit { changes };
        let expected = state.open_document_versions();
        let plan = state
            .validate_workspace_edit(&workspace_edit, &expected)
            .expect("valid workspace edit");
        assert_eq!(plan.documents[0].updated_text, "aXb\n");
        assert_eq!(plan.documents[0].edits[0].range.start.character, 1);
        assert_eq!(plan.documents[0].edits[0].range.end.character, 2);
        state.apply_validated_workspace_edit(&plan).expect("apply plan");
        assert_eq!(state.active_doc().expect("active doc").buffer.text(), "aXb\n");

        let stale_plan = state
            .validate_workspace_edit(&workspace_edit, &state.open_document_versions())
            .expect("second valid plan");
        state.active_doc_mut().expect("active doc").insert_text("!");
        let before = state.active_doc().expect("active doc").buffer.text();
        assert!(state.apply_validated_workspace_edit(&stale_plan).is_err());
        assert_eq!(state.active_doc().expect("active doc").buffer.text(), before);
    }

    #[test]
    fn workspace_edits_reject_aliases_to_closed_files_and_do_not_track_their_snapshots() {
        let (dir, mut state, _) = state_with_plain_text("open");
        let path = dir.path().join("closed.txt");
        std::fs::write(&path, "before").unwrap();
        std::fs::create_dir(dir.path().join("child")).unwrap();
        let alias_uri =
            vsr_lsp::path_to_file_uri(&dir.path().join("child")).trim_end_matches('/').to_owned()
                + "/../closed.txt";
        let uri = vsr_lsp::path_to_file_uri(&path);
        let edit = TextEdit::new(Range::new(Position::new(0, 0), Position::new(0, 6)), "after");
        let mut change = LspWorkspaceEdit {
            changes: HashMap::from([(uri, vec![edit.clone()]), (alias_uri.clone(), vec![edit])]),
        };
        assert!(state
            .validate_workspace_edit(&change, &HashMap::new())
            .unwrap_err()
            .contains("duplicate"));
        change.changes.remove(&alias_uri);
        let plan = state.validate_workspace_edit(&change, &HashMap::new()).unwrap();
        state.apply_validated_workspace_edit(&plan).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after");
        assert!(!state.file_snapshots.contains_key(&path.canonicalize().unwrap()));
    }

    #[test]
    fn returned_locations_and_symbols_use_editor_columns() {
        let (_dir, mut state, path) = state_with_plain_text("a😀b\n");
        let version = state.active_doc().expect("active doc").version;
        let wire_range = Range::new(Position::new(0, 1), Position::new(0, 3));
        let uri = vsr_lsp::path_to_file_uri(&path);

        insert_test_pending(&mut state, 91, LspRequestKind::References, &path, version);
        state.references_picker = Some(ReferencesPickerState {
            request_id: 91,
            path: path.clone(),
            document_version: version,
            loading: true,
            locations: Vec::new(),
            error: None,
        });
        state
            .async_tx
            .send(AsyncMessage::LspReferencesReady {
                request_id: 91,
                path: path.clone(),
                document_version: version,
                result: Ok(vec![LspLocation { uri: uri.clone(), range: wire_range }]),
            })
            .expect("send references");
        state.drain_async_messages();
        let locations = &state.references_picker.as_ref().expect("references picker").locations;
        assert_eq!(locations[0].range.start.character, 1);
        assert_eq!(locations[0].range.end.character, 2);

        insert_test_pending(&mut state, 92, LspRequestKind::DocumentSymbol, &path, version);
        state.document_symbol_picker = Some(DocumentSymbolPickerState {
            request_id: 92,
            local: None,
            path: path.clone(),
            document_version: version,
            loading: true,
            symbols: Vec::new(),
            error: None,
        });
        let symbol = LspDocumentSymbol {
            name: "emoji".to_owned(),
            detail: None,
            kind: 13,
            range: wire_range,
            selection_range: wire_range,
            children: Vec::new(),
        };
        state
            .async_tx
            .send(AsyncMessage::LspDocumentSymbolReady {
                request_id: 92,
                path,
                document_version: version,
                result: Ok(vec![symbol]),
            })
            .expect("send symbols");
        state.drain_async_messages();
        let symbols = &state.document_symbol_picker.as_ref().expect("symbol picker").symbols;
        assert_eq!(symbols[0].selection_range.start.character, 1);
        assert_eq!(symbols[0].selection_range.end.character, 2);
    }

    #[test]
    fn command_only_code_actions_are_preserved() {
        let (_dir, mut state, path) = state_with_plain_text("hello");
        let version = state.active_doc().expect("active doc").version;
        insert_test_pending(&mut state, 77, LspRequestKind::CodeAction, &path, version);
        state.code_action_picker = Some(CodeActionPickerState {
            request_id: 77,
            path: path.clone(),
            document_version: version,
            loading: true,
            actions: Vec::new(),
            error: None,
        });
        let command = serde_json::json!({"command": "test.command", "arguments": []});
        let action = LspCodeAction {
            title: "Run test command".to_owned(),
            kind: None,
            is_preferred: false,
            edit: None,
            command: Some(command.clone()),
        };
        state
            .async_tx
            .send(AsyncMessage::LspCodeActionReady {
                request_id: 77,
                path,
                document_version: version,
                result: Ok(vec![action]),
            })
            .expect("send code action");
        state.drain_async_messages();
        let picker = state.code_action_picker.as_ref().expect("code action picker");
        assert_eq!(picker.actions.len(), 1);
        assert!(picker.actions[0].edit.is_none());
        assert_eq!(picker.actions[0].command, Some(command.clone()));
        assert_eq!(state.apply_code_action(0), Ok(CodeActionOutcome::CommandOnly(command)));
    }

    #[test]
    fn dap_state_starts_idle() {
        let state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        assert!(!state.debug.running);
        assert!(state.debug.dap_state.is_none());
        assert!(state.debug.threads.is_empty());
        assert!(state.debug.stack_frames.is_empty());
        assert!(state.debug.console_input.is_empty());
        assert!(!state.dap_host.has_session());
    }

    #[test]
    fn debug_profiles_follow_workspace_and_never_autostart() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let first = tempfile::tempdir().expect("first workspace");
        let second = tempfile::tempdir().expect("second workspace");
        let settings = first.path().join(".vscode");
        std::fs::create_dir(&settings).expect("settings folder");
        std::fs::write(
            settings.join("launch.json"),
            r#"{"configurations":[{"name":"Current","type":"debugpy","request":"launch","program":"${file}"}]}"#,
        ).expect("launch settings");
        state.open_folder(first.path());
        assert_eq!(state.debug.launch.names, ["Current"]);
        assert!(!state.dap_host.has_session());
        state.new_untitled_tab();
        state.start_debug_session();
        assert!(state.debug.status_message.contains("active file"));
        assert!(!state.dap_host.has_session());
        state.open_folder(second.path());
        assert!(state.debug.launch.names.is_empty());
        assert_eq!(state.debug.launch.selection, crate::launch::Selection::Automatic);
        assert!(!state.dap_host.has_session());
    }

    #[test]
    fn debug_stop_selects_the_event_thread_and_releases_the_session_on_failure() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let generation = state.dap_host.generation();
        state
            .dap_tx
            .send(crate::dap_host::DapHostMessage::Event {
                generation,
                revision: 0,
                event: vsr_lsp::DapEvent {
                    event: "stopped".to_owned(),
                    body: serde_json::json!({"threadId": 9}),
                },
            })
            .expect("stopped");
        state
            .dap_tx
            .send(crate::dap_host::DapHostMessage::ThreadsReady {
                generation,
                revision: 0,
                threads: vec![
                    DapThread { id: 1, name: "main".to_owned() },
                    DapThread { id: 9, name: "worker".to_owned() },
                ],
            })
            .expect("threads");
        state.drain_dap_messages();
        assert_eq!(state.debug.selected_thread, Some(9));
        state
            .dap_tx
            .send(crate::dap_host::DapHostMessage::LaunchFailed {
                generation,
                message: "Invalid target".to_owned(),
            })
            .expect("launch failure");
        state
            .dap_tx
            .send(crate::dap_host::DapHostMessage::StateChanged {
                generation,
                state: DapState::Running,
            })
            .expect("stale message");
        state.drain_dap_messages();
        assert_eq!(state.debug.status_message, "Invalid target");
        assert_eq!(state.debug.selected_thread, None);
        assert!(!state.debug.running);
    }

    #[test]
    fn debug_panel_state_defaults_are_consistent() {
        let debug = DebugPanelState::default();
        assert!(!debug.running);
        assert!(debug.dap_state.is_none());
        assert!(debug.threads.is_empty());
        assert!(debug.stack_frames.is_empty());
        assert!(debug.scopes.is_empty());
        assert!(debug.variables.is_empty());
        assert!(debug.console_input.is_empty());
        assert!(debug.selected_thread.is_none());
        assert!(debug.selected_frame.is_none());
    }

    #[test]
    fn evaluate_debug_expression_requires_non_empty_input() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let lines_before = state.debug.console_lines.len();
        state.debug.console_input = "   ".to_owned();
        state.evaluate_debug_expression();
        // Empty/whitespace input should not add a console line.
        assert_eq!(state.debug.console_lines.len(), lines_before);
        assert_eq!(state.debug.console_input, "   ");
    }

    #[test]
    fn evaluate_debug_expression_echoes_input() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        state.debug.console_input = "1 + 1".to_owned();
        state.evaluate_debug_expression();
        assert!(state.debug.console_lines.iter().any(|l| l == "> 1 + 1"));
        assert!(state.debug.console_input.is_empty());
    }

    #[test]
    fn debug_control_requires_selected_thread() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let lines_before = state.debug.console_lines.len();
        state.debug_control("continue");
        assert_eq!(state.debug.console_lines.len(), lines_before + 1);
        assert!(state.debug.console_lines.back().is_some_and(|l| l.contains("No thread selected")));
    }

    #[test]
    fn sync_breakpoints_for_file_noops_without_session() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let path = PathBuf::from("/tmp/test.rs");
        // Should not panic or add console lines when no session exists.
        let lines_before = state.debug.console_lines.len();
        state.sync_breakpoints_for_file(&path);
        assert_eq!(state.debug.console_lines.len(), lines_before);
    }

    #[test]
    fn sync_all_breakpoints_noops_without_session() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let lines_before = state.debug.console_lines.len();
        state.sync_all_breakpoints();
        assert_eq!(state.debug.console_lines.len(), lines_before);
    }

    #[test]
    fn stop_debug_session_updates_status() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        state.stop_debug_session();
        assert_eq!(state.debug.status_message, "No active debug session.");
    }

    #[test]
    fn independent_cancellation_flags_exist() {
        let state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        // All three cancellation flags should default to None (independent).
        assert!(state.search.search_cancel_flag.is_none());
        assert!(state.search.replace_preview_cancel_flag.is_none());
        assert!(state.search.replace_apply_cancel_flag.is_none());
    }

    #[test]
    fn overwrite_conflict_anyway_refreshes_snapshot_and_clears() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let tmp_dir = std::env::temp_dir();
        let path = tmp_dir.join("vsr_test_overwrite.rs");
        std::fs::write(&path, b"original content").expect("write temp file");

        state.capture_file_snapshot(&path);

        // Simulate external modification
        std::fs::write(&path, b"externally modified").expect("rewrite temp file");
        assert!(state.check_file_conflict(&path));
        assert!(matches!(state.conflict_states.get(&path), Some(ConflictState::Modified(_))));

        // Overwrite anyway should refresh snapshot and clear conflict
        assert!(state.overwrite_conflict_anyway(&path));
        assert!(!state.conflict_states.contains_key(&path));
        // Snapshot should now match current disk state
        assert!(!state.check_file_conflict(&path));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn overwrite_conflict_anyway_fails_for_deleted() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let tmp_dir = std::env::temp_dir();
        let path = tmp_dir.join("vsr_test_overwrite_deleted.rs");
        std::fs::write(&path, b"content").expect("write temp file");

        state.capture_file_snapshot(&path);
        std::fs::remove_file(&path).expect("delete temp file");
        assert!(state.check_file_conflict(&path));
        assert!(matches!(state.conflict_states.get(&path), Some(ConflictState::Deleted)));

        // Overwrite anyway should NOT work for Deleted conflicts
        assert!(!state.overwrite_conflict_anyway(&path));
        assert!(state.conflict_states.contains_key(&path));
    }

    #[test]
    fn open_folder_invalidates_replace_preview() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let tmp_dir = std::env::temp_dir();

        // Set up some replace preview state
        state.search.replace_preview = vec![ReplacePreview {
            path: PathBuf::from("/tmp/test.rs"),
            line: 1,
            old_line: "old".to_owned(),
            new_line: "new".to_owned(),
            replacement_count: 1,
        }];
        state.search.replace_applied = Some(CheckedReplaceApplySummary::default());
        state.search.replace_error = Some("error".to_owned());
        state
            .search
            .expected_snapshots
            .insert(PathBuf::from("/tmp/test.rs"), FileSnapshot::from_bytes(b"old", 0));
        let gen_before = state.search.replace_generation;

        state.open_folder(&tmp_dir);

        assert!(state.search.replace_preview.is_empty());
        assert!(state.search.replace_applied.is_none());
        assert!(state.search.replace_error.is_none());
        assert!(state.search.expected_snapshots.is_empty());
        // Generation must have increased (open_folder invalidates, and
        // apply_settings_to_open_docs may invalidate again via settings merge).
        assert!(state.search.replace_generation > gen_before);
    }

    #[test]
    fn apply_settings_to_open_docs_invalidates_replace_preview() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");

        // Set up some replace preview state
        state.search.replace_preview = vec![ReplacePreview {
            path: PathBuf::from("/tmp/test.rs"),
            line: 1,
            old_line: "old".to_owned(),
            new_line: "new".to_owned(),
            replacement_count: 1,
        }];
        let gen_before = state.search.replace_generation;

        state.apply_settings_to_open_docs();

        assert!(state.search.replace_preview.is_empty());
        assert_eq!(state.search.replace_generation, gen_before + 1);
    }
}
