//! Shared chrome, separate from the terminal's ANSI palette and session state.
use eframe::egui::{self, Frame, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use mars_ssh::layout::{ACCENT, BORDER, PANEL, SURFACE};

pub(super) const RADIUS: u8 = 5;

pub(super) fn dialog(ctx: &egui::Context, margin: i8) -> Frame {
    Frame::popup(&ctx.style())
        .fill(SURFACE)
        .stroke(Stroke::new(1_f32, BORDER))
        .inner_margin(margin)
        .corner_radius(8)
}

pub(super) fn active_rule(ui: &Ui, rect: Rect, strength: f32) {
    if strength > 0. {
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            (2., ACCENT.gamma_multiply(strength)),
        );
    }
}

pub(super) fn terminal_mark(ui: &Ui, rect: Rect) {
    let p = ui.painter();
    let c = rect.center();
    p.rect_filled(rect, RADIUS, PANEL);
    p.rect_stroke(rect, RADIUS, (1., BORDER), StrokeKind::Inside);
    p.add(egui::Shape::line(
        vec![c + vec2(-7., -4.), c + vec2(-2., 0.), c + vec2(-7., 4.)],
        (1.6, ACCENT),
    ));
    p.hline(c.x + 1. ..=c.x + 7., c.y + 4., (1.6, ACCENT));
    p.circle_filled(pos2(rect.right() - 2., rect.top() + 2.), 1.5, ACCENT);
}
