//! Host browser. Owns transient navigation state, never credentials or sessions.
use eframe::egui::{
    self, Align2, Color32, FontId, Key, Painter, Pos2, Rect, Response, Sense, Stroke, Ui,
    WidgetInfo, WidgetType, pos2, vec2,
};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug, Default)]
pub struct HostRow {
    pub id: String,
    pub alias: String,
    pub address: String,
    pub user: String,
    pub port: Option<u16>,
    pub group: String,
    pub starred: bool,
    pub connected: bool,
    pub last_used: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostAction {
    Hosts,
    NewHost,
    NewGroup,
    Edit(String),
    RenameGroup(String),
    DeleteGroup(String),
    ToggleStar(String),
    Duplicate(String),
    Delete(String),
    Connect(String),
    Resume(String),
    Keys,
    Settings,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Starred,
    Recent,
    Live,
    Group(String),
}

impl Filter {
    fn matches(&self, h: &HostRow) -> bool {
        match self {
            Self::All => true,
            Self::Recent => h.last_used.is_some() || h.connected,
            Self::Starred => h.starred,
            Self::Live => h.connected,
            Self::Group(name) => h.group == *name,
        }
    }
}

pub(super) fn matches_query(h: &HostRow, query: &str) -> bool {
    // All terms must describe this same host. Numeric terms may be ports
    // but still match address fragments and numeric aliases.
    query.split_whitespace().all(|term| {
        term.parse::<u16>()
            .is_ok_and(|port| port == h.port.unwrap_or(22))
            || [&h.alias, &h.address, &h.user, &h.group]
                .into_iter()
                .any(|field| {
                    if field.is_ascii() && !field.bytes().any(|b| b.is_ascii_uppercase()) {
                        field.contains(term)
                    } else {
                        field.to_lowercase().contains(term)
                    }
                })
    })
}

impl HostRow {
    pub(super) fn endpoint(&self) -> String {
        let mut endpoint = String::new();
        if !self.user.is_empty() {
            endpoint.push_str(&self.user);
            endpoint.push('@');
        }
        let port = self.port.filter(|p| *p != 22);
        if port.is_some() && self.address.contains(':') && !self.address.starts_with('[') {
            endpoint.push_str(&format!("[{}]", self.address));
        } else {
            endpoint.push_str(&self.address);
        }
        if let Some(port) = port {
            endpoint.push_str(&format!(":{port}"));
        }
        endpoint
    }
}

#[derive(Default)]
pub struct HostsView {
    cards: bool,
    switchable: bool,
    filter: Filter,
    search: String,
    selected: Option<String>,
    focus_search: bool,
    groups: Vec<String>,
    expanded: BTreeSet<String>,
    key_selection: bool,
    offset: f32,
    last_index: Option<usize>,
    reveal_saved: bool,
    motion: Motion,
}

impl HostsView {
    pub fn start_in_gallery(&mut self, cards: bool) {
        self.cards = cards;
        self.switchable = true;
    }

    pub fn set_reduce_motion(&mut self, reduce: bool) {
        if self.motion.reduced != reduce {
            self.motion.reduced = reduce;
            self.motion.states.clear();
        }
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn select(&mut self, id: &str) {
        self.selected = Some(id.to_owned());
        self.reveal_saved = true;
        self.key_selection = false;
        self.last_index = None;
    }

    pub fn focus_search(&mut self) {
        self.focus_search = true;
    }

    pub fn set_groups(&mut self, groups: &[String]) {
        if self.groups != groups {
            self.groups = groups.to_vec();
            self.expanded
                .retain(|name| name.is_empty() || groups.contains(name));
            if matches!(&self.filter, Filter::Group(g) if !g.is_empty() && !groups.contains(g)) {
                self.filter = Filter::All;
            }
        }
    }

    fn visible<'a>(&mut self, hosts: &'a [HostRow]) -> Vec<&'a HostRow> {
        let mut query = self.search.trim().to_lowercase();
        // A saved host can have changed its alias or group. Don't silently
        // replace it with an unrelated host matching the pre-edit search.
        if std::mem::take(&mut self.reveal_saved)
            && let Some(h) = hosts.iter().find(|h| self.selected() == Some(&h.id))
        {
            if !self.filter.matches(h) {
                self.filter = Filter::All;
            }
            if !matches_query(h, &query) {
                self.search.clear();
                query.clear();
            }
        }
        let mut rows: Vec<_> = hosts
            .iter()
            .filter(|h| self.filter.matches(h) && matches_query(h, &query))
            .collect();
        if self.filter == Filter::Recent {
            rows.sort_by_key(|h| std::cmp::Reverse((h.connected, h.last_used)));
        } else {
            rows.sort_by_key(|h| !h.starred);
        }
        if !rows.iter().any(|h| self.selected() == Some(h.id.as_str())) {
            self.selected = rows.first().map(|h| h.id.clone());
            self.key_selection = false;
            self.last_index = None;
        }
        rows
    }
}

fn last_used(host: &HostRow, now: u64) -> String {
    if host.connected {
        return "Now".into();
    }
    let Some(last) = host.last_used else {
        return "Never".into();
    };
    match now.saturating_sub(last) {
        0..60 => "Now".into(),
        t @ 60..3600 => format!("{}m ago", t / 60),
        t @ 3600..86400 => format!("{}h ago", t / 3600),
        86400..172800 => "Yesterday".into(),
        t => format!("{}d ago", t / 86400),
    }
}

use mars_ssh::layout::{
    ACCENT, BG, BORDER, CONNECTED, HOVER, MUTED, ON_ACCENT, PANEL, RAISED, SELECTED, STARRED,
    SURFACE, TEXT,
};

const ROW: f32 = 48.;
const CONTROL: f32 = 44.;

/// Paint-only transitions. Never move a hit target or defer a change to selection.
/// A scrolling inventory must not leave a permanent animation per host in egui.
#[derive(Default)]
struct Motion {
    reduced: bool,
    frame: u64,
    dt: f32,
    states: HashMap<egui::Id, Fade>,
}

struct Fade {
    seen: u64,
    amount: f32,
}

impl Motion {
    fn begin(&mut self, ctx: &egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        if self.reduced || self.frame == frame {
            return;
        }
        self.frame = frame;
        self.dt = ctx.input(|i| i.stable_dt.min(1. / 30.));
        self.states
            .retain(|_, fade| fade.seen >= frame.saturating_sub(1));
    }

    fn fade(&mut self, ctx: &egui::Context, id: egui::Id, active: bool, seconds: f32) -> f32 {
        let target = if active { 1. } else { 0. };
        if self.reduced {
            return target;
        }
        let fade = self.states.entry(id).or_insert(Fade {
            seen: self.frame,
            amount: target,
        });
        if fade.seen != self.frame {
            // Advance at most once even when egui performs another layout pass.
            fade.seen = self.frame;
            let step = self.dt / seconds;
            fade.amount += (target - fade.amount).clamp(-step, step);
        }
        if fade.amount != target {
            ctx.request_repaint();
        }
        // Symmetric easing keeps reversals continuous under fast pointer movement.
        let t = fade.amount;
        t * t * (3. - 2. * t)
    }

    fn highlight(
        &mut self,
        ui: &Ui,
        id: egui::Id,
        rect: Rect,
        radius: u8,
        hovered: bool,
        selected: bool,
    ) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        let over = self.fade(ui.ctx(), id.with("over"), hovered, 0.10);
        let picked = self.fade(ui.ctx(), id.with("selected"), selected, 0.13);
        if over > 0. || picked > 0. {
            let fill = HOVER.gamma_multiply(over).lerp_to_gamma(SELECTED, picked);
            ui.painter().rect_filled(rect, radius, fill);
        }
    }
}

fn band(rect: Rect, dy: f32, height: f32) -> Rect {
    Rect::from_min_size(rect.min + vec2(0., dy), vec2(rect.width(), height))
}

fn col(rect: Rect, dx: f32, width: f32) -> Rect {
    Rect::from_min_size(rect.min + vec2(dx, 0.), vec2(width.max(0.), rect.height()))
}

fn stroke(color: Color32) -> Stroke {
    Stroke::new(1.5_f32, color)
}

fn outline(p: &Painter, r: Rect, radius: u8, color: Color32, width: f32) {
    p.rect_stroke(
        r,
        radius,
        Stroke::new(width, color),
        egui::StrokeKind::Inside,
    );
}

/// A single physical line. Truncation does not change the stored or copied value.
pub(super) fn text(p: &Painter, r: Rect, s: &str, font: FontId, ink: Color32) {
    if r.width() <= 0. {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(s.into(), font, ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.width());
    let galley = p.layout_job(job);
    let pos = r.left_center() - vec2(0., galley.size().y * 0.5);
    if galley.elided || galley.size().x > r.width() {
        p.with_clip_rect(r).galley(pos, galley, ink);
    } else {
        p.galley(pos, galley, ink);
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Add,
    Search,
    List,
    Star(f32),
    Recent,
    Terminal,
    Folder,
    Expand(f32),
    Key,
    Gear,
    More,
    Edit,
    Enter,
    Clear,
}

/// The kit uses 16-point outlines, not font-specific symbols.
fn icon(p: &Painter, c: Pos2, which: Icon, ink: Color32) {
    let pen = stroke(ink);
    let path = |points: &[(f32, f32)]| {
        p.add(egui::Shape::line(
            points.iter().map(|&(x, y)| c + vec2(x, y)).collect(),
            pen,
        ));
    };
    match which {
        Icon::Add => {
            path(&[(-7., 0.), (7., 0.)]);
            path(&[(0., -7.), (0., 7.)]);
        }
        Icon::Clear => {
            path(&[(-5., -5.), (5., 5.)]);
            path(&[(-5., 5.), (5., -5.)]);
        }
        Icon::List => {
            for y in [-5., 0., 5.] {
                path(&[(-3., y), (8., y)]);
                p.circle_filled(c + vec2(-7., y), 1., ink);
            }
        }
        Icon::Terminal => {
            path(&[(-7., -4.), (-2., 0.), (-7., 4.)]);
            path(&[(1., 4.), (7., 4.)]);
        }
        Icon::Recent => {
            p.circle_stroke(c, 8., pen);
            path(&[(0., -5.), (0., 0.), (4., 2.)]);
        }
        Icon::Search => {
            p.circle_stroke(c - vec2(2., 2.), 6., pen);
            path(&[(2., 2.), (8., 8.)]);
        }
        Icon::Folder => path(&[
            (-8., 6.),
            (-8., -6.),
            (-2., -6.),
            (0., -4.),
            (8., -4.),
            (8., 6.),
            (-8., 6.),
        ]),
        Icon::Expand(amount) => {
            let turn = egui::emath::Rot2::from_angle(std::f32::consts::FRAC_PI_2 * amount);
            let points = [vec2(-2., -5.), vec2(3., 0.), vec2(-2., 5.)].map(|v| c + turn * v);
            p.add(egui::Shape::line(points.to_vec(), pen));
        }
        Icon::Star(amount) => {
            let points: Vec<_> = (0..10)
                .map(|i| {
                    let a = std::f32::consts::PI * i as f32 / 5.;
                    c + vec2(a.sin(), -a.cos()) * if i % 2 == 0 { 9. } else { 4.3 }
                })
                .collect();
            if amount > 0. {
                // One fan avoids antialiasing seams along the internal edges.
                let mut fill = egui::Mesh::default();
                let ink = ink.gamma_multiply(amount);
                fill.colored_vertex(c, ink);
                for &point in &points {
                    fill.colored_vertex(point, ink);
                }
                for i in 1..=10 {
                    fill.add_triangle(0, i, i % 10 + 1);
                }
                p.add(egui::Shape::mesh(fill));
            }
            p.add(egui::Shape::closed_line(points, pen));
        }
        Icon::Key => {
            p.circle_stroke(c + vec2(3., -3.), 4.5, pen);
            p.circle_filled(c + vec2(4., -4.), 1., ink);
            path(&[
                (-1., -1.),
                (-8., 6.),
                (-8., 8.),
                (-4., 8.),
                (-4., 5.),
                (-2., 5.),
                (2., 1.),
            ]);
        }
        Icon::Gear => {
            p.circle_stroke(c, 5.9, pen);
            p.circle_stroke(c, 2., pen);
            for i in 0..8 {
                let v = egui::Vec2::angled(std::f32::consts::FRAC_PI_4 * i as f32);
                p.line_segment([c + v * 5.8, c + v * 8.3], (2., ink));
            }
        }
        Icon::More => {
            for x in [-6., 0., 6.] {
                p.circle_filled(c + vec2(x, 0.), 1.6, ink);
            }
        }
        Icon::Edit => path(&[
            (-7., 7.),
            (-6., 3.),
            (4., -7.),
            (7., -4.),
            (-3., 6.),
            (-7., 7.),
            (-6., 3.),
            (-3., 6.),
        ]),
        Icon::Enter => path(&[
            (6., -5.),
            (6., 1.),
            (-5., 1.),
            (-2., -2.),
            (-5., 1.),
            (-2., 4.),
        ]),
    }
}

fn control(ui: &Ui, r: Rect, id: impl std::hash::Hash, label: &str, enabled: bool) -> Response {
    let resp = ui.interact(
        r,
        ui.make_persistent_id(id),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled && ui.is_enabled(), label));
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn button(
    ui: &Ui,
    r: Rect,
    label: &str,
    glyph: Option<Icon>,
    primary: bool,
    enabled: bool,
) -> Response {
    let resp = control(ui, r, ("host-button", label), label, enabled);
    let p = ui.painter();
    let hover = resp.hovered() && enabled;
    let (fill, ink) = if !enabled {
        (PANEL, MUTED)
    } else if primary {
        (
            if hover {
                ACCENT.lerp_to_gamma(TEXT, 0.30)
            } else {
                ACCENT
            },
            ON_ACCENT,
        )
    } else {
        (if hover { SELECTED } else { PANEL }, TEXT)
    };
    p.rect_filled(r, crate::station::RADIUS, fill);
    if !primary || !enabled {
        outline(
            p,
            r,
            crate::station::RADIUS,
            if hover { ACCENT } else { BORDER },
            1.,
        );
    }
    if resp.has_focus() {
        outline(p, r.expand(2.), 2, ACCENT, 1.);
    }
    let font = FontId::proportional(15.);
    let w = p.layout_no_wrap(label.into(), font.clone(), ink).size().x;
    let extra = if glyph.is_some() { 28. } else { 0. };
    let x = r.center().x - (w + extra) * 0.5;
    let after = matches!(glyph, Some(Icon::Enter));
    if let Some(g) = glyph {
        icon(
            p,
            pos2(x + if after { w + 18. } else { 9. }, r.center().y),
            g,
            ink,
        );
    }
    p.text(
        pos2(x + if after { 0. } else { extra }, r.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        ink,
    );
    resp
}

fn host_menu(ui: &mut Ui, h: &HostRow, action: &mut Option<HostAction>) {
    ui.set_min_width(150.);
    if h.connected && ui.button("Resume session").clicked() {
        *action = Some(HostAction::Resume(h.id.clone()));
        ui.close();
    }
    if ui.button("Edit").clicked() {
        *action = Some(HostAction::Edit(h.id.clone()));
        ui.close();
    }
    if ui.button("Copy address").clicked() {
        ui.ctx().copy_text(h.address.clone());
        ui.close();
    }
    if ui.button("Duplicate").clicked() {
        *action = Some(HostAction::Duplicate(h.id.clone()));
        ui.close();
    }
    ui.separator();
    if ui.button("Remove").clicked() {
        *action = Some(HostAction::Delete(h.id.clone()));
        ui.close();
    }
}

fn nav(
    ui: &Ui,
    motion: &mut Motion,
    r: Rect,
    title: &str,
    glyph: Icon,
    selected: bool,
    count: Option<usize>,
) -> Response {
    let resp = control(ui, r, ("nav", title), title, true);
    let p = ui.painter();
    motion.highlight(
        ui,
        resp.id,
        r,
        crate::station::RADIUS,
        resp.hovered(),
        selected,
    );
    if selected {
        p.rect_filled(col(r, 0., 2.), 0, ACCENT);
    }
    if resp.has_focus() {
        outline(p, r, 6, ACCENT, 2.);
    }
    if r.width() < 130. {
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            title,
            FontId::proportional(13.),
            if selected { ACCENT } else { TEXT },
        );
        return resp;
    }
    icon(
        p,
        r.left_center() + vec2(23., 0.),
        glyph,
        if selected { ACCENT } else { MUTED },
    );
    text(
        p,
        col(r, 50., r.width() - 84.),
        title,
        FontId::proportional(15.5),
        if selected { ACCENT } else { TEXT },
    );
    if let Some(n) = count {
        p.text(
            r.right_center() - vec2(14., 0.),
            Align2::RIGHT_CENTER,
            n,
            FontId::monospace(14.),
            if selected { ACCENT } else { MUTED },
        );
    }
    resp
}

impl HostsView {
    pub fn sidebar(&mut self, ui: &mut Ui, hosts: &[HostRow]) -> Option<HostAction> {
        self.motion.begin(ui.ctx());
        let r = ui.available_rect_before_wrap();
        let p = ui.painter();
        p.rect_filled(r, 0, SURFACE);
        p.vline(r.right() - 0.5, r.y_range(), (1., BORDER));
        let content = r.shrink2(vec2(10., 0.));
        let compact = r.height() < 470.;
        let bottom = (r.height() - if compact { 46. } else { 99. }).max(0.);
        p.hline(content.shrink(6.).x_range(), r.top() + bottom, (1., BORDER));
        let mut action = None;
        for (i, (name, glyph, act)) in [
            ("Key manager", Icon::Key, HostAction::Keys),
            ("Settings", Icon::Gear, HostAction::Settings),
        ]
        .into_iter()
        .enumerate()
        {
            let item = if compact {
                let w = content.width() / 2.;
                col(band(content, bottom + 4., 38.), w * i as f32, w)
            } else {
                band(content, bottom + 5. + CONTROL * i as f32, CONTROL)
            };
            if nav(ui, &mut self.motion, item, name, glyph, false, None).clicked() {
                action = Some(act);
            }
        }

        let mut tree = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("host-nav")
                .max_rect(band(content, 0., bottom)),
        );
        tree.shrink_clip_rect(band(content, 0., bottom));
        tree.spacing_mut().item_spacing.y = 0.;
        egui::ScrollArea::vertical()
            .id_salt("group-scroll")
            .auto_shrink([false, false])
            .show(&mut tree, |ui| {
                // Keep all nav, folder, and child controls on one measured grid.
                // A floating scrollbar must not shift rows as a branch expands.
                let nav_width = (content.width() - 5.).max(60.);
                ui.add_space(if compact { 8. } else { 20. });
                if self.switchable && !compact {
                    let strap = ui.allocate_space(vec2(nav_width, 22.)).1;
                    text(
                        ui.painter(),
                        col(strap, 10., nav_width - 10.),
                        "WORKSPACE",
                        FontId::monospace(11.),
                        MUTED,
                    );
                    ui.add_space(5.);
                }
                let starred = hosts.iter().filter(|h| h.starred).count();
                let segmented = compact.then(|| ui.allocate_space(vec2(nav_width, 34.)).1);
                for (index, (title, glyph, filter, count)) in [
                    ("All hosts", Icon::List, Filter::All, Some(hosts.len())),
                    ("Starred", Icon::Star(0.), Filter::Starred, Some(starred)),
                    ("Recent", Icon::Recent, Filter::Recent, None),
                ]
                .into_iter()
                .enumerate()
                {
                    let r = if let Some(row) = segmented {
                        col(row, nav_width * index as f32 / 3., nav_width / 3.)
                    } else {
                        ui.allocate_space(vec2(nav_width, CONTROL)).1
                    };
                    if nav(
                        ui,
                        &mut self.motion,
                        r,
                        title,
                        glyph,
                        self.filter == filter,
                        count,
                    )
                    .clicked()
                    {
                        self.filter = filter;
                        self.search.clear();
                        self.last_index = None;
                        self.key_selection = false;
                        action = Some(HostAction::Hosts);
                    }
                }
                let live = hosts.iter().filter(|h| h.connected).count();
                let active = ui
                    .allocate_space(vec2(nav_width, if compact { 32. } else { 38. }))
                    .1;
                if nav(
                    ui,
                    &mut self.motion,
                    active,
                    "Live sessions",
                    Icon::Terminal,
                    self.filter == Filter::Live,
                    Some(live),
                )
                .clicked()
                {
                    self.filter = Filter::Live;
                    self.search.clear();
                    self.last_index = None;
                    self.key_selection = false;
                    action = Some(HostAction::Hosts);
                }
                ui.add_space(if compact { 6. } else { 14. });
                let (_, heading) =
                    ui.allocate_space(vec2(nav_width, if compact { 35. } else { 59. }));
                let heading = heading.shrink2(vec2(10., 0.));
                ui.painter()
                    .hline(heading.x_range(), heading.top(), (1., BORDER));
                text(
                    ui.painter(),
                    heading,
                    "GROUPS",
                    FontId::monospace(11.),
                    MUTED,
                );
                let add = control(
                    ui,
                    col(heading, heading.width() - 18., 27.),
                    "add-group",
                    "Add group",
                    true,
                )
                .on_hover_text("Add group");
                icon(
                    ui.painter(),
                    add.rect.center(),
                    Icon::Add,
                    if add.hovered() { ACCENT } else { TEXT },
                );
                if add.clicked() {
                    action = Some(HostAction::NewGroup);
                }

                // A direct list, not a path parser: slashes do not create subgroups.
                let mut groups: std::collections::BTreeMap<&str, Vec<&HostRow>> = self
                    .groups
                    .iter()
                    .map(|name| (name.as_str(), Vec::new()))
                    .collect();
                for h in hosts {
                    groups.entry(&h.group).or_default().push(h);
                }
                // Preserve the saved order, then show otherwise unlisted groups
                // (including the implicit "Ungrouped" bucket).
                let ordered: Vec<_> = self
                    .groups
                    .iter()
                    .filter_map(|name| groups.remove_entry(name.as_str()))
                    .collect();
                for (name, mut members) in ordered.into_iter().chain(groups) {
                    let display = if name.is_empty() { "Ungrouped" } else { name };
                    let (_, r) =
                        ui.allocate_space(vec2(nav_width, if compact { 35. } else { 42. }));
                    let open = self.expanded.contains(name);
                    if ui.is_rect_visible(r) {
                        let count = ui.painter().layout_no_wrap(
                            members.len().to_string(),
                            FontId::monospace(13.),
                            TEXT,
                        );
                        let menu_width = 28.;
                        let badge_width = (count.size().x + 12.).max(24.);
                        let end_width = menu_width + badge_width + 4.;
                        let expand = control(
                            ui,
                            col(r, 0., 32.),
                            ("expand", name),
                            "Show hosts",
                            !members.is_empty(),
                        );
                        let pick = control(
                            ui,
                            col(r, 32., r.width() - menu_width - 32.),
                            ("group", name),
                            display,
                            true,
                        )
                        .on_hover_text(display);
                        let active = matches!(&self.filter,Filter::Group(g) if g==name);
                        let p = ui.painter();
                        if open {
                            p.rect_filled(r.shrink2(vec2(0., 2.)), 1, RAISED);
                        }
                        self.motion.highlight(
                            ui,
                            pick.id,
                            r,
                            1,
                            pick.hovered() || expand.hovered(),
                            active,
                        );
                        if pick.has_focus() || expand.has_focus() {
                            outline(p, r, 6, ACCENT, 2.);
                        }
                        if !members.is_empty() {
                            let turn =
                                self.motion
                                    .fade(ui.ctx(), expand.id.with("turn"), open, 0.14);
                            icon(p, expand.rect.center(), Icon::Expand(turn), MUTED);
                        }
                        icon(
                            p,
                            r.left_center() + vec2(42., 0.),
                            Icon::Folder,
                            if active || open { ACCENT } else { MUTED },
                        );
                        text(
                            p,
                            col(r, 58., r.width() - 58. - end_width),
                            display,
                            FontId::proportional(16.),
                            TEXT,
                        );
                        if expand.clicked() && !members.is_empty() {
                            if open {
                                self.expanded.remove(name);
                            } else {
                                self.expanded.insert(name.into());
                            }
                        }
                        if pick.clicked() {
                            self.filter = Filter::Group(name.into());
                            self.search.clear();
                            self.last_index = None;
                            self.key_selection = false;
                            action = Some(HostAction::Hosts);
                        }
                        let more = control(
                            ui,
                            col(r, r.width() - menu_width, menu_width),
                            ("group-options", name),
                            "Group options",
                            !name.is_empty(),
                        );
                        let badge = Rect::from_center_size(
                            r.right_center() - vec2(menu_width + badge_width * 0.5, 0.),
                            vec2(badge_width, 22.),
                        );

                        p.galley(badge.center() - count.size() * 0.5, count, MUTED);
                        if !name.is_empty() {
                            icon(
                                p,
                                more.rect.center(),
                                Icon::More,
                                if more.hovered() || more.has_focus() {
                                    ACCENT
                                } else {
                                    MUTED
                                },
                            );
                            if more.has_focus() {
                                outline(p, more.rect.shrink2(vec2(1., 8.)), 4, ACCENT, 1.);
                            }
                        }
                        if !name.is_empty() {
                            let mut group_menu = |ui: &mut Ui| {
                                if ui.button("Rename group").clicked() {
                                    action = Some(HostAction::RenameGroup(name.into()));
                                    ui.close();
                                }
                                if ui.button("Remove group").clicked() {
                                    action = Some(HostAction::DeleteGroup(name.into()));
                                    ui.close();
                                }
                            };
                            egui::Popup::menu(&more).show(&mut group_menu);
                            pick.context_menu(group_menu);
                        }
                    }
                    if !open || members.is_empty() {
                        continue;
                    }
                    // Reserve the entire branch but build widgets only within
                    // the visible slice, just as show_rows does for the table.
                    const MEMBER_HEIGHT: f32 = 34.;
                    let (_, branch) =
                        ui.allocate_space(vec2(nav_width, members.len() as f32 * MEMBER_HEIGHT));
                    if !ui.is_rect_visible(branch) {
                        continue;
                    }
                    let guide = branch.left() + 42.;
                    let last = branch.bottom() - MEMBER_HEIGHT * 0.5;

                    ui.painter().vline(guide, branch.top()..=last, (1., BORDER));
                    let clip = branch.intersect(ui.clip_rect());
                    let start = ((clip.top() - branch.top()) / MEMBER_HEIGHT).floor() as usize;
                    let end = ((clip.bottom() - branch.top()) / MEMBER_HEIGHT).ceil() as usize;
                    members.sort_by_key(|h| !h.starred);
                    for (i, h) in members.into_iter().enumerate().take(end).skip(start) {
                        let r = band(branch, i as f32 * MEMBER_HEIGHT, MEMBER_HEIGHT);
                        ui.painter()
                            .hline(guide..=guide + 11., r.center().y, (1., BORDER));
                        let r = col(r, 53., r.width() - 53.);
                        let resp = ui
                            .interact(
                                r,
                                ui.make_persistent_id(("tree-host", &h.id)),
                                Sense::click(),
                            )
                            .on_hover_ui(|ui| {
                                ui.label(&h.alias);
                                ui.monospace(&h.address);
                                ui.label("Double-click to connect");
                            });
                        resp.widget_info(|| {
                            WidgetInfo::labeled(WidgetType::SelectableLabel, true, &h.alias)
                        });
                        let selected = self.selected() == Some(&h.id);
                        let p = ui.painter();
                        self.motion
                            .highlight(ui, resp.id, r, 1, resp.hovered(), selected);
                        if resp.has_focus() {
                            outline(p, r, 5, ACCENT, 1.);
                        }
                        let dot = r.left_center() + vec2(13., 0.);
                        if h.connected {
                            p.circle_filled(dot, 4., CONNECTED);
                        } else {
                            p.circle_stroke(dot, 3., (1., MUTED));
                        }
                        text(
                            p,
                            col(r, 26., r.width() - 32.),
                            &h.alias,
                            FontId::monospace(15.),
                            TEXT,
                        );
                        if resp.clicked() {
                            resp.surrender_focus();
                            self.filter = Filter::Group(name.into());
                            self.search.clear();
                            self.selected = Some(h.id.clone());
                            self.last_index = None;
                            self.key_selection = false;
                            action = Some(if resp.double_clicked() {
                                HostAction::Connect(h.id.clone())
                            } else {
                                HostAction::Hosts
                            });
                        }
                    }
                }
            });
        action
    }
}

/// Widths are shared by the pinned header and the scrolling body.
/// The last-used column has a real floor; take the shortfall from Alias/Group.
fn columns(r: Rect, viewport: f32) -> [Rect; 6] {
    let area = (r.width() - 100.).max(0.);
    let weights = if area < 190. {
        [1., 0., 0., 0., 0., 0.]
    } else if area < 430. {
        [0.43, 0.57, 0., 0., 0., 0.]
    } else if viewport < 960. || area < 510. {
        [0.31, 0.36, 0.19, 0.14, 0., 0.]
    } else if viewport < 1100. || area < 650. {
        [0.25, 0.26, 0.16, 0.12, 0.21, 0.]
    } else {
        [0.22, 0.24, 0.16, 0.12, 0.18, 0.08]
    };
    let mut widths = weights.map(|v| area * v);
    if widths[5] > 0. && widths[5] < 100. {
        let missing = 100. - widths[5];
        widths[0] -= missing * 0.5;
        widths[4] -= missing * 0.5;
        widths[5] = 100.;
    }
    let mut x = 64.;
    widths.map(|w| {
        let cell = col(r, x + 6., w - 10.);
        x += w;
        cell
    })
}

fn search_box(ui: &mut Ui, r: Rect, query: &mut String, focus: bool) -> bool {
    let id = ui.make_persistent_id("host-search");
    let p = ui.painter().clone();
    p.rect_filled(r, 1, SURFACE);
    icon(&p, r.left_center() + vec2(23., 0.), Icon::Search, TEXT);
    let has_hint = r.width() >= 410. && query.is_empty();
    let reserve = if has_hint && r.width() >= 540. {
        190.
    } else if has_hint {
        99.
    } else {
        44.
    };
    // The entire search field acts as one control, including its painted
    // magnifier and keycap. The clear target is independent.
    let field = ui
        .interact(
            col(r, 0., r.width() - if query.is_empty() { 0. } else { 44. }),
            id.with("surface"),
            Sense::click() - Sense::focusable_noninteractive(),
        )
        .on_hover_cursor(egui::CursorIcon::Text);
    let response = ui.place(
        col(r, 47., r.width() - 47. - reserve),
        egui::TextEdit::singleline(query)
            .id(id)
            .frame(false)
            .desired_width(f32::INFINITY)
            .font(FontId::proportional(16.))
            .hint_text(if r.width() < 350. {
                "Search"
            } else if r.width() < 520. {
                "Search hosts"
            } else {
                "Search host, user, group or port"
            })
            .vertical_align(egui::Align::Center),
    );
    let mut changed = response.changed();
    if response.hovered() {
        response
            .clone()
            .on_hover_text("Ctrl+F or Space F · Combine terms, e.g. production deploy");
    }
    if (focus || field.clicked()) && ui.is_enabled() {
        response.request_focus();
    }
    // egui removes focus on Escape before a single-line editor is painted.
    if ui.is_enabled()
        && (response.has_focus() || response.lost_focus())
        && ui.input(|i| i.key_pressed(Key::Escape))
    {
        query.clear();
        changed = true;
        response.surrender_focus();
    }
    if response.has_focus() {
        p.hline(r.x_range(), r.bottom(), (2., ACCENT));
    } else {
        p.hline(r.x_range(), r.bottom(), (1., BORDER));
    }
    if has_hint && query.is_empty() {
        for (dx, label) in [(60., "Space F"), (150., "Ctrl+F")] {
            if dx > 100. && r.width() < 540. {
                continue;
            }
            let k = Rect::from_center_size(r.right_center() - vec2(dx, 0.), vec2(82., 26.));
            p.vline(k.left(), k.shrink(5.).y_range(), (1., BORDER));
            p.text(
                k.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::monospace(13.),
                MUTED,
            );
        }
    } else if !query.is_empty() {
        let clear = control(
            ui,
            col(r, r.width() - 44., 44.),
            "clear-query",
            "Clear search",
            true,
        );
        icon(
            &p,
            clear.rect.center(),
            Icon::Clear,
            if clear.hovered() { ACCENT } else { TEXT },
        );
        if clear.clicked() {
            query.clear();
            changed = true;
        }
    }
    changed
}

/// Sparse vector ornament for onboarding. No timer, animation or per-host assets.
fn landscape(p: &Painter, area: Rect, _: &str) {
    let p = p.with_clip_rect(area);
    let c = area.center();
    for x in (-7..=7).map(|i| i as f32 * 14.) {
        p.vline(
            c.x + x,
            c.y - 30. ..=c.y + 30.,
            (1., BORDER.gamma_multiply(0.55)),
        );
    }
    for y in [-28., -14., 0., 14., 28.] {
        p.hline(
            c.x - 100. ..=c.x + 100.,
            c.y + y,
            (1., BORDER.gamma_multiply(0.55)),
        );
    }
    let well = Rect::from_center_size(c, vec2(76., 52.));
    p.rect_filled(well, 5, PANEL);
    outline(&p, well, 5, BORDER, 1.);
    for points in [
        vec![c + vec2(-16., -9.), c + vec2(-7., 0.), c + vec2(-16., 9.)],
        vec![c + vec2(0., 9.), c + vec2(17., 9.)],
    ] {
        p.add(egui::Shape::line(points, (2., ACCENT)));
    }
}

fn inspector(ui: &Ui, r: Rect, h: &HostRow) -> Option<HostAction> {
    let p = ui.painter();
    p.rect_filled(r, 0, SURFACE);
    p.vline(r.left() + 0.5, r.y_range(), (1., BORDER));
    let body = r.shrink2(vec2(22., 22.));
    let (state, ink) = if h.connected {
        ("CONNECTED", CONNECTED)
    } else {
        ("SELECTED HOST", MUTED)
    };
    let mark = band(body, 0., 20.);
    p.circle_filled(mark.left_center() + vec2(4., 0.), 3.5, ink);
    text(
        p,
        col(mark, 18., mark.width() - 18.),
        state,
        FontId::monospace(11.5),
        ink,
    );
    let name = band(body, 29., 38.);
    text(
        p,
        name,
        &h.alias,
        crate::typography::title(ui.ctx(), 29.),
        TEXT,
    );
    ui.interact(
        name,
        ui.make_persistent_id("inspected-name"),
        Sense::hover(),
    )
    .on_hover_text(&h.alias);
    let endpoint = band(body, 71., 22.);
    let address = h.endpoint();
    text(p, endpoint, &address, FontId::monospace(13.), ACCENT);
    ui.interact(
        endpoint,
        ui.make_persistent_id("inspected-address"),
        Sense::hover(),
    )
    .on_hover_text(address);
    let mut y = 118.;
    let port = h.port.map_or_else(|| "22".into(), |n| n.to_string());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let age = last_used(h, now);
    for (title, value) in [
        ("Address", h.address.as_str()),
        ("User", &h.user),
        ("Port", &port),
        ("Group", &h.group),
        ("Last used", &age),
    ] {
        let row = band(body, y, 34.);
        p.hline(row.x_range(), row.top(), (1., BORDER.gamma_multiply(0.55)));
        text(
            p,
            col(row, 0., 75.),
            title,
            FontId::proportional(14.),
            MUTED,
        );
        text(
            p,
            col(row, 81., row.width() - 81.),
            if value.is_empty() { "—" } else { value },
            FontId::monospace(13.),
            TEXT,
        );
        ui.interact(
            row,
            ui.make_persistent_id(("inspected", title)),
            Sense::hover(),
        )
        .on_hover_text(value);
        y += 34.;
    }
    let actions = band(body, body.height() - CONTROL, CONTROL);
    let edit = col(actions, actions.width() - 73., 73.);
    if button(ui, edit, "Edit", None, false, true).clicked() {
        return Some(HostAction::Edit(h.id.clone()));
    }
    let connect = col(actions, 0., actions.width() - 82.);
    if button(
        ui,
        connect,
        "Connect",
        Some(Icon::Enter),
        !h.connected,
        true,
    )
    .on_hover_text("Open a new session · Enter")
    .clicked()
    {
        return Some(HostAction::Connect(h.id.clone()));
    }
    if h.connected
        && button(
            ui,
            actions.translate(vec2(0., -54.)),
            "Resume",
            None,
            true,
            true,
        )
        .clicked()
    {
        return Some(HostAction::Resume(h.id.clone()));
    }
    None
}

fn footer(ui: &Ui, r: Rect, h: &HostRow) -> Option<HostAction> {
    let p = ui.painter();
    p.rect_filled(r, 0, SURFACE);
    p.hline(r.x_range(), r.top(), (1., BORDER));
    let can_resume = h.connected && r.width() >= 420.;
    let tiny = r.width() < 485. || (can_resume && r.width() < 670.);
    let tight = r.width() < 310.;
    let mut end = r.width() - if tight { 6. } else { 10. };
    let edit_width = if tight {
        56.
    } else if tiny {
        64.
    } else {
        101.
    };
    let connect_width = if tight {
        r.width() - 90.
    } else if tiny {
        89.
    } else {
        140.
    };
    let mut next = |w: f32| {
        let a = col(band(r, (r.height() - CONTROL) / 2., CONTROL), end - w, w);
        end -= w + if tiny { 6. } else { 14. };
        a
    };
    let mut action = None;
    if button(
        ui,
        next(edit_width),
        "Edit",
        (!tiny).then_some(Icon::Edit),
        false,
        true,
    )
    .clicked()
    {
        action = Some(HostAction::Edit(h.id.clone()));
    }
    let compact_resume = h.connected && !can_resume;
    if button(
        ui,
        next(connect_width),
        if compact_resume { "Resume" } else { "Connect" },
        (!tiny).then_some(Icon::Enter),
        !can_resume,
        true,
    )
    .on_hover_text(if compact_resume {
        "Return to the open terminal without reconnecting"
    } else {
        "Open a new session · Enter"
    })
    .clicked()
    {
        action = Some(if compact_resume {
            HostAction::Resume(h.id.clone())
        } else {
            HostAction::Connect(h.id.clone())
        });
    }
    if can_resume
        && button(
            ui,
            next(if tiny { 86. } else { 110. }),
            "Resume",
            None,
            true,
            true,
        )
        .on_hover_text("Return to the open terminal without reconnecting")
        .clicked()
    {
        action = Some(HostAction::Resume(h.id.clone()));
    }
    if !tight {
        let pad = if end > 312. && r.height() >= 65. {
            let square = Rect::from_center_size(r.left_center() + vec2(34., 0.), vec2(42., 42.));

            let c = square.center();
            let ink = if h.connected { CONNECTED } else { ACCENT };
            p.add(egui::Shape::line(
                vec![c + vec2(-9., -6.), c + vec2(-3., 0.), c + vec2(-9., 6.)],
                (2., ink),
            ));
            p.hline(c.x..=c.x + 10., c.y + 6., (2., ink));
            69.
        } else {
            13.
        };
        let label = col(r, pad, end - pad - 3.);
        let endpoint = h.endpoint();
        let show_address = label.width() > 108. && !endpoint.is_empty();
        let center = label.height() * 0.5;
        let alias = if show_address {
            band(label, center - 22., 24.)
        } else {
            label
        };
        text(p, alias, &h.alias, FontId::monospace(17.), TEXT);
        if show_address {
            text(
                p,
                band(label, center + 2., 20.),
                &endpoint,
                FontId::monospace(13.),
                MUTED,
            );
        }
        ui.interact(
            label,
            ui.make_persistent_id("selected-host"),
            Sense::hover(),
        )
        .on_hover_text(format!("{}\n{endpoint}", h.alias));
    }
    action
}

fn table_row(
    ui: &Ui,
    motion: &mut Motion,
    r: Rect,
    host: &HostRow,
    selected: bool,
    keyboard: bool,
    now: u64,
) -> (bool, Option<HostAction>) {
    let p = ui.painter();
    let mut action = None;
    let hit = ui.interact(
        col(r, 36., r.width() - 72.),
        ui.make_persistent_id(("row", &host.id)),
        Sense::click(),
    );
    let status = if host.connected {
        "Connected"
    } else {
        "Not connected"
    };
    hit.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            format!("{} · {} · {}", host.alias, host.address, status),
        )
    });
    let star = control(
        ui,
        col(r, 0., 36.),
        ("star", &host.id),
        if host.starred {
            "Remove star"
        } else {
            "Star host"
        },
        true,
    );
    let opts = control(
        ui,
        col(r, r.width() - 36., 36.),
        ("more", &host.id),
        "Host options",
        true,
    );
    let highlight = r.expand2(vec2(5., 0.));
    motion.highlight(
        ui,
        hit.id,
        highlight,
        3,
        hit.hovered() || star.hovered() || opts.hovered(),
        selected,
    );
    if selected {
        p.rect_filled(col(highlight, 0., 3.), 1, ACCENT);
        if keyboard {
            outline(p, highlight, 3, ACCENT, 2.);
        }
    }

    let fill = motion.fade(ui.ctx(), star.id.with("fill"), host.starred, 0.13);
    let over = motion.fade(ui.ctx(), star.id.with("over"), star.hovered(), 0.10);
    icon(
        p,
        star.rect.center(),
        Icon::Star(fill),
        MUTED.lerp_to_gamma(STARRED, fill.max(over)),
    );
    if star.clicked() {
        action = Some(HostAction::ToggleStar(host.id.clone()));
    }
    if host.connected {
        p.circle_filled(r.left_center() + vec2(51., 0.), 5.5, CONNECTED);
    }
    let port = host
        .port
        .map(|n| n.to_string())
        .unwrap_or_else(|| "22".into());
    let age = last_used(host, now);
    let values = [
        &host.alias,
        &host.address,
        &host.user,
        &port,
        &host.group,
        &age,
    ];
    for (i, cell) in columns(r, ui.ctx().content_rect().width())
        .into_iter()
        .enumerate()
    {
        let value = values[i];
        let font = match i {
            0 => FontId::monospace(15.),
            1..=3 => FontId::monospace(13.5),
            _ => FontId::proportional(15.),
        };
        let color = match i {
            5 if host.connected => CONNECTED,
            0 if selected => ACCENT,
            0 => TEXT,
            _ if selected => TEXT,
            _ => MUTED,
        };
        text(
            p,
            cell,
            if value.is_empty() { "—" } else { value },
            font,
            color,
        );
    }
    icon(
        p,
        opts.rect.center(),
        Icon::More,
        if opts.hovered() { ACCENT } else { TEXT },
    );
    if star.has_focus() {
        outline(p, star.rect.shrink(2.), 5, ACCENT, 2.);
    }
    if opts.has_focus() {
        outline(p, opts.rect.shrink(2.), 5, ACCENT, 2.);
    }
    let picked = hit.clicked() || opts.clicked() || hit.secondary_clicked();
    if hit.double_clicked() {
        action = Some(HostAction::Connect(host.id.clone()));
    }
    hit.context_menu(|ui| host_menu(ui, host, &mut action));
    egui::Popup::menu(&opts).show(|ui| host_menu(ui, host, &mut action));
    hit.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_ui(|ui| {
            ui.label(format!("{} · {status}", host.alias));
            ui.monospace(&host.address);
            if !host.user.is_empty() {
                ui.label(format!("User: {}", host.user));
            }
            ui.label(format!("Port: {port}"));
            if !host.group.is_empty() {
                ui.label(format!("Group: {}", host.group));
            }
        });
    (picked, action)
}

impl HostsView {
    /// Keep a collapsed sidebar's scope visible and independently removable.
    fn scope_summary(&mut self, ui: &Ui, r: Rect, shown: usize, total: usize) {
        let scope = match &self.filter {
            Filter::All => None,
            Filter::Starred => Some("Starred"),
            Filter::Recent => Some("Recent"),
            Filter::Live => Some("Live sessions"),
            Filter::Group(name) if name.is_empty() => Some("Ungrouped"),
            Filter::Group(name) => Some(name.as_str()),
        };
        let summary = if self.search.trim().is_empty() && scope.is_none() {
            format!("{total} total")
        } else {
            format!("{shown} / {total}")
        };
        let p = ui.painter();
        let font = FontId::monospace(14.);
        let w = p
            .layout_no_wrap(summary.clone(), font.clone(), MUTED)
            .size()
            .x
            .ceil();
        // A 590-point window with its rail open already shows the active
        // group. Prefer the useful count over a second, two-letter chip.
        if r.width() < 96. {
            text(p, r, &summary, font, MUTED);
            return;
        }
        let offset = if r.width() >= w + if scope.is_some() { 92. } else { 0. } {
            text(p, col(r, 0., w + 1.), &summary, font, MUTED);
            w + 16.
        } else {
            0.
        };
        if let Some(scope) = scope
            && r.width() - offset > 61.
        {
            let width = (p
                .layout_no_wrap(scope.to_owned(), FontId::proportional(15.), TEXT)
                .size()
                .x
                + 47.)
                .min(r.width() - offset);
            let area = col(r, offset, width);
            let reset = control(ui, area, "remove-host-filter", "Remove host filter", true)
                .on_hover_text(format!("Remove {scope} filter and keep the search"));
            let chip = area.shrink2(vec2(0., 6.));
            p.rect_filled(chip, 6, if reset.hovered() { HOVER } else { SELECTED });
            if reset.has_focus() {
                outline(p, chip, 6, ACCENT, 2.);
            }
            text(
                p,
                col(chip, 11., width - 43.),
                scope,
                FontId::proportional(15.),
                TEXT,
            );
            icon(p, chip.right_center() - vec2(16., 0.), Icon::Clear, ACCENT);
            if reset.clicked() {
                self.filter = Filter::All;
                self.last_index = None;
                self.key_selection = false;
                reset.surrender_focus();
            }
        }
    }

    fn empty_state(&mut self, ui: &mut Ui, area: Rect, first_run: bool) -> Option<HostAction> {
        let searching = !self.search.trim().is_empty();
        let (heading, hint, label, width) = if first_run {
            (
                "No saved hosts",
                "Add an SSH address or an alias from your config.",
                "Add your first host",
                200.,
            )
        } else if searching {
            (
                "No matching hosts",
                "Try another alias, address or user.",
                "Clear search",
                156.,
            )
        } else {
            let (title, hint) = match self.filter {
                Filter::Starred => (
                    "No starred hosts",
                    "Select the star next to a host to pin it here.",
                ),
                Filter::Live => (
                    "No live sessions",
                    "Connect to a host and it will appear here.",
                ),
                Filter::Recent => (
                    "No recent connections",
                    "Hosts appear here after you connect.",
                ),
                _ => (
                    "This group is empty",
                    "Edit a host to assign it to this group.",
                ),
            };
            (title, hint, "Show all hosts", 166.)
        };
        let show_hint = area.height() >= 136. && area.width() >= 380.;
        let copy_height = if show_hint {
            78.
        } else if area.height() >= 92. {
            44.
        } else {
            0.
        };
        let top = area.center().y - (copy_height + CONTROL) * 0.5;
        let centered = |dy| pos2(area.center().x, top + dy);
        if copy_height > 0. {
            ui.painter().text(
                centered(12.),
                Align2::CENTER_CENTER,
                heading,
                FontId::proportional(21.),
                TEXT,
            );
        }
        if show_hint {
            ui.painter().text(
                centered(42.),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(15.),
                MUTED,
            );
        }
        let rect =
            Rect::from_center_size(centered(copy_height + CONTROL * 0.5), vec2(width, CONTROL));
        if area.height() >= CONTROL && button(ui, rect, label, None, first_run, true).clicked() {
            if first_run {
                return Some(HostAction::NewHost);
            } else if searching {
                self.search.clear();
            } else {
                self.filter = Filter::All;
            }
        }
        None
    }

    pub fn table(&mut self, ui: &mut Ui, hosts: &[HostRow]) -> Option<HostAction> {
        self.motion.begin(ui.ctx());
        let bounds = ui.available_rect_before_wrap();
        let viewport = ui.ctx().content_rect().width();
        let short = bounds.height() < 520.;
        let inspect =
            !self.cards && bounds.width() >= 1100. && bounds.height() >= 548. && !hosts.is_empty();
        let card = col(bounds, bounds.width() - 280., 280.);
        let table = if inspect {
            col(bounds, 0., bounds.width() - 280.)
        } else {
            bounds
        };
        let padding = if table.width() < 700. {
            16.
        } else if inspect {
            22.
        } else {
            36.
        };
        let r = table.shrink2(vec2(padding, 0.));
        if r.width() < 200. {
            return None;
        }
        let p = ui.painter().clone();
        p.rect_filled(bounds, 0, BG);
        let mut action = None;
        let head = band(r, if short { 8. } else { 23. }, CONTROL);
        let add_width = if r.width() < 275. { 115. } else { 145. };
        text(
            &p,
            col(head, 0., 149_f32.min(r.width() - add_width - 5.)),
            if self.switchable {
                "Hosts"
            } else if r.width() > 465. {
                "Inventory"
            } else {
                "Hosts"
            },
            crate::typography::title(ui.ctx(), if r.width() > 465. { 29. } else { 24. }),
            TEXT,
        );
        if button(
            ui,
            col(head, r.width() - add_width, add_width),
            "Add host",
            Some(Icon::Add),
            true,
            true,
        )
        .clicked()
        {
            action = Some(HostAction::NewHost);
        }
        let search_line = band(r, if short { 60. } else { 79. }, CONTROL);
        let mut search = search_line;
        if self.switchable {
            let switch_width = if search_line.width() < 370. {
                78.
            } else {
                135.
            };
            let x = search_line.width() - switch_width;
            let controls = col(search_line, x, switch_width);
            search = col(search_line, 0., x - 10.);
            let mut toggle = None;
            if switch_width > 100. {
                let w = switch_width / 2. - 2.;
                for (i, label, cards) in [(0, "Cards", true), (1, "List", false)] {
                    let resp = button(
                        ui,
                        col(controls, i as f32 * (w + 4.), w),
                        label,
                        None,
                        self.cards == cards,
                        true,
                    );
                    if resp.clicked() && self.cards != cards {
                        toggle = Some((cards, resp));
                    }
                }
            } else {
                let other = if self.cards { "List" } else { "Cards" };
                let resp = button(ui, controls, other, None, false, true)
                    .on_hover_text("Switch catalogue layout");
                if resp.clicked() {
                    toggle = Some((!self.cards, resp));
                }
            }
            if let Some((cards, resp)) = toggle {
                ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                resp.surrender_focus();
                self.cards = cards;
                self.offset = 0.;
                self.last_index = None;
            }
        }
        // This scope is disabled for sheets, prompts and the command menu.
        // Never install a global shortcut: Ctrl+F belongs to a focused PTY.
        let unlocked =
            ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx()) && ui.input(|i| i.focused);
        let search_id = ui.make_persistent_id("host-search");
        if unlocked && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
            // A fast typist can deliver a query in the shortcut frame.
            ui.memory_mut(|m| m.request_focus(search_id));
            self.focus_search = true;
        }
        let from_search = unlocked
            && ui.memory(|m| m.has_focus(search_id))
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown));
        let allow_keys = unlocked && !self.focus_search && ui.memory(|m| m.focused().is_none());
        if search_box(
            ui,
            search,
            &mut self.search,
            std::mem::take(&mut self.focus_search),
        ) {
            self.last_index = None;
            self.key_selection = false;
        }
        let shortcuts = self.cards && !short && r.width() >= 710. && !self.groups.is_empty();
        if shortcuts
            && let Some(filter) =
                gallery::group_shelf(ui, band(r, 133., 42.), &self.groups, &self.filter)
        {
            self.filter = filter;
            self.last_index = None;
            self.key_selection = false;
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
        }
        let header = band(
            r,
            if short {
                110.
            } else if shortcuts {
                184.
            } else {
                133.
            },
            if short { 32. } else { 48. },
        );
        let rows = self.visible(hosts);
        self.scope_summary(
            ui,
            col(
                head,
                if r.width() > 465. { 150. } else { 102. },
                r.width() - add_width - if r.width() > 465. { 170. } else { 116. },
            ),
            rows.len(),
            hosts.len(),
        );
        if rows.is_empty() {
            let empty = Rect::from_min_max(header.min, bounds.max - vec2(padding, 8.));
            if hosts.is_empty() && empty.height() > 310. && empty.width() > 420. {
                let art = Rect::from_center_size(empty.center() - vec2(0., 130.), vec2(225., 85.));
                landscape(&p, art, "mars");
            }
            return self.empty_state(ui, empty, hosts.is_empty()).or(action);
        }
        if search.width() > 450.
            && !self.search.is_empty()
            && ui.memory(|m| m.has_focus(search_id))
            && p.layout_no_wrap(self.search.clone(), FontId::proportional(16.), TEXT)
                .size()
                .x
                < search.width() - 230.
        {
            // The default monospace face lacks a down arrow. Draw one to keep
            // this affordance independent of installed fonts.
            let label = p.text(
                search.right_center() - vec2(51., 0.),
                Align2::RIGHT_CENTER,
                "Results",
                FontId::proportional(14.),
                MUTED,
            );
            let center = label.left_center() - vec2(17., 0.);
            let key = Rect::from_center_size(center, vec2(22., 22.));
            p.rect_filled(key, 4, HOVER);
            outline(&p, key, 4, BORDER, 1.);
            p.line_segment(
                [center - vec2(0., 5.), center + vec2(0., 5.)],
                stroke(MUTED),
            );
            p.add(egui::Shape::line(
                vec![
                    center + vec2(-4., 1.),
                    center + vec2(0., 5.),
                    center + vec2(4., 1.),
                ],
                stroke(MUTED),
            ));
        }
        let foot_h = if short { 54. } else { 76. };
        let foot = band(
            r,
            r.height() - foot_h - if short { 8. } else { 26. },
            foot_h,
        )
        .expand2(vec2(6., 0.));
        let shelf = Rect::from_min_max(
            header.min - vec2(6., 0.),
            if inspect {
                r.max + vec2(6., -16.)
            } else {
                foot.right_top() - vec2(0., if short { 8. } else { 16. })
            },
        );
        let plate = band(shelf, 0., header.height());
        if self.cards {
            let catalog = match &self.filter {
                Filter::All => "All connections",
                Filter::Starred => "Starred",
                Filter::Recent => "Recent",
                Filter::Live => "Live sessions",
                Filter::Group(name) if name.is_empty() => "Ungrouped",
                Filter::Group(name) => name,
            };
            text(
                &p,
                col(header, 0., header.width()),
                catalog,
                crate::typography::title(ui.ctx(), if short { 16. } else { 18. }),
                TEXT,
            );
        } else {
            for (cell, title) in columns(header, viewport).into_iter().zip([
                "Alias",
                "Address",
                "User",
                "Port",
                "Group",
                "Last used",
            ]) {
                text(&p, cell, title, FontId::monospace(12.), MUTED);
            }
            p.hline(header.x_range(), header.bottom(), (1., BORDER));
        }
        let area = Rect::from_min_max(plate.left_bottom(), shelf.max);
        let gallery = self
            .cards
            .then(|| gallery::Gallery::new((area.width() - 15.).max(190.), short));
        let stride = gallery.as_ref().map_or(1, |g| g.columns);
        // At the minimum window height, keep two complete choices visible.
        let row_height = gallery
            .as_ref()
            .map_or_else(|| (area.height() / 2.).clamp(42., ROW), |g| g.height);
        let mut current = rows
            .iter()
            .position(|h| self.selected() == Some(&h.id))
            .unwrap_or_default();
        if from_search {
            ui.memory_mut(|m| m.surrender_focus(search_id));
            current = 0;
            self.selected = Some(rows[current].id.clone());
            self.key_selection = true;
        }
        let mut jump = from_search || self.last_index != Some(current);
        if allow_keys {
            let page = ((area.height() / row_height).floor() as isize - 1).max(1);
            for (key, delta) in [
                (Key::ArrowDown, stride as isize),
                (Key::ArrowUp, -(stride as isize)),
                (Key::ArrowLeft, if self.cards { -1 } else { 0 }),
                (Key::ArrowRight, if self.cards { 1 } else { 0 }),
                (Key::PageDown, page * stride as isize),
                (Key::PageUp, -page * stride as isize),
                (Key::Home, -(rows.len() as isize)),
                (Key::End, rows.len() as isize),
            ] {
                if delta != 0 && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                    current = current.saturating_add_signed(delta).min(rows.len() - 1);
                    self.selected = Some(rows[current].id.clone());
                    self.key_selection = true;
                    jump = true;
                }
            }
            // A key held while leaving a navigation button can repeat here.
            // Unlike list traversal, connecting requires a fresh press.
            if ui.input_mut(|i| {
                i.events.iter().any(|event| matches!(event,
                    egui::Event::Key { key: Key::Enter, pressed: true, repeat: false, modifiers, .. }
                        if modifiers.matches_logically(egui::Modifiers::NONE)
                )) && i.consume_key(egui::Modifiers::NONE, Key::Enter)
            }) {
                action = Some(HostAction::Connect(rows[current].id.clone()));
            }
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        if area.is_positive() {
            let mut body = ui.new_child(egui::UiBuilder::new().id_salt("host-body").max_rect(area));
            body.shrink_clip_rect(area);
            body.spacing_mut().item_spacing.y = 0.;
            let mut scroll = egui::ScrollArea::vertical()
                .id_salt(("host-scroll", self.cards))
                .auto_shrink([false, false]);
            if jump {
                let y = gallery
                    .as_ref()
                    .map_or(current as f32 * row_height, |g| g.y_for(current));
                let visible = area.height();
                let reveal_height = gallery.as_ref().map_or(row_height, |g| g.height - g.gap_y);
                if y < self.offset {
                    scroll = scroll.vertical_scroll_offset(y);
                } else if y + reveal_height > self.offset + visible {
                    scroll = scroll.vertical_scroll_offset((y + reveal_height - visible).max(0.));
                }
            }
            let result = if let Some(grid) = gallery {
                scroll.show_rows(&mut body, row_height, grid.rows(rows.len()), |ui, range| {
                    for line in range {
                        let (_, row) = ui.allocate_space(vec2(ui.available_width(), row_height));
                        if !ui.is_rect_visible(row) {
                            continue;
                        }
                        let (start, end) = grid.row_span(line, rows.len());
                        let (pick, act) = grid.lane(
                            ui,
                            row,
                            &rows[start..end],
                            start,
                            (current, self.key_selection),
                            now,
                        );
                        if let Some(i) = pick {
                            current = i;
                            self.key_selection = false;
                            self.selected = Some(rows[i].id.clone());
                        }
                        if act.is_some() {
                            action = act;
                        }
                    }
                })
            } else {
                scroll.show_rows(&mut body, row_height, rows.len(), |ui, range| {
                    for i in range {
                        let (_, row) = ui.allocate_space(vec2(ui.available_width(), row_height));
                        if !ui.is_rect_visible(row) {
                            continue;
                        }
                        let (picked, act) = table_row(
                            ui,
                            &mut self.motion,
                            row.shrink2(vec2(6., 0.)),
                            rows[i],
                            i == current,
                            self.key_selection,
                            now,
                        );
                        if picked {
                            current = i;
                            self.key_selection = false;
                            self.selected = Some(rows[i].id.clone());
                        }
                        if act.is_some() {
                            action = act;
                        }
                    }
                })
            };
            self.offset = result.state.offset.y;
        }
        self.last_index = Some(current);
        if inspect {
            inspector(ui, card, rows[current]).or(action)
        } else {
            footer(ui, foot, rows[current]).or(action)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(id: &str, group: &str, last_used: Option<u64>) -> HostRow {
        HostRow {
            id: id.into(),
            alias: id.into(),
            group: group.into(),
            last_used,
            ..HostRow::default()
        }
    }

    fn names<'a>(v: &mut HostsView, hosts: &'a [HostRow]) -> Vec<&'a str> {
        v.visible(hosts)
            .into_iter()
            .map(|h| h.id.as_str())
            .collect()
    }

    #[test]
    fn live_filter_excludes_recent_but_disconnected_hosts() {
        let offline = host("used-to-be-live", "Fleet", Some(100));
        let mut online = host("live-now", "Fleet", None);
        online.connected = true;
        let hosts = [offline, online];
        let mut screen = Screen::default();
        screen.frame(1440., &hosts, vec![]);
        assert!(
            screen.has("Live sessions"),
            "the library should expose live sessions"
        );
        let p = screen.point("Live sessions");
        screen.click(&hosts, p);
        assert!(!screen.view.filter.matches(&hosts[0]));
        assert!(screen.view.filter.matches(&hosts[1]));
    }

    #[test]
    fn cards_list_switch_does_not_connect_or_reset_search() {
        let rows = [host("first", "Lab", None), host("second", "Lab", None)];
        let mut s = Screen::default();
        s.view.start_in_gallery(true);
        s.view.search = "lab".into();
        s.view.select("second");
        s.frame(950., &rows, vec![]);
        assert!(s.has("first") && s.has("second"));
        let list = s.point("List");
        assert_eq!(s.click(&rows, list), None);
        s.frame(950., &rows, vec![]);
        assert!(!s.view.cards);
        assert_eq!(s.view.search, "lab");
        assert_eq!(s.view.selected(), Some("second"));
    }

    #[test]
    fn workflow_compact_search_keeps_two_full_matches_and_the_live_selection() {
        let rows = [host("first", "Lab", None), host("second", "Lab", None)];
        let mut s = Screen {
            height: Some(296.),
            ..Default::default()
        };
        s.view.select("second");
        s.frame(590., &rows, vec![]);
        s.view.focus_search();
        s.frame(590., &rows, vec![]);
        s.frame(590., &rows, vec![egui::Event::Text("lab".into())]);
        s.frame(590., &rows, vec![]);
        assert_eq!(s.view.selected(), Some("second"));
        assert_eq!(s.view.offset, 0.);
        assert!(s.has("first") && s.has("second") && s.has("Results"));
    }

    #[test]
    fn workflow_ctrl_f_accepts_an_immediate_query_without_activation() {
        let rows = [host("first", "Lab", None), host("second", "Lab", None)];
        let mut s = Screen::default();
        s.frame(900., &rows, vec![]);
        let mut events = press(Key::F);
        if let egui::Event::Key { modifiers, .. } = &mut events[0] {
            *modifiers = egui::Modifiers {
                ctrl: true,
                command: true,
                ..Default::default()
            };
        }
        events.push(egui::Event::Text("sec".into()));
        assert_eq!(s.frame(900., &rows, events), None);
        assert_eq!(s.view.search, "sec");
        assert_eq!(s.view.selected(), Some("second"));
        assert!(s.ctx.wants_keyboard_input());
    }

    #[test]
    fn workflow_remove_scope_retains_query_and_updates_live_count() {
        let mut rows = vec![
            host("a", "Lab", None),
            host("b", "Ops", None),
            host("c", "Ops", None),
        ];
        rows[0].user = "deploy".into();
        rows[1].user = "deploy".into();
        for width in [590., 1440.] {
            let mut s = Screen::default();
            s.view.filter = Filter::Group("Lab".into());
            s.view.search = "deploy".into();
            s.frame(width, &rows, vec![]);
            assert!(s.has("1 / 3") && !s.has("b"));
            let scope = s
                .labels
                .iter()
                .find(|(t, p)| t == "Lab" && p.y < 80.)
                .expect("visible scope")
                .1;
            s.click(&rows, scope);
            s.frame(width, &rows, vec![]);
            assert_eq!(s.view.filter, Filter::All);
            assert_eq!(s.view.search, "deploy");
            assert!(s.has("2 / 3") && s.has("b") && !s.has("c"));
        }
    }

    #[test]
    fn workflow_group_and_port_search_must_match_one_host() {
        let mut rows = vec![host("web-1", "Москва", None), host("web-2", "Lab", None)];
        rows[0].user = "Deploy".into();
        rows[0].port = Some(2222);
        let mut v = HostsView::default();
        for query in [" МОСКВА  deploy   WEB ", "2222 web", "Москва"] {
            v.search = query.into();
            assert_eq!(names(&mut v, &rows), ["web-1"]);
        }
        v.search = "Lab deploy".into();
        assert!(names(&mut v, &rows).is_empty());
    }

    #[test]
    fn stars_move_to_top_without_changing_selection_or_triggering_connect() {
        let mut rows = vec![
            host("a", "", None),
            host("b", "", None),
            host("c", "", None),
        ];
        let mut view = HostsView::default();
        view.select("b");
        rows[2].starred = true;
        assert_eq!(names(&mut view, &rows), ["c", "a", "b"]);
        assert_eq!(view.selected(), Some("b"));
        view.filter = Filter::Starred;
        assert_eq!(names(&mut view, &rows), ["c"]);
        assert_eq!(view.selected(), Some("c"));
        rows[2].starred = false;
        assert!(names(&mut view, &rows).is_empty());
        assert_eq!(view.selected(), None);
    }

    #[test]
    fn flat_groups_filter_before_case_insensitive_search() {
        let mut rows = vec![
            host("Máquina", "A", None),
            host("Вена", "A", None),
            host("peer", "AB", None),
        ];
        rows[0].address = "Node.example".into();
        rows[1].user = "Deploy".into();
        rows[2].user = "Deploy".into();
        let mut view = HostsView {
            filter: Filter::Group("A".into()),
            ..Default::default()
        };
        for (query, expected) in [(" вЕНА ", "Вена"), ("DEPLOY", "Вена"), ("node.", "Máquina")]
        {
            view.search = query.into();
            assert_eq!(names(&mut view, &rows), [expected]);
        }
        view.search = "no matches".into();
        assert!(names(&mut view, &rows).is_empty());
        assert!(view.selected().is_none());
    }

    #[test]
    fn recent_excludes_never_connected_hosts_and_sorts_by_time() {
        let rows = [
            host("a", "", Some(20)),
            host("b", "", None),
            host("c", "", Some(80)),
        ];
        let mut v = HostsView {
            filter: Filter::Recent,
            ..Default::default()
        };
        assert_eq!(names(&mut v, &rows), ["c", "a"]);
        assert_eq!(last_used(&rows[1], 100), "Never");
        assert_eq!(last_used(&rows[0], 100), "1m ago");
        assert_eq!(last_used(&rows[2], 10), "Now");
        assert_eq!(last_used(&rows[2], 90_000), "Yesterday");
    }

    #[derive(Default)]
    struct Screen {
        view: HostsView,
        ctx: egui::Context,
        labels: Vec<(String, Pos2)>,
        shapes: usize,
        height: Option<f32>,
        side_width: Option<f32>,
        paint: Vec<egui::epaint::ClippedShape>,
    }

    impl Screen {
        fn frame(
            &mut self,
            width: f32,
            hosts: &[HostRow],
            events: Vec<egui::Event>,
        ) -> Option<HostAction> {
            let mut action = None;
            let output = self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        vec2(width, self.height.unwrap_or(640.)),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    if width >= 960. || self.side_width.is_some() {
                        egui::SidePanel::left("hosts")
                            .frame(egui::Frame::NONE)
                            .exact_width(self.side_width.unwrap_or(264.))
                            .show(ctx, |ui| {
                                action = self.view.sidebar(ui, hosts);
                            });
                    }
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            action = self.view.table(ui, hosts).or(action.take());
                        });
                },
            );
            self.shapes = output.shapes.len();
            self.labels = output
                .shapes
                .iter()
                .filter_map(|s| {
                    if let egui::Shape::Text(t) = &s.shape {
                        let p = t.pos + t.galley.size() * 0.5;
                        if s.clip_rect.contains(p) {
                            return Some((t.galley.text().to_owned(), p));
                        }
                    }
                    None
                })
                .collect();
            self.paint = output.shapes;
            action
        }

        fn background(&self, label: &str, height: f32) -> Color32 {
            let point = self.point(label);
            self.paint
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if r.rect.contains(point)
                            && r.rect.height() == height
                            && r.rect.width() > 150.
                            && r.fill != Color32::TRANSPARENT =>
                    {
                        Some(r.fill)
                    }
                    _ => None,
                })
                .unwrap_or(Color32::TRANSPARENT)
        }

        fn star_alpha(&self) -> u8 {
            self.paint
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Mesh(mesh) if mesh.vertices.len() == 11 => {
                        Some(mesh.vertices[0].color.a())
                    }
                    _ => None,
                })
                .unwrap_or(0)
        }

        fn chevron_tip(&self) -> Pos2 {
            let y = self.point("Lab").y;
            self.paint
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Path(path)
                        if path.points.len() == 3
                            && path.points[1].x < 32.
                            && (path.points[1].y - y).abs() < 5. =>
                    {
                        Some(path.points[1])
                    }
                    _ => None,
                })
                .expect("group disclosure chevron")
        }

        fn has(&self, label: &str) -> bool {
            self.labels.iter().any(|(s, _)| s == label)
        }

        fn point(&self, label: &str) -> Pos2 {
            self.labels
                .iter()
                .find(|(t, _)| t == label)
                .map(|p| p.1)
                .unwrap_or_else(|| panic!("missing {label}: {:?}", self.labels))
        }

        fn mouse(&mut self, hosts: &[HostRow], pos: Pos2, pressed: bool) -> Option<HostAction> {
            self.frame(
                self.ctx.content_rect().width(),
                hosts,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            )
        }

        fn click(&mut self, hosts: &[HostRow], pos: Pos2) -> Option<HostAction> {
            self.mouse(hosts, pos, true);
            self.mouse(hosts, pos, false)
        }
    }

    #[test]
    fn row_backdrop_eases_without_delaying_selection_or_moving_hit_targets() {
        let rows = [host("first", "", None), host("second", "", None)];
        let mut s = Screen::default();
        s.frame(900., &rows, vec![]);
        let point = s.point("second");
        assert_eq!(s.background("first", ROW), SELECTED);
        assert_eq!(s.background("second", ROW), Color32::TRANSPARENT);
        s.frame(900., &rows, press(Key::ArrowDown));
        assert_eq!(s.view.selected(), Some("second"));
        let mid = s.background("second", ROW);
        assert!(
            (1..255).contains(&mid.a()),
            "expected an in-between fill: {mid:?}"
        );
        assert_eq!(
            s.frame(900., &rows, press(Key::Enter)),
            Some(HostAction::Connect("second".into()))
        );
        for _ in 0..12 {
            s.frame(900., &rows, vec![]);
            assert_eq!(s.point("second"), point);
        }
        assert_eq!(s.background("second", ROW), SELECTED);
        assert_eq!(s.background("first", ROW), Color32::TRANSPARENT);
    }

    #[test]
    fn sidebar_hover_and_disclosure_ease_without_delaying_group_expansion() {
        let rows = [host("server", "Lab", None)];
        let mut s = Screen::default();
        s.frame(1440., &rows, vec![]);
        let closed = s.chevron_tip();
        let pos = s.point("Starred");
        s.frame(1440., &rows, vec![egui::Event::PointerMoved(pos)]);
        assert!((1..255).contains(&s.background("Starred", CONTROL).a()));
        s.click(&rows, closed);
        s.frame(1440., &rows, vec![]);
        let mid = s.chevron_tip();
        assert!(s.point("server").x < 264., "tree should already be open");
        for _ in 0..12 {
            s.frame(1440., &rows, vec![]);
        }
        let open = s.chevron_tip();
        assert!(open.x < mid.x && mid.x < closed.x && closed.y < mid.y && mid.y < open.y);
    }

    #[test]
    fn star_feedback_follows_host_identity_when_sorting_changes() {
        let mut rows = [host("one", "", None), host("two", "", None)];
        let mut s = Screen::default();
        s.frame(900., &rows, vec![]);
        assert_eq!(s.star_alpha(), 0);
        rows[1].starred = true;
        s.frame(900., &rows, vec![]);
        assert!(s.point("two").y < s.point("one").y);
        assert!((1..255).contains(&s.star_alpha()));
        for _ in 0..12 {
            s.frame(900., &rows, vec![]);
        }
        assert_eq!(s.star_alpha(), 255);
        assert_eq!(s.view.selected(), Some("one"));
    }

    #[test]
    fn reduced_motion_snaps_and_does_not_resume_a_stale_transition() {
        let mut rows = [host("a", "", None), host("b", "", None)];
        let mut s = Screen::default();
        s.frame(900., &rows, vec![]);
        s.frame(900., &rows, press(Key::ArrowDown));
        s.view.set_reduce_motion(true);
        rows[1].starred = true;
        s.frame(900., &rows, vec![]);
        assert_eq!(s.background("b", ROW), SELECTED);
        assert_eq!(s.background("a", ROW), Color32::TRANSPARENT);
        assert_eq!(s.star_alpha(), 255);
        assert!(s.view.motion.states.is_empty());
        s.view.set_reduce_motion(false);
        s.frame(900., &rows, vec![]);
        assert_eq!(s.background("b", ROW), SELECTED);
        assert_eq!(s.star_alpha(), 255);
    }

    #[test]
    fn motion_cache_tracks_only_the_current_and_previous_viewport() {
        let rows: Vec<_> = (0..4096)
            .map(|i| host(&format!("db-{i}"), "Lab", None))
            .collect();
        let mut s = Screen::default();
        s.view.expanded.insert("Lab".into());
        for row in rows.iter().step_by(128) {
            s.view.select(&row.id);
            s.frame(1440., &rows, vec![]);
            assert!(s.view.motion.states.len() < 160);
        }
    }

    #[test]
    fn selecting_a_row_releases_search_for_space_commands() {
        let rows = [host("first", "Lab", None), host("second", "Lab", None)];
        let mut screen = Screen::default();
        screen.view.focus_search();
        screen.frame(1440., &rows, vec![]);
        assert!(screen.ctx.wants_keyboard_input());
        screen.frame(1440., &rows, vec![egui::Event::Text("se".into())]);
        assert_eq!(screen.view.search, "se");
        let row = screen.point("second");
        screen.click(&rows, row);
        assert_eq!(screen.view.selected(), Some("second"));
        assert!(!screen.ctx.wants_keyboard_input());
    }

    #[test]
    fn actual_clicks_select_and_star_without_workspace_controls() {
        let rows = [host("first", "Lab", None), host("second", "Lab", None)];
        let mut screen = Screen::default();
        screen.frame(1440., &rows, vec![]);
        let row = screen.point("second");
        assert_eq!(screen.click(&rows, row), None);
        assert_eq!(screen.view.selected(), Some("second"));
        let star = pos2(264. + 36. + 18., screen.point("first").y);
        assert_eq!(
            screen.click(&rows, star),
            Some(HostAction::ToggleStar("first".into()))
        );
        assert_eq!(screen.view.selected(), Some("second"));
        assert!(!screen.has("Split right") && !screen.has("Split below"));
        assert_eq!(
            screen.click(&rows, screen.point("Connect")),
            Some(HostAction::Connect("second".into()))
        );
    }

    #[test]
    fn empty_views_explain_the_filter_and_offer_a_way_back() {
        let rows = [host("first", "Lab", None)];
        for width in [590., 1440.] {
            let mut s = Screen {
                height: Some(296.),
                ..Default::default()
            };
            s.frame(width, &[], vec![]);
            assert!(s.has("No saved hosts") && !s.has("Alias"));
            let add = s.point("Add your first host");
            assert_eq!(s.click(&[], add), Some(HostAction::NewHost));
            for (filter, title) in [
                (Filter::Starred, "No starred hosts"),
                (Filter::Recent, "No recent connections"),
                (Filter::Group("Empty".into()), "This group is empty"),
            ] {
                s.view.filter = filter;
                s.frame(width, &rows, vec![]);
                assert!(s.has(title) && !s.has("Alias"));
                let reset = s.point("Show all hosts");
                s.click(&rows, reset);
                s.frame(width, &rows, vec![]);
                assert!(s.has("first") && s.has("Alias"));
            }
            s.view.search = "ghost".into();
            s.frame(width, &rows, vec![]);
            assert!(s.has("No matching hosts"));
            let clear = s.point("Clear search");
            s.click(&rows, clear);
            s.frame(width, &rows, vec![]);
            assert!(s.has("first"));
        }
    }

    #[test]
    fn responsive_columns_keep_actions_and_hide_low_priority_fields() {
        let rows = [host("fra-01", "lab", None)];
        let mut screen = Screen::default();
        for width in [1440., 1099., 900., 590.] {
            screen.frame(width, &rows, vec![]);
            assert_eq!(screen.has("Last used"), width >= 1100.);
            assert_eq!(screen.has("Group"), width >= 960.);
            assert_eq!(screen.has("Key manager"), width >= 960.);
            for label in [
                "Alias", "Address", "User", "Port", "Connect", "Edit", "fra-01",
            ] {
                assert!(
                    screen.has(label),
                    "missing {label} at {width}: {:?}",
                    screen.labels
                );
            }
        }
        screen.frame(900., &[], vec![]);
        assert!(screen.has("Add your first host"));
        screen.view.search = "not here".into();
        screen.frame(900., &rows, vec![]);
        assert!(screen.has("Clear search"));
    }

    fn press(key: Key) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }

    #[test]
    fn arrows_and_enter_connect_only_the_current_host() {
        let rows = [host("one", "", None), host("two", "", None)];
        let mut screen = Screen::default();
        screen.frame(900., &rows, vec![]);
        assert_eq!(screen.frame(900., &rows, press(Key::ArrowDown)), None);
        assert_eq!(screen.view.selected(), Some("two"));
        assert_eq!(
            screen.frame(900., &rows, press(Key::Enter)),
            Some(HostAction::Connect("two".into()))
        );
    }

    #[test]
    fn selection_survives_saving_a_host_outside_the_old_query_and_group() {
        let rows = [host("old", "A", None), host("new", "B", None)];
        let mut v = HostsView {
            filter: Filter::Group("A".into()),
            search: "old".into(),
            ..Default::default()
        };
        assert_eq!(names(&mut v, &rows), ["old"]);
        v.select("new");
        assert_eq!(names(&mut v, &rows), ["old", "new"]);
        assert_eq!(v.selected(), Some("new"));
        v.search = "old".into();
        assert_eq!(names(&mut v, &rows), ["old"]);
        assert_eq!(v.selected(), Some("old"));
    }

    #[test]
    fn keyboard_scroll_and_filter_keep_selection_visible_in_large_inventories() {
        let rows: Vec<_> = (0..1000)
            .map(|i| host(&format!("node-{i}"), "", None))
            .collect();
        let mut s = Screen::default();
        s.frame(900., &rows, vec![]);
        s.frame(900., &rows, press(Key::End));
        assert_eq!(s.view.selected(), Some("node-999"));
        assert!(s.view.offset > 990. * ROW);
        s.frame(900., &rows, press(Key::PageUp));
        let n = s.view.selected().unwrap()[5..].parse::<usize>().unwrap();
        assert!(n > 990 && n < 999);
        s.view.focus_search();
        s.frame(900., &rows, vec![]);
        s.frame(900., &rows, vec![egui::Event::Text("node-1".into())]);
        assert_eq!(s.view.selected(), Some("node-1"));
        assert_eq!(s.view.offset, 0.);
        assert!(s.has("node-10"));
        assert_eq!(s.frame(900., &rows, press(Key::Enter)), None);
        s.frame(900., &rows, press(Key::PageDown));
        assert_ne!(s.view.selected(), Some("node-1"));
        s.frame(900., &rows, press(Key::Home));
        assert_eq!(s.view.selected(), Some("node-1"));
        assert_eq!(s.view.offset, 0.);
    }

    #[test]
    fn expanded_tree_only_paints_visible_rows_and_respects_profile_order() {
        let rows: Vec<_> = (0..2048)
            .map(|i| host(&format!("db-{i}"), "Lab", None))
            .collect();
        let mut s = Screen::default();
        s.view.set_groups(&["Staging".into(), "Lab".into()]);
        s.view.expanded.insert("Lab".into());
        s.frame(1440., &rows, vec![]);
        assert!(s.shapes < 800, "painted {} shapes", s.shapes);
        assert!(s.point("Staging").y < s.point("Lab").y);
        assert!(s.point("db-0").x < 264.);
        assert!(s.has("Settings"));
    }

    #[test]
    fn compressed_drawer_keeps_legible_columns_and_clickable_actions() {
        let mut rows = [host(
            &"database-".repeat(18),
            &"Production ".repeat(18),
            None,
        )];
        rows[0].address = "db.cluster.eu-west-01.long.example.invalid".into();
        rows[0].port = Some(65535);
        for (window, drawer) in [(590., 220.), (590., 345.)] {
            let mut s = Screen {
                height: Some(298.),
                side_width: Some(drawer),
                ..Default::default()
            };
            s.frame(window, &rows, vec![]);
            assert!(s.has("Alias"));
            assert!(!s.has("Port"), "do not show a clipped port");
            let edit = s.point("Edit");
            assert!(!s.has("Split"));
            let connect = s.point("Connect");
            assert!(connect.x > drawer + 40.);
            assert!(connect.x < edit.x && edit.x < window);
            assert_eq!(
                s.click(&rows, connect),
                Some(HostAction::Connect(rows[0].id.clone()))
            );
            assert_eq!(
                s.click(&rows, edit),
                Some(HostAction::Edit(rows[0].id.clone()))
            );
        }
    }

    #[test]
    fn clicking_the_search_icon_and_space_hint_focuses_search_without_connecting() {
        let rows = [host("one", "", None)];
        let mut s = Screen::default();
        s.frame(900., &rows, vec![]);
        let hint = s.point("Space F");
        for pos in [hint, pos2(36. + 23., hint.y)] {
            assert_eq!(s.click(&rows, pos), None);
            assert!(s.ctx.wants_keyboard_input());
            assert_eq!(s.frame(900., &rows, press(Key::Enter)), None);
            assert!(!s.ctx.wants_keyboard_input());
        }
    }

    #[test]
    fn escape_exits_filter_and_returns_to_selected_host_without_connecting() {
        let rows = [host("first", "", None), host("second", "", None)];
        let mut s = Screen::default();
        s.view.focus_search();
        s.frame(900., &rows, vec![]);
        s.frame(900., &rows, vec![egui::Event::Text("se".into())]);
        assert_eq!(s.view.selected(), Some("second"));
        assert_eq!(s.frame(900., &rows, press(Key::Escape)), None);
        assert_eq!(s.view.search, "");
        assert!(!s.ctx.wants_keyboard_input());
        assert!(s.has("first"));
        assert_eq!(s.view.selected(), Some("second"));
    }

    #[test]
    fn scrolling_an_expanded_folder_does_not_scroll_the_table_or_hide_its_own_rows() {
        let rows: Vec<_> = (0..2048)
            .map(|i| host(&format!("db-{i}"), "Lab", None))
            .collect();
        let mut s = Screen::default();
        s.view.expanded.insert("Lab".into());
        s.frame(1440., &rows, vec![]);
        let pointer = s.point("db-0");
        s.frame(1440., &rows, vec![egui::Event::PointerMoved(pointer)]);
        for _ in 0..5 {
            s.frame(
                1440.,
                &rows,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -420.),
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert!(s.point("db-0").x > 264.);
        assert_eq!(s.view.offset, 0.);
        assert!(
            s.labels
                .iter()
                .any(|(label, p)| p.x < 264. && label.starts_with("db-"))
        );
        assert!(s.shapes < 800);
    }
    #[test]
    fn expanded_group_children_have_a_stable_inset_and_count_at_all_widths() {
        let rows: Vec<_> = (0..128)
            .map(|i| host(&format!("db-{i}"), "Production", None))
            .collect();
        for (window, drawer) in [(590., 220.), (900., 220.), (1440., 264.)] {
            let mut s = Screen {
                side_width: Some(drawer),
                height: Some(640.),
                ..Default::default()
            };
            s.frame(window, &rows, vec![]);
            let name = s.point("Production");
            let count = s.point("128");
            s.click(&rows, pos2(26., name.y));
            for x in [46., drawer - 29., 55., drawer - 5., 28.] {
                s.frame(
                    window,
                    &rows,
                    vec![egui::Event::PointerMoved(pos2(x, name.y))],
                );
                assert_eq!(s.point("128"), count);
                assert_eq!(s.point("Production"), name);
                let child = s.point("db-0");
                assert!(child.x > 90. && child.x < drawer && child.y > name.y);
                assert_eq!(s.point("db-1").x, child.x);
            }
        }
    }
}

mod gallery;
