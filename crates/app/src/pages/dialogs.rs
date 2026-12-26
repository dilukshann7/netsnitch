//! The dialogs for rules, app groups, data allowances and blocked
//! destinations. Any page can open them, so there is one way to edit each.

mod group;
mod times;

use egui::{
    Align2, Color32, CursorIcon, Id, Modal, Popup, PopupCloseBehavior, Rect, ScrollArea, Sense, Ui,
    pos2, vec2,
};
use netsnitch_protocol::{
    Access, Allowance, AppGroupId, AppId, Counted, Destination, MAX_BLOCKS, MAX_RULES, NetworkId,
    NetworkKind, OnceUsed, Period, Protocol, Request, Rule, RuleKey, Subject, Target,
};

use super::analytics::names::network_icon;
use super::editor::{self, Flow, Limit};
use super::groups;
use crate::app::Cx;
use crate::format::{self, SizeUnit};
use crate::icons::{self, Icon};
use crate::theme::{self, Face, Weight};
use crate::timeframe::Calendar;
use crate::widgets::{self, Look};
use crate::{allowance, changes, destinations, explain, time};
use group::GroupForm;
use times::Times;

pub enum Form {
    Rule(RuleForm),
    Allowance(AllowanceForm),
    Block(BlockForm),
    Group(GroupForm),
    /// Deletes a group that has rules.
    RemoveGroup(AppGroupId),
}

pub struct Dialog {
    form: Form,
    /// The change this dialog sent and has no answer to yet.
    pub waiting: Option<Request>,
    /// Why the service refused it.
    pub error: Option<String>,
}

pub enum Step {
    Stay,
    Close,
    Send(Request),
}

impl Dialog {
    fn new(form: Form) -> Self {
        Self {
            form,
            waiting: None,
            error: None,
        }
    }

    /// A new rule, starting from what is already known about it.
    pub fn add_rule(target: Target) -> Self {
        let schedule = None;
        let mut form = RuleForm::new(RuleKey { target, schedule }, Rule::default());
        form.old = None;
        Self::new(Form::Rule(form))
    }

    /// The same for certain times.
    pub fn add_times(target: Target) -> Self {
        let mut dialog = Self::add_rule(target);
        if let Form::Rule(form) = &mut dialog.form {
            form.times.scheduled = true;
        }
        dialog
    }

    /// With the list of apps and groups open, for screenshots.
    pub fn choosing(mut self) -> Self {
        if let Form::Rule(form) = &mut self.form {
            form.picker = true;
        }
        self
    }

    pub fn edit_rule(key: RuleKey, rule: Rule) -> Self {
        Self::new(Form::Rule(RuleForm::new(key, rule)))
    }

    /// `id` is the group to edit, or `None` for a new one.
    pub fn group(id: Option<AppGroupId>, name: &str, members: &[AppId]) -> Self {
        Self::new(Form::Group(GroupForm::new(id, name, members)))
    }

    pub fn remove_group(id: AppGroupId) -> Self {
        Self::new(Form::RemoveGroup(id))
    }

    /// `known` is the allowance to edit, or `None` for a new one.
    pub fn allowance(
        network: Option<NetworkId>,
        known: Option<Allowance>,
        first_weekday: u8,
    ) -> Self {
        let form = AllowanceForm::new(network, known, first_weekday);
        Self::new(Form::Allowance(form))
    }

    pub fn block() -> Self {
        Self::new(Form::Block(BlockForm::default()))
    }

    pub fn show(&mut self, ctx: &egui::Context, cx: &mut Cx<'_>) -> Step {
        let title = match &self.form {
            Form::Rule(form) if form.old.is_none() => "Add rule",
            Form::Rule(_) => "Edit rule",
            Form::Allowance(form) if form.known => "Edit data allowance",
            Form::Allowance(_) => "Add data allowance",
            Form::Block(_) => "Block an address or port",
            Form::Group(form) if form.id.is_some() => "Edit app group",
            Form::Group(_) => "New app group",
            Form::RemoveGroup(_) => "Delete app group",
        };
        let mut step = Step::Stay;
        let shade = Color32::from_rgba_unmultiplied(4, 34, 46, 120);
        let modal = Modal::new(Id::unique("dialog"))
            // Tinted, so that white controls stand out as they do on cards.
            .frame(widgets::popup_frame(0).fill(Color32::from_rgb(0xe9, 0xf0, 0xf3)))
            .backdrop_color(shade);
        let response = modal.show(ctx, |ui| {
            const WIDTH: f32 = 500.0;
            let origin = ui.cursor().min;
            let mut flow = Flow {
                left: origin.x + 24.0,
                width: WIDTH - 48.0,
                y: origin.y + 20.0,
            };
            let head = flow.take(30.0);
            let face = Face::new(19.0, Weight::Medium, theme::INK);
            theme::text(
                ui.painter(),
                head.left_center(),
                Align2::LEFT_CENTER,
                title,
                face,
            );
            let close =
                Rect::from_center_size(head.right_center() - vec2(12.0, 0.0), vec2(30.0, 30.0));
            if widgets::icon_button(ui, close, Icon::Close, "Close dialog", Look::Bare).clicked() {
                step = Step::Close;
            }
            flow.y += 10.0;

            // What does not fit into the window scrolls between the title and
            // the buttons. Heights are those of the last frame, as for cards.
            let sizes = Id::unique("dialog-sizes");
            let known = ui.data(|d| d.get_temp::<[f32; 2]>(sizes));
            let [body, foot] = known.unwrap_or([400.0, 64.0]);
            let head = flow.y - origin.y;
            let room = ctx.content_rect().height() - 2.0 * 12.0 - head - foot;
            let top = pos2(origin.x, flow.y);
            let place = Rect::from_min_size(top, vec2(WIDTH, body.min(room).max(60.0)));
            let (ready, used) = widgets::inside(ui, place, "dialog-body", |ui| {
                let list = ScrollArea::vertical().auto_shrink(false);
                let shown = list.show(ui, |ui| {
                    let start = ui.cursor().min;
                    let mut flow = Flow { y: start.y, ..flow };
                    let ready = match &mut self.form {
                        Form::Rule(form) => form.show(ui, &mut flow, cx),
                        Form::Allowance(form) => form.show(ui, &mut flow, cx),
                        Form::Block(form) => form.show(ui, &mut flow, cx),
                        Form::Group(form) => form.show(ui, &mut flow, cx),
                        Form::RemoveGroup(id) => remove_group(ui, &mut flow, *id, cx),
                    };
                    let used = flow.y - start.y;
                    // Text fields move the cursor, so say outright what was used.
                    let size = vec2(WIDTH - 8.0, used);
                    ui.expand_to_include_rect(Rect::from_min_size(start, size));
                    (ready, used)
                });
                shown.inner
            });
            flow.y = place.bottom();
            if let Some(sent) = self.buttons(ui, &mut flow, ready) {
                step = sent;
            }
            let now = [used, flow.y + 20.0 - place.bottom()];
            if known != Some(now) {
                ui.data_mut(|d| d.insert_temp(sizes, now));
                ctx.request_repaint();
            }
            let size = vec2(WIDTH, flow.y + 20.0 - origin.y);
            ui.expand_to_include_rect(Rect::from_min_size(origin, size));
        });
        let escape = || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        // A click beside the dialog does not close it: too easy to lose input.
        if response.is_top_modal && !response.any_popup_open && escape() {
            return Step::Close;
        }
        step
    }

    fn buttons(
        &self,
        ui: &mut Ui,
        flow: &mut Flow,
        ready: Result<Request, Option<String>>,
    ) -> Option<Step> {
        let error = match (&self.error, &ready) {
            (_, Err(Some(error))) => Some(error.clone()),
            (Some(refused), _) => Some(format!("Not saved: {refused}")),
            _ => None,
        };
        if let Some(error) = error {
            flow.y += 6.0;
            editor::remark(
                ui,
                flow,
                &format::sentence(&error),
                editor::ALARM,
                theme::BAD,
            );
        }
        flow.y += 8.0;
        let row = flow.take(36.0);
        let mut out = None;
        let waiting = self.waiting.is_some();
        let verb = match &self.form {
            Form::Block(_) => "Block",
            Form::RemoveGroup(_) => "Delete",
            Form::Rule(form) => form.verb,
            _ => "Save",
        };
        let label = if waiting { "Saving…" } else { verb };
        let look = match self.form {
            Form::RemoveGroup(_) => Look::Danger,
            _ => Look::Teal,
        };
        let save = Rect::from_min_size(row.right_top() - vec2(96.0, 0.0), vec2(96.0, 36.0));
        let enabled = ready.is_ok() && !waiting;
        if widgets::button(ui, save, label, None, look, enabled).clicked()
            && let Ok(request) = ready
        {
            out = Some(Step::Send(request));
        }
        let cancel = save
            .translate(vec2(-90.0, 0.0))
            .with_max_x(save.left() - 8.0);
        if widgets::button(ui, cancel, "Cancel", None, Look::Bare, true).clicked() {
            out = Some(Step::Close);
        }
        if let Form::Allowance(form) = &self.form
            && form.known
        {
            let remove = Rect::from_min_size(row.min, vec2(96.0, 36.0));
            if widgets::button(ui, remove, "Remove", None, Look::Danger, !waiting).clicked() {
                out = Some(Step::Send(Request::SetAllowance {
                    network: form.network,
                    allowance: None,
                }));
            }
        }
        out
    }
}

/// Everything there is to say about one labelled control.
fn labelled(ui: &Ui, flow: &mut Flow, label: &str) -> Rect {
    let row = flow.take(44.0);
    let at = row.left_center();
    theme::text(ui.painter(), at, Align2::LEFT_CENTER, label, theme::BODY);
    Rect::from_min_max(
        pos2(row.left() + 140.0, row.top() + 5.0),
        row.max - vec2(0.0, 5.0),
    )
}

/// "Any network" and every network, connected ones first.
pub fn network_choices(cx: &Cx<'_>, any: &str) -> Vec<(Option<NetworkId>, String)> {
    let mut networks: Vec<_> = cx
        .data
        .catalog
        .networks
        .iter()
        .filter(|n| n.kind != NetworkKind::Loopback)
        .collect();
    networks.sort_by_key(|n| (cx.data.active(n.id).is_none(), n.name.to_lowercase()));
    let mut out = vec![(None, any.to_owned())];
    out.extend(networks.into_iter().map(|n| {
        let same = |o: &&netsnitch_protocol::NetworkInfo| o.name == n.name;
        let twins = cx.data.catalog.networks.iter().filter(same).count() > 1;
        let name = if twins {
            format!("{} ({})", n.name, n.adapter)
        } else {
            n.name.clone()
        };
        (Some(n.id), name)
    }));
    out
}

pub fn network_menu(
    ui: &mut Ui,
    rect: Rect,
    name: &str,
    current: &mut Option<NetworkId>,
    choices: &[(Option<NetworkId>, String)],
) -> bool {
    let options: Vec<_> = choices.iter().map(|(n, l)| (*n, l.as_str())).collect();
    widgets::dropdown(ui, rect, name, current, &options)
}

/// Says what goes when a group is deleted.
fn remove_group(
    ui: &Ui,
    flow: &mut Flow,
    id: AppGroupId,
    cx: &Cx<'_>,
) -> Result<Request, Option<String>> {
    let rules = explain::group_rules(cx.data, id).len();
    let rules = match rules {
        0 => "It has no rules.".into(),
        1 => "Its rule is deleted with it.".into(),
        n => format!("Its {n} rules are deleted with it."),
    };
    let name = cx.data.group_name(id);
    let text = format!("Delete the group {name}? {rules} The apps in it stay as they are.");
    flow.words(ui, &text, theme::BODY, 0.0);
    flow.y += 4.0;
    Ok(Request::RemoveGroup(id))
}

pub struct RuleForm {
    /// The rule being edited, or `None` for a new one.
    old: Option<RuleKey>,
    target: Target,
    times: Times,
    down: Limit,
    up: Limit,
    access: Access,
    picker: bool,
    search: String,
    /// What the button that saves is called.
    verb: &'static str,
}

/// One line of the list to choose from.
struct Choice {
    subject: Subject,
    name: String,
    /// A program's file, for its icon.
    path: String,
    /// How many apps are in a group.
    apps: usize,
}

impl RuleForm {
    fn new(key: RuleKey, rule: Rule) -> Self {
        Self {
            old: Some(key),
            target: key.target,
            times: Times::new(key.schedule),
            down: Limit::from(rule.down_limit),
            up: Limit::from(rule.up_limit),
            access: rule.access,
            picker: false,
            search: String::new(),
            verb: "Save",
        }
    }

    /// Takes over the rule a newly picked target already has.
    fn load(&mut self, cx: &Cx<'_>) {
        let saved = cx.data.rule(self.target);
        if !saved.is_empty() {
            self.down = Limit::from(saved.down_limit);
            self.up = Limit::from(saved.up_limit);
            self.access = saved.access;
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        flow: &mut Flow,
        cx: &mut Cx<'_>,
    ) -> Result<Request, Option<String>> {
        let place = labelled(ui, flow, "App or group");
        let mut changed = self.picker(ui, place, cx);
        let place = labelled(ui, flow, "Network");
        let choices = network_choices(cx, "Any network");
        let network = &mut self.target.network;
        changed |= network_menu(ui, place, "Rule network", network, &choices);
        if changed && self.old.is_none() && !self.times.scheduled {
            self.load(cx);
        }
        let everything = self.target == Target::EVERYTHING;
        if everything {
            let text = "This covers everything on this PC together.";
            flow.words(ui, text, theme::SMALL, 140.0);
        }
        self.times.show(ui, flow, cx.first_weekday);
        flow.y += 6.0;
        self.down.row(ui, flow, "Limit download");
        self.up.row(ui, flow, "Limit upload");
        flow.y += 4.0;
        self.access(ui, flow, cx);
        self.remarks(ui, flow, cx);

        let key = RuleKey {
            target: self.target,
            schedule: self.times.read().map_err(Some)?,
        };
        let rule = Rule {
            down_limit: self.down.parse().map_err(Some)?,
            up_limit: self.up.parse().map_err(Some)?,
            access: self.access,
        };
        self.request(ui, flow, key, rule, cx)
    }

    fn access(&mut self, ui: &mut Ui, flow: &mut Flow, cx: &Cx<'_>) {
        let everything = self.target == Target::EVERYTHING;
        let app = match self.target.subject {
            Subject::App(id) => cx.data.app(id),
            _ => None,
        };
        let can = app.is_none_or(|a| a.can_block);
        // There is nothing broader that "everything" could be an exception to,
        // except its own rule for all the time.
        let exception = !everything || self.times.scheduled;
        if !can || !exception && self.access == Access::Allowed {
            self.access = Access::Unset;
        }
        let place = labelled(ui, flow, "Internet access");
        if !can {
            let at = place.left_center();
            let text = "Shared with other Windows services, so only limits work.";
            let room = place.width();
            theme::fit(
                ui.painter(),
                at,
                Align2::LEFT_CENTER,
                text,
                theme::SMALL,
                room,
            );
            return;
        }
        let mut options = vec![(Access::Unset, "Normal"), (Access::Blocked, "Block")];
        if exception {
            let label = if everything { "Allow" } else { "Always allow" };
            options.push((Access::Allowed, label));
        }
        widgets::tabs(ui, place, &mut self.access, &options);
        let about = match (self.access, self.target.subject) {
            (Access::Unset, _) if everything => "Follows its rule for all the time.",
            (Access::Unset, Subject::App(_)) => {
                "Follows the rules for its groups, its network and the whole PC."
            }
            (Access::Unset, Subject::Group(_)) => {
                "Follows the rules for the network and the whole PC."
            }
            (Access::Unset, _) => "Follows the rules for single apps and the whole PC.",
            (Access::Blocked, _) if everything => {
                "No app reaches the internet. The local network keeps working."
            }
            (Access::Blocked, Subject::App(_)) => {
                "Nothing it sends or receives gets through, not even on the local network."
            }
            (Access::Blocked, Subject::Group(_)) => {
                "Nothing its apps send or receive gets through, not even on the local network."
            }
            (Access::Blocked, _) => {
                "No app reaches the internet here. The local network keeps working."
            }
            (Access::Allowed, _) if everything => "Lifts \"Block all internet\" at these times.",
            (Access::Allowed, Subject::App(_)) => {
                "Gets through even while its groups, its network or the whole PC are blocked."
            }
            (Access::Allowed, Subject::Group(_)) => {
                "Its apps get through even while the network or the whole PC is blocked."
            }
            (Access::Allowed, _) => "Works even while the whole PC is blocked.",
        };
        flow.words(ui, about, theme::SMALL, 140.0);
    }

    /// What is special about the chosen target.
    fn remarks(&self, ui: &Ui, flow: &mut Flow, cx: &Cx<'_>) {
        let mut remarks = Vec::new();
        if let Subject::Group(id) = self.target.subject {
            let members = cx.data.group(id).map_or(&[][..], |g| &g.members);
            match members.len() {
                0 => remarks.push("No app is in this group, so the rule does nothing yet.".into()),
                n if n > 1 && (self.down.on || self.up.on) => {
                    remarks.push(format!("Its {n} apps share the limit."));
                }
                _ => {}
            }
            let known = members.iter().filter_map(|m| cx.data.app(*m));
            let fixed: Vec<_> = known.filter(|a| !a.can_block).collect();
            match &fixed[..] {
                _ if self.access == Access::Unset => {}
                [] => {}
                all if all.len() == members.len() => {
                    remarks.push("None of its apps can be blocked on their own.".into());
                }
                [one] => {
                    remarks.push(format!("{} cannot be blocked and is left out.", one.name));
                }
                [one, others @ ..] => remarks.push(format!(
                    "{} and {} more cannot be blocked and are left out.",
                    one.name,
                    others.len()
                )),
            }
        }
        let network = self.target.network;
        if network.is_some_and(|n| cx.data.active(n).is_none()) {
            let text = "This network is not connected. The rule takes effect when it is.";
            remarks.push(text.into());
        }
        if !remarks.is_empty() {
            flow.y += 8.0;
            editor::remark(ui, flow, &remarks.join(" "), editor::CALM, theme::INK);
        }
    }

    /// What saving does, once everything typed makes sense.
    fn request(
        &mut self,
        ui: &Ui,
        flow: &mut Flow,
        key: RuleKey,
        rule: Rule,
        cx: &Cx<'_>,
    ) -> Result<Request, Option<String>> {
        self.verb = "Save";
        let taken = cx.data.saved(key);
        let here = self.old.unwrap_or(key);
        if rule.is_empty() {
            if cx.data.saved(here).is_empty() {
                return Err(None);
            }
            self.verb = "Remove";
            return Ok(changes::set_rule(here, rule));
        }
        if here == key {
            // New, or edited where it is.
            if taken == rule {
                return Err(None);
            }
            if self.old.is_none() && !taken.is_empty() {
                let text = if key.schedule.is_some() {
                    self.verb = "Replace";
                    "There already is a rule for these times. This replaces it."
                } else {
                    "There already is a rule for this. Saving changes it."
                };
                flow.y += 8.0;
                editor::remark(ui, flow, text, editor::CAREFUL, theme::WARN);
            }
            if taken.is_empty() && cx.data.catalog.rules.len() >= MAX_RULES {
                let text = format!("There are {MAX_RULES} rules, which is the most");
                return Err(Some(text));
            }
            return Ok(changes::set_rule(key, rule));
        }
        if !taken.is_empty() {
            self.verb = "Replace";
            let what = explain::effects(taken, key.target == Target::EVERYTHING);
            let name = explain::key(cx.data, &key, &cx.calendar());
            let name = explain::lower(&name);
            let text = format!("There already is a rule for {name} ({what}). This replaces it.");
            flow.y += 8.0;
            editor::remark(ui, flow, &text, editor::CAREFUL, theme::WARN);
        }
        Ok(Request::SetRule {
            key,
            rule,
            replaces: Some(here),
        })
    }

    /// A button with the chosen app or group, and a searchable list of them.
    fn picker(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx<'_>) -> bool {
        let label = match self.target.subject {
            Subject::Everything => "Any app".into(),
            Subject::App(app) => cx.data.app_name(app).to_owned(),
            Subject::Group(group) => format!("Group: {}", cx.data.group_name(group)),
        };
        let response = widgets::menu_button(ui, rect, "Rule app", &label);
        if response.clicked() {
            self.picker = !self.picker;
            self.search.clear();
        }
        let mut open = self.picker;
        let mut picked = None;
        Popup::from_response(&response)
            .open_bool(&mut open)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .gap(6.0)
            .width(rect.width())
            .frame(widgets::popup_frame(8))
            .show(|ui| {
                const ROW: f32 = 34.0;
                let width = rect.width() - 16.0;
                let (place, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
                let hint = "Search apps and groups";
                let icon = Some(Icon::Search);
                widgets::field(ui, place, "Search for an app", &mut self.search, icon, hint);
                let choices = self.choices(cx);
                ui.spacing_mut().item_spacing.y = 0.0;
                let list = ScrollArea::vertical().max_height(240.0);
                list.show_rows(ui, ROW, choices.len(), |ui, range| {
                    for choice in &choices[range] {
                        let size = vec2(width, ROW);
                        let (row, response) = ui.allocate_exact_size(size, Sense::click());
                        choice_row(ui, row, &response, choice, cx);
                        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            picked = Some(choice.subject);
                        }
                    }
                });
                if choices.is_empty() {
                    let (row, _) = ui.allocate_exact_size(vec2(width, ROW), Sense::hover());
                    let text = "Nothing matches your search";
                    let at = row.left_center() + vec2(8.0, 0.0);
                    theme::text(ui.painter(), at, Align2::LEFT_CENTER, text, theme::SMALL);
                }
            });
        self.picker = open && picked.is_none();
        let changed = picked.is_some_and(|p| p != self.target.subject);
        if let Some(subject) = picked {
            self.target.subject = subject;
        }
        changed
    }

    /// Groups before apps, both by name.
    fn choices(&self, cx: &Cx<'_>) -> Vec<Choice> {
        let needle = self.search.trim().to_lowercase();
        let fits = |text: &str| text.to_lowercase().contains(&needle);
        let mut out = Vec::new();
        if needle.is_empty() {
            out.push(Choice {
                subject: Subject::Everything,
                name: "Any app".into(),
                path: String::new(),
                apps: 0,
            });
        }
        let groups = cx.data.catalog.groups.iter().filter(|g| fits(&g.name));
        let mut groups: Vec<_> = groups.collect();
        groups.sort_by_key(|g| g.name.to_lowercase());
        out.extend(groups.into_iter().map(|g| Choice {
            subject: Subject::Group(g.id),
            name: g.name.clone(),
            path: String::new(),
            apps: g.members.len(),
        }));
        let apps = cx.data.catalog.apps.iter();
        let mut apps: Vec<_> = apps.filter(|a| fits(&a.name) || fits(&a.path)).collect();
        apps.sort_by_cached_key(|a| (a.name.to_lowercase(), a.id));
        out.extend(apps.into_iter().map(|a| Choice {
            subject: Subject::App(a.id),
            name: a.name.clone(),
            path: a.path.clone(),
            apps: 0,
        }));
        out
    }
}

fn choice_row(ui: &Ui, row: Rect, response: &egui::Response, choice: &Choice, cx: &mut Cx<'_>) {
    let group = matches!(choice.subject, Subject::Group(_));
    response.widget_info(|| {
        let kind = if group { "group " } else { "" };
        let name = format!("Choose {kind}{}", choice.name);
        egui::WidgetInfo::labeled(egui::Role::MenuItemRadio, true, name)
    });
    if response.hovered() || response.has_focus() {
        let fill = Color32::from_rgb(0xec, 0xf3, 0xf5);
        ui.painter().rect_filled(row, 9, fill);
    }
    let icon = Rect::from_center_size(row.left_center() + vec2(18.0, 0.0), vec2(20.0, 20.0));
    match choice.subject {
        Subject::Everything => icons::paint(ui.painter(), icon, Icon::Apps, theme::TEAL),
        Subject::Group(_) => groups::icon(ui, icon),
        Subject::App(_) => cx
            .icons
            .paint(ui.painter(), icon, &choice.path, &choice.name),
    }
    let mut right = row.right() - 8.0;
    if group {
        let text = format!("Group, {}", explain::apps(choice.apps));
        let at = pos2(right, row.center().y);
        let face = theme::SMALL;
        right = theme::text(ui.painter(), at, Align2::RIGHT_CENTER, &text, face).left() - 10.0;
    }
    let at = pos2(icon.right() + 10.0, row.center().y);
    let room = right - at.x;
    let name = &choice.name;
    theme::fit(
        ui.painter(),
        at,
        Align2::LEFT_CENTER,
        name,
        theme::BODY,
        room,
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Every {
    Day,
    Week,
    Month,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Once {
    Warn,
    Slow,
    Block,
}

pub struct AllowanceForm {
    network: Option<NetworkId>,
    known: bool,
    amount: String,
    unit: SizeUnit,
    counted: Counted,
    every: Every,
    weekday: u8,
    monthday: u8,
    used: String,
    used_unit: SizeUnit,
    once: Once,
    down: Limit,
    up: Limit,
}

impl AllowanceForm {
    fn new(network: Option<NetworkId>, known: Option<Allowance>, first_weekday: u8) -> Self {
        let start = known.unwrap_or(Allowance {
            bytes: 100 << 30,
            counted: Counted::Total,
            period: Period::Month { day: 1 },
            once_used: OnceUsed::Warn,
            already_used: 0,
        });
        let (amount, unit) = format::amount_input(start.bytes);
        let (used, used_unit) = format::amount_input(start.already_used);
        let (every, weekday, monthday) = match start.period {
            Period::Day => (Every::Day, first_weekday, 1),
            Period::Week { starts } => (Every::Week, starts, 1),
            Period::Month { day } => (Every::Month, first_weekday, day),
        };
        let (once, down, up) = match start.once_used {
            OnceUsed::Warn => (Once::Warn, Some(1 << 20), None),
            OnceUsed::Block => (Once::Block, Some(1 << 20), None),
            OnceUsed::Slow {
                down_limit,
                up_limit,
            } => (Once::Slow, down_limit, up_limit),
        };
        Self {
            network,
            known: known.is_some(),
            amount,
            unit,
            counted: start.counted,
            every,
            weekday,
            monthday,
            used,
            used_unit,
            once,
            down: Limit::from(down),
            up: Limit::from(up),
        }
    }

    fn period(&self) -> Period {
        match self.every {
            Every::Day => Period::Day,
            Every::Week => Period::Week {
                starts: self.weekday,
            },
            Every::Month => Period::Month { day: self.monthday },
        }
    }

    fn read(&self) -> Result<Allowance, String> {
        let bytes = format::parse_amount(&self.amount, self.unit)?;
        if bytes == 0 {
            return Err("Enter how much may be used".into());
        }
        let already_used = if self.used.trim().is_empty() {
            0
        } else {
            format::parse_amount(&self.used, self.used_unit)?
        };
        let once_used = match self.once {
            Once::Warn => OnceUsed::Warn,
            Once::Block => OnceUsed::Block,
            Once::Slow => {
                let (down_limit, up_limit) = (self.down.parse()?, self.up.parse()?);
                if down_limit.is_none() && up_limit.is_none() {
                    return Err("Switch on at least one speed to slow down to".into());
                }
                OnceUsed::Slow {
                    down_limit,
                    up_limit,
                }
            }
        };
        Ok(Allowance {
            bytes,
            counted: self.counted,
            period: self.period(),
            once_used,
            already_used,
        })
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        flow: &mut Flow,
        cx: &mut Cx<'_>,
    ) -> Result<Request, Option<String>> {
        let place = labelled(ui, flow, "For");
        if self.known {
            let name = crate::explain::holder(cx.data, self.network);
            let at = place.left_center();
            theme::fit(
                ui.painter(),
                at,
                Align2::LEFT_CENTER,
                &name,
                theme::STRONG,
                place.width(),
            );
        } else {
            let choices = network_choices(cx, "The whole PC");
            network_menu(ui, place, "Allowance for", &mut self.network, &choices);
        }
        let amount =
            |ui: &mut Ui, place: Rect, name: &str, text: &mut String, unit: &mut SizeUnit| {
                let field = place.with_max_x(place.left() + 120.0);
                widgets::field(ui, field, name, text, None, "0");
                let menu = Rect::from_min_size(
                    field.right_top() + vec2(8.0, 0.0),
                    vec2(82.0, place.height()),
                );
                widgets::dropdown(ui, menu, &format!("{name} unit"), unit, &SizeUnit::ALL);
            };
        let place = labelled(ui, flow, "Amount");
        amount(ui, place, "Amount", &mut self.amount, &mut self.unit);
        let place = labelled(ui, flow, "Counts");
        let options = [
            (Counted::Total, "Everything"),
            (Counted::Download, "Download"),
            (Counted::Upload, "Upload"),
        ];
        widgets::tabs(ui, place, &mut self.counted, &options);
        let place = labelled(ui, flow, "Starts over");
        let options = [
            (Every::Day, "Daily"),
            (Every::Week, "Weekly"),
            (Every::Month, "Monthly"),
        ];
        widgets::tabs(ui, place, &mut self.every, &options);
        match self.every {
            Every::Day => {}
            Every::Week => {
                let place = labelled(ui, flow, "On");
                let days: Vec<_> = (0u8..).zip(allowance::WEEKDAYS).collect();
                let place = place.with_max_x(place.left() + 210.0);
                widgets::dropdown(ui, place, "Start weekday", &mut self.weekday, &days);
            }
            Every::Month => {
                let place = labelled(ui, flow, "On day");
                let names: Vec<_> = (1u8..=31).map(|d| (d, d.to_string())).collect();
                let days: Vec<_> = names.iter().map(|(d, n)| (*d, n.as_str())).collect();
                let menu = place.with_max_x(place.left() + 82.0);
                widgets::dropdown(ui, menu, "Start day", &mut self.monthday, &days);
                if self.monthday > 28 {
                    let at = pos2(menu.right() + 10.0, menu.center().y);
                    let text = "In short months, on the last day.";
                    let room = place.right() - at.x;
                    theme::fit(
                        ui.painter(),
                        at,
                        Align2::LEFT_CENTER,
                        text,
                        theme::SMALL,
                        room,
                    );
                }
            }
        }
        flow.words(
            ui,
            &this_period(self.period(), &cx.calendar()),
            theme::SMALL,
            140.0,
        );
        flow.y += 6.0;
        let place = labelled(ui, flow, "Already used");
        amount(
            ui,
            place,
            "Already used",
            &mut self.used,
            &mut self.used_unit,
        );
        let text = "In this period, before NetSnitch was recording or on other devices.";
        flow.words(ui, text, theme::SMALL, 140.0);
        flow.y += 6.0;
        let place = labelled(ui, flow, "Once used up");
        let options = [
            (Once::Warn, "Warn"),
            (Once::Slow, "Slow down"),
            (Once::Block, "Block"),
        ];
        widgets::tabs(ui, place, &mut self.once, &options);
        let whole = self.network.is_none();
        match self.once {
            Once::Warn => flow.words(ui, "Tells you, and changes nothing.", theme::SMALL, 140.0),
            Once::Block => {
                let text = if whole {
                    "Blocks all internet until it starts over. Apps you always allow still work."
                } else {
                    "Blocks the internet on this network until it starts over. Apps you always allow still work."
                };
                flow.words(ui, text, theme::SMALL, 140.0);
            }
            Once::Slow => {
                self.down.row(ui, flow, "Download at most");
                self.up.row(ui, flow, "Upload at most");
            }
        }
        let allowance = self.read().map_err(Some)?;
        let saved = cx.data.allowance(self.network).map(|a| a.allowance);
        if saved == Some(allowance) {
            return Err(None);
        }
        Ok(Request::SetAllowance {
            network: self.network,
            allowance: Some(allowance),
        })
    }
}

/// When the current period began and when the next one does.
fn this_period(period: Period, cal: &Calendar) -> String {
    let (start, end) = allowance::bounds(period, cal);
    let day = |at| {
        time::local(at, cal.now.time_zone())
            .strftime("%b %-d")
            .to_string()
    };
    if period == Period::Day {
        return "Starts over every day at midnight.".into();
    }
    format!(
        "This period began on {} and starts over {}.",
        day(start),
        allowance::starts_over(end, cal)
    )
}

#[derive(Default)]
pub struct BlockForm {
    address: String,
    port: String,
    protocol: Option<Protocol>,
    label: String,
}

impl BlockForm {
    fn show(
        &mut self,
        ui: &mut Ui,
        flow: &mut Flow,
        cx: &mut Cx<'_>,
    ) -> Result<Request, Option<String>> {
        let text = "No app can connect to it or be reached from it, whatever its rules say. Leave out the address to block a port everywhere.";
        flow.words(ui, text, theme::SMALL, 0.0);
        flow.y += 6.0;
        let place = labelled(ui, flow, "Address or range");
        widgets::field(
            ui,
            place,
            "Address or range",
            &mut self.address,
            None,
            "203.0.113.7 or 203.0.113.0/24",
        );
        let place = labelled(ui, flow, "Port");
        let field = place.with_max_x(place.left() + 100.0);
        widgets::field(ui, field, "Port", &mut self.port, None, "Any");
        let tabs = place.with_min_x(field.right() + 10.0);
        let options = [
            (None, "Both"),
            (Some(Protocol::Tcp), "TCP"),
            (Some(Protocol::Udp), "UDP"),
        ];
        widgets::tabs(ui, tabs, &mut self.protocol, &options);
        let place = labelled(ui, flow, "Name");
        widgets::field(
            ui,
            place,
            "Name",
            &mut self.label,
            None,
            "Optional, to recognize it later",
        );

        if cx.data.catalog.blocks.len() >= MAX_BLOCKS {
            let text =
                format!("There are {MAX_BLOCKS} entries, which is the most. Remove one first.");
            return Err(Some(text));
        }
        if self.address.trim().is_empty() && self.port.trim().is_empty() {
            return Err(None);
        }
        let destination = destinations::parse(&self.address, &self.port, self.protocol)
            .map_err(|e| Some(e.to_owned()))?;
        flow.y += 6.0;
        if let Some(extent) = destinations::extent(&destination) {
            let text = format!("Blocks {}: {extent}.", destinations::address(&destination));
            editor::remark(ui, flow, &text, editor::CALM, theme::INK);
        }
        if let Some(what) = vital(&destination, cx) {
            let text = format!("This includes {what}. Blocking it can cut off the internet.");
            editor::remark(ui, flow, &text, editor::CAREFUL, theme::WARN);
        }
        let mut blocks = cx.data.catalog.blocks.iter();
        if blocks.any(|b| b.destination == destination) {
            let text = "This is already blocked. Saving only changes its name.";
            editor::remark(ui, flow, text, editor::CALM, theme::INK);
        }
        let label = self.label.trim().to_owned();
        Ok(Request::AddBlock { destination, label })
    }
}

/// Whether a destination takes in something the connection depends on.
fn vital(destination: &Destination, cx: &Cx<'_>) -> Option<&'static str> {
    let hits = |ips: &[std::net::IpAddr], port| {
        ips.iter()
            .any(|ip| destinations::covers(destination, *ip, port, Protocol::Udp))
    };
    let mut active = cx.data.catalog.active.iter();
    if active.any(|a| hits(&a.dns, 53)) {
        return Some("your DNS server");
    }
    let mut active = cx.data.catalog.active.iter();
    let port = destination.port.unwrap_or(0);
    (destination.ip.is_some() && active.any(|a| hits(&a.gateways, port))).then_some("your router")
}

/// An icon for a network in lists of rules.
pub fn network_badge(cx: &Cx<'_>, network: Option<NetworkId>) -> Icon {
    let known = network.and_then(|n| cx.data.network(n));
    known.map_or(Icon::Networks, |n| network_icon(n.kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calendar(now: &str) -> Calendar {
        Calendar {
            now: now.parse().unwrap(),
            first_weekday: jiff::civil::Weekday::Monday,
            since: 0,
        }
    }

    #[test]
    fn an_allowance_survives_being_edited() {
        let saved = Allowance {
            bytes: 3 << 29,
            counted: Counted::Download,
            period: Period::Week { starts: 3 },
            once_used: OnceUsed::Slow {
                down_limit: Some(300 * 1024),
                up_limit: None,
            },
            already_used: 700 << 20,
        };
        let form = AllowanceForm::new(Some(1), Some(saved), 0);
        assert_eq!(form.read(), Ok(saved));
    }

    #[test]
    fn allowances_are_checked() {
        let form = |change: fn(&mut AllowanceForm)| {
            let mut form = AllowanceForm::new(None, None, 0);
            change(&mut form);
            form.read()
        };
        assert!(form(|_| {}).is_ok());
        assert!(form(|f| f.amount = "0".into()).is_err());
        assert!(form(|f| f.amount = "lots".into()).is_err());
        assert_eq!(form(|f| f.used.clear()).unwrap().already_used, 0);
        assert!(form(|f| f.used = "-1".into()).is_err());
        let slow = form(|f| (f.once, f.down.on, f.up.on) = (Once::Slow, false, false));
        assert!(slow.unwrap_err().contains("at least one speed"));
        let month = form(|f| f.monthday = 31).unwrap();
        assert_eq!(month.period, Period::Month { day: 31 });
    }

    #[test]
    fn the_editor_says_when_it_starts_over() {
        let cal = calendar("2027-02-10T00:10[Asia/Colombo]");
        assert_eq!(
            this_period(Period::Month { day: 31 }, &cal),
            "This period began on Jan 31 and starts over in 18 days, on Feb 28."
        );
        assert!(this_period(Period::Day, &cal).contains("midnight"));
    }
}
