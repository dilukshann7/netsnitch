//! Changes to rules, groups, blocks and allowances: what is sent, in how many
//! steps, and how all of it is taken back.

use std::collections::VecDeque;

use netsnitch_protocol::{Request, Response, Rule, RuleKey, Subject};

use crate::data::Data;

/// What one click changes. Most take a single request.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// Sent one after the other. A refusal stops the rest.
    pub requests: Vec<Request>,
    /// Rules for the group that a request creates. Its id is not known before.
    pub rules: Vec<(RuleKey, Rule)>,
}

impl From<Request> for Change {
    fn from(request: Request) -> Self {
        Self {
            requests: vec![request],
            rules: Vec::new(),
        }
    }
}

/// Puts a rule in place, or removes it if it is empty.
pub fn set_rule(key: RuleKey, rule: Rule) -> Request {
    Request::SetRule {
        key,
        rule,
        replaces: None,
    }
}

/// How to take a change back, judging by how things are now. For a new group
/// that is only known once it exists, see [`Job::answered`].
pub fn inverse(data: &Data, change: &Change) -> Option<Change> {
    let mut requests = Vec::new();
    let mut rules = Vec::new();
    // The last one is taken back first.
    for request in change.requests.iter().rev() {
        match request {
            Request::SetRule { key, replaces, .. } => {
                let old = replaces.filter(|old| old != key);
                let (saved, moved) = (data.saved(*key), old.map(|old| (old, data.saved(old))));
                match moved.filter(|(_, rule)| !rule.is_empty()) {
                    // Moves back in one step, so that it is never missing.
                    Some((old, rule)) if saved.is_empty() => requests.push(Request::SetRule {
                        key: old,
                        rule,
                        replaces: Some(*key),
                    }),
                    moved => {
                        requests.push(set_rule(*key, saved));
                        requests.extend(moved.map(|(old, rule)| set_rule(old, rule)));
                    }
                }
            }
            Request::SaveGroup { id: Some(id), .. } => {
                let group = data.group(*id)?;
                requests.push(Request::SaveGroup {
                    id: Some(*id),
                    name: group.name.clone(),
                    members: group.members.clone(),
                });
            }
            Request::RemoveGroup(id) => {
                let group = data.group(*id)?;
                requests.push(Request::SaveGroup {
                    id: None,
                    name: group.name.clone(),
                    members: group.members.clone(),
                });
                let own = data.catalog.rules.iter();
                let own = own.filter(|(key, _)| key.target.subject == Subject::Group(*id));
                rules.extend(own.copied());
            }
            Request::AddBlock { destination, .. } | Request::RemoveBlock { destination } => {
                let mut blocks = data.catalog.blocks.iter();
                requests.push(match blocks.find(|b| b.destination == *destination) {
                    Some(block) => Request::AddBlock {
                        destination: *destination,
                        label: block.label.clone(),
                    },
                    None => Request::RemoveBlock {
                        destination: *destination,
                    },
                });
            }
            Request::SetVpnOnly(_) => {
                requests.push(Request::SetVpnOnly(data.catalog.vpn_only));
            }
            Request::SetCarrier { app, .. } => requests.push(Request::SetCarrier {
                app: *app,
                carrier: data.carrier_choice(*app),
            }),
            Request::SetAllowance { network, .. } => requests.push(Request::SetAllowance {
                network: *network,
                allowance: data.allowance(*network).map(|a| a.allowance),
            }),
            _ => return None,
        }
    }
    let undo = Change { requests, rules };
    (undo != *change).then_some(undo)
}

/// A change on its way to the service, one request at a time.
pub struct Job {
    pub change: Change,
    pub undo: Option<Change>,
    /// The request that has no answer yet.
    pub sent: Request,
    left: VecDeque<Request>,
    /// Some of it took effect.
    pub begun: bool,
}

impl Job {
    /// `None` if there is nothing to do.
    pub fn new(data: &Data, change: Change) -> Option<Self> {
        let mut left: VecDeque<_> = change.requests.iter().cloned().collect();
        let sent = left.pop_front()?;
        Some(Self {
            undo: inverse(data, &change),
            change,
            sent,
            left,
            begun: false,
        })
    }

    /// Takes in what the service said to [`Self::sent`]. Returns what to send
    /// next, or `None` when all of it is done.
    pub fn answered(&mut self, response: &Response) -> Option<Request> {
        self.begun = true;
        if let (Request::SaveGroup { id: None, .. }, Response::Group(id)) = (&self.sent, response) {
            self.undo = Some(Request::RemoveGroup(*id).into());
            let rules = self.change.rules.iter().copied();
            self.left.extend(rules.map(|(mut key, rule)| {
                key.target.subject = Subject::Group(*id);
                set_rule(key, rule)
            }));
        }
        let next = self.left.pop_front()?;
        self.sent = next.clone();
        Some(next)
    }
}
