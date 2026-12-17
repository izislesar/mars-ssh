//! Split panes and the shared window palette. Sessions live outside the tree.
use eframe::egui::{self, Color32, Rect, Ui, emath::GuiRounding};

/// Recesses between panes, library surface, raised headers and pinned controls.
pub const WELL: Color32 = Color32::from_rgb(0x0B, 0x10, 0x17);
pub const TERMINAL: Color32 = Color32::from_rgb(0x0C, 0x13, 0x1D);
pub const SURFACE: Color32 = Color32::from_rgb(0x18, 0x21, 0x2D);
pub const RAISED: Color32 = Color32::from_rgb(0x25, 0x32, 0x44);
pub const BG: Color32 = Color32::from_rgb(0x11, 0x19, 0x23);
pub const PANEL: Color32 = Color32::from_rgb(0x14, 0x1C, 0x27);
pub const BORDER: Color32 = Color32::from_rgb(0x34, 0x43, 0x57);
pub const TEXT: Color32 = Color32::from_rgb(0xE9, 0xF0, 0xF7);
pub const MUTED: Color32 = Color32::from_rgb(0xA6, 0xB6, 0xC8);
pub const ACCENT: Color32 = Color32::from_rgb(0x9E, 0xC7, 0xFA);
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x0A, 0x17, 0x27);
pub const CONNECTED: Color32 = Color32::from_rgb(0x82, 0xDE, 0xA9);
pub const HOVER: Color32 = Color32::from_rgb(0x22, 0x31, 0x46);
pub const SELECTED: Color32 = Color32::from_rgb(0x22, 0x39, 0x53);
pub const ERROR: Color32 = Color32::from_rgb(0xFF, 0xAD, 0xB4);
pub const STARRED: Color32 = Color32::from_rgb(0xE7, 0xC2, 0x83);
pub const WARN: Color32 = STARRED;

pub fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8., 6.);
        style.spacing.button_padding = egui::vec2(9., 5.);
        style.spacing.interact_size.y = 28.;
        for key in [egui::TextStyle::Button, egui::TextStyle::Body] {
            style
                .text_styles
                .insert(key, egui::FontId::proportional(14.5));
        }
        let v = &mut style.visuals;
        v.window_corner_radius = 8.into();
        v.menu_corner_radius = 6.into();
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = egui::Stroke::new(1_f32, BORDER);
        v.extreme_bg_color = BG;
        v.faint_bg_color = PANEL;
        v.weak_text_color = Some(MUTED);
        v.hyperlink_color = ACCENT;
        v.warn_fg_color = WARN;
        v.error_fg_color = ERROR;
        v.selection.bg_fill = SELECTED;
        v.selection.stroke = egui::Stroke::new(1_f32, ACCENT);
        v.text_cursor.stroke.color = ACCENT;
        let w = &mut v.widgets;
        w.noninteractive.fg_stroke.color = TEXT;
        w.noninteractive.bg_stroke.color = BORDER;
        w.noninteractive.bg_fill = PANEL;
        for (widget, fill, ink) in [
            (&mut w.inactive, RAISED, TEXT),
            (&mut w.hovered, HOVER, TEXT),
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

impl Axis {
    fn index(self) -> usize {
        match self {
            Self::Horizontal => 0,
            Self::Vertical => 1,
        }
    }

    fn minimum(self) -> f32 {
        match self {
            Self::Horizontal => 144.,
            Self::Vertical => 80.,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DockEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl DockEdge {
    /// Normalize by the pane size so even a short, wide pane has four
    /// reachable edges. Its central third is a safe place to cancel a drop.
    pub fn at(rect: Rect, pos: egui::Pos2) -> Option<Self> {
        if !inside(rect, pos) {
            return None;
        }
        let delta = pos - rect.center();
        let x = delta.x / rect.width();
        let y = delta.y / rect.height();
        if x.abs().max(y.abs()) < 0.17 {
            return None;
        }
        Some(if x.abs() >= y.abs() {
            if x < 0. { Self::Left } else { Self::Right }
        } else if y < 0. {
            Self::Top
        } else {
            Self::Bottom
        })
    }

    fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Horizontal,
            Self::Top | Self::Bottom => Axis::Vertical,
        }
    }

    fn first(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }

    /// The new host occupies half the target, excluding the divider.
    pub fn preview(self, rect: Rect) -> Rect {
        self.preview_at_scale(rect, 1.)
    }

    pub fn preview_at_scale(self, rect: Rect, pixels_per_point: f32) -> Rect {
        if !rect.is_finite() || !rect.is_positive() {
            return Rect::NOTHING;
        }
        let axis = self.axis();
        let min = axis.minimum();
        let (a, b) = split_rects(rect, axis, 0.5, (min, min), pixels_per_point);
        if self.first() { a } else { b }
    }
}

fn inside(rect: Rect, pos: egui::Pos2) -> bool {
    rect.is_positive() && rect.is_finite() && rect.contains(pos)
}

/// Use this frame's clipped rectangles. In particular, a divider can't be
/// mistaken for either adjacent terminal when a drag ends in the gutter.
pub fn pane_at(panes: &[(PaneId, Rect)], pos: egui::Pos2) -> Option<(PaneId, Rect)> {
    panes
        .iter()
        .rev()
        .copied()
        .find(|&(_, rect)| inside(rect, pos))
}

/// Draw after the terminal panes; this preview never captures input.
pub fn paint_drop_preview(ui: &Ui, rect: Rect, label: &str, level: f32) {
    if !rect.is_positive() || !rect.is_finite() {
        return;
    }
    let p = ui.painter_at(rect);
    p.rect(
        rect,
        6,
        ACCENT.gamma_multiply(0.06 + 0.07 * level),
        (2., ACCENT),
        egui::StrokeKind::Inside,
    );
    let text = p.layout_no_wrap(label.to_owned(), egui::FontId::proportional(15.), ACCENT);
    let badge = Rect::from_center_size(rect.center(), text.size() + egui::vec2(28., 16.));
    if rect.shrink(8.).contains_rect(badge) {
        p.rect_filled(badge, 6, PANEL);
        p.galley(badge.min + egui::vec2(14., 8.), text, ACCENT);
    }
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
        let edge = match axis {
            Axis::Horizontal => DockEdge::Right,
            Axis::Vertical => DockEdge::Bottom,
        };
        self.dock(old, new, edge)
    }

    /// Insert a fresh pane, keeping the target and all its ancestors alive.
    pub fn dock(&mut self, target: PaneId, new: PaneId, edge: DockEdge) -> bool {
        if self.leaf_mut(new).is_some() {
            return false;
        }
        let Some(leaf) = self.leaf_mut(target) else {
            return false;
        };
        let mut children = [Self::Pane(target), Self::Pane(new)];
        if edge.first() {
            children.swap(0, 1);
        }
        *leaf = Self::Split {
            axis: edge.axis(),
            ratio: 0.5,
            children: Box::new(children),
        };
        true
    }

    /// Swap only the IDs, not the panes' sessions, drafts or split ratios.
    /// No mutation occurs unless both leaves exist under a common split.
    pub fn swap(&mut self, a: PaneId, b: PaneId) -> bool {
        if a == b {
            return false;
        }
        let Self::Split { children, .. } = self else {
            return false;
        };
        let [left, right] = children.as_mut();
        for (x, y) in [(a, b), (b, a)] {
            if let (Some(first), Some(second)) = (left.leaf_mut(x), right.leaf_mut(y)) {
                std::mem::swap(first, second);
                return true;
            }
        }
        left.swap(a, b) || right.swap(a, b)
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
            Self::Pane(_) => along.minimum(),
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

fn gutter(size: f32) -> f32 {
    GUTTER.min(size * 0.2)
}

/// Identical sizing rules for the non-interactive preview and live divider.
fn split_rects(
    rect: Rect,
    axis: Axis,
    ratio: f32,
    (min_a, min_b): (f32, f32),
    pixels_per_point: f32,
) -> (Rect, Rect) {
    let d = axis.index();
    let size = rect.size()[d];
    let gap = gutter(size);
    let usable = size - gap;
    // Shrink in proportion when the window is too small, but keep the
    // preferred ratio so enlarging the window restores the layout.
    let cut = if usable <= min_a + min_b {
        usable * min_a / (min_a + min_b)
    } else {
        // Snap in screen pixels so the ratio round trip cannot lose a
        // terminal column on release at an exact cell boundary.
        let snapped =
            (rect.min[d] + usable * ratio).round_to_pixels(pixels_per_point) - rect.min[d];
        snapped.clamp(min_a, (usable - min_b).max(min_a))
    };
    let mut a = rect;
    let mut b = rect;
    a.max[d] = rect.min[d] + cut;
    b.min[d] = a.max[d] + gap;
    (a, b)
}

fn divider(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    axis: Axis,
    ratio: &mut f32,
    mins: (f32, f32),
) -> (Rect, Rect) {
    let d = axis.index();
    let cursor = match axis {
        Axis::Horizontal => egui::CursorIcon::ResizeHorizontal,
        Axis::Vertical => egui::CursorIcon::ResizeVertical,
    };
    let size = rect.size()[d];
    let gap = gutter(size);
    let usable = size - gap;
    let ppp = ui.painter().pixels_per_point();
    let panes = |r| split_rects(rect, axis, r, mins, ppp);
    let (mut a, mut b) = panes(*ratio);
    let mut handle = rect;
    handle.min[d] = a.max[d];
    handle.max[d] = b.min[d];
    let response = ui
        .interact(handle, id, egui::Sense::click_and_drag())
        .on_hover_and_drag_cursor(cursor);
    if response.double_clicked() {
        *ratio = 0.5;
        (a, b) = panes(*ratio);
    } else if response.dragged()
        && usable > mins.0 + mins.1
        && let Some(pos) = response.interact_pointer_pos()
    {
        (a, b) = panes((pos[d] - rect.min[d] - gap * 0.5) / usable);
        *ratio = a.size()[d] / usable;
    }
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
    use super::{
        Axis::*, DockEdge, DockEdge::*, GUTTER, Layout, Layout::Pane, PaneId, Rect, egui, pane_at,
    };
    use egui::{Context, Event, RawInput, pos2, vec2};

    #[test]
    fn docking_replaces_only_the_destination_and_preserves_old_split_ratios() {
        for (edge, axis, pair) in [
            (Left, Horizontal, [Pane(3), Pane(2)]),
            (Right, Horizontal, [Pane(2), Pane(3)]),
            (Top, Vertical, [Pane(3), Pane(2)]),
            (Bottom, Vertical, [Pane(2), Pane(3)]),
        ] {
            let mut tree = Layout::Split {
                axis: Horizontal,
                ratio: 0.37,
                children: Box::new([Pane(1), Pane(2)]),
            };
            assert!(!tree.dock(2, 1, edge));
            assert!(!tree.dock(2, 2, edge));
            assert!(!tree.dock(99, 3, edge));
            assert!(tree.dock(2, 3, edge));
            assert_eq!(
                tree,
                Layout::Split {
                    axis: Horizontal,
                    ratio: 0.37,
                    children: Box::new([
                        Pane(1),
                        Layout::Split {
                            axis,
                            ratio: 0.5,
                            children: Box::new(pair)
                        }
                    ]),
                }
            );
            assert!(tree.remove(2));
            assert!(tree.remove(1));
            assert_eq!(tree, Pane(3));
        }
    }

    #[test]
    fn swapping_live_panes_changes_only_leaf_ids_and_is_reversible() {
        let mut tree = Layout::Split {
            axis: Horizontal,
            ratio: 0.25,
            children: Box::new([
                Pane(9),
                Layout::Split {
                    axis: Vertical,
                    ratio: 0.65,
                    children: Box::new([Pane(3), Pane(4)]),
                },
            ]),
        };
        let ctx = Context::default();
        let size = vec2(900., 540.);
        let before = frame(&ctx, &mut tree, size, vec![]);
        assert!(!tree.swap(9, 9));
        assert!(!tree.swap(9, 7));
        assert!(!tree.swap(0, 4));
        assert_eq!(frame(&ctx, &mut tree, size, vec![]), before);
        assert!(tree.swap(4, 9));
        let after = frame(&ctx, &mut tree, size, vec![]);
        assert_eq!(
            after,
            vec![(4, before[0].1), (3, before[1].1), (9, before[2].1)]
        );
        assert!(tree.swap(9, 4));
        assert_eq!(frame(&ctx, &mut tree, size, vec![]), before);
        assert!(tree.swap(3, 4));
        assert_eq!(frame(&ctx, &mut tree, size, vec![])[1].0, 4);
    }

    #[test]
    fn hit_testing_excludes_gutters_and_neutral_center_and_handles_aspect_ratio() {
        let a = Rect::from_min_size(pos2(20., 40.), vec2(600., 120.));
        let b = Rect::from_min_size(pos2(626., 40.), vec2(150., 120.));
        let rects = [(4, a), (6, b)];
        assert_eq!(pane_at(&rects, b.center()), Some((6, b)));
        assert_eq!(pane_at(&rects, pos2(623., 90.)), None);
        assert_eq!(pane_at(&rects, pos2(19., 90.)), None);
        assert_eq!(pane_at(&[], pos2(1., 1.)), None);
        assert_eq!(pane_at(&[(1, Rect::ZERO)], pos2(0., 0.)), None);
        assert_eq!(DockEdge::at(a, a.center()), None);
        assert_eq!(DockEdge::at(a, pos2(415., 119.)), None);
        assert_eq!(DockEdge::at(a, pos2(19., 90.)), None);
        assert_eq!(DockEdge::at(Rect::ZERO, pos2(0., 0.)), None);
        assert_eq!(DockEdge::at(a, pos2(80., 70.)), Some(Left));
        assert_eq!(DockEdge::at(a, pos2(440., 100.)), Some(Right));
        assert_eq!(DockEdge::at(a, pos2(320., 45.)), Some(Top));
        assert_eq!(DockEdge::at(a, pos2(230., 155.)), Some(Bottom));
    }

    #[test]
    fn drop_preview_matches_real_docked_leaf_even_at_small_sizes() {
        let ctx = Context::default();
        for size in [vec2(905., 541.), vec2(9., 7.)] {
            for edge in [Left, Right, Top, Bottom] {
                let rect = Rect::from_min_size(pos2(0., 0.), size);
                let preview = edge.preview(rect);
                assert!(preview.is_positive() && rect.contains_rect(preview));
                let mut tree = Layout::new(1);
                assert!(tree.dock(1, 2, edge));
                let drawn = frame(&ctx, &mut tree, size, vec![]);
                let pane = drawn.iter().find(|(id, _)| *id == 2).unwrap().1;
                assert!((preview.min - pane.min).length() < 0.01);
                assert!((preview.max - pane.max).length() < 0.01);
                if size.x > 100. {
                    let before = drawn[0].1;
                    let after = drawn[1].1;
                    let gap = if matches!(edge, Left | Right) {
                        after.left() - before.right()
                    } else {
                        after.top() - before.bottom()
                    };
                    assert_eq!(gap, GUTTER);
                }
            }
        }
    }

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
