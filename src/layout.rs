//! Split panes and the shared window palette. Sessions live outside the tree.
use eframe::egui::{self, Color32, Rect, Ui, emath::GuiRounding};

pub const BG: Color32 = Color32::from_rgb(0x10, 0x14, 0x19);
pub const PANEL: Color32 = Color32::from_rgb(0x17, 0x1D, 0x24);
pub const BORDER: Color32 = Color32::from_rgb(0x32, 0x3E, 0x4D);
pub const TEXT: Color32 = Color32::from_rgb(0xE3, 0xE8, 0xEF);
pub const MUTED: Color32 = Color32::from_rgb(0x98, 0xA8, 0xBC);
pub const ACCENT: Color32 = Color32::from_rgb(0x80, 0xE3, 0xCB);
pub const WARN: Color32 = Color32::from_rgb(0xF5, 0xC4, 0x7E);
pub const ERROR: Color32 = Color32::from_rgb(0xFF, 0x99, 0x8B);

pub fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8., 6.);
        style.spacing.button_padding = egui::vec2(9., 5.);
        style.spacing.interact_size.y = 28.;
        let v = &mut style.visuals;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = egui::Stroke::new(1_f32, BORDER);
        v.extreme_bg_color = BG;
        v.faint_bg_color = PANEL;
        v.weak_text_color = Some(MUTED);
        v.hyperlink_color = ACCENT;
        v.warn_fg_color = WARN;
        v.error_fg_color = ERROR;
        v.selection.bg_fill = Color32::from_rgb(0x20, 0x4F, 0x50);
        v.selection.stroke = egui::Stroke::new(1_f32, ACCENT);
        v.text_cursor.stroke.color = ACCENT;
        let w = &mut v.widgets;
        w.noninteractive.fg_stroke.color = TEXT;
        w.noninteractive.bg_stroke.color = BORDER;
        w.noninteractive.bg_fill = PANEL;
        for (widget, fill, ink) in [
            (&mut w.inactive, Color32::from_rgb(0x22, 0x2B, 0x36), TEXT),
            (&mut w.hovered, BORDER, TEXT),
            (&mut w.active, v.selection.bg_fill, ACCENT),
            (&mut w.open, v.selection.bg_fill, ACCENT),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.fg_stroke.color = ink;
            widget.corner_radius = 5.into();
            widget.expansion = 0.;
        }
        w.inactive.bg_stroke = egui::Stroke::NONE;
        w.hovered.bg_stroke = egui::Stroke::new(1_f32, MUTED);
        w.active.bg_stroke = egui::Stroke::new(1_f32, ACCENT);
    });
}

pub type PaneId = u64;
const GUTTER: f32 = 6.;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Axis {
    /// Left and right.
    Horizontal,
    /// Top and bottom.
    Vertical,
}

#[derive(Debug, PartialEq)]
pub enum Layout {
    Pane(PaneId),
    Split {
        axis: Axis,
        ratio: f32,
        children: Box<[Layout; 2]>,
    },
}

impl Layout {
    pub fn new(first: PaneId) -> Self {
        Self::Pane(first)
    }

    fn leaf_mut(&mut self, id: PaneId) -> Option<&mut Self> {
        match self {
            Self::Pane(found) if *found == id => Some(self),
            Self::Pane(_) => None,
            Self::Split { children, .. } => {
                children.iter_mut().find_map(|child| child.leaf_mut(id))
            }
        }
    }

    pub fn split(&mut self, old: PaneId, new: PaneId, axis: Axis) -> bool {
        if self.leaf_mut(new).is_some() {
            return false;
        }
        let Some(leaf) = self.leaf_mut(old) else {
            return false;
        };
        *leaf = Self::Split {
            axis,
            ratio: 0.5,
            children: Box::new([Self::Pane(old), Self::Pane(new)]),
        };
        true
    }

    /// Collapse the direct parent, preserving all other divider positions.
    pub fn remove(&mut self, id: PaneId) -> bool {
        let Self::Split { children, .. } = self else {
            return false;
        };
        if let Some(i) = children.iter().position(|node| *node == Self::Pane(id)) {
            *self = std::mem::replace(&mut children[1 - i], Self::Pane(id));
            return true;
        }
        children.iter_mut().any(|child| child.remove(id))
    }

    pub fn draw(&mut self, ui: &mut Ui, rect: Rect, mut pane: impl FnMut(&mut Ui, Rect, PaneId)) {
        self.draw_node(ui, rect, ui.make_persistent_id("split-tree"), &mut pane);
    }

    fn minimum(&self, along: Axis) -> f32 {
        match self {
            Self::Pane(_) => match along {
                Axis::Horizontal => 144.,
                Axis::Vertical => 80.,
            },
            Self::Split { axis, children, .. } => {
                let a = children[0].minimum(along);
                let b = children[1].minimum(along);
                if *axis == along {
                    a + GUTTER + b
                } else {
                    a.max(b)
                }
            }
        }
    }

    fn draw_node(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        id: egui::Id,
        pane: &mut impl FnMut(&mut Ui, Rect, PaneId),
    ) {
        if !rect.is_positive() {
            return;
        }
        match self {
            Self::Pane(key) => {
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("terminal", *key))
                        .max_rect(rect),
                );
                child.shrink_clip_rect(rect);
                pane(&mut child, rect, *key);
            }
            Self::Split {
                axis,
                ratio,
                children,
            } => {
                let mins = (children[0].minimum(*axis), children[1].minimum(*axis));
                let (a, b) = divider(ui, rect, id, *axis, ratio, mins);
                children[0].draw_node(ui, a, id.with(0), pane);
                children[1].draw_node(ui, b, id.with(1), pane);
            }
        }
    }
}

fn divider(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    axis: Axis,
    ratio: &mut f32,
    (min_a, min_b): (f32, f32),
) -> (Rect, Rect) {
    let (d, cursor) = match axis {
        Axis::Horizontal => (0, egui::CursorIcon::ResizeHorizontal),
        Axis::Vertical => (1, egui::CursorIcon::ResizeVertical),
    };
    let size = rect.size()[d];
    let gap = GUTTER.min(size * 0.2);
    let usable = size - gap;
    // Shrink in proportion when the window is too small, but keep the
    // user's preferred ratio so enlarging the window restores the layout.
    let clamp = |x: f32| {
        if usable <= min_a + min_b {
            usable * min_a / (min_a + min_b)
        } else {
            // Snap in screen pixels so the ratio round trip cannot lose a
            // terminal column on release at an exact cell boundary.
            let snapped =
                (rect.min[d] + x).round_to_pixels(ui.painter().pixels_per_point()) - rect.min[d];
            snapped.clamp(min_a, (usable - min_b).max(min_a))
        }
    };
    let mut cut = clamp(usable * *ratio);
    let mut handle = rect;
    handle.min[d] += cut;
    handle.max[d] = handle.min[d] + gap;
    let response = ui
        .interact(handle, id, egui::Sense::click_and_drag())
        .on_hover_and_drag_cursor(cursor);
    if response.double_clicked() {
        *ratio = 0.5;
        cut = clamp(usable * *ratio);
    } else if response.dragged()
        && usable > min_a + min_b
        && let Some(pos) = response.interact_pointer_pos()
    {
        cut = clamp(pos[d] - rect.min[d] - gap * 0.5);
        *ratio = cut / usable;
    }
    let mut a = rect;
    let mut b = rect;
    a.max[d] = rect.min[d] + cut;
    b.min[d] = a.max[d] + gap;
    let center = a.max[d] + gap * 0.5;
    let mut line = [rect.min, rect.max];
    line[0][d] = center;
    line[1][d] = center;
    let stroke = if response.dragged() || response.hovered() {
        (2., ACCENT)
    } else {
        (1., BORDER)
    };
    ui.painter().line_segment(line, stroke);
    (a, b)
}

#[cfg(test)]
mod tests {
    use super::{Axis::*, Layout, Layout::Pane, PaneId, Rect, egui};
    use egui::{Context, Event, RawInput, pos2, vec2};

    #[test]
    fn split_only_the_requested_leaf_in_order() {
        let mut tree = Layout::new(1);
        assert!(tree.split(1, 2, Horizontal));
        assert!(tree.split(2, 3, Vertical));
        assert_eq!(
            tree,
            Layout::Split {
                axis: Horizontal,
                ratio: 0.5,
                children: Box::new([
                    Pane(1),
                    Layout::Split {
                        axis: Vertical,
                        ratio: 0.5,
                        children: Box::new([Pane(2), Pane(3)]),
                    },
                ]),
            }
        );
    }

    #[test]
    fn reject_unknown_or_duplicate_ids_and_keep_one_pane() {
        let mut tree = Layout::new(1);
        assert!(!tree.split(1, 1, Vertical));
        assert!(!tree.remove(1));
        assert!(tree.split(1, 2, Horizontal));
        assert!(!tree.split(2, 1, Vertical));
        assert!(!tree.split(99, 3, Horizontal));
        assert!(!tree.remove(99));
        assert!(tree.remove(2));
        assert_eq!(tree, Pane(1));
    }

    #[test]
    fn removing_either_child_promotes_its_whole_sibling() {
        for first in [1, 2] {
            let mut tree = Layout::new(1);
            assert!(tree.split(1, 2, Horizontal));
            let kept = 3 - first;
            assert!(tree.split(kept, 3, Vertical));
            assert!(tree.split(3, 4, Horizontal));
            assert!(tree.remove(4));
            assert!(tree.remove(first));
            assert_eq!(
                tree,
                Layout::Split {
                    axis: Vertical,
                    ratio: 0.5,
                    children: Box::new([Pane(kept), Pane(3)]),
                }
            );
            assert!(tree.remove(kept));
            assert!(!tree.remove(3));
            assert_eq!(tree, Pane(3));
        }
    }

    fn frame(
        ctx: &Context,
        tree: &mut Layout,
        size: egui::Vec2,
        events: Vec<Event>,
    ) -> Vec<(PaneId, Rect)> {
        let screen = Rect::from_min_size(pos2(0., 0.), size);
        let mut panes = vec![];
        let input = RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    panes.clear();
                    tree.draw(ui, screen, |ui, rect, id| {
                        assert_eq!(rect, ui.clip_rect());
                        assert!(rect.is_positive());
                        panes.push((id, rect));
                    });
                });
        });
        panes
    }

    #[test]
    fn nested_panes_are_disjoint_and_clipped_even_when_tiny() {
        let mut tree = Layout::new(1);
        tree.split(1, 2, Horizontal);
        tree.split(2, 3, Vertical);
        let ctx = Context::default();
        for size in [vec2(800., 480.), vec2(5., 5.)] {
            let panes = frame(&ctx, &mut tree, size, vec![]);
            let [(1, left), (2, top), (3, bottom)] = panes[..] else {
                panic!("{panes:?}")
            };
            assert!(left.right() < top.left());
            assert!(top.bottom() < bottom.top());
            assert_eq!(top.left(), bottom.left());
            assert_eq!(bottom.max, size.to_pos2());
        }
    }

    #[test]
    fn dragging_the_divider_resizes_immediately_and_persists_on_release() {
        let mut tree = Layout::new(1);
        tree.split(1, 2, Horizontal);
        let ctx = Context::default();
        let mut render = |events| {
            frame(&ctx, &mut tree, vec2(800., 480.), events)[0]
                .1
                .width()
        };
        let press = |x, pressed| Event::PointerButton {
            pos: pos2(x, 100.),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let before = render(vec![]);
        render(vec![
            Event::PointerMoved(pos2(400., 100.)),
            press(400., true),
        ]);
        let after = render(vec![Event::PointerMoved(pos2(500., 100.))]);
        assert!((after - before - 100.).abs() < 1.);
        assert_eq!(render(vec![press(500., false)]), after);
    }

    #[test]
    fn vertical_drag_respects_nested_minimum_and_resize_preserves_ratio() {
        let mut tree = Layout::new(1);
        tree.split(1, 2, Vertical);
        tree.split(2, 3, Vertical);
        let ctx = Context::default();
        super::apply_theme(&ctx);
        let size = vec2(640., 600.);
        let press = |y, pressed| Event::PointerButton {
            pos: pos2(100., y),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut tree, size, vec![]);
        frame(
            &ctx,
            &mut tree,
            size,
            vec![Event::PointerMoved(pos2(100., 300.)), press(300., true)],
        );
        let moved = frame(
            &ctx,
            &mut tree,
            size,
            vec![Event::PointerMoved(pos2(100., 598.))],
        );
        assert!(moved[0].1.height() > 400.);
        assert!(moved[1].1.height() >= 80. && moved[2].1.height() >= 80.);
        frame(&ctx, &mut tree, size, vec![press(598., false)]);
        frame(&ctx, &mut tree, vec2(200., 100.), vec![]);
        assert_eq!(moved, frame(&ctx, &mut tree, size, vec![]));
    }
}
