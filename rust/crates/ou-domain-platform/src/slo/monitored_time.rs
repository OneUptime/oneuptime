//! The time a Monitor Uptime SLO is measured by: which status each of its monitors was in, and
//! when. The evaluation, the release check and the monthly report read it here, by the rule the
//! status pages read uptime by ([`read_status_periods`]): the status a monitor is made with counts
//! from its first check, and what something else recorded from its start.

use super::setup::Span;
use crate::pg_store::{failed, ids_of};
use crate::state::{MonitorTimelineEntry, SloRecord};
use crate::PlatformError;
use ou_domain_core::monitor_uptime::{self, read_status_periods};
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ensure_project;
    use chrono::{DateTime, Duration, Utc};

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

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
