//! A project's Error and Fatal log volume well above its own usual rate (Node's
//! `ErrorLogSpikeDetector`).
//!
//! Two reads, as Node's: the project's Error/Fatal lines in 5-minute buckets over the last
//! 25 hours, split into the last hour and the 24 before it; only when that is a spike, the
//! services with the most of the last hour's lines.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{ChParamType, QuerySettings, Statement};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_telemetry::LOG_SEVERITY_INFERRED_ATTRIBUTE;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::{
    clickhouse_time, service_name_of, to_fixed, DetectorContext, InsightCandidate, InsightDetector,
    ERROR_LOG_SPIKE, SEVERITY_HIGH, SEVERITY_MEDIUM,
};

/// The spike window.
pub const ERROR_LOG_SPIKE_RECENT_WINDOW_MINUTES: i64 = 60;
/// The baseline before it.
pub const ERROR_LOG_SPIKE_BASELINE_WINDOW_HOURS: i64 = 24;
/// The fewest Error/Fatal lines in the spike window that count.
pub const ERROR_LOG_SPIKE_MIN_RECENT_COUNT: u64 = 100;
/// Recent against usual that counts as a spike.
pub const ERROR_LOG_SPIKE_MIN_MULTIPLIER: f64 = 3.0;
/// A spike this steep is High.
pub const ERROR_LOG_SPIKE_HIGH_SEVERITY_MULTIPLIER: f64 = 10.0;
/// The buckets the windows are split on.
pub const ERROR_LOG_SPIKE_HISTOGRAM_BUCKET_MINUTES: i64 = 5;
/// The most services one spike names.
pub const ERROR_LOG_SPIKE_MAX_ATTRIBUTED_SERVICES: u64 = 3;
/// The severities that are errors (OpenTelemetry's names).
pub const ERROR_LOG_SEVERITIES: [&str; 2] = ["Error", "Fatal"];

/// Whether the last hour's error lines are a spike.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ErrorLogSpikeDecision {
    /// Recent at least [`ERROR_LOG_SPIKE_MIN_RECENT_COUNT`] and at least
    /// [`ERROR_LOG_SPIKE_MIN_MULTIPLIER`] times usual, that times the detector's tuning.
    pub is_spike: bool,
    /// Recent against `max(usual, 1)` an hour.
    pub multiplier: f64,
    /// `High` from [`ERROR_LOG_SPIKE_HIGH_SEVERITY_MULTIPLIER`].
    pub severity: &'static str,
    /// The last hour's lines.
    pub recent_count: u64,
    /// The baseline window's lines an hour.
    pub baseline_hourly_average: f64,
}

/// Node's `ErrorLogSpikeDetector.evaluateSpike`: the multiplier to reach is raised by
/// `sensitivity_multiplier` (the detector's tuning), when that is above 1.
pub fn evaluate_error_log_spike(
    recent_count: u64,
    prior_window_count: u64,
    sensitivity_multiplier: f64,
) -> ErrorLogSpikeDecision {
    let sensitivity = if sensitivity_multiplier.is_finite() && sensitivity_multiplier > 1.0 {
        sensitivity_multiplier
    } else {
        1.0
    };
    let baseline_hourly_average =
        prior_window_count as f64 / ERROR_LOG_SPIKE_BASELINE_WINDOW_HOURS as f64;
    let multiplier = recent_count as f64 / baseline_hourly_average.max(1.0);
    ErrorLogSpikeDecision {
        is_spike: recent_count >= ERROR_LOG_SPIKE_MIN_RECENT_COUNT
            && multiplier >= ERROR_LOG_SPIKE_MIN_MULTIPLIER * sensitivity,
        multiplier,
        severity: if multiplier >= ERROR_LOG_SPIKE_HIGH_SEVERITY_MULTIPLIER {
            SEVERITY_HIGH
        } else {
            SEVERITY_MEDIUM
        },
        recent_count,
        baseline_hourly_average,
    }
}

/// The dedupe key: one per service the spike was in, or the project's.
pub fn error_log_spike_fingerprint(service_id: Option<&str>) -> String {
    format!("error-log-spike:{}", service_id.unwrap_or("project"))
}

#[derive(Debug, Deserialize)]
struct SplitCountsRow {
    #[serde(deserialize_with = "ou_db_ch::de_u64_from_str_or_num")]
    recent: u64,
    #[serde(deserialize_with = "ou_db_ch::de_u64_from_str_or_num")]
    prior: u64,
}

#[derive(Debug, Deserialize)]
struct TopItemRow {
    val: String,
    #[serde(deserialize_with = "ou_db_ch::de_u64_from_str_or_num")]
    cnt: u64,
}

fn push_error_severities(statement: &mut Statement) {
    statement.push_sql(" AND severityText IN (");
    for (index, severity) in ERROR_LOG_SEVERITIES.iter().enumerate() {
        if index > 0 {
            statement.push_sql(", ");
        }
        statement.push_param(ChParamType::String, *severity);
    }
    statement.push_sql(&format!(
        ") AND NOT (has(attributeKeys, '{LOG_SEVERITY_INFERRED_ATTRIBUTE}') \
         AND lowerUTF8(attributes['{LOG_SEVERITY_INFERRED_ATTRIBUTE}']) = 'true')"
    ));
}

/// The project's Error/Fatal lines from `start` to `now`, by minute as Node's histogram
/// reads them, split on whether their 5-minute bucket starts before `recent_start` (a bucket
/// straddling it counts as prior, as Node's `splitHistogram` counts it).
async fn read_split_counts(
    ctx: &DetectorContext<'_>,
    start: DateTime<Utc>,
    recent_start: DateTime<Utc>,
) -> Result<(u64, u64), String> {
    let Some(clickhouse) = ctx.clickhouse else {
        return Err("no telemetry database to read logs from".to_string());
    };
    let recent_start = clickhouse_time(recent_start);
    let mut statement = Statement::new();
    statement
        .push_sql("SELECT countIf(toStartOfInterval(time, INTERVAL ")
        .push_sql(&ERROR_LOG_SPIKE_HISTOGRAM_BUCKET_MINUTES.to_string())
        .push_sql(" MINUTE) >= ")
        .push_param(ChParamType::DateTime64, recent_start.clone())
        .push_sql(") AS recent, countIf(toStartOfInterval(time, INTERVAL ")
        .push_sql(&ERROR_LOG_SPIKE_HISTOGRAM_BUCKET_MINUTES.to_string())
        .push_sql(" MINUTE) < ")
        .push_param(ChParamType::DateTime64, recent_start)
        .push_sql(") AS prior FROM LogItemV3 WHERE projectId = ")
        .push_param(ChParamType::String, ctx.project_id.to_string())
        .push_sql(" AND toStartOfInterval(time, INTERVAL 1 MINUTE) >= toStartOfInterval(")
        .push_param(ChParamType::DateTime64, clickhouse_time(start))
        .push_sql(", INTERVAL 1 MINUTE) AND toStartOfInterval(time, INTERVAL 1 MINUTE) < ")
        .push_param(ChParamType::DateTime64, clickhouse_time(ctx.now));
    push_error_severities(&mut statement);
    let rows: Vec<SplitCountsRow> = clickhouse
        .query_statement_rows(&statement, &QuerySettings::default())
        .await
        .map_err(|error| error.to_string())?;
    Ok(rows
        .first()
        .map(|row| (row.recent, row.prior))
        .unwrap_or((0, 0)))
}

/// The entities with the most Error/Fatal lines from `start` to `now` (Node's
/// `LogAggregationService.getAnalyticsTopList` grouped by `primaryEntityId`).
async fn read_top_entities(
    ctx: &DetectorContext<'_>,
    start: DateTime<Utc>,
) -> Result<Vec<(String, u64)>, String> {
    let Some(clickhouse) = ctx.clickhouse else {
        return Err("no telemetry database to read logs from".to_string());
    };
    let mut statement = Statement::new();
    statement
        .push_sql("SELECT toString(primaryEntityId) AS val, count() AS cnt FROM LogItemV3 WHERE projectId = ")
        .push_param(ChParamType::String, ctx.project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(start))
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(ctx.now))
        .push_sql(" AND retentionDate >= now()");
    push_error_severities(&mut statement);
    statement
        .push_sql(" GROUP BY val ORDER BY cnt DESC LIMIT ")
        .push_param(
            ChParamType::UInt64,
            ERROR_LOG_SPIKE_MAX_ATTRIBUTED_SERVICES.to_string(),
        );
    let rows: Vec<TopItemRow> = clickhouse
        .query_statement_rows(&statement, &QuerySettings::default())
        .await
        .map_err(|error| error.to_string())?;
    Ok(rows
        .into_iter()
        .filter(|row| !row.val.is_empty())
        .map(|row| (row.val, row.cnt))
        .collect())
}

/// A service the spike's lines came from.
#[derive(Debug, Clone, PartialEq)]
pub struct ErrorLogSpikeService {
    /// The entity id the lines carry.
    pub entity_id: String,
    /// Its service's name, or the id when it is no service of the project.
    pub service_name: String,
    /// The id, when it is a service's.
    pub service_id: Option<Uuid>,
    /// Its Error/Fatal lines in the last hour.
    pub count: u64,
}

/// What an error-log spike's insight says (Node's detail lines).
pub fn build_error_log_spike_detail(
    decision: &ErrorLogSpikeDecision,
    prior_count: u64,
    services: &[ErrorLogSpikeService],
) -> String {
    let mut lines = vec![
        "**Error-log spike detected**".to_string(),
        String::new(),
        format!(
            "- Error/Fatal logs in the last {ERROR_LOG_SPIKE_RECENT_WINDOW_MINUTES} minutes: {}",
            decision.recent_count
        ),
        format!(
            "- Baseline: {}/hour over the prior {ERROR_LOG_SPIKE_BASELINE_WINDOW_HOURS}h ({prior_count} total)",
            to_fixed(decision.baseline_hourly_average, 2)
        ),
        format!("- Spike multiplier: {}x", to_fixed(decision.multiplier, 1)),
    ];
    if !services.is_empty() {
        lines.push(String::new());
        lines.push("Top contributing services in the spike window:".to_string());
        for service in services {
            let count = service.count.to_string();
            lines.push(
                FeedMarkdown::template(
                    &["- ", ": ", " error logs"],
                    &[
                        MarkdownArg::Text(&service.service_name),
                        MarkdownArg::Text(&count),
                    ],
                )
                .into_string(),
            );
        }
    }
    lines.join("\n")
}

/// The candidates of one spike: one a service that had its lines, or one for the project
/// when none could be named (Node's `ErrorLogSpikeDetector.detect`).
pub fn error_log_spike_candidates(
    decision: &ErrorLogSpikeDecision,
    prior_count: u64,
    services: &[ErrorLogSpikeService],
) -> Vec<InsightCandidate> {
    let detail_markdown = build_error_log_spike_detail(decision, prior_count, services);
    let evidence = json!({
        "logSpike": {
            "recentErrorCount": decision.recent_count,
            "baselineHourlyAverage": decision.baseline_hourly_average,
            "spikeMultiplier": decision.multiplier,
            "windowMinutes": ERROR_LOG_SPIKE_RECENT_WINDOW_MINUTES,
            "topServices": services
                .iter()
                .map(|service| json!({ "serviceName": service.service_name, "count": service.count }))
                .collect::<Vec<_>>(),
        }
    });
    let multiplier = to_fixed(decision.multiplier, 1);

    if services.is_empty() {
        return vec![InsightCandidate {
            insight_type: ERROR_LOG_SPIKE,
            fingerprint: error_log_spike_fingerprint(None),
            title: format!("Error-log spike: {multiplier}x normal volume across the project"),
            detail_markdown,
            severity: decision.severity,
            evidence,
            service_name: None,
            telemetry_service_id: None,
            telemetry_exception_id: None,
            trace_id: None,
            metric_name: None,
        }];
    }

    services
        .iter()
        .map(|service| InsightCandidate {
            insight_type: ERROR_LOG_SPIKE,
            fingerprint: error_log_spike_fingerprint(Some(&service.entity_id)),
            title: format!(
                "Error-log spike: {multiplier}x normal volume in {}",
                service.service_name
            ),
            detail_markdown: detail_markdown.clone(),
            severity: decision.severity,
            evidence: evidence.clone(),
            service_name: Some(service.service_name.clone()),
            telemetry_service_id: service.service_id,
            telemetry_exception_id: None,
            trace_id: None,
            metric_name: None,
        })
        .collect()
}

/// Node's `ErrorLogSpikeDetector`. Reads the project's logs in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct ErrorLogSpikeDetector;

#[async_trait]
impl InsightDetector for ErrorLogSpikeDetector {
    fn insight_type(&self) -> &'static str {
        ERROR_LOG_SPIKE
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let recent_start = ctx.now - ChronoDuration::minutes(ERROR_LOG_SPIKE_RECENT_WINDOW_MINUTES);
        let baseline_start =
            recent_start - ChronoDuration::hours(ERROR_LOG_SPIKE_BASELINE_WINDOW_HOURS);

        let (recent, prior) = read_split_counts(ctx, baseline_start, recent_start).await?;
        let decision = evaluate_error_log_spike(recent, prior, ctx.sensitivity_multiplier);
        if !decision.is_spike {
            return Ok(Vec::new());
        }

        let mut services = Vec::new();
        for (entity_id, count) in read_top_entities(ctx, recent_start).await? {
            let service = match Uuid::parse_str(&entity_id) {
                Ok(id) => service_name_of(ctx.pool, id).await.map(|name| (name, id)),
                Err(_) => None,
            };
            services.push(match service {
                Some((service_name, id)) => ErrorLogSpikeService {
                    entity_id,
                    service_name,
                    service_id: Some(id),
                    count,
                },
                None => ErrorLogSpikeService {
                    service_name: entity_id.clone(),
                    entity_id,
                    service_id: None,
                    count,
                },
            });
        }
        Ok(error_log_spike_candidates(&decision, prior, &services))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_spike_is_a_hundred_lines_three_times_the_usual_rate() {
        assert!(!evaluate_error_log_spike(99, 0, 1.0).is_spike);
        let spike = evaluate_error_log_spike(100, 0, 1.0);
        assert!(spike.is_spike);
        assert_eq!(spike.severity, SEVERITY_HIGH);
        // 50 an hour usually: 150 is 3x (Medium), 149 is not a spike.
        assert_eq!(
            evaluate_error_log_spike(150, 1200, 1.0).severity,
            SEVERITY_MEDIUM
        );
        assert!(evaluate_error_log_spike(150, 1200, 1.0).is_spike);
        assert!(!evaluate_error_log_spike(149, 1200, 1.0).is_spike);
    }

    #[test]
    fn a_detector_held_to_a_higher_bar_needs_a_bigger_spike() {
        // 150 against 50 an hour is 3x: a spike at the baseline bar, not at one and a half times
        // it, where 4.5x is.
        assert!(!evaluate_error_log_spike(150, 1200, 1.5).is_spike);
        assert!(evaluate_error_log_spike(225, 1200, 1.5).is_spike);
        // A bar below 1, or none, is the baseline's.
        assert!(evaluate_error_log_spike(150, 1200, 0.5).is_spike);
        assert!(evaluate_error_log_spike(150, 1200, f64::NAN).is_spike);
    }

    #[test]
    fn a_spike_files_one_insight_a_service_or_one_for_the_project() {
        let decision = evaluate_error_log_spike(400, 240, 1.0);
        let project = error_log_spike_candidates(&decision, 240, &[]);
        assert_eq!(project.len(), 1);
        assert_eq!(project[0].fingerprint, "error-log-spike:project");
        assert_eq!(
            project[0].title,
            "Error-log spike: 40.0x normal volume across the project"
        );

        let service_id = Uuid::from_u128(7);
        let services = [
            ErrorLogSpikeService {
                entity_id: service_id.to_string(),
                service_name: "api".to_string(),
                service_id: Some(service_id),
                count: 300,
            },
            ErrorLogSpikeService {
                entity_id: "host-1".to_string(),
                service_name: "host-1".to_string(),
                service_id: None,
                count: 100,
            },
        ];
        let candidates = error_log_spike_candidates(&decision, 240, &services);
        assert_eq!(candidates.len(), 2);
        assert_eq!(
            candidates[0].fingerprint,
            format!("error-log-spike:{service_id}")
        );
        assert_eq!(candidates[0].telemetry_service_id, Some(service_id));
        assert_eq!(candidates[1].telemetry_service_id, None);
        assert_eq!(
            candidates[0].detail_markdown,
            "**Error-log spike detected**\n\n- Error/Fatal logs in the last 60 minutes: 400\n- Baseline: 10.00/hour over the prior 24h (240 total)\n- Spike multiplier: 40.0x\n\nTop contributing services in the spike window:\n- api: 300 error logs\n- host-1: 100 error logs"
        );
        assert_eq!(
            candidates[0].evidence["logSpike"]["topServices"][1]["count"],
            100
        );
    }
}
