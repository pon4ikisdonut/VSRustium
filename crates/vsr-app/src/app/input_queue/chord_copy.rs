//! egui-winit replaces Ctrl+C, dedicated Copy and Windows Ctrl+Insert with
//! the same event. Only a C release can confirm the second chord.
use super::{OrderedInput, VsrAppState};
use crate::app::{context_keys, editing_text_field, key_event_specs, VsrApp};
use egui::{Context, Event, Key, Modifiers};
use vsr_config::{ContextKeys, KeyEventSpec};

pub(super) struct Candidate {
    editor: (vsr_core::DocumentId, u64, vsr_editor::Cursor),
    waiting: Option<(Modifiers, String)>,
}

fn editor(state: &VsrAppState) -> Option<(vsr_core::DocumentId, u64, vsr_editor::Cursor)> {
    let doc = state.active_doc()?;
    Some((doc.id, doc.version, doc.primary_cursor()))
}

impl OrderedInput {
    pub(in crate::app) fn begin_chord(
        &mut self,
        state: &VsrAppState,
        keys: &[KeyEventSpec],
        context: &ContextKeys,
    ) {
        self.chord_copy = None;
        if matches!(keys, [key] if key.key == "k" && key.modifiers.ctrl
            && !key.modifiers.shift && !key.modifiers.alt && !key.modifiers.meta)
            && context.is_truthy("editorTextFocus")
        {
            self.chord_copy = editor(state).map(|editor| Candidate { editor, waiting: None });
        }
    }
}

impl VsrApp {
    pub(in crate::app) fn resolve_chord_copy(&mut self, ctx: &Context) {
        let Some(mut candidate) = self.input.chord_copy.take() else { return };
        let [first] = self.pending_chords.as_slice() else { return };
        let context = context_keys(&self.state);
        if !context.is_truthy("editorTextFocus")
            || editing_text_field(ctx)
            || editor(&self.state) != Some(candidate.editor)
            || ctx.input(|i| {
                !i.focused
                    || i.viewport().close_requested()
                    || i.pointer.any_pressed()
                    || i.events.contains(&Event::WindowFocused(false))
            })
        {
            self.pending_chords.clear();
            self.pending_chord_since = None;
            return;
        }
        let command = |mods| {
            key_event_specs(Key::C, mods).into_iter().find_map(|key| {
                self.state
                    .keybindings
                    .match_chords_with_context(&[first.clone(), key], &context)
                    .map(|id| id.as_str().to_owned())
            })
        };
        let mut dispatch = None;
        let mut finished = false;
        ctx.input_mut(|input| {
            for (index, event) in input.events.iter_mut().enumerate() {
                match event {
                    Event::Copy if !input.modifiers.shift && !input.modifiers.alt => {
                        let mods = input.modifiers;
                        let paired = matches!(
                            self.input.pending.front(),
                            Some((Event::Key { key: Key::C, pressed: false, .. }, _))
                        );
                        // Ctrl can be released before C in one OS batch. Such
                        // a pair can recover only the built-in editor action.
                        let binding = if mods.ctrl || mods.command {
                            command(mods)
                        } else if paired {
                            command(Modifiers::CTRL)
                                .filter(|id| id == "editor.action.addCommentLine")
                        } else {
                            None
                        };
                        let Some(id) = binding else {
                            finished = true;
                            break;
                        };
                        if paired {
                            dispatch = Some(id);
                            finished = true;
                        } else {
                            candidate.waiting = Some((mods, id));
                        }
                        input.events.remove(index);
                        break;
                    }
                    Event::Key { key, pressed: false, .. } if *key != Key::K => {
                        let Some((mods, id)) = candidate.waiting.take() else { continue };
                        if *key == Key::C && command(mods).as_ref() == Some(&id) {
                            dispatch = Some(id);
                        } else {
                            // Deliver the original copy before this release.
                            // Keep the release intact for any other consumer.
                            input.events.insert(index, Event::Copy);
                        }
                        finished = true;
                        break;
                    }
                    Event::PointerMoved(_)
                    | Event::MouseMoved(_)
                    | Event::Key { pressed: false, .. } => {}
                    _ => {
                        finished = candidate.waiting.is_some();
                        break;
                    }
                }
            }
        });
        if finished {
            self.pending_chords.clear();
            self.pending_chord_since = None;
            if let Some(command) = dispatch {
                crate::actions::execute_command(&mut self.state, ctx, &command);
            }
        } else {
            self.input.chord_copy = Some(candidate);
        }
    }
}
