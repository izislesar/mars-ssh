//! Per-pane terminal core. Only PTY output reaches the grid and clipboard.

use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    time::Instant,
};

use alacritty_terminal::{
    Term,
    event::{Event as TermEvent, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Point, Side},
    selection::{Selection, SelectionType},
    term::viewport_to_point,
    term::{
        Config, Osc52, TermMode,
        cell::{Flags, LineLength},
        color::Colors,
        point_to_viewport,
    },
    vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb},
};
use eframe::egui::{self, Color32, Event, Key, Modifiers, Rect, Ui, vec2};

const CELL_W: f32 = 9.;
const CELL_H: f32 = 19.;
const HISTORY: usize = 5000;
const MINT: Color32 = Color32::from_rgb(0xEF, 0xB4, 0x8C);

struct Size(usize, usize);

impl Size {
    fn new(cols: u16, rows: u16) -> Self {
        Self(cols.clamp(2, 1024) as usize, rows.clamp(1, 512) as usize)
    }
}

impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.0
    }
    fn screen_lines(&self) -> usize {
        self.1
    }
    fn total_lines(&self) -> usize {
        self.1
    }
}

/// The remote end may query the terminal, but cannot control our clipboard,
/// launch a URL, or overwrite the pane's trusted connection identity.
struct Replies(SyncSender<TermEvent>);

impl EventListener for Replies {
    fn send_event(&self, event: TermEvent) {
        if matches!(
            event,
            TermEvent::PtyWrite(_)
                | TermEvent::ColorRequest(..)
                | TermEvent::TextAreaSizeRequest(_)
        ) {
            // Bound the queue and never block the UI if a peer floods requests.
            let _ = self.0.try_send(event);
        }
    }
}

pub struct Terminal {
    term: Term<Replies>,
    parser: Processor,
    replies: Receiver<TermEvent>,
    alt_text: bool,
}

impl Terminal {
    pub fn new(cols: u16, rows: u16) -> Self {
        let config = Config {
            osc52: Osc52::Disabled,
            kitty_keyboard: false,
            scrolling_history: HISTORY,
            ..Config::default()
        };
        let (tx, rx) = mpsc::sync_channel(256);
        Self {
            term: Term::new(config, &Size::new(cols, rows), Replies(tx)),
            parser: Processor::new(),
            replies: rx,
            alt_text: false,
        }
    }

    pub fn dimensions(rect: Rect) -> (u16, u16) {
        let size = Size::new(
            (rect.width() / CELL_W) as u16,
            (rect.height() / CELL_H) as u16,
        );
        (size.0 as u16, size.1 as u16)
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.term.resize(Size::new(cols, rows));
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.tick();
        self.parser.advance(&mut self.term, bytes);
    }

    /// DEC synchronized updates may be cut short by an interrupted application.
    pub fn tick(&mut self) {
        if self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|t| t <= Instant::now())
        {
            self.parser.stop_sync(&mut self.term);
        }
    }

    pub fn drain_responses(&mut self) -> Vec<Vec<u8>> {
        self.tick();
        self.replies
            .try_iter()
            .filter_map(|event| {
                let text = match event {
                    TermEvent::PtyWrite(s) => s,
                    TermEvent::ColorRequest(i, format) => {
                        let [r, g, b, _] = palette(self.term.colors(), i).to_array();
                        format(Rgb { r, g, b })
                    }
                    TermEvent::TextAreaSizeRequest(format) => format(WindowSize {
                        num_cols: self.term.columns() as u16,
                        num_lines: self.term.screen_lines() as u16,
                        cell_width: CELL_W as u16,
                        cell_height: CELL_H as u16,
                    }),
                    _ => return None,
                };
                Some(text.into_bytes())
            })
            .collect()
    }

    /// Zero-based row/column in the live grid, independent of scroll position.
    pub fn cursor(&self) -> (usize, usize) {
        let point = self.term.grid().cursor.point;
        (point.line.0.max(0) as usize, point.column.0)
    }

    pub fn is_live(&self) -> bool {
        let modes = *self.term.mode();
        let grid = self.term.grid();
        grid.display_offset() == 0
            && !grid.cursor.input_needs_wrap
            && !grid.cursor.template.flags.contains(Flags::HIDDEN)
            && modes.contains(TermMode::SHOW_CURSOR)
            && !modes.intersects(
                TermMode::ALT_SCREEN | TermMode::VI | TermMode::MOUSE_MODE | TermMode::INSERT,
            )
            && self.parser.sync_timeout().sync_timeout().is_none()
    }

    pub fn scroll(&mut self, lines: i32) {
        let n = HISTORY as i32;
        self.term.scroll_display(Scroll::Delta(lines.clamp(-n, n)));
    }

    /// Local drag, inclusive in both directions. Never generate PTY input.
    pub fn select(&mut self, rect: Rect, start: egui::Pos2, end: egui::Pos2) {
        let grid = self.term.grid();
        let to_point = |pos: egui::Pos2| {
            let p = pos - rect.min;
            let col = ((p.x / CELL_W) as usize).min(grid.columns() - 1);
            let row = ((p.y / CELL_H) as usize).min(grid.screen_lines() - 1);
            let mut pt = viewport_to_point(grid.display_offset(), Point::new(row, Column(col)));
            if col > 0 && grid[pt].flags.contains(Flags::WIDE_CHAR_SPACER) {
                pt.column -= 1;
            }
            pt
        };
        let (a, b) = (to_point(start), to_point(end));
        let mut selection = Selection::new(SelectionType::Simple, a.min(b), Side::Left);
        selection.update(a.max(b), Side::Right);
        self.term.selection = Some(selection);
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    /// Copy only visible, confirmed cells. Skip soft line breaks, padding,
    /// hidden text and the second half of a wide glyph.
    pub fn copy_text(&self) -> String {
        let mut out = String::new();
        let mut line = String::new();
        let grid = self.term.grid();
        let selected = self
            .term
            .selection
            .as_ref()
            .and_then(|sel| sel.to_range(&self.term));
        for entry in grid.display_iter() {
            if selected.is_some_and(|s| !s.contains(entry.point)) {
                continue;
            }
            let flags = entry.flags;
            if !flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                if flags.contains(Flags::HIDDEN) {
                    line.push(' ');
                } else {
                    line.push(entry.c);
                    line.extend(entry.zerowidth().unwrap_or(&[]));
                }
            }
            if entry.point.column == grid.last_column() {
                if flags.contains(Flags::WRAPLINE) {
                    out.push_str(&line);
                } else {
                    out.push_str(line.trim_end_matches(' '));
                    out.push('\n');
                }
                line.clear();
            }
        }
        // A partial final row may end inside the text. In that case even
        // spaces at the selection boundary are content, not grid padding.
        if selected.is_some_and(|s| s.end.column < grid[s.end.line].line_length()) {
            out.push_str(&line);
        } else {
            out.push_str(line.trim_end_matches(' '));
        }
        out.truncate(out.trim_end_matches('\n').len());
        out
    }

    /// Call only from the focused pane, so the compositor's IME candidate
    /// window is placed at the correct cursor, not the last painted pane.
    pub fn focus_input(&self, ui: &Ui, rect: Rect) {
        let (row, col) = self.cursor();
        let cursor_rect = cell_rect(rect, row, col, 1);
        ui.output_mut(|o| o.ime = Some(egui::output::IMEOutput { rect, cursor_rect }));
    }

    /// Encode an explicitly requested paste, never an unqualified event.
    pub fn paste(&mut self, text: &str) -> Option<Vec<u8>> {
        self.alt_text = false;
        let bracketed = self.term.mode().contains(TermMode::BRACKETED_PASTE);
        if text.is_empty()
            || text
                .chars()
                .any(|c| c.is_control() && !(bracketed && matches!(c, '\n' | '\r' | '\t')))
        {
            return None;
        }
        let bytes = if bracketed {
            format!("\x1b[200~{text}\x1b[201~").into_bytes()
        } else {
            text.as_bytes().to_vec()
        };
        self.resume_input();
        Some(bytes)
    }

    pub fn on_input(&mut self, evt: &Event) -> Option<Vec<u8>> {
        let mode = *self.term.mode();
        let alt_text = std::mem::take(&mut self.alt_text);
        let bytes = match evt {
            Event::Text(s) | Event::Ime(egui::ImeEvent::Commit(s)) => {
                if s.is_empty() || s.chars().any(char::is_control) {
                    return None;
                }
                let mut bytes = s.as_bytes().to_vec();
                if alt_text {
                    bytes.insert(0, 0x1b);
                }
                bytes
            }
            // Bare clipboard events have no keydown modifiers. Only an
            // adjacent Ctrl+Shift+V/Paste pair may call paste() in the GUI.
            Event::Key {
                key: Key::C | Key::V | Key::X,
                modifiers,
                ..
            } if modifiers.ctrl && modifiers.shift => return None,
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                let output = key_bytes(*key, *modifiers, mode);
                // The logical text follows a printable key in egui-winit.
                self.alt_text = output.is_none() && modifiers.alt && !modifiers.ctrl;
                output?
            }
            Event::WindowFocused(focused) if mode.contains(TermMode::FOCUS_IN_OUT) => {
                return Some(if *focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec());
            }
            _ => return None,
        };
        self.resume_input();
        Some(bytes)
    }

    fn resume_input(&mut self) {
        self.clear_selection();
        if self.term.grid().display_offset() != 0 {
            self.term.scroll_display(Scroll::Bottom);
        }
    }

    pub fn paint(&self, ui: &Ui, rect: Rect) {
        if let Some(deadline) = self.parser.sync_timeout().sync_timeout() {
            ui.ctx()
                .request_repaint_after(deadline.saturating_duration_since(Instant::now()));
        }
        let view = self.term.renderable_content();
        let colors = view.colors;
        let painter = ui.painter_at(rect);
        let background = palette(colors, NamedColor::Background as usize);
        painter.rect_filled(rect, 0., background);
        let cursor = view.cursor;
        let cursor_color = palette(colors, NamedColor::Cursor as usize);
        for entry in view.display_iter {
            let Some(point) = point_to_viewport(view.display_offset, entry.point) else {
                continue;
            };
            let (row, col) = (point.line, point.column.0);
            let flags = entry.flags;
            if flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let width = if flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            let area = cell_rect(rect, row, col, width);
            let mut fg = resolve(colors, entry.fg);
            let mut bg = resolve(colors, entry.bg);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::DIM) {
                fg = fg.lerp_to_gamma(bg, 0.42);
            }
            if view.selection.is_some_and(|s| s.contains(entry.point)) {
                bg = Color32::from_rgb(0x50, 0x3E, 0x30);
                fg = Color32::WHITE;
            }
            let shape = if view.display_offset == 0
                && entry.point.line == cursor.point.line
                && col == cursor.point.column.0
            {
                cursor.shape
            } else {
                CursorShape::Hidden
            };
            if shape == CursorShape::Block {
                fg = bg;
                bg = cursor_color;
            }
            if bg != background {
                painter.rect_filled(area, 0., bg);
            }
            if !flags.intersects(Flags::HIDDEN | Flags::LEADING_WIDE_CHAR_SPACER) {
                if (entry.c != ' ' || entry.zerowidth().is_some()) && !entry.c.is_control() {
                    let mut text = entry.c.to_string();
                    text.extend(entry.zerowidth().unwrap_or(&[]));
                    let galley = if flags.contains(Flags::ITALIC) {
                        let mut job = egui::text::LayoutJob::simple_singleline(
                            text,
                            egui::FontId::monospace(15.),
                            fg,
                        );
                        job.sections[0].format.italics = true;
                        painter.layout_job(job)
                    } else {
                        painter.layout_no_wrap(text, egui::FontId::monospace(15.), fg)
                    };
                    let pos = area.center() - galley.size() * 0.5;
                    if flags.contains(Flags::BOLD) {
                        painter.galley(pos + vec2(0.65, 0.), galley.clone(), fg);
                    }
                    painter.galley(pos, galley, fg);
                }
                if flags.intersects(Flags::ALL_UNDERLINES) {
                    let color = entry
                        .underline_color()
                        .map(|c| resolve(colors, c))
                        .unwrap_or(fg);
                    painter.hline(area.x_range(), area.bottom() - 1., (1., color));
                }
                if flags.contains(Flags::STRIKEOUT) {
                    painter.hline(area.x_range(), area.center().y, (1., fg));
                }
            }
            match shape {
                CursorShape::Beam => {
                    painter.vline(area.left() + 1., area.y_range(), (2., cursor_color));
                }
                CursorShape::Underline => {
                    painter.hline(area.x_range(), area.bottom() - 1., (2., cursor_color));
                }
                CursorShape::HollowBlock => {
                    painter.rect_stroke(area, 0., (1., cursor_color), egui::StrokeKind::Inside);
                }
                _ => {}
            }
        }
    }
}

fn key_bytes(key: Key, mods: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let modifier = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
    let symbol = match key {
        Key::ArrowUp => 'A',
        Key::ArrowDown => 'B',
        Key::ArrowRight => 'C',
        Key::ArrowLeft => 'D',
        Key::Home => 'H',
        Key::End => 'F',
        Key::F1 => 'P',
        Key::F2 => 'Q',
        Key::F3 => 'R',
        Key::F4 => 'S',
        _ => '\0',
    };
    if symbol != '\0' {
        return Some(
            if modifier > 1 {
                format!("\x1b[1;{modifier}{symbol}")
            } else if mode.contains(TermMode::APP_CURSOR) || matches!(symbol, 'P'..='S') {
                format!("\x1bO{symbol}")
            } else {
                format!("\x1b[{symbol}")
            }
            .into_bytes(),
        );
    }
    let code = match key {
        Key::Insert => 2,
        Key::Delete => 3,
        Key::PageUp => 5,
        Key::PageDown => 6,
        Key::F5 => 15,
        Key::F6 => 17,
        Key::F7 => 18,
        Key::F8 => 19,
        Key::F9 => 20,
        Key::F10 => 21,
        Key::F11 => 23,
        Key::F12 => 24,
        _ => 0,
    };
    if code != 0 {
        return Some(
            if modifier == 1 {
                format!("\x1b[{code}~")
            } else {
                format!("\x1b[{code};{modifier}~")
            }
            .into_bytes(),
        );
    }
    let mut bytes = match key {
        Key::Escape => vec![27],
        Key::Backspace => vec![if mods.ctrl { 8 } else { 127 }],
        Key::Enter if mode.contains(TermMode::LINE_FEED_NEW_LINE) => b"\r\n".to_vec(),
        Key::Enter => vec![13],
        Key::Tab if mods.shift => b"\x1b[Z".to_vec(),
        Key::Tab => vec![9],
        _ if mods.ctrl => {
            let code = match key {
                Key::Space | Key::Num2 => 0,
                Key::OpenBracket | Key::Num3 => 27,
                Key::Backslash | Key::Num4 => 28,
                Key::CloseBracket | Key::Num5 => 29,
                Key::Num6 => 30,
                Key::Minus | Key::Slash | Key::Num7 => 31,
                Key::Questionmark | Key::Num8 => 127,
                _ => match key.name().as_bytes() {
                    [c @ b'A'..=b'Z'] => c - b'A' + 1,
                    _ => return None,
                },
            };
            vec![code]
        }
        // Printable input must come from Text/IME exactly once.
        _ => return None,
    };
    if mods.alt {
        bytes.insert(0, 27);
    }
    Some(bytes)
}

fn cell_rect(rect: Rect, row: usize, col: usize, width: usize) -> Rect {
    Rect::from_min_size(
        rect.min + vec2(CELL_W * col as f32, CELL_H * row as f32),
        vec2(CELL_W * width as f32, CELL_H),
    )
}

fn palette(colors: &Colors, i: usize) -> Color32 {
    const ANSI: [[u8; 3]; 16] = [
        [20, 25, 33],
        [240, 116, 132],
        [126, 214, 155],
        [239, 195, 118],
        [109, 167, 248],
        [197, 148, 235],
        [103, 202, 215],
        [191, 202, 216],
        [101, 116, 134],
        [255, 144, 157],
        [156, 232, 185],
        [255, 218, 148],
        [145, 193, 255],
        [220, 175, 255],
        [146, 230, 240],
        [247, 248, 255],
    ];
    if i < alacritty_terminal::term::color::COUNT
        && let Some(rgb) = colors[i]
    {
        return Color32::from_rgb(rgb.r, rgb.g, rgb.b);
    }
    match i {
        0..=15 => {
            let [r, g, b] = ANSI[i];
            Color32::from_rgb(r, g, b)
        }
        16..=231 => {
            let shade = |v: usize| [0, 95, 135, 175, 215, 255][v % 6];
            let n = i - 16;
            Color32::from_rgb(shade(n / 36), shade(n / 6), shade(n))
        }
        232..=255 => Color32::from_gray(8 + (i - 232) as u8 * 10),
        257 => Color32::from_rgb(0x17, 0x17, 0x16),
        258 => MINT,
        259..=266 => palette(colors, i - 259).gamma_multiply_u8(170),
        267 => Color32::WHITE,
        268 => palette(colors, 256).gamma_multiply_u8(170),
        _ => Color32::from_rgb(0xF3, 0xED, 0xE3),
    }
}

fn resolve(colors: &Colors, color: Color) -> Color32 {
    match color {
        Color::Spec(rgb) => Color32::from_rgb(rgb.r, rgb.g, rgb.b),
        Color::Named(i) => palette(colors, i as usize),
        Color::Indexed(i) => palette(colors, i as usize),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers};

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn split_utf8_wide_marks_and_control_sequences_survive_every_boundary() {
        let data = "aЖ界e\u{301}\x1b[2;3HZ".as_bytes();
        for n in 0..=data.len() {
            let mut t = Terminal::new(12, 3);
            t.feed(&data[..n]);
            t.feed(&data[n..]);
            assert_eq!(t.cursor(), (1, 3));
            assert_eq!(t.copy_text(), "aЖ界e\u{301}\n  Z");
            t.feed(b"\x1b[1;6H!");
            assert!(t.copy_text().starts_with("aЖ界e\u{301}!"));
        }
    }

    #[test]
    fn vim_alternate_screen_and_cursor_flags_do_not_change_scrollback() {
        let mut t = Terminal::new(16, 2);
        t.feed(b"saved");
        assert!(t.is_live());
        t.feed(b"\x1b[?1049h\x1b[Hvim");
        assert!(!t.is_live());
        assert_eq!(t.copy_text(), "vim");
        t.feed(b"\x1b[?1049l");
        assert_eq!(t.copy_text(), "saved");
        assert_eq!(t.cursor(), (0, 5));
        t.feed(b"\x1b[?25l");
        assert!(!t.is_live());
        t.feed(b"\x1b[?25h\r\ntwo\r\nthree");
        t.scroll(1);
        assert!(!t.is_live());
        assert_eq!(t.copy_text(), "saved\ntwo");
        t.on_input(&Event::Text("x".into()));
        assert!(t.is_live());
        assert_eq!(t.copy_text(), "two\nthree");
    }

    #[test]
    fn remote_queries_receive_only_protocol_responses() {
        let mut t = Terminal::new(80, 24);
        t.feed(b"ab\x1b]52;c;SGk=\x07\x1b]52;c;?\x07\x1b]0;title\x07\x1b[6n");
        assert_eq!(t.copy_text(), "ab");
        assert_eq!(t.drain_responses(), vec![b"\x1b[1;3R".to_vec()]);
        assert!(t.drain_responses().is_empty());
        t.resize(96, 30);
        t.feed(b"\x1b[18t");
        assert_eq!(t.drain_responses(), vec![b"\x1b[8;30;96t".to_vec()]);
    }

    #[test]
    fn keys_respect_application_mode_and_egui_clipboard_shortcuts() {
        let mut t = Terminal::new(80, 24);
        assert_eq!(
            t.on_input(&key(Key::ArrowUp, Modifiers::NONE)),
            Some(b"\x1b[A".to_vec())
        );
        t.feed(b"\x1b[?1h");
        assert_eq!(
            t.on_input(&key(Key::ArrowUp, Modifiers::NONE)),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            t.on_input(&key(Key::ArrowLeft, Modifiers::CTRL)),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(
            t.on_input(&key(Key::F5, Modifiers::NONE)),
            Some(b"\x1b[15~".to_vec())
        );
        assert_eq!(
            t.on_input(&key(Key::Backspace, Modifiers::NONE)),
            Some(vec![127])
        );
        assert_eq!(t.on_input(&key(Key::C, Modifiers::CTRL)), Some(vec![3]));
        assert_eq!(t.on_input(&key(Key::X, Modifiers::CTRL)), Some(vec![24]));
        assert_eq!(t.on_input(&key(Key::V, Modifiers::CTRL)), Some(vec![22]));
        assert_eq!(t.on_input(&key(Key::B, Modifiers::CTRL)), Some(vec![2]));
        assert_eq!(t.on_input(&key(Key::A, Modifiers::NONE)), None);
        assert_eq!(
            t.on_input(&Event::Text("я".into())),
            Some("я".as_bytes().to_vec())
        );
        assert_eq!(
            t.on_input(&Event::Ime(egui::ImeEvent::Commit("界".into()))),
            Some("界".as_bytes().to_vec())
        );
        assert_eq!(t.copy_text(), "");
    }

    #[test]
    fn ambiguous_clipboard_events_and_shifted_keys_never_become_pty_bytes() {
        let mut t = Terminal::new(80, 24);
        for event in [
            Event::Copy,
            Event::Cut,
            Event::Paste("secret".into()),
            key(Key::C, Modifiers::CTRL | Modifiers::SHIFT),
            key(Key::V, Modifiers::CTRL | Modifiers::SHIFT),
            key(Key::X, Modifiers::CTRL | Modifiers::SHIFT),
        ] {
            assert_eq!(t.on_input(&event), None);
        }
    }

    #[test]
    fn paste_is_not_a_way_to_inject_remote_control_sequences() {
        let mut t = Terminal::new(80, 24);
        assert_eq!(t.paste("cmd\n"), None);
        assert_eq!(t.paste("foo"), Some(b"foo".to_vec()));
        t.feed(b"\x1b[?2004h");
        assert_eq!(t.paste("a\nb"), Some(b"\x1b[200~a\nb\x1b[201~".to_vec()));
        for s in ["a\x1b[201~", "\u{9b}201~", "a\x03", "\0"] {
            assert_eq!(t.paste(s), None);
            assert_eq!(t.on_input(&Event::Text(s.into())), None);
        }
    }

    #[test]
    fn selection_preserves_spaces_before_content_but_not_grid_padding() {
        let mut t = Terminal::new(12, 2);
        t.feed(b"abc   def\r\nxy");
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(108., 38.));
        let at = |r, c| cell_rect(rect, r, c, 1).center();

        t.select(rect, at(0, 0), at(0, 5));
        assert_eq!(t.copy_text().as_bytes(), b"abc   ");
        t.select(rect, at(0, 5), at(0, 3));
        assert_eq!(t.copy_text(), "   ");
        t.select(rect, at(0, 6), at(1, 8));
        assert_eq!(t.copy_text(), "def\nxy");
        t.clear_selection();
        assert_eq!(t.copy_text(), "abc   def\nxy");
    }

    #[test]
    fn selection_preserves_spaces_across_soft_wraps() {
        let mut t = Terminal::new(6, 2);
        t.feed(b"abc   def");
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(54., 38.));
        let at = |r, c| cell_rect(rect, r, c, 1).center();

        t.select(rect, at(0, 0), at(0, 4));
        assert_eq!(t.copy_text(), "abc  ");
        t.select(rect, at(0, 0), at(1, 1));
        assert_eq!(t.copy_text(), "abc   de");
        t.clear_selection();
        assert_eq!(t.copy_text(), "abc   def");
    }

    #[test]
    fn drag_selection_handles_scrollback_wide_glyphs_and_hidden_text() {
        let mut t = Terminal::new(14, 2);
        t.feed("a界bc\r\nhello\r\nlast".as_bytes());
        t.scroll(1);
        let rect = Rect::from_min_size(egui::pos2(30., 25.), vec2(126., 38.));
        let at = |r, c| cell_rect(rect, r, c, 1).center();
        t.select(rect, at(1, 1), at(0, 2));
        assert_eq!(t.copy_text(), "界bc\nhe");
        t.select(rect, at(0, 2), at(0, 2));
        assert_eq!(t.copy_text(), "界");
        t.clear_selection();
        assert_eq!(t.copy_text(), "a界bc\nhello");
        t.on_input(&Event::Text("x".into()));
        t.feed(b"\r\x1b[2K\x1b[8msecret\x1b[0m!");
        t.select(rect, at(1, 0), at(1, 6));
        assert_eq!(t.copy_text(), "      !");
        assert!(t.drain_responses().is_empty());
    }

    #[test]
    fn rendering_tiny_panes_never_modifies_the_grid() {
        let mut t = Terminal::new(30, 2);
        assert_eq!(Terminal::dimensions(egui::Rect::ZERO), (2, 1));
        t.feed(b"\x1b[38;2;1;2;3m$ ");
        let ctx = egui::Context::default();
        let frame = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                t.paint(ui, Rect::from_min_size(ui.max_rect().min, vec2(5., 8.)));
            });
        });
        assert!(!frame.shapes.is_empty());
        assert_eq!(t.copy_text(), "$");
        assert_eq!(t.cursor(), (0, 2));
    }
}
