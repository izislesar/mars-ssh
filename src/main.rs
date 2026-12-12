use eframe::egui::{
    self, Align, Color32, Context, FontId, Key, Layout as UiLayout, Rect, RichText, Sense, Ui,
    UiBuilder, Vec2, pos2, vec2,
};
use mars_ssh::{
    echo::Draft,
    layout::{self, Axis, Layout, PaneId},
    profiles::{self, Profile},
    reconnect::Reconnect,
    session::{Session, SessionEvent, SshTarget},
    terminal::Terminal,
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const INK: Color32 = Color32::from_rgb(227, 232, 239);
const SOFT: Color32 = Color32::from_rgb(154, 168, 183);
const MINT: Color32 = Color32::from_rgb(128, 227, 203);
const HAZE: Color32 = Color32::from_rgb(31, 39, 49);
const PANEL: Color32 = Color32::from_rgb(18, 24, 31);
const TERM: Color32 = Color32::from_rgb(12, 16, 22);

fn main() -> eframe::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("Mars SSH {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let demo = args.iter().any(|arg| arg == "--demo");
    eframe::run_native(
        "Mars SSH",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_app_id("io.github.mars-ssh")
                .with_inner_size([1130.0, 740.0])
                .with_min_inner_size([590.0, 390.0]),
            ..Default::default()
        },
        Box::new(move |cc| {
            layout::apply_theme(&cc.egui_ctx);
            let mut app = Mars::new();
            if demo {
                app.panes
                    .get_mut(&1)
                    .expect("initial pane")
                    .start_demo(&cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
}

fn press_chord(ctx: &Context, chord: egui::Modifiers, key: Key) -> bool {
    ctx.input_mut(|input| {
        let mut pressed = false;
        input.events.retain(|event| {
            if let egui::Event::Key {
                key: k,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
                && *k == key
                && modifiers.matches_logically(chord)
            {
                pressed |= !repeat;
                false
            } else {
                true
            }
        });
        pressed
    })
}

struct Mars {
    panes: BTreeMap<PaneId, Pane>,
    layout: Layout,
    active: PaneId,
    next: PaneId,
    profiles: Vec<Profile>,
    sidebar: bool,
    show_help: bool,
    notice: Option<String>,
}

enum Action {
    Activate(PaneId),
    Split(PaneId, Axis),
    Close(PaneId),
    Save(Profile),
    Help,
}

impl Mars {
    fn new() -> Self {
        let (profiles, notice) = match profiles::load() {
            Ok(p) => (p, None),
            Err(e) => (vec![], Some(e)),
        };
        Self {
            panes: BTreeMap::from([(1, Pane::new())]),
            layout: Layout::new(1),
            active: 1,
            next: 2,
            profiles,
            sidebar: true,
            show_help: false,
            notice,
        }
    }

    fn perform(&mut self, action: Action) {
        match action {
            Action::Activate(id) => {
                if id != self.active {
                    self.active = id;
                    if let Some(p) = self.panes.get_mut(&id)
                        && p.drafting
                    {
                        p.focus_draft = true;
                    }
                }
            }
            Action::Split(id, axis) => {
                let fresh = self.next;
                self.next += 1;
                if self.layout.split(id, fresh, axis) {
                    self.panes.insert(fresh, Pane::new());
                    self.perform(Action::Activate(fresh));
                } else {
                    self.notice = Some("This panel is too small to split again.".into());
                }
            }
            Action::Close(id) => {
                if self.layout.remove(id) {
                    self.panes.remove(&id);
                    if self.active == id {
                        self.active = *self.panes.keys().next().expect("at least one pane remains");
                    }
                }
            }
            Action::Save(profile) => {
                let mut next = self.profiles.clone();
                if let Some(p) = next.iter_mut().find(|p| p.label == profile.label) {
                    *p = profile;
                } else {
                    next.push(profile);
                }
                next.sort_by_key(|a| a.label.to_lowercase());
                match profiles::save(&next) {
                    Ok(()) => {
                        self.profiles = next;
                        self.notice = None;
                    }
                    Err(e) => self.notice = Some(e),
                }
            }
            Action::Help => self.show_help = true,
        }
    }
}

impl eframe::App for Mars {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        let mut actions = Vec::new();
        let chord = egui::Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        };
        for (key, action) in [
            (Key::E, Action::Split(self.active, Axis::Horizontal)),
            (Key::O, Action::Split(self.active, Axis::Vertical)),
            (Key::W, Action::Close(self.active)),
        ] {
            if press_chord(ctx, chord, key) {
                actions.push(action);
            }
        }
        if press_chord(ctx, chord, Key::P) {
            self.sidebar = !self.sidebar;
        }
        if press_chord(ctx, chord, Key::Space)
            && let Some(pane) = self.panes.get_mut(&self.active)
        {
            pane.toggle_draft();
        }
        let now = Instant::now();
        for p in self.panes.values_mut() {
            p.tick(ctx, now);
        }
        egui::TopBottomPanel::top("mars-title")
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(14, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("◈").size(23.0).color(MINT));
                    ui.label(RichText::new("Mars SSH").size(19.0).strong().color(INK));
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(format!("WORKSPACE    /    {:02} PANELS", self.panes.len()))
                            .monospace()
                            .size(11.0)
                            .color(SOFT),
                    );
                    ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                        if ui.button("Help").clicked() {
                            actions.push(Action::Help);
                        }
                        if ui.selectable_label(self.sidebar, "Profiles").clicked() {
                            self.sidebar = !self.sidebar;
                        }
                        if ui
                            .button("Split below")
                            .on_hover_text("New independent SSH panel below (Ctrl+Shift+O)")
                            .clicked()
                        {
                            actions.push(Action::Split(self.active, Axis::Vertical));
                        }
                        if ui
                            .button("Split right")
                            .on_hover_text("New independent SSH panel to the right (Ctrl+Shift+E)")
                            .clicked()
                        {
                            actions.push(Action::Split(self.active, Axis::Horizontal));
                        }
                    });
                });
            });

        if self.sidebar {
            egui::SidePanel::left("mars-profiles")
                .default_width(194.0)
                .min_width(150.0)
                .max_width(270.0)
                .frame(
                    egui::Frame::new()
                        .fill(PANEL)
                        .inner_margin(egui::Margin::same(13)),
                )
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new("PROFILES")
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(MINT),
                    );
                    ui.add_space(7.0);
                    if self.profiles.is_empty() {
                        ui.label(
                            RichText::new("Saved hosts appear here.")
                                .color(SOFT)
                                .size(12.0),
                        );
                    }
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for p in &self.profiles {
                            if ui
                                .add_sized(
                                    [ui.available_width(), 30.0],
                                    egui::Button::new(&p.label),
                                )
                                .on_hover_text(&p.host)
                                .clicked()
                                && let Some(pane) = self.panes.get_mut(&self.active)
                            {
                                if pane.session.is_none() {
                                    pane.load(p);
                                } else {
                                    self.notice =
                                        Some("Open a new split to load another profile.".into());
                                }
                            }
                        }
                    });
                    ui.with_layout(UiLayout::bottom_up(Align::Min), |ui| {
                        ui.label(
                            RichText::new("LOCAL  /  OPENSSH")
                                .monospace()
                                .size(10.0)
                                .color(SOFT),
                        );
                        if let Some(message) = &self.notice {
                            ui.label(RichText::new(message).color(SOFT));
                        }
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(HAZE)
                    .inner_margin(egui::Margin::same(4)),
            )
            .show(ctx, |ui| {
                let rect = ui.available_rect_before_wrap();
                let multiple = self.panes.len() > 1;
                let active = self.active;
                let panes = &mut self.panes;
                self.layout.draw(ui, rect, |ui, rect, id| {
                    if let Some(pane) = panes.get_mut(&id) {
                        pane.ui(
                            ui,
                            rect,
                            PaneView {
                                id,
                                active: id == active,
                                multiple,
                                now,
                            },
                            &mut actions,
                        );
                    }
                });
            });
        if self.show_help {
            egui::Window::new("Using Mars SSH").open(&mut self.show_help).resizable(true).default_width(490.0).show(ctx, |ui| {
                ui.heading("Local command line");
                ui.label("At the shell prompt, press Ctrl+Shift+Space or click Draft. Text appears instantly and stays local until you press Enter. Esc discards it. No shell hook or server changes.");
                ui.label("Use normal terminal input for passwords and interactive programs such as vim. Draft mode does not detect what the remote program is doing.");
                ui.add_space(8.0);
                ui.heading("Reconnect");
                ui.label("Opens a fresh SSH connection after an unexpected disconnect. Server programs and pending commands are not restored. Use tmux on the server if you need to reattach.");
                ui.add_space(8.0);
                ui.label("Ctrl+C is sent to SSH. Ctrl+Shift+C copies a selection or the visible screen; Ctrl+Shift+V pastes.");
            });
        }
        for action in actions {
            self.perform(action);
        }
    }
}

#[derive(Clone, Copy)]
struct PaneView {
    id: PaneId,
    active: bool,
    multiple: bool,
    now: Instant,
}

struct Pane {
    form: Form,
    target: Option<SshTarget>,
    session: Option<Session>,
    terminal: Terminal,
    draft: Draft,
    drafting: bool,
    focus_draft: bool,
    skip_raw_input: bool,
    retrying: bool,
    reconnect: Reconnect,
    status: String,
    title: String,
    details: Option<String>,
    cols: u16,
    rows: u16,
    ready: bool,
    demonstrated: bool,
    focus_terminal: bool,
}

impl Pane {
    fn new() -> Self {
        Self {
            form: Form::default(),
            target: None,
            session: None,
            terminal: Terminal::new(80, 24),
            draft: Draft::default(),
            drafting: false,
            focus_draft: false,
            skip_raw_input: false,
            retrying: false,
            reconnect: Reconnect::default(),
            status: "NOT CONNECTED".into(),
            title: "New connection".into(),
            details: None,
            cols: 80,
            rows: 24,
            ready: false,
            demonstrated: false,
            focus_terminal: false,
        }
    }
    fn load(&mut self, p: &Profile) {
        self.stop();
        self.target = None;
        self.demonstrated = false;
        self.title = "New connection".into();
        self.form = Form {
            label: p.label.clone(),
            host: p.host.clone(),
            user: p.user.clone().unwrap_or_default(),
            port: p.port.map(|p| p.to_string()).unwrap_or_default(),
            identity: p
                .identity
                .clone()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        };
    }
    fn start_demo(&mut self, ctx: &Context) {
        if self.session.is_some() {
            return;
        }
        self.reconnect.cancel();
        self.target = None;
        self.title = "Local demo".into();
        self.demonstrated = true;
        self.reset_terminal();
        let ctx = ctx.clone();
        let result = Session::demo(self.cols, self.rows, move || ctx.request_repaint());
        self.install_session(result, true);
    }
    fn connect(&mut self, ctx: &Context) {
        match self.form.profile() {
            Ok(p) => {
                self.reconnect.cancel();
                self.title = p.label;
                self.target = Some(SshTarget {
                    host: p.host,
                    user: p.user,
                    port: p.port,
                    identity: p.identity,
                });
                self.demonstrated = false;
                self.start(ctx, false);
            }
            Err(e) => self.details = Some(e),
        }
    }
    fn drop_draft(&mut self) {
        self.drafting = false;
        self.focus_draft = false;
        self.draft.text.clear();
    }
    fn toggle_draft(&mut self) {
        if self.drafting {
            self.drop_draft();
            self.focus_terminal = true;
            self.skip_raw_input = true;
        } else if self.ready && self.session.is_some() && self.terminal.is_live() {
            self.drafting = true;
            self.focus_draft = true;
        }
    }
    fn draft_footer(&mut self, ui: &mut Ui, rect: Rect, view: PaneView) {
        let PaneView {
            id, active, now, ..
        } = view;
        ui.painter().rect_filled(rect, 4.0, PANEL);
        ui.scope_builder(
            UiBuilder::new()
                .id_salt(("draft", id))
                .max_rect(rect.shrink2(vec2(5.0, 3.0))),
            |ui| {
                ui.set_clip_rect(rect);
                ui.horizontal_centered(|ui| {
                    if !self.drafting {
                        ui.label(
                            RichText::new("LOCAL DRAFT   CTRL+SHIFT+SPACE")
                                .monospace()
                                .size(10.0)
                                .color(SOFT),
                        );
                        return;
                    }
                    ui.label(RichText::new("LOCAL").monospace().size(10.0).color(MINT));
                    let draft_id = ui.make_persistent_id("local-edit");
                    let was_focused = active && ui.memory(|m| m.has_focus(draft_id));
                    let cancel = active && ui.input(|i| i.key_pressed(Key::Escape));
                    let enter = was_focused && ui.input(|i| {
                        !i.pointer.any_pressed() && i.events.iter().any(|e| matches!(e, egui::Event::Key { key: Key::Enter, pressed:true, repeat:false, modifiers, .. } if modifiers.is_none()))
                    });
                    if was_focused {
                        ui.input_mut(|input| input.events.retain(|event| {
                            !matches!(event, egui::Event::Paste(text) | egui::Event::Text(text)
                                | egui::Event::Ime(egui::ImeEvent::Commit(text))
                                if text.len() > mars_ssh::echo::MAX_DRAFT_BYTES
                                    || text.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')))
                        }));
                    }
                    let edit = ui.add_enabled(
                        active,
                        egui::TextEdit::singleline(&mut self.draft.text)
                            .id(draft_id)
                            .hint_text("Type a command · Enter to send")
                            .font(FontId::monospace(13.0))
                            .desired_width((ui.available_width() - 50.0).max(38.0)),
                    );
                    if active && std::mem::take(&mut self.focus_draft) {
                        edit.request_focus();
                    }
                    let payload = self.draft.record_to_send();
                    if enter && payload.is_none() && !cancel {
                        edit.request_focus();
                    }
                    if cancel {
                        self.drop_draft();
                        self.focus_terminal = true;
                    } else if enter && let Some(payload) = payload
                    {
                        if let Some(s) = &self.session
                            && let Err(e) = s.send(&payload)
                        {
                            self.terminal_fault(e, now);
                            return;
                        }
                        self.drop_draft();
                        self.focus_terminal = true;
                    }
                });
            },
        );
    }

    fn reset_terminal(&mut self) {
        self.terminal = Terminal::new(self.cols, self.rows);
        self.drop_draft();
        self.ready = false;
        self.details = None;
        self.retrying = false;
    }
    fn start(&mut self, ctx: &Context, retry: bool) {
        if self.session.is_some() {
            return;
        }
        self.reset_terminal();
        let Some(target) = &self.target else {
            return;
        };
        self.retrying = retry;
        self.skip_raw_input |= retry;
        let wake = ctx.clone();
        let wake = move || wake.request_repaint();
        let result = if retry {
            Session::start_retry(target, self.cols, self.rows, wake)
        } else {
            Session::start(target, self.cols, self.rows, wake)
        };
        let failed = result.is_err();
        self.install_session(result, false);
        if failed && retry {
            self.reconnect.disconnected(true, Instant::now());
        }
    }
    fn install_session(&mut self, result: Result<Session, String>, local: bool) {
        match result {
            Ok(s) => {
                self.session = Some(s);
                self.focus_terminal = true;
                self.status = if local { "LOCAL SHELL" } else { "OPENING SSH" }.into();
                self.ready = local;
            }
            Err(e) => {
                self.status = "COULD NOT START".into();
                self.details = Some(e);
            }
        }
    }
    fn stop(&mut self) {
        self.reconnect.cancel();
        self.session = None;
        self.ready = false;
        self.drop_draft();
        self.status = "DISCONNECTED".into();
        self.details = None;
    }
    fn terminal_fault(&mut self, e: String, now: Instant) {
        self.session = None;
        self.reconnect.disconnected(!self.demonstrated, now);
        self.ready = false;
        self.drop_draft();
        self.status = "CONNECTION LOST".into();
        self.details = Some(e);
    }
    fn tick(&mut self, ctx: &Context, now: Instant) {
        for _ in 0..96 {
            let Some(event) = self.session.as_mut().and_then(Session::poll) else {
                break;
            };
            match event {
                SessionEvent::Output(bytes) => {
                    self.terminal.feed(&bytes);
                    if self.drafting && !self.terminal.is_live() {
                        self.drop_draft();
                        self.focus_terminal = true;
                        self.skip_raw_input = true;
                    }
                }
                SessionEvent::Authenticated => {
                    self.skip_raw_input |= self.retrying;
                    self.retrying = false;
                    self.ready = true;
                    self.reconnect.connected();
                    self.status = "CONNECTED".into();
                }
                SessionEvent::Exited(code) => {
                    self.session = None;
                    self.drop_draft();
                    self.reconnect.disconnected(
                        !self.demonstrated && (code.is_none() || code == Some(255)),
                        now,
                    );
                    self.details = code
                        .filter(|code| *code != 0)
                        .map(|code| format!("OpenSSH exited with code {code}."));
                    self.ready = false;
                    self.status = if code == Some(0) {
                        "SESSION ENDED"
                    } else {
                        "CONNECTION CLOSED"
                    }
                    .into();
                    break;
                }
                SessionEvent::Fault(e) => {
                    self.terminal_fault(e, now);
                    break;
                }
            }
        }
        for bytes in self.terminal.drain_responses() {
            if let Some(s) = &self.session {
                let _ = s.send(&bytes);
            }
        }
        if self.session.is_none() && self.target.is_some() && self.reconnect.due(now) {
            self.reconnect.begin_attempt();
            self.start(ctx, true);
        }
        if let Some(delay) = self.reconnect.remaining(now) {
            ctx.request_repaint_after(delay.min(Duration::from_secs(1)));
        }
    }

    fn ui(&mut self, ui: &mut Ui, rect: Rect, view: PaneView, actions: &mut Vec<Action>) {
        let PaneView {
            id,
            active,
            multiple,
            now,
        } = view;
        if rect.width() < 5.0 || rect.height() < 25.0 {
            return;
        }
        let ctx = ui.ctx().clone();
        ui.painter().rect_filled(rect, 7.0, TERM);
        let header = Rect::from_min_max(
            rect.min,
            pos2(rect.max.x, (rect.min.y + 35.0).min(rect.max.y)),
        );
        ui.painter().rect_filled(header, 4.0, PANEL);
        if active {
            ui.painter().line_segment(
                [header.left_bottom(), header.right_bottom()],
                egui::Stroke::new(1.0_f32, MINT.gamma_multiply(0.6)),
            );
        }
        let header = header.shrink2(vec2(8.0, 2.0));
        ui.scope_builder(
            UiBuilder::new().id_salt(("header", id)).max_rect(header),
            |ui| {
                ui.set_clip_rect(header);
                ui.horizontal_centered(|ui| {
                    if ui
                        .selectable_label(
                            active,
                            RichText::new(format!("{id:02}  {}", self.title)).color(INK),
                        )
                        .clicked()
                    {
                        actions.push(Action::Activate(id));
                    }
                    if header.width() > 435.0 {
                        ui.label(
                            RichText::new(&self.status)
                                .color(if self.ready { MINT } else { SOFT })
                                .monospace()
                                .size(10.0),
                        );
                    }
                    ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                        if multiple && ui.button("×").on_hover_text("Close this panel").clicked() {
                            actions.push(Action::Close(id));
                        }
                        if (self.session.is_some() || self.reconnect.remaining(now).is_some())
                            && ui
                                .button("Stop")
                                .on_hover_text("Disconnect and cancel retries")
                                .clicked()
                        {
                            self.stop();
                        }
                        if !self.demonstrated {
                            let mut retry = self.reconnect.enabled();
                            if ui
                                .toggle_value(&mut retry, "Reconnect")
                                .on_hover_text("Retry unexpected disconnects; never resend input")
                                .changed()
                            {
                                self.reconnect.set_enabled(retry);
                                if self.ready {
                                    self.reconnect.connected();
                                }
                            }
                        }
                        if ui
                            .add_enabled(
                                self.ready && self.session.is_some() && self.terminal.is_live(),
                                egui::Button::selectable(self.drafting, "Draft"),
                            )
                            .on_hover_text("Instant local command line (Ctrl+Shift+Space)")
                            .clicked()
                        {
                            self.toggle_draft();
                            actions.push(Action::Activate(id));
                        }
                    });
                });
            },
        );
        let content = Rect::from_min_max(
            pos2(rect.min.x + 9.0, header.max.y + 9.0),
            rect.max - vec2(9.0, 7.0),
        );
        if !content.is_positive() {
            return;
        }
        if self.session.is_some() || self.target.is_some() || self.demonstrated {
            let full_content = content;
            let content = if full_content.height() > 75.0 {
                Rect::from_min_max(full_content.min, full_content.max - vec2(0.0, 34.0))
            } else {
                full_content
            };
            let response = ui.interact(
                content,
                ui.make_persistent_id(("terminal", id)),
                Sense::click_and_drag(),
            );
            if (response.dragged_by(egui::PointerButton::Primary)
                || response.drag_stopped_by(egui::PointerButton::Primary))
                && let (Some(a), Some(b)) = (
                    ctx.input(|i| i.pointer.press_origin()),
                    response
                        .interact_pointer_pos()
                        .or_else(|| ctx.input(|i| i.pointer.latest_pos())),
                )
            {
                self.terminal.select(content, a, b);
                if !self.drafting {
                    response.request_focus();
                }
                actions.push(Action::Activate(id));
            }
            if active && !self.drafting && std::mem::take(&mut self.focus_terminal) {
                response.request_focus();
            }
            if response.clicked() && !self.drafting {
                self.terminal.clear_selection();
                response.request_focus();
                actions.push(Action::Activate(id));
            }
            let (cols, rows) = Terminal::dimensions(content);
            if (cols, rows) != (self.cols, self.rows) {
                self.cols = cols;
                self.rows = rows;
                self.terminal.resize(cols, rows);
                if let Some(s) = &self.session {
                    let _ = s.resize(cols, rows);
                }
            }
            if response.hovered() {
                let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                if scroll.abs() > 1.0 {
                    self.terminal.scroll((scroll / 16.0).round() as i32);
                }
            }
            let skip_raw_input = std::mem::take(&mut self.skip_raw_input);
            if active
                && !skip_raw_input
                && !self.retrying
                && !self.drafting
                && response.has_focus()
                && ctx.input(|i| i.focused)
                && self.session.is_some()
            {
                self.terminal.focus_input(ui, content);
                ctx.memory_mut(|m| {
                    m.set_focus_lock_filter(
                        response.id,
                        egui::EventFilter {
                            tab: true,
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            escape: true,
                        },
                    )
                });
                for evt in ctx.input(|i| i.events.clone()) {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = &evt
                        && modifiers.shift
                        && !modifiers.ctrl
                        && !modifiers.alt
                        && matches!(key, Key::PageUp | Key::PageDown)
                    {
                        let amount = i32::from(self.rows.saturating_sub(1)).max(1);
                        self.terminal
                            .scroll(if *key == Key::PageUp { amount } else { -amount });
                        continue;
                    }
                    if matches!(&evt,egui::Event::Key { key:Key::C, pressed:true, modifiers,.. } if modifiers.ctrl && modifiers.shift)
                    {
                        ctx.copy_text(self.terminal.copy_text());
                        continue;
                    }
                    if matches!(&evt, egui::Event::Copy) {
                        let (ctrl, shift) = ctx.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
                        if ctrl && shift {
                            ctx.copy_text(self.terminal.copy_text());
                        }
                        if !ctrl || shift {
                            continue;
                        }
                    }
                    if matches!(&evt, egui::Event::Cut)
                        && !ctx.input(|i| i.modifiers.ctrl && !i.modifiers.shift)
                    {
                        continue;
                    }
                    let bytes = if matches!(&evt, egui::Event::Paste(_)) {
                        // egui-winit does not attach per-event modifiers to Paste.
                        // Suppress ambiguous events rather than risk sending clipboard data.
                        match ctx.input(|i| (i.modifiers.ctrl, i.modifiers.shift)) {
                            (true, true) => self.terminal.on_input(&evt),
                            (true, false) => Some(vec![0x16]),
                            _ => None,
                        }
                    } else {
                        self.terminal.on_input(&evt)
                    };
                    if let Some(bytes) = bytes
                        && let Some(s) = &self.session
                        && let Err(e) = s.send(&bytes)
                    {
                        self.terminal_fault(e, now);
                        break;
                    }
                }
            }
            self.terminal.paint(ui, content);
            if full_content.height() > 75.0 && self.session.is_some() {
                let footer = Rect::from_min_max(
                    pos2(full_content.left(), content.bottom() + 3.0),
                    full_content.max,
                );
                self.draft_footer(ui, footer, view);
            }
            if self.session.is_none() {
                let retry = self.reconnect.remaining(now);
                let label = retry
                    .map(|d| format!("Retry in {}s", d.as_secs().saturating_add(1)))
                    .unwrap_or_else(|| self.status.clone());
                let box_rect = Rect::from_center_size(
                    content.center(),
                    Vec2::new(content.width().min(330.0), 122.0),
                );
                ui.painter().rect_filled(box_rect, 8.0, PANEL);
                ui.scope_builder(
                    UiBuilder::new()
                        .id_salt(("disconnected", id))
                        .max_rect(box_rect.shrink(11.0)),
                    |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(label).strong().color(INK));
                            if let Some(detail) = &self.details {
                                ui.label(RichText::new(detail).color(SOFT));
                            }
                            ui.horizontal(|ui| {
                                if ui.button("Connect again").clicked() {
                                    if self.demonstrated {
                                        self.start_demo(&ctx);
                                    } else {
                                        self.connect(&ctx);
                                    }
                                }
                                if ui.button("New host").clicked() {
                                    self.stop();
                                    self.target = None;
                                    self.demonstrated = false;
                                    self.title = "New connection".into();
                                }
                            });
                        });
                    },
                );
            }
        } else {
            let width = (content.width() - 10.0).clamp(50.0, 410.0);
            let area = Rect::from_min_size(
                pos2(
                    content.center().x - width / 2.0,
                    content.top() + content.height().min(380.0) * 0.07,
                ),
                vec2(width, content.height()),
            );
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt(("connect-form", id))
                    .max_rect(area),
                |ui| {
                    ui.set_clip_rect(content);
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.label(
                            RichText::new("QUICK CONNECT")
                                .font(FontId::monospace(11.0))
                                .color(MINT),
                        );
                        ui.heading(RichText::new("Start an SSH session").size(25.0).color(INK));
                        ui.label(
                            RichText::new("Use a hostname, IP address or an OpenSSH alias.")
                                .color(SOFT),
                        );
                        ui.add_space(8.0);
                        let host = ui.add(
                            egui::TextEdit::singleline(&mut self.form.host)
                                .hint_text("Host or alias")
                                .desired_width(width),
                        );
                        if host.has_focus() {
                            actions.push(Action::Activate(id));
                        }
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.form.user)
                                    .hint_text("User (optional)")
                                    .desired_width(width * 0.57),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.form.port)
                                    .hint_text("Port (optional)")
                                    .desired_width(width * 0.38),
                            );
                        });
                        ui.collapsing("Profile options", |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.form.label)
                                    .hint_text("Profile name")
                                    .desired_width(width - 20.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.form.identity)
                                    .hint_text("Local identity path (optional)")
                                    .desired_width(width - 20.0),
                            );
                        });
                        if let Some(detail) = &self.details {
                            ui.label(RichText::new(detail).color(Color32::LIGHT_RED));
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let connect = ui
                                .button(RichText::new("Connect").strong().color(MINT))
                                .clicked()
                                || (host.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
                            if connect {
                                self.connect(&ctx);
                                if self.session.is_some() {
                                    actions.push(Action::Activate(id));
                                    ui.memory_mut(|m| {
                                        m.request_focus(ui.make_persistent_id(("terminal", id)))
                                    });
                                }
                            }
                            if ui.button("Save profile").clicked() {
                                match self.form.profile() {
                                    Ok(p) => actions.push(Action::Save(p)),
                                    Err(e) => self.details = Some(e),
                                }
                            }
                            if ui.button("Local demo").clicked() {
                                self.start_demo(&ctx);
                                actions.push(Action::Activate(id));
                            }
                        });
                    });
                },
            );
        }
    }
}

#[derive(Default)]
struct Form {
    host: String,
    user: String,
    port: String,
    label: String,
    identity: String,
}

impl Form {
    fn profile(&self) -> Result<Profile, String> {
        fn nonblank(s: &str) -> Option<&str> {
            let s = s.trim();
            (!s.is_empty()).then_some(s)
        }
        let raw = nonblank(&self.host).ok_or("Enter a host or an SSH alias.")?;
        let (inline_user, host) = raw
            .split_once('@')
            .map(|(u, h)| (Some(u), h))
            .unwrap_or((None, raw));
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        if host.is_empty()
            || host.starts_with('-')
            || host.len() > 255
            || host
                .bytes()
                .any(|b| !(b.is_ascii_alphanumeric() || b"._-:%".contains(&b)))
        {
            return Err("Use a hostname, IP address or alias, without SSH options.".into());
        }
        let form_user = nonblank(&self.user);
        if form_user.is_some() && inline_user.is_some() {
            return Err("Use either user@host or the separate user field, not both.".into());
        }
        let user = form_user.or(inline_user);
        if user.is_some_and(|s| {
            s.is_empty()
                || s.starts_with('-')
                || s.bytes()
                    .any(|b| !(b.is_ascii_alphanumeric() || b"._-".contains(&b)))
        }) {
            return Err("Enter a valid SSH user.".into());
        }
        let port = nonblank(&self.port)
            .map(|p| {
                p.parse::<u16>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("Port must be 1–65535.")
            })
            .transpose()?;
        let label = nonblank(&self.label).unwrap_or(raw).to_string();
        Ok(Profile {
            label,
            host: host.to_string(),
            user: user.map(str::to_string),
            port,
            identity: nonblank(&self.identity).map(Into::into),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alias_keeps_user_and_port_unspecified() {
        let p = Form {
            host: "prod-alias".into(),
            ..Form::default()
        }
        .profile()
        .unwrap();
        assert_eq!((p.host, p.user, p.port), ("prod-alias".into(), None, None));
    }
    #[test]
    fn ipv6_and_inline_user_are_structured() {
        let p = Form {
            host: "me@[2001:db8::1]".into(),
            port: "2222".into(),
            ..Form::default()
        }
        .profile()
        .unwrap();
        assert_eq!(
            (p.host, p.user, p.port),
            ("2001:db8::1".into(), Some("me".into()), Some(2222))
        );
    }
    #[test]
    fn a_host_is_not_a_command_line() {
        for host in ["-V", "server -F evil", "host;exit", "user@", "@server"] {
            assert!(
                Form {
                    host: host.into(),
                    ..Form::default()
                }
                .profile()
                .is_err(),
                "{host}"
            );
        }
    }
}

#[cfg(test)]
mod headless_gui;
