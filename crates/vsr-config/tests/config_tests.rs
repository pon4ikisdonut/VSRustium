use serde_json::json;
use vsr_config::{
    builtin_themes, find_theme, load_snippets_dir, load_snippets_from_json, load_theme_from_json,
    parse_hex_color, parse_jsonc_value, strip_jsonc, AutoSave, ColorTheme, KeyChord, KeyEventSpec,
    KeybindingMatcher, LineNumbers, Modifiers, Rgba, Settings, SettingsPatch, TelemetryLevel,
    ThemeKind, WordWrap,
};
use vsr_core::CommandId;

#[test]
fn jsonc_strips_comments_trailing_commas_and_preserves_utf8_strings() {
    let input = "\u{feff}{\n\
        // Line comment\n\
        \"url\": \"https://example.com//not-a-comment\", /* block comment */\n\
        \"label\": \"café /* keep */ , ] }\",\n\
        \"arr\": [1, 2, 3, /* trailing */ ],\n\
    }";

    let stripped = strip_jsonc(input);
    let val = parse_jsonc_value(&stripped).expect("parse valid jsonc");
    assert_eq!(val["url"], "https://example.com//not-a-comment");
    assert_eq!(val["label"], "café /* keep */ , ] }");
    assert_eq!(val["arr"], json!([1, 2, 3]));
}

#[test]
fn partial_update_preserves_omitted_clears_null_and_overrides_supplied() {
    let cases = [
        (json!({}), None, Some("Fira Code"), json!({})),
        (
            json!({ "editor.fontFamily": null }),
            Some(None),
            None,
            json!({ "editor.fontFamily": null }),
        ),
        (
            json!({ "editor.fontFamily": "JetBrains Mono" }),
            Some(Some("JetBrains Mono")),
            Some("JetBrains Mono"),
            json!({ "editor.fontFamily": "JetBrains Mono" }),
        ),
        (
            json!({ "editor.fontFamily": "" }),
            Some(Some("")),
            Some(""),
            json!({ "editor.fontFamily": "" }),
        ),
    ];

    for (payload, expected_decoded, expected_stored, expected_roundtrip) in cases {
        let patch: SettingsPatch = serde_json::from_value(payload).expect("deserialize patch");
        assert_eq!(patch.editor_font_family.as_ref().map(|v| v.as_deref()), expected_decoded);
        assert_eq!(serde_json::to_value(&patch).expect("serialize patch"), expected_roundtrip);

        let mut settings = Settings {
            editor_font_family: Some("Fira Code".to_owned()),
            editor_tab_size: 2,
            ..Settings::default()
        };
        patch.validate().expect("valid patch");
        settings.apply_patch(patch).expect("apply patch");

        assert_eq!(settings.editor_font_family.as_deref(), expected_stored);
        assert_eq!(settings.editor_tab_size, 2);
    }
}

#[test]
fn partial_update_covers_other_nullable_fields_and_unknown_roundtrip() {
    let raw = r#"{
        // User overrides
        "workbench.colorTheme": "Default Dark+",
        "workbench.iconTheme": null,
        "files.defaultLanguage": "rust",
        "terminal.integrated.shell": null,
        "editor.wordWrap": "on",
        "editor.lineNumbers": "relative",
        "files.autoSave": "afterDelay",
        "telemetry.telemetryLevel": "off",
        "rust-analyzer.cargo.allFeatures": true,
        "custom.nested": { "a": [1, 2] },
    }"#;

    let mut settings = Settings {
        workbench_icon_theme: Some("vs-seti".to_owned()),
        terminal_integrated_shell: Some("/bin/zsh".to_owned()),
        ..Settings::default()
    };

    let patch = SettingsPatch::from_jsonc(raw).expect("parse patch");
    assert_eq!(patch.workbench_icon_theme, Some(None));
    assert_eq!(patch.terminal_integrated_shell, Some(None));
    assert_eq!(patch.files_default_language.as_ref().map(Option::as_deref), Some(Some("rust")));

    settings.apply_patch(patch).expect("apply patch");
    assert_eq!(settings.workbench_color_theme, "Default Dark+");
    assert_eq!(settings.workbench_icon_theme, None);
    assert_eq!(settings.files_default_language.as_deref(), Some("rust"));
    assert_eq!(settings.terminal_integrated_shell, None);
    assert_eq!(settings.editor_word_wrap, WordWrap::On);
    assert_eq!(settings.editor_line_numbers, LineNumbers::Relative);
    assert_eq!(settings.files_auto_save, AutoSave::AfterDelay);
    assert_eq!(settings.telemetry_telemetry_level, TelemetryLevel::Off);
    assert_eq!(settings.extra.get("rust-analyzer.cargo.allFeatures"), Some(&json!(true)));
    assert_eq!(settings.extra.get("custom.nested"), Some(&json!({ "a": [1, 2] })));

    let saved = settings.to_json_pretty().expect("serialize settings");
    let reloaded = Settings::from_jsonc(&saved).expect("reload settings");
    assert_eq!(reloaded.extra, settings.extra);
    assert_eq!(reloaded.workbench_color_theme, "Default Dark+");
}

#[test]
fn partial_update_rejects_bad_types_and_out_of_range_values() {
    assert!(SettingsPatch::from_jsonc(r#"{ "editor.fontSize": "big" }"#).is_err());

    let mut settings = Settings::default();
    let bad_patch = SettingsPatch::from_jsonc(r#"{ "editor.tabSize": 99 }"#).expect("parse");
    assert!(settings.apply_patch(bad_patch).is_err());
    assert_eq!(settings.editor_tab_size, 4);
}

#[test]
fn settings_save_and_load_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("User").join("settings.json");

    let missing = Settings::load_from_file(&path).expect("load missing returns default");
    assert_eq!(missing.workbench_color_theme, "Default Dark Modern");

    let custom =
        Settings { editor_font_size: 16.0, editor_format_on_save: true, ..Settings::default() };
    custom.save_to_file(&path).expect("save settings");

    let loaded = Settings::load_from_file(&path).expect("reload settings");
    assert_eq!(loaded.editor_font_size, 16.0);
    assert!(loaded.editor_format_on_save);
    assert!(loaded.active_exclude_globs().contains(&"**/.git".to_owned()));
}

#[test]
fn builtin_themes_have_exact_vscode_palettes_and_hex_parsing() {
    let themes = builtin_themes();
    assert_eq!(themes.len(), 4);

    let dm = ColorTheme::dark_modern();
    assert_eq!(dm.colors.side_bar_bg, "#181818");
    assert_eq!(dm.colors.editor_bg, "#1F1F1F");
    assert_eq!(dm.colors.border, "#2B2B2B");
    assert_eq!(dm.colors.accent, "#0078D4");
    assert_eq!(dm.token_colors.keyword, "#569CD6");
    assert_eq!(dm.token_colors.string, "#CE9178");
    assert_eq!(dm.token_colors.comment, "#6A9955");
    assert_eq!(dm.raw_color("editor.background"), Some("#1F1F1F"));

    let dp = ColorTheme::dark_plus();
    assert_eq!(dp.colors.editor_bg, "#1E1E1E");
    assert_eq!(dp.colors.side_bar_bg, "#252526");
    assert_eq!(dp.colors.status_bar_bg, "#007ACC");

    let lm = ColorTheme::light_modern();
    assert_eq!(lm.kind, ThemeKind::Light);
    assert_eq!(lm.colors.editor_bg, "#FFFFFF");
    assert_eq!(lm.colors.accent, "#005FB8");

    let hc = ColorTheme::high_contrast_dark();
    assert_eq!(hc.kind, ThemeKind::HighContrastDark);
    assert_eq!(hc.colors.editor_bg, "#000000");
    assert_eq!(hc.colors.border, "#6FC3DF");

    assert_eq!(find_theme("default dark+").name, "Default Dark+");
    assert_eq!(find_theme("nonexistent").name, "Default Dark Modern");

    assert_eq!(parse_hex_color("#0f8"), Some(Rgba::rgb(0, 255, 136)));
    assert_eq!(parse_hex_color("#0f8a"), Some(Rgba::new(0, 255, 136, 170)));
    assert_eq!(parse_hex_color("#1F1F1F"), Some(Rgba::rgb(31, 31, 31)));
    assert_eq!(parse_hex_color("#EA5C0055"), Some(Rgba::new(234, 92, 0, 85)));
    assert_eq!(parse_hex_color("invalid"), None);
}

#[test]
fn load_real_vscode_theme_jsonc() {
    let json = r##"{
        // Sample custom theme
        "name": "One Dark Custom",
        "type": "dark",
        "colors": {
            "editor.background": "#282C34",
            "sideBar.background": "#21252B",
            "activityBarBadge.background": "#528BFF",
        },
        "tokenColors": [
            {
                "name": "Comments",
                "scope": "comment, punctuation.definition.comment",
                "settings": { "foreground": "#5C6370", "fontStyle": "italic" }
            },
            {
                "scope": ["string.quoted", "string.template"],
                "settings": { "foreground": "#98C379" }
            },
            {
                "scope": "entity.name.function",
                "settings": { "foreground": "#61AFEF" }
            },
        ]
    }"##;

    let theme = load_theme_from_json(json).expect("load theme");
    assert_eq!(theme.name, "One Dark Custom");
    assert_eq!(theme.colors.editor_bg, "#282C34");
    assert_eq!(theme.colors.side_bar_bg, "#21252B");
    assert_eq!(theme.colors.badge_bg, "#528BFF");
    assert_eq!(theme.token_colors.comment, "#5C6370");
    assert_eq!(theme.token_colors.string, "#98C379");
    assert_eq!(theme.token_colors.function, "#61AFEF");
    assert_eq!(theme.raw_token_rules.len(), 3);
}

#[test]
fn keybindings_parse_match_and_override() {
    let mut matcher = KeybindingMatcher::with_defaults();
    let ctrl_shift_p =
        KeyEventSpec::new(Modifiers { ctrl: true, shift: true, ..Modifiers::none() }, "p");
    assert_eq!(
        matcher.match_chords(&[ctrl_shift_p]),
        Some(&CommandId::from_static("workbench.action.showCommands"))
    );

    let ctrl_backtick =
        KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "backquote");
    assert_eq!(
        matcher.match_chords(&[ctrl_backtick]),
        Some(&CommandId::from_static("workbench.action.terminal.toggleTerminal"))
    );

    let ctrl_k = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "k");
    let ctrl_t = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "t");
    assert!(matcher.has_prefix(std::slice::from_ref(&ctrl_k)));
    assert_eq!(
        matcher.match_chords(&[ctrl_k, ctrl_t]),
        Some(&CommandId::from_static("workbench.action.selectTheme"))
    );

    let custom = r#"[
        // Override Ctrl+P to open settings
        { "key": "ctrl+p", "command": "workbench.action.openSettings", "when": "editorTextFocus" },
    ]"#;
    let added = matcher.extend_from_jsonc(custom).expect("extend");
    assert_eq!(added, 1);

    let ctrl_p = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "p");
    assert_eq!(
        matcher.match_chords(&[ctrl_p]),
        Some(&CommandId::from_static("workbench.action.openSettings"))
    );

    assert!(KeyChord::parse("ctrl+").is_err() || KeyChord::parse("ctrl++").is_ok());
}

#[test]
fn snippets_load_from_json_and_directory() {
    let raw = r##"{
        // Rust test snippet
        "Test Function": {
            "prefix": ["test", "tfn"],
            "body": [
                "#[test]",
                "fn ${1:name}() {",
                "    $0",
                "}",
            ],
            "description": "Inserts a unit test"
        },
        "Print": {
            "prefix": "pr",
            "body": "println!(\"$0\");"
        }
    }"##;

    let map = load_snippets_from_json(raw).expect("parse snippets");
    assert_eq!(map.len(), 2);
    assert_eq!(map["Test Function"].prefix.prefixes(), vec!["test", "tfn"]);
    assert!(map["Test Function"].body.as_text().contains("#[test]"));
    assert_eq!(map["Print"].body.as_text(), "println!(\"$0\");");

    let tmp = tempfile::tempdir().expect("tempdir");
    std::fs::write(tmp.path().join("rust.json"), raw).expect("write snippet file");
    let dir_map = load_snippets_dir(tmp.path()).expect("load dir");
    assert_eq!(dir_map.len(), 2);
}

#[test]
fn context_keys_and_when_clause_evaluator() {
    use vsr_config::{eval_when, ContextKeys};

    let ctx = ContextKeys::new()
        .with_bool("editorTextFocus", true)
        .with_bool("terminalFocus", false)
        .with_bool("inQuickOpen", false)
        .with_bool("sideBarVisible", true)
        .with_bool("panelVisible", true)
        .with_bool("findWidgetVisible", false)
        .with_str("resourceExtname", ".rs")
        .with_str("editorLangId", "rust");

    assert!(eval_when("", &ctx));
    assert!(eval_when("editorTextFocus", &ctx));
    assert!(!eval_when("terminalFocus", &ctx));
    assert!(eval_when("!terminalFocus && editorTextFocus", &ctx));
    assert!(eval_when(
        "(inQuickOpen || findWidgetVisible) || (sideBarVisible && panelVisible)",
        &ctx
    ));
    assert!(eval_when("editorLangId == 'rust' && resourceExtname != \".js\"", &ctx));
    assert!(!eval_when("editorLangId == 'python'", &ctx));
    assert!(!eval_when("unknownKey", &ctx));
    assert!(eval_when("!unknownKey", &ctx));
    // Malformed expressions safely evaluate to false.
    assert!(!eval_when("(editorTextFocus", &ctx));
    assert!(!eval_when("editorTextFocus &&", &ctx));
    assert!(!eval_when("editorTextFocus = 'x'", &ctx));
    assert!(!eval_when("editorLangId == 'unterminated", &ctx));
}

#[test]
fn keybinding_unbinding_context_matching_and_save_roundtrip() {
    use vsr_config::{load_keybindings, save_keybindings, ContextKeys, Keybinding};

    let mut matcher = KeybindingMatcher::with_defaults();
    let ctrl_slash = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "/");

    let editor_ctx = ContextKeys::new().with_bool("editorTextFocus", true);
    let term_ctx =
        ContextKeys::new().with_bool("editorTextFocus", false).with_bool("terminalFocus", true);

    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_slash), &editor_ctx),
        Some(&CommandId::from_static("editor.action.commentLine"))
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_slash), &term_ctx),
        None
    );

    let unbind_json = r#"[
        { "key": "ctrl+p", "command": "-workbench.action.quickOpen" },
        { "key": "ctrl+p", "command": "workbench.action.gotoSymbol", "when": "editorTextFocus" },
    ]"#;
    let count = matcher.extend_from_jsonc(unbind_json).expect("extend");
    assert_eq!(count, 2);

    let ctrl_p = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "p");
    assert_eq!(matcher.match_chords_with_context(std::slice::from_ref(&ctrl_p), &term_ctx), None);
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_p), &editor_ctx),
        Some(&CommandId::from_static("workbench.action.gotoSymbol"))
    );

    let tmp = tempfile::tempdir().expect("tempdir");
    let kb_path = tmp.path().join("User").join("keybindings.json");
    let entries = vec![
        Keybinding {
            key: "ctrl+p".to_owned(),
            command: CommandId::from_static("-workbench.action.quickOpen"),
            when: None,
        },
        Keybinding {
            key: "ctrl+e ctrl+d".to_owned(),
            command: CommandId::from_static("editor.action.formatDocument"),
            when: Some("editorTextFocus".to_owned()),
        },
    ];
    save_keybindings(&kb_path, &entries).expect("save keybindings");
    let reloaded = load_keybindings(&kb_path).expect("load keybindings");
    let ctrl_e = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "e");
    assert!(reloaded.has_prefix_with_context(std::slice::from_ref(&ctrl_e), &editor_ctx));
    assert!(!reloaded.has_prefix_with_context(std::slice::from_ref(&ctrl_e), &term_ctx));
}

#[test]
fn merged_workspace_settings_and_language_overrides() {
    use vsr_config::load_merged_settings;

    let tmp = tempfile::tempdir().expect("tempdir");
    let user_path = tmp.path().join("User").join("settings.json");
    let ws_root = tmp.path().join("workspace");
    let ws_settings = ws_root.join(".vscode").join("settings.json");
    std::fs::create_dir_all(ws_settings.parent().expect("parent")).expect("mkdir");

    let user = Settings {
        editor_font_family: Some("Fira Code".to_owned()),
        editor_tab_size: 4,
        ..Settings::default()
    };
    user.save_to_file(&user_path).expect("save user settings");

    std::fs::write(
        &ws_settings,
        r#"{
            // Workspace overrides
            "editor.fontFamily": null,
            "editor.tabSize": 2,
            "[rust]": {
                "editor.tabSize": 4,
                "editor.formatOnSave": true,
            },
            "[python]": {
                "editor.insertSpaces": true,
                "editor.tabSize": 4,
            },
        }"#,
    )
    .expect("write workspace settings");

    let merged = load_merged_settings(&user_path, Some(&ws_root)).expect("load merged");
    assert_eq!(merged.editor_font_family, None);
    assert_eq!(merged.editor_tab_size, 2);

    let rust = merged.for_language("rust").expect("rust overrides");
    assert_eq!(rust.editor_tab_size, 4);
    assert!(rust.editor_format_on_save);

    let go = merged.for_language("go").expect("no go overrides");
    assert_eq!(go.editor_tab_size, 2);
}

#[test]
fn snippet_expander_handles_tabstops_variables_escapes_and_utf8() {
    use std::path::Path;
    use vsr_config::{expand_snippet, SnippetContext};

    let ctx = SnippetContext::from_file(Some(Path::new("/src/café.rs")), 42, "hello_clip");
    let body = "fn ${1:test_name}() {\n    // $TM_FILENAME ($TM_FILENAME_BASE) line $TM_LINE_NUMBER\n    let _p = \"$TM_FILEPATH\";\n    let _c = \"$CLIPBOARD\";\n    let _s = \"\\$1\";\n    ${2:todo}()$0\n}";
    let expanded = expand_snippet(body, &ctx);

    assert!(expanded.text.contains("fn test_name()"));
    assert!(expanded.text.contains("// café.rs (café) line 42"));
    assert!(expanded.text.contains("/src/café.rs"));
    assert!(expanded.text.contains("hello_clip"));
    assert!(expanded.text.contains("\"$1\""));
    assert_eq!(expanded.tabstops.len(), 3);
    assert_eq!(expanded.tabstops[0].index, 1);
    assert_eq!(
        &expanded.text[expanded.tabstops[0].start_byte..expanded.tabstops[0].end_byte],
        "test_name"
    );
    assert_eq!(expanded.tabstops[1].index, 2);
    assert_eq!(
        &expanded.text[expanded.tabstops[1].start_byte..expanded.tabstops[1].end_byte],
        "todo"
    );
    assert_eq!(expanded.tabstops[2].index, 0);
}

#[test]
fn theme_font_style_parsing() {
    use vsr_config::{parse_font_style, TokenStyle};

    assert_eq!(
        parse_font_style("italic bold underline"),
        TokenStyle { bold: true, italic: true, underline: true, strikethrough: false }
    );
    assert_eq!(
        parse_font_style("strikethrough"),
        TokenStyle { bold: false, italic: false, underline: false, strikethrough: true }
    );

    let json = r##"{
        "name": "Styled Dark",
        "type": "dark",
        "tokenColors": [
            { "scope": "comment", "settings": { "foreground": "#5C6370", "fontStyle": "italic" } },
            { "scope": "keyword.control", "settings": { "foreground": "#C678DD", "fontStyle": "bold italic" } },
            { "scope": "entity.name.type", "settings": { "foreground": "#E5C07B", "fontStyle": "underline" } }
        ]
    }"##;
    let theme = load_theme_from_json(json).expect("load styled theme");
    assert!(theme.token_colors.styles.comment.italic);
    assert!(theme.token_colors.styles.control_keyword.bold);
    assert!(theme.token_colors.styles.control_keyword.italic);
    assert!(theme.token_colors.styles.type_name.underline);
    assert!(theme.raw_token_rules[1].parsed_style.bold);
    assert!(ColorTheme::dark_modern().token_colors.styles.comment.italic);
}
