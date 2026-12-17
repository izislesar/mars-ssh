use super::*;
use crate::hosts_view::{HostAction, HostRow, HostsView};
use mars_ssh::{
    commands::{Command, Commands},
    keys,
    layout::DockEdge,
    profiles::{self, Profiles},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Screen {
    Hosts,
    Terminal,
    Keys,
    Settings,
}

pub(super) const EDITOR_WIDTH: f32 = 408.;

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
    Navigate(PaneId),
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
    workspace_view: workspace_view::View,
    hosts: HostsView,
    commands: Commands,
    picker: Option<picker::SplitPicker>,
    editor: Option<Editor>,
    closing_editor: Option<Editor>,
    editor_epoch: u64,
    editor_focus_first: bool,
    pane_revision: u64,
    pub(super) reduce_motion: bool,
    editor_error: Option<String>,
    key_paths: Vec<PathBuf>,
    sidebar: bool,
    notice: Option<String>,
    vault: Vault,
    keyring_warning: Option<&'static str>,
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
            workspace_view: workspace_view::View::Split,
            hosts: HostsView::default(),
            commands: Commands::default(),
            picker: None,
            editor: None,
            closing_editor: None,
            editor_epoch: 0,
            editor_focus_first: false,
            pane_revision: 0,
            reduce_motion: std::env::var_os("MARS_SSH_REDUCE_MOTION").is_some_and(|x| x == "1"),
            editor_error: None,
            key_paths: vec![],
            sidebar: false,
            notice: None,
            vault: Vault::default(),
            keyring_warning: None,
            demo_data: false,
            storage_blocked: false,
        };
        app.rebuild_rows();
        app
    }
    pub(super) fn configure_catalog(&mut self, cards: bool) {
        self.hosts.start_in_gallery(cards);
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
    #[cfg(test)]
    pub(super) fn empty_demo() -> Self {
        let mut app = Self::with_profiles(Profiles::default());
        app.demo_data = true;
        app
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
        match profiles::save(&self.profiles, &next) {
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
        self.pane_revision = self.pane_revision.wrapping_add(1);
        self.change_screen(Screen::Terminal, ctx);
    }
    /// Navigate only. A stale selection must never open a new connection.
    /// Prefer the active pane, then its siblings, then parked tabs.
    fn resume_session(&mut self, alias: &str, ctx: &Context) {
        let find = |layout: &Layout, active: PaneId| {
            std::iter::once(active).chain(pane_ids(layout)).find(|id| {
                self.panes
                    .get(id)
                    .is_some_and(|p| p.ready && p.profile_alias.as_deref() == Some(alias))
            })
        };
        if let Some(id) = find(&self.layout, self.active) {
            self.active = id;
            self.change_screen(Screen::Terminal, ctx);
        } else if let Some((index, id)) = self
            .tabs
            .iter()
            .enumerate()
            .find_map(|(i, tab)| find(&tab.layout, tab.active).map(|id| (i, id)))
        {
            self.tabs[index].active = id;
            self.switch_tab(self.tabs[index].id, ctx);
        }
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
    fn close_tab(&mut self, id: u64, ctx: &Context) {
        if id != self.current_tab {
            if let Some(i) = self.tabs.iter().position(|tab| tab.id == id) {
                let tab = self.tabs.remove(i);
                for pane in pane_ids(&tab.layout) {
                    self.panes.remove(&pane);
                }
                if self.screen == Screen::Terminal {
                    self.change_screen(Screen::Terminal, ctx);
                }
            }
            return;
        }
        let was_terminal = self.screen == Screen::Terminal;
        for pane in self.current_ids() {
            self.panes.remove(&pane);
        }
        if let Some(i) = self
            .tabs
            .iter()
            .enumerate()
            .min_by_key(|(_, tab)| (tab.id.abs_diff(id), tab.id))
            .map(|(i, _)| i)
        {
            let neighbor = self.tabs.remove(i);
            self.current_tab = neighbor.id;
            self.layout = neighbor.layout;
            self.active = neighbor.active;
            if was_terminal {
                self.change_screen(Screen::Terminal, ctx);
            }
        } else {
            let fresh = self.id();
            self.current_tab = fresh;
            self.layout = Layout::new(fresh);
            self.active = fresh;
            self.panes.insert(fresh, Pane::new());
            if was_terminal {
                self.change_screen(Screen::Hosts, ctx);
            }
        }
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
            p.skip_raw_input = true;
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
            if dock.is_some() {
                self.pane_revision = self.pane_revision.wrapping_add(1);
            }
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
        if dock.is_some() {
            self.pane_revision = self.pane_revision.wrapping_add(1);
        }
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
            Action::Navigate(id) => {
                if self.current_ids().contains(&id) && self.active != id {
                    self.active = id;
                    self.change_screen(Screen::Terminal, ctx);
                }
            }
            Action::Split(id, axis) => {
                self.workspace_view = workspace_view::View::Split;
                let new = self.id();
                if self.layout.split(id, new, axis) {
                    self.panes.insert(new, Pane::new());
                    self.active = new;
                    self.pane_revision = self.pane_revision.wrapping_add(1);
                    self.change_screen(Screen::Terminal, ctx);
                }
            }
            Action::Close(id) => {
                if self.layout.remove(id) {
                    self.panes.remove(&id);
                    self.pane_revision = self.pane_revision.wrapping_add(1);
                    if self.active == id {
                        self.active = self.current_ids()[0];
                        self.change_screen(Screen::Terminal, ctx);
                    }
                } else if self.current_ids() == [id] {
                    self.close_tab(self.current_tab, ctx);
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
    fn show_editor(&mut self, editor: Editor) {
        self.editor_epoch = self.editor_epoch.wrapping_add(1);
        self.editor_focus_first = true;
        self.editor_error = None;
        self.closing_editor = None;
        self.commands.cancel();
        self.editor = Some(editor);
    }
    fn finish_editor(&mut self, mut editor: Editor, ctx: &Context) {
        // Never keep a secret alive through the disabled closing animation.
        if let Editor::Host { form, .. } = &mut editor {
            form.password = Zeroizing::default();
        }
        self.editor_error = None;
        self.closing_editor = Some(editor);
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id)
            }
        });
        if self.screen == Screen::Terminal
            && let Some(pane) = self.panes.get_mut(&self.active)
        {
            pane.skip_raw_input = true;
            if pane.drafting {
                pane.focus_draft = true;
            } else {
                pane.focus_terminal = true;
            }
        }
        ctx.request_repaint();
    }
    fn edit_host(&mut self, old: Option<String>, form: Form) {
        self.key_paths = if self.demo_data {
            vec![]
        } else {
            keys::discover()
        };
        self.show_editor(Editor::Host { old, form });
    }
    fn host_action(&mut self, action: HostAction, ctx: &Context) {
        match action {
            HostAction::Hosts => self.change_screen(Screen::Hosts, ctx),
            HostAction::Keys => self.change_screen(Screen::Keys, ctx),
            HostAction::Settings => self.change_screen(Screen::Settings, ctx),
            HostAction::Connect(a) => self.open_host(&a, None, ctx),
            HostAction::Resume(a) => self.resume_session(&a, ctx),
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
            HostAction::Delete(a) => self.show_editor(Editor::RemoveHost(a)),
            HostAction::NewGroup => self.show_editor(Editor::Group {
                old: None,
                name: String::new(),
            }),
            HostAction::RenameGroup(name) => self.show_editor(Editor::Group {
                old: Some(name.clone()),
                name,
            }),
            HostAction::DeleteGroup(name) => self.show_editor(Editor::RemoveGroup(name)),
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
            Command::SplitRight => self.begin_picker(Some(Axis::Horizontal), ctx),
            Command::SplitBelow => self.begin_picker(Some(Axis::Vertical), ctx),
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
    fn can_split(&self) -> bool {
        self.screen == Screen::Terminal
            && self
                .panes
                .get(&self.active)
                .is_some_and(|p| p.target.is_some() || p.demonstrated || p.session.is_some())
    }
    fn begin_picker(&mut self, axis: Option<Axis>, ctx: &Context) {
        if self.screen != Screen::Terminal
            || self.editor.is_some()
            || self.can_split() != axis.is_some()
        {
            return;
        }
        self.commands.cancel();
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id)
            }
        });
        self.picker = Some(picker::SplitPicker::new(self.active, axis));
    }
    fn draw_picker(&mut self, ctx: &Context) {
        let Some(mut picker) = self.picker.take() else {
            return;
        };
        let id = picker.target;
        if self.screen != Screen::Terminal
            || self.active != id
            || !self.current_ids().contains(&id)
            || self.can_split() != picker.axis.is_some()
        {
            return;
        }
        let pane = &self.panes[&id];
        let choice = picker.draw(ctx, &self.rows, &pane.title, pane.profile_alias.as_deref());
        match choice {
            None => self.picker = Some(picker),
            Some(picker::Pick::Cancel) => self.change_screen(Screen::Terminal, ctx),
            Some(picker::Pick::Blank) => {
                if let Some(axis) = picker.axis {
                    self.perform(Action::Split(id, axis), ctx);
                }
            }
            Some(picker::Pick::Host(alias)) => match picker.axis {
                Some(axis) => {
                    let edge = match axis {
                        Axis::Horizontal => DockEdge::Right,
                        Axis::Vertical => DockEdge::Bottom,
                    };
                    self.workspace_view = workspace_view::View::Split;
                    self.open_host(&alias, Some((id, edge)), ctx);
                }
                None => self.open_in_empty(&alias, id, ctx),
            },
        }
    }
    fn take_commands(&mut self, ctx: &Context) -> Option<(Command, String)> {
        if self.picker.is_some() {
            return None;
        }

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
        let mut initial = String::new();
        ctx.input_mut(|input| {
            self.commands
                .input_with_editor_text(&mut input.events, allowed, Some(&mut initial))
        })
        .map(|cmd| (cmd, initial))
    }
    fn settings_panel(&mut self, ui: &mut Ui) {
        let keys = self.screen == Screen::Keys;
        let width = (ui.available_width() - 50.).clamp(170., 720.);
        egui::ScrollArea::vertical().id_salt(("preferences",self.screen as u8)).show(ui,|ui|{
            egui::Frame::new().fill(layout::BG).inner_margin(24).show(ui,|ui|{
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y=11.;
                let title=if keys {"Key manager"}else{"Settings"};
                ui.label(RichText::new("LOCAL WORKSPACE").monospace().size(11.).color(SOFT));
                ui.label(RichText::new(title).font(typography::title(ui.ctx(),28.)).color(INK));
                let section=|ui:&mut Ui,name:&str|{
                    ui.add_space(8.);
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 31.), Sense::hover());
                    ui.painter().rect_filled(r, station::RADIUS, layout::PANEL);
                    ui.painter().hline(r.x_range(), r.top() + 0.5, (1., HAZE));
                    ui.painter().text(r.left_center() + vec2(9., 0.), egui::Align2::LEFT_CENTER, name, FontId::monospace(12.), MINT);
                };
                if keys {
                    section(ui,"LOCAL IDENTITIES");
                    ui.label("Paths from ~/.ssh. Keys stay on this computer.");
                    if ui.button("Refresh").clicked() {
                        self.key_paths=if self.demo_data{vec![]}else{keys::discover()};
                    }
                    if self.key_paths.is_empty(){ui.label(RichText::new("No identities found").color(SOFT));}
                    for path in &self.key_paths {
                        ui.add(egui::Label::new(RichText::new(path.to_string_lossy()).monospace()).truncate()).on_hover_text(path.to_string_lossy());
                    }
                } else {
                    section(ui,"APPEARANCE");
                    ui.checkbox(&mut self.reduce_motion, "Reduce motion").on_hover_text("Disable animated transitions for this session");
                    if let Some(faces)=typography::faces(ui.ctx()){
                        ui.label(format!("Interface   /   {}",faces.ui));
                        ui.monospace(format!("Terminal    /   {}",faces.mono));
                    }
                    ui.label(RichText::new("Override font paths with MARS_SSH_UI_FONT and MARS_SSH_MONO_FONT.").color(SOFT));
                    section(ui,"SCROLLBACK");
                    ui.label("Scroll or drag a selection to either edge. Each pane holds up to 10,000 lines.");
                    ui.monospace("Shift + PgUp / PgDn    Move one page");
                    ui.monospace("Shift + Home / End     First line / live");
                    ui.monospace("Esc                    Resume live output");
                    section(ui,"KEYBOARD");
                    ui.label("Space opens commands outside terminal and text inputs.");
                    ui.label("Ctrl+Shift+C / V copy and paste.");
                    section(ui,"RUNTIME");
                    ui.label("OpenSSH sessions use the Alacritty terminal engine. Saved passwords use the system keyring.");
                }
            });
        });
    }
    fn draw_editor(&mut self, ctx: &Context) {
        let open = self.editor.is_some();
        let progress = motion::slide(ctx, "host-editor-slide", open);
        if !open && progress <= 0.0 {
            self.closing_editor = None;
            return;
        }
        // Keep a disabled visual sheet while it slides out; it never
        // changes the space allocated to the terminal or its PTY grid.
        let Some(mut editor) = (if open {
            self.editor.take()
        } else {
            self.closing_editor.take()
        }) else {
            return;
        };
        // Keyboard ownership starts when the editor opens, not when it becomes visible.
        let focus_first = open && std::mem::take(&mut self.editor_focus_first);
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
        let viewport = ctx.content_rect();
        let width = (viewport.width() - 32.).clamp(280., EDITOR_WIDTH);
        let y = viewport.top() + 52.;
        let height = (viewport.bottom() - 42. - y).max(130.);
        let x = viewport.right() - width * progress;
        let sheet = Rect::from_min_size(pos2(x, y), vec2(width, height));
        // A foreground layer can paint above the editor Area. Dim only
        // exposed chrome, following the same clock as the moving edge.
        let backdrop = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("editor-dim"),
        ));
        let dim = Color32::from_black_alpha((105. * progress) as u8);
        backdrop.rect_filled(
            Rect::from_min_max(viewport.min, pos2(x, viewport.bottom())),
            0.,
            dim,
        );
        backdrop.rect_filled(
            Rect::from_min_max(pos2(x, viewport.top()), pos2(viewport.right(), y)),
            0.,
            dim,
        );
        backdrop.rect_filled(
            Rect::from_min_max(sheet.left_bottom(), viewport.max),
            0.,
            dim,
        );
        egui::Area::new(egui::Id::new(("host-editor", self.editor_epoch)))
            .order(egui::Order::Foreground)
            .fixed_pos(sheet.min)
            .default_size(sheet.size())
            .constrain(false)
            .movable(false)
            .interactable(open)
            .enabled(open)
            .fade_in(false)
            .show(ctx, |ui| {
                if !open && ui.is_visible() {
                    // Outgoing controls are inert but do not flash darker on Esc.
                    ui.set_opacity(1.);
                }
                ui.spacing_mut().item_spacing.y = if height < 610. { 4. } else { 6. };
                ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, HAZE);
                ui.set_min_size(sheet.size());
                ui.set_clip_rect(viewport.intersect(sheet));
                ui.painter().rect_filled(sheet,6.,layout::SURFACE);
                ui.painter().hline(sheet.x_range(),sheet.top()+1.,(1.,HAZE));
                ui.painter().rect_stroke(
                    sheet,
                    6.,
                    egui::Stroke::new(1.0_f32, HAZE),
                    egui::StrokeKind::Inside,
                );
                let inner = sheet.shrink2(vec2(16., if height < 420. { 8. } else { 16. }));
                let header = Rect::from_min_size(inner.min, vec2(inner.width(), 32.));
                ui.scope_builder(UiBuilder::new().id_salt("header").max_rect(header), |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.heading(RichText::new(heading).font(typography::title(ui.ctx(),23.)));
                        ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                            let close = ui
                                .add_sized([34., 29.], egui::Button::new("×"))
                                .on_hover_text("Close editor (Esc)");
                            close.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    open,
                                    "Close editor",
                                )
                            });
                            if close.clicked() {
                                keep = false;
                            }
                        });
                    });
                });
                ui.painter().hline(header.x_range(), header.bottom() + 3., (1., HAZE));
                let footer_top = inner.bottom() - 66.;
                let body = Rect::from_min_max(
                    pos2(inner.left(), header.bottom() + 8.),
                    pos2(inner.right(), footer_top - 6.),
                );
                let body_height = body.height().max(40.);
                ui.scope_builder(UiBuilder::new().id_salt("body").max_rect(body), |ui| {
                    ui.set_clip_rect(viewport.intersect(sheet).intersect(body));
                    egui::ScrollArea::vertical()
                        .id_salt("host-editor-fields")
                        .animated(!self.reduce_motion)
                        .max_height(body_height)
                        .show(ui, |ui| match &mut editor {
                            Editor::Host { form, .. } => {
                                let alias = form_text(ui, "Alias", &mut form.label, "e.g. fra-01");
                                if focus_first {
                                    alias.request_focus();
                                }
                                form_text(ui, "Address", &mut form.host, "Hostname or IP address");
                                let user_hint = if form.auth != AuthMethod::Auto {
                                    "Local username"
                                } else {
                                    "SSH configuration default"
                                };
                                ui.horizontal_top(|ui| {
                                    let user_width = ui.available_width() - 84. - ui.spacing().item_spacing.x;
                                    let fields = UiLayout::top_down(Align::Min);
                                    ui.allocate_ui_with_layout(vec2(user_width, 0.), fields, |ui| {
                                        form_text(ui, "User", &mut form.user, user_hint);
                                    });
                                    ui.allocate_ui_with_layout(vec2(84., 0.), fields, |ui| {
                                        form_text(ui, "Port", &mut form.port, "22");
                                    });
                                });
                                let group_label = ui.label("Group");
                                let group = egui::ComboBox::from_id_salt("group-field")
                                    .width(ui.available_width())
                                    .truncate()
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
                                reveal_field(ui, &group_label, &group.response);
                                ui.add_space(ui.spacing().item_spacing.y);
                                let auth_label = ui.label("Authentication");
                                ui.horizontal_wrapped(|ui| {
                                    for (auth, label) in [
                                        (AuthMethod::Auto, "SSH config"),
                                        (AuthMethod::Key, "SSH key"),
                                        (AuthMethod::Password, "Password"),
                                    ] {
                                        let choice =
                                            ui.selectable_value(&mut form.auth, auth, label);
                                        reveal_field(ui, &auth_label, &choice);
                                    }
                                });
                                if form.auth == AuthMethod::Password {
                                    password_field(ui, form);
                                } else {
                                    if !form.password.is_empty() || form.password_invalid {
                                        form.password = Zeroizing::default();
                                        form.password_invalid = false;
                                    }
                                    if form.auth == AuthMethod::Key {
                                        ui.label(RichText::new(
                                            "Direct only. Enter the actual host, user and port. SSH config and agent are ignored. For aliases or jump hosts, choose SSH config.",
                                        ).color(MINT));
                                    }
                                    form_text(
                                        ui,
                                        "Identity file",
                                        &mut form.identity,
                                        if form.auth == AuthMethod::Key {
                                            "/path/to/key or ~/.ssh/key"
                                        } else {
                                            "Local private-key path"
                                        },
                                    );
                                    let picker = egui::ComboBox::from_id_salt("identity-picker")
                                        .selected_text("Pick a key from ~/.ssh")
                                        .show_ui(ui, |ui| {
                                            if self.key_paths.is_empty() {
                                                ui.label("No local key candidates found");
                                            }
                                            for p in &self.key_paths {
                                                let key = p
                                                    .file_name()
                                                    .unwrap_or_default()
                                                    .to_string_lossy();
                                                if ui
                                                    .button(key)
                                                    .on_hover_text(p.to_string_lossy())
                                                    .clicked()
                                                {
                                                    form.identity =
                                                        p.to_string_lossy().into_owned();
                                                    form.auth = AuthMethod::Key;
                                                }
                                            }
                                        });
                                    if picker.response.gained_focus() {
                                        picker.response.scroll_to_me(None);
                                    }
                                }
                            }
                            Editor::Group { name, .. } => {
                                let group = form_text(ui, "Group name", name, "e.g. Production");
                                if focus_first {
                                    group.request_focus();
                                }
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
                });
                let footer = Rect::from_min_max(pos2(inner.left(), footer_top), inner.max);
                ui.scope_builder(UiBuilder::new().id_salt("footer").max_rect(footer), |ui| {
                    let error_rect = Rect::from_min_size(footer.min, vec2(footer.width(), 22.));
                    if let Some(error) = &self.editor_error {
                        ui.put(
                            error_rect,
                            egui::Label::new(RichText::new(error).size(12.).color(layout::ERROR))
                                .truncate(),
                        )
                        .on_hover_text(error);
                    }
                    let row =
                        Rect::from_min_max(pos2(footer.left(), footer.top() + 29.), footer.max);
                    ui.scope_builder(UiBuilder::new().id_salt("buttons").max_rect(row), |ui| {
                        ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                            let label =
                                if matches!(editor, Editor::RemoveHost(_) | Editor::RemoveGroup(_))
                                {
                                    "Remove"
                                } else {
                                    "Save"
                                };
                            commit = ui
                                .add_sized(
                                    [88., 32.],
                                    egui::Button::new(
                                        RichText::new(label).strong().color(layout::ON_ACCENT),
                                    )
                                    .fill(MINT),
                                )
                                .clicked();
                            if ui
                                .add_sized([76., 32.], egui::Button::new("Cancel"))
                                .clicked()
                            {
                                keep = false;
                            }
                        });
                    });
                });
            });
        if !open {
            self.closing_editor = Some(editor);
            return;
        }
        if commit {
            let mut next = self.profiles.clone();
            let result = match &editor {
                Editor::Host { old, form } => form
                    .edited_profile()
                    .and_then(|p| next.upsert(old.as_deref(), p)),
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
            let previous = match &editor {
                Editor::Host {
                    old: Some(alias), ..
                }
                | Editor::RemoveHost(alias) => self
                    .profiles
                    .get(alias)
                    .and_then(Scope::from_profile)
                    .map(|scope| (alias.clone(), scope)),
                _ => None,
            };
            match result {
                Ok(()) if self.persist(next) => {
                    let current = if let Editor::Host { form, .. } = &mut editor {
                        let scope = self
                            .profiles
                            .get(form.label.trim())
                            .and_then(Scope::from_profile);
                        if !self.demo_data
                            && !form.password.is_empty()
                            && let Some(scope) = &scope
                        {
                            self.keyring_warning = None;
                            self.vault.store(scope, std::mem::take(&mut form.password));
                            ctx.request_repaint();
                        }
                        scope
                    } else {
                        None
                    };
                    if let Some((old_alias, old_scope)) = previous
                        && current.as_ref() != Some(&old_scope)
                    {
                        if !self.demo_data {
                            self.vault.clear(&old_scope);
                            ctx.request_repaint();
                        }
                        for pane in self.panes.values_mut() {
                            if pane.profile_alias.as_ref() == Some(&old_alias)
                                && pane.login.scope.as_ref() == Some(&old_scope)
                            {
                                pane.login.reset();
                                pane.login.scope =
                                    current.clone().filter(|s| s.same_endpoint(&old_scope));
                            }
                        }
                    }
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
        if keep {
            self.editor = Some(editor);
        } else {
            self.finish_editor(editor, ctx);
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

fn password_field(ui: &mut Ui, form: &mut Form) {
    let label = ui.label(RichText::new("SSH password").size(13.));
    let id = ui.make_persistent_id("host-password");
    let rejected = ui.memory(|m| m.has_focus(id))
        && ui.input_mut(|input| {
            let before = input.events.len();
            input.events.retain(|e| match e {
                egui::Event::Text(s)
                | egui::Event::Paste(s)
                | egui::Event::Ime(egui::ImeEvent::Commit(s)) => askpass::valid_answer(s),
                _ => true,
            });
            before != input.events.len()
        });
    if form.password.capacity() < askpass::MAX_ANSWER {
        form.password.reserve_exact(askpass::MAX_ANSWER);
    }
    let mut field = egui::TextEdit::singleline(&mut *form.password)
        .id(id)
        .password(true)
        .font(FontId::proportional(15.))
        .margin(egui::Margin::symmetric(10, 6))
        .hint_text("Enter password")
        .desired_width(f32::INFINITY)
        .show(ui);
    field.state.clear_undoer();
    field.state.store(ui.ctx(), id);
    reveal_field(ui, &label, &field.response);
    if rejected || field.response.changed() {
        form.password_invalid = rejected || !askpass::valid_answer(&form.password);
    }
    if form.password_invalid {
        ui.label(RichText::new("Use a single line of up to 900 bytes.").color(layout::ERROR));
    }
    ui.label(RichText::new("Uses the system keyring if available. Leave blank to keep an existing password or enter it at sign-in.").color(SOFT));
    ui.label(
        RichText::new("Use the real host, user and port. SSH config and jump hosts are ignored.")
            .color(MINT),
    );
}

fn form_text(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> egui::Response {
    let label = ui.label(RichText::new(label).size(13.));
    let response = ui.add(
        egui::TextEdit::singleline(value)
            .font(FontId::proportional(15.))
            .margin(egui::Margin::symmetric(10, 6))
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    );
    reveal_field(ui, &label, &response);
    ui.add_space(ui.spacing().item_spacing.y);
    response
}

// Keep the label visible on Shift+Tab, without fighting subsequent wheel scrolling.
fn reveal_field(ui: &Ui, label: &egui::Response, field: &egui::Response) {
    if field.gained_focus() {
        ui.scroll_to_rect(label.rect.union(field.rect), None);
    }
}

impl eframe::App for Mars {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let mut auth = vec![];
        let mut rejected = vec![];
        let per_pane_budget = Duration::from_micros(4500 / self.panes.len().max(1) as u64);
        for pane in self.panes.values_mut() {
            pane.tick(ctx, now, per_pane_budget, &mut self.vault);
            if let Some(scope) = pane.login.take_rejection() {
                rejected.push(scope);
            }
            if std::mem::take(&mut pane.authenticated)
                && let Some(alias) = &pane.profile_alias
            {
                auth.push((alias.clone(), pane.login.authenticated()));
            }
        }
        if !auth.is_empty() || !rejected.is_empty() {
            let mut next = self.profiles.clone();
            let mut changed = false;
            for scope in rejected {
                // Invalidate the reference even if the desktop keyring was
                // locked again between lookup and deletion.
                for pane in self.panes.values_mut() {
                    pane.login.revoke(&scope);
                }
                for p in &mut next.profiles {
                    if Scope::from_profile(p).as_ref() == Some(&scope) {
                        p.credential_id = None;
                        changed = true;
                    }
                }
            }
            let mut saves = vec![];
            for (a, answer) in auth {
                changed |= next.mark_connected(&a);
                if !self.demo_data
                    && let Some((scope, password)) = answer
                    && let Some(profile) = next.profiles.iter_mut().find(|p| p.alias == a)
                    && Scope::from_profile(profile).as_ref() == Some(&scope)
                {
                    if profile.credential_id.is_none() && profile.renew_credential().is_err() {
                        self.keyring_warning =
                            Some("Password not saved. Could not create a keyring identifier.");
                    } else if let Some(updated) = Scope::from_profile(profile) {
                        saves.push((a, scope, updated, password));
                    }
                }
            }
            if changed && self.persist(next) {
                for (alias, old, updated, password) in saves {
                    for pane in self.panes.values_mut() {
                        if pane.profile_alias.as_ref() == Some(&alias)
                            && pane.login.scope.as_ref() == Some(&old)
                        {
                            pane.login.scope = Some(updated.clone());
                        }
                    }
                    self.keyring_warning = None;
                    self.vault.store(&updated, password);
                }
            } else if !saves.is_empty() {
                self.keyring_warning = Some("Password not saved. Check profile storage.");
            }
        }
        if let Some(error) = self.vault.poll_error() {
            self.keyring_warning.get_or_insert(error);
        }
        if self.vault.writing() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        motion::set_reduced(ctx, self.reduce_motion);
        self.hosts.set_reduce_motion(self.reduce_motion);
        let auth_modal = self.screen == Screen::Terminal
            && self.editor.is_none()
            && self
                .panes
                .get(&self.active)
                .is_some_and(|p| p.authentication.is_some());
        if auth_modal {
            self.picker = None;
            self.commands.cancel();
        }
        let editor_at_frame_start = self.editor.is_some();
        if editor_at_frame_start
            && !egui::Popup::is_any_open(ctx)
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
            && let Some(editor) = self.editor.take()
        {
            self.finish_editor(editor, ctx);
        } else if let Some((cmd, initial)) = self.take_commands(ctx) {
            self.run_command(cmd, ctx);
            match &mut self.editor {
                Some(Editor::Host { form, .. }) => form.label.push_str(&initial),
                Some(Editor::Group { name, .. }) => name.push_str(&initial),
                _ => {}
            }
        }
        let editing = editor_at_frame_start || self.editor.is_some();
        let chrome_blocked =
            auth_modal || editing || self.commands.active() || self.picker.is_some();
        // Block interaction immediately. The overlays own the animated dimming;
        // egui's default disabled opacity would otherwise jump on the first frame.
        let block_chrome = |ui: &mut Ui| {
            let opacity = ui.opacity();
            ui.disable();
            if !auth_modal {
                ui.set_opacity(opacity);
            }
        };
        let mut screen = None;
        let mut tab = None;
        let mut close_tab = None;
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
        let workspace_count = self.current_ids().len();
        let show_view = self.screen == Screen::Terminal && workspace_count > 1;

        egui::TopBottomPanel::top("mars-tabs")
            .exact_height(50.)
            .frame(
                egui::Frame::new()
                    .fill(layout::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, layout::BORDER))
                    .inner_margin(egui::Margin::symmetric(16, 0)),
            )
            .show(ctx, |ui| {
                if chrome_blocked {
                    block_chrome(ui);
                }
                let bar_bottom = ui.max_rect().bottom() - 2.;
                ui.horizontal_centered(|ui| {
                    if narrow
                        && self.screen != Screen::Terminal
                        && ui
                            .button("Hosts tree")
                            .on_hover_text("Toggle host tree")
                            .clicked()
                    {
                        self.sidebar = !self.sidebar;
                    }
                    if !narrow || self.screen != Screen::Terminal {
                        let (mark, _) = ui.allocate_exact_size(vec2(27., 25.), Sense::hover());
                        station::terminal_mark(ui, mark);
                        ui.label(
                            RichText::new("Mars SSH")
                                .font(typography::title(ui.ctx(), 16.))
                                .color(INK),
                        );
                        ui.add_space(11.);
                        ui.separator();
                    }
                    if tab_button(ui, "Hosts", self.screen == Screen::Hosts, None, bar_bottom) {
                        screen = Some(Screen::Hosts);
                    }
                    let tools = if self.can_split() {
                        if show_view { 318. } else { 211. }
                    } else if self.screen == Screen::Terminal {
                        if show_view { 239. } else { 132. }
                    } else {
                        0.
                    };
                    let width = (ui.available_width() - tools).max(60.);
                    egui::ScrollArea::horizontal()
                        .id_salt("tab-scroll")
                        .max_width(width)
                        .show(ui, |ui| {
                            ui.horizontal_centered(|ui| {
                                for (id, name, on) in &tab_rows {
                                    ui.separator();
                                    ui.push_id(("session-tab", id), |ui| {
                                        ui.horizontal_centered(|ui| {
                                            if tab_button(
                                                ui,
                                                name,
                                                self.screen == Screen::Terminal
                                                    && *id == self.current_tab,
                                                Some(*on),
                                                bar_bottom,
                                            ) {
                                                tab = Some(*id);
                                            }
                                            let close = ui
                                                .add_sized(
                                                    [22., 25.],
                                                    egui::Button::new("×").frame(false),
                                                )
                                                .on_hover_text(format!("Close tab: {name}"));
                                            close.widget_info(|| {
                                                egui::WidgetInfo::labeled(
                                                    egui::WidgetType::Button,
                                                    !chrome_blocked,
                                                    format!("Close tab: {name}"),
                                                )
                                            });
                                            if close.clicked() {
                                                close_tab = Some(*id);
                                            }
                                        });
                                    });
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
                    if self.screen == Screen::Terminal {
                        ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                            if show_view {
                                let label = if self.workspace_view.focused(workspace_count) {
                                    "Split view"
                                } else {
                                    "Focus mode"
                                };
                                if ui
                                    .add_sized([98., 32.], egui::Button::new(label))
                                    .on_hover_text("Change view without closing sessions")
                                    .clicked()
                                {
                                    self.workspace_view = self.workspace_view.toggled();
                                    ctx.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, Key::Enter)
                                    });
                                    self.change_screen(Screen::Terminal, ctx);
                                }
                            }
                            if self.can_split() {
                                for axis in [Axis::Vertical, Axis::Horizontal] {
                                    if split_control(ui, axis).clicked() {
                                        self.begin_picker(Some(axis), ctx);
                                    }
                                }
                            } else if ui.button("Choose host").clicked() {
                                self.begin_picker(None, ctx);
                            }
                        });
                    }
                });
            });
        // egui turns Enter on a focused tab-strip button into a click without
        // consuming the key. Claim that activation before the screen change
        // releases focus and the Hosts table sees this same frame.
        if (screen.is_some() || close_tab.is_some() || tab.is_some())
            && ctx.memory(|m| m.focused().is_some())
        {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
        }
        if let Some(s) = screen {
            self.change_screen(s, ctx);
        }
        if let Some(id) = close_tab {
            self.close_tab(id, ctx);
        } else if let Some(id) = tab {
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
                    block_chrome(ui);
                }
                ui.horizontal_centered(|ui| {
                    let count = self.panes.values().filter(|p| p.ready).count();
                    let noun = if count == 1 { "session" } else { "sessions" };
                    let (light, _) = ui.allocate_exact_size(vec2(9., 10.), Sense::hover());
                    ui.painter().circle_filled(
                        light.center(),
                        3.5,
                        if count > 0 { ONLINE } else { SOFT },
                    );
                    ui.label(
                        RichText::new(format!("{count} active {noun}"))
                            .monospace()
                            .size(13.),
                    );
                    if let Some(e) = self.notice.as_deref().or(self.keyring_warning) {
                        ui.add(egui::Label::new(RichText::new(e).color(layout::ERROR)).truncate())
                            .on_hover_text(e);
                        if self.notice.is_none()
                            && ui.small_button("×").on_hover_text("Dismiss").clicked()
                        {
                            self.keyring_warning = None;
                        }
                    } else if self.vault.writing() {
                        ui.label("Updating keyring…");
                    } else if self.screen == Screen::Terminal {
                        let n = self.current_ids().len();
                        if n > 1 {
                            ui.separator();
                            ui.label(RichText::new(format!("{n} panes")).color(SOFT));
                        }
                        if !narrow {
                            let pane = &self.panes[&self.active];
                            ui.separator();
                            ui.label(
                                RichText::new(format!("Focus  {:02}", self.active))
                                    .monospace()
                                    .color(MINT),
                            );
                            ui.label(
                                RichText::new(format!("{} × {}", pane.cols, pane.rows))
                                    .monospace()
                                    .color(SOFT),
                            );
                        }
                    } else if self.screen == Screen::Hosts && !narrow {
                        ui.separator();
                        ui.label(RichText::new("Enter  Connect     Ctrl+F  Find").color(SOFT));
                    }
                    ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                        let commands = if self.screen == Screen::Terminal {
                            ui.add(egui::Button::new("Commands").frame(false))
                        } else {
                            shortcut_button(ui, "Space", "Commands", true)
                        };
                        if commands.clicked() {
                            self.commands.arm();
                        }
                    });
                });
            });
        self.sync_connected_rows();
        self.hosts.set_groups(&self.profiles.groups);
        let mut host_action = None;
        if self.screen != Screen::Terminal && (!narrow || self.sidebar) {
            egui::SidePanel::left("mars-host-tree")
                .exact_width(if narrow { 220. } else { 230. })
                .frame(
                    egui::Frame::new()
                        .fill(PANEL)
                        .stroke(egui::Stroke::new(1.0_f32, HAZE)),
                )
                .show(ctx, |ui| {
                    if chrome_blocked {
                        block_chrome(ui);
                    }
                    host_action = self.hosts.sidebar(ui, &self.rows);
                });
        }
        let mut swap = None;
        let pane_count = self.current_ids().len();
        let modal = chrome_blocked
            || self.editor.is_some()
            || self.commands.active()
            || self.picker.is_some();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(layout::WELL))
            .show(ctx, |ui| {
                let work = ui.available_rect_before_wrap();
                let key = (
                    self.screen,
                    if self.screen == Screen::Terminal {
                        self.current_tab
                    } else {
                        0
                    },
                );
                let (prior, view_alpha) = motion::crossfade(ctx, "workspace-view", key);
                let (_, split_alpha) = motion::crossfade(ctx, "split-revision", self.pane_revision);
                match self.screen {
                    Screen::Hosts => {
                        if modal {
                            block_chrome(ui);
                        }
                        if let Some(a) = self.hosts.table(ui, &self.rows) {
                            host_action = Some(a);
                        }
                    }
                    Screen::Terminal => {
                        if modal {
                            block_chrome(ui);
                        }
                        let mut rects = vec![];
                        let active = self.active;
                        let focused = self.workspace_view.focused(pane_count);
                        let mut region = work.shrink(10.);
                        if focused {
                            let ids = self.current_ids();
                            let sessions: Vec<_> = ids
                                .iter()
                                .filter_map(|id| {
                                    self.panes.get(id).map(|p| workspace_view::SessionRow {
                                        id: *id,
                                        name: &p.title,
                                        ready: p.ready,
                                        occupied: p.target.is_some() || p.demonstrated,
                                    })
                                })
                                .collect();
                            let (area, jump) = workspace_view::focus(ui, region, &sessions, active);
                            region = area;
                            if let Some(id) = jump {
                                actions.push(Action::Navigate(id));
                            }
                        }
                        let panes = &mut self.panes;
                        let mut render = |ui: &mut Ui, rect: Rect, id: PaneId| {
                            rects.push((id, rect));
                            if let Some(pane) = panes.get_mut(&id) {
                                pane.ui(
                                    ui,
                                    rect,
                                    PaneView {
                                        id,
                                        active: id == active && !modal,
                                        multiple: pane_count > 1,
                                        now,
                                    },
                                    &mut actions,
                                );
                            }
                        };
                        if focused {
                            render(ui, region, active);
                        } else {
                            self.layout.draw(ui, region, render);
                        }
                        if split_alpha < 1.0 {
                            for (_, rect) in &rects {
                                ui.painter().rect_stroke(
                                    rect.shrink(1.),
                                    6.,
                                    egui::Stroke::new(
                                        1.0_f32,
                                        MINT.gamma_multiply((1. - split_alpha) * 0.58),
                                    ),
                                    egui::StrokeKind::Inside,
                                );
                            }
                        }
                        if !modal
                            && let Some(point) = ctx.input(|i| i.pointer.latest_pos())
                            && let Some((id, rect)) = layout::pane_at(&rects, point)
                            && let Some(payload) = egui::DragAndDrop::payload::<PaneDrag>(ctx)
                            && payload.0 != id
                        {
                            drop_hint(ui, rect, "Swap panes");
                            if ctx.input(|i| i.pointer.any_released()) {
                                egui::DragAndDrop::clear_payload(ctx);
                                swap = Some((payload.0, id));
                            }
                        }
                    }
                    Screen::Keys | Screen::Settings => {
                        if modal {
                            block_chrome(ui);
                        }
                        self.settings_panel(ui);
                    }
                }
                if prior.is_some() && view_alpha < 1. {
                    ui.painter().rect_filled(
                        work,
                        0.,
                        TERM.gamma_multiply((1. - view_alpha) * 0.27),
                    );
                }
            });
        if let Some(a) = host_action {
            self.host_action(a, ctx);
        }
        if let Some((a, b)) = swap
            && self.layout.swap(a, b)
        {
            self.pane_revision = self.pane_revision.wrapping_add(1);
        }
        for a in actions {
            self.perform(a, ctx);
        }
        let commands_open = self.commands.active() && self.editor.is_none();
        let command_alpha = motion::slide(ctx, "commands-menu", commands_open);
        if command_alpha > 0. {
            ctx.layer_painter(egui::LayerId::background()).rect_filled(
                ctx.content_rect(),
                0.,
                Color32::from_black_alpha((105. * command_alpha) as u8),
            );
        }
        self.draw_editor(ctx);
        self.draw_picker(ctx);
        if auth_modal && let Some(pane) = self.panes.get_mut(&self.active) {
            pane.authentication_dialog(ctx, self.active);
        }
        if commands_open || command_alpha > 0. {
            let mut picked = None;
            let frame = station::dialog(ctx, 16).multiply_with_opacity(command_alpha);
            egui::Window::new("Commands")
                .anchor(egui::Align2::CENTER_CENTER, [0., 0.])
                .title_bar(false)
                .frame(frame)
                .auto_sized()
                .enabled(commands_open)
                .fade_in(false)
                .show(ctx, |ui| {
                    ui.set_opacity(command_alpha);
                    ui.set_width(276.);
                    ui.spacing_mut().item_spacing.y = 4.;
                    ui.horizontal(|ui| {
                        ui.heading(
                            RichText::new("Commands").font(typography::title(ui.ctx(), 21.)),
                        );
                        ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new("Esc to close").color(SOFT));
                        });
                    });
                    ui.add_space(4.);
                    for (key, cmd) in Command::ALL {
                        if matches!(cmd, Command::SplitRight | Command::SplitBelow)
                            && !self.can_split()
                        {
                            continue;
                        }
                        let title = match cmd {
                            Command::AddHost => "Add host",
                            Command::FindHost => "Find host",
                            Command::EditHost => "Edit host",
                            Command::NewGroup => "New group",
                            Command::SplitRight => "Split right",
                            Command::SplitBelow => "Split below",
                            Command::Draft => "Local command draft",
                        };
                        if shortcut_button(ui, key.name(), title, false).clicked() {
                            picked = Some(cmd);
                        }
                    }
                });
            if let Some(cmd) = picked {
                self.run_command(cmd, ctx);
            }
        }
    }
}

/// One keyboard-focusable control, including both its keycap and label.
fn shortcut_button(ui: &mut Ui, key: &str, action: &str, status: bool) -> egui::Response {
    let width = if status { 154. } else { ui.available_width() };
    let (row, response) = ui.allocate_exact_size(vec2(width, 34.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            format!("{key}  {action}"),
        )
    });
    let p = ui.painter();
    let focused = response.has_focus();
    let hover = motion::highlight(
        ui.ctx(),
        ("command-row", response.id),
        response.hovered() || focused,
    );
    p.rect_filled(row, station::RADIUS, layout::SELECTED.gamma_multiply(hover));
    if focused {
        p.rect_stroke(row, 1, (2., MINT), egui::StrokeKind::Inside);
    }
    let size = vec2(if status { 54. } else { 28. }, 24.);
    let cap = Rect::from_center_size(row.left_center() + vec2(8. + size.x / 2., 0.), size);
    p.rect_filled(cap, 1, layout::HOVER);
    p.text(
        cap.center(),
        egui::Align2::CENTER_CENTER,
        key,
        FontId::monospace(13.),
        if status { SOFT } else { MINT },
    );
    p.text(
        cap.right_center() + vec2(10., 0.),
        egui::Align2::LEFT_CENTER,
        action,
        FontId::proportional(if status { 13. } else { 16. }),
        INK,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The outline and action remain legible on the very first drag frame.
/// Only the translucent wash eases in, never the drop geometry.
fn drop_hint(ui: &Ui, rect: Rect, label: &str) {
    let level = motion::slide(ui.ctx(), ("drop-hint", label), true);
    layout::paint_drop_preview(ui, rect, label, level);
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
            let level = motion::highlight(ui.ctx(), ("tab-dot", ui.id()), on);
            ui.painter().circle_filled(
                dot.center(),
                4.,
                egui::lerp(egui::Rgba::from(HAZE)..=egui::Rgba::from(ONLINE), level),
            );
        }
        let width = ui
            .fonts_mut(|f| {
                f.layout_no_wrap(name.into(), FontId::monospace(14.), INK)
                    .size()
                    .x
                    + 24.
            })
            .clamp(58., 152.);
        ui.add_sized(
            [width, 28.],
            egui::Button::new(RichText::new(name).monospace().size(14.).color(if active {
                MINT
            } else {
                SOFT
            }))
            .fill(if active {
                layout::SELECTED
            } else {
                Color32::TRANSPARENT
            })
            .frame(active)
            .truncate(),
        )
        .on_hover_text(name)
    });
    let r = area.response.rect;
    let level = motion::highlight(ui.ctx(), ("tab-underline", ui.id(), name), active);
    if level > 0. {
        station::active_rule(
            ui,
            Rect::from_min_max(r.min, pos2(r.right(), bar_bottom)),
            level,
        );
    }
    area.inner.clicked()
}

fn split_control(ui: &mut Ui, axis: Axis) -> egui::Response {
    let title = match axis {
        Axis::Horizontal => "Split right",
        Axis::Vertical => "Split below",
    };
    let (row, response) = ui.allocate_exact_size(vec2(96., 31.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), title)
    });
    let p = ui.painter();
    let hover = motion::highlight(
        ui.ctx(),
        ("split-control", response.id),
        response.hovered() || response.has_focus(),
    );
    p.rect_filled(row, station::RADIUS, layout::WELL);
    p.rect_filled(row, station::RADIUS, layout::SELECTED.gamma_multiply(hover));
    p.rect_stroke(
        row,
        station::RADIUS,
        (1., if response.has_focus() { MINT } else { HAZE }),
        egui::StrokeKind::Inside,
    );
    let rect = Rect::from_center_size(row.left_center() + vec2(18., 0.), vec2(17., 15.));
    let stroke = egui::Stroke::new(1.3_f32, MINT);
    p.rect_stroke(rect, 2, stroke, egui::StrokeKind::Inside);
    match axis {
        Axis::Horizontal => p.vline(rect.center().x, rect.y_range(), stroke),
        Axis::Vertical => p.hline(rect.x_range(), rect.center().y, stroke),
    };
    p.text(
        row.left_center() + vec2(32., 0.),
        egui::Align2::LEFT_CENTER,
        title,
        FontId::proportional(13.),
        INK,
    );
    response.on_hover_text("Choose a host for a new pane beside the active session")
}

pub(super) fn drag_header(response: egui::Response, id: PaneId) -> egui::Response {
    response.dnd_set_drag_payload(PaneDrag(id));
    response
}
