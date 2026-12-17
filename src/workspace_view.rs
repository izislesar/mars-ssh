//! A workspace view picks rectangles and routes user intent; it owns no sessions.
use eframe::egui::{self, Frame, Rect, RichText, ScrollArea, Ui, UiBuilder, vec2};
use mars_ssh::layout::{ACCENT, BORDER, CONNECTED, MUTED, PANEL, PaneId, SURFACE, TEXT};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum View {
    #[default]
    Split,
    Focus,
}
impl View {
    pub fn focused(self, count: usize) -> bool {
        self == Self::Focus && count > 1
    }
    pub fn toggled(self) -> Self {
        match self {
            Self::Split => Self::Focus,
            Self::Focus => Self::Split,
        }
    }
}

pub(super) struct SessionRow<'a> {
    pub id: PaneId,
    pub name: &'a str,
    pub ready: bool,
    pub occupied: bool,
}

fn lanes(area: Rect) -> (Rect, Rect) {
    if area.width() >= 900. {
        let w = 208.;
        (
            Rect::from_min_max(area.min, egui::pos2(area.right() - w - 10., area.bottom())),
            Rect::from_min_max(egui::pos2(area.right() - w, area.top()), area.max),
        )
    } else {
        let h = 65.;
        (
            Rect::from_min_max(area.min + vec2(0., h + 8.), area.max),
            Rect::from_min_max(area.min, egui::pos2(area.right(), area.top() + h)),
        )
    }
}
/// Dedicated tab-scoped navigator; emits pane IDs without opening a new session.
pub(super) fn focus(
    ui: &mut Ui,
    area: Rect,
    sessions: &[SessionRow<'_>],
    active: PaneId,
) -> (Rect, Option<PaneId>) {
    let (terminal, nav) = lanes(area);
    ui.painter().rect_filled(nav, super::station::RADIUS, PANEL);
    ui.painter().rect_stroke(
        nav,
        super::station::RADIUS,
        (1., BORDER),
        egui::StrokeKind::Inside,
    );
    let mut rail = ui.new_child(
        UiBuilder::new()
            .id_salt("focus-session-rail")
            .max_rect(nav.shrink(8.)),
    );
    rail.shrink_clip_rect(nav.shrink(2.));
    let mut picked = None;
    let vertical = area.width() >= 900.;
    if vertical {
        rail.horizontal(|ui| {
            ui.add_space(5.);
            ui.label(
                RichText::new("Sessions")
                    .font(super::typography::title(ui.ctx(), 17.))
                    .color(TEXT),
            );
            ui.label(
                RichText::new(sessions.len().to_string())
                    .monospace()
                    .color(MUTED),
            );
        });
        rail.add_space(10.);
        ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(&mut rail, |ui| {
                for entry in sessions {
                    if item(ui, entry, active, (ui.available_width() - 2.).max(60.)).clicked() {
                        picked = Some(entry.id);
                    }
                }
            });
    } else {
        ScrollArea::horizontal()
            .auto_shrink([false, true])
            .show(&mut rail, |ui| {
                ui.horizontal(|ui| {
                    for entry in sessions {
                        if item(ui, entry, active, 132.).clicked() {
                            picked = Some(entry.id);
                        }
                    }
                });
            });
    }
    (terminal, picked)
}
fn item(ui: &mut Ui, s: &SessionRow<'_>, active: PaneId, width: f32) -> egui::Response {
    let selected = s.id == active;
    let status = if s.ready {
        "Live"
    } else if s.occupied {
        "Offline"
    } else {
        "New"
    };
    let frame = Frame::new()
        .fill(if selected {
            mars_ssh::layout::SELECTED
        } else {
            SURFACE
        })
        .corner_radius(super::station::RADIUS);
    let inner = frame.show(ui, |ui| {
        ui.vertical(|ui| {
            let b = egui::Button::new(RichText::new(s.name).color(if selected {
                ACCENT
            } else {
                TEXT
            }))
            .selected(selected)
            .min_size(vec2(width, 28.))
            .truncate();
            let response = ui
                .push_id(s.id, |ui| ui.add_sized(vec2(width, 28.), b))
                .inner;
            ui.horizontal(|ui| {
                ui.add_space(8.);
                ui.label(RichText::new("●").size(8.).color(if s.ready {
                    CONNECTED
                } else {
                    MUTED
                }));
                ui.label(
                    RichText::new(format!("{status}  /  {:02}", s.id))
                        .monospace()
                        .size(11.)
                        .color(MUTED),
                );
            });
            response
        })
        .inner
    });
    inner.inner.on_hover_text(format!("{} · {status}", s.name))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn focus_navigator_never_covers_the_terminal() {
        for width in [590., 899., 900., 1440.] {
            let area = Rect::from_min_size(egui::pos2(0., 0.), vec2(width, 280.));
            let (tty, rail) = lanes(area);
            assert!(!tty.intersects(rail));
            assert!(area.contains_rect(tty) && area.contains_rect(rail));
            assert!(tty.height() > 200.);
        }
    }
}
