//! Notebook-local interpreter selection. Only the launch worker starts Python.
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MISSING: &str = "Select an existing Python executable.";
const CHANGED: &str = "Python changed or became unavailable. Select Python again.";

pub(super) fn review_code(ui: &mut egui::Ui, code: &str) {
    let display = crate::ui::review::code(code);
    if matches!(display, std::borrow::Cow::Owned(_)) {
        ui.colored_label(ui.visuals().warn_fg_color, "Control or direction marks are shown as Unicode escapes. Python runs the original code.");
    }
    ui.add(egui::Label::new(egui::RichText::new(display).monospace()).wrap());
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Interpreter {
    // Use the original name for execution so Python can locate pyvenv.cfg.
    path: PathBuf,
    target: PathBuf,
    modified: Option<SystemTime>,
    size: u64,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Interpreter {
    pub(super) fn check(path: &Path) -> Result<Self, &'static str> {
        let name = path.to_str().ok_or("The Python path must be valid UTF-8.")?;
        if !path.is_absolute() || name.chars().any(char::is_control) {
            return Err("Enter an absolute path without quotes or arguments.");
        }
        #[cfg(windows)]
        {
            use std::path::{Component, Prefix};
            if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
                || !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                || name[2..].contains(':')
            {
                return Err("Select a local .exe using a drive letter.");
            }
        }
        let path = vsr_lsp::find_in_path(name).ok_or(MISSING)?;
        let target = path.canonicalize().map_err(|_| MISSING)?;
        let meta = target.metadata().map_err(|_| MISSING)?;
        Ok(Self {
            path,
            target,
            modified: meta.modified().ok(),
            size: meta.len(),
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt;
                (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            },
        })
    }

    fn discover(configured: Option<&Path>) -> Result<Self, &'static str> {
        // An invalid override must never fall back silently to another program.
        if let Some(path) = configured {
            return Self::check(path);
        }
        let names =
            if cfg!(windows) { ["python.exe", "python3.exe"] } else { ["python3", "python"] };
        names
            .into_iter()
            .filter_map(vsr_lsp::find_in_path)
            .find_map(|path| Self::check(&path).ok())
            .ok_or("No Python executable found on PATH.")
    }

    pub(super) fn recheck(&self) -> Result<&Path, &'static str> {
        match Self::check(&self.path) {
            Ok(current) if current == *self => Ok(&self.path),
            _ => Err(CHANGED),
        }
    }
}

#[derive(Clone)]
enum Prompt {
    Choose { path: String, error: Option<&'static str>, focus: bool },
    Review { python: Result<Interpreter, &'static str>, first_frame: bool },
}

#[derive(Clone, Default)]
pub(super) struct Selection {
    selected: Option<Interpreter>,
    prompt: Option<Prompt>,
}

impl Selection {
    pub(super) fn selected_path(&self) -> Option<&Path> {
        self.selected.as_ref().map(|python| python.path.as_path())
    }

    pub(super) fn open(&self) -> bool {
        self.prompt.is_some()
    }

    pub(super) fn cancel(&mut self) {
        self.prompt = None;
    }

    pub(super) fn choose(&mut self) {
        let path = self.selected_path().map(|p| p.display().to_string()).unwrap_or_default();
        self.prompt = Some(Prompt::Choose { path, error: None, focus: true });
    }

    pub(super) fn review(&mut self) {
        let python = match &self.selected {
            Some(python) => python.recheck().map(|_| python.clone()),
            None => {
                let configured = std::env::var_os("VSRUSTIUM_JUPYTER_PYTHON");
                Interpreter::discover(configured.as_deref().map(Path::new))
            }
        };
        self.prompt = Some(Prompt::Review { python, first_frame: true });
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        cwd: Option<&Path>,
        confirm: &str,
        preview: impl FnOnce(&mut egui::Ui),
    ) -> Option<Interpreter> {
        match self.prompt.as_mut()? {
            Prompt::Choose { path, error, focus } => {
                ui.label("Python executable for this notebook session");
                let field = ui.add(
                    egui::TextEdit::singleline(path)
                        .hint_text("Absolute path to Python")
                        .desired_width(f32::INFINITY),
                );
                if std::mem::take(focus) {
                    field.request_focus();
                }
                if field.changed() {
                    *error = None;
                }
                let mut use_path =
                    field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let mut reset = false;
                let mut cancel = false;
                ui.horizontal_wrapped(|ui| {
                    use_path |= ui.button("Use Python").clicked();
                    reset = ui.button("Use Default").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
                if cancel {
                    self.cancel();
                } else if reset {
                    self.selected = None;
                    self.cancel();
                } else if use_path {
                    match Interpreter::check(Path::new(path)) {
                        Ok(python) => {
                            self.selected = Some(python);
                            self.cancel();
                        }
                        Err(message) => *error = Some(message),
                    }
                } else {
                    if let Some(message) = *error {
                        ui.colored_label(ui.visuals().error_fg_color, message);
                    }
                    ui.weak("Requires jupyter_client and ipykernel. Use Default restores VSRUSTIUM_JUPYTER_PYTHON or PATH.");
                }
            }
            Prompt::Review { python, first_frame } => {
                let height = (ui.available_height() - 56.).max(40.);
                egui::ScrollArea::vertical().id_salt("notebook-review").max_height(height).show(ui, |ui| {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Only run notebooks and interpreters you trust. Python can access your files, network and credentials. This kernel remains active until you close the notebook editor.",
                    );
                    match python.as_ref() {
                        Ok(python) => {
                            let path = python.path.to_string_lossy();
                            ui.add(egui::Label::new(format!("Python: {}", crate::ui::review::text(&path))).wrap());
                            if let Some(folder) = cwd {
                                let folder = folder.to_string_lossy();
                                ui.add(egui::Label::new(format!("Working directory: {}", crate::ui::review::text(&folder))).wrap());
                            }
                            ui.separator();
                            preview(ui);
                        }
                        Err(message) => {
                            ui.colored_label(ui.visuals().error_fg_color, *message);
                            ui.weak("Choose Python with jupyter_client and ipykernel installed.");
                        }
                    }
                });
                let cancel = ui.button("Cancel");
                let first = std::mem::take(first_frame);
                if first {
                    cancel.request_focus();
                }
                if cancel.clicked() {
                    self.cancel();
                } else if let Ok(python) = python {
                    if ui.button(confirm).clicked() && !first {
                        return Some(python.clone());
                    }
                } else if ui.button("Select Python").clicked() {
                    self.choose();
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_kernel_path_must_be_absolute_and_executable() {
        for path in ["", "python", "./python", "../python", "python --version"] {
            assert!(Interpreter::discover(Some(Path::new(path))).is_err());
        }
        let this = std::env::current_exe().unwrap();
        let chosen = Interpreter::check(&this).unwrap();
        assert_eq!(chosen.recheck().unwrap(), this);
        assert!(Interpreter::check(this.parent().unwrap()).is_err());
        assert!(Interpreter::check(&this.join("missing.exe")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_rejects_non_local_paths_and_command_scripts() {
        for name in [
            r"C:\python.cmd",
            r"C:\python.bat",
            r"C:\python:stream.exe",
            r"\\server\share\python.exe",
            r"\\.\C:\python.exe",
            r"\\?\C:\python.exe",
        ] {
            let message = Interpreter::check(Path::new(name)).unwrap_err();
            assert!(message.contains("drive letter"), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_preserves_virtual_environment_but_detects_a_changed_target() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("python");
        let binary = std::env::current_exe().unwrap();
        let replacement = dir.path().join("replacement");
        std::fs::write(&replacement, b"not executable").unwrap();
        assert!(Interpreter::check(&replacement).is_err());
        symlink(&binary, &link).unwrap();
        let selected = Interpreter::discover(Some(&link)).unwrap();
        assert_eq!(selected.recheck().unwrap(), link);
        std::fs::remove_file(&link).unwrap();
        symlink("/bin/sh", &link).unwrap();
        assert_eq!(selected.recheck(), Err(CHANGED));
    }
}
