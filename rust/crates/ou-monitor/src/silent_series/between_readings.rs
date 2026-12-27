//! What a probe reads, between two of its readings.
//!
//! A probe reads a host, a vCenter, an XCP-ng pool or an OpenStack cloud every 1 to 60 minutes. A
//! window that is not longer than that is empty again and again, while every reading comes. Nothing
//! is missing in it until the readings are: a check of it says nothing new before.

use crate::criteria_types::monitor_type;
use crate::infra_scoping::AbsenceKind;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_telemetry::probe_readings::{read_every_sql, silent_after_minutes, SILENT_AFTER_MINUTES};
use sqlx::PgPool;
use uuid::Uuid;

/// What probes read, by the type of the monitors that watch one of it.
static READ_BY_PROBES: [(&str, AbsenceKind); 4] = [
    (monitor_type::HOST, AbsenceKind::Host),
    (monitor_type::VMWARE, AbsenceKind::VmwareVCenter),
    (monitor_type::XCP_NG, AbsenceKind::XcpNgPool),
    (monitor_type::OPENSTACK, AbsenceKind::OpenStackCloud),
];

/// The type of the monitors that watch one resource of `kind`, when probes read it.
pub(crate) fn monitor_type_of(kind: &AbsenceKind) -> Option<&'static str> {
    let mut read = READ_BY_PROBES.iter();
    read.find(|(_, read)| read == kind)
        .map(|(watched_by, _)| *watched_by)
}

/// The start and the end of the window of a check.
pub(crate) type Window = (DateTime<Utc>, DateTime<Utc>);

/// On what a metric check read: it read nothing, as its window is between two readings.
pub(crate) const BETWEEN_READINGS: &str = "isBetweenReadings";

/// How much longer than the time between two readings a window is that holds one of them each time,
/// also when one was slow to come.
const READING_TAKES: ChronoDuration = ChronoDuration::minutes(5);

/// When a resource last reported, and how often a probe reads it.
#[derive(Debug, Clone, Copy)]
pub(super) struct LastReading {
    pub(super) at: DateTime<Utc>,
    /// In minutes; `None` when no probe does.
    pub(super) read_every: Option<i32>,
}

impl LastReading {
    /// Whether the next reading is still to come at the end of `window`, which is too short to
    /// hold one each time.
    pub(super) fn is_the_latest_due(&self, (start, end): Window) -> bool {
        let read_every = self.read_every.map(i64::from);
        let silent_after = silent_after_minutes(read_every);
        // What is read every few minutes is judged like what sends every minute.
        if silent_after <= SILENT_AFTER_MINUTES {
            return false;
        }
        let between = ChronoDuration::minutes(read_every.unwrap_or_default());
        end - start < between + READING_TAKES
            && self.at >= end - ChronoDuration::minutes(silent_after)
    }
}

/// Whether the one resource that a monitor of a type watches, `name`, may be between two readings
/// at the end of a `window`: it is when none came in it.
pub(crate) async fn is_between_readings(
    pool: &PgPool,
    project_id: Uuid,
    (kind_of_monitor, name): (&str, &str),
    window: Window,
) -> Result<bool, sqlx::Error> {
    let mut read = READ_BY_PROBES.iter();
    let read = read.find(|(watched_by, _)| *watched_by == kind_of_monitor);
    let Some([table, name_column, last_seen]) = read.and_then(|(_, kind)| kind.registry()) else {
        return Ok(false);
    };
    let Some(read_every) = read_every_sql(table) else {
        return Ok(false);
    };
    let sql = format!(
        r#"SELECT record."{last_seen}", {read_every}
           FROM "{table}" AS record
           WHERE record."projectId" = $1
             AND record."deletedAt" IS NULL
             AND lower(record."{name_column}") = lower($2)
             AND record."{last_seen}" IS NOT NULL"#
    );
    let listed: Vec<(DateTime<Utc>, Option<i32>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(name)
        .fetch_all(pool)
        .await?;
    let mut listed = listed.into_iter();
    Ok(listed.any(|(at, read_every)| LastReading { at, read_every }.is_the_latest_due(window)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_holds_a_reading_each_time_is_judged_as_it_is() {
        let end = DateTime::<Utc>::UNIX_EPOCH + ChronoDuration::days(20_000);
        for (read_every, window, last_reading, is_awaited) in [
            (Some(30), 10, 12, true),
            (Some(30), 10, 60, true),
            (Some(30), 10, 66, false),
            (Some(30), 60, 61, false),
            (Some(10), 10, 11, true),
            (Some(10), 15, 16, false),
            // Collectors, and what is read as often.
            (Some(5), 5, 6, false),
            (Some(1), 1, 2, false),
            (None, 10, 12, false),
        ] {
            let at = |minutes| end - ChronoDuration::minutes(minutes);
            let last = LastReading {
                at: at(last_reading),
                read_every,
            };
            assert_eq!(
                last.is_the_latest_due((at(window), end)),
                is_awaited,
                "read every {read_every:?}, {window} minutes, last {last_reading} minutes ago"
            );
        }
    }
}
