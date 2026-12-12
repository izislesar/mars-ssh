use super::*;
use crate::hosts_view::{HostAction, HostDrag, HostDragOrigin, HostRow, HostsView};
use mars_ssh::{
    commands::{Command, Commands},
    keys,
    layout::DockEdge,
    profiles::{self, Profiles},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Screen {
    Hosts,
    Terminal,
    Keys,
    Settings,
}

struct Tab {
    id: u64,
    layout: Layout,
    active: PaneId,
}
struct PaneDrag(PaneId);
enum Editor {
    Host { old: Option<String>, form: Form },
    Group { old: Option<String>, name: String },
    RemoveHost(String),
    RemoveGroup(String),
}
pub(super) enum Action {
    Activate(PaneId),
    Chrome(PaneId),
    Split(PaneId, Axis),
    Close(PaneId),
    Save(Profile),
}

pub(super) struct Mars {
    pub(super) panes: BTreeMap<PaneId, Pane>,
    pub(super) layout: Layout,
    pub(super) active: PaneId,
    next: PaneId,
    pub(super) profiles: Profiles,
    rows: Vec<HostRow>,
    row_index: BTreeMap<String, usize>,
    connected_aliases: BTreeSet<String>,
    pub(super) screen: Screen,
    tabs: Vec<Tab>,
    current_tab: u64,
    hosts: HostsView,
    commands: Commands,
    editor: Option<Editor>,
    editor_error: Option<String>,
    key_paths: Vec<PathBuf>,
    sidebar: bool,
    notice: Option<String>,
    demo_data: bool,
    storage_blocked: bool,
}

impl Mars {
    pub(super) fn with_profiles(profiles: Profiles) -> Self {
        let mut app = Self {
            panes: BTreeMap::from([(1, Pane::new())]),
            layout: Layout::new(1),
            active: 1,
            next: 2,
            profiles,
            rows: vec![],
            row_index: BTreeMap::new(),
            connected_aliases: BTreeSet::new(),
            screen: Screen::Hosts,
            tabs: vec![],
            current_tab: 1,
            hosts: HostsView::default(),
            commands: Commands::default(),
            editor: None,
            editor_error: None,
            key_paths: vec![],
            sidebar: false,
            notice: None,
            demo_data: false,
            storage_blocked: false,
        };
        app.rebuild_rows();
        app
    }
    pub(super) fn new() -> Self {
        match profiles::load() {
            Ok(p) => Self::with_profiles(p),
            Err(e) => {
                let mut app = Self::with_profiles(Profiles::default());
                app.notice = Some(e);
                app.storage_blocked = true;
                app
            }
        }
    }
    pub(super) fn demo_hosts() -> Self {
        let groups = ["Production", "Staging", "Personal"]
            .map(str::to_string)
            .to_vec();
        let data = [
            ("fra-01", "192.0.2.11", "gleb", 22, 0, true),
            ("ams-02", "192.0.2.12", "deploy", 22, 0, true),
            ("nyc-api", "192.0.2.21", "deploy", 22, 0, false),
            ("nyc-db", "192.0.2.22", "admin", 22, 0, false),
            ("stage-api", "198.51.100.11", "deploy", 22, 1, false),
            ("stage-db", "198.51.100.12", "deploy", 22, 1, false),
            ("lab", "203.0.113.10", "gleb", 2222, 2, false),
            ("nas", "203.0.113.20", "gleb", 22, 2, false),
        ];
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let profiles = data
            .into_iter()
            .enumerate()
            .map(|(i, (a, h, u, port, g, starred))| Profile {
                alias: a.into(),
                host: h.into(),
                user: Some(u.into()),
                port: Some(port),
                group: Some(groups[g].clone()),
                starred,
                last_connected: Some(now.saturating_sub(i as u64 * 1800)),
                ..Profile::default()
            })
            .collect();
        let mut app = Self::with_profiles(Profiles { profiles, groups });
        app.demo_data = true;
        app.hosts.select("nyc-api");
        app
    }
    fn persist(&mut self, next: Profiles) -> bool {
        if self.storage_blocked {
            let error="Profile file could not be loaded. Repair it and restart Mars before saving; the existing file was not replaced.".to_owned();
            self.notice = Some(error.clone());
            self.editor_error = Some(error);
            return false;
        }
        if self.demo_data {
            self.profiles = next;
            self.rebuild_rows();
            return true;
        }
        match profiles::save(&next) {
            Ok(()) => {
                self.profiles = next;
                self.rebuild_rows();
                self.notice = None;
                true
            }
            Err(e) => {
                self.notice = Some(e.clone());
                self.editor_error = Some(e);
                false
            }
        }
    }
    fn id(&mut self) -> PaneId {
        let id = self.next;
        self.next += 1;
        id
    }
    fn has_terminals(&self) -> bool {
        self.panes
            .values()
            .any(|p| p.target.is_some() || p.demonstrated)
    }
    fn current_ids(&self) -> Vec<PaneId> {
        pane_ids(&self.layout)
    }
    fn representative(&self, layout: &Layout, active: PaneId) -> &Pane {
        let current = &self.panes[&active];
        if current.target.is_some() || current.demonstrated {
            return current;
        }
        pane_ids(layout)
            .into_iter()
            .filter_map(|id| self.panes.get(&id))
            .find(|pane| pane.target.is_some() || pane.demonstrated)
            .unwrap_or(current)
    }
    fn open_in_empty(&mut self, alias: &str, id: PaneId, ctx: &Context) {
        let Some(p) = self.profiles.get(alias).cloned() else {
            return;
        };
        let Some(pane) = self.panes.get_mut(&id) else {
            return;
        };
        if pane.session.is_some() || pane.target.is_some() || pane.demonstrated {
            return;
        }
        if self.demo_data {
            pane.start_demo(ctx);
            pane.profile_alias = Some(p.alias.clone());
            pane.title = p.alias;
        } else {
            pane.load(&p);
            pane.connect(ctx);
        }
        self.active = id;
        self.change_screen(Screen::Terminal, ctx);
    }
    fn switch_tab(&mut self, id: u64, ctx: &Context) {
        if id != self.current_tab
            && let Some(i) = self.tabs.iter().position(|t| t.id == id)
        {
            let other = self.tabs.remove(i);
            let old = std::mem::replace(&mut self.layout, other.layout);
            self.tabs.push(Tab {
                id: self.current_tab,
                layout: old,
                active: self.active,
            });
            self.current_tab = id;
            self.active = other.active;
        }
        self.change_screen(Screen::Terminal, ctx);
    }
    fn change_screen(&mut self, screen: Screen, ctx: &Context) {
        self.screen = screen;
        self.commands.cancel();
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id)
            }
        });
        if screen == Screen::Terminal
            && let Some(p) = self.panes.get_mut(&self.active)
        {
            if p.drafting {
                p.focus_draft = true;
            } else {
                p.focus_terminal = true;
            }
        }
        if screen == Screen::Keys {
            self.key_paths = if self.demo_data {
                vec![]
            } else {
                keys::discover()
            };
        }
    }
    fn open_host(&mut self, alias: &str, dock: Option<(PaneId, DockEdge)>, ctx: &Context) {
        let Some(p) = self.profiles.get(alias).cloned() else {
            return;
        };
        if self.demo_data {
            // Preview profile names without contacting the demo addresses.
            let new = self.id();
            if let Some((target, edge)) = dock {
                if !self.layout.dock(target, new, edge) {
                    return;
                }
            } else {
                self.start_tab(new);
            }
            let mut pane = Pane::new();
            pane.start_demo(ctx);
            pane.profile_alias = Some(p.alias.clone());
            pane.title = p.alias;
            self.panes.insert(new, pane);
            self.active = new;
            self.change_screen(Screen::Terminal, ctx);
            return;
        }
        let new = self.id();
        if let Some((target, edge)) = dock {
            if !self.layout.dock(target, new, edge) {
                return;
            }
        } else {
            self.start_tab(new);
        }
        let mut pane = Pane::new();
        pane.load(&p);
        pane.connect(ctx);
        self.panes.insert(new, pane);
        self.active = new;
        self.change_screen(Screen::Terminal, ctx);
    }
    fn start_tab(&mut self, id: PaneId) {
        let before = self.current_ids();
        let keep = before.iter().any(|i| {
            self.panes
                .get(i)
                .is_some_and(|p| p.target.is_some() || p.demonstrated)
        });
        let layout = std::mem::replace(&mut self.layout, Layout::new(id));
        if keep {
            self.tabs.push(Tab {
                id: self.current_tab,
                layout,
                active: self.active,
            });
        } else {
            for p in before {
                self.panes.remove(&p);
            }
        }
        self.current_tab = id;
        self.active = id;
    }
    pub(super) fn perform(&mut self, action: Action, ctx: &Context) {
        match action {
            Action::Activate(id) | Action::Chrome(id) => {
                self.active = id;
                if matches!(action, Action::Chrome(_)) {
                    ctx.memory_mut(|m| {
                        if let Some(f) = m.focused() {
                            m.surrender_focus(f)
                        }
                    });
                } else if let Some(p) = self.panes.get_mut(&id)
                    && p.drafting
                {
                    p.focus_draft = true;
                }
            }
            Action::Split(id, axis) => {
                if let Some(a) = self.hosts.selected().map(str::to_string) {
                    let edge = match axis {
                        Axis::Horizontal => DockEdge::Right,
                        Axis::Vertical => DockEdge::Bottom,
                    };
                    self.open_host(&a, Some((id, edge)), ctx);
                } else {
                    let new = self.id();
                    if self.layout.split(id, new, axis) {
                        self.panes.insert(new, Pane::new());
                        self.active = new;
                        self.screen = Screen::Terminal;
                    }
                }
            }
            Action::Close(id) => {
                if self.layout.remove(id) {
                    self.panes.remove(&id);
                    if self.active == id {
                        self.active = self.current_ids()[0];
                    }
                } else if self.current_ids() == [id] {
                    self.panes.remove(&id);
                    if let Some(tab) = self.tabs.pop() {
                        self.layout = tab.layout;
                        self.active = tab.active;
                        self.current_tab = tab.id;
                    } else {
                        let new = self.id();
                        self.layout = Layout::new(new);
                        self.active = new;
                        self.current_tab = new;
                        self.panes.insert(new, Pane::new());
                    }
                    self.change_screen(Screen::Hosts, ctx);
                }
            }
            Action::Save(p) => {
                let mut next = self.profiles.clone();
                let result = next.upsert(None, p);
                if let Err(e) = result {
                    self.notice = Some(e);
                } else {
                    self.persist(next);
                }
            }
        }
    }
    fn rebuild_rows(&mut self) {
        self.rows = self
            .profiles
            .profiles
            .iter()
            .map(|p| HostRow {
                id: p.alias.clone(),
                alias: p.alias.clone(),
                address: p.host.clone(),
                user: p.user.clone().unwrap_or_default(),
                port: p.port,
                group: p.group.clone().unwrap_or_default(),
                starred: p.starred,
                last_used: p.last_connected,
                connected: self.connected_aliases.contains(&p.alias),
            })
            .collect();
        self.row_index = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id.clone(), i))
            .collect();
    }
    fn sync_connected_rows(&mut self) {
        let now: BTreeSet<&str> = self
            .panes
            .values()
            .filter(|pane| pane.ready)
            .filter_map(|pane| pane.profile_alias.as_deref())
            .collect();
        if self.connected_aliases.len() == now.len()
            && now
                .iter()
                .all(|alias| self.connected_aliases.contains(*alias))
        {
            return;
        }
        for alias in &self.connected_aliases {
            if !now.contains(alias.as_str())
                && let Some(i) = self.row_index.get(alias)
            {
                self.rows[*i].connected = false;
            }
        }
        for alias in &now {
            if let Some(i) = self.row_index.get(*alias) {
                self.rows[*i].connected = true;
            }
        }
        self.connected_aliases = now.into_iter().map(str::to_string).collect();
    }
    fn edit_host(&mut self, old: Option<String>, form: Form) {
        self.key_paths = if self.demo_data {
            vec![]
        } else {
            keys::discover()
        };
        self.editor_error = None;
        self.commands.cancel();
        self.editor = Some(Editor::Host { old, form });
    }
    fn host_action(&mut self, action: HostAction, ctx: &Context) {
        match action {
            HostAction::Hosts => self.change_screen(Screen::Hosts, ctx),
            HostAction::Keys => self.change_screen(Screen::Keys, ctx),
            HostAction::Settings => self.change_screen(Screen::Settings, ctx),
            HostAction::Connect(a) => self.open_host(&a, None, ctx),
            HostAction::SplitRight(a) => {
                if self.has_terminals() {
                    self.open_host(&a, Some((self.active, DockEdge::Right)), ctx);
                }
            }
            HostAction::SplitBelow(a) => {
                if self.has_terminals() {
                    self.open_host(&a, Some((self.active, DockEdge::Bottom)), ctx);
                }
            }
            HostAction::NewHost => self.edit_host(None, Form::default()),
            HostAction::Edit(a) => {
                if let Some(p) = self.profiles.get(&a) {
                    let f = Form::from_profile(p);
                    self.edit_host(Some(a), f);
                }
            }
            HostAction::Duplicate(a) => {
                if let Some(p) = self.profiles.get(&a) {
                    let mut f = Form::from_profile(p);
                    f.label = format!("{} copy", p.alias);
                    self.edit_host(None, f);
                }
            }
            HostAction::Delete(a) => self.editor = Some(Editor::RemoveHost(a)),
            HostAction::NewGroup => {
                self.editor = Some(Editor::Group {
                    old: None,
                    name: String::new(),
                })
            }
            HostAction::RenameGroup(name) => {
                self.editor = Some(Editor::Group {
                    old: Some(name.clone()),
                    name,
                })
            }
            HostAction::DeleteGroup(name) => self.editor = Some(Editor::RemoveGroup(name)),
            HostAction::ToggleStar(a) => {
                let mut next = self.profiles.clone();
                if next.toggle_star(&a) {
                    self.persist(next);
                }
            }
        }
    }
    fn run_command(&mut self, cmd: Command, ctx: &Context) {
        self.commands.cancel();
        match cmd {
            Command::AddHost => self.host_action(HostAction::NewHost, ctx),
            Command::FindHost => {
                self.change_screen(Screen::Hosts, ctx);
                self.hosts.focus_search();
            }
            Command::NewGroup => self.host_action(HostAction::NewGroup, ctx),
            Command::EditHost => {
                if let Some(a) = self.hosts.selected().map(str::to_string) {
                    self.host_action(HostAction::Edit(a), ctx)
                }
            }
            Command::SplitRight => {
                if let Some(a) = self.hosts.selected().map(str::to_string) {
                    self.host_action(HostAction::SplitRight(a), ctx)
                }
            }
            Command::SplitBelow => {
                if let Some(a) = self.hosts.selected().map(str::to_string) {
                    self.host_action(HostAction::SplitBelow(a), ctx)
                }
            }
            Command::Draft => {
                if self.has_terminals() {
                    self.change_screen(Screen::Terminal, ctx);
                    if let Some(p) = self.panes.get_mut(&self.active) {
                        p.toggle_draft();
                    }
                }
            }
        }
    }
    fn take_commands(&mut self, ctx: &Context) -> Option<Command> {
        let focused = ctx.memory(|m| m.focused());
        let terminal_lock = self.screen == Screen::Terminal
            && self.panes.get(&self.active).is_some_and(|p| {
                p.drafting
                    || p.focus_terminal
                    || focused.is_some() && focused == p.terminal_focus_id
            });
        let allowed = self.editor.is_none()
            && !terminal_lock
            && !egui::Popup::is_any_open(ctx)
            && (!ctx.wants_keyboard_input() || self.commands.active());
        ctx.input_mut(|input| self.commands.input(&mut input.events, allowed))
    }
    fn draw_editor(&mut self, ctx: &Context) {
        let Some(mut editor) = self.editor.take() else {
            return;
        };
        let mut keep = true;
        let mut commit = false;
        let heading = match &editor {
            Editor::Host { old: Some(_), .. } => "Edit host",
            Editor::Host { .. } => "Add host",
            Editor::Group { old: Some(_), .. } => "Rename group",
            Editor::Group { .. } => "New group",
            Editor::RemoveHost(_) => "Remove host",
            Editor::RemoveGroup(_) => "Remove group",
        };
        egui::SidePanel::right("host-editor")
            .default_width(345.0)
            .min_width(290.0)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| {
                ui.heading(heading);
                ui.add_space(12.);
                let body_height = (ui.available_height() - 76.).max(60.);
                egui::ScrollArea::vertical()
                    .id_salt("host-editor-fields")
                    .max_height(body_height)
                    .show(ui, |ui| match &mut editor {
                        Editor::Host { form, .. } => {
                            form_text(ui, "Alias", &mut form.label, "e.g. fra-01");
                            form_text(ui, "Address", &mut form.host, "Hostname or IP address");
                            form_text(ui, "User", &mut form.user, "SSH configuration default");
                            form_text(ui, "Port", &mut form.port, "22");
                            ui.label("Group");
                            egui::ComboBox::from_id_salt("group-field")
                                .selected_text(form.group.as_deref().unwrap_or("Ungrouped"))
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut form.group, None, "Ungrouped");
                                    for group in &self.profiles.groups {
                                        ui.selectable_value(
                                            &mut form.group,
                                            Some(group.clone()),
                                            group,
                                        );
                                    }
                                });
                            ui.add_space(8.);
                            ui.label("Authentication");
                            ui.horizontal_wrapped(|ui| {
                                ui.selectable_value(&mut form.auth, AuthMethod::Auto, "SSH config");
                                ui.selectable_value(&mut form.auth, AuthMethod::Key, "SSH key");
                                ui.selectable_value(
                                    &mut form.auth,
                                    AuthMethod::Password,
                                    "Password",
                                );
                            });
                            if form.auth == AuthMethod::Password {
                                ui.label(
                                    RichText::new(
                                        "Enter the password in the SSH terminal. It is not saved.",
                                    )
                                    .color(SOFT),
                                );
                            } else {
                                form_text(
                                    ui,
                                    "Identity file",
                                    &mut form.identity,
                                    "Local private-key path",
                                );
                                egui::ComboBox::from_id_salt("identity-picker")
                                    .selected_text("Pick a key from ~/.ssh")
                                    .show_ui(ui, |ui| {
                                        if self.key_paths.is_empty() {
                                            ui.label("No local key candidates found");
                                        }
                                        for p in &self.key_paths {
                                            let key =
                                                p.file_name().unwrap_or_default().to_string_lossy();
                                            if ui
                                                .button(key)
                                                .on_hover_text(p.to_string_lossy())
                                                .clicked()
                                            {
                                                form.identity = p.to_string_lossy().into_owned();
                                                form.auth = AuthMethod::Key;
                                            }
                                        }
                                    });
                            }
                        }
                        Editor::Group { name, .. } => {
                            form_text(ui, "Group name", name, "e.g. Production")
                        }
                        Editor::RemoveHost(a) => {
                            ui.label(format!(
                                "Remove {a} from saved hosts? Existing sessions stay open."
                            ));
                        }
                        Editor::RemoveGroup(a) => {
                            ui.label(format!("Remove {a}? Its hosts move to Ungrouped."));
                        }
                    });
                if let Some(error) = &self.editor_error {
                    ui.label(RichText::new(error).color(layout::ERROR));
                }
                ui.add_space(14.);
                ui.horizontal(|ui| {
                    commit = ui
                        .button(
                            RichText::new(
                                if matches!(editor, Editor::RemoveHost(_) | Editor::RemoveGroup(_))
                                {
                                    "Remove"
                                } else {
                                    "Save"
                                },
                            )
                            .strong(),
                        )
                        .clicked();
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            });
        if commit {
            let mut next = self.profiles.clone();
            let result = match &editor {
                Editor::Host { old, form } => {
                    form.profile().and_then(|p| next.upsert(old.as_deref(), p))
                }
                Editor::Group {
                    old: Some(old),
                    name,
                } => next.rename_group(old, name),
                Editor::Group { old: None, name } => next.add_group(name),
                Editor::RemoveHost(a) => {
                    next.remove(a);
                    Ok(())
                }
                Editor::RemoveGroup(a) => next.remove_group(a),
            };
            match result {
                Ok(()) if self.persist(next) => {
                    if let Editor::Host { old, form } = &editor {
                        self.hosts.select(form.label.trim());
                        if let Some(old) = old {
                            for pane in self.panes.values_mut() {
                                if pane.profile_alias.as_ref() == Some(old) {
                                    pane.profile_alias = Some(form.label.trim().into());
                                    pane.title = form.label.trim().into();
                                    pane.form.label = form.label.trim().into();
                                }
                            }
                        }
                    }
                    if let Editor::RemoveHost(alias) = &editor {
                        for pane in self.panes.values_mut() {
                            if pane.profile_alias.as_ref() == Some(alias) {
                                pane.profile_alias = None;
                            }
                        }
                    }
                    keep = false;
                }
                Ok(()) => {}
                Err(error) => self.editor_error = Some(error),
            }
        }
        self.editor = keep.then_some(editor);
        if !keep {
            self.editor_error = None;
        }
    }
}

fn pane_ids(layout: &Layout) -> Vec<PaneId> {
    fn walk(t: &Layout, ids: &mut Vec<PaneId>) {
        match t {
            Layout::Pane(id) => ids.push(*id),
            Layout::Split { children, .. } => {
                for c in children.iter() {
                    walk(c, ids);
                }
            }
        }
    }
    let mut ids = vec![];
    walk(layout, &mut ids);
    ids
}

fn form_text(ui: &mut Ui, label: &str, value: &mut String, hint: &str) {
    ui.label(RichText::new(label).size(13.));
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    );
    ui.add_space(8.);
}

pub(super) fn load_fonts(ctx: &Context) {
    let mut defs = egui::FontDefinitions::default();
    for (var, name, family) in [
        (
            "MARS_SSH_UI_FONT",
            "Mars UI",
            egui::FontFamily::Proportional,
        ),
        (
            "MARS_SSH_MONO_FONT",
            "Mars Mono",
            egui::FontFamily::Monospace,
        ),
    ] {
        if let Some(path) = std::env::var_os(var)
            && let Ok(meta) = std::fs::metadata(&path)
            && meta.is_file()
            && meta.len() <= 16 * 1024 * 1024
            && let Ok(data) = std::fs::read(path)
            && (data.starts_with(&[0, 1, 0, 0]) || data.starts_with(b"OTTO"))
        {
            defs.font_data
                .insert(name.into(), Arc::new(egui::FontData::from_owned(data)));
            defs.families
                .entry(family)
                .or_default()
                .insert(0, name.into());
        }
    }
    ctx.set_fonts(defs);
}

impl eframe::App for Mars {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let mut auth = vec![];
        let per_pane_budget = Duration::from_micros(4500 / self.panes.len().max(1) as u64);
        for pane in self.panes.values_mut() {
            pane.tick(ctx, now, per_pane_budget);
            if std::mem::take(&mut pane.authenticated)
                && let Some(alias) = &pane.profile_alias
            {
                auth.push(alias.clone());
            }
        }
        if !auth.is_empty() {
            let mut next = self.profiles.clone();
            let mut changed = false;
            for a in auth {
                changed |= next.mark_connected(&a);
            }
            if changed {
                self.persist(next);
            }
        }
        if let Some(cmd) = self.take_commands(ctx) {
            self.run_command(cmd, ctx);
        }
        let chrome_blocked = self.editor.is_some() || self.commands.active();
        let mut screen = None;
        let mut tab = None;
        let mut actions = vec![];
        let mut tab_rows: Vec<(u64, String, bool)> = self
            .tabs
            .iter()
            .map(|t| {
                let p = self.representative(&t.layout, t.active);
                (t.id, p.title.clone(), p.ready)
            })
            .collect();
        let p = self.representative(&self.layout, self.active);
        if p.target.is_some() || p.demonstrated || self.screen == Screen::Terminal {
            tab_rows.push((self.current_tab, p.title.clone(), p.ready));
        }
        tab_rows.sort_by_key(|r| r.0);
        let narrow = ctx.content_rect().width() < 960.;
        egui::TopBottomPanel::top("mars-tabs")
            .exact_height(50.)
            .frame(
                egui::Frame::new()
                    .fill(TERM)
                    .stroke(egui::Stroke::new(1.0_f32, HAZE))
                    .inner_margin(egui::Margin::symmetric(16, 0)),
            )
            .show(ctx, |ui| {
                if chrome_blocked {
                    ui.disable();
                }
                let bar_bottom = ui.max_rect().bottom() - 2.;
                ui.horizontal_centered(|ui| {
                    if narrow
                        && ui
                            .button("Hosts tree")
                            .on_hover_text("Toggle host tree")
                            .clicked()
                    {
                        self.sidebar = !self.sidebar;
                    }
                    ui.label(RichText::new("Mars-SSH").monospace().size(17.).color(INK));
                    ui.add_space(11.);
                    ui.separator();
                    if tab_button(ui, "Hosts", self.screen == Screen::Hosts, None, bar_bottom) {
                        screen = Some(Screen::Hosts);
                    }
                    let width = (ui.available_width() - 98.).max(60.);
                    egui::ScrollArea::horizontal()
                        .id_salt("tab-scroll")
                        .max_width(width)
                        .show(ui, |ui| {
                            ui.horizontal_centered(|ui| {
                                for (id, name, on) in &tab_rows {
                                    ui.separator();
                                    if tab_button(
                                        ui,
                                        name,
                                        self.screen == Screen::Terminal && *id == self.current_tab,
                                        Some(*on),
                                        bar_bottom,
                                    ) {
                                        tab = Some(*id);
                                    }
                                }
                                if ui
                                    .button("+")
                                    .on_hover_text("Choose another host")
                                    .clicked()
                                {
                                    screen = Some(Screen::Hosts);
                                }
                            });
                        });
                    ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                        if split_control(ui, Axis::Vertical, self.has_terminals()).clicked() {
                            actions.push(Action::Split(self.active, Axis::Vertical));
                        }
                        if split_control(ui, Axis::Horizontal, self.has_terminals()).clicked() {
                            actions.push(Action::Split(self.active, Axis::Horizontal));
                        }
                    });
                });
            });
        if let Some(s) = screen {
            self.change_screen(s, ctx);
        }
        if let Some(id) = tab {
            self.switch_tab(id, ctx);
        }
        egui::TopBottomPanel::bottom("mars-status")
            .exact_height(40.)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, HAZE))
                    .inner_margin(egui::Margin::symmetric(18, 0)),
            )
            .show(ctx, |ui| {
                if chrome_blocked {
                    ui.disable();
                }
                ui.horizontal_centered(|ui| {
                    let count = self.panes.values().filter(|p| p.ready).count();
                    ui.label(
                        RichText::new(format!("{count} active sessions"))
                            .monospace()
                            .size(13.),
                    );
                    if let Some(e) = &self.notice {
                        ui.label(RichText::new(e).color(layout::ERROR));
                    }
                    ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                        if ui.button("Space  Commands").clicked() {
                            self.commands.arm();
                        }
                    });
                });
            });
        self.draw_editor(ctx);
        self.sync_connected_rows();
        self.hosts.set_groups(&self.profiles.groups);
        let split = self
            .panes
            .get(&self.active)
            .filter(|p| p.session.is_some() || p.target.is_some())
            .map(|p| p.title.clone());
        self.hosts.set_split_target(split);
        let mut host_action = None;
        if !narrow || (self.sidebar && self.editor.is_none()) {
            egui::SidePanel::left("mars-host-tree")
                .exact_width(if narrow { 220. } else { 264. })
                .frame(
                    egui::Frame::new()
                        .fill(PANEL)
                        .stroke(egui::Stroke::new(1.0_f32, HAZE)),
                )
                .show(ctx, |ui| {
                    if chrome_blocked {
                        ui.disable();
                    }
                    host_action = self.hosts.sidebar(ui, &self.rows);
                });
        }
        let mut host_drop = None;
        let mut fill_empty = None;
        let mut swap = None;
        let pane_count = self.current_ids().len();
        let modal = self.editor.is_some() || self.commands.active();
        egui::CentralPanel::default().frame(egui::Frame::new().fill(TERM)).show(ctx,|ui|{
            let work=ui.available_rect_before_wrap();
            match self.screen{
                Screen::Hosts=>{
                    if modal {ui.disable();}
                    if let Some(a)=self.hosts.table(ui,&self.rows){host_action=Some(a);}
                    if !modal && !self.has_terminals() && let Some(payload)=egui::DragAndDrop::payload::<HostDrag>(ctx)
                        && payload.1==HostDragOrigin::Tree
                        && ctx.input(|i|i.pointer.latest_pos()).is_some_and(|p|work.contains(p))
                    {
                        layout::paint_drop_preview(ui,work.shrink(5.));
                        if ctx.input(|i|i.pointer.any_released()) {
                            egui::DragAndDrop::clear_payload(ctx);host_drop=Some((payload.0.clone(),None));
                        }
                    }
                }
                Screen::Terminal=>{
                    if modal {ui.disable();}
                    let mut rects=vec![];
                    let active=self.active;
                    let panes=&mut self.panes;
                    self.layout.draw(ui,work.shrink(3.),|ui,rect,id|{
                        rects.push((id,rect));
                        if let Some(pane)=panes.get_mut(&id){pane.ui(ui,rect,PaneView{id,active:id==active&&!modal,multiple:pane_count>1,now},&mut actions);}
                    });
                    if !modal && let Some(point)=ctx.input(|i|i.pointer.latest_pos())
                        && let Some((id,rect))=layout::pane_at(&rects,point)
                    {
                        if let Some(payload)=egui::DragAndDrop::payload::<HostDrag>(ctx) {
                            let occupied=self.panes.get(&id).is_some_and(|p|p.session.is_some()||p.target.is_some()||p.demonstrated);
                            let edge=DockEdge::at(rect,point);
                            if !occupied||edge.is_some() {
                                layout::paint_drop_preview(ui,if occupied{edge.unwrap().preview(rect)}else{rect});
                                if ctx.input(|i|i.pointer.any_released()){
                                    egui::DragAndDrop::clear_payload(ctx);
                                    if occupied {host_drop=Some((payload.0.clone(),edge.map(|e|(id,e))));}
                                    else {fill_empty=Some((payload.0.clone(),id));}
                                }
                            }
                        } else if let Some(payload)=egui::DragAndDrop::payload::<PaneDrag>(ctx) && payload.0!=id {
                            layout::paint_drop_preview(ui,rect);
                            if ctx.input(|i|i.pointer.any_released()) {egui::DragAndDrop::clear_payload(ctx);swap=Some((payload.0,id));}
                        }
                    }
                }
                Screen::Keys|Screen::Settings=>{
                    ui.add_space(17.);
                    ui.indent("settings-inset",|ui|{
                        if self.screen==Screen::Keys{
                            ui.heading("Key manager");
                            ui.label("Local key paths from ~/.ssh. No key material is stored here.");
                            if ui.button("Refresh").clicked(){self.key_paths=if self.demo_data { vec![] } else { keys::discover() };}
                            for p in &self.key_paths {ui.label(RichText::new(p.to_string_lossy()).monospace());}
                        } else {
                            ui.heading("Settings");
                            ui.label("Terminal sessions use OpenSSH and Alacritty’s terminal engine.");
                            ui.label("Space opens commands outside terminal and text inputs.");
                            ui.label("Ctrl+Shift+C / V copy and paste. OpenSSH passwords are never saved.");
                            ui.label("Optional licensed fonts can be selected with MARS_SSH_UI_FONT and MARS_SSH_MONO_FONT.");
                        }
                    });
                }
            }
        });
        if let Some(a) = host_action {
            self.host_action(a, ctx);
        }
        if let Some((alias, dock)) = host_drop {
            self.open_host(&alias, dock, ctx);
        }
        if let Some((alias, id)) = fill_empty {
            self.open_in_empty(&alias, id, ctx);
        }
        if let Some((a, b)) = swap {
            self.layout.swap(a, b);
        }
        for a in actions {
            self.perform(a, ctx);
        }
        if self.commands.active() {
            let mut picked = None;
            egui::Window::new("Commands")
                .anchor(egui::Align2::CENTER_CENTER, [0., 0.])
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    for (key, cmd) in Command::ALL {
                        let title = match cmd {
                            Command::AddHost => "Add host",
                            Command::FindHost => "Find host",
                            Command::EditHost => "Edit host",
                            Command::NewGroup => "New group",
                            Command::SplitRight => "Split right",
                            Command::SplitBelow => "Split below",
                            Command::Draft => "Local command draft",
                        };
                        if ui.button(format!("{}    {title}", key.name())).clicked() {
                            picked = Some(cmd);
                        }
                    }
                    ui.label(RichText::new("Esc to close").color(SOFT));
                });
            if let Some(cmd) = picked {
                self.run_command(cmd, ctx);
            }
        }
    }
}

fn tab_button(
    ui: &mut Ui,
    name: &str,
    active: bool,
    connected: Option<bool>,
    bar_bottom: f32,
) -> bool {
    let area = ui.horizontal_centered(|ui| {
        if let Some(on) = connected {
            let (dot, _) = ui.allocate_exact_size(vec2(10., 10.), Sense::hover());
            ui.painter()
                .circle_filled(dot.center(), 4., if on { ONLINE } else { HAZE });
        }
        let width = ui
            .fonts_mut(|f| {
                f.layout_no_wrap(name.into(), FontId::monospace(16.), INK)
                    .size()
                    .x
                    + 14.
            })
            .clamp(35., 160.);
        ui.add_sized(
            [width, 28.],
            egui::Button::new(RichText::new(name).monospace().size(16.))
                .frame(false)
                .truncate(),
        )
        .on_hover_text(name)
    });
    let r = area.response.rect;
    if active {
        ui.painter().line_segment(
            [pos2(r.left(), bar_bottom), pos2(r.right(), bar_bottom)],
            egui::Stroke::new(3.0_f32, MINT),
        );
    }
    area.inner.clicked()
}

fn split_control(ui: &mut Ui, axis: Axis, enabled: bool) -> egui::Response {
    let title = match axis {
        Axis::Horizontal => "Split right",
        Axis::Vertical => "Split below",
    };
    let response = ui
        .add_enabled(enabled, egui::Button::new("").min_size(vec2(34., 31.)))
        .on_hover_text(title)
        .on_disabled_hover_text("Open a session first");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, title));
    let rect = Rect::from_center_size(response.rect.center(), vec2(19., 16.));
    let stroke = egui::Stroke::new(
        1.45_f32,
        if enabled {
            INK
        } else {
            SOFT.gamma_multiply(0.7)
        },
    );
    ui.painter()
        .rect_stroke(rect, 1., stroke, egui::StrokeKind::Inside);
    match axis {
        Axis::Horizontal => ui.painter().vline(rect.center().x, rect.y_range(), stroke),
        Axis::Vertical => ui.painter().hline(rect.x_range(), rect.center().y, stroke),
    };
    response
}

pub(super) fn drag_header(response: egui::Response, id: PaneId) -> egui::Response {
    response.dnd_set_drag_payload(PaneDrag(id));
    response
}
