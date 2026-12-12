//! Workspace-only command leader. The owner supplies the focus policy and
//! calls this before any form, shortcut handler or PTY sees the frame.
use eframe::egui::{Event, Key};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    AddHost,
    FindHost,
    EditHost,
    NewGroup,
    SplitRight,
    SplitBelow,
    Draft,
}

impl Command {
    pub const ALL: [(Key, Self); 7] = [
        (Key::A, Self::AddHost),
        (Key::F, Self::FindHost),
        (Key::E, Self::EditHost),
        (Key::G, Self::NewGroup),
        (Key::R, Self::SplitRight),
        (Key::B, Self::SplitBelow),
        (Key::D, Self::Draft),
    ];
}

impl Command {
    fn from_key(key: Key) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find_map(|(k, command)| (k == key).then_some(command))
    }
}

#[derive(Default)]
pub struct Commands {
    armed: bool,
    // The leader and its action key can be held simultaneously. Swallow their
    // releases and auto-repeat even if the command has just focused a field.
    held: Vec<Key>,
}

impl Commands {
    pub fn arm(&mut self) {
        self.armed = true;
    }

    pub fn active(&self) -> bool {
        self.armed
    }

    pub fn cancel(&mut self) {
        self.armed = false;
    }

    /// Retain the order of every unrelated event. Only fresh, unmodified presses
    /// in workspace scope can start a sequence or select a command.
    pub fn input(&mut self, events: &mut Vec<Event>, allowed: bool) -> Option<Command> {
        self.input_with_editor_text(events, allowed, None)
    }

    /// The new editor's first egui pass only measures its sheet. Hand committed
    /// keystrokes after the shortcut in that same batch to its first field.
    pub fn input_with_editor_text(
        &mut self,
        events: &mut Vec<Event>,
        allowed: bool,
        mut initial_text: Option<&mut String>,
    ) -> Option<Command> {
        if !allowed {
            self.cancel();
        }
        let mut workspace = allowed;
        let mut command = None;
        let mut paired_text = None;
        events.retain(|event| {
            // egui-winit emits Key followed immediately by its printable Text.
            // Never drop a later keystroke, paste or IME commit by searching ahead.
            if let Some(key) = paired_text.take()
                && let Event::Text(text) = event
            {
                return !match key {
                    Key::Space => text == " ",
                    _ => text.chars().count() == 1,
                };
            }
            if workspace
                && matches!(
                    command,
                    Some(Command::AddHost | Command::NewGroup | Command::EditHost)
                )
                && let Some(field) = initial_text.as_deref_mut()
                && let Event::Text(text) = event
                && !text.chars().any(char::is_control)
            {
                field.push_str(text);
                return false;
            }
            if matches!(event, Event::WindowFocused(false)) {
                self.cancel();
                self.held.clear();
                workspace = false;
                return true;
            }
            let Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                modifiers,
            } = event
            else {
                return true;
            };
            let code = physical_key.unwrap_or(*key);
            if let Some(i) = self.held.iter().position(|k| *k == code) {
                if *repeat && *pressed {
                    paired_text = Some(*key);
                    return false;
                }
                self.held.swap_remove(i);
                if !pressed {
                    return false;
                }
            }
            if !workspace || !pressed || *repeat || command.is_some() {
                return true;
            }
            if modifiers.any() {
                self.cancel();
                return true;
            }
            if self.armed {
                self.cancel();
                // Prefer the logical key on alternate Latin layouts. On a
                // non-Latin layout egui can fall back to the physical key.
                if *key != Key::Escape {
                    command = Command::from_key(*key).or_else(|| Command::from_key(code));
                }
            } else if *key == Key::Space {
                self.armed = true;
            } else {
                return true;
            }
            self.held.push(code);
            if *key != Key::Escape {
                paired_text = Some(*key);
            }
            false
        });
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Modifiers;

    fn event(
        key: Key,
        physical_key: Option<Key>,
        pressed: bool,
        repeat: bool,
        modifiers: Modifiers,
    ) -> Event {
        Event::Key {
            key,
            physical_key,
            pressed,
            repeat,
            modifiers,
        }
    }
    fn down(key: Key) -> Event {
        event(key, Some(key), true, false, Modifiers::NONE)
    }
    fn up(key: Key) -> Event {
        event(key, Some(key), false, false, Modifiers::NONE)
    }
    fn repeat(key: Key) -> Event {
        event(key, Some(key), true, true, Modifiers::NONE)
    }
    fn text(s: &str) -> Event {
        Event::Text(s.to_owned())
    }
    fn arm(c: &mut Commands) {
        let mut frame = vec![down(Key::Space), text(" "), up(Key::Space)];
        assert_eq!(c.input(&mut frame, true), None);
        assert!(frame.is_empty() && c.active());
    }

    #[test]
    fn every_hud_key_consumes_down_text_and_up_across_frames() {
        for (k, action) in Command::ALL {
            let mut c = Commands::default();
            arm(&mut c);
            let mut frame = vec![down(k), text(&k.name().to_ascii_lowercase())];
            assert_eq!(c.input(&mut frame, true), Some(action));
            assert!(frame.is_empty() && !c.active());
            // Focus has moved into a field. Held-key repeats must not type in it.
            let mut tail = vec![repeat(k), text("ф"), up(k), down(k), text("ф")];
            assert_eq!(c.input(&mut tail, false), None);
            assert_eq!(tail, vec![down(k), text("ф")]);
        }
    }

    #[test]
    fn never_intercepts_terminal_form_or_modified_space() {
        let mut c = Commands::default();
        for modifiers in [
            Modifiers::NONE,
            Modifiers::SHIFT,
            Modifiers::CTRL | Modifiers::SHIFT,
            Modifiers::ALT,
        ] {
            let mut frame = vec![
                event(Key::Space, None, true, false, modifiers),
                text(" "),
                up(Key::Space),
                down(Key::A),
                text("a"),
                up(Key::A),
            ];
            let original = frame.clone();
            assert_eq!(c.input(&mut frame, modifiers.any()), None);
            assert!(!c.active());
            assert_eq!(frame, original);
        }
        arm(&mut c);
        let mut frame = vec![down(Key::E), text("e"), up(Key::E)];
        let untouched = frame.clone();
        assert_eq!(c.input(&mut frame, false), None);
        assert!(!c.active());
        assert_eq!(frame, untouched);
    }

    #[test]
    fn same_frame_russian_layout_leaves_subsequent_input_intact() {
        let mut c = Commands::default();
        let other = Event::Paste("do not eat my text".into());
        let mut frame = vec![
            down(Key::Space),
            text(" "),
            up(Key::Space),
            event(Key::X, Some(Key::F), true, false, Modifiers::NONE),
            text("а"),
            event(Key::X, Some(Key::F), false, false, Modifiers::NONE),
            down(Key::K),
            text("л"),
            other.clone(),
        ];
        assert_eq!(c.input(&mut frame, true), Some(Command::FindHost));
        assert_eq!(frame, vec![down(Key::K), text("л"), other]);
    }

    #[test]
    fn held_space_does_not_toggle_or_leak_even_when_command_key_overlaps() {
        let mut c = Commands::default();
        let mut frame = vec![down(Key::Space), text(" "), repeat(Key::Space), text(" ")];
        assert_eq!(c.input(&mut frame, true), None);
        assert!(frame.is_empty() && c.active());
        let mut keys = vec![
            down(Key::D),
            text("d"),
            repeat(Key::D),
            text("d"),
            up(Key::Space),
            up(Key::D),
        ];
        assert_eq!(c.input(&mut keys, true), Some(Command::Draft));
        assert!(keys.is_empty() && !c.active());
    }

    #[test]
    fn escape_unknown_key_and_focus_loss_cancel_the_hud() {
        let mut c = Commands::default();
        for key in [Key::Escape, Key::X] {
            arm(&mut c);
            let mut frame = vec![down(key), up(key)];
            assert_eq!(c.input(&mut frame, true), None);
            assert!(!c.active() && frame.is_empty());
        }
        arm(&mut c);
        let mut frame = vec![Event::WindowFocused(false), down(Key::A), text("a")];
        assert_eq!(c.input(&mut frame, true), None);
        assert!(!c.active());
        assert_eq!(frame.len(), 3);
        arm(&mut c);
        c.cancel();
        assert!(!c.active());
    }
}
