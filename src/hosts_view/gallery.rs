//! Virtualized card catalogue. Selection belongs to HostsView; sessions are opaque IDs.
use super::*;

const GAP: f32 = 12.;
pub(super) struct Gallery {
    pub columns: usize,
    card_width: f32,
    pub height: f32,
    pub gap_y: f32,
}
impl Gallery {
    pub fn new(width: f32, compact: bool) -> Self {
        let columns = (((width + GAP) / (229. + GAP)).floor() as usize).clamp(1, 5);
        let card_width = (width - GAP * (columns - 1) as f32) / columns as f32;
        Self {
            columns,
            card_width,
            height: if compact { 90. } else { 136. },
            gap_y: if compact { 8. } else { GAP },
        }
    }
    pub fn rows(&self, n: usize) -> usize {
        n.div_ceil(self.columns)
    }
    pub fn row_span(&self, row: usize, n: usize) -> (usize, usize) {
        (
            (row * self.columns).min(n),
            ((row + 1) * self.columns).min(n),
        )
    }
    pub fn y_for(&self, i: usize) -> f32 {
        (i / self.columns) as f32 * self.height
    }
    fn cell(&self, row: Rect, col: usize) -> Rect {
        Rect::from_min_size(
            row.left_top() + vec2(col as f32 * (self.card_width + GAP), 0.),
            vec2(self.card_width, self.height - self.gap_y),
        )
    }
    pub fn lane(
        &self,
        ui: &Ui,
        row: Rect,
        items: &[&HostRow],
        start: usize,
        selection: (usize, bool),
        now: u64,
    ) -> (Option<usize>, Option<HostAction>) {
        let mut picked = None;
        let mut action = None;
        for (c, h) in items.iter().enumerate() {
            let i = start + c;
            let rect = self.cell(row, c);
            if ui.is_rect_visible(rect) {
                let (s, a) = card(
                    ui,
                    rect,
                    h,
                    i == selection.0,
                    selection.1,
                    now,
                    self.height > 120.,
                );
                if s {
                    picked = Some(i);
                }
                if a.is_some() {
                    action = a;
                }
            }
        }
        (picked, action)
    }
}

/// A short catalogue index, independent of the tree and its expansion state.
pub(super) fn group_shelf(
    ui: &mut Ui,
    area: Rect,
    groups: &[String],
    active: &Filter,
) -> Option<Filter> {
    let p = ui.painter();
    text(
        p,
        col(area, 0., 82.),
        "Groups",
        FontId::proportional(14.),
        MUTED,
    );
    if area.width() < 210. {
        return None;
    }
    let rect = col(area, 84., area.width() - 84.);
    let mut rail = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("gallery-groups")
            .max_rect(rect),
    );
    rail.shrink_clip_rect(rect);
    let mut choice = None;
    egui::ScrollArea::horizontal()
        .auto_shrink([false, true])
        .show(&mut rail, |ui| {
            ui.horizontal(|ui| {
                for (i, key) in std::iter::once(None)
                    .chain(groups.iter().map(Some))
                    .enumerate()
                {
                    let name = key.map_or("All hosts", |s| s.as_str());
                    let selected = match (key, active) {
                        (None, Filter::All) => true,
                        (Some(g), Filter::Group(a)) => g == a,
                        _ => false,
                    };
                    let width = ui
                        .fonts_mut(|f| {
                            f.layout_no_wrap(name.into(), FontId::proportional(13.), TEXT)
                                .size()
                                .x
                                + 44.
                        })
                        .clamp(91., 178.);
                    let (r, _) = ui.allocate_exact_size(vec2(width, 34.), Sense::hover());
                    let resp = control(ui, r, ("gallery-group", i), name, true);
                    let paint = ui.painter();
                    paint.rect_filled(
                        r,
                        8,
                        if selected {
                            SELECTED
                        } else if resp.hovered() {
                            HOVER
                        } else {
                            SURFACE
                        },
                    );
                    outline(
                        paint,
                        r,
                        8,
                        if selected {
                            ACCENT.gamma_multiply(0.66)
                        } else {
                            BORDER
                        },
                        1.,
                    );
                    icon(
                        paint,
                        r.left_center() + vec2(17., 0.),
                        if key.is_some() {
                            Icon::Folder
                        } else {
                            Icon::List
                        },
                        if selected { ACCENT } else { MUTED },
                    );
                    text(
                        paint,
                        col(r, 33., width - 41.),
                        name,
                        FontId::proportional(13.),
                        if selected { ACCENT } else { TEXT },
                    );
                    if resp.clicked() {
                        choice = Some(key.map_or(Filter::All, |g| Filter::Group(g.clone())));
                        resp.surrender_focus();
                    }
                }
            });
        });
    choice
}

fn server_glyph(p: &Painter, r: Rect, color: Color32) {
    p.rect_filled(r, 4, PANEL);
    outline(p, r, 4, BORDER, 1.);
    let c = r.center();
    for y in [-5., 5.] {
        let tray = Rect::from_center_size(c + vec2(0., y), vec2(18., 7.));
        p.rect_stroke(tray, 2, (1.3, color), egui::StrokeKind::Inside);
        p.circle_filled(tray.left_center() + vec2(4., 0.), 1.15, color);
        p.line_segment(
            [
                tray.right_center() - vec2(7., 0.),
                tray.right_center() - vec2(3., 0.),
            ],
            (1., color),
        );
    }
}
fn card(
    ui: &Ui,
    r: Rect,
    h: &HostRow,
    selected: bool,
    keyboard: bool,
    now: u64,
    full: bool,
) -> (bool, Option<HostAction>) {
    let p = ui.painter();
    let tools = Rect::from_min_size(r.right_top() - vec2(71., -6.), vec2(65., 29.));
    let hit = ui.interact(
        Rect::from_min_max(
            r.left_top() + vec2(1., 1.),
            r.right_bottom() - vec2(69., 30.),
        ),
        ui.make_persistent_id(("card-select", &h.id)),
        Sense::click(),
    );
    let star = control(
        ui,
        col(tools, 0., 32.),
        ("card-star", &h.id),
        if h.starred {
            "Remove star"
        } else {
            "Star host"
        },
        true,
    );
    let menu = control(
        ui,
        col(tools, 33., 32.),
        ("card-more", &h.id),
        "Host options",
        true,
    );
    hit.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            format!("{} · {}", h.alias, h.endpoint()),
        )
    });
    let active_button = h.connected;
    let (label, g) = if active_button {
        ("Resume", HostAction::Resume(h.id.clone()))
    } else {
        ("Connect", HostAction::Connect(h.id.clone()))
    };
    let hovered = hit.hovered() || star.hovered() || menu.hovered();
    p.rect_filled(
        r,
        crate::station::RADIUS,
        if selected {
            SELECTED
        } else if hovered {
            HOVER
        } else {
            SURFACE
        },
    );
    outline(
        p,
        r,
        crate::station::RADIUS,
        if selected || hit.has_focus() {
            ACCENT.gamma_multiply(if keyboard { 1. } else { 0.70 })
        } else {
            BORDER
        },
        1.,
    );
    if selected {
        p.rect_filled(
            Rect::from_min_size(r.left_top() + vec2(0., 8.), vec2(2., r.height() - 16.)),
            0,
            ACCENT,
        );
    }
    let badge = Rect::from_min_size(
        r.left_top() + vec2(12., if full { 9. } else { 5. }),
        vec2(34., if full { 32. } else { 27. }),
    );
    server_glyph(p, badge, if h.connected { CONNECTED } else { ACCENT });
    icon(
        p,
        star.rect.center(),
        Icon::Star(if h.starred { 1. } else { 0. }),
        if h.starred { STARRED } else { MUTED },
    );
    icon(
        p,
        menu.rect.center(),
        Icon::More,
        if menu.hovered() { ACCENT } else { MUTED },
    );
    if star.has_focus() {
        outline(p, star.rect, 6, ACCENT, 1.);
    }
    if menu.has_focus() {
        outline(p, menu.rect, 6, ACCENT, 1.);
    }
    let name = Rect::from_min_size(
        r.left_top() + vec2(56., if full { 10. } else { 5. }),
        vec2((r.width() - 132.).max(42.), 30.),
    );
    text(
        p,
        name,
        &h.alias,
        crate::typography::title(ui.ctx(), if full { 17. } else { 15. }),
        TEXT,
    );
    let addr = h.endpoint();
    let lower = Rect::from_min_size(
        r.left_top() + vec2(13., if full { 43. } else { 34. }),
        vec2(r.width() - 26., if full { 21. } else { 16. }),
    );
    text(p, lower, &addr, FontId::monospace(12.), MUTED);
    if full {
        p.hline(
            (r.left() + 12.)..=(r.right() - 12.),
            r.bottom() - 36.,
            (1., BORDER),
        );
        let group = r.left_top() + vec2(13., 67.);
        let label = if h.group.is_empty() {
            "Ungrouped"
        } else {
            h.group.as_str()
        };
        text(
            p,
            Rect::from_min_size(group, vec2(r.width() - 28., 17.)),
            label,
            FontId::proportional(12.),
            MUTED,
        );
    }
    let bottom = Rect::from_min_size(
        r.left_bottom() + vec2(12., -29.),
        vec2(r.width() - 22., 24.),
    );
    p.circle_filled(
        bottom.left_center() + vec2(3., 0.),
        2.9,
        if active_button { CONNECTED } else { BORDER },
    );
    let status = if h.connected {
        "Connected".to_owned()
    } else {
        last_used(h, now)
    };
    text(
        p,
        col(bottom, 12., (bottom.width() - 92.).max(48.)),
        &status,
        FontId::proportional(11.),
        if active_button { CONNECTED } else { MUTED },
    );
    let launch = col(bottom, bottom.width() - 82., 82.);
    let go = control(ui, launch, ("card-connect", &h.id), label, true);
    p.rect_filled(
        launch,
        4,
        if go.hovered() || go.has_focus() {
            ACCENT
        } else if selected {
            PANEL
        } else {
            RAISED
        },
    );
    p.text(
        launch.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.),
        if go.hovered() || go.has_focus() {
            ON_ACCENT
        } else {
            TEXT
        },
    );
    let mut action = if go.clicked() || hit.double_clicked() {
        Some(g)
    } else if star.clicked() {
        Some(HostAction::ToggleStar(h.id.clone()))
    } else {
        None
    };
    let picked = hit.clicked() || hit.secondary_clicked() || menu.clicked();
    hit.context_menu(|ui| host_menu(ui, h, &mut action));
    egui::Popup::menu(&menu).show(|ui| host_menu(ui, h, &mut action));
    hit.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_ui(|ui| {
            ui.strong(&h.alias);
            ui.monospace(addr);
        });
    (picked, action)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cards_fill_the_lane_without_overlap_at_all_supported_widths() {
        for width in [200., 259., 480., 720., 1280., 2400.] {
            let g = Gallery::new(width, false);
            let area = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, g.height));
            let (_, last) = g.row_span(0, 100);
            let end = g.cell(area, last - 1);
            assert!(end.right() <= area.right() + 0.01);
            assert!(g.card_width >= 180.);
            assert!(last <= 5 && last > 0);
            for i in 1..last {
                assert!(g.cell(area, i - 1).right() < g.cell(area, i).left());
            }
        }
    }

    #[test]
    fn last_incomplete_line_contains_no_blank_hosts() {
        let grid = Gallery::new(980., false);
        assert!(grid.columns > 2);
        let count = grid.columns + 1;
        assert_eq!(grid.rows(count), 2);
        assert_eq!(grid.row_span(1, count), (grid.columns, grid.columns + 1));
        assert_eq!(grid.y_for(grid.columns), grid.height);
        assert_eq!(grid.rows(0), 0);
    }
}
