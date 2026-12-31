use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt;

/// Strongly-typed identifier matching VS Code command IDs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommandId(pub Cow<'static, str>);

impl CommandId {
    /// Creates a `CommandId` from a static string literal.
    #[must_use]
    pub const fn from_static(id: &'static str) -> Self {
        Self(Cow::Borrowed(id))
    }

    /// Creates a `CommandId` from an owned `String`.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(Cow::Owned(id.into()))
    }

    /// Returns the raw command string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommandId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&'static str> for CommandId {
    fn from(value: &'static str) -> Self {
        Self::from_static(value)
    }
}

impl From<String> for CommandId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

/// Metadata describing a built-in command in the Command Palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDescriptor {
    pub id: CommandId,
    pub title: &'static str,
    pub category: Option<&'static str>,
    pub keybinding_hint: Option<&'static str>,
}

impl CommandDescriptor {
    /// Returns the formatted display label (`"Category: Title"` or `"Title"`).
    #[must_use]
    pub fn label(&self) -> String {
        match self.category {
            Some(cat) => format!("{cat}: {}", self.title),
            None => self.title.to_owned(),
        }
    }
}

macro_rules! cmd {
    ($id:expr, $title:expr, $category:expr, $key:expr) => {
        CommandDescriptor {
            id: CommandId::from_static($id),
            title: $title,
            category: $category,
            keybinding_hint: $key,
        }
    };
}

/// Linux desktops often reserve Ctrl+Alt+Arrow. Keep the menu, palette
/// and keyboard matcher in sync when switching the two pairs of defaults.
pub mod selection_keys {
    pub const EXPAND: &str =
        if cfg!(target_os = "macos") { "Ctrl+Cmd+Shift+Right" } else { "Shift+Alt+Right" };
    pub const SHRINK: &str =
        if cfg!(target_os = "macos") { "Ctrl+Cmd+Shift+Left" } else { "Shift+Alt+Left" };
    pub const ABOVE: &str = if cfg!(target_os = "linux") {
        "Shift+Alt+Up"
    } else if cfg!(target_os = "macos") {
        "Cmd+Alt+Up"
    } else {
        "Ctrl+Alt+Up"
    };
    pub const BELOW: &str = if cfg!(target_os = "linux") {
        "Shift+Alt+Down"
    } else if cfg!(target_os = "macos") {
        "Cmd+Alt+Down"
    } else {
        "Ctrl+Alt+Down"
    };
    pub const COPY_UP: &str =
        if cfg!(target_os = "linux") { "Ctrl+Shift+Alt+Up" } else { "Shift+Alt+Up" };
    pub const COPY_DOWN: &str =
        if cfg!(target_os = "linux") { "Ctrl+Shift+Alt+Down" } else { "Shift+Alt+Down" };
    pub const ENDS: &str = "Shift+Alt+I";
    pub const ALL: &str = if cfg!(target_os = "macos") { "Cmd+Shift+L" } else { "Ctrl+Shift+L" };
    pub const CHANGE_ALL: &str = if cfg!(target_os = "macos") { "Cmd+F2" } else { "Ctrl+F2" };
    pub const FIND_IN_SELECTION: &str =
        if cfg!(target_os = "macos") { "Cmd+Alt+L" } else { "Alt+L" };
}

pub mod navigation_keys {
    pub const IMPLEMENTATION: &str = if cfg!(target_os = "macos") { "Cmd+F12" } else { "Ctrl+F12" };
    pub const PEEK_IMPLEMENTATION: &str =
        if cfg!(target_os = "macos") { "Cmd+Shift+F12" } else { "Ctrl+Shift+F12" };
}

/// Terminal actions shared by the palette, keyboard matcher and Terminal menu.
pub mod terminal {
    pub const SPLIT: &str = "workbench.action.terminal.split";
    pub const UNSPLIT: &str = "workbench.action.terminal.unsplit";
    pub const SWITCH: &str = "workbench.action.terminal.switchTerminal";
    pub const KILL: &str = "workbench.action.terminal.kill";
    pub const NEXT_PANE: &str = "workbench.action.terminal.focusNextPane";
    pub const PREVIOUS_PANE: &str = "workbench.action.terminal.focusPreviousPane";

    pub const SPLIT_KEY: &str = "Ctrl+Shift+5";
    pub const NEXT_KEY: &str =
        if cfg!(target_os = "macos") { "Cmd+Alt+Right" } else { "Alt+Right" };
    pub const PREVIOUS_KEY: &str =
        if cfg!(target_os = "macos") { "Cmd+Alt+Left" } else { "Alt+Left" };
}

/// Layout actions shared by the palette, keyboard matcher and View menu.
pub mod editor_groups {
    pub const RESET: &str = "workbench.action.evenEditorWidths";
    pub const EXPAND: &str = "workbench.action.minimizeOtherEditors";
    pub const TOGGLE_SIZES: &str = "workbench.action.toggleEditorWidths";
    pub const MAXIMIZE: &str = "workbench.action.toggleMaximizeEditorGroup";
    pub const LEFT: &str = "workbench.action.moveActiveEditorGroupLeft";
    pub const RIGHT: &str = "workbench.action.moveActiveEditorGroupRight";
    pub const UP: &str = "workbench.action.moveActiveEditorGroupUp";
    pub const DOWN: &str = "workbench.action.moveActiveEditorGroupDown";

    #[must_use]
    pub fn is_move(id: &str) -> bool {
        matches!(id, LEFT | RIGHT | UP | DOWN)
    }

    #[must_use]
    pub fn has_chord(id: &str) -> bool {
        matches!(id, RESET | MAXIMIZE) || is_move(id)
    }
}

/// Returns the built-in VS Code-compatible command registry.
#[must_use]
pub fn builtin_commands() -> Vec<CommandDescriptor> {
    use editor_groups as group;
    vec![
        // File operations
        cmd!("workbench.action.openWorkspace", "Open Workspace from File...", Some("File"), None),
        cmd!("workbench.action.addRootFolder", "Add Folder to Workspace...", Some("File"), None),
        cmd!("workbench.action.saveWorkspace", "Save Workspace", Some("File"), None),
        cmd!("workbench.action.saveWorkspaceAs", "Save Workspace As...", Some("File"), None),
        cmd!(
            "workbench.action.files.newUntitledFile",
            "New Untitled Text File",
            Some("File"),
            Some("Ctrl+N")
        ),
        cmd!("workbench.action.files.openFile", "Open File...", Some("File"), Some("Ctrl+O")),
        cmd!(
            "workbench.action.files.openFolder",
            "Open Folder...",
            Some("File"),
            Some("Ctrl+K Ctrl+O")
        ),
        cmd!("workbench.action.files.save", "Save", Some("File"), Some("Ctrl+S")),
        cmd!("workbench.action.files.saveAs", "Save As...", Some("File"), Some("Ctrl+Shift+S")),
        cmd!("workbench.action.files.saveAll", "Save All", Some("File"), Some("Ctrl+K S")),
        cmd!(
            "workbench.files.action.compareWithSaved",
            "Compare Active File with Saved",
            Some("File"),
            None
        ),
        cmd!("workbench.action.pinEditor", "Pin Editor", Some("View"), None),
        cmd!("workbench.action.unpinEditor", "Unpin Editor", Some("View"), None),
        cmd!("workbench.action.closeActiveEditor", "Close Editor", Some("View"), Some("Ctrl+W")),
        cmd!(
            "workbench.action.closeAllEditors",
            "Close All Editors",
            Some("View"),
            Some("Ctrl+K Ctrl+W")
        ),
        cmd!("workbench.action.closeOtherEditors", "Close Other Editors", Some("View"), None),
        cmd!(
            "workbench.action.closeSavedEditors",
            "Close Saved Editors",
            Some("View"),
            Some("Ctrl+K U")
        ),
        // Command Palette & Quick Open
        cmd!(
            "workbench.action.showCommands",
            "Show All Commands",
            Some("View"),
            Some("Ctrl+Shift+P")
        ),
        cmd!("workbench.action.showWelcomePage", "Welcome", Some("Help"), None),
        cmd!("update.checkForUpdate", "Check for Updates...", Some("Help"), None),
        cmd!("workbench.action.openRecent", "Open Recent...", Some("File"), Some("Ctrl+R")),
        cmd!(
            "workbench.action.reopenClosedEditor",
            "Reopen Closed Editor",
            Some("File"),
            Some("Ctrl+Shift+T")
        ),
        cmd!(
            "workbench.action.quickOpenPreviousRecentlyUsedEditor",
            "Open Previous Recently Used Editor",
            Some("Go"),
            Some("Ctrl+Tab")
        ),
        cmd!(
            "workbench.action.quickOpenLeastRecentlyUsedEditor",
            "Open Least Recently Used Editor",
            Some("Go"),
            Some("Ctrl+Shift+Tab")
        ),
        cmd!("workbench.action.navigateBack", "Go Back", Some("Go"), Some("Alt+Left")),
        cmd!("workbench.action.navigateForward", "Go Forward", Some("Go"), Some("Alt+Right")),
        cmd!("workbench.action.quickOpen", "Go to File...", Some("Go"), Some("Ctrl+P")),
        cmd!(
            "workbench.action.quickOpenInWorkspaceFolder",
            "Quick Open in Workspace Folder...",
            Some("Go"),
            None
        ),
        cmd!(
            "breadcrumbs.focusAndSelect",
            "Focus and Select Breadcrumbs",
            Some("Go"),
            Some("Ctrl+Shift+.")
        ),
        cmd!("workbench.action.gotoLine", "Go to Line/Column...", Some("Go"), Some("Ctrl+G")),
        cmd!("editor.action.jumpToBracket", "Go to Bracket", Some("Go"), Some("Ctrl+Shift+\\")),
        cmd!("editor.fold", "Fold", Some("View"), Some("Ctrl+Shift+[")),
        cmd!("editor.unfold", "Unfold", Some("View"), Some("Ctrl+Shift+]")),
        cmd!("editor.foldRecursively", "Fold Recursively", Some("View"), Some("Ctrl+K Ctrl+[")),
        cmd!("editor.unfoldRecursively", "Unfold Recursively", Some("View"), Some("Ctrl+K Ctrl+]")),
        cmd!("editor.foldLevel1", "Fold Level 1", Some("View"), Some("Ctrl+K Ctrl+1")),
        cmd!("editor.foldLevel2", "Fold Level 2", Some("View"), Some("Ctrl+K Ctrl+2")),
        cmd!("editor.foldLevel3", "Fold Level 3", Some("View"), Some("Ctrl+K Ctrl+3")),
        cmd!("editor.foldLevel4", "Fold Level 4", Some("View"), Some("Ctrl+K Ctrl+4")),
        cmd!("editor.foldLevel5", "Fold Level 5", Some("View"), Some("Ctrl+K Ctrl+5")),
        cmd!("editor.foldLevel6", "Fold Level 6", Some("View"), Some("Ctrl+K Ctrl+6")),
        cmd!("editor.foldLevel7", "Fold Level 7", Some("View"), Some("Ctrl+K Ctrl+7")),
        cmd!("editor.foldAll", "Fold All", Some("View"), Some("Ctrl+K Ctrl+0")),
        cmd!("editor.unfoldAll", "Unfold All", Some("View"), Some("Ctrl+K Ctrl+J")),
        cmd!(
            "workbench.action.gotoSymbol",
            "Go to Symbol in Editor...",
            Some("Go"),
            Some("Ctrl+Shift+O")
        ),
        cmd!(
            "workbench.action.showAllSymbols",
            "Go to Symbol in Workspace...",
            Some("Go"),
            Some("Ctrl+T")
        ),
        // Layout & Views
        cmd!(
            "workbench.action.toggleSidebarVisibility",
            "Toggle Primary Side Bar Visibility",
            Some("View"),
            Some("Ctrl+B")
        ),
        cmd!(
            "workbench.action.togglePanel",
            "Toggle Panel Visibility",
            Some("View"),
            Some("Ctrl+J")
        ),
        cmd!(
            "workbench.action.terminal.toggleTerminal",
            "Toggle Terminal",
            Some("View"),
            Some("Ctrl+`")
        ),
        cmd!(
            "workbench.action.terminal.new",
            "Create New Terminal",
            Some("Terminal"),
            Some("Ctrl+Shift+`")
        ),
        cmd!(
            "workbench.action.terminal.focusFind",
            "Find",
            Some("Terminal"),
            Some(if cfg!(target_os = "macos") { "Cmd+F" } else { "Ctrl+F" })
        ),
        cmd!("workbench.action.terminal.focusNext", "Focus Next Terminal", Some("Terminal"), None),
        cmd!(
            "workbench.action.terminal.focusPrevious",
            "Focus Previous Terminal",
            Some("Terminal"),
            None
        ),
        cmd!("workbench.action.terminal.rename", "Rename…", Some("Terminal"), None),
        cmd!(terminal::SPLIT, "Split Terminal", Some("Terminal"), Some(terminal::SPLIT_KEY)),
        cmd!(terminal::UNSPLIT, "Unsplit Terminal", Some("Terminal"), None),
        cmd!(terminal::SWITCH, "Switch Terminal…", Some("Terminal"), None),
        cmd!(terminal::KILL, "Kill Active Terminal", Some("Terminal"), None),
        cmd!(
            terminal::NEXT_PANE,
            "Focus Next Terminal in Terminal Group",
            Some("Terminal"),
            Some(terminal::NEXT_KEY)
        ),
        cmd!(
            terminal::PREVIOUS_PANE,
            "Focus Previous Terminal in Terminal Group",
            Some("Terminal"),
            Some(terminal::PREVIOUS_KEY)
        ),
        cmd!("workbench.action.toggleFullScreen", "Toggle Full Screen", Some("View"), Some("F11")),
        cmd!(
            "workbench.action.toggleZenMode",
            "Toggle Zen Mode",
            Some("View"),
            Some(if cfg!(target_os = "macos") { "Cmd+K Z" } else { "Ctrl+K Z" })
        ),
        cmd!("workbench.action.splitEditor", "Split Editor", Some("View"), Some("Ctrl+\\")),
        cmd!("workbench.action.splitEditorRight", "Split Editor Right", Some("View"), None),
        cmd!("workbench.action.splitEditorDown", "Split Editor Down", Some("View"), None),
        cmd!(
            "workbench.action.toggleEditorGroupLayout",
            "Toggle Editor Group Layout",
            Some("View"),
            Some(if cfg!(target_os = "macos") { "Cmd+Alt+0" } else { "Shift+Alt+0" })
        ),
        cmd!(group::RESET, "Reset Editor Group Sizes", Some("View"), Some("Ctrl+K =")),
        cmd!(group::EXPAND, "Expand Editor Group", Some("View"), None),
        cmd!(group::TOGGLE_SIZES, "Toggle Editor Group Sizes", Some("View"), None),
        cmd!(group::MAXIMIZE, "Toggle Maximize Editor Group", Some("View"), Some("Ctrl+K Ctrl+M")),
        cmd!(group::LEFT, "Move Editor Group Left", Some("View"), Some("Ctrl+K Left")),
        cmd!(group::RIGHT, "Move Editor Group Right", Some("View"), Some("Ctrl+K Right")),
        cmd!(group::UP, "Move Editor Group Up", Some("View"), Some("Ctrl+K Up")),
        cmd!(group::DOWN, "Move Editor Group Down", Some("View"), Some("Ctrl+K Down")),
        cmd!(
            "workbench.action.focusFirstEditorGroup",
            "Focus First Editor Group",
            Some("View"),
            Some("Ctrl+1")
        ),
        cmd!(
            "workbench.action.focusSecondEditorGroup",
            "Focus Second Editor Group",
            Some("View"),
            Some("Ctrl+2")
        ),
        cmd!("workbench.action.joinAllGroups", "Join All Editor Groups", Some("View"), None),
        cmd!("workbench.action.zoomIn", "Zoom In", Some("View"), Some("Ctrl+=")),
        cmd!("workbench.action.zoomOut", "Zoom Out", Some("View"), Some("Ctrl+-")),
        cmd!("workbench.action.zoomReset", "Reset Zoom", Some("View"), Some("Ctrl+0")),
        // Activity Bar Views
        cmd!("workbench.view.explorer", "Show Explorer", Some("View"), Some("Ctrl+Shift+E")),
        cmd!(
            "workbench.files.action.focusFilesExplorer",
            "Focus on Files Explorer",
            Some("Explorer"),
            None
        ),
        cmd!("renameFile", "Rename File or Folder…", Some("Explorer"), Some("F2")),
        cmd!("workbench.view.search", "Show Search", Some("View"), Some("Ctrl+Shift+F")),
        cmd!("workbench.action.findInFiles", "Find in Files", Some("Search"), None),
        cmd!("filesExplorer.findInFolder", "Find in Folder…", Some("Search"), None),
        cmd!(
            "workbench.action.replaceInFiles",
            "Replace in Files",
            Some("Search"),
            Some("Ctrl+Shift+H")
        ),
        cmd!("workbench.view.scm", "Show Source Control", Some("View"), Some("Ctrl+Shift+G")),
        cmd!("workbench.view.debug", "Show Run and Debug", Some("View"), Some("Ctrl+Shift+D")),
        cmd!("workbench.view.extensions", "Show Extensions", Some("View"), Some("Ctrl+Shift+X")),
        cmd!(
            "workbench.actions.view.problems",
            "Show Problems",
            Some("View"),
            Some("Ctrl+Shift+M")
        ),
        cmd!("editor.action.marker.nextInFiles", "Go to Next Problem in Files", None, Some("F8")),
        cmd!(
            "editor.action.marker.prevInFiles",
            "Go to Previous Problem in Files",
            None,
            Some("Shift+F8")
        ),
        cmd!("editor.action.marker.next", "Go to Next Problem", None, Some("Alt+F8")),
        cmd!("editor.action.marker.prev", "Go to Previous Problem", None, Some("Shift+Alt+F8")),
        // Preferences & Themes
        cmd!(
            "workbench.profiles.actions.manageProfiles",
            "Profiles: Manage Profiles...",
            Some("Preferences"),
            None
        ),
        cmd!(
            "workbench.action.openSettings",
            "Open Settings (UI)",
            Some("Preferences"),
            Some("Ctrl+,")
        ),
        cmd!(
            "workbench.action.openSettingsJson",
            "Open User Settings (JSON)",
            Some("Preferences"),
            None
        ),
        cmd!(
            "workbench.action.openGlobalKeybindings",
            "Open Keyboard Shortcuts",
            Some("Preferences"),
            Some("Ctrl+K Ctrl+S")
        ),
        cmd!(
            "workbench.action.openGlobalKeybindingsFile",
            "Open Keyboard Shortcuts (JSON)",
            Some("Preferences"),
            None
        ),
        cmd!("workbench.action.selectIconTheme", "File Icon Theme", Some("Preferences"), None),
        cmd!(
            "workbench.action.selectTheme",
            "Color Theme",
            Some("Preferences"),
            Some("Ctrl+K Ctrl+T")
        ),
        cmd!(
            "workbench.action.importColorTheme",
            "Import Color Theme...",
            Some("Preferences"),
            None
        ),
        // Editor Actions
        cmd!("editor.action.formatDocument", "Format Document", None, Some("Shift+Alt+F")),
        cmd!("editor.action.commentLine", "Toggle Line Comment", None, Some("Ctrl+/")),
        cmd!("editor.action.addCommentLine", "Add Line Comment", None, Some("Ctrl+K Ctrl+C")),
        cmd!("editor.action.removeCommentLine", "Remove Line Comment", None, Some("Ctrl+K Ctrl+U")),
        cmd!("editor.action.blockComment", "Toggle Block Comment", None, Some("Ctrl+Shift+A")),
        cmd!("editor.action.deleteLines", "Delete Line", None, Some("Ctrl+Shift+K")),
        cmd!("editor.action.insertLineAfter", "Insert Line Below", None, Some("Ctrl+Enter")),
        cmd!("editor.action.insertLineBefore", "Insert Line Above", None, Some("Ctrl+Shift+Enter")),
        cmd!("editor.action.joinLines", "Join Lines", None, None),
        cmd!("editor.action.sortLinesAscending", "Sort Lines Ascending", None, None),
        cmd!("editor.action.sortLinesDescending", "Sort Lines Descending", None, None),
        cmd!("editor.action.removeDuplicateLines", "Delete Duplicate Lines", None, None),
        cmd!("editor.action.selectToBracket", "Select to Bracket", Some("Selection"), None),
        cmd!(
            "editor.action.smartSelect.expand",
            "Expand Selection",
            Some("Selection"),
            Some(selection_keys::EXPAND)
        ),
        cmd!(
            "editor.action.smartSelect.shrink",
            "Shrink Selection",
            Some("Selection"),
            Some(selection_keys::SHRINK)
        ),
        cmd!(
            "editor.action.selectLine",
            "Expand Line Selection",
            Some("Selection"),
            Some("Ctrl+L")
        ),
        cmd!(
            "editor.action.addSelectionToNextFindMatch",
            "Add Selection To Next Find Match",
            Some("Selection"),
            Some("Ctrl+D")
        ),
        cmd!(
            "editor.action.selectHighlights",
            "Select All Occurrences of Find Match",
            Some("Selection"),
            Some(selection_keys::ALL)
        ),
        cmd!(
            "editor.action.changeAll",
            "Change All Occurrences",
            Some("Selection"),
            Some(selection_keys::CHANGE_ALL)
        ),
        cmd!("editor.action.transformToUppercase", "Transform to Uppercase", None, None),
        cmd!("editor.action.transformToLowercase", "Transform to Lowercase", None, None),
        cmd!("editor.action.triggerSuggest", "Trigger Suggest", None, Some("Ctrl+Space")),
        cmd!(
            "editor.action.triggerSignatureHelp",
            "Trigger Parameter Hints",
            None,
            Some("Ctrl+Shift+Space")
        ),
        cmd!("editor.action.quickFix", "Quick Fix...", None, Some("Ctrl+.")),
        cmd!("editor.action.showCodeLenses", "Show Code Lenses", Some("Go"), None),
        cmd!("editor.action.findReferences", "Go to References", Some("Go"), Some("Shift+F12")),
        cmd!("editor.action.rename", "Rename Symbol", None, Some("F2")),
        cmd!("actions.find", "Find", None, Some("Ctrl+F")),
        cmd!(
            "toggleFindInSelection",
            "Toggle Find in Selection",
            None,
            Some(selection_keys::FIND_IN_SELECTION)
        ),
        cmd!("editor.action.startFindReplaceAction", "Replace", None, Some("Ctrl+H")),
        cmd!("undo", "Undo", Some("Edit"), Some("Ctrl+Z")),
        cmd!("redo", "Redo", Some("Edit"), Some("Ctrl+Y")),
        cmd!("editor.action.selectAll", "Select All", Some("Selection"), Some("Ctrl+A")),
        cmd!("editor.action.toggleWordWrap", "Toggle Word Wrap", Some("View"), Some("Alt+Z")),
        cmd!("editor.action.toggleMinimap", "Toggle Minimap", Some("View"), None),
        cmd!("editor.action.moveLinesUpAction", "Move Line Up", None, Some("Alt+Up")),
        cmd!("editor.action.moveLinesDownAction", "Move Line Down", None, Some("Alt+Down")),
        cmd!(
            "editor.action.copyLinesUpAction",
            "Copy Line Up",
            None,
            Some(selection_keys::COPY_UP)
        ),
        cmd!(
            "editor.action.copyLinesDownAction",
            "Copy Line Down",
            None,
            Some(selection_keys::COPY_DOWN)
        ),
        cmd!(
            "editor.action.insertCursorAbove",
            "Add Cursor Above",
            Some("Selection"),
            Some(selection_keys::ABOVE)
        ),
        cmd!(
            "editor.action.insertCursorBelow",
            "Add Cursor Below",
            Some("Selection"),
            Some(selection_keys::BELOW)
        ),
        cmd!(
            "editor.action.insertCursorAtEndOfEachLineSelected",
            "Add Cursors to Line Ends",
            Some("Selection"),
            Some(selection_keys::ENDS)
        ),
        cmd!("editor.action.revealDefinition", "Go to Definition", Some("Go"), Some("F12")),
        cmd!("editor.action.peekDefinition", "Peek Definition", Some("Go"), Some("Alt+F12")),
        cmd!("editor.action.goToTypeDefinition", "Go to Type Definition", Some("Go"), None),
        cmd!("editor.action.peekTypeDefinition", "Peek Type Definition", Some("Go"), None),
        cmd!(
            "editor.action.goToImplementation",
            "Go to Implementations",
            Some("Go"),
            Some(navigation_keys::IMPLEMENTATION)
        ),
        cmd!(
            "editor.action.peekImplementation",
            "Peek Implementations",
            Some("Go"),
            Some(navigation_keys::PEEK_IMPLEMENTATION)
        ),
        cmd!("testing.runCurrentFile", "Run Tests in Current File", Some("Testing"), None),
        cmd!("testing.runAtCursor", "Run Test at Cursor", Some("Testing"), None),
        cmd!("testing.debugAtCursor", "Debug Test at Cursor", Some("Testing"), None),
        cmd!("testing.runAll", "Run All Tests", Some("Testing"), None),
        cmd!("testing.reRunLastRun", "Rerun Last Run", Some("Testing"), None),
        cmd!("testing.reRunFailTests", "Rerun Failed Tests", Some("Testing"), None),
        cmd!("testing.cancelRun", "Cancel Test Run", Some("Testing"), None),
        cmd!(
            "testing.coverage.goToNextMissedLine",
            "Go to Next Missed Line",
            Some("Testing"),
            None
        ),
        cmd!(
            "testing.coverage.goToPreviousMissedLine",
            "Go to Previous Missed Line",
            Some("Testing"),
            None
        ),
        cmd!("workbench.action.tasks.runTask", "Run Task...", Some("Tasks"), None),
        cmd!("workbench.action.tasks.build", "Run Build Task", Some("Tasks"), Some("Ctrl+Shift+B")),
        cmd!("workbench.action.tasks.test", "Run Test Task", Some("Tasks"), None),
        cmd!("workbench.action.tasks.reRunTask", "Rerun Last Task...", Some("Tasks"), None),
        cmd!("workbench.action.tasks.terminate", "Terminate Task", Some("Tasks"), None),
        cmd!(
            "workbench.action.localHistory.restoreViaPicker",
            "Find Entry to Restore...",
            Some("Local History"),
            None
        ),
        cmd!("markdown.showPreview", "Open Preview", Some("Markdown"), Some("Ctrl+Shift+V")),
        cmd!(
            "markdown.showPreviewToSide",
            "Open Preview to the Side",
            Some("Markdown"),
            Some("Ctrl+K V")
        ),
        cmd!("extensions.marketplace", "Browse Marketplace...", Some("Extensions"), None),
        cmd!("workbench.view.testing", "Test Explorer", Some("Testing"), None),
        cmd!("remote.containers", "Dev Containers...", Some("Remote"), None),
        cmd!("extensions.runLocal", "Run Local Node Extension...", Some("Extensions"), None),
        cmd!("extensions.stopLocal", "Stop Extension Host", Some("Extensions"), None),
        cmd!(
            "workbench.extensions.installFromFolder",
            "Install from Folder...",
            Some("Extensions"),
            None
        ),
        cmd!("jupyter.openNotebook", "Open Notebook Editor", Some("Jupyter"), None),
        cmd!("remote.ssh.terminal", "New Terminal...", Some("Remote-SSH"), None),
        #[cfg(target_os = "linux")]
        cmd!("remote.ssh.folder", "Open Remote Folder...", Some("Remote-SSH"), None),
        cmd!(
            "workbench.action.languageServerTrust",
            "Manage Language Server Trust",
            Some("Workspace"),
            None
        ),
        cmd!("git.openMergeEditor", "Open Merge Editor", Some("Git"), None),
        cmd!("editor.emmet.action.expandAbbreviation", "Expand Abbreviation", Some("Emmet"), None),
        // Run and Debug
        cmd!("workbench.action.debug.start", "Start Debugging", Some("Debug"), Some("F5")),
        cmd!("workbench.action.debug.continue", "Continue", Some("Debug"), Some("F5")),
        cmd!("workbench.action.debug.stop", "Stop", Some("Debug"), Some("Shift+F5")),
        cmd!(
            "workbench.debug.viewlet.action.toggleBreakpointsActivatedAction",
            "Toggle Activate Breakpoints",
            Some("Debug"),
            None
        ),
        cmd!(
            "editor.debug.action.toggleBreakpoint",
            "Toggle Breakpoint",
            Some("Debug"),
            Some("F9")
        ),
        cmd!("workbench.action.debug.stepOver", "Step Over", Some("Debug"), Some("F10")),
        cmd!("workbench.action.debug.stepInto", "Step Into", Some("Debug"), Some("F11")),
        cmd!("workbench.action.debug.stepOut", "Step Out", Some("Debug"), Some("Shift+F11")),
        // Git / SCM
        cmd!("git.refresh", "Refresh", Some("Git"), None),
        cmd!("git.stageAll", "Stage All Changes", Some("Git"), None),
        cmd!("git.unstageAll", "Unstage All Changes", Some("Git"), None),
        cmd!("git.commit", "Commit", Some("Git"), None),
        cmd!("git.fetch", "Fetch", Some("Git"), None),
        cmd!("git.pull", "Pull", Some("Git"), None),
        cmd!("git.push", "Push", Some("Git"), None),
        cmd!("git.stash", "Stash Changes…", Some("Git"), None),
        cmd!("git.stashApply", "Apply Stash…", Some("Git"), None),
        cmd!("git.checkout", "Checkout to...", Some("Git"), None),
        cmd!("git.compareWithBranch", "Compare Active File with Branch…", Some("Git"), None),
        cmd!("git.branch", "Create New Branch…", Some("Git"), None),
        // Application
        cmd!("workbench.action.quit", "Quit", Some("File"), Some("Ctrl+Q")),
    ]
}

/// Finds a built-in command descriptor by its exact command ID.
#[must_use]
pub fn find_command(id: &str) -> Option<CommandDescriptor> {
    // Old shortcuts open the same non-destructive picker. Keep the legacy ID
    // out of the palette so it never advertises an action that deletes a stash.
    if id == "git.stashPop" {
        return Some(cmd!("git.stashPop", "Apply Stash… (Keep Entry)", Some("Git"), None));
    }
    builtin_commands().into_iter().find(|c| c.id.as_str() == id)
}
