use super::*;
use std::fs;
use std::os::unix::fs::symlink;
use std::sync::Arc;

#[test]
fn map_paths_once_without_touching_breakpoint_code_output_or_values(
) -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?.join("my project");
    let dir = root.join("pkg");
    fs::create_dir_all(&dir)?;
    let file = dir.join("Я %2F.py");
    fs::write(&file, "value = 1\n")?;
    let owner = Arc::new(());
    let map = Mounted::new(WorkspaceMap::new(&root, "/workspace", Arc::downgrade(&owner))?);
    let remote = "/workspace/pkg/Я %2F.py";
    let mut launch = json!({"program":file,"cwd":dir,"console":"internalConsole",
        "args":[file, "space here"], "env":{"KEY":root}});
    assert!(map.outgoing("launch", &mut launch)?);
    assert_eq!(launch["program"], remote);
    assert_eq!(launch["cwd"], "/workspace/pkg");
    assert_eq!(launch["args"][0], json!(file));
    assert_eq!(launch["env"]["KEY"], json!(root));
    assert_eq!(launch["subProcess"], false);

    let mut points = json!({"source":{"path":file},"breakpoints":[
        {"line":1, "condition":"x == '/workspace'", "logMessage":"{x} /workspace"}
    ]});
    assert!(map.outgoing("setBreakpoints", &mut points)?);
    assert_eq!(points["source"]["path"], remote);
    assert_eq!(points["breakpoints"][0]["condition"], "x == '/workspace'");
    let mut reply = json!({"breakpoints":[
        {"verified":true, "source":{"path":remote}}, {"verified":true, "source":{"path":"/etc/passwd"}}
    ]});
    map.incoming("setBreakpoints", Some(Path::new(remote)), &mut reply)?;
    assert_eq!(reply["breakpoints"][0]["source"]["path"], json!(file));
    assert_eq!(reply["breakpoints"][1]["verified"], false);
    let mut vars = json!({"variables":[{"name":"x","value":remote}]});
    map.incoming("variables", None, &mut vars)?;
    assert_eq!(vars["variables"][0]["value"], remote);
    let mut event = json!({"source":{"path":remote},"output":remote});
    map.event(&mut event);
    assert_eq!(event["source"]["path"], json!(file));
    assert_eq!(event["output"], remote);

    fs::rename(&file, dir.join("other.py"))?;
    let alias = root.join("./pkg/Я %2F.py");
    assert!(map
        .outgoing("setBreakpoints", &mut json!({"source":{"path":alias},"breakpoints":[]}))
        .is_err());
    let mut clear = json!({"source":{"path":file},"breakpoints":[]});
    assert!(map.outgoing("setBreakpoints", &mut clear)?);
    assert_eq!(clear["source"]["path"], remote);
    assert!(!map.outgoing("setBreakpoints", &mut json!({"source":{"path":file},"breakpoints":[]}))?);
    drop(owner);
    assert!(map.outgoing("continue", &mut json!({})).is_err());
    assert!(map.outgoing("disconnect", &mut json!({"terminateDebuggee":true}))?);
    Ok(())
}

#[test]
fn reject_links_traversal_and_fake_host_frames() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("root");
    fs::create_dir(&root)?;
    let file = root.join("file.py");
    fs::write(&file, "")?;
    fs::write(base.join("outside.py"), "")?;
    symlink(base.join("outside.py"), root.join("alias.py"))?;
    let owner = Arc::new(());
    let map = Mounted::new(WorkspaceMap::new(&root, "/work", Arc::downgrade(&owner))?);
    let mut trace = json!({"stackFrames":[
        {"id": 1, "source":{"path":"/work/file.py", "sourceReference":0}},
        {"id": 2, "source":{"path":"/work/../outside.py"}},
        {"id": 3, "source":{"path":"/work/alias.py"}},
        {"id": 4, "source":{"path":"/worker/file.py"}},
        {"id": 5, "source":{"path":file}},
        {"id": 6, "source":{"path":"/work//file.py"}},
        {"id": 7, "source":{"path":"/work/file.py","sourceReference":1}}
    ]});
    map.incoming("stackTrace", None, &mut trace)?;
    assert_eq!(trace["stackFrames"][0]["source"]["path"], json!(file));
    for index in 1_usize..7 {
        assert!(trace["stackFrames"][index]["source"]["path"].is_null());
        assert_eq!(trace["stackFrames"][index]["id"], index + 1);
    }
    for path in [base.join("outside.py"), root.join("alias.py"), root.join("../outside.py")] {
        let mut args = json!({"source":{"path":path},"breakpoints":[{"line":1}]});
        assert!(map.outgoing("setBreakpoints", &mut args).is_err());
    }
    for mut bad in [
        json!({"program":file,"cwd":base,"console":"internalConsole"}),
        json!({"program":file,"cwd":root,"console":"integratedTerminal"}),
        json!({"program":file,"cwd":root,"console":"internalConsole","python":"/usr/bin/python"}),
    ] {
        assert!(map.outgoing("launch", &mut bad).is_err());
    }
    assert!(map.outgoing("attach", &mut json!({})).is_err());
    Ok(())
}
