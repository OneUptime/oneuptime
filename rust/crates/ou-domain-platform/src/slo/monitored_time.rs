//! The time a Monitor Uptime SLO is measured by: which status each of its monitors was in, and
//! when. The evaluation, the release check and the monthly report read it here, by the rule the
//! status pages read uptime by ([`read_status_periods`]): the status a monitor is made with counts
//! from its first check, and what something else recorded from its start.

use super::setup::Span;
use crate::pg_store::{failed, ids_of};
use crate::state::{MonitorTimelineEntry, SloRecord};
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_domain_core::monitor_uptime::{self, read_status_periods};
use ou_model_hooks::service_hours::CountedTime;
use sqlx::PgPool;
use std::borrow::Cow;
use uuid::Uuid;

/// The statuses `monitors` were in from `starts_at` to `ends_at`, cut at both, without the time
/// in which nothing monitored them.
pub(crate) async fn read_monitored_time(
    pool: &PgPool,
    monitors: &[Uuid],
    (starts_at, ends_at): Span,
) -> Result<Vec<MonitorTimelineEntry>, sqlx::Error> {
    let span = monitor_uptime::Span { starts_at, ends_at };
    let periods = read_status_periods(pool, monitors, span).await?;
    let monitored = periods
        .into_iter()
        .filter(|period| !period.is_monitoring_off);
    Ok(monitored
        .map(|period| MonitorTimelineEntry {
            monitor_id: period.monitor_id.to_string(),
            status_id: period.status_id.to_string(),
            starts_at: period.span.starts_at,
            ends_at: Some(period.span.ends_at),
            is_monitoring_off: false,
        })
        .collect())
}

/// [`read_monitored_time`] of the monitors of `slo`; without a database, what the record holds. An
/// SLO of requests or of a metric has none.
pub(super) async fn monitored_time<'a>(
    pool: Option<&PgPool>,
    slo: &'a SloRecord,
    span: Span,
) -> Result<Cow<'a, [MonitorTimelineEntry]>, PlatformError> {
    let Some(pool) = pool.filter(|_| !slo.sli_type.is_event_sli()) else {
        return Ok(Cow::Borrowed(&slo.monitor_timelines));
    };
    let read = read_monitored_time(pool, &ids_of(&slo.monitor_ids), span).await;
    Ok(Cow::Owned(read.map_err(failed)?))
}

/// What of `timelines` counts: each status for as long as it lasted in `service_time`.
pub(crate) fn what_counts(
    timelines: Vec<MonitorTimelineEntry>,
    service_time: &CountedTime,
) -> Vec<MonitorTimelineEntry> {
    if service_time.is_around_the_clock() {
        return timelines;
    }
    let mut counted = Vec::with_capacity(timelines.len());
    for entry in timelines {
        let lasts_until = entry.ends_at.unwrap_or(DateTime::<Utc>::MAX_UTC);
        let parts = service_time.parts_of((entry.starts_at, lasts_until));
        counted.extend(parts.map(|(starts_at, ends_at)| MonitorTimelineEntry {
            starts_at,
            ends_at: Some(ends_at),
            ..entry.clone()
        }));
    }
    counted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ensure_project;
    use chrono::Duration;
    use ou_model_hooks::service_hours::testing::{hours, OFFICE};

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    /// A status counts for as long as it lasted in service hours, in as many parts as they cut it
    /// into; one that lasted while the service was closed is gone.
    #[test]
    fn a_status_counts_while_the_service_is_open() -> TestResult {
        let at = |text: &str| format!("2026-06-{text}:00Z").parse::<DateTime<Utc>>();
        let entry = |status: &str, starts_at: &str, ends_at: Option<&str>| -> TestResult<_> {
            Ok(MonitorTimelineEntry {
                monitor_id: "checkout".to_string(),
                status_id: status.to_string(),
                starts_at: at(starts_at)?,
                ends_at: ends_at.map(at).transpose()?,
                is_monitoring_off: false,
            })
        };
        // From Monday morning to Tuesday evening.
        let period = (at("01T00:00")?, at("03T00:00")?);
        let timelines = vec![
            entry("up", "01T00:00", Some("01T16:30"))?,
            entry("down", "01T16:30", Some("01T18:00"))?,
            entry("up", "01T18:00", Some("01T23:00"))?,
            entry("down", "01T23:00", None)?,
        ];

        let all_time = what_counts(timelines.clone(), &CountedTime::AROUND_THE_CLOCK);
        assert_eq!(all_time.len(), timelines.len());
        assert_eq!(all_time[3].ends_at, None);

        let office = hours("UTC", &OFFICE)?;
        let service_time = CountedTime::in_period(Some(&office), period);
        let counted: Vec<_> = what_counts(timelines, &service_time)
            .into_iter()
            .map(|entry| (entry.status_id, entry.starts_at, entry.ends_at))
            .collect();
        let expected = [
            ("up", "01T09:00", "01T16:30"),
            ("down", "01T16:30", "01T17:00"),
            ("down", "02T09:00", "02T17:00"),
        ];
        assert_eq!(counted.len(), expected.len(), "{counted:?}");
        for (counted, (status, from, to)) in counted.into_iter().zip(expected) {
            assert_eq!(counted, (status.to_string(), at(from)?, Some(at(to)?)));
        }
        Ok(())
    }

    /// What lies in the time asked for is read, cut at both its ends, and a status nobody ended
    /// lasts until the next one. PostgreSQL keeps microseconds: the time is cut no later than it
    /// was asked for, so that a burn rate rule's window which starts there is a full one.
    #[tokio::test]
    async fn only_the_time_asked_for_is_read() -> TestResult {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let [project, up, down, checkout, other] = std::array::from_fn(|_| Uuid::new_v4());
        ensure_project(&pool, project).await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                   "isOperationalState", "priority")
               VALUES ($1, 1, $3, 'Operational', 'operational', '#22c55e', true, 1),
                      ($2, 1, $3, 'Offline', 'offline', '#ef4444', false, 2)"#,
        )
        .bind(up)
        .bind(down)
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                   "currentMonitorStatusId")
               SELECT id, 1, $2, 'Checkout', id::text, 'Manual', $3 FROM unnest($1::uuid[]) id"#,
        )
        .bind(vec![checkout, other])
        .bind(project)
        .bind(up)
        .execute(&pool)
        .await?;

        let midnight: DateTime<Utc> = "2046-03-15T00:00:00Z".parse()?;
        let hour = |hour: i64| midnight + Duration::hours(hour);
        // A status, the hours it began and was ended in, and whether nothing monitored it.
        let statuses = [
            (checkout, up, 0, Some(2), false),
            (checkout, down, 2, Some(5), false),
            (checkout, up, 5, Some(6), true),
            (checkout, up, 6, None, false),
            (checkout, down, 7, None, false),
            (checkout, up, 9, None, false),
            (other, down, 0, None, false),
        ];
        for (monitor, status, starts_at, ends_at, is_monitoring_off) in statuses {
            sqlx::query(
                r#"INSERT INTO "MonitorStatusTimeline" ("version", "projectId", "monitorId",
                       "monitorStatusId", "startsAt", "endsAt", "isMonitoringOff")
                   VALUES (1, $1, $2, $3, $4, $5, $6)"#,
            )
            .bind(project)
            .bind(monitor)
            .bind(status)
            .bind(hour(starts_at))
            .bind(ends_at.map(hour))
            .bind(is_monitoring_off)
            .execute(&pool)
            .await?;
        }

        let asked_for = (hour(4) + Duration::nanoseconds(789), hour(8));
        let read = read_monitored_time(&pool, &[checkout], asked_for).await?;
        let read: Vec<_> = read
            .into_iter()
            .map(|entry| (entry.status_id, entry.starts_at, entry.ends_at))
            .collect();
        let expected = [(down, 4, 5), (up, 6, 7), (down, 7, 8)]
            .map(|(status, from, to)| (status.to_string(), hour(from), Some(hour(to))));
        assert_eq!(read, expected);
        Ok(())
    }
}
