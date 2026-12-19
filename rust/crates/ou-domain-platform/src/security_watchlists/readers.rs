//! What reads each of a project's watchlists, decided with queries (Node's
//! `SecurityWatchlistReadersQuery`, `SecurityWatchlistReaderMatch` and
//! `Types/SecurityEvent/SecurityWatchlistReaders.ts`, #12433).
//!
//! The Watchlists list (Read By) and a list's page (About This List) say which detection rules,
//! Security Events monitors and hunts read each list. Only the records that may read a list are
//! read - a rule whose YAML writes `|expand`, a monitor whose steps hold a filter's `"watchlist"`,
//! a hunt whose search holds a `%`: a candidate, never a reader - by name, a page at a time, under
//! the reader's own permissions, and matched as the pages matched them. Only each reader's kind,
//! id and name leave the server.
//!
//! As on the pages, the rules are the lists' own business: someone who may not read them is
//! refused, and the pages say the readers are not known. Monitors and hunts they may not read -
//! their role, or their plan - are left out.

use crate::security_data_hooks::common::{id_of, select, table, text_of};
use crate::security_data_hooks::security_watchlist::monitor_watchlist_names;
use crate::security_hunts::search::get_watchlist_names;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_security::sigma::watchlists::{name_key, yaml_references};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// The most candidates read at once (`WATCHLIST_READERS_PAGE_SIZE`).
pub const READERS_PAGE_SIZE: u32 = 500;

/// What a rule's YAML writes when it may read a list (`WATCHLIST_READING_RULE_TEXT`).
const RULE_TEXT: &str = "|expand";
/// What a monitor's stored steps hold when they may (`WATCHLIST_READING_MONITOR_TEXT`).
const MONITOR_TEXT: &str = "\"watchlist\"";
/// What a hunt's search holds when it may (`WATCHLIST_READING_HUNT_TEXT`).
const HUNT_TEXT: &str = "%";
/// The monitors that read lists (`MonitorType.SecurityEvents`).
const SECURITY_EVENTS_MONITOR: &str = "Security Events";

/// What reads a list (`WatchlistReaderKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderKind {
    /// A detection rule.
    DetectionRule,
    /// A Security Events monitor.
    Monitor,
    /// A hunt.
    Hunt,
}

impl ReaderKind {
    /// As the answer names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DetectionRule => "Detection Rule",
            Self::Monitor => "Monitor",
            Self::Hunt => "Hunt",
        }
    }
}

/// One reader of a list (`WatchlistReader`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reader {
    /// What it is.
    pub kind: ReaderKind,
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// What reads each list, by the key of its name, each list in the order it was first named and
/// its readers in the order they were found (`SecurityWatchlistReadersByKey`, a `Map`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadersByKey {
    keys: Vec<String>,
    readers: HashMap<String, Vec<Reader>>,
}

impl ReadersByKey {
    /// `addSecurityWatchlistReader`: a reader, added under the key of the list it names.
    pub fn add(&mut self, name: &str, reader: Reader) {
        let key = name_key(name);
        match self.readers.get_mut(&key) {
            Some(readers) => readers.push(reader),
            None => {
                self.keys.push(key.clone());
                self.readers.insert(key, vec![reader]);
            }
        }
    }

    /// Each list's key and its readers, in order.
    pub fn lists(&self) -> impl Iterator<Item = (&str, &[Reader])> {
        self.keys.iter().map(|key| {
            (
                key.as_str(),
                self.readers.get(key).map_or(&[][..], Vec::as_slice),
            )
        })
    }

    /// `toSecurityWatchlistReadersAnswerJSON`: `{ lists: [{ key, readers: [{ kind, id, name }] }] }`.
    pub fn to_json(&self) -> Value {
        let lists: Vec<Value> = self
            .lists()
            .map(|(key, readers)| {
                json!({
                    "key": key,
                    "readers": readers
                        .iter()
                        .map(|reader| json!({
                            "kind": reader.kind.as_str(),
                            "id": reader.id,
                            "name": reader.name,
                        }))
                        .collect::<Vec<Value>>(),
                })
            })
            .collect();
        json!({ "lists": lists })
    }

    /// Each reader of `other`, after this one's.
    fn extend(&mut self, other: Self) {
        for (key, readers) in other.lists() {
            for reader in readers {
                self.add(key, reader.clone());
            }
        }
    }
}

fn reader_of(kind: ReaderKind, row: &PgRow) -> Reader {
    Reader {
        kind,
        id: id_of(row, "_id").unwrap_or_default(),
        name: text_of(row, "name").unwrap_or_default().to_string(),
    }
}

/// `addRuleReaders`: the rules that read each list (`getRulesReadingWatchlists`).
fn add_rule_readers(readers: &mut ReadersByKey, rules: &[PgRow]) {
    for rule in rules {
        for (key, _) in yaml_references(text_of(rule, "sigmaRuleYaml").unwrap_or_default()) {
            readers.add(&key, reader_of(ReaderKind::DetectionRule, rule));
        }
    }
}

/// `addMonitorReaders`: the monitors that read each list (`getMonitorWatchlistNames`).
fn add_monitor_readers(readers: &mut ReadersByKey, monitors: &[PgRow]) {
    for monitor in monitors {
        for name in monitor_watchlist_names(monitor.get("monitorSteps")) {
            readers.add(&name, reader_of(ReaderKind::Monitor, monitor));
        }
    }
}

/// `addHuntReaders`: the hunts that read each list (`getSecurityHuntWatchlistNames`).
fn add_hunt_readers(readers: &mut ReadersByKey, hunts: &[PgRow]) {
    for hunt in hunts {
        for name in get_watchlist_names(text_of(hunt, "searchQuery")) {
            readers.add(&name, reader_of(ReaderKind::Hunt, hunt));
        }
    }
}

/// The candidates of one kind: a project's records whose `column` holds `text`, by name, read as
/// `props` a page at a time.
struct Candidates<'a> {
    table: &'static str,
    column: &'static str,
    text: &'static str,
    extra: Option<(&'static str, &'static str)>,
    add: fn(&mut ReadersByKey, &[PgRow]),
    service: &'a PgService,
    project_id: &'a str,
    props: &'a InteractionProps,
}

impl Candidates<'_> {
    /// `forEachPage`: every page of the read, each matched as it is read.
    async fn read(&self) -> Result<ReadersByKey, DbError> {
        let mut found = ReadersByKey::default();
        let mut query = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id)),
            (
                self.column.to_string(),
                json!({ "_type": "Search", "value": self.text }),
            ),
        ]);
        if let Some((column, value)) = self.extra {
            query.insert(column.to_string(), json!(value));
        }
        // By name, as the pages read them; the id, which every order ends with, keeps pages from
        // overlapping.
        let by_name = Map::from_iter([("name".to_string(), json!("ASC"))]);
        let columns = select(&["_id", "name", self.column]);
        let mut skip = 0_u64;
        loop {
            let page = self
                .service
                .find_by(
                    table(self.table)?,
                    query.clone(),
                    Some(&columns),
                    Some(&by_name),
                    skip,
                    READERS_PAGE_SIZE,
                    self.props,
                    false,
                )
                .await?
                .rows;
            (self.add)(&mut found, &page);
            if page.len() < READERS_PAGE_SIZE as usize {
                return Ok(found);
            }
            skip += u64::from(READERS_PAGE_SIZE);
        }
    }
}

/// `unlessRefused`: what a read found, or `None` when the reader may not read those records -
/// their role does not let them, or their plan. Anything else is the answer's.
fn unless_refused(read: Result<ReadersByKey, DbError>) -> Result<Option<ReadersByKey>, DbError> {
    match read {
        Ok(found) => Ok(Some(found)),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// `findReaders`: what reads each of `project_id`'s lists, as `props` may read it - a list's
/// readers are its rules, then its monitors, then its hunts.
///
/// # Errors
///
/// A reader who may not read the project's detection rules, or what the database said.
pub async fn find_readers(
    service: &PgService,
    project_id: &str,
    props: &InteractionProps,
) -> Result<ReadersByKey, DbError> {
    let candidates = |table: &'static str,
                      column: &'static str,
                      text: &'static str,
                      extra: Option<(&'static str, &'static str)>,
                      add: fn(&mut ReadersByKey, &[PgRow])| Candidates {
        table,
        column,
        text,
        extra,
        add,
        service,
        project_id,
        props,
    };
    let mut readers = candidates(
        "DetectionRule",
        "sigmaRuleYaml",
        RULE_TEXT,
        None,
        add_rule_readers,
    )
    .read()
    .await?;
    let monitors = unless_refused(
        candidates(
            "Monitor",
            "monitorSteps",
            MONITOR_TEXT,
            Some(("monitorType", SECURITY_EVENTS_MONITOR)),
            add_monitor_readers,
        )
        .read()
        .await,
    )?;
    let hunts = unless_refused(
        candidates(
            "SecurityHunt",
            "searchQuery",
            HUNT_TEXT,
            None,
            add_hunt_readers,
        )
        .read()
        .await,
    )?;
    for found in [monitors, hunts].into_iter().flatten() {
        readers.extend(found);
    }
    Ok(readers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(kind: ReaderKind, id: &str) -> Reader {
        Reader {
            kind,
            id: id.to_string(),
            name: format!("{id} name"),
        }
    }

    #[test]
    fn lists_keep_the_order_they_were_first_named_in() {
        let mut readers = ReadersByKey::default();
        readers.add("VIP_Users", reader(ReaderKind::DetectionRule, "r1"));
        readers.add("bad_ips", reader(ReaderKind::DetectionRule, "r1"));
        let mut later = ReadersByKey::default();
        later.add(" vip_users ", reader(ReaderKind::Monitor, "m1"));
        later.add("hosts", reader(ReaderKind::Hunt, "h1"));
        readers.extend(later);
        assert_eq!(
            readers.to_json(),
            json!({ "lists": [
                { "key": "vip_users", "readers": [
                    { "kind": "Detection Rule", "id": "r1", "name": "r1 name" },
                    { "kind": "Monitor", "id": "m1", "name": "m1 name" },
                ] },
                { "key": "bad_ips", "readers": [
                    { "kind": "Detection Rule", "id": "r1", "name": "r1 name" },
                ] },
                { "key": "hosts", "readers": [
                    { "kind": "Hunt", "id": "h1", "name": "h1 name" },
                ] },
            ] })
        );
    }

    #[test]
    fn a_refused_read_leaves_its_kind_out() {
        assert_eq!(
            unless_refused(Err(DbError::NotAuthorized("no".to_string()))),
            Ok(None)
        );
        assert_eq!(
            unless_refused(Err(DbError::PaymentRequired("plan".to_string()))),
            Ok(None)
        );
        assert!(unless_refused(Err(DbError::Database("down".to_string()))).is_err());
    }
}
