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
        let ctx = Context::default();
        layout::apply_theme(&ctx);
        // Keep tests independent of the developer's profile file.
        let mut d = Self {
            ctx,
            frame: eframe::Frame::_new_kittest(),
            app: Mars {
                panes: BTreeMap::from([(1, Pane::new())]),
                layout: Layout::new(1),
                active: 1,
                next: 2,
                profiles: vec![],
                sidebar: true,
                show_help: false,
                notice: None,
            },
            size: vec2(1400., 800.),
            labels: vec![],
        };
        d.paint(vec![]);
        d.paint(vec![]);
        d
    }

    fn paint(&mut self, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            modifiers: events
                .iter()
                .find_map(|e| match e {
                    Event::Key { modifiers, .. } => Some(*modifiers),
                    _ => None,
                })
                .unwrap_or_default(),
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
    }

    fn click(&mut self, label: &str, index: usize) {
        self.paint(vec![]);
        let mut points = self
            .labels
            .iter()
            .filter(|(s, _)| s == label)
            .map(|(_, p)| *p)
            .collect::<Vec<_>>();
        points.sort_by(|a, b| a.x.total_cmp(&b.x));
        let pos = *points
            .get(index)
            .unwrap_or_else(|| panic!("missing visible control {label} #{index}"));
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
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.app.panes[&1].terminal.copy_text().contains(text) {
            assert!(Instant::now() < deadline, "PTY output deadline exceeded");
            std::thread::sleep(Duration::from_millis(10));
            self.paint(vec![]);
        }
    }
}

#[test]
fn split_and_reconnect_are_clickable_and_independent() {
    let mut d = Desktop::new();
    d.click("Split right", 0);
    assert_eq!(d.app.panes.len(), 2);
    d.click("Reconnect", 1);
    assert!(d.app.panes[&2].reconnect.enabled());
    assert!(!d.app.panes[&1].reconnect.enabled());
    d.click("Reconnect", 1);
    assert!(!d.app.panes[&2].reconnect.enabled());
    d.click("Split below", 0);
    assert_eq!(d.app.panes.len(), 3);
    d.size = vec2(920., 560.);
    d.paint(vec![]);
    d.key(
        Key::W,
        Modifiers::CTRL | Modifiers::SHIFT | Modifiers::COMMAND,
    );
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
    d.key(
        Key::Space,
        Modifiers::CTRL | Modifiers::SHIFT | Modifiers::COMMAND,
    );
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
    d.key(
        Key::Space,
        Modifiers::CTRL | Modifiers::SHIFT | Modifiers::COMMAND,
    );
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
    // Keyboard splitting can leave focus on the old text field for one frame.
    d.key(
        Key::E,
        Modifiers::CTRL | Modifiers::SHIFT | Modifiers::COMMAND,
    );
    assert_eq!(d.app.active, 2);
    d.key(Key::Enter, Modifiers::NONE);
    assert!(d.app.panes[&1].drafting);
    assert_eq!(d.app.panes[&1].draft.text, command);
    assert!(!d.app.panes[&1].terminal.copy_text().contains("only-paneA"));
    d.click("01  Local demo", 0);
    assert_eq!(d.app.active, 1);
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
