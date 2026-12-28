//! Linux SSHFS mounts. Avoid probing a remote server to check local mount identity.
use super::Workspace;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) struct Mount {
    pub(super) local: PathBuf,
    pub(super) previous: Workspace,
    id: Option<u64>,
}

const LOST: &str =
    "SSHFS is no longer mounted here. Save a copy outside the remote folder before disconnecting.";

fn mount_id(path: &Path) -> Result<Option<u64>, String> {
    if !cfg!(target_os = "linux") {
        return Err("SSHFS workspaces require Linux.".into());
    }
    let entries = std::fs::read("/proc/self/mountinfo")
        .map_err(|e| format!("Cannot verify SSHFS in /proc/self/mountinfo: {e}"))?;
    find_mount(&entries, path)
}

// Field 5 uses octal escapes for spaces, tabs, newlines and backslashes.
// Compare raw bytes so non-UTF-8 paths never alias a different mount.
fn find_mount(entries: &[u8], path: &Path) -> Result<Option<u64>, String> {
    let mut escaped = Vec::new();
    for &byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b' ' => escaped.extend_from_slice(br"\040"),
            b'\t' => escaped.extend_from_slice(br"\011"),
            b'\n' => escaped.extend_from_slice(br"\012"),
            b'\\' => escaped.extend_from_slice(br"\134"),
            _ => escaped.push(byte),
        }
    }
    let mut found = None;
    for entry in entries.split(|&b| b == b'\n') {
        let mut fields = entry.split(|&b| b == b' ');
        let id = fields.next();
        if fields.nth(3) != Some(escaped.as_slice()) {
            continue;
        }
        if found.is_some()
            || !fields.any(|field| field == b"-")
            || fields.next() != Some(b"fuse.sshfs")
        {
            return Err("The SSHFS mount point is occupied by another filesystem.".into());
        }
        let id = id
            .and_then(|value| std::str::from_utf8(value).ok())
            .and_then(|n| n.parse::<u64>().ok())
            .ok_or("Invalid SSHFS mount ID")?;
        found = Some(id);
    }
    Ok(found)
}

fn helper(name: &str) -> Result<PathBuf, String> {
    vsr_lsp::find_in_path(name)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| format!("Cannot find {name} in an absolute PATH directory"))
}

fn mount_command(sshfs: &Path, source: &str, local: &Path) -> Command {
    let mut command = Command::new(sshfs);
    // Do not transform remote targets into links that the local host follows.
    command.args([
        "-o",
        "BatchMode=yes,StrictHostKeyChecking=yes,ConnectTimeout=12,contain_symlinks,noexec,nosuid,nodev",
    ]).arg(source).arg(local);
    command
}

pub(super) fn unmount_command(local: &Path) -> Result<Command, String> {
    let mut command = Command::new(helper("fusermount3")?);
    command.args(["-u", "--"]).arg(local);
    Ok(command)
}

impl Mount {
    pub(super) fn connect(source: String, previous: Workspace) -> Result<Self, String> {
        previous.validate()?;
        let local = std::env::temp_dir().canonicalize().map_err(|e| e.to_string())?.join(format!(
            "vsrustium-sshfs-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder.create(&local).map_err(|e| e.to_string())?;
        let mut mount = Self { local, previous, id: None };
        // Refuse to start if this process cannot validate the result.
        if mount_id(&mount.local)?.is_some() {
            return Err("SSHFS mount point is already occupied.".into());
        }
        #[cfg(unix)]
        let underlying = std::fs::File::open(&mount.local).map_err(|e| e.to_string())?;
        // Check the detach helper before starting a new session.
        helper("fusermount3")?;
        let output = mount_command(&helper("sshfs")?, &source, &mount.local)
            .output()
            .map_err(|e| format!("Cannot run sshfs: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "SSHFS mount failed (requires contain_symlinks support): {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        mount.id = Some(mount_id(&mount.local)?.ok_or(LOST)?);
        // This descriptor still refers to the hidden *local* directory. If
        // someone unmounts outside the editor, ordinary writes cannot fill it.
        // Never chmod the mounted path: that would change remote permissions.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            underlying
                .set_permissions(std::fs::Permissions::from_mode(0o500))
                .map_err(|e| format!("Cannot protect the local mount directory: {e}"))?;
        }
        Ok(mount)
    }

    pub(super) fn ensure_attached(&self) -> Result<(), String> {
        if self.id.is_none() || mount_id(&self.local)? != self.id {
            return Err(LOST.into());
        }
        Ok(())
    }

    pub(super) fn unmount(&mut self) -> Result<(), String> {
        let Some(id) = self.id else { return Ok(()) };
        if let Some(current) = mount_id(&self.local)? {
            if current != id {
                return Err(
                    "The SSHFS mount changed. Refusing to unmount a different session.".into()
                );
            }
            let output = unmount_command(&self.local)?
                .output()
                .map_err(|e| format!("Cannot run fusermount3: {e}"))?;
            if mount_id(&self.local)?.is_some() {
                return Err(format!(
                    "Unmount failed at {}: {}",
                    self.local.display(),
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
        }
        self.id = None;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn fixture(local: PathBuf, previous: Workspace, id: Option<u64>) -> Self {
        Self { local, previous, id }
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        if let Err(e) = self.unmount() {
            tracing::warn!("{e}");
        } else {
            // Never recurse into a mount point.
            let _ = std::fs::remove_dir(&self.local);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sshfs_uses_resolved_program_and_contains_remote_symlinks() {
        let path = std::env::current_exe().unwrap();
        let local = path.with_file_name("mount point");
        let command = mount_command(&path, "user@example:/project", &local);
        assert_eq!(command.get_program(), path.as_os_str());
        let args = command.get_args().collect::<Vec<_>>();
        assert_eq!(args[0], "-o");
        let options = args[1].to_str().unwrap().split(',').collect::<Vec<_>>();
        for required in [
            "contain_symlinks",
            "BatchMode=yes",
            "StrictHostKeyChecking=yes",
            "noexec",
            "nosuid",
            "nodev",
        ] {
            assert!(options.contains(&required));
        }
        assert!(!options.contains(&"transform_symlinks"));
        assert_eq!(args[2], "user@example:/project");
        assert_eq!(args[3], local.as_os_str());
    }

    #[test]
    fn exact_mount_identity_uses_raw_escaped_paths_and_rejects_overlays() {
        let entry = br"50 1 0:1 / /tmp/a\040b\134c\011d\012e rw shared:2 - fuse.sshfs user@host:/project rw";
        let path = Path::new("/tmp/a b\\c\td\ne");
        assert_eq!(find_mount(entry, path), Ok(Some(50)));
        assert_eq!(find_mount(entry, Path::new("/tmp/a b")), Ok(None));
        assert!(find_mount(&[entry.as_slice(), b"\n", entry.as_slice()].concat(), path).is_err());
        let wrong = b"19 1 0:1 / /tmp/a rw - tmpfs tmpfs rw";
        assert!(find_mount(wrong, Path::new("/tmp/a")).is_err());
        assert!(
            find_mount(b"bad 1 0:1 / /tmp/a rw - fuse.sshfs x rw", Path::new("/tmp/a")).is_err()
        );
    }
}
