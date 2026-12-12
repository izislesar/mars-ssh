//! Exercise the real App::update with egui pointer and keyboard events.
//! No window server, saved profiles, SSH targets or display driver are involved.
use super::*;
use eframe::App;
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Shape};

struct Desktop {
    ctx: Context,
    frame: eframe::Frame,
    app: Mars,
    size: Vec2,
    labels: Vec<(String, Pos2)>,
}

impl Desktop {
    fn new() -> Self {
        let mut app = Mars::with_profiles(mars_ssh::profiles::Profiles::default());
        app.screen = Screen::Terminal;
        Self::with_app(app)
    }

    fn with_app(mut app: Mars) -> Self {
        // Input regression tests do not depend on the machine's animation preference.
        app.reduce_motion = false;
        let ctx = Context::default();
        layout::apply_theme(&ctx);
        let mut d = Self {
            ctx,
            frame: eframe::Frame::_new_kittest(),
            app,
            size: vec2(1400., 800.),
            labels: vec![],
        };
        d.paint(vec![]);
        d.paint(vec![]);
        d
    }

    fn paint(&mut self, events: Vec<Event>) {
        let modifiers = events
            .iter()
            .find_map(|e| match e {
                Event::Key { modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or_default();
        self.paint_frame(events, modifiers);
    }

    fn paint_frame(
        &mut self,
        events: Vec<Event>,
        modifiers: Modifiers,
    ) -> Vec<egui::OutputCommand> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            modifiers,
            events,
            ..Default::default()
        };
        let output = self
            .ctx
            .run(input, |ctx| self.app.update(ctx, &mut self.frame));
        self.labels.clear();
        for clipped in &output.shapes {
            if let Shape::Text(label) = &clipped.shape {
                let center = label.pos + label.galley.size() * 0.5;
                if clipped.clip_rect.contains(center) {
                    self.labels.push((label.galley.text().to_owned(), center));
                }
            }
        }
        let meshes = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        assert!(!meshes.is_empty(), "the workspace did not render");
        output.platform_output.commands
    }

    fn visible(&self, label: &str) -> bool {
        self.labels.iter().any(|(s, _)| s == label)
    }

    fn settle(&mut self) {
        // egui advances the virtual clock by 1/60 s per RawInput without
        // sleeping. Leave the 180 ms transition and the next layout pass time.
        for _ in 0..14 {
            self.paint(vec![]);
        }
    }

    fn position(&mut self, label: &str, index: usize) -> Pos2 {
        self.paint(vec![]);
        let mut points = self
            .labels
            .iter()
            .filter(|(s, _)| s == label)
            .map(|(_, p)| *p)
            .collect::<Vec<_>>();
        points.sort_by(|a, b| a.x.total_cmp(&b.x));
        *points
            .get(index)
            .unwrap_or_else(|| panic!("missing visible control {label} #{index}"))
    }

    fn click(&mut self, label: &str, index: usize) {
        let pos = self.position(label, index);
        self.click_at(pos);
    }

    fn click_at(&mut self, pos: Pos2) {
        self.paint(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.paint(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.paint(vec![]);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.paint(vec![Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
    }

    fn split(&mut self, axis: Axis) {
        self.app
            .perform(Action::Split(self.app.active, axis), &self.ctx);
        self.paint(vec![]);
        self.paint(vec![]);
    }

    fn demo(&mut self) {
        self.click("Local demo", 0);
        let pane = &self.app.panes[&1];
        assert!(
            pane.ready && pane.demonstrated,
            "demo did not start: {:?}",
            pane.details
        );
    }

    fn wait_for_output(&mut self, text: &str) {
        self.wait_for_output_in(1, text);
    }

    fn wait_for_output_in(&mut self, id: PaneId, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.app.panes[&id].terminal.copy_text().contains(text) {
            assert!(
                Instant::now() < deadline,
                "PTY {id} output deadline exceeded for {text:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
            self.paint(vec![]);
        }
    }
}

#[test]
fn split_and_reconnect_are_clickable_and_independent() {
    let mut d = Desktop::new();
    d.split(Axis::Horizontal);
    assert_eq!(d.app.panes.len(), 2);
    d.click("Reconnect", 1);
    assert!(d.app.panes[&2].reconnect.enabled());
    assert!(!d.app.panes[&1].reconnect.enabled());
    d.click("Reconnect", 1);
    assert!(!d.app.panes[&2].reconnect.enabled());
    d.split(Axis::Vertical);
    assert_eq!(d.app.panes.len(), 3);
    d.size = vec2(920., 560.);
    d.paint(vec![]);
    // The first × closes the entire tab, not a single pane.
    d.click("×", 1);
    assert_eq!(d.app.panes.len(), 2);
    assert!(d.app.panes.values().all(|p| p.session.is_none()));
}

#[test]
fn draft_is_local_until_enter_and_editor_keys_do_not_leak() {
    let mut d = Desktop::new();
    d.demo();
    d.click("Draft", 0);
    d.paint(vec![Event::Text("echo mars-cancel".into())]);
    assert_eq!(d.app.panes[&1].draft.text, "echo mars-cancel");
    d.key(Key::Escape, Modifiers::NONE);
    assert!(!d.app.panes[&1].drafting);
    assert!(d.app.panes[&1].draft.text.is_empty());
    d.click("Draft", 0);
    d.paint(vec![Event::Text("printf 'mars-%s\\n' 42".into())]);
    d.key(Key::ArrowLeft, Modifiers::NONE);
    d.paint(vec![Event::Text("1".into())]);
    assert_eq!(d.app.panes[&1].draft.text, "printf 'mars-%s\\n' 412");
    assert!(!d.app.panes[&1].terminal.copy_text().contains("printf"));
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output("mars-412");
    let screen = d.app.panes[&1].terminal.copy_text();
    assert_eq!(screen.matches("mars-412").count(), 1);
    assert!(!screen.contains("mars-cancel"));
    assert!(!d.app.panes[&1].drafting);
}

#[test]
fn multiline_paste_must_not_silently_join_commands() {
    let mut d = Desktop::new();
    d.demo();
    d.click("Draft", 0);
    d.paint(vec![Event::Text("echo ok".into())]);
    d.paint(vec![Event::Paste("one\r\ntwo".into())]);
    assert_eq!(d.app.panes[&1].draft.text, "echo ok");
    d.key(Key::Escape, Modifiers::NONE);
}

#[test]
fn overlong_insert_cannot_be_submitted_as_a_truncated_command() {
    let mut d = Desktop::new();
    d.demo();
    d.click("Draft", 0);
    d.paint(vec![Event::Text("echo ".into())]);
    d.paint(vec![Event::Paste(
        "x".repeat(mars_ssh::echo::MAX_DRAFT_BYTES),
    )]);
    let draft = &d.app.panes[&1].draft;
    assert!(draft.text == "echo " || draft.record_to_send().is_none());
    d.key(Key::Escape, Modifiers::NONE);
}

#[test]
fn normal_terminal_never_previews_hidden_input() {
    let mut d = Desktop::new();
    d.demo();
    // Build the readiness marker on the PTY, not in the echoed command string.
    d.paint(vec![Event::Text("stty -echo; printf 'mute-%s\\n' ready; read -rs answer; stty echo; printf 'bytes-%s\\n' ${#answer}".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output("mute-ready");
    let canary = "TEST_4012";
    d.paint(vec![Event::Text(canary.into())]);
    assert!(!d.labels.iter().any(|(s, _)| s.contains(canary)));
    assert!(d.app.panes[&1].draft.text.is_empty());
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output("bytes-9");
    assert!(!d.app.panes[&1].terminal.copy_text().contains(canary));
}

#[test]
fn alternate_screen_blocks_draft_and_stop_discards_unsubmitted_input() {
    let mut d = Desktop::new();
    d.demo();
    d.app
        .panes
        .get_mut(&1)
        .unwrap()
        .terminal
        .feed(b"\x1b[?1049h");
    d.click("Draft", 0);
    assert!(!d.app.panes[&1].drafting);
    d.app
        .panes
        .get_mut(&1)
        .unwrap()
        .terminal
        .feed(b"\x1b[?1049l");
    d.click("Draft", 0);
    d.paint(vec![Event::Text("echo unsent".into())]);
    assert_eq!(d.app.panes[&1].draft.text, "echo unsent");
    d.click("Stop", 0);
    let pane = &d.app.panes[&1];
    assert!(pane.session.is_none());
    assert!(!pane.drafting);
    assert!(pane.draft.text.is_empty());
    assert!(!pane.terminal.copy_text().contains("unsent"));
}

#[test]
fn enter_in_new_split_cannot_submit_old_pane_draft() {
    let mut d = Desktop::new();
    d.demo();
    d.click("Draft", 0);
    let command = "printf 'only-%s\\n' paneA";
    d.paint(vec![Event::Text(command.into())]);
    // A split can leave focus on the old text field for one frame.
    d.split(Axis::Horizontal);
    assert_eq!(d.app.active, 2);
    d.key(Key::Enter, Modifiers::NONE);
    assert!(d.app.panes[&1].drafting);
    assert_eq!(d.app.panes[&1].draft.text, command);
    assert!(!d.app.panes[&1].terminal.copy_text().contains("only-paneA"));
    d.click("01  Local demo", 0);
    assert_eq!(d.app.active, 1);
    // Header activation selects the pane but intentionally leaves command
    // mode eligible; only the editor itself may submit input.
    d.click(command, 0);
    d.key(Key::Enter, Modifiers::NONE);
    d.wait_for_output("only-paneA");
    assert_eq!(
        d.app.panes[&1]
            .terminal
            .copy_text()
            .matches("only-paneA")
            .count(),
        1
    );
    assert!(d.app.panes[&1].draft.text.is_empty());
    assert!(d.app.panes[&2].session.is_none());
}

#[path = "headless_v02.rs"]
mod headless_v02;

#[path = "headless_v022.rs"]
mod headless_v022;

#[test]
fn password_dialog_masks_input_rejects_bad_paste_and_does_not_save() {
    let mut d = Desktop::new();
    let active = d.app.active;
    let (prompt, answer) =
        askpass::Prompt::channel(PromptKind::Secret, "Synthetic server password:".into());
    d.app.panes.get_mut(&active).unwrap().authentication = Some(AuthForm {
        prompt,
        answer: Zeroizing::new(String::new()),
        focus: true,
    });
    d.settle();
    assert!(d.visible("SSH sign-in"));
    d.paint(vec![Event::Text("one test password".into())]);
    assert!(
        d.labels
            .iter()
            .all(|(s, _)| !s.contains("one test password"))
    );
    let output = d.paint_frame(vec![Event::Copy], Modifiers::NONE);
    assert!(
        !output
            .iter()
            .any(|e| matches!(e, egui::OutputCommand::CopyText(_)))
    );
    d.paint(vec![
        Event::Paste("must\nnot be sent".into()),
        Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
    ]);
    assert!(answer.try_recv().is_err());
    d.click("Continue", 0);
    assert_eq!(&*answer.try_recv().unwrap(), "one test password");
    assert!(d.app.panes[&active].authentication.is_none());
    assert!(d.app.profiles.profiles.is_empty());
}

#[test]
fn server_key_requires_a_separate_explicit_confirmation() {
    let mut d = Desktop::new();
    let active = d.app.active;
    let (prompt, answer) = askpass::Prompt::channel(PromptKind::HostKey, "SHA256:fixture".into());
    d.app.panes.get_mut(&active).unwrap().authentication = Some(AuthForm {
        prompt,
        answer: Zeroizing::new(String::new()),
        focus: true,
    });
    d.settle();
    assert!(d.visible("Verify server key"));
    assert!(d.visible("SHA256:fixture"));
    d.paint(vec![Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert!(answer.try_recv().is_err());
    d.click("Trust and continue", 0);
    assert_eq!(&*answer.try_recv().unwrap(), "yes");
}

#[test]
fn held_edge_selects_history_and_wheel_extends_it_only_in_source_pane() {
    let mut d = Desktop::new();
    d.demo();
    d.split(Axis::Horizontal);
    d.settle();
    let mut stream = "\x1b[2J\x1b[H".to_owned();
    for n in 0..180 {
        stream.push_str(&format!("row {n:03}\r\n"));
    }
    for pane in d.app.panes.values_mut() {
        pane.terminal.feed(stream.as_bytes());
    }
    d.paint(vec![]);
    let start = egui::pos2(77., 440.);
    let top = egui::pos2(18., 83.);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    d.paint(vec![Event::PointerMoved(start)]);
    d.paint(vec![button(start, true)]);
    d.paint(vec![Event::PointerMoved(top)]);
    for _ in 0..15 {
        d.paint(vec![]);
    }
    let offset = d.app.panes[&1].terminal.history_position().0;
    assert!(offset > 1);
    let anchor = d.app.panes[&1]
        .terminal
        .copy_text()
        .lines()
        .last()
        .unwrap()
        .to_string();
    d.paint(vec![
        Event::PointerMoved(egui::pos2(20., 155.)),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0., 2.),
            modifiers: Modifiers::NONE,
        },
    ]);
    assert_eq!(d.app.panes[&1].terminal.history_position().0, offset + 12);
    d.paint(vec![Event::PointerMoved(top)]);
    d.paint(vec![button(top, false)]);
    let stopped = d.app.panes[&1].terminal.history_position().0;
    d.settle();
    assert_eq!(d.app.panes[&1].terminal.history_position().0, stopped);
    assert_eq!(d.app.panes[&2].terminal.history_position().0, 0);
    let copy = d.app.panes[&1].terminal.copy_text();
    assert!(copy.ends_with(&anchor));
    assert!(copy.lines().count() > d.app.panes[&1].rows as usize);
    assert!(d.visible("Back to live"));
    d.click("Back to live", 0);
    assert_eq!(d.app.panes[&1].terminal.history_position().0, 0);
}

#[test]
fn scrolling_from_a_background_pane_local_control_restores_its_focus() {
    let mut d = Desktop::with_app(Mars::demo_hosts());
    d.key(Key::Enter, Modifiers::NONE);
    let first = d.app.active;
    d.click("Split right", 0);
    d.settle();
    d.click("fra-01", 0);
    d.settle();
    let second = d.app.active;
    assert_ne!(first, second);
    d.app
        .panes
        .get_mut(&first)
        .unwrap()
        .terminal
        .feed(&b"test\r\n".repeat(150));
    d.paint(vec![]);
    d.click("Scrollback", 0);
    d.settle();
    d.assert_terminal_focus(first);
    assert!(d.app.panes[&first].terminal.history_position().0 > 0);
    d.key(Key::Escape, Modifiers::NONE);
    assert_eq!(d.app.panes[&first].terminal.history_position().0, 0);
    assert_eq!(d.app.panes[&second].terminal.history_position().0, 0);
}
