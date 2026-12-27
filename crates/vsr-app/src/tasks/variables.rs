//! Single-pass task and launch substitution. Expanded text is always data,
//! even if a file name happens to contain another variable expression.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use super::MAX_BYTES;

fn folder<'a>(
    root: &'a Path,
    folders: &'a [(PathBuf, String)],
    name: Option<&str>,
) -> Result<&'a Path, String> {
    let Some(name) = name else { return Ok(root) };
    let mut found = folders.iter().filter(|(_, label)| name == label);
    let Some((path, _)) = found.next() else {
        return Err(format!("Unknown workspace folder {name:?}"));
    };
    if found.next().is_some() {
        return Err(format!("Ambiguous workspace folder {name:?}. Assign unique folder names."));
    }
    Ok(path)
}

fn containing_folder<'a>(
    root: &'a Path,
    folders: &'a [(PathBuf, String)],
    file: &Path,
) -> Result<&'a Path, String> {
    if file.starts_with(root) {
        return Ok(root);
    }
    folders
        .iter()
        .find(|(path, _)| file.starts_with(path))
        .map(|(path, _)| path.as_path())
        .ok_or_else(|| "Active file is outside the workspace".into())
}

// The workspace and open documents have canonical absolute paths. For files in
// a sibling folder we need e.g. ../client/app.js, not a path under the server.
// A different Windows volume has no relative spelling.
pub(crate) fn relative(base: &Path, file: &Path) -> PathBuf {
    // Keep an existing relative spelling, including mixed separators in a
    // Windows document path. Only cross-folder paths need reconstruction.
    if let Ok(path) = file.strip_prefix(base) {
        return if path.as_os_str().is_empty() { PathBuf::from(".") } else { path.to_owned() };
    }
    let shared = base.components().zip(file.components()).take_while(|(a, b)| a == b).count();
    if shared == 0 {
        return file.to_owned();
    }
    let mut result = PathBuf::new();
    for _ in base.components().skip(shared) {
        result.push("..");
    }
    result.extend(file.components().skip(shared));
    result
}

// Windows canonicalization adds a device prefix that many command-line
// programs and Windows PowerShell cannot combine with / or relative paths.
pub(crate) fn command_path(path: &Path) -> Result<Cow<'_, str>, String> {
    let text = path.to_str().ok_or("Expected a UTF-8 path")?;
    #[cfg(windows)]
    {
        if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
            return Ok(Cow::Owned(format!(r"\\{share}")));
        }
        if let Some(drive) = text.strip_prefix(r"\\?\") {
            if drive.as_bytes().get(1) != Some(&b':') {
                return Err("Unsupported Windows device path".into());
            }
            return Ok(Cow::Borrowed(drive));
        }
    }
    Ok(Cow::Borrowed(text))
}

fn parent(file: &Path) -> Result<&Path, &'static str> {
    file.parent().ok_or("File has no parent directory")
}

fn basename(path: &Path) -> Result<&Path, &'static str> {
    path.file_name().map(Path::new).ok_or("Path has no basename")
}

pub(crate) fn expand_variables(
    text: &str,
    root: &Path,
    file: Option<&Path>,
    folders: &[(PathBuf, String)],
) -> Result<String, String> {
    expand_for(text, root, file, folders, None)
}

// Map each substitution independently. Replacing a host path in the final
// string could rewrite literal command text or expand a path twice.
pub(super) fn expand_for(
    text: &str,
    root: &Path,
    file: Option<&Path>,
    folders: &[(PathBuf, String)],
    container: Option<&str>,
) -> Result<String, String> {
    let mut output = String::new();
    let mut rest = text;
    while let Some((prefix, tail)) = rest.split_once("${") {
        output.push_str(prefix);
        let (key, next) = tail.split_once('}').ok_or("Unterminated variable")?;
        rest = next;
        let (variable, name) = key.split_once(':').map_or((key, None), |(v, n)| (v, Some(n)));
        let active = || {
            let path = file
                .filter(|path| path.is_absolute())
                .ok_or_else(|| format!("'${{{key}}}' requires an active file with a path"))?;
            if container.is_some()
                && (!path.starts_with(root)
                    || path.components().any(|c| c == std::path::Component::ParentDir))
            {
                return Err("The active file is outside the selected container folder".into());
            }
            Ok::<_, String>(path)
        };
        let scoped = || {
            let path = folder(root, folders, name)?;
            if container.is_some() && path != root {
                return Err(
                    "Another workspace folder cannot be used by this container task".to_owned()
                );
            }
            Ok::<_, String>(path)
        };
        let file_folder = || containing_folder(root, folders, active()?);
        let relative_path;
        let value = match (variable, name) {
            ("workspaceFolder" | "workspaceRoot" | "cwd", _) => scoped()?,
            ("workspaceFolderBasename", _) => basename(scoped()?)?,
            ("fileWorkspaceFolder", None) => file_folder()?,
            ("fileWorkspaceFolderBasename", None) => basename(file_folder()?)?,
            ("relativeFile" | "relativeFileDirname", _) => {
                file_folder()?;
                let file = active()?;
                let path = if variable == "relativeFileDirname" { parent(file)? } else { file };
                relative_path = relative(scoped()?, path);
                &relative_path
            }
            ("file", None) => active()?,
            ("fileDirname", None) => parent(active()?)?,
            ("fileDirnameBasename", None) => basename(parent(active()?)?)?,
            ("fileBasename", None) => basename(active()?)?,
            ("fileBasenameNoExtension", None) => {
                Path::new(active()?.file_stem().ok_or("File has no stem")?)
            }
            ("fileExtname", None) => {
                if let Some(ext) = active()?.extension() {
                    output.push('.');
                    Path::new(ext)
                } else {
                    Path::new("")
                }
            }
            ("pathSeparator" | "/", None) => Path::new(std::path::MAIN_SEPARATOR_STR),
            _ => return Err(format!("Unsupported variable '${{{key}}}'")),
        };
        if let Some(remote) = container {
            if matches!(variable, "pathSeparator" | "/") {
                output.push('/');
            } else if matches!(variable, "workspaceFolderBasename" | "fileWorkspaceFolderBasename")
                || (variable == "fileDirnameBasename" && parent(active()?)? == root)
            {
                output.push_str(remote.rsplit('/').next().unwrap_or_default());
            } else {
                let relative = if value.is_absolute() {
                    let path =
                        value.strip_prefix(root).map_err(|_| "Path outside container folder")?;
                    output.push_str(remote);
                    if !path.as_os_str().is_empty() && !remote.ends_with('/') {
                        output.push('/');
                    }
                    path
                } else {
                    value
                };
                let raw = relative.to_str().ok_or("Expected a UTF-8 path")?;
                #[cfg(windows)]
                let raw = &raw.replace('\\', "/");
                output.push_str(raw);
            }
        } else {
            output.push_str(&command_path(value)?);
        }
        if output.len() as u64 > MAX_BYTES {
            return Err("Expanded value exceeds 1 MiB".into());
        }
    }
    output.push_str(rest);
    if output.len() as u64 > MAX_BYTES {
        return Err("Expanded value exceeds 1 MiB".into());
    }
    if output.contains('\0') {
        return Err("Values cannot contain NUL".into());
    }
    Ok(output)
}

/// Container paths always use POSIX separators, including on Windows hosts.
pub(super) fn container_cwd(root: &str, value: &str) -> Result<PathBuf, String> {
    if value.contains('\\') || value.contains(char::is_control) {
        return Err("Expected a POSIX container directory".into());
    }
    let relative = if value.starts_with('/') {
        if value == root {
            ""
        } else {
            value
                .strip_prefix(root.trim_end_matches('/'))
                .and_then(|s| s.strip_prefix('/'))
                .ok_or("The working directory must be inside the container folder")?
        }
    } else {
        value
    };
    let mut cwd = root.to_owned();
    for part in relative.split('/') {
        match part {
            "." | "" => continue,
            ".." => return Err("Use a container working directory without '..'".into()),
            _ => {
                if !cwd.ends_with('/') {
                    cwd.push('/');
                }
                cwd.push_str(part);
            }
        }
    }
    Ok(cwd.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_single_pass_named_relative_and_active_paths() {
        let base = std::env::temp_dir();
        let server = base.join("backend");
        let client = base.join("client app");
        let folders = [(server.clone(), "API".into()), (client.clone(), "Веб".into())];
        let file = client.join("src").join("${input:name}.rs");
        let expand = |text| expand_variables(text, &server, Some(&file), &folders).unwrap();
        assert_eq!(expand("${workspaceFolderBasename}"), "backend");
        assert_eq!(expand("${workspaceFolderBasename:Веб}"), "client app");
        assert_eq!(expand("${fileWorkspaceFolder}"), command_path(&client).unwrap());
        assert_eq!(expand("${fileWorkspaceFolderBasename}"), "client app");
        assert_eq!(expand("${fileDirnameBasename}"), "src");
        assert_eq!(expand("${workspaceFolder:Веб}"), command_path(&client).unwrap());
        assert_eq!(expand("${fileBasenameNoExtension}${fileExtname}"), "${input:name}.rs");
        assert_eq!(
            Path::new(&expand("${relativeFile}")),
            Path::new("../client app/src/${input:name}.rs")
        );
        assert_eq!(expand("${relativeFileDirname:Веб}"), "src");
        assert_eq!(
            expand_variables("${relativeFileDirname}", &server, Some(&server.join("f")), &folders)
                .unwrap(),
            "."
        );
        assert_eq!(expand("a${/}b"), format!("a{}b", std::path::MAIN_SEPARATOR));
    }

    #[test]
    fn rejects_ambiguous_names_external_relative_paths_and_executable_variables() {
        let base = std::env::temp_dir();
        let folders = [(base.join("one"), "App".into()), (base.join("two"), "App".into())];
        let file = base.join("unrelated");
        for text in [
            "${workspaceFolder:App}",
            "${workspaceFolder:Missing}",
            "${fileWorkspaceFolder}",
            "${relativeFile}",
            "${command:run}",
            "${input:arg}",
            "${env:PATH}",
            "${",
            "nul\0",
        ] {
            assert!(
                expand_variables(text, &folders[0].0, Some(&file), &folders).is_err(),
                "{text}"
            );
        }
        let long = "${workspaceFolder}".repeat(2048);
        let root = base.join("a".repeat(1024));
        assert!(expand_variables(&long, &root, None, &[]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_tool_paths_handle_canonical_drives_and_shares() {
        for (root, expected) in
            [(r"\\?\C:\src", r"C:\src"), (r"\\?\UNC\server\share", r"\\server\share")]
        {
            assert_eq!(
                expand_variables("${workspaceFolder}", Path::new(root), None, &[]).unwrap(),
                expected
            );
        }
        assert_eq!(
            relative(Path::new(r"C:\src"), Path::new(r"D:\docs\test.rs")),
            Path::new(r"D:\docs\test.rs")
        );
    }
}
