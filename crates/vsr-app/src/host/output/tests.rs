use super::*;
use crate::host::{
    self, activation, registered,
    snapshot_tests::{isolated, wait, with_node},
    submit, Process, Workspace,
};
use std::{fs, path::Path};

fn activate(root: &Path, ctx: &egui::Context, script: &str) -> Result<VsrAppState> {
    let mut state = isolated(root)?;
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("draft");
    state.hide_panel();
    fs::write(root.join("package.json"), include_str!("fixture/package.json"))?;
    fs::write(root.join("index.cjs"), script)?;
    state.host = Host {
        process: Some(Process::spawn()?),
        source: Some(root.into()),
        workspace: Some(Workspace::capture(&state)),
        ..Host::default()
    };
    submit(&mut state, activation(root)?.0)?;
    wait(&mut state, ctx);
    Ok(state)
}

#[test]
fn output_channels_live_node_keep_user_clears_and_drop_on_workspace_change() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = activate(tmp.path(), &ctx, include_str!("fixture/index.cjs"))?;
    let run = |state: &mut VsrAppState, id: &str| -> Result<()> {
        registered(state, id)?;
        wait(state, &ctx);
        Ok(())
    };
    assert!(!state.panel_visible);
    assert_eq!(state.host.output.entries().len(), 2);
    run(&mut state, "orbit.reading")?;
    assert!(state.panel_visible && state.editor_focused && !state.host.output.focus);
    assert_eq!(state.active_panel_tab, PanelTab::Output);
    assert_eq!(state.host.output.selected().unwrap().lines, ["Station 🌍", "Sample 1"]);
    state.log_buffer.push_info("system", "keep");
    let count = state.log_buffer.len();
    clear(&mut state);
    assert_eq!(state.log_buffer.len(), count);
    run(&mut state, "orbit.report")?;
    assert!(state.host.output.focus);
    run(&mut state, "orbit.hide")?;
    assert!(state.panel_visible);
    assert_eq!(state.host.output.selected().unwrap().lines, ["Samples collected: 1"]);
    run(&mut state, "orbit.reading")?;
    assert_eq!(state.host.output.selected().unwrap().lines, ["Sample 2"]);
    run(&mut state, "orbit.hide")?;
    assert!(!state.panel_visible);
    run(&mut state, "orbit.report")?;
    assert_eq!(state.host.output.selected().unwrap().lines, ["Samples collected: 2"]);
    run(&mut state, "orbit.dispose")?;
    assert!(state.host.output.selected().is_none());
    assert_eq!(state.host.output.entries().len(), 1);
    assert_eq!(state.log_buffer.len(), count);
    state.workspace_root = Some(tmp.path().into());
    host::refresh_workspace(&mut state);
    assert!(state.host.output.entries().is_empty());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    Ok(())
}

#[test]
fn output_channels_live_node_never_publish_failed_over_budget_or_late_operations() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = activate(
        tmp.path(),
        &ctx,
        r#"
        const {window:w, commands:c} = require('vscode');
        const assert = require('node:assert/strict');
        exports.activate = () => {
            const log = w.createOutputChannel('VSRustium\n\u202e');
            log.appendLine('ready');
            let release;
            new Promise(done => { release = done; }).then(() => log.appendLine('late'));
            c.registerCommand('fail', () => {
                log.clear(); log.dispose(); throw Error('rejected');
            });
            c.registerCommand('retry', async () => {
                release();
                await Promise.resolve();
                assert.throws(() => w.createOutputChannel('bad', {log:true}));
                assert.throws(() => log.append('🌙'.repeat(16385)));
                log.append('ok\x1b\u2066\r\n');
                log.show();
            });
            c.registerCommand('many', () => {
                for (let i = 0; i < 129; i++) log.clear();
            });
            c.registerCommand('reset', () => { log.clear(); log.append('clean'); });
            c.registerCommand('dispose', () => {
                log.dispose();
                log.dispose();
                assert.throws(() => log.append('discarded'));
                assert.throws(() => log.show());
            });
        };
    "#,
    )?;
    for id in ["fail", "retry", "many"] {
        registered(&mut state, id)?;
        wait(&mut state, &ctx);
    }
    let channel = state.host.output.selected().unwrap();
    assert_eq!(channel.label, r"Extension #1 · VSRustium\u{a}\u{202e}");
    assert_eq!(channel.lines, ["ready", r"ok\u{1b}\u{2066}"]);
    registered(&mut state, "reset")?;
    wait(&mut state, &ctx);
    assert_eq!(state.host.output.selected().unwrap().lines, ["clean"]);
    registered(&mut state, "dispose")?;
    wait(&mut state, &ctx);
    assert!(state.host.process.is_some() && state.host.output.entries().is_empty());
    Ok(())
}

#[test]
fn output_channels_live_node_keep_inserted_snippets_and_rollback_refused_editor_requests(
) -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = activate(
        tmp.path(),
        &ctx,
        r#"
        const {window:w, commands:c, SnippetString} = require('vscode');
        const assert = require('node:assert/strict');
        exports.activate = () => {
            const log = w.createOutputChannel('Notes');
            log.appendLine('ready');
            c.registerCommand('reject', async () => {
                log.dispose();
                assert.equal(await w.activeTextEditor.insertSnippet(new SnippetString('$CLIPBOARD')), false);
            });
            c.registerCommand('stale', async () => {
                log.clear();
                await assert.rejects(() => w.showTextDocument(w.activeTextEditor.document));
            });
            c.registerCommand('insert', async () => {
                assert.equal(await w.activeTextEditor.insertSnippet(new SnippetString('ok')), true);
                log.appendLine('inserted');
            });
        };
    "#,
    )?;
    let path = tmp.path().join("notes.txt");
    fs::write(&path, "")?;
    state.open_file(&path).unwrap();
    registered(&mut state, "reject")?;
    wait(&mut state, &ctx);
    registered(&mut state, "stale")?;
    state.active_doc_mut().unwrap().insert_text("x");
    wait(&mut state, &ctx);
    assert_eq!(state.host.output.entries()[0].lines, ["ready"]);
    registered(&mut state, "insert")?;
    wait(&mut state, &ctx);
    assert_eq!(state.host.output.entries()[0].lines, ["ready", "inserted"]);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "xok");
    assert!(state.active_doc_mut().unwrap().undo());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "x");
    Ok(())
}

#[test]
fn output_channels_panel_selects_filters_and_clears_only_the_visible_channel() -> Result<()> {
    use egui::{
        vec2, CentralPanel, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect,
    };
    use Operation::*;
    let tmp = tempfile::tempdir()?;
    let mut state = isolated(tmp.path())?;
    state.host.owner = Some("demo.orbit".into());
    state.host.output.apply(
        vec![
            Create { id: 1, name: "Readings".into() },
            Write { id: 1, text: "First\nSecond\n".into(), replace: false },
            Show { id: 1, preserve: true },
        ],
        true,
    )?;
    state.log_buffer.push_info("system", "keep");
    let n = state.log_buffer.len();
    state.panel_visible = true;
    state.active_panel_tab = PanelTab::Output;
    let ctx = egui::Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let frame = |state: &mut VsrAppState, events| {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(920., 280.))),
            events,
            ..RawInput::default()
        };
        ctx.run(raw, |ctx| {
            CentralPanel::default().show(ctx, |ui| crate::ui::panel::show(state, ui));
        })
    };
    let find = |out: &FullOutput, text: &str| {
        out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
    };
    let click = |state: &mut VsrAppState, out: &FullOutput, text: &str| {
        let pos = find(out, text).unwrap_or_else(|| panic!("missing {text:?}"));
        for pressed in [true, false] {
            frame(
                state,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
    };
    let out = frame(&mut state, vec![]);
    assert!(find(&out, "First").is_some() && find(&out, "Installed · demo.orbit").is_some());
    click(&mut state, &out, "Filter Output");
    let out = frame(&mut state, vec![Event::Text("secoND".into())]);
    assert!(find(&out, "First").is_none() && find(&out, "Second").is_some());
    click(&mut state, &out, "\u{eabf}");
    assert!(state.host.output.selected().unwrap().lines.is_empty());
    assert_eq!(state.log_buffer.len(), n);
    let out = frame(&mut state, vec![]);
    click(&mut state, &out, "Extension #1 · Readings");
    let out = frame(&mut state, vec![]);
    click(&mut state, &out, "VSRustium");
    assert!(state.host.output.selected().is_none());
    Ok(())
}

#[test]
fn output_channels_limit_bytes_lines_count_and_reject_reused_handles() -> Result<()> {
    use Operation::*;
    let mut channels = Channels::default();
    let write = |text| Write { id: 1, text, replace: false };
    let create = |id| Create { id, name: "same".into() };
    assert!(validate(&[write("x".repeat(BYTES + 1))]).is_err());
    assert!(validate(&(0..129).map(create).collect::<Vec<_>>()).is_err());
    assert!(validate(&[Create { id: 1, name: "🚀".repeat(25) }]).is_err());
    channels.apply((1..=8).map(create).collect(), true)?;
    assert_ne!(channels.entries[0].label, channels.entries[1].label);
    assert!(channels.apply(vec![create(9)], true).is_err());
    channels.apply(vec![Show { id: 1, preserve: false }], false)?;
    assert!(channels.selected().is_none());
    channels.apply(vec![write("🌍".repeat(BYTES / 4))], true)?;
    channels.apply(vec![write("x".into())], true)?;
    assert!(channels.entries[0].clipped);
    assert_eq!(channels.entries[0].raw.len(), BYTES - 3);
    channels.apply(vec![write("\n".repeat(4096))], true)?;
    assert_eq!(channels.entries[0].lines.len(), 2048);
    channels.apply(vec![write("partial".into())], true)?;
    assert_eq!(channels.entries[0].lines.len(), 2048);
    assert_eq!(channels.entries[0].lines[2047], "partial");
    channels.apply(vec![Dispose { id: 1 }], true)?;
    assert!(channels.apply(vec![create(1)], true).is_err());
    assert!(channels.apply(vec![write("stale".into())], true).is_err());
    channels.apply(vec![create(9)], true)?;
    Ok(())
}
