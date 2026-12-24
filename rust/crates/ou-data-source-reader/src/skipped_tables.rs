//! The tables a database keeps refusing, skipped until their next try (Node's
//! `SkippedTables.ts` and `SkippedTableMemory.ts`, at `9d77202ce4e`): a Dataverse table the app
//! may not read, or one Dataverse cannot count or describe. Kept on the store, and read strictly:
//! what wrote it may have been a probe.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_config::js;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};

/// The most tables a store remembers.
pub const MAX_SKIPPED_TABLES: usize = 200;
/// The most of the database's answer a skipped table keeps.
pub const MAX_SKIPPED_TABLE_REASON_LENGTH: usize = 300;
/// The longest table name kept.
pub const MAX_SKIPPED_TABLE_NAME_LENGTH: usize = 240;
/// The wait after a table's first refusal; it doubles with each refusal in a row.
pub const SKIPPED_TABLE_FIRST_WAIT_IN_MINUTES: i64 = 60;
/// The longest wait: a table is asked again at least once a day.
pub const SKIPPED_TABLE_LONGEST_WAIT_IN_MINUTES: i64 = 24 * 60;
/// The longest fingerprint kept.
const MAX_FINGERPRINT_LENGTH: usize = 128;
/// How far ahead a next try may be: a day, and slack for a clock that is ahead.
const LONGEST_NEXT_TRY_IN_MINUTES: i64 = SKIPPED_TABLE_LONGEST_WAIT_IN_MINUTES + 60;

/// What can be skipped of a table (`SkippedTableRead`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SkippedTableRead {
    /// The table's columns (its attribute definitions), read once an hour.
    Columns,
    /// When the table last changed (its newest row's `modifiedon`).
    LastChange,
    /// The table's row count (Dataverse's `RetrieveTotalRecordCount`).
    RowCount,
}

impl SkippedTableRead {
    /// Its stored/wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Columns => "Columns",
            Self::LastChange => "LastChange",
            Self::RowCount => "RowCount",
        }
    }

    /// Reads the stored/wire name.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Columns" => Some(Self::Columns),
            "LastChange" => Some(Self::LastChange),
            "RowCount" => Some(Self::RowCount),
            _ => None,
        }
    }
}

/// One skipped table (`SkippedTable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedTable {
    /// The table, as the database names it: a Dataverse table's logical name.
    pub table: String,
    /// What is not asked of it.
    pub read: SkippedTableRead,
    /// Why: the database's answer, in its own words.
    pub reason: String,
    /// When it was first refused, ISO 8601.
    pub since: String,
    /// How many times in a row it was refused: the wait doubles with each.
    pub refusals: u32,
    /// When it is asked again, ISO 8601.
    pub next_try_at: String,
}

impl SkippedTable {
    /// As JSON for storage on `DataStore.tableHealthSkippedTables`.
    pub fn to_json(&self) -> Value {
        json!({
            "table": self.table,
            "read": self.read.as_str(),
            "reason": self.reason,
            "since": self.since,
            "refusals": self.refusals,
            "nextTryAt": self.next_try_at,
        })
    }
}

/// The skipped tables kept on a store (`SkippedTables`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedTables {
    /// What could change the database's answers, as the collection that wrote this saw it.
    pub fingerprint: String,
    /// The skipped table reads.
    pub tables: Vec<SkippedTable>,
}

impl SkippedTables {
    /// As JSON for storage on `DataStore.tableHealthSkippedTables`.
    pub fn to_json(&self) -> Value {
        json!({
            "fingerprint": self.fingerprint,
            "tables": self.tables.iter().map(SkippedTable::to_json).collect::<Vec<_>>(),
        })
    }
}

/// How long a table refused this many times in a row waits before it is asked again
/// (`getSkippedTableWaitInMinutes`).
pub fn skipped_table_wait_in_minutes(refusals: u32) -> i64 {
    let times = refusals.max(1);
    let shift = (times - 1).min(30);
    let wait = SKIPPED_TABLE_FIRST_WAIT_IN_MINUTES.saturating_mul(1_i64 << shift);
    wait.min(SKIPPED_TABLE_LONGEST_WAIT_IN_MINUTES)
}

/// A fingerprint of what could change a database's answers (`fingerprintOf`).
pub fn fingerprint_of(parts: &[String]) -> String {
    let mut hasher = Sha256::new();
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            hasher.update(b"\n");
        }
        hasher.update(part.as_bytes());
    }
    hex::encode(hasher.finalize())
}

/// A time as `toISOString()` writes it.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `Date.parse(text)`, in milliseconds; none where JavaScript says NaN.
fn date_parse(text: &str) -> Option<i64> {
    let time = ou_sandbox::js::date::parse(text);
    time.is_finite().then_some(time as i64)
}

fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?
        .as_str()
        .filter(|text| text.encode_utf16().count() <= 40)?;
    DateTime::from_timestamp_millis(date_parse(text)?)
}

fn read_refusals(value: Option<&Value>) -> u32 {
    let num = match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    match num {
        Some(v) if v.is_finite() && v >= 1.0 => (v.floor() as u32).min(1_000),
        _ => 1,
    }
}

/// `readSkippedTables`: strictly reads a stored `tableHealthSkippedTables` value; `None` when it
/// holds no valid skipped tables.
pub fn read_skipped_tables(value: Option<&Value>, now: DateTime<Utc>) -> Option<SkippedTables> {
    let item = value?.as_object()?;
    let raw_tables = item.get("tables").and_then(Value::as_array)?;
    let latest = now + Duration::minutes(LONGEST_NEXT_TRY_IN_MINUTES);
    let mut seen: HashSet<(SkippedTableRead, String)> = HashSet::new();
    let mut tables = Vec::new();
    for raw in raw_tables {
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let table = entry.get("table").and_then(Value::as_str).map(js::trim);
        let read = entry
            .get("read")
            .and_then(Value::as_str)
            .and_then(SkippedTableRead::parse);
        let (Some(table), Some(read), Some(since), Some(next_try_at)) = (
            table.filter(|t| !t.is_empty()),
            read,
            read_time(entry.get("since")),
            read_time(entry.get("nextTryAt")),
        ) else {
            continue;
        };
        let table = js::substring(table, MAX_SKIPPED_TABLE_NAME_LENGTH);
        if !seen.insert((read, table.clone())) {
            continue;
        }
        let reason = entry
            .get("reason")
            .and_then(Value::as_str)
            .map(|r| js::substring(r, MAX_SKIPPED_TABLE_REASON_LENGTH))
            .unwrap_or_default();
        tables.push(SkippedTable {
            table,
            read,
            reason,
            since: iso(since),
            refusals: read_refusals(entry.get("refusals")),
            next_try_at: iso(next_try_at.min(latest)),
        });
        if tables.len() >= MAX_SKIPPED_TABLES {
            break;
        }
    }
    if tables.is_empty() {
        return None;
    }
    let fingerprint = item
        .get("fingerprint")
        .and_then(Value::as_str)
        .map(|fp| js::substring(fp, MAX_FINGERPRINT_LENGTH))
        .unwrap_or_default();
    Some(SkippedTables {
        fingerprint,
        tables,
    })
}

/// `readSkippedTables`, as a database's page lists them: the table, what is not read of it, the
/// database's answer and when it is asked again. One table and read is kept once, the first time
/// it is named.
pub fn skipped_tables_for_page(value: Option<&Value>, now: DateTime<Utc>) -> Vec<Value> {
    read_skipped_tables(value, now)
        .map(|skipped| {
            skipped
                .tables
                .into_iter()
                .map(|entry| {
                    json!({
                        "table": entry.table,
                        "read": entry.read.as_str(),
                        "reason": entry.reason,
                        "nextTryAt": entry.next_try_at,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What one collection does with the tables a database keeps refusing (`SkippedTableMemory`).
#[derive(Debug, Clone)]
pub struct SkippedTableMemory {
    /// Whether the remembered tables were started over: the table list or the app changed.
    pub is_started_over: bool,
    now: DateTime<Utc>,
    fingerprint: String,
    entries: BTreeMap<(String, SkippedTableRead), SkippedTable>,
}

impl SkippedTableMemory {
    /// Builds memory from the previous collection's skipped tables and the current fingerprint.
    pub fn new(
        previous: Option<&SkippedTables>,
        fingerprint: Option<String>,
        now: DateTime<Utc>,
    ) -> Self {
        let keeps = match (previous, fingerprint.as_deref()) {
            (Some(_), None) => true,
            (Some(prev), Some(fp)) => prev.fingerprint == fp,
            (None, _) => false,
        };
        let resolved_fp = fingerprint
            .or_else(|| previous.map(|p| p.fingerprint.clone()))
            .unwrap_or_default();
        let mut entries = BTreeMap::new();
        if let Some(prev) = previous.filter(|_| keeps) {
            for table in &prev.tables {
                entries.insert((table.table.clone(), table.read), table.clone());
            }
        }
        Self {
            is_started_over: previous.is_some() && !keeps,
            now,
            fingerprint: resolved_fp,
            entries,
        }
    }

    /// Whether the table's read was refused before, whether or not its next try has come.
    pub fn is_remembered(&self, table: &str, read: SkippedTableRead) -> bool {
        self.entries.contains_key(&(table.to_string(), read))
    }

    /// Whether the collection skips the table's read: refused before, and its next try has not come.
    pub fn is_waiting(&self, table: &str, read: SkippedTableRead) -> bool {
        let Some(entry) = self.entries.get(&(table.to_string(), read)) else {
            return false;
        };
        date_parse(&entry.next_try_at).is_some_and(|ms| ms > self.now.timestamp_millis())
    }

    /// Whether the collection asks the table's read on its own: refused before, and its next try has come.
    pub fn is_due(&self, table: &str, read: SkippedTableRead) -> bool {
        self.is_remembered(table, read) && !self.is_waiting(table, read)
    }

    /// The table's read was refused again, or for the first time: wait doubles with each refusal.
    pub fn refused(&mut self, table: &str, read: SkippedTableRead, reason: &str) {
        let key = (table.to_string(), read);
        let previous = self.entries.get(&key);
        let refusals = previous.map_or(1, |p| p.refusals.saturating_add(1));
        let since = previous.map_or_else(|| iso(self.now), |p| p.since.clone());
        let wait_minutes = skipped_table_wait_in_minutes(refusals);
        let next_try_at = iso(self.now + Duration::minutes(wait_minutes));
        self.entries.insert(
            key,
            SkippedTable {
                table: table.to_string(),
                read,
                reason: js::substring(reason, MAX_SKIPPED_TABLE_REASON_LENGTH),
                since,
                refusals,
                next_try_at,
            },
        );
    }

    /// The table's read answered: it is asked as every other table is.
    pub fn answered(&mut self, table: &str, read: SkippedTableRead) {
        self.entries.remove(&(table.to_string(), read));
    }

    /// Forgets the read of every table not in `tables`.
    pub fn keep_only(&mut self, read: SkippedTableRead, tables: &[String]) {
        let kept: HashSet<&str> = tables.iter().map(String::as_str).collect();
        self.entries
            .retain(|(table, entry_read), _| *entry_read != read || kept.contains(table.as_str()));
    }

    /// The tables whose read the collection skips this time, in table order.
    pub fn waiting(&self, read: Option<SkippedTableRead>) -> Vec<SkippedTable> {
        self.entries
            .values()
            .filter(|entry| {
                read.is_none_or(|r| entry.read == r) && self.is_waiting(&entry.table, entry.read)
            })
            .cloned()
            .collect()
    }

    /// What the store keeps after this collection; `None` when no table is skipped.
    pub fn to_skipped_tables(&self) -> Option<SkippedTables> {
        let tables: Vec<SkippedTable> = self
            .entries
            .values()
            .take(MAX_SKIPPED_TABLES)
            .cloned()
            .collect();
        (!tables.is_empty()).then(|| SkippedTables {
            fingerprint: self.fingerprint.clone(),
            tables,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_skipped_table_is_read_strictly_and_once() {
        let now = at("2026-12-17T10:00:00Z");
        let value = json!({
            "fingerprint": "f",
            "tables": [
                { "table": " account ", "read": "RowCount", "reason": "No permission",
                  "since": "2026-12-17T09:00:00.000Z", "refusals": 1,
                  "nextTryAt": "2026-12-17T10:30:00.000Z" },
                { "table": "account", "read": "RowCount", "reason": "Again",
                  "since": "2026-12-17T09:00:00.000Z", "nextTryAt": "2026-12-17T10:30:00.000Z" },
                { "table": "contact", "read": "Columns",
                  "since": "2026-12-17T09:00:00.000Z", "nextTryAt": "2027-12-17T10:30:00.000Z" },
                { "table": "lead", "read": "Everything",
                  "since": "2026-12-17T09:00:00.000Z", "nextTryAt": "2026-12-17T10:30:00.000Z" },
                { "table": "lead", "read": "Columns", "since": "yesterday",
                  "nextTryAt": "2026-12-17T10:30:00.000Z" },
                "quote"
            ]
        });
        assert_eq!(
            skipped_tables_for_page(Some(&value), now),
            vec![
                json!({ "table": "account", "read": "RowCount", "reason": "No permission",
                        "nextTryAt": "2026-12-17T10:30:00.000Z" }),
                json!({ "table": "contact", "read": "Columns", "reason": "",
                        "nextTryAt": "2026-12-18T11:00:00.000Z" }),
            ]
        );
        assert!(skipped_tables_for_page(None, now).is_empty());
        assert!(skipped_tables_for_page(Some(&json!([])), now).is_empty());
    }

    #[test]
    fn skipped_table_memory_backs_off_doubles_and_resets_on_fingerprint_change() {
        let t0 = at("2026-12-17T10:00:00Z");
        let fp = fingerprint_of(&["contoso.crm.dynamics.com".to_string()]);
        let mut memory = SkippedTableMemory::new(None, Some(fp.clone()), t0);
        memory.refused("account", SkippedTableRead::RowCount, "403 forbidden");
        assert!(memory.is_waiting("account", SkippedTableRead::RowCount));
        assert!(!memory.is_due("account", SkippedTableRead::RowCount));
        let saved = memory.to_skipped_tables();
        assert_eq!(saved.as_ref().map(|s| s.tables[0].refusals), Some(1));
        assert_eq!(
            saved.as_ref().map(|s| s.tables[0].next_try_at.as_str()),
            Some("2026-12-17T11:00:00.000Z")
        );

        // An hour later it is due; refusing again doubles wait to 2 hours.
        let t1 = at("2026-12-17T11:00:00Z");
        let mut next = SkippedTableMemory::new(saved.as_ref(), Some(fp.clone()), t1);
        assert!(!next.is_started_over);
        assert!(next.is_due("account", SkippedTableRead::RowCount));
        next.refused("account", SkippedTableRead::RowCount, "still 403");
        let saved2 = next.to_skipped_tables();
        assert_eq!(saved2.as_ref().map(|s| s.tables[0].refusals), Some(2));
        assert_eq!(
            saved2.as_ref().map(|s| s.tables[0].next_try_at.as_str()),
            Some("2026-12-17T13:00:00.000Z")
        );

        // A changed fingerprint starts over.
        let changed = SkippedTableMemory::new(saved2.as_ref(), Some("other".to_string()), t1);
        assert!(changed.is_started_over);
        assert!(changed.to_skipped_tables().is_none());

        // Partial list (None fingerprint) preserves entries.
        let partial = SkippedTableMemory::new(saved2.as_ref(), None, t1);
        assert!(!partial.is_started_over);
        assert!(partial.is_remembered("account", SkippedTableRead::RowCount));
    }
}
