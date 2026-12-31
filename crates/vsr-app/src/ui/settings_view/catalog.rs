use serde_json::Value;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Check,
    Number,
    Text,
    Theme,
    IconTheme,
    Choice(&'static [&'static str]),
}

use Kind::*;

pub(super) const GROUPS: &[&str] =
    &["Commonly Used", "Text Editor", "Workbench", "Files", "Terminal"];

pub(super) struct Setting {
    pub key: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub kind: Kind,
    pub common: bool,
}

impl Setting {
    pub fn group(&self) -> usize {
        match self.key.split('.').next() {
            Some("workbench" | "window" | "update") => 2,
            Some("files") => 3,
            Some("terminal") => 4,
            _ => 1,
        }
    }

    pub fn matches(&self, query: &str, group: usize, overrides: &Value) -> bool {
        if group != 0 && self.group() != group {
            return false;
        }
        if query.is_empty() {
            return group != 0 || self.common;
        }
        let haystack = format!("{} {} {}", self.key, self.name, self.description).to_lowercase();
        query.split_whitespace().all(|term| {
            if term == "@modified" {
                overrides.get(self.key).is_some()
            } else if let Some(key) = term.strip_prefix("@id:") {
                self.key.eq_ignore_ascii_case(key)
            } else {
                haystack.contains(term)
            }
        })
    }
}

const fn item(
    key: &'static str,
    name: &'static str,
    description: &'static str,
    kind: Kind,
    common: bool,
) -> Setting {
    Setting { key, name, description, kind, common }
}

pub(super) const SETTINGS: &[Setting] = &[
    item(
        "update.mode",
        "Update: Mode",
        "Check GitHub for stable releases daily (default), on request (manual), or never (none). Only your User settings control updates.",
        Choice(&["default", "manual", "none"]),
        false,
    ),
    item(
        "workbench.editor.labelFormat",
        "Workbench › Editor: Label Format",
        "Add a distinguishing folder to matching tab names (default), or always show the parent folder (short), workspace-relative path (medium) or absolute path (long).",
        Choice(&["default", "short", "medium", "long"]),
        false,
    ),
    item(
        "workbench.localHistory.enabled",
        "Workbench › Local History: Enabled",
        "Keep up to 20 local copies of each saved text file up to 1 MiB.",
        Check,
        false,
    ),
    item(
        "breadcrumbs.enabled",
        "Breadcrumbs: Enabled",
        "Show the file path and current symbols above the editor.",
        Check,
        true,
    ),
    item(
        "breadcrumbs.filePath",
        "Breadcrumbs: File Path",
        "Show the full path within the workspace (on), only the file name (last), or hide the path (off).",
        Choice(&["on", "last", "off"]),
        false,
    ),
    item(
        "breadcrumbs.symbolPath",
        "Breadcrumbs: Symbol Path",
        "Show enclosing symbols (on), only the current symbol (last), or hide symbols (off).",
        Choice(&["on", "last", "off"]),
        false,
    ),
    item(
        "breadcrumbs.icons",
        "Breadcrumbs: Icons",
        "Show file and symbol icons in the breadcrumb bar.",
        Check,
        false,
    ),
    item(
        "files.autoSave",
        "Files: Auto Save",
        "Controls auto save of editors that have unsaved changes.",
        Choice(&["off", "afterDelay", "onFocusChange", "onWindowChange"]),
        true,
    ),
    item(
        "files.autoSaveDelay",
        "Files: Auto Save Delay",
        "Delay in milliseconds before a file is saved in afterDelay mode.",
        Number,
        false,
    ),
    item("editor.fontSize", "Editor: Font Size", "Controls the font size in pixels.", Number, true),
    item(
        "editor.fontFamily",
        "Editor: Font Family",
        "Controls the font family. Restart to apply changes.",
        Text,
        true,
    ),
    item(
        "editor.tabSize",
        "Editor: Tab Size",
        "The number of spaces a tab is equal to.",
        Number,
        true,
    ),
    item(
        "editor.insertSpaces",
        "Editor: Insert Spaces",
        "Insert spaces when pressing Tab.",
        Check,
        true,
    ),
    item(
        "editor.emptySelectionClipboard",
        "Editor: Empty Selection Clipboard",
        "Copy or cut the current line when a single cursor has no selection. User settings only.",
        Check,
        false,
    ),
    item(
        crate::emmet::TRIGGER_ON_TAB,
        "Emmet: Trigger Expansion On Tab",
        "Expand HTML and CSS abbreviations with Tab. Snippets and completions take priority. User settings only.",
        Check,
        false,
    ),
    item(
        "editor.wordWrap",
        "Editor: Word Wrap",
        "Controls how lines should wrap.",
        Choice(&["off", "on", "wordWrapColumn", "bounded"]),
        true,
    ),
    item(
        "editor.lineNumbers",
        "Editor: Line Numbers",
        "Controls the display of line numbers.",
        Choice(&["on", "off", "relative", "interval"]),
        true,
    ),
    item(
        "editor.minimap.enabled",
        "Editor › Minimap: Enabled",
        "Controls whether the minimap is shown.",
        Check,
        true,
    ),
    item(
        "editor.stickyScroll.enabled",
        "Editor › Sticky Scroll",
        "Keep the enclosing code block headings visible while scrolling.",
        Check,
        true,
    ),
    item(
        "editor.minimap.maxColumn",
        "Editor › Minimap: Max Column",
        "Limit the width of the minimap to render at most this many columns.",
        Number,
        false,
    ),
    item(
        "editor.minimap.scale",
        "Editor › Minimap: Scale",
        "Controls the scale of content drawn in the minimap.",
        Number,
        false,
    ),
    item(
        crate::folder_settings::MINIMAP_SLIDER,
        "Editor › Minimap: Show Slider",
        "Highlight the visible lines on the minimap at all times or only when the pointer is over it.",
        Choice(&["mouseover", "always"]),
        false,
    ),
    item(
        crate::folder_settings::SCROLL_VERTICAL,
        "Editor › Scrollbar: Vertical",
        "Show the vertical scrollbar automatically, keep it visible or hide it. Overview markers stay visible.",
        Choice(&["auto", "visible", "hidden"]),
        false,
    ),
    item(
        crate::folder_settings::SCROLL_HORIZONTAL,
        "Editor › Scrollbar: Horizontal",
        "Show the horizontal scrollbar automatically, keep it visible or hide it when lines extend past the editor.",
        Choice(&["auto", "visible", "hidden"]),
        false,
    ),
    item("editor.formatOnSave", "Editor: Format On Save", "Format a file on save.", Check, true),
    item(
        crate::folder_settings::INLAY_HINTS,
        "Editor › Inlay Hints: Enabled",
        "Show type and parameter hints at the ends of visible lines when the language server provides them.",
        Choice(&["on", "off"]),
        false,
    ),
    item(
        crate::folder_settings::SEMANTIC,
        "Editor: Semantic Highlighting",
        "Use language server colors when available, or follow the color theme.",
        Choice(&["configuredByTheme", "true", "false"]),
        false,
    ),
    item(
        "editor.parameterHints.enabled",
        "Editor › Parameter Hints: Enabled",
        "Show parameter hints while typing a function call.",
        Check,
        false,
    ),
    item(
        "editor.renderWhitespace",
        "Editor: Render Whitespace",
        "Controls how the editor renders whitespace characters.",
        Choice(&["none", "boundary", "selection", "trailing", "all"]),
        false,
    ),
    item(
        "editor.cursorBlinking",
        "Editor: Cursor Blinking",
        "Controls the cursor animation style.",
        Choice(&["blink", "smooth", "phase", "expand", "solid"]),
        false,
    ),
    item(
        "editor.bracketPairColorization.enabled",
        "Editor › Bracket Pair Colorization: Enabled",
        "Controls whether bracket pairs are colorized.",
        Check,
        false,
    ),
    item(
        "editor.autoClosingBrackets",
        "Editor: Auto Closing Brackets",
        "Controls when the editor automatically closes brackets.",
        Choice(&["always", "languageDefined", "beforeWhitespace", "never"]),
        false,
    ),
    item(
        "workbench.colorTheme",
        "Workbench: Color Theme",
        "Specifies the color theme used in the workbench.",
        Theme,
        true,
    ),
    item(
        "workbench.iconTheme",
        "Workbench: File Icon Theme",
        "Select built-in icons for files in the Explorer, editor tabs and Quick Open.",
        IconTheme,
        false,
    ),
    item(
        "files.hotExit",
        "Files: Hot Exit",
        "Restore open tabs and unsaved edits from local disk on restart.",
        Choice(&["onExit", "off"]),
        false,
    ),
    item(
        "window.restoreWindows",
        "Window: Restore Windows",
        "Choose one to reopen your latest local folder on startup. Use --new-window to skip it.",
        Choice(&["none", "one"]),
        true,
    ),
    item(
        "workbench.startupEditor",
        "Workbench: Startup Editor",
        "Controls which editor is shown at startup.",
        Choice(&["welcomePage", "none", "newUntitledFile"]),
        false,
    ),
    item(
        "files.trimTrailingWhitespace",
        "Files: Trim Trailing Whitespace",
        "Trim trailing whitespace when saving a file.",
        Check,
        false,
    ),
    item(
        "files.insertFinalNewline",
        "Files: Insert Final Newline",
        "Insert a final newline when saving a file.",
        Check,
        false,
    ),
    item(
        "terminal.integrated.fontSize",
        "Terminal › Integrated: Font Size",
        "Controls the font size in pixels of the terminal.",
        Number,
        true,
    ),
    item(
        "terminal.integrated.shell",
        "Terminal › Integrated: Shell",
        "Path to the shell executable for new terminals.",
        Text,
        false,
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_across_groups_and_by_id() {
        let custom = serde_json::json!({"editor.fontSize": 14});
        let count = |q, g| SETTINGS.iter().filter(|s| s.matches(q, g, &custom)).count();
        assert_eq!(count("font size", 0), 2);
        assert_eq!(count("font size", 4), 1);
        assert_eq!(count("@modified font", 0), 1);
        assert_eq!(count("@id:editor.minimap.scale", 0), 1);
        assert_eq!(count("minimap", 1), 4);
        assert_eq!(count("@id:editor.minimap.showSlider", 1), 1);
        assert_eq!(count("@id:editor.scrollbar.vertical", 1), 1);
        assert_eq!(count("@id:editor.scrollbar.horizontal", 1), 1);
        assert_eq!(count("minimap", 3), 0);
        assert_eq!(count("@id:workbench.localHistory.enabled", 2), 1);
        assert_eq!(count("@id:workbench.editor.labelFormat", 2), 1);
        assert_eq!(count("breadcrumbs", 1), 4);
        assert_eq!(count("@id:breadcrumbs.symbolPath", 1), 1);
        assert_eq!(count("@id:editor.inlayHints.enabled", 1), 1);
        assert_eq!(count("@id:editor.semanticHighlighting.enabled", 1), 1);
    }
}
