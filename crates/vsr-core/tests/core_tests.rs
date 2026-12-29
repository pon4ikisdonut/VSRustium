use vsr_core::{
    builtin_commands, find_command, AppPaths, CommandId, Diagnostic, DiagnosticCounts,
    DiagnosticSeverity, DocumentId, LanguageId, LineEnding, Position, Range, Selection, TextEdit,
    VsrError,
};

#[test]
fn position_range_and_selection_helpers() {
    let a = Position::new(2, 10);
    let b = Position::new(4, 3);
    assert!(a < b);
    assert_eq!(a.to_string(), "3:11");

    let reversed = Range::new(b, a);
    let norm = Range::normalized(b, a);
    assert_eq!(norm.start, a);
    assert_eq!(norm.end, b);
    assert!(reversed.contains(Position::new(3, 0)));
    assert!(!reversed.contains(b));
    assert!(reversed.contains_inclusive(b));
    assert!(norm.overlaps(&Range::new(Position::new(3, 5), Position::new(5, 0))));
    assert!(!norm.overlaps(&Range::new(b, Position::new(6, 0))));

    let sel = Selection::new(b, a);
    assert!(sel.is_reversed());
    assert!(!sel.is_empty());
    assert_eq!(sel.start(), a);
    assert_eq!(sel.end(), b);

    let cursor = Selection::cursor(a);
    assert!(cursor.is_empty());
    assert!(!cursor.is_reversed());
}

#[test]
fn document_id_and_text_edit_roundtrip() {
    let id = DocumentId::new(42);
    assert_eq!(id.as_u64(), 42);
    assert_eq!(id.to_string(), "doc:42");
    let json = serde_json::to_string(&id).expect("serialize DocumentId");
    assert_eq!(json, "42");
    let parsed: DocumentId = serde_json::from_str(&json).expect("deserialize DocumentId");
    assert_eq!(parsed, id);

    let edit = TextEdit::insert(Position::new(1, 2), "hello");
    assert!(edit.range.is_empty());
    assert_eq!(edit.new_text, "hello");

    let del = TextEdit::delete(Range::new(Position::new(0, 0), Position::new(0, 5)));
    assert!(del.new_text.is_empty());

    assert_eq!(LineEnding::Lf.as_str(), "\n");
    assert_eq!(LineEnding::Lf.label(), "LF");
    assert_eq!(LineEnding::Crlf.as_str(), "\r\n");
    assert_eq!(LineEnding::Crlf.label(), "CRLF");
}

#[test]
fn language_detection_and_metadata() {
    assert_eq!(LanguageId::from_extension("rs"), LanguageId::Rust);
    assert_eq!(LanguageId::from_extension(".TSX"), LanguageId::Tsx);
    assert_eq!(LanguageId::from_extension("mjs"), LanguageId::JavaScript);
    assert_eq!(LanguageId::from_extension("jsonc"), LanguageId::Jsonc);
    assert_eq!(LanguageId::from_extension("yml"), LanguageId::Yaml);
    assert_eq!(LanguageId::from_extension("unknown"), LanguageId::PlainText);

    assert_eq!(LanguageId::from_filename("Cargo.toml"), LanguageId::Toml);
    assert_eq!(LanguageId::from_filename("settings.json"), LanguageId::Jsonc);
    assert_eq!(LanguageId::from_filename("Makefile"), LanguageId::Shell);
    assert_eq!(LanguageId::from_filename("main.cpp"), LanguageId::Cpp);
    assert_eq!(LanguageId::from_filename("README.md"), LanguageId::Markdown);
    assert_eq!(LanguageId::from_filename("query.sql"), LanguageId::Sql);

    assert_eq!(LanguageId::Rust.as_str(), "rust");
    assert_eq!(LanguageId::Rust.display_name(), "Rust");
    assert_eq!(LanguageId::Rust.line_comment_prefix(), Some("//"));
    assert_eq!(LanguageId::Python.line_comment_prefix(), Some("#"));
    assert_eq!(LanguageId::Sql.line_comment_prefix(), Some("--"));
    assert_eq!(LanguageId::Json.line_comment_prefix(), None);
    assert_eq!(LanguageId::Html.block_comment_delimiters(), Some(("<!--", "-->")));
    assert_eq!(LanguageId::Tsx.as_str(), "typescriptreact");
    assert_eq!(LanguageId::Shell.as_str(), "shellscript");
}

#[test]
fn diagnostic_counts_and_builders() {
    let r = Range::empty_at(Position::zero());
    let diags = vec![
        Diagnostic::new(r, DiagnosticSeverity::Error, "type mismatch")
            .with_code("E0308")
            .with_source("rustc"),
        Diagnostic::new(r, DiagnosticSeverity::Warning, "unused var"),
        Diagnostic::new(r, DiagnosticSeverity::Information, "note"),
        Diagnostic::new(r, DiagnosticSeverity::Hint, "consider clone"),
        Diagnostic::new(r, DiagnosticSeverity::Error, "missing semicolon"),
    ];

    assert_eq!(diags[0].code.as_deref(), Some("E0308"));
    assert_eq!(diags[0].source.as_deref(), Some("rustc"));

    let counts = DiagnosticCounts::from_slice(&diags);
    assert_eq!(counts.errors, 2);
    assert_eq!(counts.warnings, 1);
    assert_eq!(counts.infos, 1);
    assert_eq!(counts.hints, 1);
    assert_eq!(counts.total(), 5);
}

#[test]
fn command_registry_contains_core_vscode_ids() {
    let required = [
        "workbench.action.files.openFile",
        "workbench.action.quickOpen",
        "workbench.action.showCommands",
        "workbench.action.showWelcomePage",
        "workbench.action.openSettingsJson",
        "workbench.action.debug.start",
        "workbench.action.debug.continue",
        "workbench.action.debug.stop",
        "workbench.action.debug.stepOver",
        "workbench.action.debug.stepInto",
        "workbench.action.debug.stepOut",
        "editor.debug.action.toggleBreakpoint",
        "editor.action.triggerSignatureHelp",
        "workbench.action.toggleSidebarVisibility",
        "workbench.action.terminal.toggleTerminal",
        "workbench.action.toggleFullScreen",
        "workbench.action.openSettings",
        "editor.action.formatDocument",
        "editor.action.commentLine",
        "editor.action.blockComment",
        "editor.action.deleteLines",
        "editor.action.insertLineAfter",
        "editor.action.insertLineBefore",
        "editor.action.joinLines",
        "editor.action.selectLine",
        "editor.action.revealDefinition",
        "editor.action.triggerSuggest",
        "editor.action.findReferences",
        "editor.action.rename",
        "editor.action.quickFix",
        "editor.action.addSelectionToNextFindMatch",
        "editor.action.transformToUppercase",
        "editor.action.transformToLowercase",
        "workbench.action.openGlobalKeybindings",
        "workbench.action.gotoSymbol",
        "workbench.action.closeOtherEditors",
        "workbench.action.closeAllEditors",
        "workbench.action.closeSavedEditors",
        "workbench.view.explorer",
        "workbench.view.search",
        "workbench.view.scm",
        "workbench.view.extensions",
        "workbench.action.selectTheme",
        "git.fetch",
        "git.pull",
        "git.push",
        "git.stash",
        "git.stashPop",
        "git.checkout",
    ];
    for id in required {
        let cmd = find_command(id).unwrap_or_else(|| panic!("missing command: {id}"));
        assert_eq!(cmd.id, CommandId::from_static(id));
        assert!(!cmd.label().is_empty());
    }

    let all = builtin_commands();
    let mut ids: Vec<&str> = all.iter().map(|c| c.id.as_str()).collect();
    ids.sort_unstable();
    let total = ids.len();
    ids.dedup();
    assert_eq!(ids.len(), total, "duplicate command IDs detected");
}

#[test]
fn line_actions_have_palette_labels_and_no_default_shortcuts() {
    for (id, label) in [
        ("editor.action.sortLinesAscending", "Sort Lines Ascending"),
        ("editor.action.sortLinesDescending", "Sort Lines Descending"),
        ("editor.action.removeDuplicateLines", "Delete Duplicate Lines"),
    ] {
        let command = find_command(id).expect("line action");
        assert_eq!(command.label(), label);
        assert!(command.keybinding_hint.is_none());
    }
}

#[test]
fn app_paths_ensure_dirs_and_error_formatting() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let paths = AppPaths::from_root_dirs(
        tmp.path().join("config"),
        tmp.path().join("data"),
        tmp.path().join("cache"),
    );
    paths.ensure_dirs().expect("ensure dirs");

    assert!(paths.settings_path().parent().expect("parent").is_dir());
    assert!(paths.keybindings_path().parent().expect("parent").is_dir());
    assert!(paths.snippets_dir().is_dir());
    assert!(paths.extensions_dir().is_dir());
    assert!(paths.cache_dir.is_dir());

    let err = VsrError::FileLocked(paths.settings_path());
    assert!(err.to_string().contains("locked"));
}
