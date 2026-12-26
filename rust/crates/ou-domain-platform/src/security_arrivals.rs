//! Reading what arrived, a page at a time (`ArrivalPaging.ts`): the security scans read the rows
//! of a window in the order they arrived, each page from the row after the last one the page
//! before read - never from an offset into the window, which skips rows when others are stored
//! meanwhile - and a scan that stops part way through a window keeps its place there, for the
//! next to go on from.
//!
//! A row is stored under the time it arrived, however long it waited for that. So all that read
//! by arrivals go no further than what is stored ([`read_storing`]), and say it when they had to
//! go on without something ([`Skipped`], [`stored_too_late`]).

use crate::detection_rule_evaluator::formatted_date;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_db_ch::{format_clickhouse_datetime, ChParamType, Statement};
use ou_workers::stored_telemetry::{Arrived, Storing};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// Where a paged read goes on from: the arrival second of the last row read, and its values of
/// the columns the read is ordered by after it (`ArrivalPlace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrivalPlace {
    /// The row's `createdAt`.
    pub created_at: DateTime<Utc>,
    /// Its keys.
    pub keys: Vec<String>,
}

/// A time as a scan's cursor and result keep it (`toISOString`).
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A time a scan's cursor or result kept, none when it is no date.
pub fn read_iso(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// A date as ClickHouse answers one (`readClickhouseDate`).
pub fn read_ch_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    ou_db_ch::parse_datetime_str(value?.as_str()?).ok()
}

/// ` ORDER BY createdAt ASC, ...` (`appendArrivalOrder`).
pub fn push_arrival_order(stmt: &mut Statement, columns: &[&str]) {
    stmt.push_sql(" ORDER BY createdAt ASC");
    for column in columns {
        stmt.push_sql(", ");
        stmt.push_sql(column);
        stmt.push_sql(" ASC");
    }
}

/// The condition of the rows after `after`, in that order (`appendAfterArrivalPlace`).
pub fn push_after_arrival_place(stmt: &mut Statement, columns: &[&str], after: &ArrivalPlace) {
    let created_at = format_clickhouse_datetime(after.created_at);
    stmt.push_sql(" AND createdAt >= ");
    stmt.push_param(ChParamType::DateTime, created_at.clone());
    stmt.push_sql(" AND (createdAt > ");
    stmt.push_param(ChParamType::DateTime, created_at);
    for (index, column) in columns.iter().enumerate() {
        stmt.push_sql(" OR (");
        for (before, key) in columns.iter().zip(&after.keys).take(index) {
            stmt.push_sql(before);
            stmt.push_sql(" = ");
            stmt.push_param(ChParamType::String, key.clone());
            stmt.push_sql(" AND ");
        }
        stmt.push_sql(column);
        stmt.push_sql(" > ");
        stmt.push_param(
            ChParamType::String,
            after.keys.get(index).cloned().unwrap_or_default(),
        );
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
}

/// The place after a page (`readPageEnd`).
///
/// # Errors
///
/// When the page's last row does not say when it arrived or which row it is: the next page could
/// not be read from after it.
pub fn read_page_end(
    rows: &[Value],
    columns: &[&str],
    row_name: &str,
) -> Result<Option<ArrivalPlace>, String> {
    let Some(last) = rows.last() else {
        return Ok(None);
    };
    let keys: Option<Vec<String>> = columns
        .iter()
        .map(|column| last.get(column).and_then(Value::as_str).map(str::to_string))
        .collect();
    match (read_ch_date(last.get("createdAt")), keys) {
        (Some(created_at), Some(keys)) => Ok(Some(ArrivalPlace { created_at, keys })),
        _ => Err(format!(
            "A {row_name} the security scan read has no arrival time or no {}, so where the scan got to in its window cannot be kept.",
            columns.join(" or ")
        )),
    }
}

/// Where a scan stopped in a window (`PartialWindowPlace`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialWindow {
    /// The window's start, the scan's cursor; none when no window was left part read.
    pub start: Option<DateTime<Utc>>,
    /// How many of its rows were read.
    pub processed: u64,
    /// The last of them, when a page said which it was.
    pub after: Option<ArrivalPlace>,
}

impl PartialWindow {
    /// As a scan's result keeps it (`keepPartialWindowPlace`).
    pub fn write(&self, result: &mut Map<String, Value>) {
        let after = self.after.as_ref();
        result.insert(
            "partialWindowStart".into(),
            json!(self.start.map(iso).unwrap_or_default()),
        );
        result.insert("partialWindowProcessed".into(), json!(self.processed));
        result.insert(
            "partialWindowLastArrivedAt".into(),
            json!(after.map(|a| iso(a.created_at)).unwrap_or_default()),
        );
        result.insert(
            "partialWindowLastKeys".into(),
            json!(after.map(|a| a.keys.clone()).unwrap_or_default()),
        );
    }

    /// Where the last scan stopped in the window its cursor is at (`readPartialWindowPlace`):
    /// nothing when it stopped at the window's end, or in another window. `keys` is how many
    /// columns the read is ordered by after the arrival.
    pub fn read(previous: &Map<String, Value>, cursor: DateTime<Utc>, keys: usize) -> Self {
        if previous.get("partialWindowStart").and_then(Value::as_str) != Some(iso(cursor).as_str())
        {
            return Self::default();
        }
        let processed = previous
            .get("partialWindowProcessed")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n > 0.0)
            .map_or(0, |n| n.trunc() as u64);
        let kept: Option<Vec<String>> = previous
            .get("partialWindowLastKeys")
            .and_then(Value::as_array)
            .and_then(|kept| {
                kept.iter()
                    .map(|key| key.as_str().map(str::to_string))
                    .collect()
            });
        let after = match (read_iso(previous.get("partialWindowLastArrivedAt")), kept) {
            (Some(created_at), Some(kept)) if kept.len() == keys => Some(ArrivalPlace {
                created_at,
                keys: kept,
            }),
            _ => None,
        };
        Self {
            start: Some(cursor),
            processed,
            after,
        }
    }
}

/// How far what arrived is stored.
///
/// # Errors
///
/// When PostgreSQL does not say.
pub(crate) async fn read_storing(pool: &PgPool) -> Result<Storing, String> {
    Storing::read(pool)
        .await
        .map_err(|error| format!("How far what arrived is stored could not be read: {error}"))
}

/// Of a rule or a feed, what `$1` says since `$4`, with what it passed now.
const PASSED_SQL: &str = r#"
    WITH "gone" AS (
        DELETE FROM "ou_unjudged_arrivals" WHERE "reader" <> $1 AND "arrived_until" < $4
    )
    INSERT INTO "ou_unjudged_arrivals" AS "said" ("reader", "arrived_from", "arrived_until")
    VALUES ($1, $2, $3)
    ON CONFLICT ("reader") DO UPDATE SET
        "arrived_from" = CASE
            WHEN "said"."arrived_until" < $4 THEN excluded."arrived_from"
            ELSE LEAST("said"."arrived_from", excluded."arrived_from")
        END,
        "arrived_until" = GREATEST("said"."arrived_until", excluded."arrived_until")
    RETURNING "arrived_from", "arrived_until""#;

const STILL_SAID_SQL: &str = r#"
    SELECT "arrived_from", "arrived_until" FROM "ou_unjudged_arrivals"
    WHERE "reader" = $1 AND "arrived_until" >= $2"#;

/// When something arrived that the detection rule or feed `reader` never looked at: what its run
/// at `now` `passed`, with what those of the last day did.
///
/// # Errors
///
/// When PostgreSQL does not answer.
pub(crate) async fn stored_too_late(
    pool: &PgPool,
    reader: Uuid,
    passed: Option<Arrived>,
    now: DateTime<Utc>,
) -> Result<Option<Arrived>, String> {
    let since = now - SKIPPED_IS_SAID_FOR;
    let said = match passed {
        Some((from, until)) => {
            sqlx::query_as(PASSED_SQL)
                .bind(reader)
                .bind(from)
                .bind(until)
                .bind(since)
                .fetch_optional(pool)
                .await
        }
        None => {
            sqlx::query_as(STILL_SAID_SQL)
                .bind(reader)
                .bind(since)
                .fetch_optional(pool)
                .await
        }
    };
    said.map_err(|error| format!("What was stored too late could not be read or kept: {error}"))
}

/// How a rule's or a feed's page says it, which knows a run's notice by how it begins: `did_not`
/// is "This run did not judge", "This check did not compare".
pub(crate) fn stored_too_late_notice(did_not: &str, (from, until): Arrived) -> String {
    format!(
        "{did_not} every event that arrived between {} and {}: some were stored too late. OneUptime waits for a server that is behind with storing for up to an hour while another one stores, and for up to a day while none does.",
        formatted_date(from),
        formatted_date(until)
    )
}

/// How far behind a scan falls before it skips what it did not get to.
pub const MAX_SCAN_BACKLOG: TimeDelta = TimeDelta::hours(24);
/// How long an event waits for what could not be read about it: the proxies its address came
/// through, who its hashed address or user was, the trace of its request. Every scan reads it
/// again until then. After that it is stored without, which is better than not at all.
const MAX_WAIT_FOR_DETAILS: TimeDelta = TimeDelta::hours(1);

/// Whether what arrived from `cursor` on may wait for the scan after the one at `clock`.
pub(crate) fn may_wait_for_details(cursor: DateTime<Utc>, clock: DateTime<Utc>) -> bool {
    clock - cursor < MAX_WAIT_FOR_DETAILS
}

/// Under which keys the result of a run says since when its source or destination reads, and the
/// place it got to, which it writes with the `cursor`.
const READS_SINCE_KEY: &str = "readsSince";
const READ_UP_TO_KEY: &str = "readUpTo";

/// Since when a source or a destination reads: since it was made, or turned on again. Both put the
/// `cursor` of a source at that moment. What arrived before was never for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadsSince(Option<DateTime<Utc>>);

impl ReadsSince {
    /// For one whose cursor is at `cursor`, and whose last run came to `previous`.
    pub(crate) fn read(previous: &Map<String, Value>, cursor: DateTime<Utc>) -> Self {
        // A result of an earlier version does not say it, and then it is not known.
        let goes_on = previous
            .get(READ_UP_TO_KEY)
            .map_or(!previous.is_empty(), |place| {
                read_iso(Some(place)) == Some(cursor)
            });
        Self(if goes_on {
            read_iso(previous.get(READS_SINCE_KEY))
        } else {
            Some(cursor)
        })
    }

    /// For one whose run comes to the moment `on_again` it was turned on again.
    pub(crate) fn since(on_again: DateTime<Utc>) -> Self {
        Self(Some(on_again))
    }

    /// Writes it into the result of a run that got to `cursor`.
    pub(crate) fn write(self, cursor: DateTime<Utc>, result: &mut Map<String, Value>) {
        result.insert(READ_UP_TO_KEY.into(), json!(iso(cursor)));
        if let Some(since) = self.0 {
            result.insert(READS_SINCE_KEY.into(), json!(iso(since)));
        }
    }

    /// What a run `passed` of what was for it to read.
    pub(crate) fn of(self, passed: Option<Arrived>) -> Option<Arrived> {
        let (from, until) = passed?;
        let from = self.0.map_or(from, |since| since.max(from));
        (from < until).then_some((from, until))
    }
}

/// How long a source, a rule or a feed says that something was skipped. The next scan comes
/// within minutes and skips nothing, so what only the last one says is gone before anybody opens
/// the page.
const SKIPPED_IS_SAID_FOR: TimeDelta = TimeDelta::hours(24);

/// When something arrived that the scans did not read: they fell too far behind, or it was stored
/// too late for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Skipped {
    /// The first of it.
    pub from: DateTime<Utc>,
    /// The last.
    pub to: DateTime<Utc>,
}

impl Skipped {
    /// What a scan at `now` skips whose cursor is at `cursor`: none when it is near enough.
    pub fn at(cursor: DateTime<Utc>, now: DateTime<Utc>) -> Option<Self> {
        let to = now - MAX_SCAN_BACKLOG;
        (cursor < to).then_some(Self { from: cursor, to })
    }

    /// This, and what the scan `passed` as it was not stored yet.
    pub(crate) fn and(this: Option<Self>, passed: Option<Arrived>) -> Option<Self> {
        let passed = passed.map(|(from, to)| Self { from, to });
        [this, passed].into_iter().flatten().reduce(Self::joined)
    }

    fn joined(self, other: Self) -> Self {
        Self {
            from: self.from.min(other.from),
            to: self.to.max(other.to),
        }
    }

    /// Writes into a scan's result what this scan skipped, and what the ones before it did in
    /// the last day, as `previous`, the result of the last one, says it.
    pub fn write(
        this_time: Option<Self>,
        previous: &Map<String, Value>,
        now: DateTime<Utc>,
        result: &mut Map<String, Value>,
    ) {
        let said = Self::said(previous, now);
        let noted_at = this_time
            .map(|_| now)
            .or(said.map(|(_, noted_at)| noted_at));
        let said = said.map(|(said, _)| said);
        let skipped = [said, this_time].into_iter().flatten().reduce(Self::joined);
        result.insert("skippedBacklog".into(), json!(skipped.is_some()));
        for (key, at) in [
            ("skippedFrom", skipped.map(|skipped| skipped.from)),
            ("skippedTo", skipped.map(|skipped| skipped.to)),
            ("skippedNotedAt", noted_at),
        ] {
            result.insert(key.into(), json!(at.map(iso).unwrap_or_default()));
        }
    }

    /// What `previous` says was skipped, and when it was noted, while that is less than a day ago.
    fn said(previous: &Map<String, Value>, now: DateTime<Utc>) -> Option<(Self, DateTime<Utc>)> {
        if previous.get("skippedBacklog") != Some(&Value::Bool(true)) {
            return None;
        }
        let from = read_iso(previous.get("skippedFrom"))?;
        let to = read_iso(previous.get("skippedTo"))?;
        let noted_at = read_iso(previous.get("skippedNotedAt"));
        let noted_at = noted_at.unwrap_or(to + MAX_SCAN_BACKLOG);
        (now - noted_at < SKIPPED_IS_SAID_FOR).then_some((Self { from, to }, noted_at))
    }
}

/// What a scan that cannot read which telemetry the project's ingestion budgets refused keeps of
/// it: what the last one knew (`RefusedTelemetryReader.observe`, when it cannot read either).
pub fn keep_refused_telemetry(previous: &Map<String, Value>, result: &mut Map<String, Value>) {
    for (key, none) in [
        ("refusedTelemetry", json!([])),
        ("refusedTelemetryObservation", Value::Null),
    ] {
        result.insert(key.into(), previous.get(key).cloned().unwrap_or(none));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    /// What a source's card says was skipped.
    fn says(result: &Map<String, Value>) -> [Value; 3] {
        ["skippedBacklog", "skippedFrom", "skippedTo"]
            .map(|key| result.get(key).cloned().unwrap_or_default())
    }

    /// What arrived before a source was turned on was never for it, also when it is not stored
    /// yet: neither at its first scan nor at those after it.
    #[test]
    fn what_arrived_before_it_was_turned_on_is_not_for_a_source() {
        let waits = (at("2026-01-01T12:00:00Z"), at("2026-01-01T13:00:00Z"));
        let turned_on = at("2026-01-01T12:59:00Z");
        let first = ReadsSince::read(&Map::new(), turned_on);
        assert_eq!(first.of(Some(waits)), Some((turned_on, waits.1)));
        assert_eq!(first.of(Some((waits.0, turned_on))), None);
        assert_eq!(first.of(None), None);

        let mut result = Map::new();
        first.write(waits.1, &mut result);
        assert_eq!(ReadsSince::read(&result, waits.1), first);
        // Turned off and on again.
        let again = at("2026-01-01T13:30:00Z");
        assert_eq!(ReadsSince::read(&result, again), ReadsSince(Some(again)));

        // The result of an earlier version does not say since when.
        let earlier = Map::from_iter([("scannedTo".to_string(), json!(iso(waits.1)))]);
        let unknown = ReadsSince::read(&earlier, waits.1);
        assert_eq!(unknown.of(Some(waits)), Some(waits));
        let mut result = Map::new();
        unknown.write(waits.1, &mut result);
        assert_eq!(ReadsSince::read(&result, waits.1), unknown);
    }

    /// #18855: also of what was stored after the scans had gone on.
    #[test]
    fn a_source_says_for_a_day_what_was_stored_too_late_for_its_scans() {
        let scan = |previous: &Map<String, Value>, passed_until: Option<&str>, now: &str| {
            let passed = passed_until.map(|until| (at("2026-01-01T12:00:00Z"), at(until)));
            let mut result = Map::new();
            let skipped = Skipped::and(None, passed);
            Skipped::write(skipped, previous, at(now), &mut result);
            result
        };
        let skipped_until =
            |until: &str| [json!(true), json!("2026-01-01T12:00:00.000Z"), json!(until)];
        let first = scan(
            &Map::new(),
            Some("2026-01-01T13:00:00Z"),
            "2026-01-01T13:00:15Z",
        );
        assert_eq!(says(&first), skipped_until("2026-01-01T13:00:00.000Z"));
        // It still waits as the next one comes.
        let next = scan(&first, Some("2026-01-01T13:01:00Z"), "2026-01-01T13:01:15Z");
        assert_eq!(says(&next), skipped_until("2026-01-01T13:01:00.000Z"));
        let last = scan(&next, None, "2026-01-02T13:01:14Z");
        assert_eq!(says(&last), says(&next));
        let after = scan(&last, None, "2026-01-02T13:01:15Z");
        assert_eq!(says(&after), [json!(false), json!(""), json!("")]);
        // A scan that is more than a day behind as well says both.
        let behind = Skipped {
            from: at("2026-01-01T09:00:00Z"),
            to: at("2026-01-01T12:30:00Z"),
        };
        let passed = (at("2026-01-01T12:00:00Z"), at("2026-01-01T13:00:00Z"));
        let both = Skipped::and(Some(behind), Some(passed));
        assert_eq!(
            both.map(|both| (both.from, both.to)),
            Some((behind.from, passed.1))
        );
    }

    #[test]
    fn a_source_says_for_a_day_what_its_scans_skipped() {
        let scan = |previous: &Map<String, Value>, cursor: &str, now: &str| {
            let (cursor, now) = (at(cursor), at(now));
            let mut result = Map::new();
            Skipped::write(Skipped::at(cursor, now), previous, now, &mut result);
            result
        };
        let nothing = [json!(false), json!(""), json!("")];
        // The scans were at noon of the first; the next came on the evening of the second.
        let first = scan(&Map::new(), "2026-01-01T12:00:00Z", "2026-01-02T18:00:00Z");
        let skipped = [
            json!(true),
            json!("2026-01-01T12:00:00.000Z"),
            json!("2026-01-01T18:00:00.000Z"),
        ];
        assert_eq!(says(&first), skipped);
        // Those after it read on without a gap, and say it for a day.
        let next = scan(&first, "2026-01-01T18:05:00Z", "2026-01-02T18:01:00Z");
        assert_eq!(says(&next), skipped);
        let last = scan(&next, "2026-01-03T17:58:00Z", "2026-01-03T17:59:00Z");
        assert_eq!(says(&last), skipped);
        let after = scan(&last, "2026-01-03T17:59:00Z", "2026-01-03T18:00:00Z");
        assert_eq!(says(&after), nothing);
        // One that falls behind again meanwhile says both.
        let again = scan(&next, "2026-01-02T10:00:00Z", "2026-01-03T12:00:00Z");
        assert_eq!(
            says(&again),
            [
                json!(true),
                json!("2026-01-01T12:00:00.000Z"),
                json!("2026-01-02T12:00:00.000Z"),
            ]
        );
        // Less than a day behind skips nothing, and a result that names no time says nothing.
        let near = scan(&Map::new(), "2026-01-01T18:00:00Z", "2026-01-02T18:00:00Z");
        assert_eq!(says(&near), nothing);
        let odd = Map::from_iter([("skippedBacklog".to_string(), json!(true))]);
        let unread = scan(&odd, "2026-01-02T17:59:00Z", "2026-01-02T18:00:00Z");
        assert_eq!(says(&unread), nothing);
    }

    #[test]
    fn a_scan_goes_on_from_the_row_after_where_it_stopped_in_its_window() {
        let cursor = at("2026-01-01T00:00:00Z");
        let stopped = PartialWindow {
            start: Some(cursor),
            processed: 1000,
            after: Some(ArrivalPlace {
                created_at: at("2026-01-01T00:01:00Z"),
                keys: vec!["trace".to_string(), "span".to_string()],
            }),
        };
        let mut result = Map::new();
        stopped.write(&mut result);
        assert_eq!(PartialWindow::read(&result, cursor, 2), stopped);
        // Another window, or a place kept by a read of other columns.
        assert_eq!(
            PartialWindow::read(&result, cursor + Duration::minutes(5), 2),
            PartialWindow::default()
        );
        assert_eq!(PartialWindow::read(&result, cursor, 1).after, None);
        assert_eq!(PartialWindow::read(&result, cursor, 1).processed, 1000);
    }

    #[test]
    fn the_rows_after_a_place_are_those_after_it_in_the_reads_order() {
        let mut stmt = Statement::from_sql("");
        push_after_arrival_place(
            &mut stmt,
            &["traceId", "spanId"],
            &ArrivalPlace {
                created_at: at("2026-01-01T00:01:00Z"),
                keys: vec!["t".to_string(), "s".to_string()],
            },
        );
        assert_eq!(
            stmt.sql,
            " AND createdAt >= {p0:DateTime} AND (createdAt > {p1:DateTime} OR (traceId > {p2:String}) OR (traceId = {p3:String} AND spanId > {p4:String}))"
        );
        assert_eq!(stmt.params.get("p4").map(String::as_str), Some("s"));
    }

    #[test]
    fn a_page_that_cannot_say_where_it_ended_fails_rather_than_lose_rows() {
        let row = json!({ "createdAt": "2026-01-01 00:01:00", "_id": "a" });
        assert_eq!(
            read_page_end(std::slice::from_ref(&row), &["_id"], "log line")
                .map(|place| place.map(|p| p.keys)),
            Ok(Some(vec!["a".to_string()]))
        );
        let unnamed = json!({ "createdAt": "2026-01-01 00:01:00" });
        assert!(read_page_end(&[unnamed], &["_id"], "log line")
            .is_err_and(|e| e.contains("log line") && e.contains("_id")));
        assert_eq!(read_page_end(&[], &["_id"], "log line"), Ok(None));
    }
}
