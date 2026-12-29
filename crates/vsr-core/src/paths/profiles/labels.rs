//! One optional, bounded label per profile. No shared list is rewritten.
use super::{decode, exists, key, ordinary, AppPaths, Result, VsrError, MAX_BYTES, PROFILES};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

const LABEL: &str = "profile-name.v1";
const HEADER: &str = "VSRustium profile label v1\n";

fn regular(parent: &Path, name: &str, create_lock: bool) -> Result<File> {
    let path = parent.join(name);
    match path.symlink_metadata() {
        Ok(meta) if !ordinary(&meta, false) => {
            return Err(VsrError::Config("Expected regular profile metadata".into()))
        }
        Ok(_) => {}
        Err(e) if create_lock && e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{open, openat, Mode, OFlags};
        let flags = OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let dir = open(parent, flags | OFlags::DIRECTORY | OFlags::RDONLY, Mode::empty())
            .map_err(std::io::Error::from)?;
        let access = if create_lock { OFlags::RDWR | OFlags::CREATE } else { OFlags::RDONLY };
        let fd = openat(dir, name, flags | OFlags::NONBLOCK | access, Mode::RUSR | Mode::WUSR)
            .map_err(std::io::Error::from)?;
        File::from(fd)
    };
    #[cfg(not(unix))]
    let file = {
        let mut options = fs::OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        options.read(true).write(create_lock).create(create_lock).open(path)?
    };
    if !ordinary(&file.metadata()?, false) {
        return Err(VsrError::Config("Expected regular profile metadata".into()));
    }
    Ok(file)
}

pub(super) struct ProfileLock(File);

impl Drop for ProfileLock {
    fn drop(&mut self) {
        // A concurrent fork can retain a duplicate until exec, even with
        // CLOEXEC. Closing only our descriptor would leave flock held.
        let _ = self.0.unlock();
    }
}

// Keep this file stable while a label is atomically replaced. Creation and
// template publication use the same lock so neither can claim a pending name.
pub(super) fn lock(base: &AppPaths) -> Result<ProfileLock> {
    let parent = base.config_dir.join(PROFILES);
    if !exists(&parent)? {
        return Err(VsrError::Config("Missing profiles folder. Refresh Profiles.".into()));
    }
    let file = regular(&parent, ".names.lock", true)?;
    file.try_lock().map_err(|err| match err {
        TryLockError::WouldBlock => {
            VsrError::Config("Profiles are busy. Refresh and retry.".into())
        }
        TryLockError::Error(err) => VsrError::Io(err),
    })?;
    Ok(ProfileLock(file))
}

fn label(dir: &Path, original: &str) -> Result<String> {
    let file = match regular(dir, LABEL, false) {
        Err(VsrError::Io(e)) if e.kind() == ErrorKind::NotFound => return Ok(original.to_owned()),
        other => other?,
    };
    let mut text = String::new();
    file.take((HEADER.len() + MAX_BYTES + 1) as u64).read_to_string(&mut text)?;
    let name = text
        .strip_prefix(HEADER)
        .ok_or_else(|| VsrError::Config("Unrecognized profile label".into()))?;
    AppPaths::validate_profile_name(name)?;
    Ok(name.to_owned())
}

/// Read-only chooser snapshot. Bind each displayed name to its original
/// identity, even when two windows happen to see the same sorted names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileList {
    parent: PathBuf,
    labels: BTreeMap<String, String>,
}

impl ProfileList {
    pub(super) fn read(base: &AppPaths) -> Result<Self> {
        let parent = base.config_dir.join(PROFILES);
        let mut labels = BTreeMap::new();
        if exists(&parent)? {
            for entry in fs::read_dir(&parent)? {
                let entry = entry?;
                let Some(id) = entry.file_name().to_str().and_then(decode) else { continue };
                if ordinary(&entry.metadata()?, true) {
                    let name = label(&entry.path(), &id)?;
                    labels.insert(id, name);
                }
            }
        }
        let mut seen = BTreeSet::new();
        for (original, name) in &labels {
            if name.eq_ignore_ascii_case(AppPaths::DEFAULT_PROFILE)
                || !seen.insert(name)
                || (name != original && labels.contains_key(name))
            {
                return Err(VsrError::Config("Conflicting local profile names".into()));
            }
        }
        Ok(Self { parent, labels })
    }

    #[must_use]
    pub fn names(&self) -> Vec<String> {
        let mut names = vec![AppPaths::DEFAULT_PROFILE.to_owned()];
        names.extend(self.labels.values().cloned());
        names[1..].sort();
        names
    }

    #[must_use]
    pub fn identity(&self, name: &str) -> Option<&str> {
        if name == AppPaths::DEFAULT_PROFILE {
            return Some(AppPaths::DEFAULT_PROFILE);
        }
        self.labels.iter().find(|(_, label)| *label == name).map(|(id, _)| id.as_str())
    }

    /// Find a previously selected profile again after refreshing the chooser.
    #[must_use]
    pub fn label(&self, id: &str) -> Option<&str> {
        if id == AppPaths::DEFAULT_PROFILE {
            return Some(AppPaths::DEFAULT_PROFILE);
        }
        self.labels.get(id).map(String::as_str)
    }

    pub(super) fn check_available(&self, name: &str, own: Option<&str>) -> Result<()> {
        AppPaths::validate_profile_name(name)?;
        if name.eq_ignore_ascii_case(AppPaths::DEFAULT_PROFILE)
            || self.identity(name).is_some()
            || (self.labels.contains_key(name) && own != Some(name))
        {
            return Err(VsrError::Config(
                "This profile name is already in use or reserved.".into(),
            ));
        }
        Ok(())
    }

    /// Validate in-memory only, including reserved storage names.
    pub fn check_new_name(&self, name: &str) -> Result<()> {
        self.check_available(name, None)
    }

    /// Validate a proposed display name for the selected existing profile.
    pub fn check_rename(&self, old: &str, new: &str) -> Result<()> {
        let Some(id) = self.identity(old).filter(|_| old != AppPaths::DEFAULT_PROFILE) else {
            return Err(VsrError::Config("Select a named profile to rename.".into()));
        };
        self.check_available(new, Some(id))
    }
}

impl AppPaths {
    fn update_label(&self, list: &ProfileList) {
        if let (Some(cache), Some(id)) = (&self.profile_label, self.named_profile()) {
            if let Some(name) = list.label(&id) {
                *cache.write().unwrap_or_else(|e| e.into_inner()) = name.to_owned();
            }
        }
    }

    /// Refresh the window's display label and load the list without creating
    /// any directory or lock file.
    pub fn profile_list(&self) -> Result<ProfileList> {
        let list = ProfileList::read(&self.base_paths())?;
        self.update_label(&list);
        Ok(list)
    }

    /// Only the selected profile's label is published. Never touch User,
    /// sessions, data, cache or the directory names.
    pub fn rename_profile(&self, expected: &ProfileList, old: &str, new: &str) -> Result<()> {
        expected.check_rename(old, new)?;
        let base = self.base_paths();
        let changed = || VsrError::Config("Profiles changed. Refresh and select again.".into());
        if !base.config_dir.is_absolute() || expected.parent != base.config_dir.join(PROFILES) {
            return Err(changed());
        }
        let _lock = lock(&base)?;
        let mut list = ProfileList::read(&base)?;
        if &list != expected {
            return Err(changed());
        }
        let id = list.identity(old).ok_or_else(changed)?.to_owned();
        let dir = list.parent.join(key(&id));
        if !exists(&dir)? {
            return Err(changed());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        write!(tmp, "{HEADER}{new}")?;
        tmp.as_file().sync_all()?;
        if !exists(&dir)? || label(&dir, &id)? != old {
            return Err(changed());
        }
        tmp.persist(dir.join(LABEL)).map_err(|err| err.error)?;
        list.labels.insert(id, new.to_owned());
        self.update_label(&list);
        Ok(())
    }
}

#[test]
fn profile_lock_releases_even_with_a_live_duplicate_descriptor() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = AppPaths::isolated(tmp.path()).expect("absolute temporary root");
    let first = base.create_profile("First")?;
    let guard = lock(&base)?;
    // Keep a duplicate alive across the end of the critical section, as a
    // child between fork and exec would. Independent opens must still fail
    // for the entire time that the original guard owns the lock.
    let inherited = guard.0.try_clone()?;
    assert!(matches!(
        base.open_profile("First"),
        Err(VsrError::Config(message)) if message.contains("Profiles are busy")
    ));
    assert!(base.create_profile("Second").is_err());
    drop(guard);
    assert_eq!(base.open_profile("First")?, first);
    base.create_profile("Second")?;
    drop(inherited);
    Ok(())
}
