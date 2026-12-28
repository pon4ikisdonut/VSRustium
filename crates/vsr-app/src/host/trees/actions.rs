//! Only the approved process can resolve its opaque arguments. Neither a
//! command string nor a resource URI reaches the workbench command router.
use super::*;

pub(super) struct Review {
    serial: u64,
    revision: u64,
    generation: u64,
    pub index: usize,
    pub command: Command,
    target: Option<EditTarget>,
}

fn registered(state: &VsrAppState, index: usize) -> Result<(&Page, &Command)> {
    check(state)?;
    let page = state.host.trees.page.as_ref().context("Tree changed. Refresh the view.")?;
    let command = page
        .rows
        .get(index)
        .and_then(|item| item.command.as_ref())
        .context("This item has no available command.")?;
    ensure!(
        on_command::valid(&command.id)
            && state.host.commands.iter().any(|(name, _)| name == &command.id),
        "The extension no longer provides this command."
    );
    Ok((page, command))
}

pub(super) fn prepare(state: &mut VsrAppState, index: usize) -> Result<()> {
    let (page, command) = registered(state, index)?;
    state.host.trees.review = Some(Review {
        serial: page.serial,
        revision: page.revision,
        generation: page.generation,
        index,
        command: command.clone(),
        target: EditTarget::capture(state),
    });
    Ok(())
}

pub(super) fn confirm(state: &mut VsrAppState) -> Result<()> {
    let review = state.host.trees.review.take().context("No pending extension action.")?;
    let (page, command) = registered(state, review.index)?;
    let provider = state.host.trees.current().context("Extension view closed.")?;
    ensure!(
        provider.serial == review.serial
            && provider.revision == review.revision
            && page.generation == review.generation
            && command == &review.command,
        "The extension action changed. Review it again."
    );
    ensure!(
        EditTarget::capture(state) == review.target,
        "Editor or selection changed. Review the action again."
    );
    let data = json!({"id":provider.id, "serial":provider.serial, "revision":provider.revision,
        "generation":page.generation, "index":review.index, "command":command.id, "count":command.count});
    // Use the ordinary editor payload and final document version check.
    super::super::submit(state, json!({"treeCommand":data}))?;
    state.request_repaint();
    Ok(())
}
