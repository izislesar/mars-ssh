use eframe::egui::{
    self, Align, Color32, Context, FontId, Key, Layout as UiLayout, Rect, RichText, Sense, Ui,
    UiBuilder, Vec2, pos2, vec2,
};
use mars_ssh::{
    askpass::{self, PromptKind},
    credentials::{Login, Scope, Vault},
    echo::Draft,
    layout::{self, Axis, Layout, PaneId},
    profiles::{AuthMethod, Profile},
    reconnect::Reconnect,
    session::{Session, SessionEvent, SshTarget},
    terminal::Terminal,
};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

use mars_ssh::layout::{
    ACCENT as MINT, BORDER as HAZE, CONNECTED as ONLINE, MUTED as SOFT, PANEL, TERMINAL as TERM,
    TEXT as INK,
};

fn main() -> eframe::Result<()> {
    if let Some(ok) = askpass::run_if_requested() {
        std::process::exit(i32::from(!ok));
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "Mars SSH {version}\n\nUsage: mars-ssh [OPTIONS]\n\n\
             Options:\n  -h, --help    Print help\n  -V, --version Print version\n  \
             --demo        Open a local Bash demo\n  --demo-hosts  Open sample hosts (no SSH)\n",
            version = env!("CARGO_PKG_VERSION"),
        );
        return Ok(());
    }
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
                .with_inner_size([1440.0, 900.0])
                .with_min_inner_size([590.0, 390.0]),
            ..Default::default()
        },
        Box::new(move |cc| {
            layout::apply_theme(&cc.egui_ctx);
            typography::load(&cc.egui_ctx);
            let demo_hosts = args.iter().any(|arg| arg == "--demo-hosts");
            let mut app = if demo_hosts {
                Mars::demo_hosts()
            } else {
                Mars::new()
            };
            let list = std::env::var_os("MARS_SSH_HOST_VIEW").is_some_and(|s| s == "list");
            app.configure_catalog(!list);
            if demo {
                app.screen = Screen::Terminal;
                app.panes
                    .get_mut(&1)
                    .expect("initial pane")
                    .start_demo(&cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
}

mod shell;
use shell::{Action, Mars, Screen};
mod hosts_view;
mod motion;
mod picker;
mod station;
mod typography;
mod workspace_view;

#[derive(Clone, Copy)]
struct PaneView {
    id: PaneId,
    active: bool,
    multiple: bool,
    now: Instant,
}

struct AuthForm {
    prompt: askpass::Prompt,
    answer: Zeroizing<String>,
    focus: bool,
}

struct Pane {
    authentication: Option<AuthForm>,
    login: Login,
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
    input_notice: Option<String>,
    cols: u16,
    rows: u16,
    ready: bool,
    demonstrated: bool,
    focus_terminal: bool,
    profile_alias: Option<String>,
    authenticated: bool,
    terminal_focus_id: Option<egui::Id>,
}

impl Pane {
    fn new() -> Self {
        Self {
            authentication: None,
            login: Login::default(),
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
            input_notice: None,
            cols: 80,
            rows: 24,
            ready: false,
            demonstrated: false,
            focus_terminal: false,
            profile_alias: None,
            authenticated: false,
            terminal_focus_id: None,
        }
    }
    fn load(&mut self, p: &Profile) {
        self.stop();
        self.target = None;
        self.demonstrated = false;
        self.title = "New connection".into();
        self.form = Form::from_profile(p);
        self.login.scope = Scope::from_profile(p);
    }
    fn start_demo(&mut self, ctx: &Context) {
        if self.session.is_some() {
            return;
        }
        self.reconnect.cancel();
        self.target = None;
        self.title = self
            .profile_alias
            .clone()
            .unwrap_or_else(|| "Local demo".into());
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
                // The askpass text omits the port. Never let a modified form
                // retain the saved slot of a different endpoint.
                if let Some(scope) = &self.login.scope
                    && !Scope::from_profile(&p).is_some_and(|s| s.same_endpoint(scope))
                {
                    self.login = Login::default();
                }
                self.title = p.alias.clone();
                self.profile_alias = Some(p.alias);
                self.target = Some(SshTarget {
                    host: p.host,
                    user: p.user,
                    port: p.port,
                    identity: p.identity,
                    auth: p.auth,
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
    fn draft_footer(&mut self, ui: &mut Ui, rect: Rect, view: PaneView, actions: &mut Vec<Action>) {
        let PaneView { id, active, .. } = view;
        ui.painter().rect_filled(rect, 0., layout::PANEL);
        ui.painter()
            .hline(rect.x_range(), rect.top() + 0.5, (1., HAZE));
        ui.scope_builder(
            UiBuilder::new()
                .id_salt(("draft", id))
                .max_rect(rect.shrink2(vec2(5.0, 3.0))),
            |ui| {
                ui.set_clip_rect(rect);
                ui.horizontal_centered(|ui| {
                    if !self.drafting {
                        let (offset,total)=self.terminal.history_position();
                        let reading=offset>0;
                        let width=rect.width();
                        let label=if reading {
                            format!("SCROLLBACK  +{offset} / {total}")
                        } else {
                            format!("{total} lines")
                        };
                        let button=if width<275. && reading { "Live" } else if reading { "Back to live" } else {"Scrollback"};
                        let can_jump=total>0;
                        let click=ui.add_enabled(can_jump,egui::Button::new(
                            RichText::new(button).monospace().size(13.).color(if reading{MINT}else{INK}))
                            .min_size(vec2(82.,22.)).frame(false))
                            .on_hover_text("Shift+PageUp / PageDown   ·   Shift+Home / End   ·   Esc to resume");
                        if click.clicked(){
                            actions.push(Action::Activate(id));
                            if reading { self.terminal.go_live(); } else {self.terminal.page(true);}
                            self.focus_terminal=true;
                            self.skip_raw_input=true;
                            ui.ctx().request_repaint();
                        }
                        if width>365. || (!reading && width>255.) {
                            ui.separator();
                            ui.label(RichText::new(label).monospace().size(12.).color(if reading{MINT}else{SOFT}));
                        } else if reading && width>135. {
                            ui.label(RichText::new(format!("+{offset}")).monospace().size(12.).color(MINT));
                        }
                        if width>630. {
                            ui.with_layout(UiLayout::right_to_left(Align::Center),|ui|{
                                ui.label(RichText::new(if reading {"PgUp / PgDn   ·   Esc to resume"}else{"Shift + PgUp   ·   History"}).monospace().size(12.).color(SOFT));
                            });
                        }
                        return;
                    }
                    ui.label(RichText::new("LOCAL").monospace().size(10.0).color(MINT));
                    let draft_id = ui.make_persistent_id("local-edit");
                    let was_focused = active && ui.memory(|m| m.has_focus(draft_id));
                    let cancel = active && ui.input(|i| i.key_pressed(Key::Escape));
                    let enter = was_focused && ui.input(|i| {
                        !i.pointer.any_pressed() && i.events.iter().any(|e| matches!(e, egui::Event::Key { key: Key::Enter, pressed:true, repeat:false, modifiers, .. } if modifiers.is_none()))
                    });
                    let mut rejected=false;
                    if was_focused {
                        ui.input_mut(|input| input.events.retain(|event| {
                            let invalid=matches!(event, egui::Event::Paste(text) | egui::Event::Text(text)
                                | egui::Event::Ime(egui::ImeEvent::Commit(text))
                                if text.len() > mars_ssh::echo::MAX_DRAFT_BYTES
                                    || text.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')));
                            rejected|=invalid;
                            !invalid
                        }));
                    }
                    let edit = ui.add_enabled(
                        active,
                        egui::TextEdit::singleline(&mut self.draft.text)
                            .id(draft_id)
                            .hint_text("Type a command · Enter to send")
                            .font(FontId::monospace(13.0))
                            .desired_width(ui.available_width().max(23.0)),
                    );
                    if active && std::mem::take(&mut self.focus_draft) {
                        edit.request_focus();
                    }
                    let payload = self.draft.record_to_send();
                    if !cancel && (rejected || (enter && payload.is_none())) {
                        edit.request_focus();
                    }
                    if rejected && !cancel {
                        self.input_notice=Some("The local command accepts one line without control characters.".into());
                        ui.ctx().request_repaint();
                    }
                    if cancel {
                        self.drop_draft();
                        self.focus_terminal = true;
                    } else if enter && !rejected && let Some(payload) = payload
                    {
                        if let Some(s) = &self.session
                            && let Err(e) = s.send(&payload)
                        {
                            self.input_notice=Some(e);
                            edit.request_focus();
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
        self.login.reset();
        self.authentication = None;
        self.terminal = Terminal::new(self.cols, self.rows);
        self.drop_draft();
        self.ready = false;
        self.details = None;
        self.input_notice = None;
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
                self.status = if local {
                    "LOCAL SHELL"
                } else if self.retrying {
                    "RECONNECTING"
                } else {
                    "OPENING SSH"
                }
                .into();
                self.ready = local;
            }
            Err(e) => {
                self.status = "COULD NOT START".into();
                self.details = Some(e);
            }
        }
    }
    fn stop(&mut self) {
        self.login.reset();
        self.authentication = None;
        self.reconnect.cancel();
        self.session = None;
        self.ready = false;
        self.drop_draft();
        self.status = "DISCONNECTED".into();
        self.details = None;
    }
    fn terminal_fault(&mut self, e: String, now: Instant) {
        self.login.reset();
        self.authentication = None;
        self.session = None;
        let password_attempt = self.retrying
            && self
                .target
                .as_ref()
                .is_some_and(|t| t.auth == AuthMethod::Password);
        self.reconnect
            .disconnected(!self.demonstrated && !password_attempt, now);
        self.input_notice = None;
        self.ready = false;
        self.drop_draft();
        self.status = "CONNECTION LOST".into();
        self.details = Some(e);
    }
    fn show_prompt(&mut self, prompt: askpass::Prompt) {
        self.authentication = Some(AuthForm {
            prompt,
            answer: Zeroizing::new(String::with_capacity(askpass::MAX_ANSWER)),
            focus: true,
        });
        self.status = "SIGN-IN REQUIRED".into();
    }

    fn tick(&mut self, ctx: &Context, now: Instant, frame_budget: Duration, vault: &mut Vault) {
        if let Some(prompt) = self.login.poll() {
            self.show_prompt(prompt);
        }
        let deadline = Instant::now() + frame_budget;
        for event_index in 0..96 {
            if event_index > 0 && Instant::now() >= deadline {
                ctx.request_repaint();
                break;
            }
            if event_index == 95 {
                ctx.request_repaint();
            }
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
                SessionEvent::AuthenticationPrompt(prompt) => {
                    if let Some(prompt) = self.login.request(prompt, vault) {
                        self.show_prompt(prompt);
                    }
                    break;
                }
                SessionEvent::Authenticated => {
                    self.authentication = None;
                    self.skip_raw_input |= self.retrying;
                    self.retrying = false;
                    self.ready = true;
                    self.authenticated = true;
                    self.reconnect.connected();
                    self.status = "CONNECTED".into();
                    // Let the app commit a successful manual password even if
                    // the peer closes the shell in this same event batch.
                    ctx.request_repaint();
                    break;
                }
                SessionEvent::Exited(code) => {
                    self.login.reset();
                    self.authentication = None;
                    self.session = None;
                    self.drop_draft();
                    // An interactive password retry may fail or be cancelled.
                    // Do not repeatedly prompt once the attempt has ended.
                    let password_attempt = self.retrying
                        && self
                            .target
                            .as_ref()
                            .is_some_and(|t| t.auth == AuthMethod::Password);
                    self.reconnect.disconnected(
                        !self.demonstrated
                            && !password_attempt
                            && (code.is_none() || code == Some(255)),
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
        let awaiting_password = self.waiting_for_password();
        for bytes in self.terminal.drain_responses() {
            if !awaiting_password && let Some(s) = &self.session {
                let _ = s.send(&bytes);
            }
        }
        if awaiting_password && self.session.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        if self.session.is_none() && self.target.is_some() && self.reconnect.due(now) {
            self.reconnect.begin_attempt();
            self.start(ctx, true);
        }
        if let Some(delay) = self.reconnect.remaining(now) {
            ctx.request_repaint_after(delay.min(Duration::from_secs(1)));
        }
    }

    fn waiting_for_password(&self) -> bool {
        !self.ready
            && self
                .target
                .as_ref()
                .is_some_and(|t| t.auth == AuthMethod::Password)
    }

    fn authentication_dialog(&mut self, ctx: &Context, id: PaneId) {
        let Some(form) = self.authentication.as_mut() else {
            return;
        };
        let edit_id = egui::Id::new(("ssh-auth-answer", id));
        let auth_kind = form.prompt.kind;
        let mut submit = false;
        let mut cancel =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape));
        let frame = station::dialog(ctx, 20);
        let dialog = egui::Modal::new(egui::Id::new(("ssh-auth-modal", id))).frame(frame);
        dialog.show(ctx, |ui| {
            let width = (ctx.content_rect().width() - 70.).clamp(100., 430.);
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 9.;
            ui.spacing_mut().interact_size.y = 34.;
            ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, HAZE);
            let heading = match auth_kind {
                PromptKind::Secret => "SSH sign-in",
                PromptKind::HostKey => "Verify server key",
                PromptKind::Confirm => "Confirm SSH request",
            };
            ui.heading(RichText::new(heading).font(typography::title(ui.ctx(), 21.)));
            ui.label(RichText::new(&self.title).monospace().size(15.).color(MINT));
            egui::ScrollArea::vertical()
                .max_height(110.)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(form.prompt.description.trim()).wrap());
                });
            if auth_kind == PromptKind::Secret {
                // Refuse malformed clipboard payloads wholesale, not partial
                // lines that might otherwise authenticate a different password.
                let rejected = ui.input_mut(|input| {
                    let before = input.events.len();
                    input.events.retain(|e| match e {
                        egui::Event::Text(s)
                        | egui::Event::Paste(s)
                        | egui::Event::Ime(egui::ImeEvent::Commit(s)) => askpass::valid_answer(s),
                        _ => true,
                    });
                    input.events.len() != before
                });
                let entered = ui.memory(|m| m.has_focus(edit_id))
                    && ui.input(|input| {
                        input.events.iter().any(|e| {
                            matches!(e, egui::Event::Key {
                        key: Key::Enter, pressed: true, repeat: false, modifiers, ..
                    } if modifiers.is_none())
                        })
                    });
                let mut out = egui::TextEdit::singleline(&mut *form.answer)
                    .id(edit_id)
                    .password(true)
                    .font(FontId::proportional(16.))
                    .margin(egui::Margin::symmetric(10, 7))
                    .hint_text("Password or code")
                    .desired_width(width)
                    .show(ui);
                // egui's normal undo history stores unmasked input snapshots.
                out.state.clear_undoer();
                out.state.store(ctx, edit_id);
                if form.focus && out.response.interact_rect.is_positive() && ui.is_visible() {
                    out.response.request_focus();
                    form.focus = false;
                }
                let valid = askpass::valid_answer(&form.answer);
                if rejected || !valid {
                    ui.label(
                        RichText::new("Use a single line of up to 900 bytes.").color(layout::ERROR),
                    );
                }
                if let Some(message) = self.login.message {
                    ui.label(RichText::new(message).color(layout::ERROR));
                }
                let hint = if self.login.is_password(&form.prompt) {
                    "A successful password will be saved in the system keyring if available."
                } else {
                    "This answer is not saved or sent to the terminal."
                };
                ui.label(RichText::new(hint).color(SOFT));
                ui.horizontal(|ui| {
                    let click = ui
                        .add_enabled(
                            !rejected && valid,
                            egui::Button::new(
                                RichText::new("Continue").color(layout::ON_ACCENT).size(15.),
                            )
                            .fill(MINT)
                            .min_size(vec2(96., 34.)),
                        )
                        .clicked();
                    submit = !rejected && valid && (entered || click);
                    cancel |= ui.button("Cancel").clicked();
                });
            } else {
                if auth_kind == PromptKind::HostKey {
                    ui.label("Compare the fingerprint with a trusted source before continuing.");
                }
                ui.horizontal(|ui| {
                    cancel |= ui.button("Cancel").clicked();
                    submit = ui
                        .button(if auth_kind == PromptKind::HostKey {
                            "Trust and continue"
                        } else {
                            "Allow"
                        })
                        .clicked();
                });
            }
        });
        if cancel || submit {
            if let Some(mut out) = egui::TextEdit::load_state(ctx, edit_id) {
                out.clear_undoer();
                out.store(ctx, edit_id);
            }
            ctx.memory_mut(|m| m.surrender_focus(edit_id));
            if cancel {
                self.stop();
            } else if let Some(AuthForm { prompt, answer, .. }) = self.authentication.take() {
                self.login.entered(&prompt, &answer);
                prompt.submit(if auth_kind == PromptKind::Secret {
                    answer
                } else {
                    Zeroizing::new("yes".into())
                });
                self.status = "OPENING SSH".into();
                self.focus_terminal = true;
                self.skip_raw_input = true;
            }
            ctx.request_repaint();
        }
    }

    fn pane_controls(
        &mut self,
        ui: &mut Ui,
        view: PaneView,
        actions: &mut Vec<Action>,
        menu: bool,
    ) {
        let PaneView {
            id, multiple, now, ..
        } = view;
        if (multiple || self.target.is_some() || self.demonstrated)
            && ui
                .button(if menu { "Close pane" } else { "×" })
                .on_hover_text("Close this panel")
                .clicked()
        {
            actions.push(Action::Close(id));
            if menu {
                ui.close();
            }
        }
        let scheduled = self.reconnect.remaining(now).is_some();
        if (self.session.is_some() || scheduled)
            && ui
                .button(if self.retrying || scheduled {
                    "Cancel"
                } else {
                    "Stop"
                })
                .on_hover_text("Disconnect and cancel retries")
                .clicked()
        {
            self.stop();
            if menu {
                ui.close();
            }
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
            .on_hover_text("Instant local command line")
            .clicked()
        {
            self.toggle_draft();
            actions.push(Action::Activate(id));
            if menu {
                ui.close();
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, rect: Rect, view: PaneView, actions: &mut Vec<Action>) {
        let PaneView {
            id, active, now, ..
        } = view;
        if rect.width() < 5.0 || rect.height() < 25.0 {
            return;
        }
        let ctx = ui.ctx().clone();
        ui.painter().rect_filled(rect, 0., TERM);
        let header = Rect::from_min_max(
            rect.min,
            pos2(rect.max.x, (rect.min.y + 35.0).min(rect.max.y)),
        );
        let emphasis = motion::highlight(&ctx, ("pane-underline", id), active);
        ui.painter().rect_filled(
            header,
            0,
            layout::PANEL.lerp_to_gamma(layout::SELECTED, emphasis * 0.63),
        );
        ui.painter().rect_stroke(
            rect,
            0,
            (1., HAZE.lerp_to_gamma(MINT, emphasis * 0.47)),
            egui::StrokeKind::Inside,
        );
        if emphasis > 0. {
            let tab = Rect::from_min_size(header.left_top(), vec2(52.0, header.height()));
            station::active_rule(ui, tab, emphasis);
        }
        let header = header.shrink2(vec2(8.0, 2.0));
        ui.scope_builder(
            UiBuilder::new().id_salt(("header", id)).max_rect(header),
            |ui| {
                ui.set_clip_rect(header);
                ui.horizontal_centered(|ui| {
                    let compact = header.width() < 310.;
                    if !compact {
                        let (mark, _) = ui.allocate_exact_size(vec2(8., 10.), Sense::hover());
                        if self.ready {
                            ui.painter().circle_filled(mark.center(), 3., ONLINE);
                        } else {
                            ui.painter().circle_stroke(mark.center(), 3., (1., SOFT));
                        }
                    }
                    let title = format!("{id:02}  {}", self.title);
                    let reserve = if compact { 43. } else { 242. };
                    let max_title = (header.width() - reserve).clamp(16., 300.);
                    let font = FontId::monospace(14.);
                    let text_width = ui
                        .painter()
                        .layout_no_wrap(title.clone(), font.clone(), INK)
                        .size()
                        .x;
                    let title_size = (text_width.ceil() + ui.spacing().button_padding.x * 2. + 2.)
                        .min(max_title);
                    let drag_handle = ui
                        .add_sized(
                            [title_size, 24.],
                            egui::Button::new(RichText::new(&title).font(font).color(if active {
                                MINT
                            } else {
                                INK
                            }))
                            .frame(false)
                            .sense(Sense::click_and_drag())
                            .truncate(),
                        )
                        .on_hover_text(title);
                    if shell::drag_header(drag_handle, id).clicked() {
                        actions.push(Action::Chrome(id));
                    }
                    if header.width() > 610. {
                        ui.label(
                            RichText::new(&self.status)
                                .color(if self.ready { ONLINE } else { SOFT })
                                .monospace()
                                .size(12.),
                        );
                    }
                    ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                        if compact {
                            ui.menu_button("…", |ui| self.pane_controls(ui, view, actions, true))
                                .response
                                .on_hover_text("Pane controls");
                        } else {
                            self.pane_controls(ui, view, actions, false);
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
            self.terminal_focus_id = Some(response.id);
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
            let primary = egui::PointerButton::Primary;
            let (focused, shift, held, pointer, start, t) = ctx.input(|i| {
                (
                    i.focused,
                    i.modifiers.shift,
                    i.pointer.primary_down(),
                    i.pointer.interact_pos(),
                    i.pointer.press_origin(),
                    i.time,
                )
            });
            let selectable = ui.is_enabled() && focused && self.terminal.can_select(shift);
            let dragging = response.dragged_by(primary) && selectable;
            // Bind the anchor once, before applying this frame's wheel delta.
            if dragging
                && response.drag_started_by(primary)
                && let Some(p) = start
            {
                self.terminal.select(content, p, p);
                if !self.drafting {
                    response.request_focus();
                }
                actions.push(Action::Activate(id));
            }
            if ui.is_enabled()
                && focused
                && !self.drafting
                && (dragging || (response.hovered() && !held))
            {
                ctx.input(|i| {
                    for event in &i.events {
                        if let egui::Event::MouseWheel {
                            unit,
                            delta,
                            modifiers,
                        } = event
                            && !modifiers.ctrl
                            && !modifiers.alt
                            && !modifiers.command
                        {
                            self.terminal.wheel(*unit, delta.y, modifiers.shift);
                        }
                    }
                });
            }
            if dragging
                && !self.drafting
                && let Some(p) = pointer
            {
                if self.terminal.edge_scroll(content, p.y, t) {
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
                self.terminal.extend_selection(content, p);
            } else {
                if response.drag_stopped_by(primary)
                    && selectable
                    && let Some(p) = pointer
                {
                    self.terminal.extend_selection(content, p);
                }
                self.terminal.stop_drag();
            }
            let skip_raw_input = std::mem::take(&mut self.skip_raw_input);
            if active
                && !skip_raw_input
                && !self.waiting_for_password()
                && (!self.retrying
                    || self
                        .target
                        .as_ref()
                        .is_some_and(|t| t.auth == AuthMethod::Password))
                && !self.drafting
                && ctx.memory(|m| m.has_focus(response.id))
                && self.session.is_some()
            {
                let events = if ctx.input(|i| i.focused) {
                    #[cfg(target_os = "linux")]
                    egui_winit::mark_terminal_input(&ctx, response.id);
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
                    ctx.input(|i| i.events.clone())
                } else {
                    // The widget still owns keyboard focus, but the window lost it.
                    // Forward only FocusOut, never pending keys, IME or clipboard.
                    ctx.input(|i| {
                        i.events
                            .iter()
                            .filter(|e| matches!(e, egui::Event::WindowFocused(false)))
                            .cloned()
                            .collect()
                    })
                };
                let mut events = events.into_iter().peekable();
                while let Some(evt) = events.next() {
                    // The Linux backend records modifiers at keydown. A
                    // frame can contain several shortcuts and all releases.
                    // Never infer paste authorization from frame-wide state.
                    let bytes = match &evt {
                        egui::Event::Key {
                            key: key @ (Key::C | Key::V),
                            pressed: true,
                            repeat: false,
                            modifiers,
                            ..
                        } if modifiers.ctrl && modifiers.shift && !modifiers.alt => {
                            if *key == Key::C {
                                ctx.copy_text(self.terminal.copy_text());
                                continue;
                            }
                            // The backend emits the paste immediately after
                            // the key. An absent clipboard cannot arm a later
                            // paste or authorize another pane's input.
                            let Some(egui::Event::Paste(text)) =
                                events.next_if(|e| matches!(e, egui::Event::Paste(_)))
                            else {
                                self.input_notice =
                                    Some("The clipboard does not contain text.".into());
                                break;
                            };
                            let Some(paste) = self.terminal.paste(&text) else {
                                self.input_notice=Some("Clipboard text contains control characters or needs bracketed paste.".into());
                                break;
                            };
                            Some(paste)
                        }
                        _ => self.terminal.on_input(&evt),
                    };
                    if let Some(bytes) = bytes
                        && let Some(s) = &self.session
                        && let Err(e) = s.send(&bytes)
                    {
                        // Reject this batch without closing the PTY or
                        // submitting its remainder (such as an Enter key).
                        self.input_notice = Some(e);
                        break;
                    }
                }
            }
            let (offset, history) = self.terminal.history_position();
            if history > 0 && !self.drafting {
                let height = content.height();
                let thumb = (height * f32::from(rows) / (history as f32 + f32::from(rows)))
                    .clamp(10_f32.min(height), height);
                let gutter = Rect::from_min_size(content.right_top(), vec2(8., height));
                let bar = ui
                    .interact(
                        gutter,
                        ui.make_persistent_id(("scrollbar", id)),
                        Sense::click_and_drag(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if (bar.clicked() || bar.dragged_by(primary))
                    && let Some(pos) = bar.interact_pointer_pos()
                {
                    let travel = (height - thumb).max(1.);
                    let fraction = ((pos.y - content.top() - thumb * 0.5) / travel).clamp(0., 1.);
                    let target = ((1. - fraction) * history as f32).round() as i32;
                    self.terminal.scroll(target - offset as i32);
                    response.request_focus();
                    actions.push(Action::Activate(id));
                }
                let offset = self.terminal.history_position().0;
                let top = content.top() + (height - thumb) * (1. - offset as f32 / history as f32);
                if offset > 0 || bar.hovered() || bar.dragged() {
                    ui.painter().vline(
                        content.right() + 4.,
                        top..=top + thumb,
                        (
                            if bar.hovered() || bar.dragged() {
                                5.
                            } else {
                                3.
                            },
                            MINT,
                        ),
                    );
                }
            }
            self.terminal.paint(ui, content);
            if let Some(notice) = self.input_notice.clone() {
                let box_rect =
                    Rect::from_min_size(content.min, vec2(content.width().min(440.), 32.));
                ui.painter().rect_filled(box_rect, 4., PANEL);
                ui.scope_builder(
                    UiBuilder::new()
                        .id_salt(("input-notice", id))
                        .max_rect(box_rect.shrink(5.)),
                    |ui| {
                        ui.set_clip_rect(box_rect);
                        ui.horizontal(|ui| {
                            if ui.small_button("×").on_hover_text("Dismiss").clicked() {
                                self.input_notice = None;
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("Input not sent: {notice}"))
                                        .color(layout::ERROR),
                                )
                                .truncate(),
                            );
                        });
                    },
                );
            }
            if full_content.height() > 75.0 && self.session.is_some() {
                let footer = Rect::from_min_max(
                    pos2(full_content.left(), content.bottom() + 3.0),
                    full_content.max,
                );
                self.draft_footer(ui, footer, view, actions);
            }
            if self.session.is_none() {
                let retry = self.reconnect.remaining(now);
                let label = retry
                    .map(|d| format!("Reconnecting in {}s", d.as_secs().saturating_add(1)))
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
                        ui.heading(
                            RichText::new("Start an SSH session")
                                .font(typography::title(ui.ctx(), 25.))
                                .color(INK),
                        );
                        ui.label(
                            RichText::new("Use a hostname, IP address or an OpenSSH alias.")
                                .color(SOFT),
                        );
                        ui.add_space(8.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.form.label)
                                .hint_text("Alias (required)")
                                .desired_width(width),
                        );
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
                                || (ui.is_enabled()
                                    && host.lost_focus()
                                    && ui.input(|i| i.key_pressed(Key::Enter)));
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
    group: Option<String>,
    auth: AuthMethod,
    password: Zeroizing<String>,
    password_invalid: bool,
}

impl Form {
    fn from_profile(p: &Profile) -> Self {
        Self {
            label: p.alias.clone(),
            host: p.host.clone(),
            user: p.user.clone().unwrap_or_default(),
            port: p.port.map(|p| p.to_string()).unwrap_or_default(),
            identity: p
                .identity
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            group: p.group.clone(),
            auth: p.auth,
            password: Zeroizing::new(String::with_capacity(askpass::MAX_ANSWER)),
            password_invalid: false,
        }
    }

    fn edited_profile(&self) -> Result<Profile, String> {
        let mut profile = self.profile()?;
        if self.auth == AuthMethod::Password {
            if self.password_invalid || !askpass::valid_answer(&self.password) {
                return Err("Use a single-line password of up to 900 bytes.".into());
            }
            if !self.password.is_empty() {
                if Scope::from_profile(&profile).is_none() {
                    return Err("Enter the SSH username to save a password.".into());
                }
                profile.renew_credential()?;
            }
        }
        Ok(profile)
    }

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
        let alias = nonblank(&self.label)
            .ok_or("Enter an alias for this host.")?
            .to_string();
        let identity = if self.auth == AuthMethod::Password {
            None
        } else {
            nonblank(&self.identity).map(Into::into)
        };
        if self.auth == AuthMethod::Key && identity.is_none() {
            return Err("Choose a local SSH key.".into());
        }
        Ok(Profile {
            alias,
            host: host.to_string(),
            user: user.map(str::to_string),
            port,
            identity,
            group: self.group.clone(),
            auth: self.auth,
            credential_id: None,
            starred: false,
            last_connected: None,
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
            label: "Production".into(),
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
            label: "IPv6".into(),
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
                    label: "Example".into(),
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
