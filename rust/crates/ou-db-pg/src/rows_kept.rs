//! What a delete by query leaves of a state timeline (Node's `Types/StateTimeline/RowsKeptOnDelete`
//! and `StateTimelineRowsKept`).
//!
//! A state timeline is the history of what a record has been: a monitor's statuses, an incident's
//! states. Without a row, or without the rows of a span it shows, a page has nothing to draw: a
//! status page paints the monitor gray, an active incident shows no state. So a delete that names
//! its rows by a query - a workflow's Delete Many, the retention job - never takes a record's
//! current row nor, from a status timeline, a row that covers part of the last
//! [`KEPT_STATUS_HISTORY_DAYS`] days.
//!
//! `PgService` narrows every such delete before it reads a row of it, so the rows that stay take no
//! place in its window, and a clean-up run again and again reaches every row it may take. A delete
//! of one row named by its id is the table's own hooks' to judge.
//!
//! A row comes after another of its record when it starts later, or starts at the same moment and
//! ends later (an open row last), or, alike in both, has the greater id. It covers time up to its
//! end or, open, to the start of the row after it. A row with no start is kept: nothing can be
//! said of what it covers. A row deleted before is never kept: no page reads it.

use chrono::{Duration, Utc};

use crate::query::{ParamBinder, SqlParam};

/// How far back a status timeline keeps every row in effect: the longest history a status page, a
/// monitor's overview or a network site's page draws.
pub const KEPT_STATUS_HISTORY_DAYS: i64 = 90;

/// What a delete by query leaves of one state timeline, and what people are told of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowsKept {
    /// The timeline's table.
    pub table: &'static str,
    /// The column naming the record each row is a state of.
    pub parent_column: &'static str,
    /// Whether every row covering part of the last [`KEPT_STATUS_HISTORY_DAYS`] days stays too.
    pub keeps_history_in_effect: bool,
    /// What stays, in plain words.
    what_stays: &'static str,
    /// Why, when it is not plain from what stays.
    why: Option<&'static str>,
    /// Whether a row that stays can go when it is named by its id: where a person corrects the
    /// timeline by hand, not where OneUptime alone writes it.
    one_row_by_id_can_go: bool,
}

/// Every state timeline, and what a delete by query of it leaves.
pub const ROWS_KEPT: [RowsKept; 7] = [
    RowsKept {
        table: "MonitorStatusTimeline",
        parent_column: "monitorId",
        keeps_history_in_effect: true,
        what_stays: "each monitor's current status, and every status event that covers part of the last 90 days",
        why: Some("so status pages never show a monitor gray"),
        one_row_by_id_can_go: true,
    },
    RowsKept {
        table: "NetworkSiteStatusTimeline",
        parent_column: "siteId",
        keeps_history_in_effect: true,
        what_stays: "each site's current status, and every status event that covers part of the last 90 days",
        why: Some("so a site's uptime never loses its data"),
        one_row_by_id_can_go: false,
    },
    RowsKept {
        table: "IncidentStateTimeline",
        parent_column: "incidentId",
        keeps_history_in_effect: false,
        what_stays: "each incident's current state",
        why: Some("so status pages always show it"),
        one_row_by_id_can_go: true,
    },
    RowsKept {
        table: "AlertStateTimeline",
        parent_column: "alertId",
        keeps_history_in_effect: false,
        what_stays: "each alert's current state",
        why: None,
        one_row_by_id_can_go: true,
    },
    RowsKept {
        table: "ScheduledMaintenanceStateTimeline",
        parent_column: "scheduledMaintenanceId",
        keeps_history_in_effect: false,
        what_stays: "each maintenance event's current state",
        why: Some("so status pages always show it"),
        one_row_by_id_can_go: true,
    },
    RowsKept {
        table: "IncidentEpisodeStateTimeline",
        parent_column: "incidentEpisodeId",
        keeps_history_in_effect: false,
        what_stays: "each incident episode's current state",
        why: Some("so status pages always show it"),
        one_row_by_id_can_go: true,
    },
    RowsKept {
        table: "AlertEpisodeStateTimeline",
        parent_column: "alertEpisodeId",
        keeps_history_in_effect: false,
        what_stays: "each alert episode's current state",
        why: None,
        one_row_by_id_can_go: true,
    },
];

/// What a delete by query of `table` leaves, if it leaves anything.
pub fn rows_kept(table: &str) -> Option<&'static RowsKept> {
    ROWS_KEPT.iter().find(|kept| kept.table == table)
}

impl RowsKept {
    /// SQL true for a row that stays. `row` is what the statement calls the row's table, and
    /// `history_from` the bound oldest moment of the history a status timeline keeps.
    pub fn sql(&self, row: &str, history_from: &str) -> String {
        let later = r#""rowKeptOnDeleteLater""#;
        // An open row, one with no end, sorts after every row that ends.
        let end_of =
            |alias: &str| format!(r#"COALESCE({alias}."endsAt", CAST('infinity' AS timestamptz))"#);
        // A live row of the same record that comes after this one, meeting `also_that` too.
        let a_later_row = |also_that: &str| {
            format!(
                r#"EXISTS (SELECT 1 FROM "{table}" AS {later} WHERE {later}."{parent}" = {row}."{parent}" AND {later}."deletedAt" IS NULL AND {later}."startsAt" >= {row}."startsAt" AND ({later}."startsAt", {later_end}, {later}."_id") > ({row}."startsAt", {row_end}, {row}."_id"){also_that})"#,
                table = self.table,
                parent = self.parent_column,
                later_end = end_of(later),
                row_end = end_of(row),
            )
        };
        if !self.keeps_history_in_effect {
            return format!(r#"({row}."deletedAt" IS NULL AND NOT {})"#, a_later_row(""));
        }
        // A row that is over: a later row exists, and the row ended by the oldest moment kept or,
        // open, the row after it started by then.
        let over = format!(
            r#"(CASE WHEN {row}."endsAt" IS NOT NULL THEN ({row}."endsAt" <= {history_from} AND {}) ELSE {} END)"#,
            a_later_row(""),
            a_later_row(&format!(r#" AND {later}."startsAt" <= {history_from}"#)),
        );
        format!(r#"({row}."deletedAt" IS NULL AND NOT {over})"#)
    }

    /// `sql` for `alias`, its oldest moment bound in `binder`.
    pub(crate) fn compile(&self, alias: &str, binder: &mut ParamBinder) -> String {
        let history_from = if self.keeps_history_in_effect {
            let oldest = Utc::now() - Duration::days(KEPT_STATUS_HISTORY_DAYS);
            binder.push(SqlParam::Timestamp(oldest))
        } else {
            String::new()
        };
        self.sql(alias, &history_from)
    }

    /// The line a workflow's run is told of the `count` rows a delete left, a row being `one` and
    /// several `many` (Node's `describeRowsKeptByDelete`).
    pub fn describe(&self, count: u64, one: &str, many: &str) -> String {
        let rows = if count == 1 { one } else { many };
        let why = self.why.map(|why| format!(", {why}")).unwrap_or_default();
        let by_id = if self.one_row_by_id_can_go {
            format!(" To delete one particular {one}, query it by its ID.")
        } else {
            String::new()
        };
        format!(
            "Kept {count} {rows}, because some always stay: {}{why}.{by_id}",
            self.what_stays
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_is_told_what_stayed_and_why() {
        for (table, count, one, many, said) in [
            (
                "MonitorStatusTimeline",
                3,
                "Monitor Status Event",
                "Monitor Status Events",
                "Kept 3 Monitor Status Events, because some always stay: each monitor's current status, and every status event that covers part of the last 90 days, so status pages never show a monitor gray. To delete one particular Monitor Status Event, query it by its ID.",
            ),
            (
                "IncidentStateTimeline",
                1,
                "Incident State Timeline",
                "Incident State Timelines",
                "Kept 1 Incident State Timeline, because some always stay: each incident's current state, so status pages always show it. To delete one particular Incident State Timeline, query it by its ID.",
            ),
            (
                "AlertStateTimeline",
                2,
                "Alert State Timeline",
                "Alert State Timelines",
                "Kept 2 Alert State Timelines, because some always stay: each alert's current state. To delete one particular Alert State Timeline, query it by its ID.",
            ),
            (
                "NetworkSiteStatusTimeline",
                1,
                "Network Site Status Event",
                "Network Site Status Events",
                "Kept 1 Network Site Status Event, because some always stay: each site's current status, and every status event that covers part of the last 90 days, so a site's uptime never loses its data.",
            ),
        ] {
            let kept = rows_kept(table);
            assert_eq!(kept.map(|kept| kept.describe(count, one, many)), Some(said.to_string()));
        }
        assert_eq!(rows_kept("Incident"), None);
    }

    #[test]
    fn every_status_timeline_says_how_long_its_history_is() {
        let days = format!("the last {KEPT_STATUS_HISTORY_DAYS} days");
        for kept in ROWS_KEPT {
            assert_eq!(
                kept.what_stays.contains(&days),
                kept.keeps_history_in_effect,
                "{}",
                kept.table
            );
        }
    }
}
