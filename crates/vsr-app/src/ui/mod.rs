//! UI components replicating Visual Studio Code's workbench layout natively in `egui`.

pub mod activity_bar;
pub mod code_editor;
pub mod editor_area;
pub mod icons;
pub mod overlays;
pub mod panel;
mod recent;
pub(crate) mod review;
pub mod settings_view;
pub mod sidebar;
pub mod status_bar;
pub mod title_bar;

/// X11 can deliver Alt+letter as Key followed immediately by Text. Claim
/// the matching echo with the shortcut, so it cannot edit the field or draft.
/// Preserve unpaired text, composition events, paste and Ctrl+Alt (AltGr).
fn consume_alt_letter(input: &mut egui::InputState, key: egui::Key) -> bool {
    let mut consumed = false;
    let mut echo = false;
    input.events.retain(|event| {
        if std::mem::take(&mut echo)
            && matches!(event, egui::Event::Text(s) if s.eq_ignore_ascii_case(key.symbol_or_name()))
        {
            return false;
        }
        if matches!(event, egui::Event::Key { key: k, pressed: true, modifiers, .. }
            if *k == key && *modifiers == egui::Modifiers::ALT)
        {
            echo = true;
            consumed = true;
            return false;
        }
        true
    });
    consumed
}
