//! A resource's Error and Fatal log volume well above its own usual rate (Node's
//! `ErrorLogSpikeDetector`).
//!
//! Every service, host, cluster or other resource is judged by its own lines alone: those of the
//! last hour against the usual hour of the day before. What is usual is counted over the hours
//! its logs were seen for, and nothing is said until there are six of them.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{ChParamType, ClickHouseClient, ParamOptions, QuerySettings, Statement};
use ou_telemetry::LOG_SEVERITY_INFERRED_ATTRIBUTE;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::about::{places, Place};
use super::exception_text::{format_count, join_lines, line, plain};
use super::{
    clickhouse_time, to_fixed, DetectorContext, InsightCandidate, InsightDetector, ERROR_LOG_SPIKE,
    SEVERITY_HIGH, SEVERITY_MEDIUM,
};

/// The spike window.
pub const ERROR_LOG_SPIKE_RECENT_WINDOW_MINUTES: i64 = 60;
/// The baseline before it.
pub const ERROR_LOG_SPIKE_BASELINE_WINDOW_HOURS: i64 = 24;
/// The fewest hours of the baseline a resource's logs were seen for before its usual rate is known.
pub const ERROR_LOG_SPIKE_MIN_BASELINE_HOURS: i64 = 6;
/// The fewest Error/Fatal lines in the spike window that count.
pub const ERROR_LOG_SPIKE_MIN_RECENT_COUNT: u64 = 100;
/// Recent against usual that counts as a spike.
pub const ERROR_LOG_SPIKE_MIN_MULTIPLIER: f64 = 3.0;
/// A spike this steep is High.
pub const ERROR_LOG_SPIKE_HIGH_SEVERITY_MULTIPLIER: f64 = 10.0;
/// The most resources one scan tells a spike of, those with the most lines first.
pub const ERROR_LOG_SPIKE_CANDIDATE_LIMIT: u64 = 25;
/// The severities that are errors (OpenTelemetry's names).
pub const ERROR_LOG_SEVERITIES: [&str; 2] = ["Error", "Fatal"];

/// How far the last hour's error lines are above the usual.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ErrorLogSpike {
    /// Recent against `max(usual, 1)` an hour.
    multiplier: f64,
    /// `High` from [`ERROR_LOG_SPIKE_HIGH_SEVERITY_MULTIPLIER`].
    severity: &'static str,
    /// The baseline's lines an hour.
    baseline_hourly_average: f64,
}

/// The spike that `recent` lines are after `prior` lines in the `hours_seen` before them: none
/// when they are too few, near the usual, or when too few hours were seen to know what that is.
/// The multiplier to reach is raised by `sensitivity_multiplier` (the detector's tuning), when
/// that is above 1.
fn evaluate_error_log_spike(
    recent: u64,
    prior: u64,
    hours_seen: i64,
    sensitivity_multiplier: f64,
) -> Option<ErrorLogSpike> {
    if recent < ERROR_LOG_SPIKE_MIN_RECENT_COUNT || hours_seen < ERROR_LOG_SPIKE_MIN_BASELINE_HOURS
    {
        return None;
    }
    let sensitivity = if sensitivity_multiplier.is_finite() && sensitivity_multiplier > 1.0 {
        sensitivity_multiplier
    } else {
        1.0
    };
    let baseline_hourly_average = prior as f64 / hours_seen as f64;
    let multiplier = recent as f64 / baseline_hourly_average.max(1.0);
    (multiplier >= ERROR_LOG_SPIKE_MIN_MULTIPLIER * sensitivity).then_some(ErrorLogSpike {
        multiplier,
        severity: if multiplier >= ERROR_LOG_SPIKE_HIGH_SEVERITY_MULTIPLIER {
            SEVERITY_HIGH
        } else {
            SEVERITY_MEDIUM
        },
        baseline_hourly_average,
    })
}

/// One resource's Error/Fatal lines.
#[derive(Debug, Clone, Deserialize)]
struct ErrorLines {
    /// The resource's id, or the project's own on lines that name none.
    entity: String,
    /// The last hour's.
    #[serde(deserialize_with = "ou_db_ch::de_u64_from_str_or_num")]
    recent: u64,
    /// Those of the 24 hours before it.
    #[serde(deserialize_with = "ou_db_ch::de_u64_from_str_or_num")]
    prior: u64,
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

/// The lines of each resource whose last hour can be a spike: enough of them, and well above the
/// rate they would have over the whole day before.
async fn read_risen_lines(
    clickhouse: &ClickHouseClient,
    ctx: &DetectorContext<'_>,
    recent_start: DateTime<Utc>,
) -> Result<Vec<ErrorLines>, String> {
    let start = recent_start - ChronoDuration::hours(ERROR_LOG_SPIKE_BASELINE_WINDOW_HOURS);
    let recent_start = clickhouse_time(recent_start);
    let mut statement = Statement::new();
    statement
        .push_sql("SELECT toString(primaryEntityId) AS entity, countIf(time >= ")
        .push_param(ChParamType::DateTime64, recent_start.clone())
        .push_sql(") AS recent, countIf(time < ")
        .push_param(ChParamType::DateTime64, recent_start)
        .push_sql(") AS prior FROM LogItemV3 WHERE projectId = ")
        .push_param(ChParamType::String, ctx.project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(start))
        .push_sql(" AND time < ")
        .push_param(ChParamType::DateTime64, clickhouse_time(ctx.now))
        .push_sql(" AND retentionDate >= now()");
    push_error_severities(&mut statement);
    statement.push_sql(&format!(
        " GROUP BY entity HAVING recent >= {ERROR_LOG_SPIKE_MIN_RECENT_COUNT} \
         AND recent * {ERROR_LOG_SPIKE_BASELINE_WINDOW_HOURS} >= prior * {ERROR_LOG_SPIKE_MIN_MULTIPLIER} \
         ORDER BY recent DESC, entity LIMIT {ERROR_LOG_SPIKE_CANDIDATE_LIMIT}"
    ));
    clickhouse
        .query_statement_rows(&statement, &QuerySettings::default())
        .await
        .map_err(|error| error.to_string())
}

#[derive(Debug, Deserialize)]
struct FirstLogRow {
    entity: String,
    /// The minute its first log is from, counted from 1970.
    #[serde(deserialize_with = "ou_db_ch::de_u64_from_str_or_num")]
    minute: u64,
}

/// For how many whole hours before `recent_start`, a day at most, logs of each of `entities` were
/// seen: of any severity, so that a resource which never logged an error is no new one.
async fn read_hours_seen(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    entities: &[String],
    recent_start: DateTime<Utc>,
) -> Result<HashMap<String, i64>, String> {
    let mut statement = Statement::new();
    // The hour of the day is worked back from the stored number: Monday's are past 231.
    statement
        .push_sql(
            "SELECT toString(primaryEntityId) AS entity, \
             min(toUInt32(toDate(day)) * 1440 + (((hourOfWeek + 24) % 256) % 24) * 60 + minuteOfHour) AS minute \
             FROM LogCountBaseline WHERE projectId = ",
        )
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND primaryEntityId IN ")
        .push_text_array_param(entities, ParamOptions::plain())
        .push_sql(" GROUP BY entity");
    let rows: Vec<FirstLogRow> = clickhouse
        .query_statement_rows(&statement, &QuerySettings::default())
        .await
        .map_err(|error| error.to_string())?;
    let until = recent_start.timestamp() / 60;
    Ok(rows
        .into_iter()
        .map(|row| {
            let minutes = until - i64::try_from(row.minute).unwrap_or(i64::MAX);
            let hours = (minutes / 60).clamp(0, ERROR_LOG_SPIKE_BASELINE_WINDOW_HOURS);
            (row.entity, hours)
        })
        .collect())
}

/// The insight of a spike in `place`, or in what is only known by the id its lines carry.
fn error_log_spike_candidate(
    project_id: Uuid,
    lines: &ErrorLines,
    hours_seen: i64,
    spike: &ErrorLogSpike,
    place: Option<&Place>,
) -> InsightCandidate {
    let resource_id = Uuid::parse_str(&lines.entity).ok();
    let service_name = match place {
        Some(place) => Some(place.name.clone()),
        None if resource_id == Some(project_id) => None,
        None => Some(lines.entity.clone()),
    };
    let multiplier = to_fixed(spike.multiplier, 1);
    let mut detail = vec![plain("**Error-log spike detected**"), plain("")];
    if let Some(place) = place {
        detail.push(line(
            &["- ", ": ", ""],
            &[place.kind_in_words(), &place.name],
        ));
    }
    detail.push(line(
        &["- Error/Fatal logs in the last ", " minutes: ", ""],
        &[
            &ERROR_LOG_SPIKE_RECENT_WINDOW_MINUTES.to_string(),
            &format_count(lines.recent as f64),
        ],
    ));
    detail.push(line(
        &["- Baseline: ", "/hour over the prior ", "h (", " total)"],
        &[
            &to_fixed(spike.baseline_hourly_average, 2),
            &hours_seen.to_string(),
            &format_count(lines.prior as f64),
        ],
    ));
    detail.push(line(&["- Spike multiplier: ", "x"], &[&multiplier]));
    InsightCandidate {
        insight_type: ERROR_LOG_SPIKE,
        fingerprint: format!("error-log-spike:{}", lines.entity),
        title: format!(
            "Error-log spike: {multiplier}x normal volume in {}",
            service_name
                .as_deref()
                .unwrap_or("logs that name no service")
        ),
        detail_markdown: join_lines(&detail),
        severity: spike.severity,
        evidence: json!({
            "logSpike": {
                "recentErrorCount": lines.recent,
                "baselineHourlyAverage": spike.baseline_hourly_average,
                "spikeMultiplier": spike.multiplier,
                "windowMinutes": ERROR_LOG_SPIKE_RECENT_WINDOW_MINUTES,
            }
        }),
        service_name,
        resource_id,
        telemetry_service_id: place.and_then(Place::service_id),
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: None,
    }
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
        let Some(clickhouse) = ctx.clickhouse else {
            return Err("no telemetry database to read logs from".to_string());
        };
        let recent_start = ctx.now - ChronoDuration::minutes(ERROR_LOG_SPIKE_RECENT_WINDOW_MINUTES);
        let risen = read_risen_lines(clickhouse, ctx, recent_start).await?;
        if risen.is_empty() {
            return Ok(Vec::new());
        }
        let entities: Vec<String> = risen.iter().map(|lines| lines.entity.clone()).collect();
        let hours_seen =
            read_hours_seen(clickhouse, ctx.project_id, &entities, recent_start).await?;
        let id_of = |entity: &str| Uuid::parse_str(entity).ok();
        let ids: Vec<Uuid> = entities.iter().filter_map(|entity| id_of(entity)).collect();
        let places = places(ctx.pool, ctx.project_id, &ids).await;
        Ok(risen
            .iter()
            .filter_map(|lines| {
                let hours = hours_seen.get(&lines.entity).copied().unwrap_or(0);
                let sensitivity = ctx.sensitivity_multiplier;
                let spike =
                    evaluate_error_log_spike(lines.recent, lines.prior, hours, sensitivity)?;
                let place = id_of(&lines.entity).and_then(|id| places.get(&id));
                Some(error_log_spike_candidate(
                    ctx.project_id,
                    lines,
                    hours,
                    &spike,
                    place,
                ))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: Uuid = Uuid::from_u128(0x18911);

    fn severity(recent: u64, prior: u64, hours: i64, sensitivity: f64) -> Option<&'static str> {
        evaluate_error_log_spike(recent, prior, hours, sensitivity).map(|spike| spike.severity)
    }

    #[test]
    fn a_log_spike_is_a_hundred_lines_three_times_the_usual_rate() {
        let (medium, high) = (Some(SEVERITY_MEDIUM), Some(SEVERITY_HIGH));
        for (recent, prior, told) in [
            (99, 0, None),
            (100, 0, high),
            // 50 an hour usually.
            (149, 1200, None),
            (150, 1200, medium),
            (499, 1200, medium),
            (500, 1200, high),
        ] {
            assert_eq!(severity(recent, prior, 24, 1.0), told, "{recent}/{prior}");
        }
    }

    #[test]
    fn what_is_usual_is_counted_over_the_hours_that_were_seen_six_at_least() {
        // A steady 300 lines an hour are no spike, however short they are known.
        for (hours, prior) in (0..=24).zip((0..).step_by(300)) {
            assert_eq!(severity(300, prior, hours, 1.0), None, "{hours} hours");
        }
        assert_eq!(severity(900, 0, 5, 1.0), None);
        assert_eq!(severity(900, 0, 6, 1.0), Some(SEVERITY_HIGH));
        let spike = evaluate_error_log_spike(900, 1800, 6, 1.0);
        let usual_and_times = spike.map(|spike| (spike.baseline_hourly_average, spike.multiplier));
        assert_eq!(usual_and_times, Some((300.0, 3.0)));
    }

    #[test]
    fn a_detector_held_to_a_higher_bar_needs_a_bigger_spike() {
        // 150 against 50 an hour is 3x: a spike at the baseline bar, not at one and a half times
        // it, where 4.5x is.
        assert_eq!(severity(150, 1200, 24, 1.5), None);
        assert_eq!(severity(225, 1200, 24, 1.5), Some(SEVERITY_MEDIUM));
        // A bar below 1, or none, is the baseline's.
        assert_eq!(severity(150, 1200, 24, 0.5), Some(SEVERITY_MEDIUM));
        assert_eq!(severity(150, 1200, 24, f64::NAN), Some(SEVERITY_MEDIUM));
    }

    /// What 1200 lines after 60 in eight hours are filed as.
    fn filed(entity: &str, place: Option<&Place>) -> Result<InsightCandidate, &'static str> {
        let lines = ErrorLines {
            entity: entity.to_string(),
            recent: 1200,
            prior: 60,
        };
        let spike = evaluate_error_log_spike(lines.recent, lines.prior, 8, 1.0)
            .ok_or("1200 lines after 60 are a spike")?;
        Ok(error_log_spike_candidate(PROJECT, &lines, 8, &spike, place))
    }

    fn place(kind: &str, name: &str) -> Place {
        Place {
            id: Uuid::from_u128(7),
            kind: kind.to_string(),
            name: name.to_string(),
            known_since: DateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn a_spike_is_told_of_the_service_whose_lines_rose() -> Result<(), &'static str> {
        let api = place("Service", "api");
        let insight = filed(&api.id.to_string(), Some(&api))?;
        assert_eq!(insight.fingerprint, format!("error-log-spike:{}", api.id));
        assert_eq!(
            insight.title,
            "Error-log spike: 160.0x normal volume in api"
        );
        assert_eq!(insight.severity, SEVERITY_HIGH);
        assert_eq!(insight.service_name.as_deref(), Some("api"));
        assert_eq!(insight.resource_id, Some(api.id));
        assert_eq!(insight.telemetry_service_id, Some(api.id));
        assert_eq!(
            insight.detail_markdown,
            "**Error-log spike detected**\n\n- Service: api\n- Error/Fatal logs in the last 60 minutes: 1,200\n- Baseline: 7.50/hour over the prior 8h (60 total)\n- Spike multiplier: 160.0x"
        );
        assert_eq!(
            insight.evidence,
            json!({ "logSpike": {
                "recentErrorCount": 1200,
                "baselineHourlyAverage": 7.5,
                "spikeMultiplier": 160.0,
                "windowMinutes": 60,
            } })
        );
        Ok(())
    }

    #[test]
    fn a_spike_in_a_cluster_is_that_of_no_service_whatever_it_is_called() -> Result<(), &'static str>
    {
        let cloud = place("OpenStackCloud", "nova-api");
        let insight = filed(&cloud.id.to_string(), Some(&cloud))?;
        assert_eq!(insight.service_name.as_deref(), Some("nova-api"));
        assert_eq!(insight.resource_id, Some(cloud.id));
        assert_eq!(insight.telemetry_service_id, None);
        assert!(insight.is_about_no_service());
        assert!(insight
            .detail_markdown
            .contains("\n- OpenStack Cloud: nova-api\n"));
        Ok(())
    }

    #[test]
    fn a_spike_in_what_nobody_knows_says_the_id_and_one_in_logs_of_nothing_says_that(
    ) -> Result<(), &'static str> {
        let gone = Uuid::from_u128(9).to_string();
        let insight = filed(&gone, None)?;
        assert_eq!(insight.service_name.as_deref(), Some(gone.as_str()));
        assert_eq!(insight.resource_id, Some(Uuid::from_u128(9)));
        assert_eq!(insight.telemetry_service_id, None);

        let insight = filed(&PROJECT.to_string(), None)?;
        assert_eq!(
            insight.title,
            "Error-log spike: 160.0x normal volume in logs that name no service"
        );
        assert_eq!(insight.service_name, None);
        assert_eq!(insight.resource_id, Some(PROJECT));
        Ok(())
    }
}
