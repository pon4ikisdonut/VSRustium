use super::*;
use serde_json::json;
use vsr_lsp::path_to_file_uri;

#[test]
fn mixed_file_uris_and_paths_keep_exact_jsonc_on_rename_save_and_save_as() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("проект #1 🚀");
    let web = base.join("web");
    fs::create_dir(&root)?;
    fs::create_dir(&web)?;
    fs::create_dir(base.join("copies"))?;
    let file = base.join("mixed.code-workspace");
    let copy = base.join("copies/copy.code-workspace");
    let uri =
        path_to_file_uri(&root).replacen("file://", "file://LOCALHOST", 1).replace("%D0", "%d0");
    assert!(uri.contains("%20%231%20"));
    let source = r#"{
    "folders": [
        { /* preserve */ "u\u0072i": "ROOT", "extra": {"path":"web","uri":45}, },
        // relative
        {"path":".\/web", "name": "Web"}
    ],
    "settings":{"editor.fontSize":17}
}"#
    .replace("ROOT", &uri.replace('/', r"\/"))
    .replace('\n', "\r\n");
    fs::write(&file, &source)?;
    let mut state = isolated(&base)?;
    assert!(state.open_workspace(&file));
    assert_eq!(state.folders, vec![(root.clone(), "проект #1 🚀".into()), (web, "Web".into())]);
    assert_eq!(state.saved_folders[0].1["uri"], uri);
    state.save_workspace(&file)?;
    assert_eq!(fs::read_to_string(&file)?, source);
    state.rename_workspace_folder(&root, "Service")?;
    state.save_workspace(&file)?;
    let saved = source.replace("{ /* preserve", r#"{ "name": "Service", /* preserve"#);
    assert_eq!(fs::read_to_string(&file)?, saved);
    state.rename_workspace_folder(&root, "API")?;
    state.save_workspace(&copy)?;
    let expected = saved.replace("Service", "API").replace(r#".\/web"#, "../web");
    assert_eq!(fs::read_to_string(&copy)?, expected);
    assert_eq!(fs::read_to_string(&file)?, saved);
    assert_eq!(read(&copy)?, (state.folders.clone(), state.saved_folders.clone()));
    assert!(!state.workspace_folders_changed());
    Ok(())
}

#[test]
fn ambiguous_duplicate_nested_and_stale_folder_uris_cannot_replace_roots() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("a");
    let child = root.join("child");
    fs::create_dir_all(&child)?;
    let uri = path_to_file_uri(&root);
    let nested = path_to_file_uri(&child);
    let file = base.join("roots.code-workspace");
    let copy = base.join("copy.code-workspace");
    let source = json!({"folders":[{"uri":uri,"tag":1}]}).to_string();
    fs::write(&file, &source)?;
    fs::write(&copy, "unchanged")?;
    let (mut roots, saved) = read(&file)?;
    roots[0].1 = "Edited".into();
    for entries in [
        format!(r#"{{"uri":"{uri}","u\u0072i":"{uri}","tag":1}}"#),
        format!(r#"{{"uri":"{uri}","pa\u0074h":"a"}}"#),
        format!(r#"{{"path":null,"uri":"{uri}"}}"#),
        format!(r#"{{"path":"a"}},{{"uri":"{uri}"}}"#),
        format!(r#"{{"uri":"{nested}"}},{{"uri":"{uri}"}}"#),
        format!(r#"{{"path":"a"}},{{"uri":"{nested}"}}"#),
        r#"{"uri":123}"#.into(),
    ] {
        let changed = format!(r#"{{"folders":[{entries}]}}"#);
        fs::write(&file, &changed)?;
        assert!(read(&file).is_err(), "{changed}");
        assert!(file::save(&file, Some(&file), &saved, &roots).is_err());
        assert_eq!(fs::read_to_string(&file)?, changed);
    }
    for changed in [
        source.replace(&uri, &nested),
        source.replace("file://", "file://localhost"),
        json!({"folders":[{"path":"a","tag":1}]}).to_string(),
    ] {
        fs::write(&file, &changed)?;
        for target in [&file, &copy] {
            assert!(file::save(target, Some(&file), &saved, &roots).is_err());
            assert_eq!(fs::read_to_string(&file)?, changed);
            assert_eq!(fs::read_to_string(&copy)?, "unchanged");
        }
    }
    Ok(())
}

#[test]
fn remove_rename_add_and_save_as_preserve_exact_jsonc_and_the_original() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    for name in ["old", "web", "проект 🚀", "extra", "copies"] {
        fs::create_dir(base.join(name))?;
    }
    let file = base.join("demo.code-workspace");
    let source = concat!(
        "\u{feff}",
        r#"// keep BOM, CRLF and escaped member names
{
    "settings": {"editor.tabSize": 2},
    "fold\u0065rs" /* list */ : [
        { "path":"old", /* obsolete */ "private":true },
        // surviving objects
        { /* Веб */ "pa\u0074h" : ".\/web", "tools":{"path":"old","x":"[//] \"}"} },
        { "na\u006de" : "\u0410PI", "path":"про\u0435кт \ud83d\ude80", "flags":[1e+2, /* ] */ null,], } /* keep */, // final
    ],
    "launch": {"folders":[{"path":"old"}]},
}
"#
    )
    .replace('\n', "\r\n");
    fs::write(&file, &source)?;
    let mut state = isolated(&base)?;
    state.open_workspace(&file);
    assert_eq!(state.folders.len(), 3);
    state.remove_folder(&base.join("old"));
    state.rename_workspace_folder(&base.join("web"), "Сайт")?;
    let external = source.replace(": 2", ": 3").replace("/* Веб */", "/* Веб 🌐 */");
    fs::write(&file, &external)?;
    state.save_workspace(&file)?;
    let saved = external
        .replace("        { \"path\":\"old\", /* obsolete */ \"private\":true },\r\n", "")
        .replace("{ /* Веб 🌐 */", r#"{ "name": "Сайт", /* Веб 🌐 */"#);
    assert_eq!(fs::read_to_string(&file)?, saved);
    assert!(!state.workspace_folders_changed());
    assert!(base.join("old").is_dir());

    let mut folders = state.folders.clone();
    add(&mut folders, &base.join("extra"), None)?;
    state.activate_folders(folders, state.workspace_file.clone());
    let label = "Сервис \"β\" \\ e\u{301}";
    state.rename_workspace_folder(&base.join("проект 🚀"), label)?;
    let copy = base.join("copies/new.code-workspace");
    state.save_workspace(&copy)?;
    let extra = json!({"path":"../extra","name":"extra"});
    let expected = saved
        .replace(r#"".\/web""#, r#""../web""#)
        .replace(r#""\u0410PI""#, &serde_json::to_string(label)?)
        .replace(r#""про\u0435кт \ud83d\ude80""#, r#""../проект 🚀""#)
        .replace("// final\r\n", &format!("// final\r\n        {extra},\r\n"));
    assert_eq!(fs::read_to_string(&copy)?, expected);
    assert_eq!(read(&copy)?, (state.folders.clone(), state.saved_folders.clone()));
    assert!(!state.workspace_folders_changed());
    state.save_workspace(&copy)?;
    assert_eq!(fs::read_to_string(&copy)?, expected);
    assert_eq!(fs::read_to_string(&file)?, saved);
    Ok(())
}

#[test]
fn save_as_preserves_absolute_paths_implicit_labels_and_large_metadata() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("absolute");
    fs::create_dir(&root)?;
    fs::create_dir(base.join("copies"))?;
    let file = base.join("source.code-workspace");
    let copy = base.join("copies/absolute.code-workspace");
    let path = serde_json::to_string(&root)?;
    let comment = "x".repeat(1024 * 1024);
    let source = format!(
        r#"{{"folders":[{{"path":{path},"name":"  ","custom":[/*{comment}*/"a\u0062"]}}]}}"#
    );
    fs::write(&file, &source)?;
    let (roots, saved) = read(&file)?;
    assert_eq!(roots[0].1, "absolute");
    file::save(&copy, Some(&file), &saved, &roots)?;
    assert!(fs::read_to_string(copy)? == source);
    Ok(())
}

#[test]
fn equal_length_replacement_and_permutation_keep_comments_with_canonical_roots() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    for name in ["a", "b", "c"] {
        fs::create_dir(base.join(name))?;
    }
    let file = base.join("old.code-workspace");
    let copy = base.join("new.code-workspace");
    // Identical labels and custom fields make positional comparisons unreliable.
    let a = r#"{/* A */"path":"a","name":"Same","extra":1}"#;
    let b = r#"{/* B */"path":"./b","name":"Same","extra":1}"#;
    let source = format!(r#"{{"folders":[{a},{b}]}}"#);
    fs::write(&file, &source)?;
    let (mut roots, entries) = read(&file)?;
    roots.swap(0, 1);
    file::save(&copy, Some(&file), &entries, &roots)?;
    assert_eq!(fs::read_to_string(&copy)?, format!(r#"{{"folders":[{b},{a}]}}"#));

    roots.pop();
    add(&mut roots, &base.join("c"), Some("Same"))?;
    file::save(&copy, Some(&file), &entries, &roots)?;
    let c = json!({"path":"c","name":"Same"});
    assert_eq!(fs::read_to_string(&copy)?, format!(r#"{{"folders":[{b},{c}]}}"#));
    assert_eq!(read(&copy)?.0, roots);
    assert_eq!(fs::read_to_string(&file)?, source);
    Ok(())
}

#[test]
fn deleting_first_middle_last_or_all_old_roots_keeps_separators_and_comments() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    for name in ["a", "b", "c", "new"] {
        fs::create_dir(base.join(name))?;
    }
    let file = base.join("source.code-workspace");
    let copy = base.join("copy.code-workspace");
    for comma in ["", ","] {
        let source = format!(
            r#"{{"folders":[/* header */{{"path":"a", "id":"a"}} /* gap */,
    {{"path":"b", "id":"b"}}, // between
    {{"path":"c", "id":"c"}}{comma} // trailing
]}}"#
        );
        fs::write(&file, &source)?;
        let (roots, entries) = read(&file)?;
        for mask in 0..8 {
            let mut active: Folders = roots
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, folder)| folder.clone())
                .collect();
            if active.is_empty() || mask == 7 {
                add(&mut active, &base.join("new"), None)?;
            }
            file::save(&copy, Some(&file), &entries, &active)?;
            let text = fs::read_to_string(&copy)?;
            for comment in ["/* header */", "/* gap */", "// between", "// trailing"] {
                assert_eq!(text.matches(comment).count(), 1, "{text}");
            }
            let (actual, saved) = read(&copy)?;
            assert_eq!(actual, active);
            for ((_, name), (_, entry)) in active.iter().zip(saved) {
                if name == "new" {
                    assert!(entry.get("id").is_none());
                } else {
                    assert_eq!(entry["id"].as_str(), Some(name.as_str()));
                }
            }
            let span = crate::jsonc::member_range(&text, "folders")?.unwrap();
            let layout = crate::jsonc::array_layout(&text[span])?;
            assert_eq!(layout.items.last().unwrap().comma.is_some(), !comma.is_empty());
        }
    }
    Ok(())
}

#[test]
fn altered_membership_metadata_and_ambiguous_keys_block_save_and_save_as() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    for name in ["a", "b", "c"] {
        fs::create_dir(base.join(name))?;
    }
    let file = base.join("source.code-workspace");
    let copy = base.join("copy.code-workspace");
    let source = r#"{"folders":[{"path":"a","name":"A","extra":1},{"path":"b"}]}"#;
    fs::write(&file, source)?;
    fs::write(&copy, "untouched")?;
    let mut state = isolated(&base)?;
    state.open_workspace(&file);
    state.rename_workspace_folder(&base.join("a"), "Edited")?;
    let saved = state.saved_folders.clone();
    for changed in [
        source.replace(r#""b""#, r#""c""#),
        source.replace(r#""b""#, r#""./a""#),
        source.replace(r#",{"path":"b"}"#, ""),
        source.replace(r#""extra":1"#, r#""extra":2"#),
        source.replace(r#""path":"a""#, r#""path":"c","pa\u0074h":"a""#),
        source.replace(r#""name":"A""#, r#""name":"A","na\u006de":"A""#),
        source.replace(r#""folders""#, r#""folders":[],"fold\u0065rs""#),
        source.replace(r#""path":"b""#, r#""uri":"file:///b","path":"b""#),
        r#"{"folders":["#.to_owned(),
    ] {
        fs::write(&file, &changed)?;
        for target in [&file, &copy] {
            assert!(state.save_workspace(target).is_err(), "{changed}");
            assert_eq!(state.workspace_file.as_ref(), Some(&file));
            assert_eq!(state.saved_folders, saved);
            assert!(state.workspace_folders_changed());
            assert_eq!(fs::read_to_string(&copy)?, "untouched");
            assert_eq!(fs::read_to_string(&file)?, changed);
        }
    }
    fs::write(&file, source)?;
    let lock = vsr_workspace::EditorWrite::try_begin(&copy)?;
    assert!(state.save_workspace(&copy).is_err());
    assert_eq!(fs::read_to_string(&copy)?, "untouched");
    drop(lock);
    state.save_workspace(&copy)?;
    assert_eq!(read(&copy)?.0, state.folders);
    Ok(())
}

#[test]
fn invalid_folder_objects_and_invalid_output_roots_are_rejected() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    fs::create_dir_all(base.join("a/child"))?;
    let file = base.join("workspace.code-workspace");
    for invalid in [
        "null",
        r#""a""#,
        r#"{"path":""}"#,
        r#"{"path":"a","name":false}"#,
        r#"{"path":"a","name":"one","n\u0061me":"two"}"#,
        r#"{"path":"a","path":"a"}"#,
        r#"{"path":"a","uri":"file:///a"}"#,
        r#"{"uri":"vscode-remote://host/path"}"#,
        r#"{"path":"vscode-remote://host/path"}"#,
        r#"{"path":"workspace.code-workspace"}"#,
        r#"{"path":"missing"}"#,
        r#"{"path":"a"},{"path":"./a"}"#,
        r#"{"path":"a/child"},{"path":"a"}"#,
        r#"{"path":"a"},{"path":"a/child"}"#,
    ] {
        fs::write(&file, format!(r#"{{"folders":[{invalid}]}}"#))?;
        assert!(read(&file).is_err(), "{invalid}");
    }
    let source = r#"{"folders":[{"path":"a"}]}"#;
    fs::write(&file, source)?;
    let (roots, saved) = read(&file)?;
    let a = roots[0].clone();
    for bad in [
        vec![],
        vec![a.clone(), a.clone()],
        vec![a.clone(), (base.join("a/child"), "Child".into())],
        vec![(base.join("missing"), "Missing".into())],
        #[cfg(unix)]
        vec![(base.join("a/child/.."), "Alias".into())],
    ] {
        assert!(file::save(&file, Some(&file), &saved, &bad).is_err());
        assert_eq!(fs::read_to_string(&file)?, source);
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn retargeting_a_folder_symlink_cannot_transfer_its_metadata() -> Result<()> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let link = base.join("alias");
    fs::create_dir(base.join("one"))?;
    fs::create_dir(base.join("two"))?;
    symlink("one", &link)?;
    let file = base.join("demo.code-workspace");
    let copy = base.join("copy.code-workspace");
    let source = r#"{"folders":[{/* private */"path":"alias","extra":1}]}"#;
    fs::write(&file, source)?;
    let (roots, saved) = read(&file)?;
    assert_eq!(roots[0].0, base.join("one"));
    fs::remove_file(&link)?;
    symlink("two", &link)?;
    for target in [&file, &copy] {
        assert!(file::save(target, Some(&file), &saved, &roots).is_err());
    }
    assert_eq!(fs::read_to_string(file)?, source);
    assert!(!copy.exists());
    Ok(())
}

#[test]
fn save_as_checks_the_existing_workspace_size_before_overwriting() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("project");
    fs::create_dir(&root)?;
    let target = base.join("existing.code-workspace");
    let file = fs::File::create(&target)?;
    let oversized = 4 * 1024 * 1024 + 1;
    file.set_len(oversized)?;
    drop(file);
    let active = [(root, "project".to_owned())];
    let error = file::save(&target, None, &[], &active).unwrap_err();
    assert!(error.to_string().contains("exceeds"), "{error:#}");
    assert_eq!(target.metadata()?.len(), oversized);
    fs::write(&target, "{}")?;
    file::save(&target, None, &[], &active)?;
    assert_eq!(read(&target)?.0, active);
    Ok(())
}

#[test]
fn workspace_writes_refresh_clean_editors_and_protect_dirty_ones() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("project");
    fs::create_dir(&root)?;
    let file = base.join("example.code-workspace");
    let copy = base.join("other.code-workspace");
    let source = r#"{"folders":[{"path":"project","extra":42}]}"#;
    fs::write(&file, source)?;
    let mut state = isolated(&base)?;
    state.open_workspace(&file);
    let id = state.open_file(&file).unwrap();
    state.rename_workspace_folder(&root, "new")?;
    state.save_workspace(&file)?;
    let saved = fs::read_to_string(&file)?;
    assert!(saved.contains("new"));
    assert_eq!(state.active_doc().unwrap().buffer.text(), saved);
    assert!(!state.active_tab_ref().unwrap().is_dirty());
    state.active_doc_mut().unwrap().insert_text("// unsaved\n");
    state.rename_workspace_folder(&root, "second")?;
    for dest in [&file, &copy] {
        assert!(state.save_workspace(dest).is_err());
    }
    assert!(!copy.exists());
    assert!(state.workspace_folders_changed());
    assert_eq!(fs::read_to_string(&file)?, saved);
    assert!(state.active_doc().unwrap().buffer.text().contains("unsaved"));
    assert!(state.save_tab(id));
    fs::write(&copy, source)?;
    state.open_file(&copy);
    state.active_doc_mut().unwrap().insert_text("// change\n");
    assert!(state.save_workspace(&copy).is_err());
    assert_eq!(fs::read_to_string(&copy)?, source);
    assert_eq!(state.workspace_file.as_ref(), Some(&file));
    Ok(())
}

#[cfg(unix)]
#[test]
fn save_as_refuses_a_link_even_if_its_target_is_missing() -> Result<()> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let folder = base.join("project");
    fs::create_dir(&folder)?;
    let target = base.join("actual.code-workspace");
    let link = base.join("linked.code-workspace");
    symlink(&target, &link)?;
    let mut state = isolated(&base)?;
    state.open_folder(&folder);
    assert!(state.save_workspace(&link).is_err());
    assert!(!target.exists());
    fs::write(&target, "original")?;
    assert!(state.save_workspace(&link).is_err());
    assert!(link.is_symlink());
    assert_eq!(fs::read_to_string(&target)?, "original");
    Ok(())
}
