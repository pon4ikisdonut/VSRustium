//! Collect the current JSON editor and the drafts hidden behind other scopes.
//! They share the Settings page even when its tab is temporarily closed.
use super::{Page, Scope, Scopes, VsrAppState};
use anyhow::{ensure, Context, Result};
use egui::Context as UiContext;
use std::path::PathBuf;

pub(crate) type Drafts = Vec<(PathBuf, String)>;

pub(crate) fn pending(state: &VsrAppState, ctx: &UiContext) -> Drafts {
    let id = Scopes::for_state(state).id();
    ctx.data_mut(|data| {
        let page = data.get_temp_mut_or_default::<Page>(id);
        let mut dirty: Vec<_> = std::iter::once(&page.doc)
            .chain(page.drafts.values())
            .filter(|doc| doc.dirty())
            .collect();
        // Validate a narrower scope against the newly saved parent settings.
        dirty.sort_by_key(|&doc| {
            (
                match doc.scope {
                    Scope::User => 0,
                    Scope::Workspace | Scope::SavedWorkspace => 1,
                    Scope::Folder => 2,
                },
                &doc.path,
            )
        });
        dirty.into_iter().map(|doc| (doc.path.clone(), doc.draft.clone())).collect()
    })
}

pub(crate) fn discard(state: &VsrAppState, ctx: &UiContext) {
    let id = Scopes::for_state(state).id();
    ctx.data_mut(|data| data.remove::<Page>(id));
}

/// Keep the Settings page, any plain text editor and the User file on the
/// same revision. Only patch the platform-specific terminal preference.
pub(crate) fn set_terminal_profile(
    state: &mut VsrAppState,
    ctx: &UiContext,
    expected: &super::sync::Snapshot,
    profiles: &str,
    key: &str,
    name: Option<&str>,
) -> Result<()> {
    use super::{
        sync::{Snapshot, PROFILE_LIMIT},
        Document,
    };
    use crate::jsonc::member_range;
    use serde_json::Value;
    let scopes = Scopes::for_state(state);
    let user = scopes.user.clone();
    let id = scopes.id();
    ensure!(user == expected.requested, "User profile changed. Open the menu again.");
    ensure!(
        !super::user_draft_pending(state, ctx)
            && !state.tabs.iter().any(|tab| tab.is_dirty()
                && tab.file_path().is_some_and(|p| p == user || p == expected.path)),
        "Save or revert the open User settings draft first."
    );
    let (current, bytes) = Snapshot::read(&user, PROFILE_LIMIT)?;
    ensure!(&current == expected, "User settings changed. Open the menu again.");
    let source = String::from_utf8(bytes.unwrap_or_default())?;
    let overrides = vsr_config::parse_jsonc_value(&source)?;
    ensure!(overrides.is_object(), "Expected an object in User settings.");
    if !vsr_config::strip_jsonc(&source).trim().is_empty() {
        member_range(&source, key)?;
        member_range(&source, "terminal.integrated.shell")?;
        if let Some(span) = member_range(&source, profiles)? {
            if let Some(name) = name {
                member_range(&source[span], name)?;
            }
        }
    }
    ensure!(
        overrides.get(key).is_none_or(|v| v.is_string() || v.is_null()),
        "Unexpected default profile value. Edit User settings directly."
    );
    let settings = vsr_config::Settings::from_jsonc(&source)?;
    ensure!(
        settings.extra.get(profiles) == state.settings.extra.get(profiles)
            && settings.extra.get(key) == state.settings.extra.get(key)
            && settings.terminal_integrated_shell == state.settings.terminal_integrated_shell,
        "Terminal settings changed. Reload User settings first."
    );
    let doc = Document {
        path: user.clone(),
        scope: Scope::User,
        draft: source.clone(),
        source,
        overrides,
        ..Document::default()
    };
    let value = name.map_or(Value::Null, |s| Value::String(s.into()));
    let mut next = doc.edit_user_keys(&[(key.to_owned(), value.clone())].into_iter().collect())?;
    ensure!(next.source.len() as u64 <= PROFILE_LIMIT, "User settings exceed 1 MiB.");
    let writer = vsr_workspace::EditorWrite::try_begin(&expected.path)?;
    ensure!(
        Snapshot::read(&user, PROFILE_LIMIT)?.0 == current,
        "User settings changed. Open the menu again."
    );
    expected.commit(writer, next.source.as_bytes())?;
    ctx.data_mut(|data| {
        let page = data.get_temp_mut_or_default::<Page>(id);
        page.drafts.remove(&user);
        if page.doc.path == user {
            next.raw = page.doc.raw;
            page.doc = next;
            page.sync = None;
        }
    });
    state.settings.extra.insert(key.to_owned(), value);
    state.reload_clean_buffer(&user);
    Ok(())
}

pub(crate) fn save(state: &mut VsrAppState, ctx: &UiContext, drafts: &Drafts) -> Result<()> {
    if drafts.is_empty() {
        return Ok(());
    }
    for (path, text) in drafts {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        ensure!(
            !state.tabs.iter().any(|tab| tab.is_dirty() && tab.file_path() == Some(&canonical)),
            "Save or revert the open text editor for {} first.",
            path.display()
        );
        vsr_config::parse_jsonc_value(text)
            .with_context(|| format!("Invalid JSON in {}", path.display()))?;
    }
    let id = Scopes::for_state(state).id();
    let user = state.paths.settings_path();
    let mut page =
        ctx.data_mut(|data| data.remove_temp::<Page>(id)).context("Settings page changed")?;
    let mut changed = false;
    let result = (|| -> Result<()> {
        for (path, text) in drafts {
            let doc = if page.doc.path == *path {
                &mut page.doc
            } else {
                page.drafts.get_mut(path).context("Settings draft changed")?
            };
            ensure!(doc.dirty() && &doc.draft == text, "Settings draft changed");
            let mode = doc.overrides.get("update.mode").cloned();
            if let Err(error) = doc.save(&user, text.clone()) {
                doc.error = Some(error.to_string());
                return Err(error).with_context(|| format!("Cannot save {}", path.display()));
            }
            if doc.scope == Scope::User && doc.overrides.get("update.mode") != mode.as_ref() {
                crate::updates::settings_changed(ctx);
            }
            changed = true;
            page.drafts.remove(path);
            state.reload_clean_buffer(path);
        }
        Ok(())
    })();
    // Files commit individually under Document's revision check. Keep every
    // unfinished draft on any failure, without retrying successful writes.
    ctx.data_mut(|data| data.insert_temp(id, page));
    if changed {
        state.reload_workspace_settings();
        crate::theme::apply_egui_visuals(ctx, &state.palette);
    }
    result
}

#[cfg(test)]
pub(crate) fn edit(state: &VsrAppState, ctx: &UiContext, path: &std::path::Path, text: &str) {
    let scopes = Scopes::for_state(state);
    ctx.data_mut(|data| {
        let page = data.get_temp_mut_or_default::<Page>(scopes.id());
        page.switch_scope(path, &scopes);
        assert_eq!(page.doc.path, path);
        page.doc.raw = true;
        page.doc.draft = text.into();
    });
}
