//! A Timeline row binds a single immutable commit and its actual historical
//! path. Do not retry a missing path under the editor's current name.
use super::{source, supported_name, Branch, Loaded, Phase, Scope};
use crate::git_roots::stash::git::{self, Worktree};
use crate::state::VsrAppState;
use anyhow::{ensure, Context as _, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vsr_core::DocumentId;
use vsr_editor::EditorDocument;

struct History {
    scope: Scope,
    document: Option<DocumentId>,
    file: PathBuf,
    tree: Worktree,
}

pub(crate) struct Entry {
    history: Arc<History>,
    oid: String,
    path: String,
    pub(crate) subject: String,
    pub(crate) author: String,
    pub(crate) timestamp: i64,
}

impl Entry {
    pub(crate) fn oid(&self) -> &str {
        &self.oid
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    pub(in crate::compare_saved) fn compare(
        &self,
        state: &VsrAppState,
        ctx: &egui::Context,
        doc: &EditorDocument,
        file: &Path,
    ) -> Result<(Scope, Phase), &'static str> {
        let history = self.history.clone();
        let mut scope = history.scope.clone();
        if history.document != Some(doc.id) || history.file != file || !scope.current(state, file) {
            return Err("File or repository changed. Choose a commit again in Timeline.");
        }
        let path = self.path.clone();
        let oid = self.oid.clone();
        let name = if path == scope.path {
            self.subject.clone()
        } else {
            format!("{path} · {}", self.subject)
        };
        scope.selected = Some(Branch { name, oid: oid.clone() });
        let buffer = doc.buffer.clone();
        let encoding = doc.encoding;
        ctx.memory_mut(|m| m.stop_text_input());
        let phase = scope.spawn(state, ctx, async move {
            history.check().await?;
            let diff = source::compare_commit(&history.tree, &oid, &path, buffer, encoding).await?;
            history.check().await?;
            Ok(Loaded::Comparison(diff))
        });
        Ok((scope, phase))
    }
}

impl History {
    async fn check(&self) -> Result<()> {
        ensure!(
            vsr_workspace::snapshot::regular_metadata(&self.file.symlink_metadata()?, false)
                && self.file.canonicalize()? == self.file,
            "The open file must still be a regular local file."
        );
        ensure!(
            Worktree::read(&self.scope.root).await? == self.tree,
            "Repository or HEAD changed. Refresh Source Control and choose a commit again."
        );
        Ok(())
    }
}

pub(crate) fn load(
    state: &VsrAppState,
    path: &Path,
) -> impl std::future::Future<Output = Result<Vec<Entry>, String>> + Send + 'static {
    let scope = Scope::new(state, path, true);
    let document = state.active_doc().map(|doc| doc.id);
    let file = path.to_owned();
    async move {
        let scope = scope?;
        history(scope, document, file).await.map_err(|e| git::visible(&format!("{e:#}"), 512))
    }
}

async fn history(scope: Scope, document: Option<DocumentId>, file: PathBuf) -> Result<Vec<Entry>> {
    let tree = Worktree::read(&scope.root).await?;
    let bytes = git::read(
        &scope.root,
        &[
            "log",
            "--no-ext-diff",
            "--no-textconv",
            "--no-notes",
            "--no-decorate",
            "--no-show-signature",
            "--max-count=50",
            "--root",
            "--follow",
            "--find-renames",
            "--name-status",
            "-z",
            "--format=tformat:%H%x00%at%x00%an%x00%s",
            &tree.head,
            "--",
            &scope.path,
        ],
    )
    .await?;
    tree.check_identity()?;
    parse(Arc::new(History { scope, document, file, tree }), &bytes)
}

fn parse(history: Arc<History>, bytes: &[u8]) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut current = history.scope.path.as_str();
    ensure!(bytes.is_empty() || bytes.ends_with(&[0]), "Incomplete Git history.");
    let mut fields = std::str::from_utf8(bytes)?.split_terminator('\0');
    while let Some(oid) = fields.next() {
        ensure!(
            entries.len() < 50 && git::oid(oid) && oid.len() == history.tree.head.len(),
            "Malformed Git history."
        );
        let timestamp = fields.next().context("Missing commit date.")?.parse()?;
        let author = git::visible(fields.next().context("Missing author.")?, 100);
        let subject = git::visible(fields.next().context("Missing subject.")?, 256);
        // -z separates paths and changes with NUL. Only the status (never
        // the filename) may have a leading newline after the log header.
        let status = fields.next().context("Missing file status.")?;
        let status = status.strip_prefix('\n').unwrap_or(status);
        let previous = if status.starts_with(['R', 'C']) {
            ensure!(
                status.len() == 4 && status[1..].parse::<u8>()? <= 100,
                "Unexpected rename score."
            );
            Some(fields.next().context("Missing original path.")?)
        } else {
            ensure!(matches!(status, "A" | "M" | "T" | "D"), "Unsupported file change.");
            None
        };
        // Stop at a discontinuity (copy, recreation, ambiguous merge, etc.)
        // rather than opening a different file which reused the same name.
        if fields.next().context("Missing file path.")? != current || status == "D" {
            break;
        }
        entries.push(Entry {
            history: history.clone(),
            oid: oid.into(),
            path: current.into(),
            subject,
            author,
            timestamp,
        });
        if status != "M" {
            let Some(name) = previous else { break };
            if !status.starts_with('R') || name.len() > 4096 || !name.split('/').all(supported_name)
            {
                break;
            }
            current = name;
        }
    }
    Ok(entries)
}
