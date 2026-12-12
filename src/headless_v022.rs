//! End-to-end regressions for the first-host sheet and closable session tabs.
use super::*;

const SMALL: Vec2 = vec2(590., 390.);
const LARGE: Vec2 = vec2(1440., 900.);

fn next_shapes(d: &mut Desktop) -> Vec<egui::epaint::ClippedShape> {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, d.size)),
        ..Default::default()
    };
    d.ctx
        .run(input, |ctx| d.app.update(ctx, &mut d.frame))
        .shapes
}

#[test]
fn compact_editor_exposes_connection_fields_without_partial_lines() {
    let mut d = Desktop::first_host(SMALL);
    let shapes = next_shapes(&mut d);
    for hint in [
        "e.g. fra-01",
        "Hostname or IP address",
        "SSH configuration default",
        "22",
    ] {
        assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
            if t.galley.text() == hint && s.clip_rect.contains_rect(Rect::from_min_size(t.pos, t.galley.size())))),
            "clipped field: {hint}");
    }
}

#[test]
fn command_rows_have_aligned_keys_and_clickable_labels_on_compact_screens() {
    for reduced in [false, true] {
        let mut d = Desktop::with_app(Mars::empty_demo());
        d.size = SMALL;
        d.app.reduce_motion = reduced;
        d.key(Key::Space, Modifiers::NONE);
        d.settle();
        let first = d.position("A", 0);
        let last = d.position("D", 0);
        assert_eq!(first.x, last.x);
        assert!(first.y < last.y && last.y < SMALL.y - 20.);
        let group = d.position("New group", 0);
        let key = d.position("G", 0);
        assert!(group.x > key.x && (group.y - key.y).abs() < 2.);
        d.click_at(group);
        d.settle();
        assert!(d.visible("Group name") && !d.visible("Find host"));
    }
}

#[test]
fn editor_backdrop_never_dims_the_moving_sheet() {
    for size in [SMALL, LARGE] {
        let mut d = Desktop::with_app(Mars::empty_demo());
        d.size = size;
        d.paint(vec![]);
        d.click("Add your first host", 0);
        for frame in 0..28 {
            if frame == 14 {
                d.key(Key::Escape, Modifiers::NONE);
            }
            let shapes = next_shapes(&mut d);
            let shade = shapes.iter().find_map(|s| match &s.shape {
                Shape::Rect(r)
                    if r.rect.width() > 200.
                        && r.fill == Color32::from_black_alpha(r.fill.a())
                        && r.fill.a() > 0
                        && r.fill.a() < 255 =>
                {
                    Some(r.rect.intersect(s.clip_rect))
                }
                _ => None,
            });
            let sheet = shapes.iter().find_map(|s| match &s.shape {
                Shape::Rect(r)
                    if r.rect.width() == 365.
                        && r.rect.height() > 250.
                        && r.fill != Color32::TRANSPARENT =>
                {
                    Some((r.rect, r.fill))
                }
                _ => None,
            });
            if frame == 12 {
                assert!(sheet.is_some() && shade.is_some());
            }
            if let (Some(shade), Some((sheet, fill))) = (shade, sheet) {
                assert!(
                    shade.right() <= sheet.left(),
                    "{shade:?} covers {sheet:?} at frame {frame}"
                );
                assert_eq!(fill, PANEL);
            }
        }
    }
}

#[test]
fn drag_previews_name_the_target_only_when_dropping_would_act() {
    use crate::hosts_view::{HostDrag, HostDragOrigin};
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    d.settle();
    egui::DragAndDrop::set_payload(&d.ctx, HostDrag("fra-01".into(), HostDragOrigin::Tree));
    for (point, title) in [
        (pos2(280., 380.), "Split left"),
        (pos2(1380., 380.), "Split right"),
        (pos2(850., 65.), "Split above"),
        (pos2(850., 740.), "Split below"),
    ] {
        d.paint(vec![Event::PointerMoved(point)]);
        assert!(d.visible(title), "{point:?} missing {title}");
        d.paint(vec![Event::PointerMoved(pos2(850., 380.))]);
        assert!(!d.visible(title));
    }
}

#[test]
fn wide_pane_header_fits_short_alias_with_its_actual_font_and_padding() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    d.settle();
    let title = format!("{:02}  nyc-api", d.app.active);
    let shapes = next_shapes(&mut d);
    let label = shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == title => Some(t),
            _ => None,
        })
        .expect("pane header");
    assert!(!label.galley.elided);
    assert!(d.visible("1 active session"));
}

impl Desktop {
    fn first_host(size: Vec2) -> Self {
        // No real profiles, private-key discovery, or disk writes.
        let mut d = Self::with_app(Mars::empty_demo());
        d.size = size;
        d.paint(vec![]);
        d.click("Add your first host", 0);
        d.settle();
        assert!(
            d.visible("Save") && d.visible("Cancel"),
            "editor actions missing at {size:?}"
        );
        d
    }

    fn tab_closes(&self) -> Vec<Pos2> {
        let mut controls = self
            .labels
            .iter()
            .filter(|(label, p)| label == "×" && p.y < 50.)
            .map(|(_, p)| *p)
            .collect::<Vec<_>>();
        controls.sort_by(|a, b| a.x.total_cmp(&b.x));
        controls
    }

    fn focus_tab_control(&mut self, label: &str) {
        for _ in 0..8 {
            self.key(Key::Tab, Modifiers::NONE);
            if let Some(id) = self.ctx.memory(|m| m.focused())
                && let Some(control) = self.ctx.read_response(id)
                && self
                    .labels
                    .iter()
                    .any(|(s, p)| s == label && p.y < 50. && control.rect.contains(*p))
            {
                return;
            }
        }
        panic!("Tab did not reach {label} in the tab strip");
    }

    fn two_demo_tabs(&mut self) -> (PaneId, PaneId) {
        self.key(Key::Enter, Modifiers::NONE);
        let first = self.app.active;
        self.click("Hosts", 0);
        self.key(Key::ArrowDown, Modifiers::NONE);
        self.key(Key::Enter, Modifiers::NONE);
        let second = self.app.active;
        assert_ne!(first, second);
        assert!(
            self.app
                .panes
                .values()
                .all(|p| p.demonstrated && p.session.is_some())
        );
        assert_eq!(self.tab_closes().len(), 2);
        (first, second)
    }

    fn check_only_session(&mut self, expected: PaneId) {
        assert!(self.app.screen == Screen::Terminal);
        assert_eq!(self.app.active, expected);
        assert!(matches!(self.app.layout, Layout::Pane(id) if id==expected));
        assert_eq!(self.app.panes.len(), 1);
        assert_eq!(self.tab_closes().len(), 1);
        self.paint(vec![Event::Text("printf 'keep-%s\\n' alive".into())]);
        self.key(Key::Enter, Modifiers::NONE);
        self.wait_for_output_in(expected, "keep-alive");
    }
}

#[test]
fn first_host_escape_dismisses_the_editor_from_a_focused_input() {
    for size in [SMALL, LARGE] {
        let mut d = Desktop::first_host(size);
        d.click("e.g. fra-01", 0);
        d.paint(vec![Event::Text("do not save".into())]);
        d.key(Key::Escape, Modifiers::NONE);
        d.settle();
        assert!(!d.visible("Cancel"), "Esc left the editor open at {size:?}");
        d.click("Add your first host", 0);
        d.settle();
        assert!(
            d.visible("e.g. fra-01"),
            "reopening must start with an empty form"
        );
        assert!(d.app.profiles.profiles.is_empty());
    }
}

#[test]
fn first_host_close_and_cancel_stay_pinned_despite_errors_and_scrolling() {
    for size in [SMALL, LARGE] {
        for dismiss in ["×", "Cancel"] {
            let mut d = Desktop::first_host(size);
            let close = d.position("×", 0);
            let cancel = d.position("Cancel", 0);
            let save = d.position("Save", 0);
            assert!(close.y < cancel.y);
            assert!(
                [close, cancel, save]
                    .iter()
                    .all(|&p| Rect::from_min_size(Pos2::ZERO, size).contains(p))
            );
            d.click_at(save); // Missing alias/address: stay in this editor.
            let field = d.position("e.g. fra-01", 0);
            d.paint(vec![Event::PointerMoved(field)]);
            for _ in 0..6 {
                d.paint(vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -220.),
                    modifiers: Modifiers::NONE,
                }]);
            }
            assert!(d.visible("Identity file"));
            assert_eq!(d.position("×", 0), close);
            assert_eq!(d.position("Cancel", 0), cancel);
            assert_eq!(d.position("Save", 0), save);
            d.click(dismiss, 0);
            d.settle();
            assert!(!d.visible("Cancel"));
            assert!(d.app.profiles.profiles.is_empty());
            d.click("Add your first host", 0);
            d.settle();
            assert!(d.visible("Cancel"));
        }
    }
}

#[test]
fn session_tabs_expose_a_close_button_but_hosts_does_not() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    assert!(d.tab_closes().is_empty());
    d.key(Key::Enter, Modifiers::NONE);
    d.paint(vec![]);
    let closes = d.tab_closes();
    assert_eq!(
        closes.len(),
        1,
        "expected one close button in the tab strip"
    );
    d.click_at(closes[0]);
    assert!(d.app.screen == Screen::Hosts);
    assert!(d.app.panes.values().all(|p| p.session.is_none()));
    assert!(d.tab_closes().is_empty());
}

#[test]
fn enter_on_hosts_or_plus_does_not_also_connect() {
    for label in ["Hosts", "+"] {
        let mut d = Desktop::with_app(Mars::demo_hosts());
        d.focus_tab_control(label);
        d.key(Key::Enter, Modifiers::NONE);
        assert!(d.app.screen == Screen::Hosts, "{label} connected a host");
        assert!(d.app.panes.values().all(|p| p.session.is_none()));
        // A fresh Enter immediately afterwards still belongs to the table.
        d.key(Key::Enter, Modifiers::NONE);
        assert!(d.app.screen == Screen::Terminal);
        assert_eq!(d.app.panes[&d.app.active].title, "nyc-api");
    }
}

#[test]
fn enter_on_last_tab_close_does_not_open_another_selected_host() {
    for reduced in [false, true] {
        let mut d = Desktop::with_app(Mars::demo_hosts());
        d.app.reduce_motion = reduced;
        d.key(Key::Enter, Modifiers::NONE);
        let first = d.app.active;
        d.click("Hosts", 0);
        d.key(Key::ArrowDown, Modifiers::NONE);
        assert!(d.visible("nyc-db"));
        d.click("nyc-api", 0);
        // The panel header returns keyboard focus from the PTY to chrome.
        d.click(&format!("{first:02}  nyc-api"), 0);
        d.focus_tab_control("×");
        d.key(Key::Enter, Modifiers::NONE);
        assert!(!d.app.panes.contains_key(&first));
        assert!(d.app.screen == Screen::Hosts);
        assert!(d.app.panes.values().all(|p| p.session.is_none()));
        d.key(Key::Enter, Modifiers::NONE);
        assert_eq!(d.app.panes[&d.app.active].title, "nyc-db");
    }
}

#[test]
fn enter_held_after_navigation_does_not_connect_until_a_new_press() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.focus_tab_control("+");
    let enter = |pressed, repeat| Event::Key {
        key: Key::Enter,
        physical_key: Some(Key::Enter),
        pressed,
        repeat,
        modifiers: Modifiers::NONE,
    };
    d.paint(vec![enter(true, false)]);
    d.paint(vec![enter(true, true)]);
    d.paint(vec![enter(false, false)]);
    assert!(d.app.screen == Screen::Hosts);
    d.key(Key::Enter, Modifiers::NONE);
    assert!(d.app.screen == Screen::Terminal);
}

#[test]
fn closing_the_active_split_tab_restores_the_parked_pty() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    let (first, _second) = d.two_demo_tabs();
    d.split(Axis::Horizontal);
    assert_eq!(d.app.panes.len(), 3);
    d.click_at(d.tab_closes()[1]);
    d.check_only_session(first);
}

#[test]
fn closing_a_parked_tab_leaves_the_active_pty_focused() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    let (_first, second) = d.two_demo_tabs();
    d.click_at(d.tab_closes()[0]);
    d.check_only_session(second);
}

#[test]
fn first_host_sheet_slides_both_ways_and_reduced_motion_skips_the_transition() {
    let mut d = Desktop::with_app(Mars::empty_demo());
    d.app.reduce_motion = false;
    d.click("Add your first host", 0);
    // Follow an actual visible control rather than reading a separate timer.
    let samples = |d: &mut Desktop| {
        let mut positions = vec![];
        for _ in 0..18 {
            d.paint(vec![]);
            if let Some((_, pos)) = d.labels.iter().find(|(s, _)| s == "Cancel") {
                positions.push(pos.x);
            }
        }
        positions
    };
    let opening = samples(&mut d);
    assert!(opening.windows(2).any(|p| p[0] > p[1]), "{opening:?}");
    assert!(opening.windows(2).all(|p| p[0] >= p[1]), "{opening:?}");
    d.click("Cancel", 0);
    let closing = samples(&mut d);
    assert!(closing.windows(2).any(|p| p[0] < p[1]), "{closing:?}");
    assert!(closing.windows(2).all(|p| p[0] <= p[1]), "{closing:?}");
    assert!(!d.visible("Cancel"));
    d.app.reduce_motion = true;
    d.click("Add your first host", 0);
    assert_eq!(d.position("Cancel", 0).x, *opening.last().unwrap());
    d.click("Cancel", 0);
    assert!(!d.visible("Cancel"));
}

#[test]
fn workflow_search_across_fields_moves_to_results_without_connecting() {
    for size in [SMALL, LARGE] {
        let mut d = Desktop::with_app(Mars::demo_hosts());
        d.size = size;
        d.paint(vec![]);
        d.key(
            Key::F,
            Modifiers {
                ctrl: true,
                command: true,
                ..Default::default()
            },
        );
        assert!(d.ctx.wants_keyboard_input());
        d.paint(vec![Event::Text("production deploy".into())]);
        d.paint(vec![]);
        assert!(d.visible("2 / 8"));
        assert!(!d.visible("fra-01") && d.visible("ams-02"));
        d.key(Key::ArrowDown, Modifiers::NONE);
        assert!(!d.ctx.wants_keyboard_input());
        assert!(d.app.panes.values().all(|p| p.session.is_none()));
        d.key(Key::Enter, Modifiers::NONE);
        assert_eq!(d.app.panes[&d.app.active].title, "ams-02");
    }
}

#[test]
fn workflow_resume_returns_to_live_split_in_another_tab_without_new_session() {
    for size in [SMALL, LARGE] {
        let mut d = Desktop::with_app(Mars::demo_hosts());
        d.size = size;
        d.paint(vec![]);
        d.key(Key::Enter, Modifiers::NONE);
        let first = d.app.active;
        d.click("Hosts", 0);
        d.key(Key::ArrowDown, Modifiers::NONE);
        if d.visible("Split") {
            d.click("Split", 0);
        }
        d.click("Split right", 0);
        let second = d.app.active;
        assert_ne!(first, second);
        d.click("Hosts", 0);
        d.key(Key::ArrowDown, Modifiers::NONE);
        d.key(Key::Enter, Modifiers::NONE);
        assert_eq!(d.app.panes.len(), 3);
        d.click("Hosts", 0);
        d.key(Key::ArrowUp, Modifiers::NONE);
        d.key(Key::ArrowUp, Modifiers::NONE);
        d.settle();
        assert!(d.visible("deploy@192.0.2.21"));
        d.click("Resume", 0);
        assert!(d.app.screen == Screen::Terminal);
        assert_eq!(d.app.active, first);
        assert!(matches!(d.app.layout, Layout::Split { .. }));
        assert_eq!(d.app.panes.len(), 3);
        assert!(
            d.app
                .panes
                .values()
                .all(|p| p.session.is_some() && p.demonstrated)
        );
        d.click("Hosts", 0);
        d.key(Key::ArrowDown, Modifiers::NONE);
        d.click("Resume", 0);
        assert_eq!(d.app.active, second);
        assert_eq!(d.app.panes.len(), 3);
    }
}
