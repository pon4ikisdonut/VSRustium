use super::*;

#[cfg(target_os = "linux")]
mod live;

fn service(script: &str) -> Value {
    json!({
        "label":"service", "type":"process", "command":"/bin/sh", "args":["-c", script],
        "isBackground":true,
        "problemMatcher":{
            "pattern":{"regexp":"(?!)"},
            "background":{"activeOnStart":false,"beginsPattern":"^Starting$","endsPattern":"^Ready$"}
        }
    })
}

#[test]
fn background_requires_a_manual_local_two_command_plan_and_trust() {
    let f = Fixture::new();
    f.write(service("echo Starting; echo Ready"));
    let workspace = Workspace::snapshot(&f.state).unwrap();
    let mut picker = Picker::load(&workspace, Group::Build, || false).unwrap();
    assert!(picker.approved().is_none());
    let entry = &picker.tasks[picker.selected.unwrap()];
    assert!(entry.resolve(&workspace, &Destination::Host).err().unwrap().contains("Background"));
    if !super::super::background::SUPPORTED {
        assert!(picker.preview.err().unwrap().contains("Linux and macOS"));
        return;
    }
    picker.trusted = true;
    let plan = picker.approved().unwrap();
    let output = f.ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.set_width(245.);
            picker::review(ui, &plan);
        });
    });
    let text = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    for needle in [
        "30 s",
        "Terminate Task",
        "echo Starting",
        "Exact stdout lines",
        "Ready",
        "trace.txt",
        "After ready",
    ] {
        assert!(text.contains(needle), "{needle} missing in {text}");
    }
    assert!(!f.root.join("trace.txt").exists());
    let mut all = Picker::load(&workspace, Group::All, || false).unwrap();
    let index = all.tasks.iter().position(|t| t.label() == "service").unwrap();
    all.select(&workspace, index);
    assert!(all.preview.is_err() && all.approved().is_none());
}

#[test]
fn background_rejects_shells_inherited_matchers_nested_and_parallel_groups() {
    let f = Fixture::new();
    let workspace = Workspace::snapshot(&f.state).unwrap();
    for mode in ["shell", "inherited", "nested", "parallel", "group", "watch"] {
        let mut config = json!({"version":"2.0.0","tasks":[
            service("exit 0"), marker("extra",0),
            {"label":"Build","group":"build","type":"process","command":"tool","dependsOn":"service"}
        ]});
        match mode {
            "shell" => config["tasks"][0]["type"] = json!("shell"),
            "inherited" => {
                let matcher =
                    config["tasks"][0].as_object_mut().unwrap().remove("problemMatcher").unwrap();
                config["problemMatcher"] = matcher;
            }
            "nested" => config["tasks"][0]["dependsOn"] = json!("extra"),
            "parallel" => {
                config["tasks"][2]["dependsOn"] = json!(["service", "extra"]);
                config["tasks"][2]["dependsOrder"] = json!("parallel");
            }
            "group" => {
                config["tasks"][2].as_object_mut().unwrap().remove("command");
            }
            _ => config["tasks"][0]["isWatching"] = json!(true),
        }
        fs::write(f.root.join(".vscode/tasks.json"), config.to_string()).unwrap();
        let picker = Picker::load(&workspace, Group::Build, || false).unwrap();
        assert!(picker.preview.is_err(), "{mode}");
    }
}
