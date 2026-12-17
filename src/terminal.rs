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
const HISTORY: usize = 10_000;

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
    wheel_remainder: f32,
    edge: Option<(i32, f64, f32)>,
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
            edge: None,
            wheel_remainder: 0.,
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

    /// Positive offsets are measured above the live tail. Alacritty owns and
    /// advances this offset with incoming lines, independently in each pane.
    pub fn history_position(&self) -> (usize, usize) {
        let grid = self.term.grid();
        (grid.display_offset(), grid.history_size())
    }

    pub fn scroll(&mut self, lines: i32) {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let n = HISTORY as i32;
        self.term.scroll_display(Scroll::Delta(lines.clamp(-n, n)));
    }

    pub fn page(&mut self, up: bool) {
        let amount = self.term.screen_lines().saturating_sub(1).max(1) as i32;
        self.wheel_remainder = 0.;
        self.scroll(if up { amount } else { -amount });
    }

    pub fn go_live(&mut self) {
        self.wheel_remainder = 0.;
        self.term.scroll_display(Scroll::Bottom);
    }

    /// Use raw units exactly once: smooth_scroll_delta artificially spreads a
    /// single notch across frames, dropping trackpad fractions during rounding.
    pub fn wheel(&mut self, unit: egui::MouseWheelUnit, delta: f32, shift: bool) {
        if !self.can_select(shift)
            || self.term.mode().contains(TermMode::ALT_SCREEN)
            || !delta.is_finite()
            || delta == 0.
        {
            return;
        }
        let scale = match unit {
            egui::MouseWheelUnit::Point => 1. / 8.,
            egui::MouseWheelUnit::Line => 6.,
            egui::MouseWheelUnit::Page => self.term.screen_lines().saturating_sub(1).max(1) as f32,
        };
        if delta.signum() != self.wheel_remainder.signum() {
            self.wheel_remainder = 0.;
        }
        let lines = (delta * scale + self.wheel_remainder).clamp(-(HISTORY as f32), HISTORY as f32);
        self.wheel_remainder = lines.fract();
        if lines.abs() >= 1. {
            self.scroll(lines as i32);
        }
    }

    pub fn can_select(&self, shift: bool) -> bool {
        shift || !self.term.mode().intersects(TermMode::MOUSE_MODE)
    }

    fn grid_point(&self, rect: Rect, pos: egui::Pos2) -> Point {
        let grid = self.term.grid();
        let p = pos - rect.min;
        let col = ((p.x / CELL_W) as usize).min(grid.columns() - 1);
        let row = ((p.y / CELL_H) as usize).min(grid.screen_lines() - 1);
        let mut pt = viewport_to_point(grid.display_offset(), Point::new(row, Column(col)));
        if col > 0 && grid[pt].flags.contains(Flags::WIDE_CHAR_SPACER) {
            pt.column -= 1;
        }
        pt
    }

    /// Keep the *ordered press anchor* in Alacritty. Its selection rotates
    /// with the grid, unlike a screen coordinate or a cached line index.
    pub fn select(&mut self, rect: Rect, start: egui::Pos2, end: egui::Pos2) {
        self.term.selection = Some(Selection::new(
            SelectionType::Simple,
            self.grid_point(rect, start),
            Side::Left,
        ));
        self.extend_selection(rect, end);
    }

    pub fn extend_selection(&mut self, rect: Rect, end: egui::Pos2) {
        let point = self.grid_point(rect, end);
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, Side::Right);
            selection.include_all();
        }
    }

    pub fn stop_drag(&mut self) {
        self.edge = None;
    }

    /// Return true only while a stationary pointer needs a fresh frame.
    /// No background timer survives a release, focus loss or a history limit.
    pub fn edge_scroll(&mut self, rect: Rect, y: f32, now: f64) -> bool {
        let zone = 10_f32.min(rect.height() * 0.22);
        let top = rect.top() + zone - y;
        let bottom = y - rect.bottom() + zone;
        let (offset, total) = self.history_position();
        let sign = if top > 0. && offset < total {
            1
        } else if bottom > 0. && offset > 0 {
            -1
        } else {
            self.stop_drag();
            return false;
        };
        let speed = 12. + top.max(bottom).min(64.) * 1.25;
        let mut pending = 0.;
        if let Some((direction, at, fraction)) = self.edge
            && direction == sign
        {
            pending = fraction + (now - at).clamp(0., 0.08) as f32 * speed;
        }
        if pending >= 1. {
            self.scroll(sign * pending as i32);
        }
        self.edge = Some((sign, now, pending.fract()));
        true
    }

    pub fn clear_selection(&mut self) {
        self.stop_drag();
        self.term.selection = None;
    }

    /// A selection may span *more* than the viewport. Copy no unselected
    /// history; if the oldest selected line expired, never substitute new text.
    pub fn copy_text(&self) -> String {
        use alacritty_terminal::index::Line;
        let mut out = String::new();
        let mut line = String::new();
        let grid = self.term.grid();
        let (start, end) = if let Some(sel) = self.term.selection.as_ref() {
            let Some(range) = sel.to_range(&self.term) else {
                return out;
            };
            (range.start, range.end)
        } else {
            let first = -(grid.display_offset() as i32);
            (
                Point::new(Line(first), Column(0)),
                Point::new(
                    Line(first + grid.screen_lines() as i32 - 1),
                    grid.last_column(),
                ),
            )
        };
        for y in start.line.0..=end.line.0 {
            let row = Line(y);
            let first = if row == start.line { start.column.0 } else { 0 };
            let last = if row == end.line {
                end.column
            } else {
                grid.last_column()
            };
            for x in first..=last.0 {
                let entry = &grid[row][Column(x)];
                let flags = entry.flags;
                if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                if flags.contains(Flags::HIDDEN) {
                    line.push(' ');
                } else {
                    line.push(entry.c);
                    line.extend(entry.zerowidth().unwrap_or(&[]));
                }
            }
            if last == grid.last_column() && grid[row][last].flags.contains(Flags::WRAPLINE)
                || row == end.line && last < grid[row].line_length()
            {
                out.push_str(&line);
            } else {
                out.push_str(line.trim_end_matches(' '));
                if row != end.line {
                    out.push('\n');
                }
            }
            line.clear();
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
        if let Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = evt
            && !mode.contains(TermMode::ALT_SCREEN)
            && (*modifiers == Modifiers::SHIFT
                || (modifiers.is_none() && self.history_position().0 > 0))
        {
            match key {
                Key::PageUp | Key::PageDown => {
                    self.page(*key == Key::PageUp);
                    return None;
                }
                Key::Home => {
                    self.wheel_remainder = 0.;
                    self.term.scroll_display(Scroll::Top);
                    return None;
                }
                Key::End => {
                    self.go_live();
                    return None;
                }
                Key::Escape if modifiers.is_none() => {
                    self.go_live();
                    return None;
                }
                _ => {}
            }
        }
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
        self.wheel_remainder = 0.;
        if self.term.grid().display_offset() != 0 {
            self.go_live();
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
        // Layout repeated glyphs once per frame. Never cache terminal strings
        // across frames or share the cache between panes.
        let mut glyphs = std::collections::HashMap::new();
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
                bg = Color32::from_rgb(0x3F, 0x56, 0x38);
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
                    let italic = flags.contains(Flags::ITALIC);
                    let shape = || {
                        let mut text = entry.c.to_string();
                        text.extend(entry.zerowidth().unwrap_or(&[]));
                        let font = egui::FontId::monospace(15.);
                        if italic {
                            let mut job = egui::text::LayoutJob::simple_singleline(text, font, fg);
                            job.sections[0].format.italics = true;
                            painter.layout_job(job)
                        } else {
                            painter.layout_no_wrap(text, font, fg)
                        }
                    };
                    let galley = if entry.zerowidth().is_some() || glyphs.len() >= 1024 {
                        shape()
                    } else {
                        glyphs
                            .entry((entry.c, fg, italic))
                            .or_insert_with(shape)
                            .clone()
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
        [28, 33, 30],
        [240, 116, 132],
        [180, 218, 147],
        [239, 195, 118],
        [134, 181, 219],
        [197, 148, 235],
        [103, 202, 215],
        [220, 222, 209],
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
        257 => crate::layout::TERMINAL,
        258 => crate::layout::ACCENT,
        259..=266 => palette(colors, i - 259).gamma_multiply_u8(170),
        267 => Color32::WHITE,
        268 => palette(colors, 256).gamma_multiply_u8(170),
        _ => crate::layout::TEXT,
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
    fn history() -> Terminal {
        let mut t = Terminal::new(12, 4);
        for n in 0..60 {
            t.feed(format!("line {n:02}\r\n").as_bytes());
        }
        t
    }

    #[test]
    fn read_scrollback_locally_stays_pinned_and_resumes() {
        let mut t = history();
        assert_eq!(t.on_input(&key(Key::PageUp, Modifiers::SHIFT)), None);
        let pinned = t.copy_text();
        assert_eq!(t.history_position(), (3, 57));
        t.feed(b"next\r\nnext\r\n");
        assert_eq!(t.copy_text(), pinned);
        assert_eq!(t.history_position(), (5, 59));
        assert_eq!(t.on_input(&key(Key::Home, Modifiers::SHIFT)), None);
        assert!(t.copy_text().starts_with("line 00\n"));
        assert_eq!(t.on_input(&key(Key::End, Modifiers::NONE)), None);
        assert!(t.is_live());
        assert_eq!(
            t.on_input(&key(Key::Home, Modifiers::NONE)),
            Some(b"\x1b[H".to_vec())
        );
        t.scroll(8);
        assert_eq!(t.on_input(&key(Key::Escape, Modifiers::NONE)), None);
        assert!(t.is_live());
        t.scroll(7);
        assert_eq!(t.paste("ok").unwrap(), b"ok");
        assert!(t.is_live());
    }

    #[test]
    fn scrollback_fractional_motion_fast_notches_and_alternate_screen() {
        use egui::MouseWheelUnit::{Line, Point};
        let mut t = history();
        for _ in 0..7 {
            t.wheel(Point, 1., false);
        }
        assert_eq!(t.history_position().0, 0);
        t.wheel(Point, 1., false);
        assert_eq!(t.history_position().0, 1);
        t.wheel(Line, 2., false);
        assert_eq!(t.history_position().0, 13);
        let pinned = t.copy_text();
        t.feed(b"\x1b[?1049h\x1b[?1000h\x1b[Halternate");
        t.wheel(Line, 1., false);
        assert_eq!(
            t.on_input(&key(Key::PageUp, Modifiers::SHIFT)),
            Some(b"\x1b[5;2~".to_vec())
        );
        assert_eq!(t.history_position(), (0, 0));
        assert!(!t.can_select(false));
        assert!(t.can_select(true));
        t.feed(b"\x1b[?1049l");
        t.wheel(Line, 3., false);
        assert_eq!(t.copy_text(), pinned);
        t.wheel(Line, 1., true);
        assert_eq!(t.history_position().0, 19);
    }

    #[test]
    fn drag_across_history_preserves_original_anchor_on_output_and_reversal() {
        let mut t = history();
        let r = Rect::from_min_size(egui::Pos2::ZERO, vec2(108., 76.));
        let at = |row, col| cell_rect(r, row, col, 1).center();
        t.scroll(10);
        t.select(r, at(2, 6), at(0, 0));
        t.feed(b"more\r\n");
        t.scroll(8);
        t.extend_selection(r, at(0, 0));
        let expected = (39..=49)
            .map(|i| format!("line {i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(t.copy_text(), expected);
        t.scroll(-14);
        t.extend_selection(r, at(3, 6));
        assert!(t.copy_text().starts_with("9\nline 50\n"));
        assert!(t.copy_text().ends_with("line 56"));
        t.scroll(50);
        assert!(t.copy_text().ends_with("line 56"));
    }

    #[test]
    fn beyond_viewport_keeps_soft_wrap_and_redacts_hidden_cells() {
        let mut t = Terminal::new(6, 2);
        t.feed(b"\x1b[31mabc   def\x1b[0m\r\n\x1b[8mhide\x1b[0m!\r\nlast");
        let r = Rect::from_min_size(egui::Pos2::ZERO, vec2(54., 38.));
        let at = |row, col| cell_rect(r, row, col, 1).center();
        t.select(r, at(1, 3), at(0, 0));
        t.scroll(50);
        t.extend_selection(r, at(0, 0));
        assert_eq!(t.copy_text(), "abc   def\n    !\nlast");
    }

    #[test]
    fn edge_ticks_only_while_active_then_stop_without_catch_up() {
        let mut t = history();
        let r = Rect::from_min_size(egui::Pos2::ZERO, vec2(108., 76.));
        assert!(t.edge_scroll(r, 1., 1.));
        assert!(t.edge_scroll(r, 1., 1.1));
        let offset = t.history_position().0;
        assert!(offset > 0);
        assert!(!t.edge_scroll(r, 38., 1.2));
        t.stop_drag();
        t.edge_scroll(r, 1., 10.);
        assert_eq!(t.history_position().0, offset);
        t.edge_scroll(r, 90., 10.1);
        t.edge_scroll(r, 90., 10.2);
        assert!(t.history_position().0 < offset);
    }

    #[test]
    fn long_burst_eviction_never_copies_unselected_rows() {
        let mut t = history();
        let r = Rect::from_min_size(egui::Pos2::ZERO, vec2(108., 76.));
        t.select(r, r.min, r.max);
        t.scroll(4);
        t.feed(&b"burst\r\n".repeat(HISTORY + 30));
        assert_eq!(t.history_position(), (HISTORY, HISTORY));
        assert!(t.copy_text().is_empty());
    }
}
