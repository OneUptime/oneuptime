//! Reads the earlier weeks of an Exceptions monitor with its own query
//! (`ExceptionLearnedBaselineUtil.read`), and since when its history says anything.

use super::exception_history::{earlier_weeks, ExceptionBaseline, HistoryWeek};
use super::kept_reads::KeptReads;
use crate::infra_scoping::ch_ts;
use crate::telemetry_monitor::json_f64;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use ou_telemetry::{
    effective_telemetry_retention_max_days, resolve_telemetry_retention_days, TelemetryPillar,
};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// A read has its whole answer within this time and this many rows, or none.
const READ_LIMITS: &str = "SETTINGS max_execution_time = 45, timeout_overflow_mode = 'throw', \
     max_result_rows = 500000, result_overflow_mode = 'throw'";

const KEPT_FOR: Duration = Duration::from_secs(3_600);

/// When a project was created, how many days it keeps its telemetry, what it keeps for other
/// spans of time, and the most it may keep.
type ProjectRetention = (
    Option<DateTime<Utc>>,
    Option<i32>,
    Option<Value>,
    Option<i32>,
);

/// What is normal for the exceptions of the earlier weeks, by what was read of them.
pub(crate) type KeptExceptions = KeptReads<ExceptionBaseline>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum HistoryError {
    #[error(transparent)]
    ClickHouse(#[from] ClickHouseError),
    #[error(transparent)]
    Postgres(#[from] sqlx::Error),
}

/// What an Exceptions monitor counts, as its earlier weeks are read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CountedExceptions<'a> {
    pub(crate) project_id: Uuid,
    /// None for a monitor of the whole project.
    pub(crate) service_ids: &'a [String],
    /// The project and the monitor's filters, without the time.
    pub(crate) filters: &'a str,
    /// The resolved and archived exceptions it leaves out, by fingerprint.
    pub(crate) left_out: &'a HashSet<String>,
}

/// Since when a service or a project exists, and how long its exceptions are kept.
type Origin = (Option<DateTime<Utc>>, Option<i32>, Option<Value>);

#[derive(Debug, Clone, Copy)]
pub(crate) struct ExceptionHistory<'a> {
    pub(crate) pool: &'a PgPool,
    pub(crate) clickhouse: &'a ClickHouseClient,
    pub(crate) kept: &'a KeptExceptions,
}

impl ExceptionHistory<'_> {
    /// What is normal for a window of `window_seconds` that ends at `window_end`. `None` for one
    /// of a week or more, which no earlier week can be compared with: it is never judged.
    pub(crate) async fn read(
        &self,
        counted: &CountedExceptions<'_>,
        window_end: DateTime<Utc>,
        window_seconds: i64,
        window_days: u32,
    ) -> Result<Option<ExceptionBaseline>, HistoryError> {
        let window_seconds = window_seconds.max(1);
        let weeks_since = |history_start: DateTime<Utc>| {
            earlier_weeks(window_end, window_seconds, window_days, history_start)
        };
        // The same clock hours are read for an hour, however far the history reaches.
        let Some(newest) = weeks_since(DateTime::UNIX_EPOCH).first().copied() else {
            return Ok(None);
        };
        let mut left_out: Vec<&str> = counted.left_out.iter().map(String::as_str).collect();
        left_out.sort_unstable();
        let key = format!(
            "{}\n{}\n{window_days} {window_seconds} {newest:?}\n{}",
            self.clickhouse.database(),
            counted.filters,
            left_out.join("\n"),
        );
        if let Some(kept) = self.kept.get(&key) {
            return Ok(Some(*kept));
        }
        let weeks = weeks_since(self.history_start(counted, window_end).await?);
        let counts = self.read_weeks(counted, &weeks, window_seconds).await?;
        let baseline = ExceptionBaseline::of(&counts, window_days, window_seconds);
        self.kept.keep(&key, &Arc::new(baseline), 1, KEPT_FOR);
        Ok(Some(baseline))
    }

    /// The count of each window of each week, the empty ones included.
    async fn read_weeks(
        &self,
        counted: &CountedExceptions<'_>,
        weeks: &[HistoryWeek],
        window_seconds: i64,
    ) -> Result<Vec<Vec<f64>>, ClickHouseError> {
        let mut counts: Vec<Vec<f64>> = weeks
            .iter()
            .map(|week| vec![0.0; usize::try_from(week.windows).unwrap_or_default()])
            .collect();
        if weeks.is_empty() {
            return Ok(counts);
        }
        let statement = weeks_statement(counted, weeks, window_seconds);
        for row in self.clickhouse.query_json_rows::<Value>(&statement).await? {
            let fingerprint = row.get("exception").and_then(Value::as_str);
            if fingerprint.is_some_and(|fingerprint| counted.left_out.contains(fingerprint)) {
                continue;
            }
            let number = |name: &str| json_f64(row.get(name));
            let (Some(window), Some(count)) = (number("windowIndex"), number("counted")) else {
                continue;
            };
            let window_ms = window as i64 * window_seconds * 1_000;
            for (week, counts) in weeks.iter().zip(&mut counts) {
                let index = (window_ms - week.start_ms).div_euclid(window_seconds * 1_000);
                let held = usize::try_from(index)
                    .ok()
                    .and_then(|index| counts.get_mut(index));
                if let Some(held) = held {
                    *held += count;
                }
            }
        }
        Ok(counts)
    }

    /// Where silence stops being evidence (`getHistoryStart`): no earlier than the oldest of the
    /// monitor's services existed, and no earlier than their exceptions are still kept, by the
    /// shortest retention among them. Exceptions are kept as the error spans they came with.
    async fn history_start(
        &self,
        counted: &CountedExceptions<'_>,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, sqlx::Error> {
        let project: Option<ProjectRetention> = sqlx::query_as(
            r#"SELECT "createdAt", "defaultTelemetryRetentionInDays",
                          "telemetryRetentionConfig", "maxTelemetryRetentionInDays"
                   FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(counted.project_id)
        .fetch_optional(self.pool)
        .await?;
        let (created_at, project_days, project_config, project_max) = project.unwrap_or_default();
        let server_max: Option<Option<i32>> = sqlx::query_scalar(
            r#"SELECT "maxTelemetryRetentionInDays" FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(self.pool)
        .await?;
        let max_days = effective_telemetry_retention_max_days(
            project_max.map(i64::from),
            server_max.flatten().map(i64::from),
        );
        let retention_of = |days: Option<i32>, config: Option<&Value>| {
            resolve_telemetry_retention_days(
                TelemetryPillar::Traces,
                Some(ERROR_SPANS),
                config,
                days.map(i64::from),
                project_config.as_ref(),
                project_days.map(i64::from),
                max_days,
            )
        };

        let services: Vec<Origin> = if counted.service_ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(
                r#"SELECT "createdAt", "retainTelemetryDataForDays", "telemetryRetentionConfig"
                   FROM "Service"
                   WHERE "projectId" = $1 AND "_id"::text = ANY($2) AND "deletedAt" IS NULL"#,
            )
            .bind(counted.project_id)
            .bind(counted.service_ids)
            .fetch_all(self.pool)
            .await?
        };
        let (existed_since, kept_for) = if services.is_empty() {
            (created_at, retention_of(None, None))
        } else {
            let days = services
                .iter()
                .map(|(_, days, config)| retention_of(*days, config.as_ref()));
            (
                services.iter().filter_map(|(since, ..)| *since).min(),
                days.min().unwrap_or_default(),
            )
        };
        // Nothing says when it began: read as beginning now, so that it is learned first.
        Ok(existed_since
            .unwrap_or(now)
            .max(now - ChronoDuration::days(kept_for)))
    }
}

/// The `byStatus` key of the error spans in a retention setting.
const ERROR_SPANS: &str = "2";

/// The windows something was counted in, by exception when some are to be left out: their list
/// can be longer than a statement may be.
fn weeks_statement(
    counted: &CountedExceptions<'_>,
    weeks: &[HistoryWeek],
    window_seconds: i64,
) -> String {
    let at = |ms: i64| ch_ts(DateTime::from_timestamp_millis(ms).unwrap_or_default());
    let weeks: Vec<String> = weeks
        .iter()
        .map(|week| {
            format!(
                "(time >= {} AND time < {})",
                at(week.start_ms),
                at(week.end_ms(window_seconds))
            )
        })
        .collect();
    let (exception, by_exception) = if counted.left_out.is_empty() {
        ("", "")
    } else {
        (", fingerprint AS exception", ", exception")
    };
    format!(
        "SELECT intDiv(toUnixTimestamp(time), {window_seconds}) AS windowIndex{exception}, \
                count() AS counted \
         FROM ExceptionItemV3 WHERE {} AND ({}) \
         GROUP BY windowIndex{by_exception} {READ_LIMITS}",
        counted.filters,
        weeks.join(" OR "),
    )
}
