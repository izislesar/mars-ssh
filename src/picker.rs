//! A chooser belongs to its source pane, never to the selection in Hosts.
use super::*;
use crate::hosts_view::{HostRow, matches_query, text};
use egui::{Align2, Id, Modifiers, StrokeKind, WidgetInfo, WidgetType};

pub(super) enum Pick {
    Cancel,
    Blank,
    Host(String),
}

pub(super) struct SplitPicker {
    pub target: PaneId,
    pub axis: Option<Axis>,
    query: String,
    cursor: Option<usize>,
    opening: bool,
}

impl SplitPicker {
    pub fn new(target: PaneId, axis: Option<Axis>) -> Self {
        Self {
            target,
            axis,
            query: String::new(),
            cursor: None,
            opening: true,
        }
    }

    pub fn draw(
        &mut self,
        ctx: &Context,
        hosts: &[HostRow],
        source: &str,
        profile: Option<&str>,
    ) -> Option<Pick> {
        let compact = ctx.content_rect().height() < 505.;
        let id = Id::new(("choose-host", self.target));
        let input = id.with("filter");
        let mut pick = None;
        let opening = std::mem::take(&mut self.opening);
        let frame = egui::Frame::popup(&ctx.style())
            .fill(layout::SURFACE)
            .inner_margin(16)
            .corner_radius(12)
            .stroke((1., layout::BORDER));
        let modal = egui::Modal::new(id).frame(frame).show(ctx, |ui| {
            let width = (ctx.content_rect().width() - 72.).clamp(280., 520.);
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 6.;
            ui.horizontal(|ui| {
                ui.heading(
                    RichText::new("Choose a host")
                        .font(typography::title(ui.ctx(), 22.))
                        .color(INK),
                );
                ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new("Esc to cancel").size(13.).color(SOFT));
                });
            });
            let note = match self.axis {
                Some(Axis::Horizontal) => format!("New pane  /  Right of {source}"),
                Some(Axis::Vertical) => format!("New pane  /  Below {source}"),
                None => "Connect in this pane".into(),
            };
            ui.add(egui::Label::new(RichText::new(note).size(14.).color(MINT)).truncate());
            // A new modal starts with an invisible sizing pass. Request focus again
            // on its first interactive frame, without stealing it from Tab navigation.
            if opening || ui.memory(|m| m.focused().is_none()) {
                ui.memory_mut(|m| m.request_focus(input));
            }
            let (mut move_by, mut enter) = (0i32, false);
            if !opening && ui.memory(|m| m.has_focus(input)) {
                ui.input_mut(|i| {
                    if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                        move_by = 1;
                    }
                    if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                        move_by = -1;
                    }
                    enter = i.events.iter().any(|e| {
                        matches!(
                            e,
                            egui::Event::Key {
                                key: Key::Enter,
                                pressed: true,
                                repeat: false,
                                modifiers: Modifiers::NONE,
                                ..
                            }
                        )
                    });
                    i.consume_key(Modifiers::NONE, Key::Enter);
                });
            }
            let search = ui.add_sized(
                [width, 36.],
                egui::TextEdit::singleline(&mut self.query)
                    .id(input)
                    .margin(egui::Margin::symmetric(10, 8))
                    .hint_text("Search by alias, host, user, group or port"),
            );
            let query = self.query.trim().to_lowercase();
            // The current profile is available but never picked implicitly.
            let mut rows: Vec<_> = hosts.iter().filter(|h| matches_query(h, &query)).collect();
            let current = |h: &HostRow| profile == Some(h.id.as_str());
            rows.sort_by_key(|h| (current(h), !h.starred));
            if search.changed() || self.cursor.is_some_and(|i| i >= rows.len()) {
                self.cursor = None;
            }
            if move_by != 0 && !rows.is_empty() {
                let next = match self.cursor {
                    None if move_by > 0 => 0,
                    None => rows.len() - 1,
                    Some(i) => i
                        .saturating_add_signed(move_by as isize)
                        .min(rows.len() - 1),
                };
                self.cursor = Some(next);
            }
            let unique = (rows.len() == 1 && !query.is_empty() && !current(rows[0])).then_some(0);
            let selected = self.cursor.or(unique);
            if enter && let Some(i) = selected {
                pick = Some(Pick::Host(rows[i].id.clone()));
            }
            let budget = (ctx.content_rect().height() - 212.).clamp(96., 322.);
            let row_h = if compact { 43. } else { 48. };
            let pitch = row_h + ui.spacing().item_spacing.y;
            let height = ((budget + ui.spacing().item_spacing.y) / pitch).floor() * pitch
                - ui.spacing().item_spacing.y;
            if rows.is_empty() {
                ui.allocate_ui_with_layout(
                    vec2(width, height),
                    UiLayout::top_down(Align::Center),
                    |ui| {
                        ui.set_min_height(height);
                        ui.add_space((height - 54.) * 0.5);
                        if hosts.is_empty() {
                            ui.strong("No saved hosts");
                            ui.label(if self.axis.is_some() {
                                "Use Quick connect or save a profile in Hosts."
                            } else {
                                "Save a profile in Hosts or use the connection form."
                            });
                        } else {
                            ui.strong("No matching hosts");
                            if ui.button("Clear search").clicked() {
                                self.query.clear();
                                search.request_focus();
                            }
                        }
                    },
                );
            } else {
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt(id.with("results"))
                    .max_height(height)
                    .auto_shrink([false, false]);
                if opening || search.changed() {
                    scroll = scroll.vertical_scroll_offset(0.);
                } else if move_by != 0
                    && let Some(i) = selected
                {
                    let center = (i as f32 + 0.5) * (row_h + ui.spacing().item_spacing.y);
                    scroll = scroll.vertical_scroll_offset((center - height * 0.5).max(0.));
                }
                scroll.show_rows(ui, row_h, rows.len(), |ui, range| {
                    for i in range {
                        let h = rows[i];
                        let row_width = (ui.available_width() - 10.).max(40.);
                        let (_, r) = ui.allocate_space(vec2(row_width, row_h));
                        let response = ui
                            .interact(r, id.with(("row", &h.id)), Sense::click())
                            .on_hover_text(format!("{}  ·  {}", h.alias, h.endpoint()));
                        response.widget_info(|| {
                            WidgetInfo::selected(
                                WidgetType::SelectableLabel,
                                true,
                                selected == Some(i),
                                &h.alias,
                            )
                        });
                        if response.clicked() {
                            pick = Some(Pick::Host(h.id.clone()));
                        }
                        let p = ui.painter();
                        let selected = selected == Some(i) || response.has_focus();
                        let hover = response.hovered();
                        p.rect_filled(
                            r,
                            1,
                            if selected {
                                layout::SELECTED
                            } else if hover {
                                layout::HOVER
                            } else {
                                PANEL
                            },
                        );
                        if selected || hover {
                            p.rect_stroke(
                                r,
                                1,
                                (1., if selected { MINT } else { HAZE }),
                                StrokeKind::Inside,
                            );
                        }
                        let dot = r.left_center() + vec2(16., 0.);
                        if h.connected {
                            p.circle_filled(dot, 4., ONLINE);
                        } else {
                            p.circle_stroke(dot, 3., (1., SOFT));
                        }
                        let divider = r.right() - r.width() * 0.32;
                        let mut label = r;
                        label.min.x += 30.;
                        label.max.x = divider - 8.;
                        label.max.y = r.center().y + 1.;
                        text(p, label, &h.alias, FontId::monospace(15.), INK);
                        label.min.y = label.max.y;
                        label.max.y = r.bottom() - 1.;
                        text(p, label, &h.endpoint(), FontId::monospace(12.), SOFT);
                        let mut group = r;
                        group.min.x = divider;
                        group.max.x -= 6.;
                        if current(h) {
                            p.text(
                                group.right_center() - vec2(5., 0.),
                                Align2::RIGHT_CENTER,
                                "Current host",
                                FontId::proportional(13.),
                                MINT,
                            );
                        } else {
                            text(p, group, &h.group, FontId::proportional(13.), SOFT);
                        }
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                if self.axis.is_some()
                    && ui
                        .button("Quick connect")
                        .on_hover_text("Open a new pane and enter an address")
                        .clicked()
                {
                    pick = Some(Pick::Blank);
                }
                if !compact {
                    ui.label(
                        RichText::new("Arrows  Select      Enter  Connect")
                            .size(13.)
                            .color(SOFT),
                    );
                }
                ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        pick = Some(Pick::Cancel);
                    }
                });
            });
        });
        if modal.should_close() || ctx.input(|i| i.key_pressed(Key::Escape)) {
            Some(Pick::Cancel)
        } else {
            pick
        }
    }
}
