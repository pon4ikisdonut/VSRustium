//! Rebuild native shortcuts from typed fields. Do not copy comments, arguments,
//! extension command IDs, resource names or arbitrary condition strings.
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use vsr_config::{KeyChord, Keybinding};

fn allowed_operand(word: &str) -> bool {
    matches!(
        word,
        "true"
            | "false"
            | "editorTextFocus"
            | "terminalFocus"
            | "debugConsoleFocus"
            | "findWidgetVisible"
            | "parameterHintsVisible"
            | "inQuickOpen"
            | "inCommandsPicker"
            | "overlayVisible"
            | "lspPickerVisible"
            | "sideBarVisible"
            | "panelVisible"
            | "terminalPanelVisible"
            | "inDebugMode"
            | "debugState"
            | "inactive"
            | "running"
            | "stopped"
            | "initializing"
            | "activePanelTab"
            | "terminal"
            | "problems"
            | "output"
            | "debugConsole"
            | "resourceScheme"
            | "file"
            | "untitled"
            | "editorLangId"
            | "resourceLangId"
    ) || serde_json::from_value::<vsr_core::LanguageId>(Value::String(word.into())).is_ok()
}

pub(super) fn collect(bytes: &[u8]) -> Result<(Vec<Keybinding>, usize)> {
    let text = std::str::from_utf8(bytes)?;
    let json = vsr_config::parse_jsonc_value(text)?;
    let rows = json.as_array().context("Expected an array")?;
    // Deserialize the original JSONC again to detect duplicate key/command/when fields.
    let rules: Vec<Keybinding> = serde_json::from_str(&vsr_config::strip_jsonc(text))?;
    let builtins = vsr_core::builtin_commands();
    let mut safe = Vec::new();
    for (mut rule, row) in rules.into_iter().zip(rows) {
        let fields = row.as_object().context("Expected a shortcut object")?;
        let id = rule.command.as_str();
        let command = id.strip_prefix('-').unwrap_or(id);
        ensure!(!command.is_empty() && !rule.key.trim().is_empty(), "Empty shortcut");
        if fields.keys().any(|key| !matches!(key.as_str(), "key" | "command" | "when"))
            || !builtins.iter().any(|desc| desc.id.as_str() == command)
            || rule
                .when
                .as_ref()
                .is_some_and(|expr| !vsr_config::context::portable_when(expr, allowed_operand))
        {
            continue;
        }
        ensure!(KeyChord::parse_sequence(&rule.key).is_ok(), "Invalid shortcut");
        let Some(key) = crate::keybindings::portable_keys(&rule.key) else { continue };
        rule.key = key.to_ascii_lowercase();
        // Keep rule order, including negative entries that suppress defaults.
        safe.push(rule);
    }
    let skipped = rows.len() - safe.len();
    Ok((safe, skipped))
}
