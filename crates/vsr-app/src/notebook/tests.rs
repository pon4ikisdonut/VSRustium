use super::bridge::{Kernel, Request};
mod cells;
mod clear;
mod markdown;
mod reshape;
mod run_all;
mod shortcuts;
use super::interpreter::Interpreter;
use super::output::plain;
use super::*;
use base64ct::{Base64, Encoding};
use egui::{Event, FullOutput, TextureId};
use image::ImageEncoder;
use serde_json::json;
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

fn picture(width: u32, height: u32) -> String {
    let mut bytes = Vec::new();
    let rgba = [18, 75, 120, 255].repeat(width as usize * height as usize);
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
        .unwrap();
    Base64::encode_string(&bytes)
}

#[test]
fn keeps_outputs_and_metadata_after_cell_edit() {
    let text = concat!(
        "{\r\n  \"nbformat\": 4, \"metadata\": { \"v\": 1e-2 }, \"cells\" : [",
        r#"{"source":"😀 ]\"}"}, {"sour\u0063e": [ "a" ],"outputs":["#,
        r#"{"text":["ab","c"]},{"data":{"text/plain":"ok","text/html":"never"}},"#,
        r#"{"traceback":["x","y"]},{"data":{"image/png":["broken","="]}}"#,
        "]}, {\"source\":\"z\"}]\r\n}\r\n"
    );
    let result = apply_result(text.into(), 1, "猫\n2", None).unwrap();
    assert_eq!(result, text.replace(r#"[ "a" ]"#, r#"["猫\n","2"]"#));
    let book = parse(&result).unwrap();
    assert_eq!(plain(&book["cells"][1]), "abc\nok\nx\ny\n[No plain text output]\n");
    assert_eq!(apply_result(text.into(), 1, "a", None).unwrap(), text);
}

#[test]
fn applies_execution_without_losing_metadata_or_reformatting_source() {
    let input = r#"{"nbformat":4,"cells":[{"source":[ "\u0078" ],"metadata":{"id":1}}]}"#;
    let reply = json!({"outputs":[{"text":"42"}],"execution_count":2,"id":5});
    let text = apply_result(input.into(), 0, "x", Some(&reply)).unwrap();
    assert!(text.contains(r#"[ "\u0078" ]"#));
    let result = parse(&text).unwrap();
    assert_eq!(result["cells"][0]["metadata"]["id"], 1);
    assert_eq!(result["cells"][0]["execution_count"], 2);
    assert!(result["cells"][0].get("id").is_none());
    assert_eq!(plain(&result["cells"][0]), "42\n");
    let duplicate = r#"{"nbformat":4,"cells":[{"source":"x","sour\u0063e":"y"}]}"#;
    assert!(apply_result(duplicate.into(), 0, "a", None).is_none());
}

#[test]
fn bounds_and_invalid_data() {
    assert!(parse("{}").is_none());
    assert!(parse(r#"{"nbformat":3,"cells":[]}"#).is_none());
    assert!(multiline(&json!(["a", 42]), "").is_none());
    let cell = json!({"outputs":[{"text":"猫".repeat(MAX_OUTPUT)}]});
    assert!(plain(&cell).len() <= MAX_OUTPUT);
    let rich = json!({"outputs":[
        {"output_type":"display_data","data":{"image/png":"file:///x.png","text/plain":"fallback"}},
        {"output_type":"display_data","data":{"text/html":"never","application/javascript":"never","image/svg+xml":"never"}}
    ]});
    assert_eq!(plain(&rich), "fallback\n[No plain text output]\n");
    let huge = json!({"nbformat":4, "cells":[{"source":"a"}],"unknown":" ".repeat(MAX_FILE - 128)});
    assert!(apply_result(huge.to_string(), 0, &"b".repeat(256), None).is_none());
}

struct Notebook {
    ctx: egui::Context,
    state: VsrAppState,
    screen: egui::Vec2,
    _profile: tempfile::TempDir,
}

struct Mock {
    commands: mpsc::Receiver<Request>,
    replies: mpsc::SyncSender<Result<Value, String>>,
}

fn label(frame: &FullOutput, name: &str) -> Option<egui::Pos2> {
    frame.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == name => {
            let center = t.visual_bounding_rect().center();
            assert!(s.clip_rect.contains(center), "clipped notebook control {name}");
            Some(center)
        }
        _ => None,
    })
}

impl Notebook {
    fn new(outputs: Value) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let mut state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
        let book = json!({"nbformat":4,"metadata":{"keep":true},"cells":[
            {"cell_type":"code","source":"x = 41","execution_count":null,"outputs":outputs},
            {"cell_type":"code","source":"print(x)","outputs":[]}
        ]});
        state.new_untitled_tab();
        state.active_doc_mut().unwrap().replace_all_text(&book.to_string());
        state.overlay = Overlay::Notebook;
        let ctx = egui::Context::default();
        Self { ctx, state, screen: egui::vec2(440., 560.), _profile: temp }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.screen)),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| crate::ui::overlays::show(&mut self.state, ctx))
    }

    fn click(&mut self, name: &str) {
        self.frame(vec![]);
        self.frame(vec![]);
        let pos = label(&self.frame(vec![]), name).unwrap_or_else(|| panic!("missing {name}"));
        self.frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
    }

    fn draft(&self) -> Draft {
        self.ctx.data(|d| d.get_temp(slot()).unwrap())
    }

    fn enter_python(&mut self, path: &str) {
        self.click("Select Python");
        self.frame(vec![]);
        self.frame(vec![]);
        self.frame(vec![Event::Paste(path.into())]);
        self.click("Use Python");
    }

    fn escape(&mut self) {
        self.frame(vec![Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        self.frame(vec![]);
    }

    fn mock(&mut self) -> Mock {
        self.frame(vec![]);
        let (input, commands) = mpsc::sync_channel(2);
        let (replies, results) = mpsc::sync_channel(1);
        let mut draft = self.draft();
        draft.exec.kernel = Some(Kernel { input, results: Arc::new(Mutex::new(results)) });
        self.ctx.data_mut(|d| d.insert_temp(slot(), draft));
        Mock { commands, replies }
    }

    fn image(&mut self) -> (TextureId, egui::Rect) {
        let start = Instant::now();
        loop {
            let frame = self.frame(vec![]);
            for shape in &frame.shapes {
                let id = shape.shape.texture_id();
                if id != TextureId::default() {
                    let rect = shape.shape.visual_bounding_rect();
                    assert!(shape.clip_rect.contains(rect.center()));
                    return (id, rect);
                }
            }
            assert!(start.elapsed() < Duration::from_secs(5), "PNG was not painted");
            std::thread::yield_now();
        }
    }
}

#[test]
fn saved_png_is_painted_once_at_the_available_width_without_trusting_code() {
    let encoded = picture(800, 80);
    let mut notebook = Notebook::new(json!([
        {"output_type":"stream","name":"stdout","text":"before"},
        {"output_type":"display_data","data":{
            "image/png":[format!("{}\r\n",&encoded[..20]),&encoded[20..]],
            "text/plain":"fallback", "text/html":"never"
        }},
        {"output_type":"stream","name":"stdout","text":"after"}
    ]));
    let original = notebook.state.active_doc().unwrap().buffer.text();
    let (id, rect) = notebook.image();
    assert!(rect.width() <= 380. && (rect.aspect_ratio() - 10.).abs() < 0.1);
    let frame = notebook.frame(vec![]);
    assert_eq!(notebook.image().0, id);
    assert!(frame.textures_delta.set.iter().all(|(texture, _)| *texture != id));
    assert!(label(&frame, "fallback").is_none() && label(&frame, "never").is_none());
    assert!(label(&frame, "before").unwrap().y < label(&frame, "after").unwrap().y);
    assert!(notebook.draft().exec.kernel.is_none());
    notebook.click("Run Cell");
    assert!(notebook.draft().exec.prompt_open() && notebook.draft().exec.kernel.is_none());
    notebook.click("Cancel");
    notebook.click("Next");
    notebook.frame(vec![]);
    assert_eq!(notebook.draft().index, 1);
    assert!(notebook.ctx.tex_manager().read().meta(id).is_none());
    assert_eq!(notebook.state.active_doc().unwrap().buffer.text(), original);
    notebook.click("Close");
    assert!(notebook.ctx.data(|d| d.get_temp::<Draft>(slot())).is_none());
}

#[test]
fn interrupt_waits_for_matching_ack_before_reusing_kernel_and_applying_png() {
    let mut notebook = Notebook::new(json!([]));
    let mock = notebook.mock();
    notebook.click("Run Cell");
    assert_eq!(mock.commands.try_recv().unwrap(), Request::Run { id: 1, source: "x = 41".into() });
    notebook.click("Interrupt");
    assert_eq!(mock.commands.try_recv().unwrap(), Request::Interrupt { id: 1 });
    mock.replies.send(Ok(json!({"id": 0,"cancelled":true}))).unwrap();
    let frame = notebook.frame(vec![]);
    assert!(notebook.draft().exec.busy());
    assert!(label(&frame, "Run Cell").is_none() && label(&frame, "Interrupt").is_none());
    assert!(mock.commands.try_recv().is_err());
    mock.replies.send(Ok(json!({"id": 1,"cancelled":true}))).unwrap();
    notebook.frame(vec![]);
    assert!(!notebook.draft().exec.busy());
    assert!(notebook.draft().exec.reply.is_none());
    notebook.click("Run Cell");
    assert_eq!(mock.commands.try_recv().unwrap(), Request::Run { id: 2, source: "x = 41".into() });
    let image = picture(64, 32);
    let reply = json!({"id":2,"execution_count":2,"outputs":[{
        "output_type":"execute_result","execution_count":2,"metadata":{},
        "data":{"image/png":image,"text/plain":"native output"}
    }]});
    mock.replies.send(Ok(reply.clone())).unwrap();
    let (_, rect) = notebook.image();
    assert_eq!(rect.size(), egui::vec2(64., 32.));
    assert!(!notebook.state.active_doc().unwrap().buffer.text().contains("image/png"));
    notebook.click("Apply Cell");
    let saved = parse(&notebook.state.active_doc().unwrap().buffer.text()).unwrap();
    assert_eq!(saved["cells"][0]["outputs"], reply["outputs"]);
    assert_eq!(saved["metadata"]["keep"], true);
    assert!(notebook.draft().exec.kernel.is_some());
    notebook.state.overlay = Overlay::None;
    notebook.frame(vec![]);
    assert!(matches!(mock.commands.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
}

#[test]
fn failed_interrupt_and_document_changes_revoke_trust() {
    let mut notebook = Notebook::new(json!([]));
    let mock = notebook.mock();
    notebook.click("Run Cell");
    notebook.click("Interrupt");
    mock.replies.send(Err("Interrupt failed. Closing the Python kernel.".into())).unwrap();
    notebook.frame(vec![]);
    assert!(!notebook.draft().exec.busy() && notebook.draft().exec.kernel.is_none());
    notebook.click("Run Cell");
    assert!(notebook.draft().exec.prompt_open());
    notebook.click("Cancel");
    let mock = notebook.mock();
    notebook.state.active_doc_mut().unwrap().replace_all_text(r#"{"nbformat":4,"cells":[]}"#);
    notebook.frame(vec![]);
    assert!(notebook.draft().exec.kernel.is_none());
    assert!(matches!(mock.commands.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
}

#[test]
fn session_python_needs_separate_approval_and_preserves_unapplied_work() {
    let mut notebook = Notebook::new(json!([]));
    let original = notebook.state.active_doc().unwrap().buffer.text();
    let mock = notebook.mock();
    let mut draft = notebook.draft();
    draft.edited = Some("print('unapplied')".into());
    draft.exec.reply = Some(Arc::new(json!({"outputs":[], "execution_count":1})));
    notebook.ctx.data_mut(|d| d.insert_temp(slot(), draft));
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, "Select Python").is_none());
    notebook.click("Shut Down Kernel");
    assert!(matches!(mock.commands.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    notebook.enter_python("relative/python");
    assert!(notebook.draft().exec.prompt_open());
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, "Enter an absolute path without quotes or arguments.").is_some());
    notebook.escape();
    assert!(!notebook.draft().exec.prompt_open());

    let python = std::env::current_exe().unwrap();
    notebook.enter_python(python.to_str().unwrap());
    assert!(!notebook.draft().exec.prompt_open());
    assert!(notebook.draft().exec.kernel.is_none());
    notebook.click("Select Python");
    notebook.click("Cancel");
    notebook.click("Run Cell");
    notebook.frame(vec![]);
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, &format!("Python: {}", python.display())).is_some());
    assert!(label(&frame, "print('unapplied')").is_some());
    assert!(label(&frame, "Trust and Run Locally").is_some());
    assert!(notebook.draft().exec.kernel.is_none());
    notebook.escape();
    let draft = notebook.draft();
    assert!(!draft.exec.prompt_open());
    assert_eq!(draft.edited.as_deref(), Some("print('unapplied')"));
    assert!(draft.exec.reply.is_some());
    assert_eq!(notebook.state.active_doc().unwrap().buffer.text(), original);
    notebook.click("Apply Cell");
    notebook.click("Next");
    notebook.click("Run Cell");
    notebook.frame(vec![]);
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, &format!("Python: {}", python.display())).is_some());
    notebook.click("Cancel");
    notebook.click("Select Python");
    notebook.click("Use Default");
    assert!(!notebook.draft().exec.prompt_open());
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, &format!("Session Python: {}", python.display())).is_none());
    assert!(!notebook.state.active_doc().unwrap().buffer.text().contains("Session Python"));
}

#[test]
fn narrow_review_keeps_cancel_reachable_and_document_replacement_clears_selection() {
    let mut notebook = Notebook::new(json!([]));
    notebook.screen = egui::vec2(300., 300.);
    let python = std::env::current_exe().unwrap();
    notebook.enter_python(python.to_str().unwrap());
    assert!(!notebook.draft().exec.prompt_open());
    notebook.click("Run Cell");
    notebook.frame(vec![]);
    notebook.frame(vec![]);
    let frame = notebook.frame(vec![]);
    let trust = label(&frame, "Trust and Run Locally").unwrap();
    assert!(trust.y < notebook.screen.y);
    notebook.click("Cancel");
    assert!(!notebook.draft().exec.prompt_open());
    notebook.click("Run Cell");
    notebook
        .state
        .active_doc_mut()
        .unwrap()
        .replace_all_text(r#"{"nbformat":4,"cells":[{"cell_type":"code","source":"new"}]}"#);
    notebook.frame(vec![]);
    let draft = notebook.draft();
    assert!(!draft.exec.prompt_open() && draft.exec.kernel.is_none());
    assert_eq!(draft.edited.as_deref(), Some("new"));
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, &format!("Session Python: {}", python.display())).is_none());
}

#[test]
fn executable_replacement_after_review_prevents_start() {
    let mut notebook = Notebook::new(json!([]));
    let folder = tempfile::tempdir().unwrap();
    let python = folder.path().join("Python 環境.exe");
    std::fs::write(&python, b"fixture").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    notebook.enter_python(python.to_str().unwrap());
    notebook.click("Run Cell");
    std::fs::write(&python, b"changed fixture").unwrap();
    notebook.click("Trust and Run Locally");
    let start = Instant::now();
    while notebook.draft().exec.kernel.is_some() {
        assert!(start.elapsed() < Duration::from_secs(5));
        notebook.frame(vec![]);
        std::thread::yield_now();
    }
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, "Python changed or became unavailable. Select Python again.").is_some());
    notebook.click("Run Cell");
    notebook.frame(vec![]);
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, "Trust and Run Locally").is_none());
    notebook.click("Cancel");
}

fn receive(kernel: &Kernel) -> Value {
    kernel.results.lock().unwrap().recv_timeout(Duration::from_secs(35)).unwrap().unwrap()
}

#[test]
fn local_kernel_when_configured() {
    let Some(python) = std::env::var_os("VSRUSTIUM_TEST_JUPYTER_PYTHON") else { return };
    let folder = tempfile::tempdir().unwrap();
    let python = Interpreter::check(std::path::Path::new(&python)).unwrap();
    let kernel = Kernel::start(python, Some(folder.path().to_owned()));
    let run = |id, source: &str| {
        kernel.input.send(Request::Run { id, source: source.into() }).unwrap();
        let result = receive(&kernel);
        assert_eq!(result["id"], id);
        result
    };
    assert_eq!(run(1, "x=41")["execution_count"], 1);
    assert_eq!(plain(&run(2, "x+1")).trim(), "42");
    assert!(plain(&run(3, "1/0")).contains("ZeroDivisionError"));
    assert!(plain(&run(4, "print(x)")).contains("41"));

    let png = picture(8, 4);
    let display = format!(
        "from IPython.display import display\ndisplay({{'image/png':'{png}', 'text/html':'never'}}, raw=True)"
    );
    let result = run(5, &display);
    let data = &result["outputs"][0]["data"];
    assert_eq!(data["image/png"], png);
    assert!(data.get("text/html").is_none());
    let image = super::png::Budget::new(2048).decode(&data["image/png"]).unwrap();
    assert_eq!(image[(0, 0)], egui::Color32::from_rgb(18, 75, 120));
    let oversized = run(6, "display({'image/png':'A'*1600000, 'text/plain':'fallback'}, raw=True)");
    assert!(oversized["outputs"][0]["data"].get("image/png").is_none());
    assert!(plain(&oversized).contains("fallback"));

    // Wait for a real side effect so the interrupt hits executing Python,
    // not the startup queue or an idle interpreter.
    kernel
        .input
        .send(Request::Run {
            id: 7,
            source: concat!(
                "from pathlib import Path\nimport time\n",
                "deadline = time.monotonic() + 30\n",
                "Path('running').write_text('yes')\n",
                "while time.monotonic() < deadline:\n    pass\n",
            )
            .into(),
        })
        .unwrap();
    let start = Instant::now();
    while !folder.path().join("running").is_file() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    kernel.input.send(Request::Interrupt { id: 7 }).unwrap();
    assert_eq!(receive(&kernel), json!({"id":7,"cancelled":true}));
    kernel.input.send(Request::Interrupt { id: 7 }).unwrap();
    assert_eq!(plain(&run(8, "x + 1")).trim(), "42");

    // Abrupt death sends neither an idle status nor an execute reply. Keep
    // the bridge input open so EOF cannot accidentally satisfy this test.
    kernel.input.send(Request::Run { id: 9, source: "import os; os._exit(1)".into() }).unwrap();
    let error = kernel
        .results
        .lock()
        .unwrap()
        .recv_timeout(Duration::from_secs(8))
        .expect("Kernel death should be detected well before the 120 second cell timeout")
        .unwrap_err();
    assert!(error.contains("kernel exited unexpectedly"), "{error}");
}

#[test]
fn background_reload_preserves_active_notebook_draft_kernel_and_file_conflict() {
    let mut notebook = Notebook::new(json!([]));
    let other = notebook._profile.path().join("other.txt");
    let file = notebook._profile.path().join("draft.ipynb");
    let book = notebook.state.active_doc().unwrap().buffer.text();
    std::fs::write(&file, &book).unwrap();
    std::fs::write(&other, "old").unwrap();
    notebook.state.open_file(&other);
    notebook.state.open_file(&file);
    notebook.state.overlay = Overlay::Notebook;
    let mock = notebook.mock();
    let mut draft = notebook.draft();
    draft.edited = Some("x = 42".into());
    notebook.ctx.data_mut(|d| d.insert_temp(slot(), draft));
    notebook.click("Run Cell");
    let request = mock.commands.try_recv().unwrap();
    assert_eq!(request, Request::Run { id: 1, source: "x = 42".into() });
    std::fs::write(&file, book.replace("41", "43")).unwrap();
    std::fs::write(&other, "new").unwrap();
    assert!(notebook.state.reload_clean_buffer(&other));
    assert!(!notebook.state.reload_clean_buffer(&file));
    notebook.frame(vec![]);
    assert!(notebook.draft().exec.busy());
    assert_eq!(notebook.draft().edited.as_deref(), Some("x = 42"));
    mock.replies.send(Ok(json!({"id":1,"execution_count":1,"outputs":[]}))).unwrap();
    notebook.frame(vec![]);
    assert!(notebook.draft().exec.reply.is_some());
    assert_eq!(notebook.state.active_doc().unwrap().buffer.text(), book);
    let canonical = std::fs::canonicalize(&file).unwrap();
    assert!(notebook.state.check_file_conflict(&canonical));
    notebook.state.overlay = Overlay::None;
    assert!(notebook.state.reload_clean_buffer(&file));
}
