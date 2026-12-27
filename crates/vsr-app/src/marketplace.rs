//! Open VSX and local VSIX installation. Code activation is always a separate action.
use crate::{state::Overlay, VsrAppState};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::{mpsc, Arc, Mutex},
};
use vsr_core::NotificationLevel;

const MAX_PACKAGE: u64 = 32 * 1024 * 1024;
const API: &str = "https://open-vsx.org/api/";

fn fetch(url: &str, query: Option<&str>) -> Result<Vec<u8>> {
    ensure!(
        url.starts_with(API) && url.is_ascii() && !url.contains(['\\', '\r', '\n']),
        "Invalid registry URL"
    );
    let limit = if query.is_some() { 2 * 1024 * 1024 } else { MAX_PACKAGE };
    let mut command = Command::new("curl");
    command
        .args([
            "-q",
            "--silent",
            "--fail",
            "--globoff",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--location",
            "--max-redirs",
            "3",
            "--connect-timeout",
            "8",
            "--max-time",
            "45",
            "--max-filesize",
        ])
        .arg(limit.to_string());
    if let Some(q) = query {
        command.args(["--get", "--data-urlencode", &format!("query={q}"), "--data", "size=24"]);
    }
    let mut child = command
        .arg("--url")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot start curl. Install curl to use Open VSX")?;
    let mut bytes = Vec::new();
    let result = child.stdout.take().unwrap().take(limit + 1).read_to_end(&mut bytes);
    let status = child.wait()?;
    result?;
    ensure!(
        bytes.len() as u64 <= limit && status.code() != Some(63),
        "Registry response exceeds size limit"
    );
    ensure!(status.success(), "Open VSX request failed ({status})");
    Ok(bytes)
}

#[derive(Clone)]
struct Item {
    id: String,
    version: String,
    description: String,
    url: String,
}

fn parse_results(data: &[u8]) -> Result<Vec<Item>> {
    let response: Value = serde_json::from_slice(data)?;
    let entries = response["extensions"].as_array().context("Invalid registry response")?;
    Ok(entries
        .iter()
        .take(24)
        .filter_map(|entry| {
            let publisher = entry["namespace"].as_str()?;
            let name = entry["name"].as_str()?;
            let version = entry["version"].as_str()?;
            let url = entry["files"]["download"].as_str()?;
            if !url.starts_with(API)
                || !url.ends_with(".vsix")
                || url.len() > 2048
                || version.len() > 100
                || ![publisher, name].iter().all(|s| {
                    !s.is_empty()
                        && s.len() <= 100
                        && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                })
            {
                return None;
            }
            Some(Item {
                id: format!("{publisher}.{name}"),
                version: version.to_owned(),
                description: entry["description"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(220)
                    .collect(),
                url: url.to_owned(),
            })
        })
        .collect())
}

fn search(query: &str) -> Result<Vec<Item>> {
    parse_results(&fetch("https://open-vsx.org/api/-/search", Some(query))?)
}

enum Outcome {
    Found(Vec<Item>),
    Installed(String),
}
type Task = Arc<Mutex<mpsc::Receiver<Result<Outcome>>>>;
#[derive(Clone, Default)]
struct Browser {
    query: String,
    entries: Vec<Item>,
    task: Option<Task>,
    message: String,
}

impl Browser {
    fn start(&mut self, work: impl FnOnce() -> Result<Outcome> + Send + 'static) {
        let (sender, receiver) = mpsc::channel();
        self.task = Some(Arc::new(Mutex::new(receiver)));
        self.message.clear();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
    }
    fn poll(&mut self, state: &mut VsrAppState, ctx: &egui::Context) {
        let Some(task) = &self.task else { return };
        let result = task.lock().unwrap().try_recv();
        match result {
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Err(_) => self.message = "Operation interrupted".into(),
            Ok(Err(err)) => self.message = format!("{err:#}"),
            Ok(Ok(Outcome::Found(entries))) => {
                self.message = format!("{} results", entries.len());
                self.entries = entries;
            }
            Ok(Ok(Outcome::Installed(id))) => {
                state.refresh_extensions();
                state.extensions_selected_id = Some(id.clone());
                state.extensions_query.clear();
                self.message = format!("Installed {id}");
            }
        }
        self.task = None;
    }
}

pub(crate) fn poll_background(state: &mut VsrAppState, ctx: &egui::Context) {
    let id = egui::Id::new("open-vsx");
    let pending = id.with("background");
    if !ctx.data(|d| d.get_temp::<bool>(pending).unwrap_or_default()) {
        return;
    }
    if let Some(mut browser) = ctx.data(|d| d.get_temp::<Browser>(id)) {
        browser.poll(state, ctx);
        if browser.task.is_none() {
            if !matches!(state.overlay, Overlay::Marketplace) {
                state.toast(NotificationLevel::Info, browser.message.clone());
            }
            ctx.data_mut(|d| {
                d.insert_temp(pending, false);
                d.insert_temp(id, browser);
            });
        }
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context) {
    let id = egui::Id::new("open-vsx");
    let mut browser = ctx
        .data(|d| d.get_temp::<Browser>(id))
        .unwrap_or_else(|| Browser { query: state.extensions_query.clone(), ..Browser::default() });
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 72.).clamp(240., 680.));
        ui.heading("Extensions · Open VSX");
        ui.weak(
            "Search sends your query to open-vsx.org. Installation never starts extension code.",
        );
        let busy = browser.task.is_some();
        let data = state.paths.data_dir.clone();
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut browser.query)
                        .hint_text("Search Open VSX")
                        .char_limit(180),
                );
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Search").clicked() || entered {
                    let query = browser.query.trim().to_owned();
                    browser.entries.clear();
                    browser.start(move || search(&query).map(Outcome::Found));
                } else if ui.button("Install from VSIX…").clicked() {
                    if let Some(path) =
                        rfd::FileDialog::new().add_filter("VSIX package", &["vsix"]).pick_file()
                    {
                        let data = data.clone();
                        browser.start(move || {
                            ensure!(
                                path.symlink_metadata()?.is_file(),
                                "Choose a regular VSIX file"
                            );
                            let mut bytes = Vec::new();
                            std::fs::File::open(path)?
                                .take(MAX_PACKAGE + 1)
                                .read_to_end(&mut bytes)?;
                            crate::install::vsix(&bytes, &data, None).map(Outcome::Installed)
                        });
                    }
                }
            });
            let mut selected = None;
            egui::ScrollArea::vertical()
                .max_height((ctx.screen_rect().height() - 270.).max(100.))
                .show(ui, |ui| {
                    for item in &browser.entries {
                        ui.separator();
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(&item.id);
                            ui.weak(&item.version);
                            let installed = state
                                .extensions
                                .extensions()
                                .iter()
                                .any(|e| e.id.eq_ignore_ascii_case(&item.id));
                            if installed {
                                ui.label("Installed");
                            } else if ui.button("Install").clicked() {
                                selected = Some(item.clone());
                            }
                        });
                        ui.label(&item.description);
                    }
                });
            if let Some(item) = selected {
                browser.start(move || {
                    let bytes = fetch(&item.url, None)?;
                    crate::install::vsix(&bytes, &data, Some((&item.id, &item.version)))
                        .map(Outcome::Installed)
                });
            }
        });
        if browser.task.is_some() {
            ui.spinner();
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if !browser.message.is_empty() {
            ui.label(&browser.message);
        }
        ui.button(if browser.task.is_some() { "Continue in Background" } else { "Close" }).clicked()
    });
    if dialog.inner || dialog.should_close() {
        state.overlay = Overlay::None;
    }
    ctx.data_mut(|d| {
        d.insert_temp(id.with("background"), browser.task.is_some());
        d.insert_temp(id, browser);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restrict_downloads_to_registry() {
        let mut sample = serde_json::json!({"extensions":[{"namespace":"author","name":"theme","version":"1","files":{"download":"https://open-vsx.org/api/test.vsix"}}]});
        assert_eq!(
            parse_results(&serde_json::to_vec(&sample).unwrap()).unwrap()[0].id,
            "author.theme"
        );
        sample["extensions"][0]["files"]["download"] =
            "https://open-vsx.org.invalid/api/test.vsix".into();
        assert!(parse_results(&serde_json::to_vec(&sample).unwrap()).unwrap().is_empty());
    }
    #[test]
    fn live_theme_install_when_enabled() {
        if std::env::var_os("VSRUSTIUM_TEST_OPEN_VSX").is_none() {
            return;
        }
        let sample = search("github-vscode-theme")
            .unwrap()
            .into_iter()
            .find(|i| i.id == "GitHub.github-vscode-theme")
            .unwrap();
        let folder = tempfile::tempdir().unwrap();
        let bytes = fetch(&sample.url, None).unwrap();
        assert_eq!(
            crate::install::vsix(&bytes, folder.path(), Some((&sample.id, &sample.version)))
                .unwrap(),
            sample.id
        );
    }
}
