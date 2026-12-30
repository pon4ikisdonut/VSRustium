use serde_json::json;
use vsr_config::{
    builtin_themes, find_theme, load_snippets_dir, load_snippets_from_json, load_theme_from_file,
    load_theme_from_json, parse_hex_color, parse_jsonc_value, strip_jsonc, AutoSave, ColorTheme,
    KeyChord, KeyEventSpec, KeybindingMatcher, LineNumbers, Modifiers, Rgba, Settings,
    SettingsPatch, TelemetryLevel, ThemeKind, WordWrap,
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
    assert_eq!(reloaded.workbench_icon_theme, None);
    assert_eq!(
        Settings::from_jsonc("{}").unwrap().workbench_icon_theme.as_deref(),
        Some("vs-seti")
    );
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
fn sticky_scroll_defaults_on_and_can_be_disabled_independently() {
    assert!(Settings::default().editor_sticky_scroll_enabled);
    let mut settings = Settings::from_jsonc("{}").expect("load legacy settings");
    assert!(settings.editor_sticky_scroll_enabled);
    let patch = SettingsPatch::from_jsonc(r#"{ "editor.stickyScroll.enabled": false }"#)
        .expect("parse sticky scroll override");
    settings.apply_patch(patch).expect("apply override");
    settings.apply_patch(SettingsPatch::default()).expect("apply empty patch");
    let saved = settings.to_json_pretty().expect("serialize settings");
    let reloaded = Settings::from_jsonc(&saved).expect("load settings");
    assert!(!reloaded.editor_sticky_scroll_enabled);
    assert!(reloaded.editor_minimap_enabled);
    assert!(!reloaded.extra.contains_key("editor.stickyScroll.enabled"));
    assert!(SettingsPatch::from_jsonc(r#"{ "editor.stickyScroll.enabled": "off" }"#).is_err());
}

#[test]
fn minimap_settings_defaults_patch_validation_and_roundtrip() {
    let defaults = Settings::default();
    assert_eq!(defaults.editor_minimap_max_column, 120);
    assert_eq!(defaults.editor_minimap_scale, 1);

    let patch = SettingsPatch::from_jsonc(
        r#"{
            "editor.minimap.maxColumn": 80,
            "editor.minimap.scale": 3,
        }"#,
    )
    .expect("parse minimap patch");
    let wire = serde_json::to_value(&patch).expect("serialize minimap patch");
    assert_eq!(wire["editor.minimap.maxColumn"], json!(80));
    assert_eq!(wire["editor.minimap.scale"], json!(3));
    let decoded: SettingsPatch = serde_json::from_value(wire).expect("reload minimap patch");
    assert_eq!(decoded, patch);

    let mut settings = defaults;
    settings.apply_patch(patch).expect("apply minimap patch");
    assert_eq!(settings.editor_minimap_max_column, 80);
    assert_eq!(settings.editor_minimap_scale, 3);

    let saved = settings.to_json_pretty().expect("serialize settings");
    let reloaded = Settings::from_jsonc(&saved).expect("reload settings");
    assert_eq!(reloaded.editor_minimap_max_column, 80);
    assert_eq!(reloaded.editor_minimap_scale, 3);

    // VS Code normalizes maxColumn to 1..=10000 and scale to 1..=3.
    let minimum = Settings::from_jsonc(r#"{ "editor.minimap.maxColumn": 1 }"#)
        .expect("minimum maxColumn is valid");
    assert_eq!(minimum.editor_minimap_max_column, 1);
    assert!(Settings::from_jsonc(r#"{ "editor.minimap.maxColumn": 0 }"#).is_err());
    assert!(Settings::from_jsonc(r#"{ "editor.minimap.maxColumn": 10001 }"#).is_err());
    assert!(Settings::from_jsonc(r#"{ "editor.minimap.maxColumn": -1 }"#).is_err());
    assert!(Settings::from_jsonc(r#"{ "editor.minimap.scale": 1.5 }"#).is_err());

    let mut unchanged = Settings::default();
    let bad_scale =
        SettingsPatch::from_jsonc(r#"{ "editor.minimap.scale": 4 }"#).expect("parse invalid scale");
    assert!(unchanged.apply_patch(bad_scale).is_err());
    assert_eq!(unchanged.editor_minimap_scale, 1);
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
    assert_eq!(themes.len(), 10);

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
    assert_eq!(parse_hex_color("#猫"), None);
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
fn theme_file_includes_merge_relative_base_before_child_overrides() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let nested = tmp.path().join("nested");
    std::fs::create_dir(&nested).expect("mkdir nested");

    let grandbase_path = tmp.path().join("grandbase.json");
    let base_path = tmp.path().join("base.json");
    let child_path = nested.join("child.json");
    std::fs::write(
        &grandbase_path,
        r##"{
            "name": "Grandbase",
            "type": "dark",
            "colors": {
                "editor.background": "#010101",
                "sideBar.background": "#020202",
                "editor.foreground": "#030303"
            },
            "tokenColors": [
                { "scope": "string", "settings": { "foreground": "#040404" } },
                { "scope": "comment", "settings": { "foreground": "#050505" } }
            ]
        }"##,
    )
    .expect("write grandbase");
    std::fs::write(
        &base_path,
        r##"{
            "name": "Base",
            "include": "./grandbase.json",
            "colors": {
                "editor.background": "#101010",
                "sideBar.background": "#202020"
            },
            "tokenColors": [
                { "scope": "comment", "settings": { "foreground": "#404040", "fontStyle": "italic" } }
            ]
        }"##,
    )
    .expect("write base");
    std::fs::write(
        &child_path,
        r##"{
            "name": "Child",
            "include": "../base.json",
            "colors": {
                "editor.background": "#606060",
                "activityBar.background": "#707070"
            },
            "tokenColors": [
                { "scope": "comment", "settings": { "foreground": "#808080" } }
            ]
        }"##,
    )
    .expect("write child");

    let theme = load_theme_from_file(&child_path).expect("load included theme");
    assert_eq!(theme.name, "Child");
    assert_eq!(theme.colors.editor_bg, "#606060");
    assert_eq!(theme.colors.side_bar_bg, "#202020");
    assert_eq!(theme.colors.editor_fg, "#030303");
    assert_eq!(theme.colors.activity_bar_bg, "#707070");
    assert_eq!(theme.raw_color("editor.background"), Some("#606060"));
    assert_eq!(theme.raw_color("sideBar.background"), Some("#202020"));
    assert_eq!(theme.token_colors.comment, "#808080");
    assert_eq!(theme.token_colors.string, "#040404");
    assert!(theme.token_colors.styles.comment.italic);
    assert_eq!(theme.raw_token_rules.len(), 4);
    assert_eq!(theme.raw_token_rules[0].foreground.as_deref(), Some("#040404"));
    assert_eq!(theme.raw_token_rules[3].foreground.as_deref(), Some("#808080"));
}

#[test]
fn theme_file_include_cycles_are_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let a_path = tmp.path().join("a.json");
    let b_path = tmp.path().join("b.json");
    std::fs::write(&a_path, r#"{ "include": "b.json" }"#).expect("write a");
    std::fs::write(&b_path, r#"{ "include": "a.json" }"#).expect("write b");

    let error = load_theme_from_file(&a_path).expect_err("cycle should fail");
    let message = error.to_string();
    assert!(message.contains("cycle"), "unexpected error: {message}");
    assert!(message.contains("a.json"), "missing cycle path: {message}");
    assert!(message.contains("b.json"), "missing cycle path: {message}");
}

#[test]
fn theme_file_include_missing_file_has_path_context() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let child_path = tmp.path().join("child.json");
    std::fs::write(&child_path, r#"{ "include": "missing/base.json" }"#).expect("write child");

    let error = load_theme_from_file(&child_path).expect_err("missing include should fail");
    let message = error.to_string();
    assert!(message.contains("include"), "unexpected error: {message}");
    assert!(message.contains("missing"), "missing resolved path: {message}");
    assert!(message.contains("base.json"), "missing include name: {message}");
}

#[test]
fn vscode_color_mappings_cover_existing_typed_fields() {
    let builtin = ColorTheme::dark_modern();
    let builtin_expected = [
        ("commandCenter.background", "#242424"),
        ("commandCenter.border", "#3C3C3C"),
        ("sideBarSectionHeader.background", "#181818"),
        ("panelTitle.activeForeground", "#CCCCCC"),
        ("panelTitle.inactiveForeground", "#9D9D9D"),
        ("panelTitle.activeBorder", "#0078D4"),
        ("editorHint.foreground", "#EEEEEEB3"),
        ("editorBracketHighlight.foreground1", "#FFD700"),
        ("editorBracketHighlight.foreground2", "#DA70D6"),
        ("editorBracketHighlight.foreground3", "#179FFF"),
        ("scrollbarSlider.background", "#79797966"),
        ("scrollbarSlider.hoverBackground", "#646464B3"),
    ];
    for (key, expected) in builtin_expected {
        assert_eq!(builtin.raw_color(key), Some(expected), "built-in raw color {key}");
    }

    let json = r##"{
        "name": "Mapped Colors",
        "type": "dark",
        "colors": {
            "commandCenter.background": "#101010",
            "commandCenter.border": "#111111",
            "sideBarSectionHeader.background": "#121212",
            "panelTitle.activeForeground": "#131313",
            "panelTitle.inactiveForeground": "#141414",
            "panelTitle.activeBorder": "#151515",
            "editorHint.foreground": "#161616",
            "editorBracketHighlight.foreground1": "#171717",
            "editorBracketHighlight.foreground2": "#181818",
            "editorBracketHighlight.foreground3": "#191919",
            "scrollbarSlider.background": "#1A1A1A80",
            "scrollbarSlider.hoverBackground": "#1B1B1BB3",
        }
    }"##;
    let theme = load_theme_from_json(json).expect("load theme with mapped colors");

    assert_eq!(theme.colors.command_center_bg, "#101010");
    assert_eq!(theme.colors.command_center_border, "#111111");
    assert_eq!(theme.colors.side_bar_section_header_bg, "#121212");
    assert_eq!(theme.colors.panel_title_active_fg, "#131313");
    assert_eq!(theme.colors.panel_title_inactive_fg, "#141414");
    assert_eq!(theme.colors.panel_title_active_border, "#151515");
    assert_eq!(theme.colors.hint_fg, "#161616");
    assert_eq!(theme.colors.bracket_pair_1, "#171717");
    assert_eq!(theme.colors.bracket_pair_2, "#181818");
    assert_eq!(theme.colors.bracket_pair_3, "#191919");
    assert_eq!(theme.colors.scrollbar_slider_bg, "#1A1A1A80");
    assert_eq!(theme.colors.scrollbar_slider_hover_bg, "#1B1B1BB3");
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

    for bad in ["", "ctrl+", "ctrl+ ", "ctrl+++a", "++", "ctrl+a+b", "a++"] {
        assert!(KeyChord::parse(bad).is_err(), "{bad:?}");
    }
    assert_eq!(KeyChord::parse("+").unwrap().key, "+");
    let plus = KeyChord::parse("ctrl++").unwrap();
    assert_eq!(plus.key, "+");
    assert!(plus.modifiers.ctrl);
}

#[test]
fn advanced_lsp_default_keybindings_use_editor_context() {
    use vsr_config::ContextKeys;

    let primary = Modifiers {
        ctrl: !cfg!(target_os = "macos"),
        meta: cfg!(target_os = "macos"),
        ..Modifiers::none()
    };
    let matcher = KeybindingMatcher::with_defaults();
    let editor = ContextKeys::new().with_bool("editorTextFocus", true);
    let terminal =
        ContextKeys::new().with_bool("editorTextFocus", false).with_bool("terminalFocus", true);
    let cases = [
        (KeyEventSpec::new(Modifiers::none(), "f2"), "editor.action.rename"),
        (KeyEventSpec::new(Modifiers::none(), "f12"), "editor.action.revealDefinition"),
        (
            KeyEventSpec::new(Modifiers { alt: true, ..Modifiers::none() }, "f12"),
            "editor.action.peekDefinition",
        ),
        (KeyEventSpec::new(primary, "f12"), "editor.action.goToImplementation"),
        (
            KeyEventSpec::new(Modifiers { shift: true, ..primary }, "f12"),
            "editor.action.peekImplementation",
        ),
        (
            KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "."),
            "editor.action.quickFix",
        ),
        (
            KeyEventSpec::new(Modifiers { shift: true, ..Modifiers::none() }, "f12"),
            "editor.action.findReferences",
        ),
        (
            KeyEventSpec::new(Modifiers { ctrl: true, shift: true, ..Modifiers::none() }, "o"),
            "workbench.action.gotoSymbol",
        ),
        (
            KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "t"),
            "workbench.action.showAllSymbols",
        ),
    ];
    for (event, command) in cases {
        assert_eq!(
            matcher.match_chords_with_context(std::slice::from_ref(&event), &editor),
            Some(&CommandId::from_static(command))
        );
    }
    // All advanced LSP commands must not fire while a terminal owns the keyboard.
    for event in [
        KeyEventSpec::new(primary, "f12"),
        KeyEventSpec::new(Modifiers { shift: true, ..primary }, "f12"),
        KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "t"),
        KeyEventSpec::new(Modifiers::none(), "f2"),
        KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "."),
        KeyEventSpec::new(Modifiers { shift: true, ..Modifiers::none() }, "f12"),
        KeyEventSpec::new(Modifiers { ctrl: true, shift: true, ..Modifiers::none() }, "o"),
    ] {
        assert_eq!(
            matcher.match_chords_with_context(std::slice::from_ref(&event), &terminal),
            None
        );
    }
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

#[test]
fn semantic_token_selector_parsing_subset() {
    use vsr_config::theme::SemanticTokenSelector as S;

    let sel = S::parse("variable").expect("parse simple token type");
    assert_eq!(sel.language, None);
    assert_eq!(sel.token_type.as_deref(), Some("variable"));
    assert!(sel.modifiers.is_empty());
    assert!(sel.excluded_modifiers.is_empty());

    let sel = S::parse("variable.readonly").expect("parse token type + modifier");
    assert_eq!(sel.language, None);
    assert_eq!(sel.token_type.as_deref(), Some("variable"));
    assert_eq!(sel.modifiers, vec!["readonly".to_owned()]);

    let sel = S::parse("java.variable.readonly").expect("parse language + token + modifier");
    assert_eq!(sel.language.as_deref(), Some("java"));
    assert_eq!(sel.token_type.as_deref(), Some("variable"));
    assert_eq!(sel.modifiers, vec!["readonly".to_owned()]);

    let sel = S::parse("rust.macro").expect("parse language + token");
    assert_eq!(sel.language.as_deref(), Some("rust"));
    assert_eq!(sel.token_type.as_deref(), Some("macro"));

    let sel = S::parse("*.declaration").expect("parse language wildcard");
    assert_eq!(sel.language, None);
    assert_eq!(sel.token_type.as_deref(), Some("declaration"));

    let sel = S::parse("*").expect("parse match-all");
    assert_eq!(sel.language, None);
    assert_eq!(sel.token_type, None);

    let sel = S::parse("variable.!readonly").expect("parse excluded modifier");
    assert_eq!(sel.token_type.as_deref(), Some("variable"));
    assert!(sel.modifiers.is_empty());
    assert_eq!(sel.excluded_modifiers, vec!["readonly".to_owned()]);

    // Malformed selectors parse to None.
    assert!(S::parse("").is_none());
    assert!(S::parse("   ").is_none());
    assert!(S::parse(".").is_none());
    assert!(S::parse("a..b").is_none());
    assert!(S::parse("!readonly").is_none());
    assert!(S::parse("variable.!").is_none());
}

#[test]
fn semantic_token_colors_parse_preserve_raw_values_and_resolve() {
    use vsr_config::theme::SemanticTokenColor;

    let json = r##"{
        "name": "Semantic Dark",
        "type": "dark",
        "semanticTokenColors": {
            "variable": "#111111",
            "variable.readonly": { "foreground": "#222222", "fontStyle": "italic" },
            "*.declaration": "#333333",
            "rust.macro": null
        }
    }"##;

    let theme = load_theme_from_json(json).expect("load theme");

    // Raw JSON values are preserved exactly.
    assert_eq!(theme.raw_semantic_token_colors["variable"], json!("#111111"));
    assert_eq!(
        theme.raw_semantic_token_colors["variable.readonly"],
        json!({ "foreground": "#222222", "fontStyle": "italic" })
    );
    assert_eq!(theme.raw_semantic_token_colors["*.declaration"], json!("#333333"));
    assert_eq!(theme.raw_semantic_token_colors["rust.macro"], json!(null));

    assert_eq!(
        theme.semantic_token_color(None, "variable", &[]),
        Some(SemanticTokenColor::Foreground("#111111".to_owned()))
    );
    assert_eq!(
        theme.semantic_token_color(None, "variable", &["readonly"]),
        Some(SemanticTokenColor::Settings {
            foreground: Some("#222222".to_owned()),
            font_style: Some("italic".to_owned()),
        })
    );
    assert_eq!(
        theme.semantic_token_color(Some("java"), "declaration", &[]),
        Some(SemanticTokenColor::Foreground("#333333".to_owned()))
    );
    assert_eq!(
        theme.semantic_token_color(Some("rust"), "macro", &[]),
        Some(SemanticTokenColor::Clear)
    );
    // Language-specific rule does not match a different language.
    assert_eq!(theme.semantic_token_color(Some("python"), "macro", &[]), None);
    assert_eq!(theme.semantic_token_color(None, "function", &[]), None);
}

#[test]
fn semantic_token_selector_precedence_is_specificity_based_and_order_independent() {
    use vsr_config::theme::SemanticTokenColor;

    // Same rules, different JSON key orders must resolve identically.
    let rules_a = r##"{
        "variable": "#000001",
        "variable.readonly": "#000002",
        "rust.variable": "#000004",
        "*.declaration": "#000003"
    }"##;
    let rules_b = r##"{
        "*.declaration": "#000003",
        "rust.variable": "#000004",
        "variable.readonly": "#000002",
        "variable": "#000001"
    }"##;
    let load = |rules: &str| {
        let json = format!(r#"{{"name":"P","semanticTokenColors":{rules}}}"#);
        load_theme_from_json(&json).expect("load theme")
    };
    let theme_a = load(rules_a);
    let theme_b = load(rules_b);
    assert_eq!(theme_a.raw_semantic_token_colors, theme_b.raw_semantic_token_colors);

    for theme in [&theme_a, &theme_b] {
        // Exact language beats exact token + more modifiers: (1,1,0) > (0,1,1).
        assert_eq!(
            theme.semantic_token_color(Some("rust"), "variable", &["readonly"]),
            Some(SemanticTokenColor::Foreground("#000004".to_owned()))
        );
        // Token + modifier beats plain token type.
        assert_eq!(
            theme.semantic_token_color(Some("python"), "variable", &["readonly"]),
            Some(SemanticTokenColor::Foreground("#000002".to_owned()))
        );
        // Plain token type matches when no modifier is present.
        assert_eq!(
            theme.semantic_token_color(Some("python"), "variable", &[]),
            Some(SemanticTokenColor::Foreground("#000001".to_owned()))
        );
        // Language-wildcard selector matches any language.
        assert_eq!(
            theme.semantic_token_color(Some("python"), "declaration", &[]),
            Some(SemanticTokenColor::Foreground("#000003".to_owned()))
        );
        assert_eq!(theme.semantic_token_color(Some("python"), "other", &[]), None);
    }
}

#[test]
fn semantic_token_selector_ties_break_deterministically() {
    use vsr_config::theme::SemanticTokenColor;

    let json = r##"{
        "semanticTokenColors": {
            "variable.readonly": "#00000a",
            "variable.!static": "#00000b"
        }
    }"##;
    let theme = load_theme_from_json(json).expect("load theme");

    // Both selectors have specificity (0,1,1) and both match; the
    // lexicographically smaller selector string ("variable.!static" <
    // "variable.readonly") wins, independent of JSON order.
    assert_eq!(
        theme.semantic_token_color(None, "variable", &["readonly"]),
        Some(SemanticTokenColor::Foreground("#00000b".to_owned()))
    );
    // With `static` present, `variable.!static` is excluded and the other rule wins.
    assert_eq!(
        theme.semantic_token_color(None, "variable", &["readonly", "static"]),
        Some(SemanticTokenColor::Foreground("#00000a".to_owned()))
    );
}

#[test]
fn semantic_token_colors_include_inheritance_merges_and_resolves() {
    use vsr_config::theme::SemanticTokenColor;

    let tmp = tempfile::tempdir().expect("tempdir");
    let base_path = tmp.path().join("base.json");
    let child_path = tmp.path().join("child.json");
    std::fs::write(
        &base_path,
        r##"{
            "name": "Base",
            "semanticTokenColors": {
                "variable": "#101010",
                "rust.variable": "#202020"
            }
        }"##,
    )
    .expect("write base");
    std::fs::write(
        &child_path,
        r##"{
            "name": "Child",
            "include": "./base.json",
            "semanticTokenColors": {
                "variable": "#303030",
                "python.variable": "#404040"
            }
        }"##,
    )
    .expect("write child");

    let theme = load_theme_from_file(&child_path).expect("load child theme");
    assert_eq!(theme.raw_semantic_token_colors.len(), 3);
    // Child overrides the same selector key from the base theme.
    assert_eq!(theme.raw_semantic_token_colors["variable"], json!("#303030"));
    assert_eq!(theme.raw_semantic_token_colors["rust.variable"], json!("#202020"));
    assert_eq!(theme.raw_semantic_token_colors["python.variable"], json!("#404040"));

    assert_eq!(
        theme.semantic_token_color(None, "variable", &[]),
        Some(SemanticTokenColor::Foreground("#303030".to_owned()))
    );
    // The base theme's more specific rule still beats the child's less specific one.
    assert_eq!(
        theme.semantic_token_color(Some("rust"), "variable", &[]),
        Some(SemanticTokenColor::Foreground("#202020".to_owned()))
    );
    assert_eq!(
        theme.semantic_token_color(Some("python"), "variable", &[]),
        Some(SemanticTokenColor::Foreground("#404040".to_owned()))
    );
}

#[test]
fn semantic_token_colors_malformed_entries_are_preserved_but_ignored() {
    use vsr_config::theme::SemanticTokenColor;

    let json = r##"{
        "semanticTokenColors": {
            "variable": "#101010",
            "function": 42,
            "type": true,
            "namespace": ["#101010"],
            "bad..selector": "#202020",
            "": "#303030",
            "constant": { "foreground": 123 }
        }
    }"##;

    // Malformed entries must not fail the whole theme load.
    let theme = load_theme_from_json(json).expect("load theme with malformed entries");

    // Raw values are preserved exactly, including malformed ones.
    assert_eq!(theme.raw_semantic_token_colors["function"], json!(42));
    assert_eq!(theme.raw_semantic_token_colors["type"], json!(true));
    assert_eq!(theme.raw_semantic_token_colors["namespace"], json!(["#101010"]));
    assert_eq!(theme.raw_semantic_token_colors["bad..selector"], json!("#202020"));
    assert_eq!(theme.raw_semantic_token_colors[""], json!("#303030"));
    assert_eq!(theme.raw_semantic_token_colors["constant"], json!({ "foreground": 123 }));

    // Well-formed entries still resolve.
    assert_eq!(
        theme.semantic_token_color(None, "variable", &[]),
        Some(SemanticTokenColor::Foreground("#101010".to_owned()))
    );
    // Malformed values and malformed selectors never match during resolution.
    assert_eq!(theme.semantic_token_color(None, "function", &[]), None);
    assert_eq!(theme.semantic_token_color(None, "type", &[]), None);
    assert_eq!(theme.semantic_token_color(None, "namespace", &[]), None);
    assert_eq!(theme.semantic_token_color(None, "constant", &[]), None);
}

#[test]
fn terminal_focus_does_not_match_editor_only_default_chords() {
    use vsr_config::ContextKeys;

    let matcher = KeybindingMatcher::with_defaults();

    let term_ctx =
        ContextKeys::new().with_bool("editorTextFocus", false).with_bool("terminalFocus", true);
    let editor_ctx =
        ContextKeys::new().with_bool("editorTextFocus", true).with_bool("terminalFocus", false);

    // Editor-only chords must NOT match when terminal is focused.
    let ctrl_z = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "z");
    let ctrl_y = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "y");
    let ctrl_shift_z =
        KeyEventSpec::new(Modifiers { ctrl: true, shift: true, ..Modifiers::none() }, "z");
    let ctrl_a = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "a");
    let ctrl_s = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "s");
    let ctrl_f = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "f");
    let ctrl_h = KeyEventSpec::new(Modifiers { ctrl: true, ..Modifiers::none() }, "h");

    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_z), &term_ctx),
        None,
        "ctrl+z should not match when terminalFocus is true"
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_y), &term_ctx),
        None,
        "ctrl+y should not match when terminalFocus is true"
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_shift_z), &term_ctx),
        None,
        "ctrl+shift+z should not match when terminalFocus is true"
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_a), &term_ctx),
        None,
        "ctrl+a should not match when terminalFocus is true"
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_s), &term_ctx),
        None,
        "ctrl+s should not match when terminalFocus is true (XOFF must reach terminal)"
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_f), &term_ctx),
        (!cfg!(target_os = "macos"))
            .then(|| CommandId::from_static("workbench.action.terminal.focusFind"))
            .as_ref(),
        "only terminal Find may claim Ctrl+F on non-Mac terminals"
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_h), &term_ctx),
        None,
        "ctrl+h should not match when terminalFocus is true"
    );

    // The same chords MUST match when the editor is focused.
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_z), &editor_ctx),
        Some(&CommandId::from_static("undo"))
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_y), &editor_ctx),
        Some(&CommandId::from_static("redo"))
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_shift_z), &editor_ctx),
        Some(&CommandId::from_static("redo"))
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_a), &editor_ctx),
        Some(&CommandId::from_static("editor.action.selectAll"))
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_s), &editor_ctx),
        Some(&CommandId::from_static("workbench.action.files.save"))
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_f), &editor_ctx),
        Some(&CommandId::from_static("actions.find"))
    );
    assert_eq!(
        matcher.match_chords_with_context(std::slice::from_ref(&ctrl_h), &editor_ctx),
        Some(&CommandId::from_static("editor.action.startFindReplaceAction"))
    );
}

#[test]
fn terminal_find_respects_alternate_screen_and_user_bindings() {
    let mut matcher = KeybindingMatcher::with_defaults();
    let mac = cfg!(target_os = "macos");
    let keys = [KeyEventSpec::new(Modifiers { ctrl: !mac, meta: mac, ..Modifiers::none() }, "f")];
    let shortcut = if mac { "cmd+f" } else { "ctrl+f" };
    let terminal = vsr_config::ContextKeys::new().with_bool("terminalFocus", true);
    let find = "workbench.action.terminal.focusFind";
    assert_eq!(
        matcher.match_chords_with_context(&keys, &terminal),
        Some(&CommandId::from_static(find))
    );
    let alternate = terminal.clone().with_bool("terminalAltBuffer", true);
    assert_eq!(matcher.match_chords_with_context(&keys, &alternate), None);
    matcher
        .extend_from_jsonc(&format!(r#"[{{"key":"{shortcut}", "command":"-{find}"}}]"#))
        .unwrap();
    assert_eq!(matcher.match_chords_with_context(&keys, &terminal), None);
    matcher
        .extend_from_jsonc(&format!(
            r#"[{{"key":"{shortcut}","command":"mine","when":"terminalFocus"}}]"#
        ))
        .unwrap();
    assert_eq!(
        matcher.match_chords_with_context(&keys, &terminal),
        Some(&CommandId::from_static("mine"))
    );
}

#[test]
fn resolve_semantic_token_color_free_function_matches_method() {
    use std::collections::BTreeMap;
    use vsr_config::theme::{resolve_semantic_token_color, SemanticTokenColor};

    let mut rules = BTreeMap::new();
    rules.insert("variable".to_owned(), json!("#101010"));
    rules.insert("*".to_owned(), json!("#202020"));

    assert_eq!(
        resolve_semantic_token_color(&rules, None, "variable", &[]),
        Some(SemanticTokenColor::Foreground("#101010".to_owned()))
    );
    // `*` match-all rule is less specific than an exact token type.
    assert_eq!(
        resolve_semantic_token_color(&rules, Some("rust"), "function", &[]),
        Some(SemanticTokenColor::Foreground("#202020".to_owned()))
    );
    assert_eq!(resolve_semantic_token_color(&BTreeMap::new(), None, "variable", &[]), None);
}

#[test]
fn workbench_color_overrides_use_active_theme_and_ignore_invalid_values() {
    let mut theme = vsr_config::find_theme("Orchid");
    let settings = serde_json::json!({"workbench.colorCustomizations":{
    "editor.background":"#202020","editor.foreground":"#eeeeee",
    "[Orchid]":{"editor.background":"#123456","editor.foreground":"#猫"},
    "[Glacier]":{"editor.background":"#ffffff"}
    }});
    theme.customize(settings.as_object().unwrap());
    assert_eq!(theme.colors.editor_bg, "#123456");
    assert_eq!(theme.raw_color("editor.background"), Some("#123456"));
    assert_eq!(theme.raw_color("editor.foreground"), Some("#eeeeee"));
}

#[test]
fn conditional_file_exclusions_round_trip_without_enabling_their_globs() {
    let settings = Settings::from_jsonc(
        r#"{
        "files.exclude": {
           "generated": true,
           "**/*.map": false,
           "**/*.js": {"when":"$(basename).ts"},
        }
    }"#,
    )
    .expect("sibling rule");
    assert_eq!(settings.active_exclude_globs(), vec!["generated"]);
    assert_eq!(settings.sibling_exclude_globs(), vec![("**/*.js".into(), "$(basename).ts".into())]);
    let value = serde_json::to_value(&settings).expect("settings serialize");
    assert_eq!(
        value["files.exclude"],
        json!({
            "generated":true, "**/*.map":false, "**/*.js":{"when":"$(basename).ts"}
        })
    );
    for invalid in [json!({"when":true}), json!({}), json!({"when":"x", "other":1}), json!("yes")] {
        let input = json!({"files.exclude":{"*.js":invalid}}).to_string();
        assert!(Settings::from_jsonc(&input).is_err(), "{input}");
    }
}

#[test]
fn jsonc_rejects_unterminated_block_comments() {
    for raw in [
        r#"{"a": 1, /*/ "b": 2}"#,
        r#"{"a": 1} /*/"#,
        "/*/",
        "{} /*",
        "/*
",
    ] {
        assert!(vsr_config::parse_jsonc_value(raw).is_err(), "{raw:?}");
    }
    assert!(vsr_config::parse_jsonc_value(r#"{"a":"/*/"} /**/"#).is_ok());
}

#[test]
fn extension_theme_checks_manifest_and_nested_includes() -> std::io::Result<()> {
    use std::{fs, path::Path};
    use vsr_config::load_extension_theme;

    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("extension");
    fs::create_dir_all(root.join("themes"))?;
    let outside = tmp.path().join("outside.json");
    fs::write(&outside, "{}")?;
    fs::write(root.join("base.json"), r##"{"colors":{"editor.background":"#112233"}}"##)?;
    let entry = Path::new("./themes/child.json");
    fs::write(root.join(entry), r#"{"include":"../base.json"}"#)?;
    let theme = load_extension_theme(&root, entry).expect("relative include inside extension");
    assert_eq!(theme.colors.editor_bg, "#112233");
    assert!(load_extension_theme(&root, Path::new("../outside.json")).is_err());
    assert!(load_extension_theme(&root, &root.join("base.json")).is_err());
    assert!(load_extension_theme(&root, Path::new("themes")).is_err());
    for invalid in [json!("../outside.json"), json!(outside)] {
        fs::write(root.join("base.json"), json!({"include":invalid}).to_string())?;
        assert!(load_extension_theme(&root, entry).is_err());
    }
    #[cfg(unix)]
    {
        fs::remove_file(root.join("base.json"))?;
        std::os::unix::fs::symlink(&outside, root.join("base.json"))?;
        assert!(load_extension_theme(&root, entry).is_err());
        assert!(load_extension_theme(&root, Path::new("base.json")).is_err());
    }
    Ok(())
}

#[test]
fn extension_theme_limits_total_bytes_and_include_depth() -> std::io::Result<()> {
    use std::{fs, path::Path};
    use vsr_config::load_extension_theme;

    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let entry = Path::new("0.json");
    fs::write(root.join(entry), r#"{"include":"1.json"}"#)?;
    fs::write(root.join("1.json"), format!("{{}}{}", " ".repeat(4 * 1024 * 1024 - 2)))?;
    let error = load_extension_theme(root, entry).expect_err("combined byte limit");
    assert!(error.to_string().contains("4 MiB"));
    for i in 1..16 {
        fs::write(
            root.join(format!("{i}.json")),
            json!({"include": format!("{}.json", i + 1)}).to_string(),
        )?;
    }
    fs::write(root.join("16.json"), "{}")?;
    let error = load_extension_theme(root, entry).expect_err("include depth limit");
    assert!(error.to_string().contains("16 files"));
    assert!(load_extension_theme(root, Path::new("1.json")).is_ok());
    Ok(())
}

#[test]
fn loaders_bound_file_sizes_and_preserve_missing_defaults() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("input.json");
    assert!(Settings::load_from_file(&path).is_ok());
    assert!(matches!(Settings::default().merge_from_file(&path), Ok(false)));
    assert!(vsr_config::load_keybindings(&path).is_ok());
    let mut text = " ".repeat(vsr_config::MAX_CONFIG_BYTES as usize - 2);
    text.push_str("{}");
    std::fs::write(&path, &text)?;
    assert!(Settings::load_from_file(&path).is_ok());
    text.push(' ');
    std::fs::write(&path, &text)?;
    assert!(Settings::load_from_file(&path).is_err());
    assert!(Settings::default().merge_from_file(&path).is_err());
    std::fs::write(&path, text.replace("{}", "[]"))?;
    assert!(vsr_config::load_keybindings(&path).is_err());
    std::fs::write(&path, format!("{}{{}}", " ".repeat(4 * 1024 * 1024)))?;
    assert!(load_snippets_dir(tmp.path()).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn loaders_refuse_linked_files_and_theme_includes() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("linked.json");
    let target = tmp.path().join("target");
    std::fs::write(&target, "{}")?;
    std::os::unix::fs::symlink(&target, &path)?;
    assert!(Settings::load_from_file(&path).is_err());
    assert!(Settings::default().merge_from_file(&path).is_err());
    assert!(load_snippets_dir(tmp.path()).is_err());
    assert!(load_theme_from_file(&path).is_err());
    let child = tmp.path().join("child.json");
    std::fs::write(&child, r#"{"include":"linked.json"}"#)?;
    assert!(load_theme_from_file(&child).is_err());
    std::fs::write(&target, "[]")?;
    assert!(vsr_config::load_keybindings(&path).is_err());
    Ok(())
}
