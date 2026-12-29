//! Recognize our system packages and AppDir. A notification can show a
//! package size, but this hint never authorizes a download or a replacement.
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use vsr_workspace::snapshot::open_regular_nofollow;

const LIMIT: u64 = 64 * 1024;
const BINARY: &str = "usr/bin/vsr-app";
const DEB_LIST: &str = "var/lib/dpkg/info/vsrustium.list";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Package {
    Deb,
    Arch,
    Image,
    Unknown,
}

impl Package {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Deb => "Debian/Ubuntu amd64 (.deb)",
            Self::Arch => "Arch/Artix x86_64 (.pkg.tar.zst)",
            Self::Image => "Linux x86_64 AppImage",
            Self::Unknown => "Linux package (unconfirmed)",
        }
    }
}

pub(super) fn detect() -> Option<Package> {
    let Ok(exe) = std::env::current_exe() else { return Some(Package::Unknown) };
    if exe.file_name().is_some_and(|s| s == "AppRun") {
        return Some(image(&exe).unwrap_or(Package::Unknown));
    }
    // Do not probe a system database for an AppImage, a Cargo checkout,
    // a copy of the binary elsewhere, or a program in a workspace.
    if exe.parent() != Some(Path::new("/usr/bin")) {
        return None;
    }
    let system = System { root: Path::new("/"), uid: 0 };
    if exe != system.root.join(BINARY) {
        return Some(Package::Unknown);
    }
    let Ok(live) = fs::metadata("/proc/self/exe") else { return Some(Package::Unknown) };
    Some(system.identify(&live).unwrap_or(Package::Unknown))
}

// The runtime may mount the payload or extract it to a private directory.
// Check the actual running AppRun and the desktop entry built in appimage.py.
// Never use APPDIR, APPIMAGE, TMPDIR or an executable found on PATH.
fn image(exe: &Path) -> io::Result<Package> {
    let live = fs::metadata("/proc/self/exe")?;
    let root = exe.parent().ok_or_else(invalid)?;
    let layout = System { root, uid: live.uid() };
    layout.image(&live)
}

struct System<'a> {
    root: &'a Path,
    uid: u32,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl System<'_> {
    fn accepts(&self, meta: &fs::Metadata) -> bool {
        meta.uid() == self.uid && meta.mode() & 0o022 == 0
    }

    fn metadata(&self, path: &Path) -> io::Result<fs::Metadata> {
        let mut current = self.root.to_owned();
        for part in path.strip_prefix(self.root).map_err(|_| invalid())? {
            current.push(part);
            let meta = current.symlink_metadata()?;
            if !self.accepts(&meta) {
                return Err(invalid());
            }
            if current == path {
                return if meta.is_file() && meta.nlink() == 1 { Ok(meta) } else { Err(invalid()) };
            }
            if !meta.is_dir() {
                return Err(invalid());
            }
        }
        Err(invalid())
    }

    fn record(&self, relative: &str) -> io::Result<Option<String>> {
        let path = self.root.join(relative);
        let before = match self.metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        let file = open_regular_nofollow(&path)?;
        let after = file.metadata()?;
        if !self.accepts(&after)
            || before.dev() != after.dev()
            || before.ino() != after.ino()
            || after.len() > LIMIT
        {
            return Err(invalid());
        }
        let mut contents = String::new();
        file.take(LIMIT + 1).read_to_string(&mut contents)?;
        if contents.len() as u64 != after.len() || contents.contains('\0') {
            return Err(invalid());
        }
        Ok(Some(contents))
    }

    fn image(&self, live: &fs::Metadata) -> io::Result<Package> {
        let parent = self.root.symlink_metadata()?;
        if !parent.is_dir() || !self.accepts(&parent) {
            return Err(invalid());
        }
        let disk = self.metadata(&self.root.join("AppRun"))?;
        if live.dev() != disk.dev() || live.ino() != disk.ino() || disk.mode() & 0o111 == 0 {
            return Ok(Package::Unknown);
        }
        let desktop = self.record("vsrustium.desktop")?.ok_or_else(invalid)?;
        let license = self.record("LICENSE-AppImage")?.ok_or_else(invalid)?;
        let expected = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packaging/linux/vsrustium.desktop"
        ));
        let notice = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packaging/linux/LICENSE-AppImage"
        ));
        if desktop == expected.replace("\r\n", "\n").replace("Exec=vsr-app ", "Exec=AppRun ")
            && license == notice.replace("\r\n", "\n")
        {
            return Ok(Package::Image);
        }
        Ok(Package::Unknown)
    }

    fn identify(&self, live: &fs::Metadata) -> io::Result<Package> {
        let disk = self.metadata(&self.root.join(BINARY))?;
        if live.dev() != disk.dev() || live.ino() != disk.ino() || disk.mode() & 0o111 == 0 {
            return Ok(Package::Unknown);
        }
        let version = format!("{}-1", crate::updates::VERSION);
        let dir = format!("var/lib/pacman/local/vsrustium-{version}");
        let deb = self.record(DEB_LIST)?;
        let files = self.record(&format!("{dir}/files"))?;
        let desc = self.record(&format!("{dir}/desc"))?;
        let once =
            |text: &str, value: &str| text.lines().filter(|&line| line == value).count() == 1;
        Ok(match (deb, files, desc) {
            (Some(list), None, None)
                if once(&list, "/usr/bin/vsr-app")
                    && once(&list, "/usr/share/applications/vsrustium.desktop") =>
            {
                Package::Deb
            }
            (None, Some(files), Some(desc))
                if section(&files, "%FILES%").is_some_and(|s| {
                    once(s, BINARY) && once(s, "usr/share/applications/vsrustium.desktop")
                }) && section(&desc, "%NAME%") == Some("vsrustium")
                    && section(&desc, "%VERSION%") == Some(&version)
                    && section(&desc, "%ARCH%") == Some("x86_64") =>
            {
                Package::Arch
            }
            _ => Package::Unknown,
        })
    }
}

fn section<'a>(record: &'a str, header: &str) -> Option<&'a str> {
    let mut entries = record.split("\n\n").filter_map(|s| {
        let (key, value) = s.split_once('\n')?;
        (key == header).then(|| value.trim_end_matches('\n'))
    });
    let entry = entries.next()?;
    entries.next().is_none().then_some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn linux_image_hint_needs_the_expected_appdir_and_live_executable() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let layout = System { root, uid: root.metadata()?.uid() };
        let exe = root.join("AppRun");
        fs::write(&exe, "fixture")?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))?;
        let live = exe.metadata()?;
        let package = || layout.image(&live).unwrap_or(Package::Unknown);
        assert_eq!(package(), Package::Unknown);
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/linux");
        let original = fs::read_to_string(src.join("vsrustium.desktop"))?.replace("\r\n", "\n");
        let desktop = root.join("vsrustium.desktop");
        let notice = root.join("LICENSE-AppImage");
        fs::write(
            &notice,
            fs::read_to_string(src.join("LICENSE-AppImage"))?.replace("\r\n", "\n"),
        )?;
        fs::write(&desktop, &original)?;
        assert_eq!(package(), Package::Unknown);
        fs::write(&desktop, original.replace("Exec=vsr-app ", "Exec=AppRun "))?;
        assert_eq!(package(), Package::Image);
        fs::write(&notice, "unrecognized")?;
        assert_eq!(package(), Package::Unknown);
        Ok(())
    }

    #[test]
    fn linux_system_offer_requires_one_consistent_database_and_the_running_binary() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let sys = System { root, uid: root.metadata()?.uid() };
        let exe = root.join(BINARY);
        fs::create_dir_all(exe.parent().unwrap())?;
        fs::write(&exe, "fixture")?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))?;
        let live = exe.metadata()?;
        let package = || sys.identify(&live).unwrap_or(Package::Unknown);
        assert_eq!(package(), Package::Unknown);
        let deb = root.join(DEB_LIST);
        fs::create_dir_all(deb.parent().unwrap())?;
        let list = "/usr/bin/vsr-app\n/usr/share/applications/vsrustium.desktop\n";
        fs::write(&deb, list)?;
        assert_eq!(package(), Package::Deb);
        fs::write(&deb, list.repeat(2))?;
        assert_eq!(package(), Package::Unknown);
        fs::write(&deb, list)?;
        let version = format!("{}-1", crate::updates::VERSION);
        let db = root.join(format!("var/lib/pacman/local/vsrustium-{version}"));
        fs::create_dir_all(&db)?;
        let files = db.join("files");
        let desc = db.join("desc");
        fs::write(
            &files,
            "%FILES%\nusr/bin/vsr-app\nusr/share/applications/vsrustium.desktop\n\n",
        )?;
        fs::write(&desc, format!("%NAME%\nvsrustium\n\n%VERSION%\n{version}\n\n%ARCH%\nx86_64\n"))?;
        assert_eq!(package(), Package::Unknown);
        fs::remove_file(&deb)?;
        assert_eq!(package(), Package::Arch);
        fs::set_permissions(&files, fs::Permissions::from_mode(0o666))?;
        assert_eq!(package(), Package::Unknown);
        fs::set_permissions(&files, fs::Permissions::from_mode(0o644))?;
        assert_eq!(package(), Package::Arch);
        fs::write(&deb, vec![b'X'; LIMIT as usize + 1])?;
        assert!(sys.record(DEB_LIST).is_err());
        fs::remove_file(&deb)?;
        symlink(&desc, &deb)?;
        assert_eq!(package(), Package::Unknown);
        fs::remove_file(&deb)?;
        fs::rename(&exe, root.join("old"))?;
        fs::write(&exe, "different")?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))?;
        assert_eq!(package(), Package::Unknown);
        Ok(())
    }
}
