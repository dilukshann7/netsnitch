//! The breakdown as a spreadsheet, with what it covers written on top.

use std::sync::Arc;

use netsnitch_protocol::{Dimension, Key};

use super::questions::{Basis, Frame, Shown};
use super::{State, names, table};
use crate::app::{Action, Cx};
use crate::format::CsvRow;
use crate::pages::route;
use crate::timeframe::span_label;

pub fn action(state: &State, frame: &Frame, shown: &Arc<Shown>, cx: &Cx<'_>) -> Action {
    let cal = &frame.cal;
    let analysis = shown.analysis();
    let when = |at: i64| cal.at(at).strftime("%Y-%m-%d %H:%M:%S").to_string();
    let row = |cells: Vec<String>| CsvRow { cells };
    let pair = |a: &str, b: String| row(vec![a.into(), b]);

    let until = frame.scope.1.min(cal.seconds());
    let mut rows = vec![
        pair("Timeframe", span_label(frame.scope.0, frame.scope.1, cal)),
        pair("From", when(frame.scope.0)),
        pair("To", when(until)),
    ];
    if analysis.complete_from > frame.scope.0 {
        rows.push(pair("Recorded from", when(analysis.complete_from)));
    }
    let filters = names::parts(cx, &state.filter)
        .into_iter()
        .map(|(name, _)| name);
    let filters: Vec<_> = filters.collect();
    let filters = if filters.is_empty() {
        "None, all internet traffic".into()
    } else {
        filters.join("; ")
    };
    rows.push(pair("Filters", filters));
    if !state.search.trim().is_empty() {
        rows.push(pair("Search", state.search.trim().into()));
    }
    if let Basis::With(from, to) = frame.basis {
        rows.push(pair("Change compared with", span_label(from, to, cal)));
    }
    rows.push(row(vec![]));

    let by = shown.by();
    let log = by == Dimension::Connection;
    let mut head: Vec<&str> = match by {
        Dimension::App => vec!["App", "Path"],
        Dimension::Site => vec!["Website"],
        Dimension::Address => vec!["Host", "Address"],
        Dimension::Network => vec!["Network", "Adapter"],
        Dimension::Service => vec!["Service", "Port and direction"],
        Dimension::Connection => {
            vec![
                "App",
                "Host",
                "Address",
                "Service",
                "Port and direction",
                "Network",
                "Route",
            ]
        }
    };
    head.extend(["Download (bytes)", "Upload (bytes)", "Total (bytes)"]);
    if !log {
        head.push("Change");
    }
    head.extend(["Connections opened", "First seen", "Last seen"]);
    rows.push(row(head.into_iter().map(str::to_owned).collect()));

    for line in &state.lines.lines {
        let group = &analysis.groups[line.index];
        let title = line.name.title.clone();
        let host = || group.host.clone().unwrap_or_default();
        let mut cells = match &group.key {
            Key::App(id) => {
                let path = cx
                    .data
                    .app(*id)
                    .map_or_else(String::new, |a| a.path.clone());
                vec![title, path]
            }
            Key::Site(_) => vec![title],
            Key::Address(ip) => vec![host(), ip.to_string()],
            Key::Network(_) | Key::Service(_) => vec![title, line.name.sub.clone()],
            Key::Connection {
                ip,
                service,
                network,
                scope,
                ..
            } => {
                let (service, detail) = names::service(cx, *service);
                let network = names::network(cx, *network).0;
                let (app, ip) = (line.app.clone(), ip.to_string());
                vec![
                    app,
                    host(),
                    ip,
                    service,
                    detail,
                    network,
                    route(*scope).into(),
                ]
            }
        };
        cells.push(group.total.down.to_string());
        cells.push(group.total.up.to_string());
        cells.push(group.total.total().to_string());
        if !log {
            cells.push(match line.change.short() {
                none if none == "–" => String::new(),
                change => change,
            });
        }
        let opened = (group.connections > 0).then(|| group.connections.to_string());
        cells.push(opened.unwrap_or_default());
        cells.push(when(group.first_seen));
        cells.push(when(group.last_seen));
        rows.push(row(cells));
    }
    let kind = table::TABS.iter().find(|(d, _)| *d == by);
    let kind = kind.map_or("usage", |(_, l)| l).to_lowercase();
    let day = cal.at(frame.scope.0).strftime("%Y-%m-%d").to_string();
    Action::Export(format!("netsnitch-{kind}-{day}.csv"), rows)
}
