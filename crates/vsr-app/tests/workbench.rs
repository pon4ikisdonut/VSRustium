//! Exercise the full workbench update loop, including global shortcuts, focus,
//! overlays, docked panels and the editor, without a display or native dialogs.
use std::fs;

use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers, PointerButton, RawInput, Rect};
use vsr_app::{
    state::{ActivityView, Overlay, PanelTab, TabContent},
    LogBuffer, VsrApp, VsrAppState,
};

struct Workbench {
    app: VsrApp,
    ctx: Context,
    frame: eframe::Frame,
    dir: tempfile::TempDir,
    size: egui::Vec2,
}

impl Workbench {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut state = VsrAppState::new(None, LogBuffer::default()).unwrap();
        let root = dir.path();
        state.paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        state.paths.ensure_dirs().unwrap();
        state.settings = vsr_config::Settings::default();
        state.keybindings = vsr_config::KeybindingMatcher::with_defaults();
        state.recent_workspaces = Default::default();
        let ctx = Context::default();
        let app = VsrApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), state);
        let mut this =
            Self { app, ctx, dir, frame: eframe::Frame::_new_kittest(), size: vec2(1100., 700.) };
        this.input(vec![]);
        this
    }

    fn input(&mut self, events: Vec<Event>) {
        self.render(events);
    }

    fn render(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), self.size)),
            events,
            ..Default::default()
        };
        self.ctx.run(raw, |ctx| self.app.update(ctx, &mut self.frame))
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        let event = |pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        };
        self.input(vec![event(true), event(false)]);
    }

    fn ctrl(&mut self, key: Key) {
        self.key(key, Modifiers::CTRL | Modifiers::COMMAND);
    }

    fn ctrl_shift(&mut self, key: Key) {
        self.key(key, Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT);
    }

    fn type_text(&mut self, text: &str) {
        self.input(vec![Event::Text(text.into())]);
    }

    fn click(&mut self, x: f32, y: f32) {
        let pos = pos2(x, y);
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.input(vec![Event::PointerMoved(pos), button(true)]);
        self.input(vec![button(false)]);
    }

    fn text(&self) -> String {
        self.app.state.active_doc().unwrap().buffer.text()
    }
}

impl Drop for Workbench {
    fn drop(&mut self) {
        self.app.on_exit(None);
    }
}

#[test]
fn edit_save_and_reopen_utf8_with_bom_and_crlf() {
    let mut w = Workbench::new();
    let path = w.dir.path().join("пример file.txt");
    fs::write(&path, "\u{feff}начало\r\nконец\r\n").unwrap();
    w.app.state.open_file(&path).unwrap();
    w.type_text("🦀 ");
    w.ctrl(Key::Z);
    assert!(!w.app.state.active_doc().unwrap().is_dirty());
    w.ctrl_shift(Key::Z);
    assert!(w.app.state.active_doc().unwrap().is_dirty());
    w.ctrl(Key::S);
    assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}🦀 начало\r\nконец\r\n");
    w.ctrl(Key::W);
    assert!(matches!(w.app.state.active_tab_ref().unwrap().content, TabContent::Welcome));
    w.app.state.open_file(&path).unwrap();
    assert!(w.text().starts_with("🦀 начало"));
    assert!(!w.app.state.has_dirty_tabs());
}

#[test]
fn find_and_replace_switch_without_sending_input_to_document() {
    let mut w = Workbench::new();
    w.ctrl(Key::N);
    w.type_text("ab cd ab");
    w.ctrl(Key::F);
    w.input(vec![]);
    w.type_text("ab");
    assert_eq!(w.app.state.find_bar.total_matches, 2);
    w.ctrl(Key::H);
    assert!(w.app.state.find_bar.show_replace);
    w.ctrl(Key::F);
    assert!(!w.app.state.find_bar.show_replace);
    w.key(Key::Escape, Modifiers::NONE);
    assert!(!w.app.state.find_bar.open);
    assert_eq!(w.text(), "ab cd ab");
    w.ctrl(Key::A);
    w.type_text("changed");
    assert_eq!(w.text(), "changed");
}

#[test]
fn terminal_toggle_and_hide_return_text_input_to_editor() {
    let mut w = Workbench::new();
    w.ctrl(Key::N);
    for hide in [Key::Backtick, Key::J] {
        // Stand in for a live terminal. No subprocess or user shell is started.
        w.app.state.panel_visible = true;
        w.app.state.active_panel_tab = PanelTab::Terminal;
        w.app.state.terminal_focused = true;
        w.app.state.editor_focused = false;
        w.ctrl(hide);
        assert!(!w.app.state.panel_visible);
        assert!(!w.app.state.terminal_focused);
        w.type_text("A");
    }
    assert_eq!(w.text(), "AA");
}

#[test]
fn search_rail_click_then_hide_and_edit() {
    let mut w = Workbench::new();
    w.ctrl(Key::N);
    w.click(24., 107.);
    assert_eq!(w.app.state.active_view, ActivityView::Search);
    w.input(vec![]);
    w.type_text("needle");
    assert_eq!(w.app.state.search.query, "needle");
    assert_eq!(w.text(), "");
    w.ctrl(Key::B);
    w.input(vec![]);
    w.type_text("editor");
    assert_eq!(w.text(), "editor");
}

#[test]
fn palette_and_confirm_close_never_leak_text() {
    let mut w = Workbench::new();
    w.ctrl(Key::N);
    w.type_text("keep");
    w.ctrl_shift(Key::P);
    w.type_text("Close All Editors");
    w.key(Key::Enter, Modifiers::NONE);
    assert!(matches!(w.app.state.overlay, Overlay::ConfirmCloseTab { .. }));
    w.type_text("not editor");
    w.key(Key::Escape, Modifiers::NONE);
    assert_eq!(w.app.state.overlay, Overlay::None);
    assert_eq!(w.text(), "keep");
}

#[test]
fn theme_picker_previews_cancels_and_saves_without_losing_jsonc() {
    let mut w = Workbench::new();
    let file = w.app.state.paths.settings_path();
    fs::write(&file, "{ // keep me\n\"editor.tabSize\": 3\n}").unwrap();
    let original = w.app.state.theme.name.clone();
    w.ctrl(Key::K);
    w.ctrl(Key::T);
    w.key(Key::ArrowDown, Modifiers::NONE);
    assert_ne!(w.app.state.theme.name, original);
    w.key(Key::Escape, Modifiers::NONE);
    assert_eq!(w.app.state.theme.name, original);
    w.ctrl(Key::K);
    w.ctrl(Key::T);
    w.type_text("Orchid");
    w.key(Key::Enter, Modifiers::NONE);
    assert_eq!(w.app.state.theme.name, "Orchid");
    let raw = fs::read_to_string(file).unwrap();
    assert!(raw.contains("// keep me"));
    let saved = vsr_config::Settings::from_jsonc(&raw).unwrap();
    assert_eq!(saved.workbench_color_theme, "Orchid");
    assert_eq!(saved.editor_tab_size, 3);
}

#[test]
fn command_modals_close_without_changing_the_active_document() {
    let mut w = Workbench::new();
    w.ctrl(Key::N);
    for (command, expected, text) in [
        ("remote.ssh.terminal", Overlay::RemoteSsh, "local"),
        ("extensions.marketplace", Overlay::Marketplace, "browse"),
        ("remote.containers", Overlay::Containers, "containers"),
        ("workbench.view.testing", Overlay::Testing, "testing"),
        (
            "git.openMergeEditor",
            Overlay::MergeEditor,
            "<<<<<<< HEAD\na\n=======\nb\n>>>>>>> topic\n",
        ),
        (
            "jupyter.openNotebook",
            Overlay::Notebook,
            r#"{"nbformat":4,"cells":[{"cell_type":"code","source":["print(1)"],"outputs":[]}]}"#,
        ),
    ] {
        w.app.state.active_doc_mut().unwrap().replace_all_text(text);
        vsr_app::actions::execute_command(&mut w.app.state, &w.ctx, command);
        w.input(vec![]);
        assert_eq!(w.app.state.overlay, expected);
        w.type_text("test");
        w.key(Key::Escape, Modifiers::NONE);
        if expected == Overlay::Notebook {
            // The focused source editor owns this text. Escape must protect
            // its draft until the user actually chooses to discard it.
            assert_eq!(w.app.state.overlay, Overlay::Notebook);
            assert_eq!(w.text(), text);
            w.input(vec![]);
            let frame = w.render(vec![]);
            let discard = frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Discard and Close" => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .expect("confirmation for the unsaved cell");
            w.click(discard.x, discard.y);
            assert_eq!(w.app.state.overlay, Overlay::None);
            assert_eq!(w.text(), text);
            // Opening the same cell again without input should still close
            // immediately. No discarded text may reappear in the new editor.
            vsr_app::actions::execute_command(&mut w.app.state, &w.ctx, command);
            w.input(vec![]);
            w.input(vec![]);
            w.key(Key::Escape, Modifiers::NONE);
        }
        assert_eq!(w.app.state.overlay, Overlay::None, "{command}");
        assert_eq!(w.text(), text);
        assert!(w.app.state.terminal_manager.is_empty());
    }
}

#[test]
fn keyboard_breadcrumb_picker_scopes_the_file_and_returns_focus_to_the_editor() {
    let mut w = Workbench::new();
    let root = w.dir.path().canonicalize().unwrap().join("project");
    let src = root.join("src");
    fs::create_dir_all(&src).unwrap();
    let original = src.join("main.rs");
    let wanted = src.join("lib.rs");
    let duplicate = root.join("lib.rs");
    for path in [&original, &wanted, &duplicate] {
        fs::write(path, "first\nsecond\n").unwrap();
    }
    let state = &mut w.app.state;
    state.open_folder(&root);
    state.file_index = vec![duplicate.clone(), wanted.clone(), original.clone()].into();
    state.open_file(&original).unwrap();
    w.input(vec![]);
    w.type_text("draft");
    w.ctrl_shift(Key::Period);
    w.input(vec![]);
    assert!(matches!(w.app.state.overlay, Overlay::QuickOpenFolder(_)));
    w.key(Key::ArrowLeft, Modifiers::NONE);
    w.key(Key::ArrowRight, Modifiers::NONE);
    w.type_text("lib.rs:2:1");
    w.key(Key::Enter, Modifiers::NONE);
    w.input(vec![]);
    assert_eq!(w.app.state.overlay, Overlay::None);
    assert_eq!(w.app.state.active_doc().unwrap().path.as_ref(), Some(&wanted));
    w.type_text("exact ");
    w.ctrl(Key::S);
    assert_eq!(fs::read_to_string(&wanted).unwrap(), "first\nexact second\n");
    assert_eq!(fs::read_to_string(&duplicate).unwrap(), "first\nsecond\n");
    w.app.state.open_file(&original).unwrap();
    assert!(w.text().starts_with("draft"));
}

#[test]
fn reopen_closed_file_restores_position_and_recent_folder_filter() {
    let mut w = Workbench::new();
    let path = w.dir.path().join("hello.txt");
    fs::write(&path, "a\nабвг\n").unwrap();
    w.app.state.open_file_at(&path, 2, 3);
    w.ctrl(Key::W);
    assert!(w.app.state.active_doc().is_none());
    w.ctrl_shift(Key::T);
    let doc = w.app.state.active_doc().unwrap();
    assert_eq!(doc.cursor_position(), vsr_core::Position { line: 1, character: 2 });
    let folder = w.dir.path().join("recent-demo");
    fs::create_dir(&folder).unwrap();
    w.app.state.recent_workspaces.record_open(&folder, 10);
    w.ctrl(Key::R);
    w.type_text("recent-demo");
    assert_eq!(w.app.state.overlay, Overlay::RecentFolders);
    w.key(Key::Enter, Modifiers::NONE);
    assert_eq!(w.app.state.workspace_root, Some(folder.canonicalize().unwrap()));
}
