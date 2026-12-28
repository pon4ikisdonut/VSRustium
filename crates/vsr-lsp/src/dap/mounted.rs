//! The client and editor speak host paths. Only defined DAP path fields
//! cross the bind mount. Arguments, expressions and variable values are data.
use super::{json, HashMap, LspError, Path, PathBuf, Value, WorkspaceMap};
use std::sync::Mutex;

#[cfg(all(test, target_os = "linux"))]
mod tests;

pub(super) struct Mounted {
    workspace: WorkspaceMap,
    // After a rename or delete we may still need to clear the old source.
    // Only previously verified paths are eligible for such a replacement.
    sources: Mutex<HashMap<PathBuf, PathBuf>>,
}

fn invalid() -> LspError {
    LspError::Protocol(
        "Expected a Python launch or a source in the verified Dev Container mount".into(),
    )
}

impl Mounted {
    pub fn new(workspace: WorkspaceMap) -> Self {
        Self { workspace, sources: Mutex::default() }
    }

    /// False indicates an empty clear for a source that was never installed.
    pub fn outgoing(&self, command: &str, args: &mut Value) -> Result<bool, LspError> {
        if command == "disconnect" {
            return Ok(true);
        }
        if !self.workspace.active() {
            return Err(LspError::Closed);
        }
        match command {
            "launch" => {
                if args["console"] != "internalConsole"
                    || args.as_object().is_none_or(|m| {
                        m.keys().any(|key| {
                            !matches!(
                                key.as_str(),
                                "name"
                                    | "program"
                                    | "cwd"
                                    | "args"
                                    | "env"
                                    | "stopOnEntry"
                                    | "console"
                            )
                        })
                    })
                {
                    return Err(invalid());
                }
                let program = Path::new(args["program"].as_str().ok_or_else(invalid)?);
                let cwd = Path::new(args["cwd"].as_str().ok_or_else(invalid)?);
                let remote = self.workspace.outgoing_file(program)?;
                let directory = self.workspace.outgoing_directory(cwd)?;
                args["program"] = json!(remote);
                args["cwd"] = json!(directory);
                args["subProcess"] = json!(false);
            }
            "setBreakpoints" => {
                let path = Path::new(args["source"]["path"].as_str().ok_or_else(invalid)?);
                let clear = args["breakpoints"].as_array().ok_or_else(invalid)?.is_empty();
                let mut sources = self.sources.lock().map_err(|_| LspError::Closed)?;
                let remote = if clear {
                    // Path equality normalizes repeated separators and ".".
                    // Keep the exact same spelling even if the file is gone.
                    if !self.workspace.contains(path) {
                        return Err(invalid());
                    }
                    let Some(saved) = sources.remove(path) else { return Ok(false) };
                    saved
                } else {
                    let dest = self.workspace.outgoing_file(path)?;
                    sources.insert(path.to_owned(), dest.clone());
                    dest
                };
                args["source"] = json!({"path": remote});
            }
            "initialize" | "configurationDone" | "threads" | "stackTrace" | "scopes"
            | "variables" | "evaluate" | "continue" | "next" | "stepIn" | "stepOut" | "pause" => {}
            _ => return Err(invalid()),
        }
        Ok(true)
    }

    fn source(&self, source: &mut Value) -> bool {
        // A sourceReference identifies content supplied by the adapter. Its
        // path can be a display name even when a matching disk file exists.
        let disk = source.get("sourceReference").is_none_or(|r| r.as_u64() == Some(0));
        let Some(path) = source.get_mut("path") else { return false };
        let Some(mapped) = path
            .as_str()
            .filter(|_| disk)
            .and_then(|s| self.workspace.incoming_file(Path::new(s)).ok())
        else {
            // Keep the external frame and its variables, without a host link.
            *path = Value::Null;
            return false;
        };
        *path = json!(mapped);
        true
    }

    pub fn event(&self, body: &mut Value) {
        for field in ["/source", "/breakpoint/source"] {
            if let Some(source) = body.pointer_mut(field) {
                self.source(source);
            }
        }
    }

    pub fn incoming(
        &self,
        command: &str,
        expected: Option<&Path>,
        body: &mut Value,
    ) -> Result<(), LspError> {
        if command != "disconnect" && !self.workspace.active() {
            return Err(LspError::Closed);
        }
        let field = match command {
            "setBreakpoints" => "breakpoints",
            "stackTrace" => "stackFrames",
            _ => return Ok(()),
        };
        if let Some(rows) = body.get_mut(field).and_then(Value::as_array_mut) {
            for row in rows {
                let Some(source) = row.get_mut("source") else { continue };
                let matches = expected
                    .is_none_or(|path| source["path"].as_str().map(Path::new) == Some(path));
                if (!self.source(source) || !matches) && command == "setBreakpoints" {
                    row["source"] = Value::Null;
                    row["verified"] = Value::Bool(false);
                    row["message"] = json!("The adapter returned an unexpected breakpoint source.");
                }
            }
        }
        Ok(())
    }
}
