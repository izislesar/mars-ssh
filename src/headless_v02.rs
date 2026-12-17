//! Exercise command routing at the form/PTY boundary, not just the key parser.
use super::*;

impl Desktop {
    // winit emits both a key event and its translated text on printable input.
    fn printable(&mut self, key: Key, text: &str) {
        let event = |pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        self.paint(vec![event(true), Event::Text(text.into())]);
        self.paint(vec![event(false)]);
    }

    fn leader(&mut self, key: Key) {
        self.printable(Key::Space, " ");
        self.printable(key, &key.name().to_ascii_lowercase());
    }
}

#[test]
fn literal_space_r_goes_to_the_shell_and_to_draft_but_never_splits_them() {
    let mut d = Desktop::new();
    d.demo();
    d.paint(vec![Event::Text("printf 'plain-%s\\n'".into())]);
    d.leader(Key::R);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output("plain-r");
    assert_eq!(d.app.panes.len(), 1);
    d.click("Draft", 0);
    d.paint(vec![Event::Text("hello".into())]);
    d.leader(Key::R);
    d.leader(Key::B);
    assert_eq!(d.app.panes.len(), 1);
    assert_eq!(d.app.panes[&1].draft.text, "hello r b");
    d.key(Key::Escape, Modifiers::NONE);
}

#[test]
fn password_auth_drops_previous_key_and_missing_alias_is_rejected() {
    let mut form = Form {
        host: "test.invalid".into(),
        auth: AuthMethod::Key,
        ..Default::default()
    };
    assert!(form.profile().is_err());
    form.label = "Build server".into();
    assert!(form.profile().is_err());
    form.identity = "/test-only/unused".into();
    assert!(form.profile().unwrap().identity.is_some());
    form.auth = AuthMethod::Password;
    let profile = form.profile().unwrap();
    assert_eq!(profile.auth, AuthMethod::Password);
    assert!(profile.identity.is_none());
    form.label = "   ".into();
    assert!(form.profile().is_err());
}

#[test]
fn connect_again_reuses_the_original_split_without_replaying_input() {
    let mut d = Desktop::new();
    d.demo();
    d.split(Axis::Horizontal);
    d.click("01  Local demo", 0);
    d.click("Draft", 0);
    d.paint(vec![Event::Text("echo never-replay".into())]);
    assert!(d.app.panes[&1].drafting);
    d.click("Stop", 0);
    assert!(d.app.panes[&1].session.is_none());
    d.click("Connect again", 0);
    assert_eq!(d.app.panes.len(), 2);
    assert!(d.app.panes[&1].session.is_some());
    assert!(d.app.panes[&2].session.is_none());
    assert!(d.app.panes[&1].draft.text.is_empty());
    assert!(!d.app.panes[&1].drafting);
    d.paint(vec![Event::Text("printf 'restart-%s\\n' ok".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output("restart-ok");
    assert!(
        !d.app.panes[&1]
            .terminal
            .copy_text()
            .contains("never-replay")
    );
}

impl Desktop {
    fn drag(&mut self, start: Pos2, end: Pos2) {
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.paint(vec![Event::PointerMoved(start)]);
        self.paint(vec![button(start, true)]);
        self.paint(vec![Event::PointerMoved(start + vec2(16.0, 0.0))]);
        self.paint(vec![Event::PointerMoved(end)]);
        self.paint(vec![button(end, false)]);
        self.paint(vec![]);
    }
}

#[test]
fn chrome_space_d_enters_draft_without_a_literal_command_key() {
    let mut d = Desktop::new();
    d.demo();
    d.click("01  Local demo", 0);
    d.leader(Key::D);
    d.paint(vec![Event::Text("echo hello".into())]);
    assert!(d.app.panes[&1].drafting);
    assert_eq!(d.app.panes[&1].draft.text, "echo hello");
    d.key(Key::Escape, Modifiers::NONE);
}

#[test]
fn modal_space_a_is_group_text_instead_of_another_command() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.leader(Key::G);
    d.settle();
    d.click("e.g. Production", 0);
    d.paint(vec![Event::Text("team".into())]);
    d.leader(Key::A);
    d.click("Save", 0);
    assert!(d.app.profiles.groups.iter().any(|g| g == "team a"));
    assert!(d.app.panes.values().all(|p| p.session.is_none()));
}

#[test]
fn editor_initial_input_lands_while_sheet_slides() {
    for reduced in [false, true] {
        for command in [Key::A, Key::G] {
            let mut d = Desktop::with_app(Mars::empty_demo());
            d.app.reduce_motion = reduced;
            d.leader(command);
            d.printable(Key::A, "a");
            d.printable(Key::B, "b");
            d.printable(Key::C, "c");
            d.settle();
            assert!(
                d.visible("abc"),
                "{command:?} reduced={reduced}: {:?}",
                d.labels
            );
        }
    }
}

#[test]
fn editor_accepts_only_text_after_the_command_in_the_same_frame() {
    for command in [Key::A, Key::G] {
        let mut d = Desktop::with_app(Mars::empty_demo());
        d.printable(Key::Space, " ");
        let mut events = vec![Event::Text("earlier".into())];
        for key in [command, Key::A, Key::B] {
            let press = |pressed| Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            events.extend([
                press(true),
                Event::Text(key.name().to_ascii_lowercase()),
                press(false),
            ]);
        }
        d.paint(events);
        d.settle();
        assert!(
            d.visible("ab"),
            "lost or duplicated batched input after {command:?}"
        );
    }
}

#[test]
fn compact_editor_follows_tab_and_shift_tab() {
    for reduced in [false, true] {
        let mut d = Desktop::with_app(Mars::empty_demo());
        d.size = vec2(590., 390.);
        d.app.reduce_motion = reduced;
        d.leader(Key::A);
        d.settle();
        let fields = [
            "e.g. fra-01",
            "Hostname or IP address",
            "SSH configuration default",
            "22",
            "Ungrouped",
            "SSH config",
            "SSH key",
            "Password",
            "Local private-key path",
            "Pick a key from ~/.ssh",
        ];
        for (modifiers, hint) in fields
            .iter()
            .skip(1)
            .map(|s| (Modifiers::NONE, s))
            .chain(fields.iter().rev().skip(1).map(|s| (Modifiers::SHIFT, s)))
        {
            d.key(Key::Tab, modifiers);
            d.settle();
            let id = d.ctx.memory(|m| m.focused()).expect("keyboard focus");
            let field = d.ctx.read_response(id).unwrap().rect;
            assert!(
                d.labels
                    .iter()
                    .any(|(s, p)| s == hint && field.contains(*p)),
                "focus outside sheet: {hint} {field:?} {modifiers:?} reduced={reduced}"
            );
            assert!(d.visible("Save") && d.visible("Cancel"));
        }
    }
}

#[test]
fn drag_swaps_pane_positions_without_replacing_their_live_state() {
    let mut d = Desktop::new();
    d.demo();
    d.split(Axis::Horizontal);
    d.click("Reconnect", 0);
    assert!(d.app.panes[&2].reconnect.enabled());
    let start = d.position("01  Local demo", 0);
    let end = d.position("02  New connection", 0) + vec2(60., 100.);
    assert!(start.x < end.x);
    d.drag(start, end);
    let moved = d.position("01  Local demo", 0);
    assert!(moved.x > d.position("02  New connection", 0).x);
    assert!(d.app.panes[&1].session.is_some());
    assert!(d.app.panes[&2].reconnect.enabled());
    assert!(d.app.panes[&2].session.is_none());
}

#[test]
fn edit_host_password_mode_saves_only_auth_choice() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.leader(Key::E);
    d.settle();
    assert!(d.visible("Edit host"));
    d.click("SSH key", 0);
    assert!(d.visible("Identity file"));
    assert!(d.labels.iter().any(|(s, _)| s.starts_with("Direct only.")));
    d.click("Password", 0);
    assert!(!d.visible("Identity file"));
    assert!(!d.labels.iter().any(|(s, _)| s.starts_with("Direct only.")));
    d.click("Save", 0);
    d.settle();
    assert!(!d.visible("Edit host"));
    let p = d.app.profiles.get("nyc-api").unwrap();
    assert_eq!(p.auth, AuthMethod::Password);
    assert!(p.identity.is_none());
    assert!(d.app.panes.values().all(|p| p.session.is_none()));
}

#[test]
fn search_shortcut_focuses_the_filter_then_leaves_spaces_as_text() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.leader(Key::F);
    d.paint(vec![Event::Text("nas".into())]);
    assert!(d.visible("nas"));
    assert!(!d.visible("nyc-api"));
    d.leader(Key::A);
    assert!(d.visible("nas a"));
    // Both terms match nas; append an absent term to exercise zero results.
    assert!(d.visible("1 / 8"));
    d.paint(vec![Event::Text(" ghost".into())]);
    assert!(d.visible("Clear search"));
    assert!(!d.visible("Authentication"));
}

#[test]
fn change_tabs_preserves_both_sessions_and_unsent_draft() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let first = d.app.active;
    let alias = d.app.panes[&first].title.clone();
    assert!(d.app.panes[&first].demonstrated);
    d.click("Draft", 0);
    d.paint(vec![Event::Text("echo do-not-submit".into())]);
    d.click("Hosts", 0);
    d.key(Key::ArrowDown, Modifiers::NONE);
    d.key(Key::Enter, Modifiers::NONE);
    let second = d.app.active;
    assert_ne!(first, second);
    assert_ne!(alias, d.app.panes[&second].title);
    assert!(d.app.panes[&second].demonstrated);
    assert!(matches!(d.app.layout,Layout::Pane(id) if id==second));
    d.click(&alias, 0);
    assert_eq!(d.app.active, first);
    assert!(matches!(d.app.layout,Layout::Pane(id) if id==first));
    assert_eq!(d.app.panes[&first].draft.text, "echo do-not-submit");
    assert_eq!(d.app.panes.len(), 2);
    assert!(
        d.app
            .panes
            .values()
            .all(|p| p.session.is_some() && !p.terminal.copy_text().contains("do-not-submit"))
    );
}

#[test]
fn cancel_preserves_the_original_session_then_picker_opens_a_live_split() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let first = d.app.active;
    assert!(d.app.panes[&first].demonstrated);
    d.click("Split right", 0);
    d.settle();
    d.click("Cancel", 0);
    assert_eq!(d.app.panes.len(), 1);
    assert_eq!(d.app.active, first);
    d.click("Split right", 0);
    d.settle();
    d.click("fra-01", 0);
    let second = d.app.active;
    assert_ne!(first, second);
    assert_eq!(d.app.panes[&second].title, "fra-01");
    assert_eq!(d.app.panes.len(), 2);
    assert!(
        d.app
            .panes
            .values()
            .all(|p| p.demonstrated && p.session.is_some())
    );
    let Layout::Split {
        axis: Axis::Horizontal,
        children,
        ..
    } = &d.app.layout
    else {
        panic!("expected side-by-side terminals");
    };
    assert!(matches!(children[0],Layout::Pane(id) if id==first));
    assert!(matches!(children[1],Layout::Pane(id) if id==second));
}

#[test]
fn picker_fills_a_vacated_pane_without_opening_a_new_tab() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let id = d.app.active;
    d.click("Stop", 0);
    d.click("New host", 0);
    assert!(d.app.panes[&id].session.is_none());
    d.click("Choose host", 0);
    d.settle();
    d.click("fra-01", 0);
    assert_eq!(d.app.active, id);
    assert!(matches!(d.app.layout, Layout::Pane(i) if i==id));
    assert_eq!(d.app.panes.len(), 1);
    let pane = &d.app.panes[&id];
    assert_eq!(pane.title, "fra-01");
    assert!(pane.session.is_some() && pane.demonstrated);
}

#[test]
fn picker_opens_a_different_host_below() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let first = d.app.active;
    d.click("Split below", 0);
    d.settle();
    d.click("fra-01", 0);
    assert!(matches!(
        d.app.layout,
        Layout::Split {
            axis: Axis::Vertical,
            ..
        }
    ));
    assert_eq!(d.app.panes.len(), 2);
    assert_ne!(d.app.active, first);
    assert_ne!(d.app.panes[&first].title, d.app.panes[&d.app.active].title);
    assert!(
        d.app
            .panes
            .values()
            .all(|p| p.demonstrated && p.session.is_some())
    );
}

#[test]
fn minimum_window_keeps_editor_actions_visible_when_scrolling_to_auth() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.size = vec2(590., 390.);
    d.paint(vec![]);
    d.leader(Key::E);
    d.settle();
    assert!(d.visible("Cancel") && d.visible("Save"));
    // The same alias is also visible in the disabled table behind the sheet.
    let point = d.position("Edit host", 0) + vec2(0., 55.);
    d.paint(vec![Event::PointerMoved(point)]);
    for _ in 0..5 {
        d.paint(vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., -220.),
            modifiers: Modifiers::NONE,
        }]);
    }
    assert!(d.visible("Identity file"));
    assert!(d.visible("Save"));
    d.click("Cancel", 0);
    d.settle();
    assert!(!d.visible("Edit host"));
}

fn ctrl_event(key: Key, shift: bool, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers: Modifiers {
            command: true,
            ctrl: true,
            shift,
            ..Modifiers::NONE
        },
    }
}

#[test]
fn rapid_clipboard_shortcuts_preserve_control_bytes_without_leaking_bare_paste() {
    let mut d = Desktop::new();
    d.demo();
    // Inspect the PTY itself, not readline's rendered echo. A deadline keeps
    // a dropped byte from leaving the child waiting for more input forever.
    let probe = concat!(
        "stty raw -echo; printf 'probe-%s\\r\\n' ready; ",
        "timeout 3 od -An -tx1 -N8; stty sane; printf 'probe-%s\\n' done"
    );
    d.paint(vec![Event::Text(probe.into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output("probe-ready");
    // A new frame may observe no modifiers even if Ctrl+Shift was held on keydown.
    let commands = d.paint_frame(
        vec![
            ctrl_event(Key::C, true, true),
            ctrl_event(Key::C, true, false),
        ],
        Modifiers::NONE,
    );
    assert_eq!(
        commands
            .iter()
            .filter(
                |cmd| matches!(cmd,egui::OutputCommand::CopyText(s) if s.contains("probe-ready"))
            )
            .count(),
        1
    );
    // Conversely, final modifiers must never authorize an unpaired clipboard event.
    d.paint_frame(
        vec![Event::Paste("secret".into())],
        Modifiers::CTRL | Modifiers::SHIFT | Modifiers::COMMAND,
    );
    let mut events = vec![];
    for key in [Key::C, Key::V, Key::X] {
        events.push(ctrl_event(key, false, true));
        events.push(ctrl_event(key, false, false));
    }
    events.extend([
        ctrl_event(Key::V, true, true),
        Event::Paste("clip".into()),
        ctrl_event(Key::V, true, false),
        Event::Text("#".into()),
    ]);
    let commands = d.paint_frame(events, Modifiers::NONE);
    assert!(
        !commands
            .iter()
            .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(_)))
    );
    d.wait_for_output("probe-done");
    let received = d.app.panes[&1].terminal.copy_text();
    // Ctrl+C / Ctrl+V / Ctrl+X / "clip" / '#'.
    assert!(received.contains("03 16 18 63 6c 69 70 23"), "{received}");
}

#[test]
fn terminal_focus_reports_pass_without_forwarding_unfocused_input() {
    let mut d = Desktop::new();
    d.demo();
    let probe = concat!(
        "stty raw -echo; printf '\\033[?1004hfocus-%s\\r\\n' ready; ",
        "timeout 3 head -n 1 | od -An -tx1; stty sane; printf '\\033[?1004lfocus-%s\\n' done"
    );
    d.paint(vec![Event::Text(probe.into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output("focus-ready");

    // An unfocused frame may contain pending text and clipboard events.
    // Only the requested DECSET 1004 transition should cross the PTY.
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, d.size)),
        focused: false,
        events: vec![
            Event::WindowFocused(false),
            Event::Text("ignored".into()),
            ctrl_event(Key::V, true, true),
            Event::Paste("private".into()),
            ctrl_event(Key::V, true, false),
        ],
        ..Default::default()
    };
    let _ = d.ctx.run(input, |ctx| d.app.update(ctx, &mut d.frame));
    d.paint(vec![Event::WindowFocused(true)]);
    d.key(Key::J, Modifiers::CTRL); // LF terminates the raw probe.
    d.wait_for_output("focus-done");
    let received = d.app.panes[&1].terminal.copy_text();
    // FocusOut, FocusIn, LF; no keyboard or clipboard payload.
    assert!(
        received
            .lines()
            .any(|line| line.trim() == "1b 5b 4f 1b 5b 49 0a"),
        "{received}"
    );
}

#[test]
fn clipboard_text_stays_in_draft_until_explicit_submission() {
    let mut d = Desktop::new();
    d.demo();
    d.click("Draft", 0);
    d.paint(vec![Event::Paste("echo paste-secret".into())]);
    assert_eq!(d.app.panes[&1].draft.text, "echo paste-secret");
    assert!(
        !d.app.panes[&1]
            .terminal
            .copy_text()
            .contains("paste-secret")
    );
    d.key(Key::Escape, Modifiers::NONE);
}

impl Desktop {
    fn terminal_bounds(&self, id: PaneId) -> Rect {
        let pane = &self.app.panes[&id];
        let response = self
            .ctx
            .read_response(pane.terminal_focus_id.unwrap())
            .unwrap();
        assert_eq!(Terminal::dimensions(response.rect), (pane.cols, pane.rows));
        assert!(response.rect.is_positive());
        assert!(Rect::from_min_size(Pos2::ZERO, self.size).contains_rect(response.rect));
        response.rect
    }

    pub(super) fn assert_terminal_focus(&self, id: PaneId) {
        assert_eq!(self.app.active, id);
        let focus = self.app.panes[&id].terminal_focus_id.unwrap();
        assert!(
            self.ctx.memory(|m| m.has_focus(focus)),
            "lost terminal focus for pane {id} at {:?}",
            self.size
        );
    }
}

#[test]
fn nested_drag_and_resize_keep_the_active_pty_and_disjoint_terminal_bounds() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let first = d.app.active;
    d.click("Split right", 0);
    d.settle();
    d.click("fra-01", 0);
    let right = d.app.active;
    d.click("Split below", 0);
    d.settle();
    d.click("ams-02", 0);
    let bottom = d.app.active;
    assert_eq!(d.app.panes.len(), 3);
    let large = vec2(1440., 900.);
    let compact = vec2(590., 390.);
    let medium = vec2(900., 600.);
    let mut reference = None;
    for size in [large, compact, medium, large, medium, compact, large] {
        d.size = size;
        d.paint(vec![]);
        d.paint(vec![]);
        d.assert_terminal_focus(bottom);
        let a = d.terminal_bounds(first);
        let b = d.terminal_bounds(right);
        let c = d.terminal_bounds(bottom);
        assert!(a.right() < b.left() && a.right() < c.left() && b.bottom() < c.top());
        if size == large {
            assert_eq!(*reference.get_or_insert([a, b, c]), [a, b, c]);
        }
    }
    d.paint(vec![Event::Text("printf 'resize-%s\\n' here".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output_in(bottom, "resize-here");
    for id in [first, right] {
        assert!(!d.app.panes[&id].terminal.copy_text().contains("resize-"));
    }
}

#[test]
fn divider_drag_resizes_the_pty_without_redirecting_or_dropping_focus() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let left = d.app.active;
    d.click("Split right", 0);
    d.settle();
    d.click("fra-01", 0);
    d.settle();
    let right = d.app.active;
    d.assert_terminal_focus(right);
    let a = d.terminal_bounds(left);
    let b = d.terminal_bounds(right);
    let start = a.right_center().lerp(b.left_center(), 0.5);
    d.drag(start, start + vec2(88., 0.));
    assert!(d.terminal_bounds(left).width() > a.width());
    assert!(d.terminal_bounds(right).width() < b.width());
    d.assert_terminal_focus(right);
}

fn assert_rejected_batch_keeps_session(text: Option<String>) {
    let mut d = Desktop::new();
    d.demo();
    d.paint(vec![Event::Text("printf 'resume-%s\\n' ab".into())]);
    d.wait_for_output("resume-");
    d.app
        .panes
        .get_mut(&1)
        .unwrap()
        .terminal
        .feed(b"\x1b[?2004l");
    let mut events = vec![ctrl_event(Key::V, true, true)];
    if let Some(text) = text {
        events.push(Event::Paste(text));
    }
    events.push(ctrl_event(Key::V, true, false));
    for pressed in [true, false] {
        events.push(Event::Key {
            key: Key::Enter,
            physical_key: Some(Key::Enter),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
    }
    d.paint_frame(events, Modifiers::NONE);
    assert!(d.app.panes[&1].session.is_some());
    assert!(d.app.panes[&1].input_notice.is_some());
    // The failed batch must not execute the unfinished command. The rest of
    // the same line can still be entered and submitted in a subsequent frame.
    d.paint(vec![Event::Text("cd".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output("resume-abcd");
    d.click("×", 0);
    assert!(d.app.panes[&1].input_notice.is_none());
    assert!(d.app.panes[&1].session.is_some());
}

#[test]
fn oversized_paste_does_not_close_the_session_or_submit_a_partial_command() {
    assert_rejected_batch_keeps_session(Some("x".repeat(128 * 1024 + 1)));
}

#[test]
fn unsafe_paste_does_not_submit_the_pending_command_on_a_same_frame_enter() {
    assert_rejected_batch_keeps_session(Some("bad\x1btext".into()));
    assert_rejected_batch_keeps_session(Some("one\ntwo".into()));
}

#[test]
fn unavailable_clipboard_cannot_submit_a_pending_command() {
    assert_rejected_batch_keeps_session(None);
}

#[test]
fn narrow_pane_menu_keeps_reconnect_local_and_draft_stop_accessible() {
    let mut d = Desktop::new();
    d.demo();
    d.split(Axis::Horizontal);
    d.size = vec2(590., 390.);
    d.paint(vec![]);
    d.paint(vec![]);
    d.click("…", 1);
    assert!(d.visible("Close pane"));
    assert!(d.visible("Reconnect"));
    d.click("Reconnect", 0);
    assert!(d.app.panes[&2].reconnect.enabled());
    assert!(!d.app.panes[&1].reconnect.enabled());
    d.key(Key::Escape, Modifiers::NONE);
    d.click("…", 0);
    assert!(d.visible("Stop"));
    assert!(d.visible("Draft"));
    d.click("Draft", 0);
    d.paint(vec![Event::Text("echo local".into())]);
    assert_eq!(d.app.panes[&1].draft.text, "echo local");
    d.click("…", 0);
    d.click("Stop", 0);
    assert!(d.app.panes[&1].session.is_none());
    assert!(d.app.panes[&1].draft.text.is_empty());
    assert!(d.app.panes[&2].reconnect.enabled());
}

#[test]
fn rejected_draft_paste_cannot_send_the_partial_line_in_the_same_frame() {
    let mut d = Desktop::new();
    d.demo();
    d.click("Draft", 0);
    d.paint(vec![Event::Text("printf 'keep-%s\\n' ab".into())]);
    d.paint(vec![
        Event::Paste("one\ntwo".into()),
        Event::Key {
            key: Key::Enter,
            physical_key: Some(Key::Enter),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
    ]);
    assert!(d.app.panes[&1].drafting);
    assert_eq!(d.app.panes[&1].draft.text, "printf 'keep-%s\\n' ab");
}

#[test]
fn password_editor_masks_clears_and_saves_only_a_random_reference() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.leader(Key::E);
    d.settle();
    d.click("Password", 0);
    d.click("Enter password", 0);
    d.paint(vec![Event::Paste("multi\nline".into())]);
    assert!(d.visible("Use a single line of up to 900 bytes."));
    assert!(d.visible("Enter password"));
    d.paint(vec![Event::Text("SYNTHETIC marker".into())]);
    assert!(d.labels.iter().all(|(s, _)| !s.contains("SYNTHETIC")));
    let out = d.paint_frame(vec![Event::Copy], Modifiers::NONE);
    assert!(
        !out.iter()
            .any(|e| matches!(e, egui::OutputCommand::CopyText(_)))
    );
    d.click("SSH config", 0);
    d.click("Password", 0);
    assert!(
        d.visible("Enter password"),
        "switching auth must wipe the draft"
    );
    d.click("Enter password", 0);
    d.paint(vec![Event::Text("SYNTHETIC replacement".into())]);
    d.click("Save", 0);
    d.settle();
    assert!(!d.visible("Edit host"));
    let encoded = toml::to_string(&d.app.profiles).unwrap();
    assert!(!encoded.contains("SYNTHETIC"));
    assert!(encoded.contains("credential_id = "));
    assert!(!encoded.contains("password = "));
}

#[test]
fn focus_workspace_keeps_both_sessions_and_restores_split() {
    let mut d = Desktop::new();
    d.demo();
    d.split(Axis::Horizontal);
    d.app.panes.get_mut(&2).unwrap().start_demo(&d.ctx);
    d.paint(vec![]);
    let count = d.app.panes.len();
    let pointer = d.app.panes[&1].session.as_ref().is_some();
    assert!(pointer);
    d.click("Focus mode", 0);
    assert_eq!(d.app.panes.len(), count);
    assert!(d.app.panes[&1].session.is_some() && d.app.panes[&2].session.is_some());
    d.click("Split view", 0);
    assert_eq!(d.app.panes.len(), count);
    assert!(d.app.panes[&1].session.is_some() && d.app.panes[&2].session.is_some());
}
