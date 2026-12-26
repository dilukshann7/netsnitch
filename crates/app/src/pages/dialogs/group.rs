//! Naming a group and choosing its apps.

use std::collections::HashSet;
use std::time::Duration;

use egui::{Align2, Color32, CursorIcon, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use netsnitch_protocol::{AppGroupId, AppId, MAX_APP_GROUPS, MAX_NAME, Request};

use super::labelled;
use crate::app::Cx;
use crate::icons::{self, Icon};
use crate::pages::Span;
use crate::pages::apps::subtitle;
use crate::pages::editor::Flow;
use crate::theme;
use crate::widgets;
use crate::{answer, explain, format};

pub struct GroupForm {
    pub id: Option<AppGroupId>,
    name: String,
    members: Vec<AppId>,
    /// Members when the dialog opened. They stay on top of the list, which
    /// must not jump around while someone picks from it.
    first: HashSet<AppId>,
    search: String,
}

impl GroupForm {
    pub fn new(id: Option<AppGroupId>, name: &str, members: &[AppId]) -> Self {
        Self {
            id,
            name: name.into(),
            members: members.to_vec(),
            first: members.iter().copied().collect(),
            search: String::new(),
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        flow: &mut Flow,
        cx: &mut Cx<'_>,
    ) -> Result<Request, Option<String>> {
        let place = labelled(ui, flow, "Name");
        let hint = "Games, for example";
        widgets::field(ui, place, "Group name", &mut self.name, None, hint);
        let place = labelled(ui, flow, "Apps");
        let icon = Some(Icon::Search);
        let hint = "Search apps";
        widgets::field(ui, place, "Search members", &mut self.search, icon, hint);
        self.list(ui, flow, cx);

        let name = self.name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.chars().count() > MAX_NAME {
            return Err(Some(format!(
                "A name can have at most {MAX_NAME} characters"
            )));
        }
        let mut groups = cx.data.catalog.groups.iter();
        let same = |g: &&netsnitch_protocol::AppGroup| {
            Some(g.id) != self.id && g.name.to_lowercase() == name.to_lowercase()
        };
        if let Some(other) = groups.find(same) {
            return Err(Some(format!("There already is a group {}", other.name)));
        }
        if self.id.is_none() && cx.data.catalog.groups.len() >= MAX_APP_GROUPS {
            return Err(Some(format!(
                "There are {MAX_APP_GROUPS} groups, which is the most. Delete one first."
            )));
        }
        // An app that was forgotten meanwhile would be refused.
        let known = |app: &AppId| cx.data.app(*app).is_some();
        let mut members: Vec<_> = self.members.iter().copied().filter(known).collect();
        members.sort_unstable();
        let saved = self.id.and_then(|id| cx.data.group(id));
        let unchanged = saved.is_some_and(|g| g.name == name && g.members == members);
        if name.is_empty() || unchanged || (self.id.is_none() && members.is_empty()) {
            // Not finished yet, which is no mistake.
            return Err(None);
        }
        Ok(Request::SaveGroup {
            id: self.id,
            name,
            members,
        })
    }

    fn list(&mut self, ui: &mut Ui, flow: &mut Flow, cx: &mut Cx<'_>) {
        const ROW: f32 = 40.0;
        let (from, to) = Span::Week.range(cx);
        let network = None;
        let totals = Request::Totals { from, to, network };
        let totals = cx.data.get(totals, Duration::from_secs(60));
        let used = cx
            .data
            .split(answer!(totals, Totals).map_or(&[][..], |r| r));
        let used = |app: AppId| {
            let row = used.iter().find(|(id, _)| *id == app);
            row.map_or(0, |(_, bytes)| bytes.total())
        };
        let needle = self.search.trim().to_lowercase();
        let apps = cx.data.catalog.apps.iter().filter(|a| {
            a.name.to_lowercase().contains(&needle) || a.path.to_lowercase().contains(&needle)
        });
        let mut apps: Vec<_> = apps.map(|a| (a.clone(), used(a.id))).collect();
        apps.sort_by_cached_key(|(app, used)| {
            let first = self.first.contains(&app.id);
            (!first, std::cmp::Reverse(*used), app.name.to_lowercase())
        });
        let area = flow.take(ROW * 6.5);
        ui.painter().rect_filled(area, 14, theme::white(0.75));
        if apps.is_empty() {
            let text = "No app matches your search";
            let at = area.center();
            theme::text(ui.painter(), at, Align2::CENTER_CENTER, text, theme::SMALL);
            return;
        }
        widgets::inside(ui, area.shrink(4.0), "members", |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let list = ScrollArea::vertical().auto_shrink(false);
            list.show_rows(ui, ROW, apps.len(), |ui, range| {
                for (app, used) in &apps[range] {
                    let size = vec2(ui.available_width(), ROW);
                    let (row, response) = ui.allocate_exact_size(size, Sense::click());
                    let on = self.members.contains(&app.id);
                    response.widget_info(|| {
                        let name = format!("Member {}", app.name);
                        egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, name)
                    });
                    if response.hovered() || response.has_focus() {
                        let fill = Color32::from_rgb(0xe4, 0xee, 0xf1);
                        ui.painter().rect_filled(row, 10, fill);
                    }
                    check(ui, pos2(row.left() + 18.0, row.center().y), on);
                    let middle = row.center().y;
                    let icon = pos2(row.left() + 48.0, middle);
                    let icon = Rect::from_center_size(icon, vec2(24.0, 24.0));
                    cx.icons.paint(ui.painter(), icon, &app.path, &app.name);
                    let at = pos2(row.right() - 12.0, middle);
                    let amount = format::bytes(*used);
                    let face = if *used == 0 {
                        theme::FIGURE.color(theme::FAINT)
                    } else {
                        theme::FIGURE
                    };
                    let painter = ui.painter();
                    let amount = theme::text(painter, at, Align2::RIGHT_CENTER, &amount, face);
                    let x = icon.right() + 10.0;
                    let room = amount.left() - 12.0 - x;
                    let at = pos2(x, middle);
                    let name = Align2::LEFT_BOTTOM;
                    theme::fit(painter, at, name, &app.name, theme::STRONG, room);
                    let sub = subtitle(app, cx.data.shares_name(app));
                    let at = pos2(x, middle + 1.0);
                    theme::fit(painter, at, Align2::LEFT_TOP, &sub, theme::SMALL, room);
                    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        if on {
                            self.members.retain(|id| *id != app.id);
                        } else {
                            self.members.push(app.id);
                        }
                    }
                }
            });
        });
        let row = flow.take(26.0);
        let at = row.right_center() - vec2(16.0, 0.0);
        let text = "Used in the last 7 days";
        theme::text(ui.painter(), at, Align2::RIGHT_CENTER, text, theme::SMALL);
        let count = match self.members.len() {
            0 => "No apps chosen yet".into(),
            n => format!("{} chosen", explain::apps(n)),
        };
        let at = row.left_center() + vec2(14.0, 0.0);
        theme::text(ui.painter(), at, Align2::LEFT_CENTER, &count, theme::SMALL);
    }
}

fn check(ui: &Ui, center: egui::Pos2, on: bool) {
    let rect = Rect::from_center_size(center, vec2(18.0, 18.0));
    if on {
        ui.painter().rect_filled(rect, 5, theme::TEAL);
        icons::paint(ui.painter(), rect.shrink(2.5), Icon::Check, Color32::WHITE);
    } else {
        let line = egui::Stroke::new(1.5, theme::FAINT);
        let inside = egui::StrokeKind::Inside;
        ui.painter().rect_stroke(rect, 5, line, inside);
    }
}
