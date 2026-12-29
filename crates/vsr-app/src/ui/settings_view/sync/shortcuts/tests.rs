use super::*;
use crate::ui::settings_view::{tests::click, Page, Scopes};
use serde_json::json;
use std::{fs, path::Path};
use vsr_config::{ContextKeys, KeyEventSpec, Modifiers};
use vsr_core::AppPaths;

fn paths(temp: &Path) -> Result<AppPaths> {
    let paths =
        AppPaths::from_root_dirs(temp.join("config"), temp.join("data"), temp.join("cache"));
    paths.ensure_dirs()?;
    Ok(paths)
}

fn load(paths: AppPaths) -> Result<(VsrAppState, Document)> {
    let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let scopes = Scopes::for_state(&state);
    let doc = scopes.open(&scopes.user);
    Ok((state, doc))
}

fn sample() -> Vec<u8> {
    serde_json::to_vec(&json!({"format":FORMAT,"shortcuts":[
        {"key":"ctrl+alt+j","command":"actions.find","when":"editorTextFocus"}
    ]}))
    .unwrap()
}

#[test]
fn shortcut_sync_roundtrip_between_profiles_preserves_jsonc_and_skips_private_rules() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let first = paths(temp.path())?;
    let second = first.create_profile("Работа")?;
    let file = temp.path().join(format!("Клавиши{SUFFIX}"));
    let source = r#"[
        // private comment
        {"key":"ctrl+k ctrl+q","command":"workbench.action.quickOpen","when":"editorTextFocus && editorLangId == 'rust'"},
        {"key":"ctrl+alt+j","command":"actions.find"},
        {"key":"ctrl+p","command":"-workbench.action.quickOpen"},
        {"key":"ctrl+r","command":"workbench.action.tasks.runTask"},
        {"key":"ctrl+u","command":"private.extension"},
        {"key":"ctrl+h","command":"actions.find","args":"private"},
        {"key":"ctrl+g","command":"actions.find","when":"resourcePath == '/private'"},
        {"key":"ctrl+alt+p","command":"actions.find"},
        {"key":"ctrl+alt+p","command":"-actions.find"},
    ]"#;
    fs::write(first.keybindings_path(), source)?;
    let (a, doc) = load(first.clone())?;
    let mut export = Review::open(&a, &doc, file.clone(), true)?;
    assert_eq!(export.skipped, 7);
    assert_eq!(export.rows().len(), 2);
    assert!(export.apply(&a, &doc).is_err());
    assert!(!file.exists());
    export.selected.insert(0);
    assert!(export.apply(&a, &doc)?.is_none());
    let bytes = fs::read(&file)?;
    let rules = decode(&bytes)?;
    assert_eq!(rules.len(), 1);
    assert!(!std::str::from_utf8(&bytes)?.contains("private"));
    let original="\u{feff}[\r\n    // keep this comment\r\n    {\"key\":\"alt+j\",\"command\":\"private.extra\",\"args\":[1]} // keep last\r\n]\r\n";
    fs::write(second.keybindings_path(), original)?;
    let (mut b, other) = load(second.clone())?;
    let mut import = Review::open(&b, &other, file.clone(), false)?;
    import.selected.insert(0);
    b.keybindings = import.apply(&b, &other)?.unwrap();
    assert_eq!(
        fs::read_to_string(second.keybindings_path())?,
        original.replace("} // keep last", "}, // keep last").replace(
            "\r\n]\r\n",
            &format!("\r\n    {}\r\n]\r\n", serde_json::to_string(&rules[0])?)
        )
    );
    assert_eq!(fs::read(&file)?, bytes);
    assert_eq!(b.keybindings, vsr_config::load_keybindings(&second.keybindings_path())?);
    let ctrl = Modifiers { ctrl: true, ..Default::default() };
    let keys = [KeyEventSpec::new(ctrl, "k"), KeyEventSpec::new(ctrl, "q")];
    let context =
        ContextKeys::new().with_bool("editorTextFocus", true).with_str("editorLangId", "rust");
    assert_eq!(
        b.keybindings.match_chords_with_context(&keys, &context).unwrap().as_str(),
        "workbench.action.quickOpen"
    );
    let again = Review::open(&b, &other, file.clone(), false)?;
    assert_eq!(again.rows()[0].status, Status::Present);
    let mut update = Review::open(&a, &doc, file.clone(), false)?;
    update.direction = Direction::Export;
    update.selected.insert(1);
    update.apply(&a, &doc)?;
    assert_eq!(decode(&fs::read(file)?)?.len(), 2);
    assert_eq!(fs::read_to_string(first.keybindings_path())?, source);
    Ok(())
}

#[test]
fn shortcut_sync_rejects_foreign_commands_conditions_comments_and_duplicate_fields() {
    for row in [
        r#"{"key":"ctrl+j","command":"workbench.action.terminal.new"}"#,
        r#"{"key":"ctrl+j","command":"workbench.action.tasks.runTask"}"#,
        r#"{"key":"ctrl+j","command":"git.push"}"#,
        r#"{"key":"ctrl+j","command":"private.extension"}"#,
        r#"{"key":"ctrl+j","command":"-actions.find"}"#,
        r#"{"key":"ctrl+j","command":"actions.find","args":null}"#,
        r#"{"key":"ctrl+j","command":"actions.find","when":null}"#,
        r#"{"key":"ctrl+j","command":"actions.find","when":"editorTextFocus || resourcePath == 'x'"}"#,
        r#"{"key":"ctrl+j","command":"actions.find","when":"editorTextFocus &&"}"#,
        r#"{"key":"ctrl+j","command":"actions.find","command":"actions.find"}"#,
        r#"{"key":"ctrl+j","\u006bey":"ctrl+z","command":"actions.find"}"#,
        r#"{"key":"ctrl+unknown","command":"actions.find"}"#,
        r#"{"key":"ctrl+j ctrl+g ctrl+p","command":"actions.find"}"#,
        r#"{"key":"a","command":"actions.find"}"#,
        r#"{"key":"ctrl+x","command":"actions.find"}"#,
        r#"/* note */ {"key":"ctrl+j","command":"actions.find"}"#,
        r#"["ctrl+j","actions.find"]"#,
    ] {
        let payload = format!(r#"{{"format":"{FORMAT}","shortcuts":[{row}]}}"#);
        assert!(decode(payload.as_bytes()).is_err(), "accepted {payload}");
    }
    let valid = String::from_utf8(sample()).unwrap();
    for invalid in [
        valid.replace(FORMAT, "vsrustium.editor-settings.v1"),
        valid.replacen('{', &format!(r#"{{"format":"{FORMAT}","#), 1),
        valid.replacen('{', r#"{"unknown":true,"#, 1),
        format!("// comment\n{valid}"),
        format!("{}{}", " ".repeat(FILE_LIMIT as usize), valid),
    ] {
        assert!(decode(invalid.as_bytes()).is_err());
    }
    let one = decode(&sample()).unwrap().remove(0);
    assert!(encode(&vec![one; MAX_RULES + 1]).is_err());
}

#[test]
fn shortcut_sync_filters_clipboard_on_every_step_for_import_and_export() -> Result<()> {
    let rule = |key: &str| json!({"key":key,"command":"actions.find"});
    let payload = |key: &str| serde_json::to_vec(&json!({"format":FORMAT,"shortcuts":[rule(key)]}));
    let mut local = Vec::new();
    for key in [
        "ctrl+x",
        "ctrl+c",
        "ctrl+v",
        "cmd+x",
        "cmd+c",
        "cmd+v",
        "ctrl+alt+x",
        "cmd+option+c",
        "control+shift+v",
        "ctrl+insert",
        "shift+insert",
        "shift+delete",
        "ctrl+shift+delete",
        "cut",
        "copy",
        "paste",
    ] {
        let sequence = format!("ctrl+alt+j {key}");
        for binding in [key, sequence.as_str()] {
            assert!(decode(&payload(binding)?).is_err(), "accepted {binding}");
        }
        local.push(rule(&sequence));
    }
    // Keep other Ctrl+Alt combinations and printable second steps available.
    for binding in ["ctrl+alt+j", "alt+v", "ctrl+k x", "ctrl+k ctrl+alt+j"] {
        assert!(decode(&payload(binding)?).is_ok(), "rejected {binding}");
    }

    let skipped = local.len();
    let valid = "ctrl+alt+j ctrl+p";
    local.push(rule(valid));
    let temp = tempfile::tempdir()?;
    let profile = paths(temp.path())?;
    fs::write(profile.keybindings_path(), serde_json::to_vec(&local)?)?;
    let (state, doc) = load(profile)?;
    let file = temp.path().join(format!("safe{SUFFIX}"));
    let mut export = Review::open(&state, &doc, file.clone(), true)?;
    assert_eq!(export.skipped, skipped);
    assert_eq!(export.rows().len(), 1);
    export.selected.insert(0);
    assert!(export.apply(&state, &doc)?.is_none());
    assert_eq!(decode(&fs::read(file)?)?, decode(&payload(valid)?)?);
    Ok(())
}

#[test]
fn shortcut_sync_never_overrides_user_default_fallback_or_prefix_conflicts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = paths(temp.path())?;
    let file = temp.path().join(format!("conflict{SUFFIX}"));
    let original = r#"[
        {"key":"ctrl+alt+j","command":"actions.find"},
        {"key":"ctrl+alt+j","command":"private.extension"},
        {"key":"ctrl+alt+b","command":"-actions.find"}
    ]"#;
    fs::write(profile.keybindings_path(), original)?;
    let (state, doc) = load(profile.clone())?;
    let entries: Vec<_> = [
        "ctrl+alt+j",
        "ctrl+alt+b",
        "ctrl+k",
        "ctrl+q",
        "meta+p",
        "ctrl+p ctrl+j",
        "ctrl+alt+y",
        "ctrl+alt+y ctrl+j",
        "alt+r",
        "shift+alt+r",
        "alt+f ctrl+p",
        "alt+e",
        "alt+s",
        "alt+v",
        "alt+g",
        "alt+t",
        "alt+h",
        "alt+left",
        "alt+right",
        "alt+c",
        "alt+w",
    ]
    .iter()
    .map(|key| json!({"key":key,"command":"actions.find"}))
    .collect();
    fs::write(&file, serde_json::to_vec(&json!({"format":FORMAT,"shortcuts":entries}))?)?;
    let mut review = Review::open(&state, &doc, file, false)?;
    assert!(review.export.is_empty());
    for row in review.rows() {
        assert!(matches!(row.status, Status::Conflict(_)), "{} {:?}", row.rule.key, row.status);
    }
    review.selected.insert(0);
    assert!(review.apply(&state, &doc).is_err());
    assert_eq!(fs::read_to_string(profile.keybindings_path())?, original);
    for key in ["ctrl+alt+r", "alt+j", "ctrl+k alt+r"] {
        assert!(reserved_alt(&KeyChord::parse_sequence(key)?[0]).is_none(), "{key}");
    }
    Ok(())
}

#[test]
fn shortcut_sync_and_duplicate_never_revive_a_filtered_override() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = paths(temp.path())?;
    let file = temp.path().join(format!("active{SUFFIX}"));
    let source = r#"[
        {"key":"ctrl+alt+j","command":"actions.find","when":"editorTextFocus && !terminalFocus"},
        {"key":"ctrl+alt+j","command":"workbench.action.files.save","when":"editorTextFocus"}
    ]"#;
    fs::write(profile.keybindings_path(), source)?;
    let (state, doc) = load(profile.clone())?;
    let chord = KeyChord::parse("ctrl+alt+j")?;
    let key = KeyEventSpec::new(chord.modifiers, chord.key);
    let ctx = ContextKeys::new().with_bool("editorTextFocus", true);
    assert_eq!(
        state.keybindings.match_chords_with_context(&[key], &ctx).unwrap().as_str(),
        "workbench.action.files.save"
    );
    assert_eq!(duplicate_shortcuts(source.as_bytes())?, (vec![], 2));
    let mut empty = Review::open(&state, &doc, file.clone(), true)?;
    assert_eq!(empty.skipped, 2);
    assert!(empty.rows().is_empty());
    assert!(empty.apply(&state, &doc).is_err());
    empty.selected.insert(0);
    assert!(empty.apply(&state, &doc).is_err());
    assert!(!file.exists());

    let mut source: Vec<Value> = serde_json::from_str(source)?;
    source.push(json!({"key":"ctrl+alt+p","command":"actions.find"}));
    let bytes = serde_json::to_vec(&source)?;
    fs::write(profile.keybindings_path(), &bytes)?;
    let (state, doc) = load(profile.clone())?;
    let (copy, skipped) = duplicate_shortcuts(&bytes)?;
    assert_eq!(skipped, 2);
    assert_eq!(copy.len(), 1);
    assert_eq!(copy[0].key, "ctrl+alt+p");
    let mut export = Review::open(&state, &doc, file.clone(), true)?;
    assert_eq!(export.rows().len(), 1);
    export.selected.insert(0);
    fs::write(profile.keybindings_path(), b"[]")?;
    assert!(export.apply(&state, &doc).is_err());
    assert!(!file.exists());
    fs::write(profile.keybindings_path(), &bytes)?;
    let mut export = Review::open(&state, &doc, file.clone(), true)?;
    export.selected.insert(0);
    export.apply(&state, &doc)?;
    assert_eq!(decode(&fs::read(&file)?)?, copy);
    assert_eq!(fs::read(profile.keybindings_path())?, bytes);
    Ok(())
}

#[test]
fn shortcut_sync_index_preserves_first_conflict_order_and_duplicate_status() -> Result<()> {
    let mut source: Vec<Keybinding> = serde_json::from_value(json!([
        {"key":"ctrl+k ctrl+q","command":"actions.find"},
        {"key":"ctrl+k ctrl+q","command":"actions.find"},
        {"key":"ctrl+k ctrl+s","command":"actions.find"},
        {"key":"cmd+k ctrl+q","command":"workbench.action.quickOpen"},
        {"key":"ctrl+k","command":"workbench.action.gotoLine"},
        {"key":"ctrl+alt+j","command":"actions.find"},
        {"key":"ctrl+alt+j","command":"actions.find"},
        {"key":"ctrl+alt+p","command":"actions.find"},
        {"key":"ctrl+alt+p","command":"actions.find","when":"editorTextFocus"}
    ]))?;
    for _ in 0..source.len() {
        let rows = compare(source.clone(), &[])?;
        let compiled = source.iter().map(compiled).collect::<Result<Vec<_>>>()?;
        for (i, rule) in compiled.iter().enumerate() {
            let first = compiled.iter().find(|r| *r != rule && overlap(&r.chords, &rule.chords));
            let expected = if let Some(other) = first {
                let key = crate::keybindings::format_sequence(&other.chords);
                Status::Conflict(format!("{key} → {}", other.command))
            } else if compiled[..i].contains(rule) {
                Status::Present
            } else {
                Status::Add
            };
            assert_eq!(rows[i].status, expected);
        }
        source.rotate_left(1);
    }
    Ok(())
}

#[test]
fn duplicate_shortcuts_preserves_independent_contexts_and_checks_prefixes() -> Result<()> {
    let source = br#"[
        {"key":"ctrl+alt+j","command":"actions.find","when":"editorTextFocus"},
        {"key":"ctrl+alt+j","command":"private.extension","when":"terminalFocus"},
        {"key":"ctrl+alt+p","command":"actions.find","when":"editorLangId == 'rust'"},
        {"key":"ctrl+alt+p","command":"private.extension","when":"editorLangId == 'python'"},
        {"key":"ctrl+alt+b ctrl+q","command":"actions.find","when":"editorTextFocus"},
        {"key":"ctrl+alt+b","command":"private.extension","when":"!editorTextFocus"},
        {"key":"ctrl+alt+y ctrl+j","command":"actions.find","when":"editorTextFocus && !terminalFocus"},
        {"key":"ctrl+alt+y","command":"private.extension","when":"editorTextFocus"},
        {"key":"ctrl+alt+n","command":"actions.find"},
        {"key":"ctrl+alt+n","command":"private.extension"},
        {"key":"ctrl+alt+n","command":"-private.extension"}
    ]"#;
    let (copy, skipped) = duplicate_shortcuts(source)?;
    assert_eq!(skipped, 7);
    assert_eq!(
        copy.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
        ["ctrl+alt+j", "ctrl+alt+p", "ctrl+alt+b ctrl+q", "ctrl+alt+n"]
    );
    let same = json!({"key":"ctrl+alt+j","command":"actions.find"});
    let mut many = vec![same.clone(); MAX_LOCAL];
    let (copy, skipped) = duplicate_shortcuts(&serde_json::to_vec(&many)?)?;
    assert_eq!(skipped, MAX_LOCAL - 1);
    assert_eq!(serde_json::to_value(copy)?, json!([same]));
    many.push(same);
    assert!(duplicate_shortcuts(&serde_json::to_vec(&many)?).is_err());
    Ok(())
}

#[test]
fn shortcut_sync_rechecks_both_snapshots_locks_and_open_tabs() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = paths(temp.path())?;
    let file = temp.path().join(format!("test{SUFFIX}"));
    let path = profile.keybindings_path();
    let (mut state, doc) = load(profile)?;
    fs::write(&file, sample())?;
    let mut review = Review::open(&state, &doc, file.clone(), false)?;
    review.selected.insert(0);
    fs::write(&file, [sample(), vec![b' ']].concat())?;
    assert!(review.apply(&state, &doc).is_err());
    assert!(!path.exists());
    fs::write(&file, sample())?;
    fs::write(&path, "[/* changed */]")?;
    assert!(review.apply(&state, &doc).is_err());
    assert_eq!(fs::read_to_string(&path)?, "[/* changed */]");
    let mut fresh = Review::open(&state, &doc, file.clone(), false)?;
    fresh.selected.insert(0);
    for target in [&file, &path] {
        let guard = EditorWrite::try_begin(target)?;
        assert!(fresh.apply(&state, &doc).is_err());
        drop(guard);
        let tab = state.open_file(target).unwrap();
        state.active_doc_mut().unwrap().insert_text("unsaved");
        assert!(fresh.apply(&state, &doc).is_err());
        assert!(state.active_doc().unwrap().is_dirty());
        state.close_tab(tab);
    }
    assert_eq!(fs::read(&file)?, sample());
    assert_eq!(fs::read_to_string(path)?, "[/* changed */]");
    Ok(())
}

#[test]
fn shortcut_sync_never_replaces_an_existing_or_racing_file() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = paths(temp.path())?;
    let file = temp.path().join(format!("test{SUFFIX}"));
    let source = r#"[{"key":"ctrl+alt+j","command":"actions.find"}]"#;
    fs::write(profile.keybindings_path(), source)?;
    let (state, doc) = load(profile.clone())?;
    for wrong in ["settings.json", "old.vsrustium-settings.json", SUFFIX] {
        assert!(Review::open(&state, &doc, temp.path().join(wrong), true).is_err());
    }
    let mut new = Review::open(&state, &doc, file.clone(), true)?;
    new.selected.insert(0);
    let private = b"// local note\n[]";
    fs::write(&file, private)?;
    assert!(new.apply(&state, &doc).is_err());
    assert!(Review::open(&state, &doc, file.clone(), true).is_err());
    assert!(Review::open(&state, &doc, file.clone(), false).is_err());
    assert_eq!(fs::read(&file)?, private);
    fs::write(&file, sample())?;
    fs::write(
        profile.keybindings_path(),
        r#"[{"key":"ctrl+j","command":"actions.find","command":"actions.find"}]"#,
    )?;
    assert!(Review::open(&state, &doc, file.clone(), false).is_err());
    assert_eq!(fs::read(file)?, sample());
    Ok(())
}

#[test]
fn shortcut_sync_narrow_preview_requires_confirmation_then_updates_live_matcher() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = paths(temp.path())?;
    let file = temp.path().join(format!("test{SUFFIX}"));
    let path = profile.keybindings_path();
    let (mut state, _) = load(profile)?;
    state.open_settings_tab();
    let ctx = egui::Context::default();
    crate::fonts::install_fonts(&ctx, None);
    fs::write(&file, sample())?;
    let id = Scopes::for_state(&state).id();
    for confirm in [false, true] {
        click(&ctx, &mut state, 320., "Sync…");
        click(&ctx, &mut state, 320., "Keyboard Shortcuts");
        let mut page = ctx.data(|d| d.get_temp::<Page>(id)).unwrap();
        let data = Review::open(&state, &page.doc, file.clone(), false)?;
        page.sync.as_mut().unwrap().shortcut_review = Some(data);
        ctx.data_mut(|d| d.insert_temp(id, page));
        click(&ctx, &mut state, 320., "Select All");
        assert!(!path.exists());
        click(&ctx, &mut state, 320., if confirm { "Add to User (1)" } else { "Back to Settings" });
        assert_eq!(path.exists(), confirm);
        assert!(ctx.data(|d| d.get_temp::<Page>(id)).unwrap().sync.is_none());
    }
    assert_eq!(state.keybindings, vsr_config::load_keybindings(&path)?);
    assert_ne!(state.keybindings, KeybindingMatcher::with_defaults());
    assert_eq!(fs::read(file)?, sample());
    Ok(())
}
