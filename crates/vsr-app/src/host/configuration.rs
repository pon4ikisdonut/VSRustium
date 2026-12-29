//! A registered command sees the same resolved values as the active editor.
//! Never serialize Settings, a folder patch, language overrides or extra keys.
use super::{json, Value, VsrAppState};

pub(super) fn snapshot(state: &VsrAppState) -> Option<Value> {
    let doc = state.active_doc()?;
    if state.remote.is_mounted()
        || (state.workspace_root.is_some()
            && doc.path.as_ref().is_some_and(|path| !state.workspace_owns_file(path)))
    {
        return None;
    }
    let tab = state.active_tab?;
    let index = state.tabs.iter().position(|t| t.id == tab)?;
    let options = state.tab_options(index);
    let semantic =
        options.semantic_highlighting.map_or_else(|| Value::from("configuredByTheme"), Value::Bool);
    Some(json!({
        "tabSize": doc.tab_size,
        "insertSpaces": doc.insert_spaces,
        "fontSize": options.editor_font_size,
        "lineNumbers": options.editor_line_numbers,
        "wordWrap": options.editor_word_wrap,
        "renderWhitespace": options.editor_render_whitespace,
        "cursorBlinking": options.editor_cursor_blinking,
        "bracketPairColorization": {"enabled":options.editor_bracket_pair_colorization_enabled},
        "stickyScroll": {"enabled":options.editor_sticky_scroll_enabled},
        "minimap": {
            "enabled":options.editor_minimap_enabled,
            "maxColumn":options.editor_minimap_max_column,
            "scale":options.editor_minimap_scale,
        },
        "inlayHints": {"enabled":if options.inlay_hints { "on" } else { "off" }},
        "semanticHighlighting": {"enabled":semantic},
    }))
}
