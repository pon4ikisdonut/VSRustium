//! A single verified POSIX bind mount. The editor always sees local URIs.
//! Translate only protocol fields, never source text, edits or hover strings.

use super::{path_to_file_uri, LspError, Path, Value, MAX_DEFINITIONS};
use std::path::PathBuf;
use std::sync::Weak;

#[derive(Debug)]
pub struct WorkspaceMap {
    local: PathBuf,
    remote: PathBuf,
    session: Weak<()>,
}

fn invalid() -> LspError {
    LspError::Protocol(
        "Expected a regular file within the mounted workspace, without links or traversal".into(),
    )
}

fn plain_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains(['\\', ':'])
        && !path.contains(char::is_control)
        && path[1..].split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// Decode exactly once. Encoded path separators, malformed escapes, lossy
/// UTF-8 and authorities must not change the meaning of a file reference.
pub(super) fn decode_file_path(uri: &str) -> Option<String> {
    let raw = uri.strip_prefix("file://")?;
    if !raw.starts_with('/') || raw.contains(['?', '#']) {
        return None;
    }
    let mut bytes = raw.bytes();
    let mut out = Vec::with_capacity(raw.len());
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let hi = char::from(bytes.next()?).to_digit(16)?;
        let lo = char::from(bytes.next()?).to_digit(16)?;
        let decoded = (hi * 16 + lo) as u8;
        if matches!(decoded, b'/' | b'\\') {
            return None;
        }
        out.push(decoded);
    }
    String::from_utf8(out).ok()
}

fn decode(uri: &str) -> Option<PathBuf> {
    let path = decode_file_path(uri)?;
    plain_path(&path).then(|| PathBuf::from(path))
}

impl WorkspaceMap {
    /// The transport owner has independently verified the actual bind mount.
    pub fn new(local: &Path, remote: &str, session: Weak<()>) -> Result<Self, LspError> {
        if !local.to_str().is_some_and(plain_path)
            || !plain_path(remote)
            || !local.is_dir()
            || local.canonicalize()? != local
        {
            return Err(LspError::Protocol("Expected canonical POSIX workspace roots".into()));
        }
        Ok(Self { local: local.to_owned(), remote: remote.into(), session })
    }

    pub(super) fn local_root(&self) -> &Path {
        &self.local
    }

    pub(crate) fn active(&self) -> bool {
        self.session.strong_count() > 0
    }

    #[must_use]
    pub fn contains(&self, path: &Path) -> bool {
        self.active()
            && path != self.local
            && path.starts_with(&self.local)
            && path.to_str().is_some_and(plain_path)
    }

    fn verify(&self, local: &Path) -> Result<(), LspError> {
        if !self.contains(local)
            || local.canonicalize().ok().as_deref() != Some(local)
            || !local.is_file()
        {
            return Err(invalid());
        }
        Ok(())
    }

    /// DAP uses raw POSIX paths. Never URI-decode a literal file name.
    pub fn outgoing_file(&self, local: &Path) -> Result<PathBuf, LspError> {
        self.verify(local)?;
        Ok(self.remote.join(local.strip_prefix(&self.local).map_err(|_| invalid())?))
    }

    /// A launch cwd may be the bind root itself or a real subdirectory.
    pub fn outgoing_directory(&self, local: &Path) -> Result<PathBuf, LspError> {
        if !self.active()
            || !local.to_str().is_some_and(plain_path)
            || !local.is_dir()
            || local.canonicalize().ok().as_deref() != Some(local)
        {
            return Err(LspError::Protocol(
                "Expected a directory inside the verified bind mount".into(),
            ));
        }
        let relative = local.strip_prefix(&self.local).map_err(|_| invalid())?;
        Ok(if relative.as_os_str().is_empty() {
            self.remote.clone()
        } else {
            self.remote.join(relative)
        })
    }

    pub(crate) fn incoming_file(&self, remote: &Path) -> Result<PathBuf, LspError> {
        if !remote.to_str().is_some_and(plain_path) {
            return Err(invalid());
        }
        let local = self.local.join(remote.strip_prefix(&self.remote).map_err(|_| invalid())?);
        self.verify(&local)?;
        Ok(local)
    }

    pub(super) fn incoming_uri(&self, uri: &str) -> Result<String, LspError> {
        let remote = decode(uri).ok_or_else(invalid)?;
        Ok(path_to_file_uri(&self.incoming_file(&remote)?))
    }

    fn send_uri(&self, value: &mut Value, root: bool) -> Result<(), LspError> {
        let local = value.as_str().and_then(decode).ok_or_else(invalid)?;
        if root {
            if local != self.local {
                return Err(invalid());
            }
        } else {
            self.verify(&local)?;
        }
        let relative = local.strip_prefix(&self.local).map_err(|_| invalid())?;
        let path = if root { self.remote.clone() } else { self.remote.join(relative) };
        *value = Value::String(path_to_file_uri(&path));
        Ok(())
    }

    pub(super) fn outgoing(&self, method: &str, params: &mut Value) -> Result<(), LspError> {
        // Requests and notifications may still be queued when the route is
        // detached. Only teardown remains authorized after session invalidation.
        if matches!(method, "shutdown" | "exit") {
            return Ok(());
        }
        if self.session.strong_count() == 0 {
            return Err(LspError::Closed);
        }
        if method == "initialize" {
            // A host PID has no meaning in the container's PID namespace.
            let params = params.as_object_mut().ok_or_else(invalid)?;
            params.insert("processId".into(), Value::Null);
            self.send_uri(params.get_mut("rootUri").ok_or_else(invalid)?, true)?;
            if let Some(folders) = params.get_mut("workspaceFolders") {
                let folders = folders.as_array_mut().ok_or_else(invalid)?;
                if folders.len() != 1 {
                    return Err(invalid());
                }
                self.send_uri(folders[0].get_mut("uri").ok_or_else(invalid)?, true)?;
            }
        } else if method.starts_with("textDocument/") {
            let uri = params.pointer_mut("/textDocument/uri").ok_or_else(invalid)?;
            self.send_uri(uri, false)?;
        } else if method != "initialized" {
            return Err(LspError::Protocol("Unsupported mapped language server method".into()));
        }
        Ok(())
    }

    fn receive_uri(&self, uri: &mut Value) -> Result<(), LspError> {
        let local = self.incoming_uri(uri.as_str().ok_or_else(invalid)?)?;
        *uri = Value::String(local);
        Ok(())
    }

    fn location(&self, value: &mut Value) -> Result<(), LspError> {
        for key in ["uri", "targetUri"] {
            if let Some(uri) = value.get_mut(key) {
                self.receive_uri(uri)?;
            }
        }
        Ok(())
    }

    fn edit(&self, value: &mut Value) -> Result<(), LspError> {
        if let Some(changes) = value.get_mut("changes") {
            let changes = changes.as_object_mut().ok_or_else(invalid)?;
            for (uri, edits) in std::mem::take(changes) {
                if changes.insert(self.incoming_uri(&uri)?, edits).is_some() {
                    return Err(invalid());
                }
            }
        }
        if let Some(items) = value.get_mut("documentChanges") {
            for item in items.as_array_mut().ok_or_else(invalid)? {
                // Reject the whole edit rather than silently dropping a resource operation.
                let uri = item.pointer_mut("/textDocument/uri").ok_or_else(invalid)?;
                self.receive_uri(uri)?;
            }
        }
        Ok(())
    }

    pub(super) fn response(&self, method: &str, value: &mut Value) -> Result<(), LspError> {
        match method {
            "textDocument/definition"
            | "textDocument/implementation"
            | "textDocument/typeDefinition"
            | "textDocument/references" => {
                if let Some(items) = value.as_array_mut() {
                    if method != "textDocument/references" {
                        // Keep the overflow marker used by goto_target. Discard
                        // the tail before probing the filesystem for each URI.
                        items.truncate(MAX_DEFINITIONS + 1);
                    }
                    for item in items {
                        self.location(item)?;
                    }
                } else {
                    self.location(value)?;
                }
            }
            "textDocument/rename" => self.edit(value)?,
            "textDocument/codeAction" => {
                for action in value.as_array_mut().into_iter().flatten() {
                    if let Some(edit) = action.get_mut("edit") {
                        self.edit(edit)?;
                    }
                }
            }
            "textDocument/documentSymbol" => {
                for symbol in value.as_array_mut().into_iter().flatten() {
                    if let Some(location) = symbol.get_mut("location") {
                        self.location(location)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use serde_json::json;

    #[test]
    fn rejects_authorities_relative_paths_and_encoded_traversal() {
        for bad in [
            "file://server/workspace/a",
            "file:////workspace/a",
            "file:///workspace//a",
            "file:///workspace/./a",
            "file:///workspace/%2E%2e/a",
            "file:///workspace/a%2fb",
            "file:///workspace/..%5Csecret",
            "file:///workspace/a%00b",
            "file:///workspace/a?q",
            "file:///workspace/a#b",
            "file:///workspace/%zz",
            "file:///workspace/%FF",
            "file:///workspace/%",
            "file:///C:/file",
            "https://host/file",
        ] {
            assert!(decode(bad).is_none(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn unicode_paths_and_edits_cross_the_bind_mount_but_content_is_opaque() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let file = root.join("тест # %.rs");
        std::fs::write(&file, "fn f() {}").unwrap();
        let owner = std::sync::Arc::new(());
        let map =
            WorkspaceMap::new(&root, "/work space", std::sync::Arc::downgrade(&owner)).unwrap();
        let local = path_to_file_uri(&file);
        let remote = "file:///work%20space/%D1%82%D0%B5%D1%81%D1%82%20%23%20%25.rs";
        let mut init = json!({"rootUri":path_to_file_uri(&root),"processId":123,
            "workspaceFolders":[{"uri":path_to_file_uri(&root),"name":"label"}]});
        map.outgoing("initialize", &mut init).unwrap();
        assert_eq!(init["rootUri"], "file:///work%20space");
        assert_eq!(init["workspaceFolders"][0]["uri"], "file:///work%20space");
        assert!(init["processId"].is_null());
        let mut open = json!({"textDocument":{"uri":local,"text":local}});
        map.outgoing("textDocument/didOpen", &mut open).unwrap();
        assert_eq!(open["textDocument"]["uri"], remote);
        assert_eq!(open["textDocument"]["text"], local);
        assert_eq!(map.incoming_uri(remote).unwrap(), local);
        let mut edits = json!([{"edit":{"changes":{(remote):[{"newText":remote}]},
            "documentChanges":[{"textDocument":{"uri":remote},"edits":[]}]}}]);
        map.response("textDocument/codeAction", &mut edits).unwrap();
        assert_eq!(edits[0]["edit"]["changes"][&local][0]["newText"], remote);
        assert_eq!(edits[0]["edit"]["documentChanges"][0]["textDocument"]["uri"], local);
        for method in [
            "textDocument/definition",
            "textDocument/implementation",
            "textDocument/typeDefinition",
        ] {
            let mut locations = json!([{"uri": remote}, {"targetUri": remote}]);
            map.response(method, &mut locations).unwrap();
            assert_eq!(locations, json!([{"uri":local},{"targetUri":local}]));
            let mut outside = json!({"targetUri":"file:///not-mounted/lib.rs"});
            assert!(map.response(method, &mut outside).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn mapped_navigation_checks_only_retained_locations_including_overflow() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let file = root.join("local.rs");
        std::fs::write(&file, "fn f() {}").unwrap();
        let owner = std::sync::Arc::new(());
        let map = WorkspaceMap::new(&root, "/src", std::sync::Arc::downgrade(&owner)).unwrap();
        let local = path_to_file_uri(&file);
        let mut reply = vec![json!({"targetUri":"file:///src/local.rs"}); MAX_DEFINITIONS + 1];
        reply.push(json!({"targetUri":"file:///outside/lib.rs"}));
        for method in [
            "textDocument/definition",
            "textDocument/implementation",
            "textDocument/typeDefinition",
        ] {
            let mut locations = Value::Array(reply.clone());
            map.response(method, &mut locations).unwrap();
            let mapped = locations.as_array().unwrap();
            assert_eq!(mapped.len(), MAX_DEFINITIONS + 1);
            assert!(mapped.iter().all(|item| item["targetUri"] == local));
            let mut outside = Value::Array(reply[1..].to_vec());
            assert!(map.response(method, &mut outside).is_err());
        }
        assert!(map.response("textDocument/references", &mut Value::Array(reply)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn no_outside_documents_links_or_partial_workspace_edits() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().canonicalize().unwrap();
        let root = parent.join("workspace");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("ok"), "a").unwrap();
        std::fs::write(parent.join("foreign"), "b").unwrap();
        std::os::unix::fs::symlink(&parent, root.join("link")).unwrap();
        let owner = std::sync::Arc::new(());
        let map = WorkspaceMap::new(&root, "/src", std::sync::Arc::downgrade(&owner)).unwrap();
        for uri in [
            "file:///src/link/foreign",
            "file:///src2/foreign",
            "file:///src/%2e%2e/foreign",
            "file:///src/missing",
            "file:///etc/passwd",
        ] {
            assert!(map.incoming_uri(uri).is_err(), "{uri}");
        }
        for file in [root.join("link/foreign"), parent.join("foreign")] {
            let mut change = json!({"textDocument":{"uri":path_to_file_uri(&file)}});
            assert!(map.outgoing("textDocument/didChange", &mut change).is_err());
        }
        let mut mixed = json!({"changes":{"file:///src/ok":[],"file:///src/link/foreign":[]}});
        assert!(map.response("textDocument/rename", &mut mixed).is_err());
        let mut unsupported = json!({"documentChanges":[{"kind":"delete","uri":"file:///src/ok"}]});
        assert!(map.response("textDocument/rename", &mut unsupported).is_err());
        assert!(map.incoming_uri("file:///src/ok").is_ok());
        drop(owner);
        assert!(map.incoming_uri("file:///src/ok").is_err());
        let mut stale = json!({"textDocument":{"uri":path_to_file_uri(&root.join("ok"))}});
        assert!(matches!(
            map.outgoing("textDocument/didChange", &mut stale),
            Err(LspError::Closed)
        ));
        assert!(map.outgoing("shutdown", &mut Value::Null).is_ok());
    }
}
