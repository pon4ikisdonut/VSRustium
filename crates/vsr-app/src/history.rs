//! Previous on-disk versions of editor files, stored in the user's data directory.

use std::fs::{self, File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::state::{Overlay, VsrAppState};

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_VERSIONS: usize = 20;

fn directory(state: &VsrAppState, path: &Path) -> Option<PathBuf> {
    if state.settings.extra.get("workbench.localHistory.enabled").and_then(|v| v.as_bool())
        == Some(false)
    {
        return None;
    }
    let mut hash = DefaultHasher::new();
    path.hash(&mut hash);
    Some(state.paths.data_dir.join("history-v1").join(format!("{:016x}", hash.finish())))
}

fn versions(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "snapshot"))
        .filter(|path| {
            path.file_stem().and_then(|stem| stem.to_str()).is_some_and(|name| {
                name.len() == 23 && name.bytes().all(|byte| byte.is_ascii_digit())
            })
        })
        .collect();
    files.sort_unstable_by(|a, b| b.cmp(a));
    files
}

fn read_text(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    File::open(path)?.take(MAX_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_BYTES || text.contains('\0') {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Unsupported history file"));
    }
    Ok(text)
}

fn snapshot(dir: &Path, path: &Path) -> io::Result<()> {
    let metadata = path.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Ok(());
    }
    let text = read_text(path)?;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    if dir.symlink_metadata()?.is_symlink() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid history directory"));
    }
    let existing = versions(dir);
    if existing.first().is_some_and(|last| read_text(last).is_ok_and(|old| old == text)) {
        return Ok(());
    }
    let name = chrono::Utc::now().format("%Y%m%d%H%M%S%9f.snapshot").to_string();
    let target = dir.join(name);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&target)?;
    if let Err(error) = file.write_all(text.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(target);
        return Err(error);
    }
    for old in existing.iter().skip(MAX_VERSIONS - 1) {
        fs::remove_file(old)?;
    }
    Ok(())
}

pub(crate) fn record(state: &VsrAppState, path: &Path) {
    if let Some(dir) = directory(state, path) {
        if let Err(error) = snapshot(&dir, path) {
            tracing::debug!("Local history snapshot skipped: {error}");
        }
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context) {
    let path = state.active_doc().and_then(|doc| doc.path.clone());
    let mut selected = None;
    let dialog = egui::Modal::new(egui::Id::new("local_history")).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 70.0).clamp(170.0, 420.0));
        ui.heading("Local History");
        let files = path
            .as_deref()
            .and_then(|path| directory(state, path))
            .map_or_else(Vec::new, |dir| versions(&dir));
        if let Some(path) = &path {
            ui.label(path.display().to_string());
        }
        if files.is_empty() {
            ui.label("No saved versions available.");
        }
        egui::ScrollArea::vertical()
            .max_height((ctx.screen_rect().height() - 160.0).max(80.0))
            .show(ui, |ui| {
                for file in files {
                    let Some(stem) = file.file_stem().and_then(|name| name.to_str()) else {
                        continue;
                    };
                    let Ok(time) = chrono::NaiveDateTime::parse_from_str(stem, "%Y%m%d%H%M%S%9f")
                    else {
                        continue;
                    };
                    let local = time.and_utc().with_timezone(&chrono::Local);
                    if ui
                        .button(format!("Open copy  {}", local.format("%Y-%m-%d %H:%M:%S%.3f")))
                        .clicked()
                    {
                        selected = Some(file);
                    }
                }
            });
        ui.button("Close").clicked()
    });
    if dialog.inner || dialog.should_close() || selected.is_some() {
        state.overlay = Overlay::None;
    }
    if let Some(file) = selected {
        match read_text(&file) {
            Ok(text) => {
                state.new_untitled_tab();
                if let Some(doc) = state.active_doc_mut() {
                    if let Some(path) = path {
                        doc.language = vsr_core::LanguageId::from_path(&path);
                    }
                    doc.paste_text(&text);
                }
            }
            Err(error) => state
                .toast(vsr_core::NotificationLevel::Error, format!("Cannot open version: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_recent_distinct_versions() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("source");
        let dir = temp.path().join("history");
        for index in 0..=MAX_VERSIONS {
            fs::write(&path, index.to_string()).unwrap();
            snapshot(&dir, &path).unwrap();
            snapshot(&dir, &path).unwrap();
        }
        let files = versions(&dir);
        assert_eq!(files.len(), MAX_VERSIONS);
        assert_eq!(read_text(&files[0]).unwrap(), MAX_VERSIONS.to_string());
        assert_eq!(read_text(files.last().unwrap()).unwrap(), "1");
        let stem = files[0].file_stem().unwrap().to_str().unwrap();
        assert!(chrono::NaiveDateTime::parse_from_str(stem, "%Y%m%d%H%M%S%9f").is_ok());
    }

    #[test]
    fn skips_large_and_binary_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("source");
        let dir = temp.path().join("history");
        File::create(&path).unwrap().set_len(MAX_BYTES + 1).unwrap();
        snapshot(&dir, &path).unwrap();
        fs::write(&path, b"binary\0").unwrap();
        assert!(snapshot(&dir, &path).is_err());
        assert!(!dir.exists());
    }
}
