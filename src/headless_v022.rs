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
                    if r.rect.width() == crate::shell::EDITOR_WIDTH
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
                    !shade.intersect(sheet).is_positive(),
                    "{shade:?} covers {sheet:?} at frame {frame}"
                );
                assert_eq!(fill, layout::SURFACE);
            }
        }
    }
}

#[test]
fn workspace_picker_current_host_requires_an_explicit_choice() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    d.click("Split right", 0);
    d.settle();
    d.paint(vec![Event::Text("nyc-api".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    assert_eq!(d.app.panes.len(), 1);
    d.key(Key::ArrowDown, Modifiers::NONE);
    d.key(Key::Enter, Modifiers::NONE);
    assert_eq!(d.app.panes.len(), 2);
    assert!(
        d.app
            .panes
            .values()
            .all(|p| p.title == "nyc-api" && p.session.is_some())
    );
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
        d.click("Split right", 0);
        d.settle();
        d.paint(vec![Event::Text("nyc-db".into())]);
        d.key(Key::Enter, Modifiers::NONE);
        let second = d.app.active;
        assert_ne!(first, second);
        d.click("Hosts", 0);
        d.key(Key::ArrowDown, Modifiers::NONE);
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

#[test]
fn workspace_picker_is_terminal_only_on_compact_and_wide_displays() {
    for size in [SMALL, LARGE] {
        let mut d = Desktop::with_app(Mars::demo_hosts());
        d.size = size;
        d.settle();
        d.key(Key::Enter, Modifiers::NONE);
        d.settle();
        assert!(d.visible("Split right") && d.visible("Split below"));
        d.click("Hosts", 0);
        d.settle();
        assert!(!d.visible("Split") && !d.visible("Split right") && !d.visible("Split below"));
        d.key(Key::Space, Modifiers::NONE);
        d.settle();
        assert!(!d.visible("Split right") && !d.visible("Split below"));
        d.key(Key::R, Modifiers::NONE);
        assert!(d.app.screen == Screen::Hosts);
        assert_eq!(d.app.panes.len(), 1);
    }
}

#[test]
fn workspace_picker_filters_without_typing_in_pty_and_escape_restores_focus() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let source = d.app.active;
    d.click("Split right", 0);
    d.settle();
    assert!(d.visible("Choose a host"));
    d.key(Key::Enter, Modifiers::NONE);
    assert_eq!(d.app.panes.len(), 1);
    d.paint(vec![Event::Text("do not send".into())]);
    d.key(Key::ArrowDown, Modifiers::NONE);
    d.key(Key::Escape, Modifiers::NONE);
    d.settle();
    d.assert_terminal_focus(source);
    assert_eq!(d.app.panes.len(), 1);
    d.paint(vec![Event::Text("printf 'focus-%s' kept".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output_in(source, "focus-kept");
    assert!(
        !d.app.panes[&source]
            .terminal
            .copy_text()
            .contains("do not send")
    );
    d.click("Split below", 0);
    d.settle();
    d.paint(vec![Event::Text("192.0.2.11".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.settle();
    assert_eq!(d.app.panes[&source].title, "nyc-api");
    assert_eq!(d.app.panes[&d.app.active].title, "fra-01");
    assert!(matches!(
        d.app.layout,
        Layout::Split {
            axis: Axis::Vertical,
            ..
        }
    ));
    d.assert_terminal_focus(d.app.active);
}

#[test]
fn workspace_picker_keeps_the_pending_draft_local_on_escape_and_enter() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let source = d.app.active;
    d.click("Draft", 0);
    d.paint(vec![Event::Text("echo never-forward".into())]);
    d.click("Split right", 0);
    d.settle();
    d.paint(vec![Event::Text("new host".into())]);
    d.key(Key::Escape, Modifiers::NONE);
    d.settle();
    d.paint(vec![Event::Text("-draft".into())]);
    assert_eq!(d.app.panes[&source].draft.text, "echo never-forward-draft");
    d.click("Split right", 0);
    d.settle();
    d.paint(vec![Event::Text("production gleb".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.settle();
    assert_eq!(d.app.panes[&d.app.active].title, "fra-01");
    assert_eq!(d.app.panes[&source].draft.text, "echo never-forward-draft");
    assert!(
        d.app
            .panes
            .values()
            .all(|p| !p.terminal.copy_text().contains("never-forward"))
    );
}

#[test]
fn workspace_picker_quick_connect_never_uses_an_unrelated_saved_selection() {
    for mut d in [Desktop::new(), Desktop::with_app(Mars::demo_hosts())] {
        let empty = d.app.profiles.profiles.is_empty();
        if empty {
            d.demo();
        } else {
            d.key(Key::Enter, Modifiers::NONE);
        }
        let source = d.app.active;
        d.click("Split right", 0);
        d.settle();
        if empty {
            assert!(d.visible("No saved hosts"));
        }
        assert_eq!(d.app.panes.len(), 1);
        d.click("Quick connect", 0);
        d.settle();
        assert_eq!(d.app.panes.len(), 2);
        assert!(d.app.panes[&source].session.is_some());
        let target = &d.app.panes[&d.app.active];
        assert!(
            target.session.is_none() && target.profile_alias.is_none() && target.target.is_none()
        );
        assert!(d.visible("Start an SSH session"));
        d.click("Connect", 0);
        assert!(d.app.panes[&source].session.is_some());
        assert!(d.app.panes[&d.app.active].details.is_some());
    }
}

#[test]
fn workspace_picker_refuses_to_retarget_when_the_active_pane_changed() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let source = d.app.active;
    d.click("Split right", 0);
    d.settle();
    d.click("fra-01", 0);
    d.settle();
    d.click("Split below", 0);
    d.settle();
    d.paint(vec![Event::Text("ams".into())]);
    d.app.active = source;
    d.key(Key::Enter, Modifiers::NONE);
    d.settle();
    assert_eq!(d.app.panes.len(), 2);
    assert!(!d.visible("Choose a host"));
    assert!(d.app.panes.values().all(|p| p.session.is_some()));
}

#[test]
fn workspace_picker_separates_demo_shell_input_and_preserves_resize() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let source = d.app.active;
    d.paint(vec![Event::Text("printf 'first-%s\\n' one".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output_in(source, "first-one");
    d.click("Split right", 0);
    d.settle();
    d.paint(vec![Event::Text("ams".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.settle();
    let dest = d.app.active;
    assert_ne!(source, dest);
    d.paint(vec![Event::Text("printf 'second-%s\\n' two".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output_in(dest, "second-two");
    for size in [SMALL, LARGE] {
        d.size = size;
        d.settle();
        let a = d.app.panes[&source].terminal.copy_text();
        let b = d.app.panes[&dest].terminal.copy_text();
        assert!(
            a.contains("first-one") && !a.contains("second-two"),
            "source {size:?} {a:?}"
        );
        assert!(
            b.contains("second-two") && !b.contains("first-one"),
            "destination {size:?} {b:?}"
        );
    }
}

#[test]
fn compact_tree_exposes_groups_and_members_without_scrolling_past_navigation() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.size = SMALL;
    d.settle();
    d.click("Hosts tree", 0);
    d.settle();
    assert!(d.visible("Production") && d.visible("Staging") && d.visible("Personal"));
    let group = d.position("Production", 0);
    d.click_at(pos2(26., group.y));
    d.settle();
    let alias = d.position("fra-01", 0);
    assert!(alias.x < 220.);
    d.click_at(alias);
    d.settle();
    assert!(d.visible("4 / 8"));
    assert!(d.app.screen == Screen::Hosts);
    assert!(d.app.panes.values().all(|p| p.session.is_none()));
}
