//! What a collection keeps of a table: its columns and how two versions of them differ, when it
//! was last read, whether it is as fresh as it usually is, and the metrics written for it
//! (Node's `DataAssetColumn.ts`, `DataAssetKind.ts`, `DataAssetReads.ts`,
//! `DataAssetFreshness.ts`, `DataObservabilityMetric.ts` and `applyRowCountTolerance` of
//! `DataAlertFeedback.ts`, `Common/Types/DataObservability` at `9d77202ce4e`).

use crate::data_observability::metric_rows::MetricDefinition;
use crate::data_observability::own_reads::OwnReads;
use chrono::{DateTime, Duration, Utc};
pub use ou_database_agent::check_types::asset_kind;
use ou_database_agent::js::utf16_prefix;
use ou_database_agent::work::DatabaseAgentColumn;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// One column of a data asset, as its `columns` keep it.
pub type DataAssetColumn = DatabaseAgentColumn;

/// PostgreSQL allows 1,600 columns in a table; nothing real has more.
pub const MAX_COLUMNS_PER_DATA_ASSET: usize = 1600;
/// The longest column name kept.
pub const MAX_COLUMN_NAME_LENGTH: usize = 256;
/// Days without reads after which a table is considered unused (`UNUSED_AFTER_DAYS`).
pub const UNUSED_AFTER_DAYS: i64 = 90;

/// The longest column type kept.
pub const MAX_COLUMN_TYPE_LENGTH: usize = 128;

/// How a column changed between two collections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnChangeKind {
    /// It appeared.
    Added,
    /// It went.
    Removed,
    /// It went while another of its type appeared at its position.
    Renamed,
    /// Its type moved.
    TypeChanged,
    /// Whether it allows empty values moved.
    NullabilityChanged,
}

/// One column's change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnChange {
    /// How it changed.
    pub kind: ColumnChangeKind,
    /// Its name now (for Removed, the name it had).
    pub column: String,
    /// Its position.
    pub position: u64,
    /// The name it had, when renamed.
    pub previous_name: Option<String>,
    /// The type it had.
    pub previous_data_type: Option<String>,
    /// Its type now.
    pub data_type: Option<String>,
    /// Whether it allowed empty values.
    pub previous_is_nullable: Option<bool>,
    /// Whether it allows empty values now.
    pub is_nullable: Option<bool>,
}

impl ColumnChange {
    fn new(kind: ColumnChangeKind, column: &str, position: u64) -> Self {
        Self {
            kind,
            column: column.to_string(),
            position,
            previous_name: None,
            previous_data_type: None,
            data_type: None,
            previous_is_nullable: None,
            is_nullable: None,
        }
    }
}

/// `isBreakingColumnChange`: a column gone, renamed or retyped, or newly allowed to be empty.
pub fn is_breaking_column_change(change: &ColumnChange) -> bool {
    match change.kind {
        ColumnChangeKind::Removed | ColumnChangeKind::Renamed | ColumnChangeKind::TypeChanged => {
            true
        }
        ColumnChangeKind::NullabilityChanged => change.is_nullable == Some(true),
        ColumnChangeKind::Added => false,
    }
}

fn normalize_type(value: &str) -> String {
    ou_database_agent::js::js_trim(value).to_lowercase()
}

/// `readDataAssetColumns`: columns written by anyone, as the shape above, at most
/// [`MAX_COLUMNS_PER_DATA_ASSET`], in position order.
pub fn read_data_asset_columns(value: Option<&Value>) -> Vec<DataAssetColumn> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut columns: Vec<DataAssetColumn> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in items {
        let Some(record) = item.as_object() else {
            continue;
        };
        let Some(name) = record
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        let cut_name = utf16_prefix(name, MAX_COLUMN_NAME_LENGTH).to_string();
        if seen.contains(&cut_name) {
            continue;
        }
        let position = ou_database_agent::js::js_number(record.get("position"));
        let data_type = match record.get("dataType") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => text.clone(),
            Some(other) => other.to_string(),
        };
        seen.insert(cut_name.clone());
        columns.push(DataAssetColumn {
            name: cut_name,
            data_type: utf16_prefix(&normalize_type(&data_type), MAX_COLUMN_TYPE_LENGTH)
                .to_string(),
            is_nullable: record.get("isNullable") != Some(&Value::Bool(false)),
            position: if position.is_finite() && position > 0.0 {
                position.floor() as u64
            } else {
                columns.len() as u64 + 1
            },
        });
        if columns.len() >= MAX_COLUMNS_PER_DATA_ASSET {
            break;
        }
    }
    columns.sort_by_key(|column| column.position);
    columns
}

/// `diffDataAssetColumns`: how `next` differs from `previous`, in position order. A column
/// that goes while exactly one other of the same type appears at its position is renamed.
pub fn diff_data_asset_columns(
    previous: &[DataAssetColumn],
    next: &[DataAssetColumn],
) -> Vec<ColumnChange> {
    let previous_by_name: HashMap<&str, &DataAssetColumn> =
        previous.iter().map(|c| (c.name.as_str(), c)).collect();
    let next_by_name: HashMap<&str, &DataAssetColumn> =
        next.iter().map(|c| (c.name.as_str(), c)).collect();
    let removed: Vec<&DataAssetColumn> = previous
        .iter()
        .filter(|c| !next_by_name.contains_key(c.name.as_str()))
        .collect();
    let added: Vec<&DataAssetColumn> = next
        .iter()
        .filter(|c| !previous_by_name.contains_key(c.name.as_str()))
        .collect();
    let mut changes = Vec::new();
    let mut renamed_from: HashSet<&str> = HashSet::new();
    let mut renamed_to: HashSet<&str> = HashSet::new();
    for gone in &removed {
        let candidates: Vec<&&DataAssetColumn> = added
            .iter()
            .filter(|c| {
                !renamed_to.contains(c.name.as_str())
                    && c.position == gone.position
                    && normalize_type(&c.data_type) == normalize_type(&gone.data_type)
            })
            .collect();
        if candidates.len() != 1 {
            continue;
        }
        let renamed = candidates[0];
        renamed_from.insert(gone.name.as_str());
        renamed_to.insert(renamed.name.as_str());
        let mut change =
            ColumnChange::new(ColumnChangeKind::Renamed, &renamed.name, renamed.position);
        change.previous_name = Some(gone.name.clone());
        change.data_type = Some(renamed.data_type.clone());
        changes.push(change);
    }
    for gone in &removed {
        if renamed_from.contains(gone.name.as_str()) {
            continue;
        }
        let mut change = ColumnChange::new(ColumnChangeKind::Removed, &gone.name, gone.position);
        change.previous_data_type = Some(gone.data_type.clone());
        changes.push(change);
    }
    for column in &added {
        if renamed_to.contains(column.name.as_str()) {
            continue;
        }
        let mut change = ColumnChange::new(ColumnChangeKind::Added, &column.name, column.position);
        change.data_type = Some(column.data_type.clone());
        change.is_nullable = Some(column.is_nullable);
        changes.push(change);
    }
    for column in next {
        let Some(before) = previous_by_name.get(column.name.as_str()) else {
            continue;
        };
        if normalize_type(&before.data_type) != normalize_type(&column.data_type) {
            let mut change =
                ColumnChange::new(ColumnChangeKind::TypeChanged, &column.name, column.position);
            change.previous_data_type = Some(before.data_type.clone());
            change.data_type = Some(column.data_type.clone());
            changes.push(change);
        }
        if before.is_nullable != column.is_nullable {
            let mut change = ColumnChange::new(
                ColumnChangeKind::NullabilityChanged,
                &column.name,
                column.position,
            );
            change.previous_is_nullable = Some(before.is_nullable);
            change.is_nullable = Some(column.is_nullable);
            changes.push(change);
        }
    }
    // A stable sort, as `Array.prototype.sort` is.
    changes.sort_by_key(|change| change.position);
    changes
}

/// `isBilledAsWatchedTable`: a view holds no rows and is free; everything else holds data.
pub fn is_billed_as_watched_table(kind: &str) -> bool {
    kind != asset_kind::VIEW
}

/// `doesDataAssetKindHoldRows`: whether its row count and size mean something.
pub fn does_kind_hold_rows(kind: &str) -> bool {
    kind != asset_kind::VIEW && kind != asset_kind::FOREIGN_TABLE
}

/// How precisely a read's time is kept: a busy table's row is written at most this often.
pub const READ_TIME_PRECISION_IN_SECONDS: i64 = 60 * 60;

/// When a table was last read, and since when it has had none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadState {
    /// The read counter as of the last read kept.
    pub read_count: Option<u64>,
    /// The last read seen, to the hour.
    pub last_read_at: Option<DateTime<Utc>>,
    /// From when the table is known to have had no read.
    pub unread_since: Option<DateTime<Utc>>,
}

fn later(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (a, b) {
        (None, b) => b,
        (a, None) => a,
        (Some(a), Some(b)) => Some(if a > b { a } else { b }),
    }
}

/// `noteObservedRead`: a read at `read_at` - seen by a collection, or in a service's database
/// span - kept when it is newer than the last one by the precision. Whether it was kept.
pub fn note_observed_read(state: ReadState, read_at: DateTime<Utc>) -> (ReadState, bool) {
    if let Some(last) = state.last_read_at {
        if (read_at - last).num_milliseconds() < READ_TIME_PRECISION_IN_SECONDS * 1000 {
            return (state, false);
        }
    }
    let last_read_at = later(state.last_read_at, Some(read_at));
    (
        ReadState {
            last_read_at,
            unread_since: last_read_at,
            ..state
        },
        true,
    )
}

/// `trackDataAssetReads`: what a collection's read counter, or the engine's last read, says of
/// a table's reads; whether its row must be written to keep it. A read of OneUptime's `own` is
/// none.
pub fn track_data_asset_reads(
    previous: Option<ReadState>,
    read_count: Option<u64>,
    seconds_since_read: Option<u64>,
    seconds_since_stats_reset: Option<u64>,
    own: &OwnReads,
    collected_at: DateTime<Utc>,
) -> (ReadState, bool) {
    let previous = previous.unwrap_or_default();
    let epoch = seconds_since_stats_reset.map(|s| collected_at - seconds(s));
    let mut state = previous;
    if let Some(since) = seconds_since_read {
        // The engine's own time of the last read: no counter to keep.
        let read_at = collected_at - seconds(since);
        if own.include(read_at) {
            // Nobody has read it since. Who did before is not known.
            state.unread_since = state.unread_since.or(Some(read_at));
        } else {
            state = note_observed_read(state, read_at).0;
        }
    } else if let Some(count) = read_count {
        let is_first_count = previous.read_count.is_none();
        let was_reset = previous.read_count.is_some_and(|known| count < known);
        let has_moved = !was_reset && previous.read_count.is_some_and(|known| count > known);
        if has_moved && own.moved_a_counter(collected_at) {
            // Somebody else's next read moves it again.
            state.read_count = Some(count);
        } else if has_moved {
            // Read between the two collections; within the hour of the last read kept, the
            // counter waits with it.
            let (read, kept) = note_observed_read(state, collected_at);
            if kept {
                state = ReadState {
                    read_count: Some(count),
                    ..read
                };
            }
        } else if is_first_count || was_reset {
            state.read_count = Some(count);
            if count == 0 {
                // Not read since the counters started.
                state.unread_since = later(
                    state.last_read_at,
                    if was_reset {
                        Some(epoch.unwrap_or(collected_at))
                    } else {
                        epoch
                    },
                );
            } else if was_reset {
                // Read since the counters were reset: lately.
                state = ReadState {
                    read_count: Some(count),
                    ..note_observed_read(state, collected_at).0
                };
            } else {
                // Read since the counters started, when is not known.
                state.unread_since = later(state.unread_since, Some(collected_at));
            }
        }
    }
    let is_changed = state.read_count != previous.read_count
        || state.last_read_at != previous.last_read_at
        || state.unread_since != previous.unread_since;
    (state, is_changed)
}

fn seconds(value: u64) -> Duration {
    Duration::seconds(i64::try_from(value).unwrap_or(i64::MAX / 1000))
}

/// The least slack past the usual interval before a table is called late.
pub const MIN_LATENESS_SLACK_IN_SECONDS: i64 = 15 * 60;

/// `getDataAssetLateAt`: twice its usual interval after its last change, and at least fifteen
/// minutes past it; none for a view or a table whose rhythm is not known yet.
pub fn data_asset_late_at(
    kind: &str,
    last_changed_at: Option<DateTime<Utc>>,
    update_interval_in_seconds: Option<i64>,
) -> Option<DateTime<Utc>> {
    if !kind.is_empty() && !does_kind_hold_rows(kind) {
        return None;
    }
    let changed_at = last_changed_at?;
    let interval = update_interval_in_seconds.filter(|i| *i > 0)?;
    let allowed = (interval * 2).max(interval + MIN_LATENESS_SLACK_IN_SECONDS);
    Some(changed_at + Duration::seconds(allowed))
}

/// Whether a table is as fresh as it usually is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// On time.
    Fresh,
    /// Past its usual time.
    Late,
    /// Its rhythm is not known yet.
    Unknown,
    /// Its database is not watched, or has not read it since it is watched again: nobody knows
    /// when it changed last.
    NotWatched,
    /// A view: its freshness is its sources'.
    NotApplicable,
}

impl Freshness {
    /// The word of the API and of the pages for it (`DataAssetFreshness`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "Fresh",
            Self::Late => "Late",
            Self::Unknown => "Unknown",
            Self::NotWatched => "Not Watched",
            Self::NotApplicable => "Not Applicable",
        }
    }
}

/// `getDataAssetFreshness`: how late a table is, in whole seconds. Only a table that its database
/// has read since it is watched is judged (`stop_judging_tables` forgets the last read).
pub fn data_asset_freshness(
    kind: &str,
    last_collected_at: Option<DateTime<Utc>>,
    last_changed_at: Option<DateTime<Utc>>,
    update_interval_in_seconds: Option<i64>,
    now: DateTime<Utc>,
) -> (Freshness, i64) {
    if !kind.is_empty() && !does_kind_hold_rows(kind) {
        return (Freshness::NotApplicable, 0);
    }
    if last_collected_at.is_none() {
        return (Freshness::NotWatched, 0);
    }
    let Some(late_at) = data_asset_late_at(kind, last_changed_at, update_interval_in_seconds)
    else {
        return (Freshness::Unknown, 0);
    };
    let overdue = (now - late_at).num_milliseconds().div_euclid(1000).max(0);
    (
        if overdue > 0 {
            Freshness::Late
        } else {
            Freshness::Fresh
        },
        overdue,
    )
}

/// `getDataTableKey`: `schema.table`, or the table alone where the engine has no schema.
pub fn data_table_key(schema: &str, name: &str) -> String {
    if schema.is_empty() {
        name.to_string()
    } else {
        format!("{schema}.{name}")
    }
}

/// The metrics automatic table health writes, one row per table per collection.
pub mod metric {
    /// How many rows the table holds.
    pub const ROW_COUNT: &str = "oneuptime.data.table.row_count";
    /// How much space the table takes.
    pub const SIZE: &str = "oneuptime.data.table.size";
    /// How long since the table last changed.
    pub const SECONDS_SINCE_CHANGE: &str = "oneuptime.data.table.seconds_since_change";
    /// How many columns changed.
    pub const SCHEMA_CHANGES: &str = "oneuptime.data.table.schema_changes";
    /// How many of them can break what reads the table.
    pub const BREAKING_SCHEMA_CHANGES: &str = "oneuptime.data.table.breaking_schema_changes";
    /// How far past its usual time the table is.
    pub const OVERDUE_SECONDS: &str = "oneuptime.data.table.overdue_seconds";
    /// How much the row count moved since the collection before, in percent.
    pub const ROW_COUNT_CHANGE_PERCENT: &str = "oneuptime.data.table.row_count_change_percent";
}

/// The attributes every row carries.
pub mod attribute {
    /// The store's id.
    pub const DATA_STORE_ID: &str = "oneuptime.data.store.id";
    /// The store's name.
    pub const DATA_STORE_NAME: &str = "oneuptime.data.store.name";
    /// The store's kind.
    pub const DATA_STORE_KIND: &str = "oneuptime.data.store.kind";
    /// The table's id.
    pub const TABLE_ID: &str = "oneuptime.data.table.id";
    /// The table's schema.
    pub const TABLE_SCHEMA: &str = "oneuptime.data.table.schema";
    /// The table's name.
    pub const TABLE_NAME: &str = "oneuptime.data.table.name";
    /// `schema.table`: what a Data monitor groups by.
    pub const TABLE_KEY: &str = "oneuptime.data.table.key";
}

/// `DATA_OBSERVABILITY_METRICS`: the table metrics, as the project's metric catalog lists them.
pub const DATA_OBSERVABILITY_METRICS: [MetricDefinition; 7] = [
    MetricDefinition {
        name: metric::ROW_COUNT,
        description: "How many rows the table holds, from the engine's own statistics.",
        unit: "",
    },
    MetricDefinition {
        name: metric::SIZE,
        description: "How much space the table and its indexes take.",
        unit: "bytes",
    },
    MetricDefinition {
        name: metric::SECONDS_SINCE_CHANGE,
        description: "How long since a row of the table was last inserted, updated or deleted.",
        unit: "s",
    },
    MetricDefinition {
        name: metric::SCHEMA_CHANGES,
        description: "How many columns were added, removed, renamed or changed since the collection before.",
        unit: "",
    },
    MetricDefinition {
        name: metric::BREAKING_SCHEMA_CHANGES,
        description: "How many columns were removed, renamed or retyped since the collection before, or newly allowed to be empty.",
        unit: "",
    },
    MetricDefinition {
        name: metric::OVERDUE_SECONDS,
        description: "How long the table is past the time it usually changes by. 0 while it is on time.",
        unit: "s",
    },
    MetricDefinition {
        name: metric::ROW_COUNT_CHANGE_PERCENT,
        description: "How much the row count moved since the collection before, in percent.",
        unit: "%",
    },
];

/// The least rows a table held at the collection before for its change in rows to be written.
pub const ROW_COUNT_CHANGE_MIN_ROWS: u64 = 1000;

/// `applyRowCountTolerance`: a change this small counts as none.
pub fn apply_row_count_tolerance(change_percent: f64, tolerance_percent: Option<i64>) -> f64 {
    match tolerance_percent {
        Some(tolerance) if tolerance != 0 && change_percent.abs() <= tolerance as f64 => 0.0,
        _ => change_percent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn column(name: &str, data_type: &str, nullable: bool, position: u64) -> DataAssetColumn {
        DataAssetColumn {
            name: name.to_string(),
            data_type: data_type.to_string(),
            is_nullable: nullable,
            position,
        }
    }

    #[test]
    fn columns_are_compared_as_node_compared_them() {
        let before = vec![
            column("id", "integer", false, 1),
            column("mail", "text", true, 2),
            column("note", "text", true, 3),
        ];
        let after = vec![
            column("id", "bigint", false, 1),
            column("email", "text", true, 2),
            column("note", "text", false, 3),
            column("created_at", "timestamp", true, 4),
        ];
        let changes = diff_data_asset_columns(&before, &after);
        let kinds: Vec<(ColumnChangeKind, &str)> = changes
            .iter()
            .map(|c| (c.kind, c.column.as_str()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (ColumnChangeKind::TypeChanged, "id"),
                (ColumnChangeKind::Renamed, "email"),
                (ColumnChangeKind::NullabilityChanged, "note"),
                (ColumnChangeKind::Added, "created_at"),
            ]
        );
        assert_eq!(
            changes
                .iter()
                .filter(|c| is_breaking_column_change(c))
                .count(),
            2
        );
    }

    #[test]
    fn columns_written_by_anyone_are_read_strictly() {
        let columns = read_data_asset_columns(Some(&json!([
            { "name": "b", "dataType": " TEXT ", "position": 2 },
            { "name": "a", "isNullable": false, "position": 1 },
            { "name": "a" },
            { "dataType": "int" },
            "x"
        ])));
        assert_eq!(
            columns,
            vec![column("a", "", false, 1), column("b", "text", true, 2)]
        );
    }

    #[test]
    fn reads_are_tracked_to_the_hour() -> Result<(), chrono::ParseError> {
        let at = |text: &str| DateTime::parse_from_rfc3339(text).map(|t| t.to_utc());
        let first = at("2026-01-01T00:00:00Z")?;
        let none = OwnReads::default();
        // A first count of 0: unread since the counters started.
        let (state, changed) =
            track_data_asset_reads(None, Some(0), None, Some(3600), &none, first);
        assert!(changed);
        assert_eq!(state.unread_since, Some(at("2025-12-31T23:00:00Z")?));
        // The counter moved: read now.
        let later_at = at("2026-01-01T02:00:00Z")?;
        let (state, changed) =
            track_data_asset_reads(Some(state), Some(3), None, None, &none, later_at);
        assert!(changed);
        assert_eq!(
            (state.read_count, state.last_read_at),
            (Some(3), Some(later_at))
        );
        // Within the hour of the last read kept: the counter waits.
        let (waited, changed) = track_data_asset_reads(
            Some(state),
            Some(5),
            None,
            None,
            &none,
            at("2026-01-01T02:30:00Z")?,
        );
        assert!(!changed);
        assert_eq!(waited.read_count, Some(3));
        Ok(())
    }

    #[test]
    fn what_oneuptime_reads_itself_is_no_read_of_a_table() -> Result<(), chrono::ParseError> {
        let at = |text: &str| DateTime::parse_from_rfc3339(text).map(|t| t.to_utc());
        let scan = (at("2026-01-09T09:30:00Z")?, at("2026-01-09T09:32:00Z")?);
        let after = |last: DateTime<Utc>| OwnReads::new(Some(last), None, vec![scan]);
        let last_read = at("2026-01-01T07:00:00Z")?;
        let known = ReadState {
            read_count: Some(3),
            last_read_at: Some(last_read),
            unread_since: Some(last_read),
        };
        let (before, now) = (at("2026-01-09T09:30:00Z")?, at("2026-01-09T09:35:00Z")?);
        // The scan moved the counter: the next collection compares with what it says now.
        let (state, changed) =
            track_data_asset_reads(Some(known), Some(4), None, None, &after(before), now);
        assert!(changed);
        assert_eq!(
            state,
            ReadState {
                read_count: Some(4),
                ..known
            }
        );
        // Moved once more, and no scan ran: somebody read it.
        let then = at("2026-01-09T09:40:00Z")?;
        let (state, _) =
            track_data_asset_reads(Some(state), Some(5), None, None, &after(now), then);
        assert_eq!(
            (state.read_count, state.last_read_at),
            (Some(5), Some(then))
        );

        // An engine that says when it was read last says when the scan read it.
        let by_time = |state: ReadState, ago: u64| {
            track_data_asset_reads(Some(state), None, Some(ago), None, &after(before), now).0
        };
        assert_eq!(by_time(known, 240), known);
        assert_eq!(
            by_time(ReadState::default(), 240).unread_since,
            Some(at("2026-01-09T09:31:00Z")?)
        );
        assert_eq!(
            by_time(known, 30).last_read_at,
            Some(at("2026-01-09T09:34:30Z")?)
        );
        Ok(())
    }

    #[test]
    fn a_table_is_late_past_twice_its_interval() -> Result<(), chrono::ParseError> {
        let changed = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")?.to_utc();
        assert_eq!(
            data_asset_late_at("Table", Some(changed), Some(3600)),
            Some(changed + Duration::hours(2))
        );
        // At least fifteen minutes of slack.
        assert_eq!(
            data_asset_late_at("Table", Some(changed), Some(60)),
            Some(changed + Duration::seconds(960))
        );
        assert_eq!(data_asset_late_at("View", Some(changed), Some(60)), None);
        let now = changed + Duration::hours(3);
        let freshness = |kind, collected_at| {
            data_asset_freshness(kind, collected_at, Some(changed), Some(3600), now)
        };
        assert_eq!(freshness("Table", Some(now)), (Freshness::Late, 3600));
        // Nobody reads it: when it changed last is not known.
        assert_eq!(freshness("Table", None), (Freshness::NotWatched, 0));
        assert_eq!(freshness("View", None), (Freshness::NotApplicable, 0));
        assert_eq!(apply_row_count_tolerance(4.0, Some(5)), 0.0);
        assert_eq!(apply_row_count_tolerance(-6.0, Some(5)), -6.0);
        Ok(())
    }
}
