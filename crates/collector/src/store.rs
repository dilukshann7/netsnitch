//! The usage database.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

use netsnitch_protocol::*;
use rusqlite::{Connection, OptionalExtension, Result, Row, params};

const SCHEMA_VERSION: i64 = 5;
/// The database as it was before it was converted from an older version.
pub const BACKUP: &str = "netsnitch-before-update.db";
const SCHEMA: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE apps (
    id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, path TEXT NOT NULL, name TEXT NOT NULL,
    service TEXT, first_seen INTEGER NOT NULL, carrier INTEGER NOT NULL);
CREATE TABLE networks (
    id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, name TEXT NOT NULL, adapter TEXT NOT NULL,
    kind INTEGER NOT NULL, first_seen INTEGER NOT NULL);
-- network 0: the adapter was already gone when the traffic was counted
CREATE TABLE usage (
    bucket INTEGER NOT NULL, app INTEGER NOT NULL, network INTEGER NOT NULL,
    scope INTEGER NOT NULL, down INTEGER NOT NULL, up INTEGER NOT NULL,
    PRIMARY KEY (bucket, app, network, scope)) WITHOUT ROWID;
CREATE TABLE hosts (ip BLOB PRIMARY KEY, name TEXT NOT NULL, seen INTEGER NOT NULL) WITHOUT ROWID;
";
/// The same bytes as `usage`, except for traffic that stayed on this PC, by
/// address and port. Buckets are minutes at first, see [`Store::compact`].
const DETAIL_TABLE: &str = "
CREATE TABLE detail (
    bucket INTEGER NOT NULL, app INTEGER NOT NULL, network INTEGER NOT NULL,
    scope INTEGER NOT NULL, ip BLOB NOT NULL, service INTEGER NOT NULL,
    down INTEGER NOT NULL, up INTEGER NOT NULL, connections INTEGER NOT NULL,
    first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL,
    PRIMARY KEY (bucket, app, network, scope, ip, service)) WITHOUT ROWID;
INSERT INTO meta VALUES ('compacted_to', 0);
";
/// App, app group and network 0 mean any, and no days mean all the time.
const RULE_TABLES: &str = "
CREATE TABLE rules (
    app INTEGER NOT NULL, app_group INTEGER NOT NULL, network INTEGER NOT NULL,
    days INTEGER NOT NULL, from_minute INTEGER NOT NULL, to_minute INTEGER NOT NULL,
    down INTEGER, up INTEGER, access INTEGER NOT NULL,
    PRIMARY KEY (app, app_group, network, days, from_minute, to_minute)) WITHOUT ROWID;
CREATE TABLE app_groups (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE app_group_members (
    app_group INTEGER NOT NULL, app INTEGER NOT NULL,
    PRIMARY KEY (app_group, app)) WITHOUT ROWID;
";
/// An empty `ip`, protocol 0 and port 0 mean any, and network 0 the whole PC.
const LIMIT_TABLES: &str = "
CREATE TABLE blocks (
    ip BLOB NOT NULL, prefix INTEGER NOT NULL, protocol INTEGER NOT NULL, port INTEGER NOT NULL,
    label TEXT NOT NULL, added INTEGER NOT NULL,
    PRIMARY KEY (ip, prefix, protocol, port)) WITHOUT ROWID;
CREATE TABLE allowances (
    network INTEGER PRIMARY KEY, bytes INTEGER NOT NULL, counted INTEGER NOT NULL,
    period INTEGER NOT NULL, period_day INTEGER NOT NULL,
    once_used INTEGER NOT NULL, down INTEGER, up INTEGER,
    already_used INTEGER NOT NULL, already_used_from INTEGER NOT NULL);
INSERT INTO meta VALUES ('vpn_only', 0);
";
/// `carrier` is what the service found out, and this is what the person says.
const CARRIER_CHOICE: &str = "ALTER TABLE apps ADD COLUMN carrier_choice INTEGER;";
/// Version 3 had no groups and no schedules.
const RULES_FROM_VERSION_3: &str =
    "INSERT INTO rules SELECT app, 0, network, 0, 0, 0, down, up, access FROM old_rules";
/// Until version 2 there was one rule per app, which could be blocked or not.
const RULES_FROM_VERSION_2: &str =
    "INSERT INTO rules SELECT app, 0, 0, 0, 0, 0, down, up, blocked FROM old_rules";
/// Version 1 had no ports, and no network per address. The network is filled in
/// where the app only used one at the time.
const FROM_VERSION_1: &str = "
INSERT INTO detail
SELECT r.bucket, r.app,
       COALESCE((SELECT CASE WHEN COUNT(*) = 1 THEN MAX(u.network) END FROM usage u
                 WHERE u.bucket = r.bucket AND u.app = r.app AND u.scope = r.scope), 0),
       r.scope, r.ip, 0, r.down, r.up, 0, r.bucket, r.last_seen
FROM remotes r;
DROP TABLE remotes;
";

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DetailKey {
    pub minute: UnixTime,
    pub app: AppId,
    pub network: NetworkId,
    pub scope: Scope,
    pub ip: IpAddr,
    pub service: Service,
}

pub struct Detail {
    pub bytes: Traffic,
    pub connections: u32,
    pub first_seen: UnixTime,
    pub last_seen: UnixTime,
}

/// Traffic counted since the last [`Store::flush`].
#[derive(Default)]
pub struct Pending {
    pub usage: HashMap<(UnixTime, AppId, NetworkId, Scope), Traffic>,
    pub detail: HashMap<DetailKey, Detail>,
    pub hosts: HashMap<IpAddr, (String, UnixTime)>,
    /// Reverse lookups. These never replace a name the PC looked up itself.
    pub guesses: HashMap<IpAddr, (String, UnixTime)>,
}

impl Pending {
    pub fn is_empty(&self) -> bool {
        self.usage.is_empty()
            && self.detail.is_empty()
            && self.hosts.is_empty()
            && self.guesses.is_empty()
    }
}

pub struct Store {
    db: Connection,
    pub recording_since: UnixTime,
}

impl Store {
    pub fn open(path: &Path, now: UnixTime) -> Result<Self> {
        let db = Connection::open(path)?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != 0 && version < SCHEMA_VERSION {
            // Converting cannot be undone, so keep the original.
            let copy = path.with_file_name(BACKUP);
            _ = std::fs::remove_file(&copy);
            db.execute("VACUUM INTO ?1", [copy.to_string_lossy()])?;
        }
        Self::prepare(db, now)
    }

    fn prepare(mut db: Connection, now: UnixTime) -> Result<Self> {
        db.pragma_update(None, "journal_mode", "WAL")?;
        // With WAL this can lose the last few seconds on power loss, never
        // corrupt the file, and it spares the disk a sync per write.
        db.pragma_update(None, "synchronous", "NORMAL")?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version == 0 {
            let tx = db.transaction()?;
            tx.execute_batch(SCHEMA)?;
            tx.execute_batch(DETAIL_TABLE)?;
            tx.execute_batch(LIMIT_TABLES)?;
            tx.execute_batch(RULE_TABLES)?;
            tx.execute_batch(CARRIER_CHOICE)?;
            tx.execute("INSERT INTO meta VALUES ('recording_since', ?1)", [now])?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.commit()?;
        } else if (1..SCHEMA_VERSION).contains(&version) {
            let tx = db.transaction()?;
            if version == 1 {
                tx.execute_batch(DETAIL_TABLE)?;
                tx.execute_batch(FROM_VERSION_1)?;
            }
            if version <= 2 {
                tx.execute_batch(LIMIT_TABLES)?;
            }
            if version <= 3 {
                tx.execute_batch("ALTER TABLE rules RENAME TO old_rules")?;
                tx.execute_batch(RULE_TABLES)?;
                tx.execute_batch(match version {
                    3 => RULES_FROM_VERSION_3,
                    _ => RULES_FROM_VERSION_2,
                })?;
                tx.execute_batch("DROP TABLE old_rules")?;
            }
            tx.execute_batch(CARRIER_CHOICE)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.commit()?;
        } else if version != SCHEMA_VERSION {
            return Err(rusqlite::Error::InvalidParameterName(format!(
                "the database is version {version}, this program needs {SCHEMA_VERSION}"
            )));
        }
        let recording_since = db.query_row(
            "SELECT value FROM meta WHERE key = 'recording_since'",
            [],
            |r| r.get(0),
        )?;
        Ok(Self {
            db,
            recording_since,
        })
    }

    #[cfg(test)]
    pub fn in_memory(now: UnixTime) -> Self {
        Self::prepare(Connection::open_in_memory().unwrap(), now).unwrap()
    }

    #[cfg(test)]
    pub fn connection(&self) -> &Connection {
        &self.db
    }

    pub fn apps(&self) -> Result<Vec<(String, AppInfo)>> {
        let mut query = self.db.prepare(
            "SELECT key, id, path, name, service, first_seen,
                    COALESCE(carrier_choice, carrier), carrier_choice
             FROM apps",
        )?;
        let rows = query.query_map([], |row| {
            let (path, service): (String, Option<String>) = (row.get(2)?, row.get(4)?);
            Ok((
                row.get(0)?,
                AppInfo {
                    id: row.get(1)?,
                    can_block: can_block(&path, service.as_deref()),
                    path,
                    name: row.get(3)?,
                    service,
                    first_seen: row.get(5)?,
                    carrier: row.get(6)?,
                    carrier_choice: row.get(7)?,
                },
            ))
        })?;
        rows.collect()
    }

    /// Inserts the app, or updates the one with the same key, and returns it.
    /// Once it was found to be a carrier, it stays one.
    pub fn save_app(
        &self,
        key: &str,
        path: &str,
        name: &str,
        service: Option<&str>,
        found_carrier: bool,
        now: UnixTime,
    ) -> Result<AppInfo> {
        let (id, first_seen, carrier, carrier_choice) = self.db.query_row(
            "INSERT INTO apps (key, path, name, service, first_seen, carrier)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (key) DO UPDATE
                 SET path = ?2, name = ?3, carrier = MAX(carrier, ?6)
             RETURNING id, first_seen, COALESCE(carrier_choice, carrier), carrier_choice",
            params![key, path, name, service, now, found_carrier],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        Ok(AppInfo {
            id,
            path: path.into(),
            name: name.into(),
            service: service.map(Into::into),
            first_seen,
            carrier,
            carrier_choice,
            can_block: can_block(path, service),
        })
    }

    /// Saves what the person says about an app, next to what was found out.
    /// Returns whether it counts as a carrier now.
    pub fn save_carrier_choice(
        &self,
        app: AppId,
        choice: Option<bool>,
        found_carrier: bool,
    ) -> Result<bool> {
        self.db.query_row(
            "UPDATE apps SET carrier_choice = ?2, carrier = MAX(carrier, ?3) WHERE id = ?1
             RETURNING COALESCE(carrier_choice, carrier)",
            params![app, choice, found_carrier],
            |row| row.get(0),
        )
    }

    pub fn networks(&self) -> Result<Vec<(String, NetworkInfo)>> {
        let mut query = self
            .db
            .prepare("SELECT key, id, name, adapter, kind, first_seen FROM networks")?;
        let rows = query.query_map([], |row| {
            Ok((
                row.get(0)?,
                NetworkInfo {
                    id: row.get(1)?,
                    name: row.get(2)?,
                    adapter: row.get(3)?,
                    kind: kind_from(row.get(4)?),
                    first_seen: row.get(5)?,
                },
            ))
        })?;
        rows.collect()
    }

    pub fn save_network(
        &self,
        key: &str,
        name: &str,
        adapter: &str,
        kind: NetworkKind,
        now: UnixTime,
    ) -> Result<NetworkInfo> {
        let (id, first_seen) = self.db.query_row(
            "INSERT INTO networks (key, name, adapter, kind, first_seen)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (key) DO UPDATE SET name = ?2, adapter = ?3, kind = ?4
             RETURNING id, first_seen",
            params![key, name, adapter, kind_code(kind), now],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(NetworkInfo {
            id,
            name: name.into(),
            adapter: adapter.into(),
            kind,
            first_seen,
        })
    }

    pub fn rules(&self) -> Result<HashMap<RuleKey, Rule>> {
        let mut query = self.db.prepare(
            "SELECT app, app_group, network, days, from_minute, to_minute, down, up, access
             FROM rules",
        )?;
        let rows = query.query_map([], |row| {
            let subject = match (row.get(0)?, row.get(1)?) {
                (0, 0) => Subject::Everything,
                (0, group) => Subject::Group(group),
                (app, _) => Subject::App(app),
            };
            let network: NetworkId = row.get(2)?;
            let schedule = Schedule {
                days: row.get(3)?,
                from: row.get(4)?,
                to: row.get(5)?,
            };
            let limit =
                |at| Ok::<_, rusqlite::Error>(row.get::<_, Option<i64>>(at)?.map(|v| v as u64));
            Ok((
                RuleKey {
                    target: Target {
                        subject,
                        network: (network != 0).then_some(network),
                    },
                    schedule: (schedule.days != 0).then_some(schedule),
                },
                Rule {
                    down_limit: limit(6)?,
                    up_limit: limit(7)?,
                    access: match row.get(8)? {
                        1 => Access::Blocked,
                        2 => Access::Allowed,
                        _ => Access::Unset,
                    },
                },
            ))
        })?;
        rows.collect()
    }

    /// Saves the rule, or removes it if it is empty, and removes `replaces`.
    pub fn save_rule(&mut self, key: RuleKey, rule: Rule, replaces: Option<RuleKey>) -> Result<()> {
        let tx = self.db.transaction()?;
        for old in replaces.into_iter().chain([key]) {
            tx.execute(
                "DELETE FROM rules WHERE app = ?1 AND app_group = ?2 AND network = ?3
                 AND days = ?4 AND from_minute = ?5 AND to_minute = ?6",
                rule_key(&old),
            )?;
        }
        if !rule.is_empty() {
            let (app, group, network, days, from, to) = rule_key(&key);
            let access = match rule.access {
                Access::Unset => 0,
                Access::Blocked => 1,
                Access::Allowed => 2,
            };
            let (down, up) = (rule.down_limit.map(signed), rule.up_limit.map(signed));
            tx.execute(
                "INSERT INTO rules VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![app, group, network, days, from, to, down, up, access],
            )?;
        }
        tx.commit()
    }

    /// By name.
    pub fn groups(&self) -> Result<Vec<AppGroup>> {
        let mut query = self.db.prepare("SELECT id, name FROM app_groups")?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut members = self
            .db
            .prepare("SELECT app FROM app_group_members WHERE app_group = ?1 ORDER BY app")?;
        let mut groups = Vec::new();
        for row in rows {
            let (id, name): (AppGroupId, String) = row?;
            let members = members.query_map([id], |row| row.get(0))?;
            groups.push(AppGroup {
                id,
                name,
                members: members.collect::<Result<_>>()?,
            });
        }
        groups.sort_by_key(|group| group.name.to_lowercase());
        Ok(groups)
    }

    pub fn save_group(
        &mut self,
        id: Option<AppGroupId>,
        name: &str,
        members: &[AppId],
    ) -> Result<AppGroupId> {
        let tx = self.db.transaction()?;
        let id = tx.query_row(
            "INSERT INTO app_groups VALUES (?1, ?2)
             ON CONFLICT (id) DO UPDATE SET name = ?2 RETURNING id",
            params![id, name],
            |row| row.get(0),
        )?;
        tx.execute("DELETE FROM app_group_members WHERE app_group = ?1", [id])?;
        for app in members {
            tx.execute(
                "INSERT OR IGNORE INTO app_group_members VALUES (?1, ?2)",
                [id, *app],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn remove_group(&mut self, id: AppGroupId) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM rules WHERE app_group = ?1", [id])?;
        tx.execute("DELETE FROM app_group_members WHERE app_group = ?1", [id])?;
        tx.execute("DELETE FROM app_groups WHERE id = ?1", [id])?;
        tx.commit()
    }

    /// Oldest first.
    pub fn blocks(&self) -> Result<Vec<Block>> {
        let mut query = self.db.prepare(
            "SELECT ip, prefix, protocol, port, label, added FROM blocks ORDER BY added",
        )?;
        let rows = query.query_map([], |row| {
            let ip = row.get_ref(0)?.as_blob()?;
            let port: u16 = row.get(3)?;
            Ok(Block {
                destination: Destination {
                    ip: (!ip.is_empty()).then(|| ip_from(ip)),
                    prefix: row.get(1)?,
                    protocol: match row.get(2)? {
                        1 => Some(Protocol::Tcp),
                        2 => Some(Protocol::Udp),
                        _ => None,
                    },
                    port: (port != 0).then_some(port),
                },
                label: row.get(4)?,
                added: row.get(5)?,
            })
        })?;
        rows.collect()
    }

    pub fn save_block(&self, block: &Block) -> Result<()> {
        let (ip, prefix, protocol, port) = destination_key(&block.destination);
        self.db.execute(
            "INSERT INTO blocks VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT DO UPDATE SET label = ?5",
            params![ip, prefix, protocol, port, block.label, block.added],
        )?;
        Ok(())
    }

    pub fn remove_block(&self, destination: &Destination) -> Result<()> {
        let (ip, prefix, protocol, port) = destination_key(destination);
        self.db.execute(
            "DELETE FROM blocks WHERE ip = ?1 AND prefix = ?2 AND protocol = ?3 AND port = ?4",
            params![ip, prefix, protocol, port],
        )?;
        Ok(())
    }

    pub fn vpn_only(&self) -> Result<bool> {
        self.db
            .query_row("SELECT value FROM meta WHERE key = 'vpn_only'", [], |row| {
                row.get(0)
            })
    }

    pub fn save_vpn_only(&self, on: bool) -> Result<()> {
        self.db
            .execute("UPDATE meta SET value = ?1 WHERE key = 'vpn_only'", [on])?;
        Ok(())
    }

    /// Network, allowance, and the start of the period that `already_used`
    /// belongs to.
    pub fn allowances(&self) -> Result<Vec<(Option<NetworkId>, Allowance, UnixTime)>> {
        let mut query = self
            .db
            .prepare("SELECT * FROM allowances ORDER BY network")?;
        let rows = query.query_map([], |row| {
            let network: NetworkId = row.get(0)?;
            let limit =
                |at| Ok::<_, rusqlite::Error>(row.get::<_, Option<i64>>(at)?.map(|v| v as u64));
            let day: u8 = row.get(4)?;
            let allowance = Allowance {
                bytes: row.get::<_, i64>(1)? as u64,
                counted: match row.get(2)? {
                    1 => Counted::Download,
                    2 => Counted::Upload,
                    _ => Counted::Total,
                },
                period: match row.get(3)? {
                    0 => Period::Day,
                    1 => Period::Week { starts: day },
                    _ => Period::Month { day },
                },
                once_used: match row.get(5)? {
                    1 => OnceUsed::Slow {
                        down_limit: limit(6)?,
                        up_limit: limit(7)?,
                    },
                    2 => OnceUsed::Block,
                    _ => OnceUsed::Warn,
                },
                already_used: row.get::<_, i64>(8)? as u64,
            };
            Ok(((network != 0).then_some(network), allowance, row.get(9)?))
        })?;
        rows.collect()
    }

    pub fn save_allowance(
        &self,
        network: Option<NetworkId>,
        allowance: Option<&Allowance>,
        period_start: UnixTime,
    ) -> Result<()> {
        let network = network.unwrap_or(0);
        let Some(allowance) = allowance else {
            self.db
                .execute("DELETE FROM allowances WHERE network = ?1", [network])?;
            return Ok(());
        };
        let (period, day) = match allowance.period {
            Period::Day => (0, 0),
            Period::Week { starts } => (1, starts),
            Period::Month { day } => (2, day),
        };
        let (once_used, down, up) = match allowance.once_used {
            OnceUsed::Warn => (0, None, None),
            OnceUsed::Slow {
                down_limit,
                up_limit,
            } => (1, down_limit, up_limit),
            OnceUsed::Block => (2, None, None),
        };
        self.db.execute(
            "INSERT OR REPLACE INTO allowances VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                network,
                signed(allowance.bytes),
                match allowance.counted {
                    Counted::Total => 0,
                    Counted::Download => 1,
                    Counted::Upload => 2,
                },
                period,
                day,
                once_used,
                down.map(signed),
                up.map(signed),
                signed(allowance.already_used),
                period_start
            ],
        )?;
        Ok(())
    }

    /// What left through real adapters since `from`.
    pub fn internet_since(&self, from: UnixTime, network: Option<NetworkId>) -> Result<Traffic> {
        self.db.query_row(
            "SELECT COALESCE(SUM(down), 0), COALESCE(SUM(up), 0) FROM usage
             WHERE bucket >= ?1 AND scope = ?2 AND (?3 IS NULL OR network = ?3)",
            params![from, scope_code(Scope::Internet), network],
            |row| traffic(row, 0),
        )
    }

    /// Writes and clears `pending`. On an error it is left as it was.
    pub fn flush(&mut self, pending: &mut Pending) -> Result<()> {
        if pending.is_empty() {
            return Ok(());
        }
        let tx = self.db.transaction()?;
        {
            let mut usage = tx.prepare_cached(
                "INSERT INTO usage VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT DO UPDATE SET down = down + ?5, up = up + ?6",
            )?;
            for ((bucket, app, network, scope), bytes) in &pending.usage {
                usage.execute(params![
                    bucket,
                    app,
                    network,
                    scope_code(*scope),
                    signed(bytes.down),
                    signed(bytes.up)
                ])?;
            }
            let mut detail = tx.prepare_cached(
                "INSERT INTO detail VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT DO UPDATE SET down = down + ?7, up = up + ?8,
                     connections = connections + ?9, last_seen = MAX(last_seen, ?11)",
            )?;
            for (key, entry) in &pending.detail {
                detail.execute(params![
                    key.minute,
                    key.app,
                    key.network,
                    scope_code(key.scope),
                    ip_bytes(key.ip),
                    service_code(Some(key.service)),
                    signed(entry.bytes.down),
                    signed(entry.bytes.up),
                    entry.connections,
                    entry.first_seen,
                    entry.last_seen
                ])?;
            }
            let mut hosts =
                tx.prepare_cached("INSERT OR REPLACE INTO hosts VALUES (?1, ?2, ?3)")?;
            for (ip, (name, seen)) in &pending.hosts {
                hosts.execute(params![ip_bytes(*ip), name, seen])?;
            }
            let mut guesses =
                tx.prepare_cached("INSERT OR IGNORE INTO hosts VALUES (?1, ?2, ?3)")?;
            for (ip, (name, seen)) in &pending.guesses {
                guesses.execute(params![ip_bytes(*ip), name, seen])?;
            }
        }
        tx.commit()?;
        *pending = Pending::default();
        Ok(())
    }

    /// Drops details past their retention. Totals are kept.
    pub fn prune(&self, now: UnixTime) -> Result<()> {
        let before = [now - DETAIL_RETENTION_SECS];
        self.db
            .execute("DELETE FROM detail WHERE bucket < ?1", before)?;
        self.db.execute(
            "DELETE FROM hosts WHERE seen < ?1 AND ip NOT IN (SELECT ip FROM detail)",
            before,
        )?;
        Ok(())
    }

    /// Merges minutes that are past [`MINUTE_RETENTION_SECS`] into quarters of
    /// an hour, which takes a fraction of the space.
    pub fn compact(&mut self, now: UnixTime) -> Result<()> {
        let to = bucket_of(now - MINUTE_RETENTION_SECS);
        let tx = self.db.transaction()?;
        let from: UnixTime = tx.query_row(
            "SELECT value FROM meta WHERE key = 'compacted_to'",
            [],
            |r| r.get(0),
        )?;
        if from >= to {
            return Ok(());
        }
        tx.execute(
            "INSERT INTO detail
             SELECT bucket - bucket % ?3, app, network, scope, ip, service, SUM(down), SUM(up),
                    SUM(connections), MIN(first_seen), MAX(last_seen)
             FROM detail WHERE bucket >= ?1 AND bucket < ?2 AND bucket % ?3 != 0
             GROUP BY 1, 2, 3, 4, 5, 6
             ON CONFLICT DO UPDATE SET down = down + excluded.down, up = up + excluded.up,
                 connections = connections + excluded.connections,
                 first_seen = MIN(first_seen, excluded.first_seen),
                 last_seen = MAX(last_seen, excluded.last_seen)",
            [from, to, BUCKET_SECS],
        )?;
        tx.execute(
            "DELETE FROM detail WHERE bucket >= ?1 AND bucket < ?2 AND bucket % ?3 != 0",
            [from, to, BUCKET_SECS],
        )?;
        tx.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'compacted_to'",
            [to],
        )?;
        tx.commit()
    }

    pub fn totals(
        &self,
        from: UnixTime,
        to: UnixTime,
        network: Option<NetworkId>,
    ) -> Result<Vec<(AppId, Scoped)>> {
        self.grouped(
            "SELECT app, scope, SUM(down), SUM(up) FROM usage
             WHERE bucket >= ?1 AND bucket < ?2 AND (?3 IS NULL OR network = ?3)
             GROUP BY app, scope ORDER BY app",
            params![from, to, network],
        )
    }

    pub fn network_totals(&self, from: UnixTime, to: UnixTime) -> Result<Vec<(NetworkId, Scoped)>> {
        self.grouped(
            "SELECT network, scope, SUM(down), SUM(up) FROM usage
             WHERE bucket >= ?1 AND bucket < ?2 AND network != 0
             GROUP BY network, scope ORDER BY network",
            params![from, to],
        )
    }

    /// Merges ordered (id, scope, down, up) rows into one entry per id.
    fn grouped(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<(u32, Scoped)>> {
        let mut query = self.db.prepare_cached(sql)?;
        let mut rows = query.query(params)?;
        let mut found: Vec<(u32, Scoped)> = Vec::new();
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            if found.last().is_none_or(|last| last.0 != id) {
                found.push((id, Scoped::default()));
            }
            let scoped = &mut found.last_mut().unwrap().1;
            *scoped.get_mut(scope_from(row.get(1)?)) += traffic(row, 2)?;
        }
        Ok(found)
    }

    pub fn series(
        &self,
        edges: &[UnixTime],
        app: Option<AppId>,
        network: Option<NetworkId>,
    ) -> Result<Vec<Scoped>> {
        let mut found = vec![Scoped::default(); edges.len().saturating_sub(1)];
        let (Some(first), Some(last)) = (edges.first(), edges.last()) else {
            return Ok(found);
        };
        let mut query = self.db.prepare_cached(
            "SELECT bucket, scope, SUM(down), SUM(up) FROM usage
             WHERE bucket >= ?1 AND bucket < ?2
               AND (?3 IS NULL OR app = ?3) AND (?4 IS NULL OR network = ?4)
             GROUP BY bucket, scope",
        )?;
        let mut rows = query.query(params![first, last, app, network])?;
        while let Some(row) = rows.next()? {
            let bucket: UnixTime = row.get(0)?;
            let slot = edges.partition_point(|&edge| edge <= bucket) - 1;
            *found[slot].get_mut(scope_from(row.get(1)?)) += traffic(row, 2)?;
        }
        Ok(found)
    }

    pub fn remotes(
        &self,
        from: UnixTime,
        to: UnixTime,
        app: Option<AppId>,
        limit: u32,
    ) -> Result<Vec<RemoteUsage>> {
        let mut query = self.db.prepare_cached(
            "SELECT r.app, r.ip, r.scope, SUM(r.down), SUM(r.up),
                    MAX(r.last_seen), h.name
             FROM detail r LEFT JOIN hosts h ON h.ip = r.ip
             WHERE r.bucket >= ?1 AND r.bucket < ?2 AND (?3 IS NULL OR r.app = ?3)
             GROUP BY r.app, r.ip, r.scope ORDER BY SUM(r.down) + SUM(r.up) DESC LIMIT ?4",
        )?;
        let rows = query.query_map(params![from, to, app, limit], |row| {
            Ok(RemoteUsage {
                app: row.get(0)?,
                ip: ip_from(row.get_ref(1)?.as_blob()?),
                scope: scope_from(row.get(2)?),
                traffic: traffic(row, 3)?,
                last_seen: row.get(5)?,
                host: row.get(6)?,
            })
        })?;
        rows.collect()
    }

    pub fn host(&self, ip: IpAddr) -> Result<Option<String>> {
        self.db
            .prepare_cached("SELECT name FROM hosts WHERE ip = ?1")?
            .query_row([ip_bytes(ip)], |row| row.get(0))
            .optional()
    }
}

fn rule_key(key: &RuleKey) -> (AppId, AppGroupId, NetworkId, u8, u16, u16) {
    let (app, group) = match key.target.subject {
        Subject::Everything => (0, 0),
        Subject::Group(group) => (0, group),
        Subject::App(app) => (app, 0),
    };
    let network = key.target.network.unwrap_or(0);
    let (days, from, to) = key.schedule.map_or((0, 0, 0), |s| (s.days, s.from, s.to));
    (app, group, network, days, from, to)
}

fn destination_key(destination: &Destination) -> (Vec<u8>, u8, u8, u16) {
    let protocol = match destination.protocol {
        None => 0,
        Some(Protocol::Tcp) => 1,
        Some(Protocol::Udp) => 2,
    };
    let ip = destination.ip.map(ip_bytes).unwrap_or_default();
    (
        ip,
        destination.prefix,
        protocol,
        destination.port.unwrap_or(0),
    )
}

pub fn bucket_of(time: UnixTime) -> UnixTime {
    time - time.rem_euclid(BUCKET_SECS)
}

/// Blocking works per executable, so shared hosts and the kernel are out.
fn can_block(path: &str, service: Option<&str>) -> bool {
    service.is_none() && path.contains('\\') && !path.to_lowercase().ends_with(r"\svchost.exe")
}

pub fn traffic(row: &Row, at: usize) -> Result<Traffic> {
    Ok(Traffic {
        down: row.get::<_, i64>(at)? as u64,
        up: row.get::<_, i64>(at + 1)? as u64,
    })
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub fn ip_bytes(ip: IpAddr) -> Vec<u8> {
    match ip {
        IpAddr::V4(ip) => ip.octets().to_vec(),
        IpAddr::V6(ip) => ip.octets().to_vec(),
    }
}

pub fn ip_from(bytes: &[u8]) -> IpAddr {
    if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
        Ipv4Addr::from(v4).into()
    } else {
        Ipv6Addr::from(<[u8; 16]>::try_from(bytes).unwrap_or_default()).into()
    }
}

// The numbers below are on disk. Add to them, never renumber.

pub fn scope_code(scope: Scope) -> u8 {
    match scope {
        Scope::Internet => 0,
        Scope::Lan => 1,
        Scope::Vpn => 2,
        Scope::Proxied => 3,
        Scope::Local => 4,
    }
}

pub fn scope_from(code: u8) -> Scope {
    match code {
        0 => Scope::Internet,
        1 => Scope::Lan,
        2 => Scope::Vpn,
        3 => Scope::Proxied,
        _ => Scope::Local,
    }
}

/// 0 stands for "not recorded".
pub fn service_code(service: Option<Service>) -> u32 {
    service.map_or(0, |service| {
        let udp = service.protocol == Protocol::Udp;
        1 << 18 | u32::from(service.incoming) << 17 | u32::from(udp) << 16 | u32::from(service.port)
    })
}

pub fn service_from(code: u32) -> Option<Service> {
    (code != 0).then_some(Service {
        protocol: if code & 1 << 16 != 0 {
            Protocol::Udp
        } else {
            Protocol::Tcp
        },
        port: code as u16,
        incoming: code & 1 << 17 != 0,
    })
}

fn kind_code(kind: NetworkKind) -> u8 {
    match kind {
        NetworkKind::Wifi => 0,
        NetworkKind::Ethernet => 1,
        NetworkKind::Cellular => 2,
        NetworkKind::Vpn => 3,
        NetworkKind::Virtual => 4,
        NetworkKind::Loopback => 5,
    }
}

fn kind_from(code: u8) -> NetworkKind {
    match code {
        0 => NetworkKind::Wifi,
        2 => NetworkKind::Cellular,
        3 => NetworkKind::Vpn,
        4 => NetworkKind::Virtual,
        5 => NetworkKind::Loopback,
        _ => NetworkKind::Ethernet,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::in_memory(1000)
    }

    fn bytes(down: u64, up: u64) -> Traffic {
        Traffic { down, up }
    }

    const HTTPS: Service = Service {
        protocol: Protocol::Tcp,
        port: 443,
        incoming: false,
    };

    fn add(pending: &mut Pending, minute: UnixTime, app: AppId, ip: &str, down: u64) {
        let ip = ip.parse().unwrap();
        let scope = Scope::Internet;
        let key = DetailKey {
            minute,
            app,
            network: 1,
            scope,
            ip,
            service: HTTPS,
        };
        let entry = Detail {
            bytes: bytes(down, 1),
            connections: 1,
            first_seen: minute + 5,
            last_seen: minute + 50,
        };
        pending.detail.insert(key, entry);
    }

    #[test]
    fn usage_adds_up_across_flushes() {
        let mut store = store();
        let app = store
            .save_app("a", r"C:\a.exe", "A", None, false, 5)
            .unwrap()
            .id;
        for _ in 0..2 {
            let mut pending = Pending::default();
            pending
                .usage
                .insert((900, app, 1, Scope::Internet), bytes(10, 1));
            pending
                .usage
                .insert((1800, app, 2, Scope::Vpn), bytes(100, 7));
            store.flush(&mut pending).unwrap();
            assert!(pending.is_empty());
        }
        let all = store.totals(0, 9000, None).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(
            (all[0].1.internet, all[0].1.vpn),
            (bytes(20, 2), bytes(200, 14))
        );
        assert!(
            store.totals(0, 9000, Some(2)).unwrap()[0]
                .1
                .internet
                .is_zero()
        );

        let series = store
            .series(&[0, 900, 1800, 2700], Some(app), None)
            .unwrap();
        assert_eq!(series.len(), 3);
        assert!(series[0].is_zero());
        assert_eq!(series[1].internet, bytes(20, 2));
        assert_eq!(series[2].vpn, bytes(200, 14));
        assert_eq!(store.network_totals(0, 9000).unwrap().len(), 2);
    }

    #[test]
    fn remotes_carry_host_names_and_expire() {
        let mut store = store();
        let ip: IpAddr = "93.184.216.34".parse().unwrap();
        let v6: IpAddr = "2606:4700::1".parse().unwrap();
        let mut pending = Pending::default();
        add(&mut pending, 900, 1, "93.184.216.34", 5);
        add(&mut pending, 900, 1, "2606:4700::1", 50);
        pending.hosts.insert(ip, ("example.com".into(), 950));
        pending
            .guesses
            .insert(ip, ("server-34.example.net".into(), 950));
        store.flush(&mut pending).unwrap();
        let found = store.remotes(0, 9000, Some(1), 10).unwrap();
        assert_eq!((found[0].ip, found[0].host.as_deref()), (v6, None));
        assert_eq!(
            (found[1].ip, found[1].host.as_deref()),
            (ip, Some("example.com"))
        );
        // An old name stays for as long as traffic refers to it.
        store.prune(DETAIL_RETENTION_SECS + 900).unwrap();
        assert!(store.host(ip).unwrap().is_some());
        store.prune(DETAIL_RETENTION_SECS + 2000).unwrap();
        assert!(store.remotes(0, 9000, None, 10).unwrap().is_empty());
        assert_eq!(store.host(ip).unwrap(), None);
    }

    #[test]
    fn remotes_are_ordered_by_their_whole_total() {
        let mut store = store();
        let mut pending = Pending::default();
        for minute in 1..=5 {
            add(&mut pending, minute * 60, 1, "10.0.0.1", 40);
        }
        add(&mut pending, 60, 1, "10.0.0.2", 100);
        store.flush(&mut pending).unwrap();
        let found = store.remotes(0, 9000, None, 1).unwrap();
        assert_eq!(found[0].ip, "10.0.0.1".parse::<IpAddr>().unwrap());
        assert_eq!(found[0].traffic, bytes(200, 5));
    }

    fn details(store: &Store) -> Vec<(i64, i64, i64, i64, i64)> {
        let sql = "SELECT bucket, down, connections, first_seen, last_seen FROM detail ORDER BY 1";
        let mut query = store.db.prepare(sql).unwrap();
        let row = |r: &Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?));
        query
            .query_map([], row)
            .unwrap()
            .collect::<Result<_>>()
            .unwrap()
    }

    #[test]
    fn old_minutes_are_merged_once() {
        let mut store = store();
        let mut pending = Pending::default();
        for minute in [900, 960, 1740, 1800] {
            add(&mut pending, minute, 1, "10.0.0.1", 10);
        }
        store.flush(&mut pending).unwrap();
        for _ in 0..2 {
            store.compact(MINUTE_RETENTION_SECS + 1800).unwrap();
            assert_eq!(
                details(&store),
                [(900, 30, 3, 905, 1790), (1800, 10, 1, 1805, 1850)]
            );
        }
        // The next stretch starts where this one ended.
        add(&mut pending, 1860, 1, "10.0.0.1", 10);
        store.flush(&mut pending).unwrap();
        store.compact(MINUTE_RETENTION_SECS + 2700).unwrap();
        assert_eq!(
            details(&store),
            [(900, 30, 3, 905, 1790), (1800, 20, 2, 1805, 1910)]
        );
    }

    #[test]
    fn version_1_is_carried_over() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db.execute_batch(
            "CREATE TABLE rules (
                 app INTEGER PRIMARY KEY, down INTEGER, up INTEGER, blocked INTEGER NOT NULL);
             INSERT INTO rules VALUES (1, 5000, NULL, 0), (2, NULL, NULL, 1);
             CREATE TABLE remotes (
                 bucket INTEGER NOT NULL, app INTEGER NOT NULL, ip BLOB NOT NULL,
                 scope INTEGER NOT NULL, down INTEGER NOT NULL, up INTEGER NOT NULL,
                 last_seen INTEGER NOT NULL,
                 PRIMARY KEY (bucket, app, ip, scope)) WITHOUT ROWID;
             INSERT INTO meta VALUES ('recording_since', 777);
             INSERT INTO usage VALUES (900, 1, 5, 0, 30, 3), (900, 2, 5, 0, 1, 1), (900, 2, 6, 0, 1, 1);
             INSERT INTO remotes VALUES (900, 1, x'01020304', 0, 30, 3, 950),
                                        (900, 2, x'01020304', 0, 2, 2, 960);
             PRAGMA user_version = 1;",
        )
        .unwrap();
        let folder = std::env::temp_dir().join(format!("netsnitch-v1-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("netsnitch.db");
        db.execute("VACUUM INTO ?1", [file.to_string_lossy()])
            .unwrap();
        let store = Store::open(&file, 5000).unwrap();
        let copy = Connection::open(folder.join(BACKUP)).unwrap();
        let kept: i64 = copy
            .query_row("SELECT COUNT(*) FROM remotes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 2);
        assert_eq!(store.recording_since, 777);
        assert_eq!(store.remotes(0, 9000, None, 10).unwrap().len(), 2);
        let networks: Vec<u32> = store
            .db
            .prepare("SELECT network FROM detail ORDER BY app")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        let rules = store.rules().unwrap();
        let of = |app| {
            rules[&RuleKey {
                target: Target::app(app),
                schedule: None,
            }]
        };
        assert_eq!(
            (of(1).down_limit, of(1).access),
            (Some(5000), Access::Unset)
        );
        assert_eq!((of(2).down_limit, of(2).access), (None, Access::Blocked));
        // App 2 used two networks at the time, so there is no telling which.
        assert_eq!(networks, [5, 0]);
        drop((store, copy));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn services_survive_the_round_trip() {
        for protocol in [Protocol::Tcp, Protocol::Udp] {
            for (port, incoming) in [(0, false), (443, false), (65_535, true)] {
                let service = Some(Service {
                    protocol,
                    port,
                    incoming,
                });
                assert_eq!(service_from(service_code(service)), service);
            }
        }
        assert_eq!(service_from(service_code(None)), None);
    }

    #[test]
    fn app_ids_and_rules_are_stable() {
        let mut store = store();
        let first = store
            .save_app("k", r"C:\v1\a.exe", "A", None, false, 5)
            .unwrap();
        let again = store
            .save_app("k", r"C:\v2\a.exe", "A", None, true, 9)
            .unwrap();
        assert_eq!(
            (first.id, 5, r"C:\v2\a.exe"),
            (again.id, again.first_seen, &*again.path)
        );
        // Going without a proxy for a while does not make it something else.
        let later = store.save_app("k", r"C:\v2\a.exe", "A", None, false, 12);
        assert!(again.carrier && later.unwrap().carrier);
        let rule = Rule {
            down_limit: Some(5000),
            ..Default::default()
        };
        let allowed = Rule {
            access: Access::Allowed,
            ..Default::default()
        };
        let always = |target| RuleKey {
            target,
            schedule: None,
        };
        let app = always(Target::app(first.id));
        let here = always(Target {
            network: Some(3),
            ..app.target
        });
        let nights = RuleKey {
            schedule: Some(Schedule {
                days: 3,
                from: 1320,
                to: 360,
            }),
            ..app
        };
        let group = always(Target {
            subject: Subject::Group(first.id),
            network: None,
        });
        let everything = always(Target::EVERYTHING);
        store.save_rule(app, rule, None).unwrap();
        for key in [here, nights, group] {
            store.save_rule(key, allowed, None).unwrap();
        }
        store.save_rule(everything, rule, None).unwrap();
        let expected = [
            (app, rule),
            (here, allowed),
            (nights, allowed),
            (group, allowed),
            (everything, rule),
        ];
        assert_eq!(store.rules().unwrap(), expected.into());
        // Moving a rule leaves nothing behind.
        store.save_rule(here, rule, Some(nights)).unwrap();
        let rules = store.rules().unwrap();
        assert_eq!((rules.len(), rules[&here]), (4, rule));
        for key in [app, here, group, everything] {
            store.save_rule(key, Rule::default(), None).unwrap();
        }
        assert!(store.rules().unwrap().is_empty());
    }

    #[test]
    fn what_the_person_says_about_a_carrier_comes_first() {
        let store = store();
        let save = |key, found| {
            store
                .save_app(key, r"C:\a.exe", "A", None, found, 5)
                .unwrap()
        };
        let (plain, proxy) = (save("plain", false), save("proxy", true));
        let known = |id| {
            let apps = store.apps().unwrap();
            let app = apps.into_iter().map(|(_, app)| app).find(|a| a.id == id);
            app.map(|a| (a.carrier, a.carrier_choice)).unwrap()
        };
        let choose = |id, choice| store.save_carrier_choice(id, choice, false).unwrap();
        assert_eq!(known(plain.id), (false, None));
        assert!(choose(plain.id, Some(true)) && !choose(proxy.id, Some(false)));
        assert_eq!(known(plain.id), (true, Some(true)));
        // Seeing it again changes neither.
        assert!(save("plain", false).carrier && !save("proxy", true).carrier);
        assert_eq!(known(proxy.id), (false, Some(false)));
        // And without a choice, what was found out counts again.
        assert!(!choose(plain.id, None) && choose(proxy.id, None));
        assert_eq!(known(plain.id), (false, None));
        assert!(store.save_carrier_choice(plain.id, None, true).unwrap());
        assert!(store.save_carrier_choice(999, None, true).is_err());
    }

    #[test]
    fn groups_take_their_rules_with_them() {
        let mut store = store();
        let games = store.save_group(None, "Games", &[3, 1, 3]).unwrap();
        let work = store.save_group(None, "browsers", &[]).unwrap();
        assert_eq!(store.save_group(Some(games), "Play", &[2]).unwrap(), games);
        let found = store.groups().unwrap();
        let found: Vec<_> = found
            .iter()
            .map(|g| (g.id, &*g.name, &*g.members))
            .collect();
        assert_eq!(
            found,
            [(work, "browsers", &[][..]), (games, "Play", &[2][..])]
        );
        for group in [games, work] {
            let subject = Subject::Group(group);
            let target = Target {
                subject,
                network: None,
            };
            let key = RuleKey {
                target,
                schedule: None,
            };
            let rule = Rule {
                access: Access::Blocked,
                ..Default::default()
            };
            store.save_rule(key, rule, None).unwrap();
        }
        store.remove_group(games).unwrap();
        assert_eq!(store.groups().unwrap().len(), 1);
        assert_eq!(store.rules().unwrap().len(), 1);
    }

    #[test]
    fn version_3_rules_are_carried_over() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db.execute_batch(DETAIL_TABLE).unwrap();
        db.execute_batch(LIMIT_TABLES).unwrap();
        db.execute_batch(
            "CREATE TABLE rules (
                 app INTEGER NOT NULL, network INTEGER NOT NULL, down INTEGER, up INTEGER,
                 access INTEGER NOT NULL, PRIMARY KEY (app, network)) WITHOUT ROWID;
             INSERT INTO rules VALUES (0, 0, 9000, NULL, 0), (4, 2, NULL, NULL, 2);
             INSERT INTO blocks VALUES (x'', 0, 0, 25, 'mail', 5);
             UPDATE meta SET value = 1 WHERE key = 'vpn_only';
             INSERT INTO meta VALUES ('recording_since', 777);
             PRAGMA user_version = 3;",
        )
        .unwrap();
        db.set_prepared_statement_cache_capacity(16);
        let store = Store::prepare(db, 5000).unwrap();
        let rules = store.rules().unwrap();
        let of = |subject, network| {
            let target = Target { subject, network };
            rules[&RuleKey {
                target,
                schedule: None,
            }]
        };
        assert_eq!(rules.len(), 2);
        assert_eq!(of(Subject::Everything, None).down_limit, Some(9000));
        assert_eq!(of(Subject::App(4), Some(2)).access, Access::Allowed);
        assert_eq!(store.blocks().unwrap().len(), 1);
        assert!(store.vpn_only().unwrap() && store.groups().unwrap().is_empty());
    }

    #[test]
    fn version_4_keeps_its_rules_and_apps() {
        let db = Connection::open_in_memory().unwrap();
        for tables in [SCHEMA, DETAIL_TABLE, LIMIT_TABLES, RULE_TABLES] {
            db.execute_batch(tables).unwrap();
        }
        db.execute_batch(
            r"INSERT INTO apps VALUES (1, 'v', 'C:\v2ray.exe', 'v2ray', NULL, 5, 1),
                                     (2, 'g', 'C:\game.exe', 'Game', NULL, 6, 0);
             INSERT INTO rules VALUES (2, 0, 0, 3, 60, 120, 9000, NULL, 0);
             INSERT INTO meta VALUES ('recording_since', 777);
             PRAGMA user_version = 4;",
        )
        .unwrap();
        db.set_prepared_statement_cache_capacity(16);
        let store = Store::prepare(db, 5000).unwrap();
        let apps = store.apps().unwrap();
        let apps: Vec<_> = apps
            .iter()
            .map(|(key, a)| (&key[..], a.id, a.carrier, a.carrier_choice))
            .collect();
        assert_eq!(apps, [("v", 1, true, None), ("g", 2, false, None)]);
        let rules = store.rules().unwrap();
        let (key, rule) = rules.iter().next().unwrap();
        assert_eq!((rules.len(), key.target), (1, Target::app(2)));
        assert_eq!(key.schedule.map(|s| (s.days, s.from)), Some((3, 60)));
        assert_eq!(rule.down_limit, Some(9000));
        assert_eq!(store.recording_since, 777);
        let version: i64 = store
            .db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn blocks_and_allowances_survive_the_round_trip() {
        let store = store();
        let ip = Some("93.184.0.0".parse().unwrap());
        let range = Destination {
            ip,
            prefix: 16,
            protocol: Some(Protocol::Udp),
            port: None,
        };
        let port = Destination {
            ip: None,
            prefix: 0,
            protocol: None,
            port: Some(25),
        };
        for (added, destination) in [(1, range), (2, port), (3, range)] {
            let label = format!("block {added}");
            store
                .save_block(&Block {
                    destination,
                    label,
                    added,
                })
                .unwrap();
        }
        let found = store.blocks().unwrap();
        // Adding one again only changes its label.
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].destination, &*found[0].label, found[0].added),
            (range, "block 3", 1)
        );
        assert_eq!(found[1].destination, port);
        store.remove_block(&range).unwrap();
        assert_eq!(store.blocks().unwrap().len(), 1);

        let slow = OnceUsed::Slow {
            down_limit: Some(5000),
            up_limit: None,
        };
        let make = |period, once_used, counted| Allowance {
            bytes: 50 << 30,
            counted,
            period,
            once_used,
            already_used: 7,
        };
        let some = make(Period::Month { day: 31 }, slow, Counted::Download);
        let all = make(Period::Week { starts: 6 }, OnceUsed::Block, Counted::Total);
        store.save_allowance(Some(4), Some(&some), 900).unwrap();
        store.save_allowance(None, Some(&all), 1800).unwrap();
        assert_eq!(
            store.allowances().unwrap(),
            [(None, all, 1800), (Some(4), some, 900)]
        );
        store.save_allowance(None, None, 0).unwrap();
        assert_eq!(store.allowances().unwrap().len(), 1);
        store.save_vpn_only(true).unwrap();
        assert!(store.vpn_only().unwrap());
    }

    #[test]
    fn only_whole_programs_can_be_blocked() {
        assert!(can_block(r"C:\a.exe", None));
        assert!(!can_block("System", None));
        assert!(!can_block(r"C:\Windows\System32\svchost.exe", None));
        assert!(!can_block(
            r"C:\Windows\System32\svchost.exe",
            Some("wuauserv")
        ));
    }

    #[test]
    fn buckets_fit_half_hour_time_zones() {
        // Midnight at UTC+05:30 is 18:30 UTC.
        assert_eq!(bucket_of(18 * 3600 + 30 * 60), 18 * 3600 + 30 * 60);
        assert_eq!(bucket_of(901), 900);
    }
}
