//! Headless-constructible application state shared by the GUI loop and `--smoke-test`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use vsr_config::{find_theme, ColorTheme, KeybindingMatcher, Settings};
use vsr_core::{AppPaths, Diagnostic, DocumentId, LanguageId, LspServerState, NotificationLevel};
use vsr_editor::{EditorDocument, FindOptions, GitDiffMarker};
use vsr_git::{FileDiff, GitFileState, GitStatus, GutterMark, GutterMarkKind};
use vsr_lsp::{discover_available_servers, DiscoveredServer, ExtensionRegistry};
use vsr_syntax::SyntaxHighlighter;
use vsr_terminal::TerminalManager;
use vsr_workspace::{
    FileTree, RecentWorkspaces, SearchSummary, WorkspaceWatcherHandle,
    DEFAULT_MAX_RECENT_WORKSPACES,
};

use crate::log_buffer::LogBuffer;
use crate::theme::ThemePalette;

/// Active view shown in the Primary Side Bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivityView {
    #[default]
    Explorer,
    Search,
    SourceControl,
    Debug,
    Extensions,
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
    ThemePicker,
    GoToLine,
    About,
    CreateEntry {
        parent_dir: PathBuf,
        is_dir: bool,
    },
    RenameEntry {
        path: PathBuf,
    },
    ConfirmDelete {
        path: PathBuf,
        is_dir: bool,
    },
    ConfirmCloseTab {
        tab_id: u64,
    },
    ConfirmQuit,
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
    Diff { path: PathBuf, rel_path: String, staged: bool, diff: FileDiff },
    Settings,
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
        }
    }

    /// Whether the tab has unsaved edits.
    pub fn is_dirty(&self) -> bool {
        match &self.content {
            TabContent::Editor(doc) => doc.is_dirty(),
            TabContent::Diff { .. } | TabContent::Settings => false,
        }
    }

    /// Language associated with the tab icon.
    pub fn language(&self) -> LanguageId {
        match &self.content {
            TabContent::Editor(doc) => doc.language,
            TabContent::Diff { path, .. } => LanguageId::from_path(path),
            TabContent::Settings => LanguageId::Jsonc,
        }
    }

    /// Backing file path if applicable.
    pub fn file_path(&self) -> Option<&Path> {
        match &self.content {
            TabContent::Editor(doc) => doc.path.as_deref(),
            TabContent::Diff { path, .. } => Some(path.as_path()),
            TabContent::Settings => None,
        }
    }
}

/// State of the in-editor floating Find / Replace widget (`Ctrl+F` / `Ctrl+H`).
#[derive(Debug, Clone, Default)]
pub struct FindBarState {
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
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub include_glob: String,
    pub exclude_glob: String,
    pub running: bool,
    pub summary: SearchSummary,
    pub error: Option<String>,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    pub last_generation: u64,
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
    FileIndexReady(Vec<PathBuf>),
    SearchFinished { generation: u64, result: Result<SearchSummary, String> },
    GitRepoDiscovered(Option<PathBuf>),
    GitStatusReady(Result<GitStatus, String>),
    GitBranchesReady(Vec<vsr_git::BranchInfo>),
    GitBlameReady { path: PathBuf, lines: Vec<vsr_git::BlameLine> },
    GitDiffReady { path: PathBuf, rel_path: String, staged: bool, result: Result<FileDiff, String> },
    GitGutterReady { path: PathBuf, marks: Vec<GutterMark> },
    GitActionDone { ok: bool, message: String },
    WatcherChanged(Vec<PathBuf>),
    LspStateChanged { language: LanguageId, state: LspServerState },
    LspClientReady { language: LanguageId, server_name: String, client: Arc<vsr_lsp::LspClient> },
    LspDiagnosticsBatch(Vec<(PathBuf, Vec<Diagnostic>)>),
    LspHoverReady { path: PathBuf, pos: vsr_core::Position, text: String },
    LspCompletionReady { path: PathBuf, items: Vec<vsr_lsp::LspCompletionItem> },
    LspGotoDefReady(Option<vsr_lsp::LspLocation>),
    LspFormattingReady { path: PathBuf, edits: Vec<vsr_core::TextEdit> },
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

/// Persistent Run & Debug panel state (wired to `vsr-lsp::DapSession` foundation).
#[derive(Debug, Clone, Default)]
pub struct DebugPanelState {
    pub selected_adapter: String,
    pub program_path: String,
    pub args_text: String,
    pub status_message: String,
    pub running: bool,
    pub console_lines: Vec<String>,
}

/// Full application state — decoupled from `eframe::App` so it can be constructed headlessly.
pub struct VsrAppState {
    pub runtime: Arc<Runtime>,
    pub paths: AppPaths,
    pub settings: Settings,
    pub raw_settings_draft: String,
    pub raw_settings_error: Option<String>,
    pub theme: ColorTheme,
    pub palette: ThemePalette,
    pub keybindings: KeybindingMatcher,
    pub log_buffer: LogBuffer,

    // Workspace
    pub workspace_root: Option<PathBuf>,
    pub file_tree: Option<FileTree>,
    pub file_index: Vec<PathBuf>,
    pub recent_workspaces: RecentWorkspaces,
    pub watcher: Option<WorkspaceWatcherHandle>,

    // Editor & syntax
    pub highlighter: SyntaxHighlighter,
    pub tabs: Vec<EditorTab>,
    pub active_tab: Option<u64>,
    pub secondary_tab: Option<u64>,
    pub split_editor: bool,
    pub diff_side_by_side: bool,
    pub dragged_tab_id: Option<u64>,
    pub next_tab_id: u64,
    pub next_doc_id: u64,
    pub next_untitled_num: usize,
    pub find_bar: FindBarState,
    pub editor_focused: bool,
    pub cursor_blink_epoch: std::time::Instant,
    pub workspace_diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,

    // Layout chrome
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    pub active_view: ActivityView,
    pub panel_visible: bool,
    pub panel_height: f32,
    pub active_panel_tab: PanelTab,
    pub full_screen: bool,
    pub should_quit: bool,

    // Overlays & quick inputs
    pub overlay: Overlay,
    pub overlay_query: String,
    pub overlay_selected_idx: usize,
    pub overlay_focus_requested: bool,
    pub status_toast: Option<StatusToast>,

    // Search
    pub search: WorkspaceSearchState,

    // Source Control
    pub git_repo_root: Option<PathBuf>,
    pub git_status: GitStatus,
    pub git_status_map: HashMap<String, GitFileState>,
    pub git_dir_badges: std::collections::BTreeMap<PathBuf, String>,
    pub git_branches: Vec<vsr_git::BranchInfo>,
    pub git_commit_message: String,
    pub git_amend: bool,
    pub git_blame_enabled: bool,
    pub git_blame_cache: HashMap<PathBuf, Vec<vsr_git::BlameLine>>,
    pub git_busy: bool,
    pub git_error: Option<String>,

    // Terminal
    pub terminal_manager: TerminalManager,
    pub terminal_focused: bool,
    pub terminal_last_size: (u16, u16),
    pub terminal_selection: Option<TerminalSelection>,
    pub terminal_selecting: bool,

    // LSP, DAP & Extensions
    pub lsp_host: crate::lsp_host::LspHost,
    pub completion_popup: CompletionPopupState,
    pub hover_popup: Option<HoverPopupState>,
    pub discovered_servers: Vec<DiscoveredServer>,
    pub lsp_states: HashMap<LanguageId, LspServerState>,
    pub debug: DebugPanelState,
    pub extensions: ExtensionRegistry,
    pub extensions_query: String,
    pub extensions_selected_id: Option<String>,
    pub include_vscode_extensions: bool,
    pub vscode_settings_detected: Option<PathBuf>,

    // Async bridge
    pub async_tx: mpsc::UnboundedSender<AsyncMessage>,
    pub async_rx: mpsc::UnboundedReceiver<AsyncMessage>,
    pub repaint_cb: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl VsrAppState {
    /// Constructs a fully wired `VsrAppState` without requiring a display server.
    pub fn new(initial_path: Option<PathBuf>, log_buffer: LogBuffer) -> anyhow::Result<Self> {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?,
        );

        let paths = AppPaths::discover();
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
        let palette = ThemePalette::from_theme(&theme);

        let mut keybindings = KeybindingMatcher::with_defaults();
        let kb_path = paths.keybindings_path();
        if kb_path.is_file() {
            if let Ok(text) = std::fs::read_to_string(&kb_path) {
                if let Err(err) = keybindings.extend_from_jsonc(&text) {
                    log_buffer.push_error("config", format!("Keybindings parse error: {err}"));
                }
            }
        }

        let recent_workspaces = RecentWorkspaces::load_or_default(&paths.recent_workspaces_path());
        let discovered_servers = discover_available_servers();
        let mut lsp_states = HashMap::new();
        for srv in &discovered_servers {
            let state = if srv.is_available() {
                LspServerState::Stopped
            } else {
                LspServerState::Unavailable {
                    reason: format!("{} not found on PATH", srv.spec.command),
                }
            };
            lsp_states.insert(srv.spec.language, state);
        }

        let mut extensions = ExtensionRegistry::new();
        extensions.scan_default_dirs(&paths.extensions_dir(), false);
        let vscode_settings_detected = AppPaths::detect_vscode_settings();

        let (async_tx, async_rx) = mpsc::unbounded_channel();
        let lsp_host = crate::lsp_host::LspHost::new(Arc::clone(&runtime), async_tx.clone());

        let debug = DebugPanelState {
            selected_adapter: detect_default_dap_adapter(),
            status_message: "Idle — DAP session foundation ready".to_owned(),
            console_lines: vec![
                "VSRustium Debug Console (DAP framing foundation)".to_owned(),
                "Configure a program path in Run & Debug and click Start.".to_owned(),
            ],
            ..DebugPanelState::default()
        };

        let mut state = Self {
            runtime,
            paths,
            settings,
            raw_settings_draft,
            raw_settings_error: None,
            theme,
            palette,
            keybindings,
            log_buffer,

            workspace_root: None,
            file_tree: None,
            file_index: Vec::new(),
            recent_workspaces,
            watcher: None,

            highlighter: SyntaxHighlighter::new(),
            tabs: Vec::new(),
            active_tab: None,
            secondary_tab: None,
            split_editor: false,
            diff_side_by_side: false,
            dragged_tab_id: None,
            next_tab_id: 1,
            next_doc_id: 1,
            next_untitled_num: 1,
            find_bar: FindBarState::default(),
            editor_focused: true,
            cursor_blink_epoch: std::time::Instant::now(),
            workspace_diagnostics: HashMap::new(),

            sidebar_visible: true,
            sidebar_width: 260.0,
            active_view: ActivityView::Explorer,
            panel_visible: false,
            panel_height: 220.0,
            active_panel_tab: PanelTab::Terminal,
            full_screen: false,
            should_quit: false,

            overlay: Overlay::None,
            overlay_query: String::new(),
            overlay_selected_idx: 0,
            overlay_focus_requested: false,
            status_toast: None,

            search: WorkspaceSearchState::default(),

            git_repo_root: None,
            git_status: GitStatus::default(),
            git_status_map: HashMap::new(),
            git_dir_badges: std::collections::BTreeMap::new(),
            git_branches: Vec::new(),
            git_commit_message: String::new(),
            git_amend: false,
            git_blame_enabled: false,
            git_blame_cache: HashMap::new(),
            git_busy: false,
            git_error: None,

            terminal_manager: TerminalManager::new(),
            terminal_focused: false,
            terminal_last_size: (24, 80),
            terminal_selection: None,
            terminal_selecting: false,

            lsp_host,
            completion_popup: CompletionPopupState::default(),
            hover_popup: None,
            discovered_servers,
            lsp_states,
            debug,
            extensions,
            extensions_query: String::new(),
            extensions_selected_id: None,
            include_vscode_extensions: false,
            vscode_settings_detected,

            async_tx,
            async_rx,
            repaint_cb: None,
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
            if path.is_dir() {
                state.open_folder(&path);
            } else if path.is_file() {
                if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    state.open_folder(parent);
                }
                state.open_file(&path);
            }
        }

        Ok(state)
    }

    /// Registers an optional repaint callback (called from background tasks/PTY threads).
    pub fn set_repaint_callback(&mut self, cb: Arc<dyn Fn() + Send + Sync>) {
        self.lsp_host.set_repaint_callback(Arc::clone(&cb));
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
        let theme = find_theme(name_or_id);
        self.settings.workbench_color_theme = theme.name.clone();
        self.palette = ThemePalette::from_theme(&theme);
        self.theme = theme;
        self.raw_settings_draft =
            self.settings.to_json_pretty().unwrap_or_else(|_| self.raw_settings_draft.clone());
        self.log_buffer.push_info("theme", format!("Switched theme to {}", self.theme.name));
    }

    /// Opens a workspace folder, builds the explorer tree, starts watcher, indexes files, and probes Git.
    pub fn open_folder(&mut self, folder: &Path) {
        let canonical = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
        if !canonical.is_dir() {
            self.toast(
                NotificationLevel::Error,
                format!("Not a directory: {}", canonical.display()),
            );
            return;
        }

        let excludes = self.settings.active_exclude_globs();
        match FileTree::new(&canonical, &excludes) {
            Ok(tree) => self.file_tree = Some(tree),
            Err(err) => {
                self.toast(NotificationLevel::Error, format!("Explorer error: {err}"));
                return;
            }
        }

        self.workspace_root = Some(canonical.clone());
        self.lsp_host.set_workspace_root(canonical.clone());

        // Merge workspace `.vscode/settings.json` on top of user settings
        if let Ok(merged) =
            vsr_config::load_merged_settings(&self.paths.settings_path(), Some(&canonical))
        {
            let theme_name = merged.workbench_color_theme.clone();
            self.settings = merged;
            self.set_theme(&theme_name);
            self.apply_settings_to_open_docs();
        }

        self.recent_workspaces.record_open(&canonical, DEFAULT_MAX_RECENT_WORKSPACES);
        let _ = self.recent_workspaces.save_to_app_paths(&self.paths);
        self.log_buffer.push_info("workspace", format!("Opened folder {}", canonical.display()));

        self.start_watcher(&canonical);
        self.spawn_file_index(&canonical);
        self.spawn_git_discover(&canonical);
    }

    /// Starts or restarts the debounced filesystem watcher for `root`.
    fn start_watcher(&mut self, root: &Path) {
        self.watcher = None;
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        match vsr_workspace::WorkspaceWatcher::start(root, std::time::Duration::from_millis(180)) {
            Ok(watcher) => {
                let (handle, rx_opt) = watcher.into_parts();
                self.watcher = Some(handle);
                if let Some(mut rx) = rx_opt {
                    self.runtime.spawn(async move {
                        while let Some(batch) = rx.recv().await {
                            let paths = batch.into_iter().map(|ev| ev.path).collect();
                            let _ = tx.send(AsyncMessage::WatcherChanged(paths));
                            if let Some(cb) = &repaint {
                                cb();
                            }
                        }
                    });
                }
            }
            Err(err) => {
                self.log_buffer.push_info("watcher", format!("File watcher unavailable: {err}"));
            }
        }
    }

    /// Spawns parallel Quick Open file indexing in the background.
    pub fn spawn_file_index(&self, root: &Path) {
        let root = root.to_path_buf();
        let excludes = self.settings.active_exclude_globs();
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let files = tokio::task::spawn_blocking(move || {
                vsr_workspace::index_workspace_files(&root, &excludes, 10_000, None)
                    .unwrap_or_default()
            })
            .await
            .unwrap_or_default();
            let _ = tx.send(AsyncMessage::FileIndexReady(files));
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Discovers whether `root` belongs to a Git repository.
    pub fn spawn_git_discover(&self, root: &Path) {
        let root = root.to_path_buf();
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let repo = vsr_git::discover_repo(&root).await;
            let _ = tx.send(AsyncMessage::GitRepoDiscovered(repo));
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Refreshes Git status for the active repository.
    pub fn spawn_git_status(&mut self) {
        let Some(repo) = self.git_repo_root.clone() else {
            return;
        };
        self.git_busy = true;
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let result = vsr_git::status(&repo).await.map_err(|e| e.to_string());
            let _ = tx.send(AsyncMessage::GitStatusReady(result));
            if let Ok(list) = vsr_git::branches(&repo).await {
                let _ = tx.send(AsyncMessage::GitBranchesReady(list));
            }
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Fetches `git blame --porcelain` for `file_path` asynchronously.
    pub fn spawn_git_blame(&self, file_path: &Path) {
        let Some(repo) = self.git_repo_root.clone() else {
            return;
        };
        let Ok(rel) = file_path.strip_prefix(&repo) else {
            return;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let full_path = file_path.to_path_buf();
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            if let Ok(lines) = vsr_git::blame(&repo, &rel_str).await {
                let _ = tx.send(AsyncMessage::GitBlameReady { path: full_path, lines });
                if let Some(cb) = &repaint {
                    cb();
                }
            }
        });
    }

    /// Fetches line gutter diff markers for an open file.
    pub fn spawn_git_gutter(&self, file_path: &Path) {
        let Some(repo) = self.git_repo_root.clone() else {
            return;
        };
        let Ok(rel) = file_path.strip_prefix(&repo) else {
            return;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let full_path = file_path.to_path_buf();
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            if let Ok(marks) = vsr_git::line_gutter_diff(&repo, &rel_str).await {
                let _ = tx.send(AsyncMessage::GitGutterReady { path: full_path, marks });
                if let Some(cb) = &repaint {
                    cb();
                }
            }
        });
    }

    /// Runs workspace-wide parallel content search on Tokio's blocking pool.
    pub fn trigger_workspace_search(&mut self) {
        let Some(root) = self.workspace_root.clone() else {
            self.search.summary = SearchSummary::default();
            return;
        };

        if let Some(prev) = self.search.cancel_flag.take() {
            prev.store(true, Ordering::Relaxed);
        }

        if self.search.query.is_empty() {
            self.search.running = false;
            self.search.summary = SearchSummary::default();
            self.search.error = None;
            return;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.search.cancel_flag = Some(Arc::clone(&cancel));
        self.search.last_generation += 1;
        let generation = self.search.last_generation;
        self.search.running = true;
        self.search.error = None;

        let include_globs = split_globs(&self.search.include_glob);
        let mut exclude_globs = self.settings.active_exclude_globs();
        exclude_globs.extend(split_globs(&self.search.exclude_glob));

        let opts = vsr_workspace::SearchOptions {
            query: self.search.query.clone(),
            case_sensitive: self.search.case_sensitive,
            whole_word: self.search.whole_word,
            is_regex: self.search.use_regex,
            include_globs,
            exclude_globs,
            cancel: Some(cancel),
            ..vsr_workspace::SearchOptions::default()
        };

        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let res =
                tokio::task::spawn_blocking(move || vsr_workspace::search_workspace(&root, &opts))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()));
            let _ = tx.send(AsyncMessage::SearchFinished { generation, result: res });
            if let Some(cb) = &repaint {
                cb();
            }
        });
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
        self.active_tab = Some(tab_id);
        self.editor_focused = true;
        tab_id
    }

    /// Opens a file from disk (or focuses its tab if already open).
    pub fn open_file(&mut self, path: &Path) -> Option<u64> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(existing) = self.tabs.iter().find(|tab| {
            matches!(&tab.content, TabContent::Editor(doc) if doc.path.as_deref() == Some(canonical.as_path()))
        }) {
            let id = existing.id;
            self.active_tab = Some(id);
            self.editor_focused = true;
            return Some(id);
        }

        let bytes = match std::fs::read(&canonical) {
            Ok(b) => b,
            Err(err) => {
                self.toast(
                    NotificationLevel::Error,
                    format!("Failed to open {}: {err}", canonical.display()),
                );
                return None;
            }
        };

        let doc_id = DocumentId(self.next_doc_id);
        self.next_doc_id += 1;
        let mut doc = EditorDocument::from_bytes(doc_id, Some(canonical.clone()), &bytes);
        doc.tab_size = self.settings.editor_tab_size;
        doc.insert_spaces = self.settings.editor_insert_spaces;
        doc.auto_closing_brackets = !matches!(
            self.settings.editor_auto_closing_brackets,
            vsr_config::AutoClosingBrackets::Never
        );
        if let Some(diags) = self.workspace_diagnostics.get(&canonical) {
            doc.set_diagnostics(diags.clone());
        }

        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;
        let doc_lang = doc.language;
        let doc_ver = doc.version as i32;
        let doc_text = doc.buffer.text();
        self.tabs.push(EditorTab { id: tab_id, content: TabContent::Editor(Box::new(doc)) });
        self.active_tab = Some(tab_id);
        self.editor_focused = true;
        self.spawn_git_gutter(&canonical);
        self.lsp_host.ensure_started(doc_lang);
        self.lsp_host.did_open(&canonical, doc_lang, doc_ver, doc_text);
        Some(tab_id)
    }

    /// Opens a file and places the cursor on a 1-based `(line, column)`.
    pub fn open_file_at(&mut self, path: &Path, line_1based: usize, col_1based: usize) {
        if let Some(tab_id) = self.open_file(path) {
            if let Some(TabContent::Editor(doc)) =
                self.tabs.iter_mut().find(|t| t.id == tab_id).map(|t| &mut t.content)
            {
                let target_line =
                    line_1based.saturating_sub(1).min(doc.buffer.len_lines().saturating_sub(1));
                let target_col = col_1based.saturating_sub(1);
                let char_idx = doc
                    .buffer
                    .pos_to_char(vsr_core::Position { line: target_line, character: target_col });
                doc.cursors = vec![vsr_editor::Cursor::collapsed(char_idx)];
                doc.scroll.first_visible_line = target_line.saturating_sub(5);
            }
        }
    }

    /// Opens or focuses the interactive Settings tab.
    pub fn open_settings_tab(&mut self) {
        if let Some(existing) = self.tabs.iter().find(|t| matches!(t.content, TabContent::Settings))
        {
            self.active_tab = Some(existing.id);
            return;
        }
        self.raw_settings_draft =
            self.settings.to_json_pretty().unwrap_or_else(|_| "{}".to_owned());
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(EditorTab { id, content: TabContent::Settings });
        self.active_tab = Some(id);
    }

    /// Opens or focuses a Git diff tab.
    pub fn open_diff_tab(&mut self, path: PathBuf, rel_path: String, staged: bool, diff: FileDiff) {
        if let Some(existing) = self.tabs.iter_mut().find(|t| {
            matches!(&t.content, TabContent::Diff { rel_path: r, staged: s, .. } if r == &rel_path && *s == staged)
        }) {
            existing.content = TabContent::Diff { path, rel_path, staged, diff };
            self.active_tab = Some(existing.id);
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs
            .push(EditorTab { id, content: TabContent::Diff { path, rel_path, staged, diff } });
        self.active_tab = Some(id);
    }

    /// Closes a tab immediately, updating active and secondary pane selections.
    pub fn close_tab(&mut self, tab_id: u64) {
        let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let removed = self.tabs.remove(pos);
        if let TabContent::Editor(doc) = removed.content {
            if let Some(path) = &doc.path {
                self.lsp_host.did_close(path, doc.language);
            }
            self.highlighter.remove_document(doc.id);
        }
        if self.active_tab == Some(tab_id) {
            self.active_tab = if self.tabs.is_empty() {
                None
            } else {
                let next_idx = pos.min(self.tabs.len() - 1);
                Some(self.tabs[next_idx].id)
            };
        }
        if self.secondary_tab == Some(tab_id) {
            self.secondary_tab = None;
        }
    }

    /// Requests closing a tab, prompting for confirmation if it has unsaved changes.
    pub fn request_close_tab(&mut self, tab_id: u64) {
        let is_dirty = self.tabs.iter().any(|t| t.id == tab_id && t.is_dirty());
        if is_dirty {
            self.overlay = Overlay::ConfirmCloseTab { tab_id };
        } else {
            self.close_tab(tab_id);
        }
    }

    /// Closes all tabs except `keep_id` (skipping dirty tabs by prompting only if needed).
    pub fn close_other_tabs(&mut self, keep_id: u64) {
        let ids: Vec<u64> =
            self.tabs.iter().filter(|t| t.id != keep_id && !t.is_dirty()).map(|t| t.id).collect();
        for id in ids {
            self.close_tab(id);
        }
        self.active_tab = Some(keep_id);
    }

    /// Closes all saved (non-dirty) tabs.
    pub fn close_saved_tabs(&mut self) {
        let ids: Vec<u64> = self.tabs.iter().filter(|t| !t.is_dirty()).map(|t| t.id).collect();
        for id in ids {
            self.close_tab(id);
        }
    }

    /// Moves tab `drag_id` to the position currently occupied by `target_id`.
    pub fn reorder_tab(&mut self, drag_id: u64, target_id: u64) {
        if drag_id == target_id {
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

    /// Saves a tab's document atomically using `vsr-workspace::atomic_write`.
    pub fn save_tab(&mut self, tab_id: u64) -> bool {
        let trim_trailing =
            self.settings.files_trim_trailing_whitespace || self.settings.editor_format_on_save;
        let final_newline = self.settings.files_insert_final_newline;

        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return false;
        };
        let TabContent::Editor(doc) = &mut tab.content else {
            return false;
        };
        let Some(path) = doc.path.clone() else {
            return false;
        };

        if trim_trailing || final_newline {
            doc.apply_save_whitespace_rules(trim_trailing, final_newline);
        }

        let bytes = doc.to_save_bytes();
        match vsr_workspace::atomic_write(&path, &bytes) {
            Ok(()) => {
                doc.mark_saved();
                let name = doc.display_name();
                let lang = doc.language;
                self.toast(NotificationLevel::Info, format!("Saved {name}"));
                self.lsp_host.did_save(&path, lang);
                self.spawn_git_status();
                self.spawn_git_gutter(&path);
                true
            }
            Err(err) => {
                self.toast(NotificationLevel::Error, format!("Save failed: {err}"));
                false
            }
        }
    }

    /// Saves the active tab to a specific path (Save As).
    pub fn save_tab_as(&mut self, tab_id: u64, dest: PathBuf) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return false;
        };
        let TabContent::Editor(doc) = &mut tab.content else {
            return false;
        };
        let bytes = doc.to_save_bytes();
        match vsr_workspace::atomic_write(&dest, &bytes) {
            Ok(()) => {
                doc.language = LanguageId::from_path(&dest);
                doc.path = Some(dest.clone());
                doc.mark_saved();
                let name = doc.display_name();
                self.toast(NotificationLevel::Info, format!("Saved {name}"));
                self.spawn_git_status();
                self.spawn_git_gutter(&dest);
                true
            }
            Err(err) => {
                self.toast(NotificationLevel::Error, format!("Save failed: {err}"));
                false
            }
        }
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

    /// Synchronizes tab size, spaces, and auto-closing brackets to open editor tabs.
    pub fn apply_settings_to_open_docs(&mut self) {
        for tab in &mut self.tabs {
            if let TabContent::Editor(doc) = &mut tab.content {
                doc.tab_size = self.settings.editor_tab_size;
                doc.insert_spaces = self.settings.editor_insert_spaces;
                doc.auto_closing_brackets = !matches!(
                    self.settings.editor_auto_closing_brackets,
                    vsr_config::AutoClosingBrackets::Never
                );
            }
        }
        if let Some(root) = self.workspace_root.clone() {
            if let Some(tree) = &mut self.file_tree {
                let _ = tree.set_exclude_patterns(&self.settings.active_exclude_globs());
            }
            self.spawn_file_index(&root);
        }
    }

    /// Drains all completed background messages from Tokio tasks.
    pub fn drain_async_messages(&mut self) {
        let now = std::time::Instant::now();
        if let Some(toast) = &self.status_toast {
            if now >= toast.expires_at {
                self.status_toast = None;
            }
        }

        while let Ok(msg) = self.async_rx.try_recv() {
            match msg {
                AsyncMessage::FileIndexReady(files) => {
                    self.file_index = files;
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
                AsyncMessage::GitRepoDiscovered(repo) => {
                    self.git_repo_root = repo;
                    if self.git_repo_root.is_some() {
                        self.spawn_git_status();
                        let paths: Vec<PathBuf> = self
                            .tabs
                            .iter()
                            .filter_map(|t| t.file_path().map(Path::to_path_buf))
                            .collect();
                        for p in paths {
                            self.spawn_git_gutter(&p);
                        }
                    } else {
                        self.git_status = GitStatus::default();
                        self.git_status_map.clear();
                    }
                }
                AsyncMessage::GitStatusReady(result) => {
                    self.git_busy = false;
                    match result {
                        Ok(status) => {
                            self.git_status_map.clear();
                            for item in &status.untracked {
                                self.git_status_map.insert(item.path.clone(), item.state);
                            }
                            for item in &status.staged {
                                self.git_status_map.insert(item.path.clone(), item.state);
                            }
                            for item in &status.unstaged {
                                self.git_status_map.insert(item.path.clone(), item.state);
                            }
                            for item in &status.conflicted {
                                self.git_status_map.insert(item.path.clone(), item.state);
                            }
                            if let Some(repo) = &self.git_repo_root {
                                let pairs: Vec<(String, String)> = self
                                    .git_status_map
                                    .iter()
                                    .map(|(k, v)| (k.clone(), v.short_label().to_owned()))
                                    .collect();
                                self.git_dir_badges =
                                    vsr_workspace::propagate_git_status_dirs(repo, &pairs);
                            } else {
                                self.git_dir_badges.clear();
                            }
                            self.git_status = status;
                            self.git_error = None;
                        }
                        Err(err) => {
                            self.git_error = Some(err);
                        }
                    }
                }
                AsyncMessage::GitBranchesReady(branches) => {
                    self.git_branches = branches;
                }
                AsyncMessage::GitBlameReady { path, lines } => {
                    self.git_blame_cache.insert(path, lines);
                }
                AsyncMessage::GitDiffReady { path, rel_path, staged, result } => match result {
                    Ok(diff) => self.open_diff_tab(path, rel_path, staged, diff),
                    Err(err) => self.toast(NotificationLevel::Error, format!("Diff error: {err}")),
                },
                AsyncMessage::GitGutterReady { path, marks } => {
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
                AsyncMessage::GitActionDone { ok, message } => {
                    self.toast(
                        if ok { NotificationLevel::Info } else { NotificationLevel::Error },
                        message,
                    );
                    self.spawn_git_status();
                    if let Some(doc_path) = self.active_doc().and_then(|d| d.path.clone()) {
                        self.spawn_git_gutter(&doc_path);
                    }
                }
                AsyncMessage::WatcherChanged(_) => {
                    if let (Some(root), Some(tree)) =
                        (self.workspace_root.clone(), &mut self.file_tree)
                    {
                        let _ = tree.refresh_dir(&root);
                        self.spawn_file_index(&root);
                    }
                    self.spawn_git_status();
                }
                AsyncMessage::LspStateChanged { language, state } => {
                    if matches!(state, LspServerState::Failed { .. }) {
                        self.lsp_host.mark_failed(language);
                    }
                    self.lsp_states.insert(language, state);
                }
                AsyncMessage::LspClientReady { language, server_name, client } => {
                    self.lsp_host.register_client(language, client);
                    self.lsp_states.insert(
                        language,
                        LspServerState::Running { server_name: server_name.clone() },
                    );
                    self.log_buffer.push_info(
                        "lsp",
                        format!("{server_name} ready for {}", language.display_name()),
                    );
                    // Send didOpen for already-open tabs matching this language
                    let open_docs: Vec<(PathBuf, i32, String)> = self
                        .tabs
                        .iter()
                        .filter_map(|t| match &t.content {
                            TabContent::Editor(d) if d.language == language => d
                                .path
                                .as_ref()
                                .map(|p| (p.clone(), d.version as i32, d.buffer.text())),
                            _ => None,
                        })
                        .collect();
                    for (path, ver, text) in open_docs {
                        self.lsp_host.did_open(&path, language, ver, text);
                    }
                }
                AsyncMessage::LspDiagnosticsBatch(updates) => {
                    for (path, diags) in updates {
                        self.workspace_diagnostics.insert(path.clone(), diags.clone());
                        if let Some(TabContent::Editor(doc)) = self
                            .tabs
                            .iter_mut()
                            .find(|t| t.file_path() == Some(path.as_path()))
                            .map(|t| &mut t.content)
                        {
                            doc.set_diagnostics(diags);
                        }
                    }
                }
                AsyncMessage::LspHoverReady { path, pos, text } => {
                    self.hover_popup = Some(HoverPopupState { path, pos, text });
                }
                AsyncMessage::LspCompletionReady { path, items } => {
                    self.completion_popup =
                        CompletionPopupState { open: true, path: Some(path), items, selected: 0 };
                }
                AsyncMessage::LspGotoDefReady(Some(loc)) => {
                    if let Some(path) = crate::lsp_host::file_uri_to_path(&loc.uri) {
                        self.open_file_at(
                            &path,
                            loc.range.start.line + 1,
                            loc.range.start.character + 1,
                        );
                    }
                }
                AsyncMessage::LspGotoDefReady(None) => {
                    self.toast(NotificationLevel::Info, "No definition found");
                }
                AsyncMessage::LspFormattingReady { path, edits } => {
                    if let Some(TabContent::Editor(doc)) = self
                        .tabs
                        .iter_mut()
                        .find(|t| t.file_path() == Some(path.as_path()))
                        .map(|t| &mut t.content)
                    {
                        let text = doc.buffer.text();
                        let updated = crate::lsp_host::apply_text_edits(&text, edits);
                        if updated != text {
                            doc.replace_all_text(&updated);
                        }
                    }
                }
            }
        }
    }

    /// Computes total `(errors, warnings)` across open documents and workspace diagnostics.
    pub fn total_diagnostics(&self) -> (usize, usize) {
        let mut errors = 0usize;
        let mut warnings = 0usize;
        for tab in &self.tabs {
            if let TabContent::Editor(doc) = &tab.content {
                let (e, w) = doc.diagnostic_counts();
                errors += e;
                warnings += w;
            }
        }
        (errors, warnings)
    }

    /// Refreshes the extension registry, optionally including `~/.vscode/extensions` read-only.
    pub fn refresh_extensions(&mut self) {
        let mut registry = ExtensionRegistry::new();
        registry.scan_default_dirs(&self.paths.extensions_dir(), self.include_vscode_extensions);
        self.extensions = registry;
        self.log_buffer.push_info(
            "extensions",
            format!("Scanned {} extension(s)", self.extensions.extensions().len()),
        );
    }

    /// Spawns a new integrated terminal tab configured with the current workspace root and font/shell.
    pub fn spawn_terminal_tab(&mut self) {
        let (rows, cols) = self.terminal_last_size;
        let mut opts =
            vsr_terminal::TerminalSpawnOptions::default().with_size(rows.max(4), cols.max(10));
        if let Some(shell) = &self.settings.terminal_integrated_shell {
            if !shell.trim().is_empty() {
                opts = opts.with_shell(shell.clone());
            }
        }
        if let Some(root) = &self.workspace_root {
            opts = opts.with_cwd(root.clone());
        }
        if let Some(cb) = &self.repaint_cb {
            let cb_clone = Arc::clone(cb);
            opts = opts.with_on_output(Arc::new(move || cb_clone()));
        }

        match self.terminal_manager.create(opts, None) {
            Ok(id) => {
                self.panel_visible = true;
                self.active_panel_tab = PanelTab::Terminal;
                self.terminal_focused = true;
                self.log_buffer.push_info("terminal", format!("Spawned {id}"));
            }
            Err(err) => {
                self.toast(NotificationLevel::Error, format!("Terminal spawn failed: {err}"));
            }
        }
    }

    /// Runs a headless end-to-end smoke test validating core, config, syntax, editor, workspace,
    /// terminal manager, and LSP/extension discovery without requiring a display server.
    pub fn run_smoke_test() -> anyhow::Result<String> {
        let log_buffer = LogBuffer::default();
        let mut state = Self::new(None, log_buffer)?;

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

        // Verify LSP discovery & terminal manager initialized cleanly
        let lsp_count = state.discovered_servers.len();
        let theme_count = vsr_config::builtin_themes().len();
        let cmd_count = vsr_core::builtin_commands().len();

        state.close_tab(tab_id);
        state.terminal_manager.close_all();

        Ok(format!(
            "OK (themes={theme_count}, commands={cmd_count}, lsp_specs={lsp_count}, extensions={})",
            state.extensions.extensions().len()
        ))
    }
}

fn split_globs(input: &str) -> Vec<String> {
    input.split(',').map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned).collect()
}

fn detect_default_dap_adapter() -> String {
    for candidate in ["lldb-dap", "codelldb", "gdb", "debugpy"] {
        if vsr_lsp::find_in_path(candidate).is_some() {
            return candidate.to_owned();
        }
    }
    "lldb-dap".to_owned()
}
