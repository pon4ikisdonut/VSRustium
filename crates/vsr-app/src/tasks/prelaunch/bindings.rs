//! A build may create the program and new directories. It must not redirect
//! a reviewed path through a new link or silently replace a configuration.

use super::{Plan, Ticket};
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use vsr_workspace::snapshot::{open_regular_nofollow, regular_metadata};

#[derive(PartialEq, Eq)]
struct Identity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(not(unix))]
    created: Option<SystemTime>,
}

fn identity(meta: &Metadata) -> Identity {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Identity { device: meta.dev(), inode: meta.ino() }
    }
    #[cfg(not(unix))]
    {
        Identity { created: meta.created().ok() }
    }
}

#[derive(PartialEq, Eq)]
struct Revision {
    id: Identity,
    modified: SystemTime,
    size: u64,
}

impl Revision {
    fn read(meta: &Metadata) -> io::Result<Self> {
        Ok(Self { id: identity(meta), modified: meta.modified()?, size: meta.len() })
    }
}

fn source(root: &Path, path: &Path, text: &str) -> Result<Revision, String> {
    let changed = || format!("{} changed or moved. Review the launch again.", path.display());
    let name = path.file_name().ok_or_else(changed)?;
    if path.canonicalize().ok().as_deref() != Some(&root.join(".vscode").join(name)) {
        return Err(changed());
    }
    let file = open_regular_nofollow(path).map_err(|_| changed())?;
    let meta = file.metadata().map_err(|_| changed())?;
    let revision = Revision::read(&meta).map_err(|_| changed())?;
    let mut current = Vec::new();
    file.take(text.len() as u64 + 1).read_to_end(&mut current).map_err(|_| changed())?;
    if current != text.as_bytes() {
        return Err(changed());
    }
    Ok(revision)
}

struct Directory {
    path: PathBuf,
    expected: PathBuf,
    ancestor: PathBuf,
    id: Identity,
}

impl Directory {
    // Pin the nearest existing directory so target/debug may be absent on a
    // first build. Compare directory identity, not mtime (builds write here).
    fn capture(path: &Path) -> Result<Self, String> {
        let invalid = || format!("Invalid working directory: {}", path.display());
        let mut ancestor = path;
        let (base, meta) = loop {
            match ancestor.canonicalize() {
                Ok(base) => {
                    let meta = base.metadata().map_err(|_| invalid())?;
                    if !meta.is_dir() {
                        return Err(invalid());
                    }
                    break (base, meta);
                }
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound
                        && ancestor.file_name().is_some()
                        && ancestor.symlink_metadata().is_err() =>
                {
                    ancestor = ancestor.parent().ok_or_else(invalid)?;
                }
                Err(_) => return Err(invalid()),
            }
        };
        Ok(Self {
            path: path.to_owned(),
            expected: base.join(path.strip_prefix(ancestor).map_err(|_| invalid())?),
            ancestor: ancestor.to_owned(),
            id: identity(&meta),
        })
    }

    fn check(&self, required: bool) -> Result<(), String> {
        if self.ancestor.metadata().ok().as_ref().map(identity).as_ref() != Some(&self.id)
            || Self::capture(&self.path)?.expected != self.expected
            || (required && !self.path.is_dir())
        {
            return Err(format!("Directory changed or is missing: {}", self.path.display()));
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
struct Adapter {
    path: PathBuf,
    resolved: PathBuf,
    revision: Revision,
}

fn adapter(ticket: &Ticket) -> Result<Adapter, String> {
    let command = ticket.launch.0.command;
    let path = vsr_lsp::find_in_path(command).ok_or_else(|| {
        format!("Adapter '{command}' not available on PATH. Install it and review again.")
    })?;
    let meta = path.metadata().map_err(|error| error.to_string())?;
    let resolved = path.canonicalize().map_err(|error| error.to_string())?;
    let revision = Revision::read(&meta).map_err(|error| error.to_string())?;
    Ok(Adapter { path, resolved, revision })
}

fn program(path: &Path, required: bool) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if regular_metadata(&meta, false) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound && !required => Ok(()),
        _ => Err(format!("Expected a regular program file at {}.", path.display())),
    }
}

pub(super) struct Bindings {
    launch: Revision,
    tasks: Revision,
    root: Directory,
    cwd: Directory,
    output: Directory,
    steps: Vec<Directory>,
    adapter: Adapter,
}

impl Bindings {
    pub(super) fn capture(ticket: &Ticket, plan: &Plan) -> Result<Self, String> {
        let config = &ticket.launch.1;
        let root = &plan.source.canonical_root;
        program(&config.program, false)?;
        Ok(Self {
            launch: source(root, ticket.path(), &ticket.text)?,
            tasks: source(root, &plan.source.path, &plan.source.text)?,
            root: Directory::capture(&plan.root)?,
            cwd: Directory::capture(config.cwd.as_deref().ok_or("Missing launch directory.")?)?,
            output: Directory::capture(
                config.program.parent().ok_or("Missing program directory.")?,
            )?,
            steps: plan
                .steps
                .iter()
                .map(|task| Directory::capture(&task.cwd))
                .collect::<Result<_, _>>()?,
            adapter: adapter(ticket)?,
        })
    }

    pub(super) fn executable(&self) -> &Path {
        &self.adapter.path
    }

    pub(super) fn verify(
        &self,
        ticket: &Ticket,
        plan: &Plan,
        step: Option<usize>,
    ) -> Result<(), String> {
        let root = &plan.source.canonical_root;
        self.root.check(true)?;
        self.cwd.check(step.is_none())?;
        self.output.check(step.is_none())?;
        program(&ticket.launch.1.program, step.is_none())?;
        for (index, directory) in self.steps.iter().enumerate() {
            directory.check(step.is_none() || step == Some(index))?;
        }
        if self.adapter != adapter(ticket)? {
            return Err("The debug adapter changed. Review the launch again.".into());
        }
        if source(root, ticket.path(), &ticket.text)? != self.launch
            || source(root, &plan.source.path, &plan.source.text)? != self.tasks
        {
            return Err("A configuration file changed. Review the launch again.".into());
        }
        Ok(())
    }
}
