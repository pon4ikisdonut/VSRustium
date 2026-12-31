use super::{focus, focus_part, style, ExplorerView, VsrAppState};
use crate::ui::icons;
use egui::{vec2, Event, Key, Modifiers, Rect, Sense, Stroke, Ui};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(in crate::ui::sidebar) enum Part {
    Workspace,
    Tree,
    Outline,
    Timeline,
}

pub(super) fn tab(event: &Event) -> bool {
    matches!(event, Event::Key { key: Key::Tab, pressed: true, modifiers, .. }
        if modifiers.is_none() || *modifiers == Modifiers::SHIFT)
}

impl Part {
    fn expanded(self, view: &ExplorerView) -> bool {
        match self {
            Self::Workspace => !view.collapsed,
            Self::Outline => view.outline,
            Self::Timeline => view.timeline,
            Self::Tree => unreachable!(),
        }
    }

    fn set_expanded(self, view: &mut ExplorerView, value: bool) {
        match self {
            Self::Workspace => view.collapsed = !value,
            Self::Outline => view.outline = value,
            Self::Timeline => view.timeline = value,
            Self::Tree => unreachable!(),
        }
    }

    // Arrow keys navigate headers. Tab also visits the visible file tree.
    pub(super) fn next(self, view: &ExplorerView, reverse: bool, tree: bool) -> Self {
        let parts = [Self::Workspace, Self::Tree, Self::Outline, Self::Timeline];
        let mut i = self as usize;
        loop {
            i = (i + if reverse { parts.len() - 1 } else { 1 }) % parts.len();
            match parts[i] {
                Self::Tree if !tree || view.collapsed => continue,
                Self::Outline if view.hide_outline => continue,
                Self::Timeline if view.hide_timeline => continue,
                part => return part,
            }
        }
    }

    pub(super) fn handle(&mut self, view: &mut ExplorerView, key: Key) -> bool {
        match key {
            Key::ArrowUp | Key::ArrowDown => *self = self.next(view, key == Key::ArrowUp, false),
            Key::ArrowLeft | Key::ArrowRight => self.set_expanded(view, key == Key::ArrowRight),
            Key::Space | Key::Enter => self.set_expanded(view, !self.expanded(view)),
            _ => return false,
        }
        true
    }

    pub(in crate::ui::sidebar) fn header(
        self,
        state: &mut VsrAppState,
        ui: &mut Ui,
        view: &mut ExplorerView,
        title: &str,
        height: f32,
        toolbar: f32,
    ) -> Rect {
        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
        if !rect.is_positive() {
            return rect;
        }
        let mut bounds = rect;
        bounds.max.x -= toolbar;
        let resp = ui
            .interact(bounds, ui.id().with(self), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            focus_part(state, ui.ctx(), self);
            self.set_expanded(view, !self.expanded(view));
            // Lower headers have already reserved space for their bodies.
            if self != Self::Workspace {
                ui.ctx().request_discard("Resize Explorer sections");
            }
        }
        let p = &state.palette;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0, p.side_bar_section_header_bg);
        if self != Self::Workspace && rect.width() > 17. {
            let border = style::color(state, "sideBarSectionHeader.border", p.side_bar_border);
            painter.hline(
                rect.left() + 9. ..=rect.right() - 8.,
                rect.top() + 0.5,
                Stroke::new(1.0_f32, border),
            );
        }
        if focus(state, ui.ctx()).is_some_and(|f| f.part == self && !f.menu) {
            painter.rect_stroke(bounds, 3, (1., p.focus_border), egui::StrokeKind::Inside);
        }
        let fg = style::color(state, "sideBarSectionHeader.foreground", p.side_bar_fg);
        icons::codicon(
            &painter,
            rect.left_center() + vec2(19., 0.),
            if self.expanded(view) { '\u{eab4}' } else { '\u{eab6}' },
            16.,
            fg,
        );
        bounds.min.x += 29.;
        bounds.max.x -= 6.;
        style::label(&painter, bounds, title, crate::fonts::ui_bold(ui, 12.), fg);
        rect
    }
}
