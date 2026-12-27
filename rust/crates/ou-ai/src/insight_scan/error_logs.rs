//! A project's Error and Fatal log volume well above its own usual rate (Node's
//! `ErrorLogSpikeDetector`).
//!
//! Two reads, as Node's: the project's Error/Fatal lines in 5-minute buckets over the last
//! 25 hours, split into the last hour and the 24 before it; only when that is a spike, the
//! services with the most of the last hour's lines - or the hosts, clusters and other resources,
//! whose lines come from no service. Each one's insight then counts and names what everybody who
//! reads it may read: a third read has the lines of the resources that are set apart from somebody
//! ([`SetApart`]), and without them, its own excepted, it still has to be a spike.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{ChParamType, ParamOptions, QuerySettings, Statement};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_telemetry::LOG_SEVERITY_INFERRED_ATTRIBUTE;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::about::{places, Place};
use super::{
    clickhouse_time, to_fixed, DetectorContext, InsightCandidate, InsightDetector, SetApart,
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

/// The Error/Fatal lines of the spike window, and of the baseline before it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
pub struct ErrorLogCounts {
    /// The last hour's.
    #[serde(deserialize_with = "ou_db_ch::de_u64_from_str_or_num")]
    pub recent: u64,
    /// The 24 hours' before it.
    #[serde(deserialize_with = "ou_db_ch::de_u64_from_str_or_num")]
    pub prior: u64,
}

#[derive(Debug, Deserialize)]
struct EntityCountsRow {
    val: String,
    #[serde(flatten)]
    counts: ErrorLogCounts,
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

/// The counts of the project's Error/Fatal lines from `start` to `now`, by minute as Node's
/// histogram reads them, split on whether their 5-minute bucket starts before `recent_start` (a
/// bucket straddling it counts as prior, as Node's `splitHistogram` counts it).
fn push_split_counts(
    statement: &mut Statement,
    ctx: &DetectorContext<'_>,
    start: DateTime<Utc>,
    recent_start: DateTime<Utc>,
) {
    let recent_start = clickhouse_time(recent_start);
    statement
        .push_sql("countIf(toStartOfInterval(time, INTERVAL ")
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
    push_error_severities(statement);
}

/// The project's lines in the two windows.
async fn read_split_counts(
    ctx: &DetectorContext<'_>,
    start: DateTime<Utc>,
    recent_start: DateTime<Utc>,
) -> Result<ErrorLogCounts, String> {
    let Some(clickhouse) = ctx.clickhouse else {
        return Err("no telemetry database to read logs from".to_string());
    };
    let mut statement = Statement::new();
    statement.push_sql("SELECT ");
    push_split_counts(&mut statement, ctx, start, recent_start);
    let rows: Vec<ErrorLogCounts> = clickhouse
        .query_statement_rows(&statement, &QuerySettings::default())
        .await
        .map_err(|error| error.to_string())?;
    Ok(rows.first().copied().unwrap_or_default())
}

/// The lines in the two windows of each entity that is set apart from somebody, and of the lines
/// that name none: nothing when none is.
async fn read_counts_set_apart(
    ctx: &DetectorContext<'_>,
    start: DateTime<Utc>,
    recent_start: DateTime<Utc>,
) -> Result<HashMap<String, ErrorLogCounts>, String> {
    if ctx.set_apart.is_empty() {
        return Ok(HashMap::new());
    }
    let Some(clickhouse) = ctx.clickhouse else {
        return Err("no telemetry database to read logs from".to_string());
    };
    let mut entities = ctx.set_apart.ids();
    entities.push(String::new());
    let mut statement = Statement::new();
    statement.push_sql("SELECT toString(primaryEntityId) AS val, ");
    push_split_counts(&mut statement, ctx, start, recent_start);
    statement
        .push_sql(" AND primaryEntityId IN ")
        .push_text_array_param(&entities, ParamOptions::plain())
        .push_sql(" GROUP BY val");
    let rows: Vec<EntityCountsRow> = clickhouse
        .query_statement_rows(&statement, &QuerySettings::default())
        .await
        .map_err(|error| error.to_string())?;
    Ok(rows.into_iter().map(|row| (row.val, row.counts)).collect())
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

/// What the spike's lines came from: a service, or a host, a cluster or another resource.
#[derive(Debug, Clone, PartialEq)]
pub struct ErrorLogSpikeService {
    /// The entity id the lines carry.
    pub entity_id: String,
    /// What that is, when the project still has it.
    pub place: Option<Place>,
    /// Its Error/Fatal lines in the last hour.
    pub count: u64,
}

impl ErrorLogSpikeService {
    /// Its name, or the id of what nobody knows.
    fn name(&self) -> &str {
        match &self.place {
            Some(place) => &place.name,
            None => &self.entity_id,
        }
    }

    /// What it is, when that is no service.
    fn other_than_a_service(&self) -> Option<&Place> {
        let place = self.place.as_ref();
        place.filter(|place| place.service_id().is_none())
    }

    /// What the evidence keeps of it: its kind too, when it is no service.
    fn evidence(&self) -> Value {
        let mut kept = json!({ "serviceName": self.name(), "count": self.count });
        if let Some(place) = self.other_than_a_service() {
            kept["resourceType"] = json!(place.kind);
        }
        kept
    }
}

/// What an error-log spike's insight says (Node's detail lines).
pub fn build_error_log_spike_detail(
    decision: &ErrorLogSpikeDecision,
    prior_count: u64,
    services: &[&ErrorLogSpikeService],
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
            let (name, count) = (MarkdownArg::Text(service.name()), MarkdownArg::Text(&count));
            let line = match service.other_than_a_service() {
                Some(place) => FeedMarkdown::template(
                    &["- ", " (", "): ", " error logs"],
                    &[name, MarkdownArg::Text(place.kind_in_words()), count],
                ),
                None => FeedMarkdown::template(&["- ", ": ", " error logs"], &[name, count]),
            };
            lines.push(line.into_string());
        }
    }
    lines.join("\n")
}

/// The insight of a spike in `about`, or in the project as a whole, naming `services`.
fn error_log_spike_candidate(
    project_id: Uuid,
    about: Option<&ErrorLogSpikeService>,
    decision: &ErrorLogSpikeDecision,
    prior_count: u64,
    services: &[&ErrorLogSpikeService],
) -> InsightCandidate {
    let place = about.map_or_else(
        || "across the project".to_string(),
        |service| format!("in {}", service.name()),
    );
    InsightCandidate {
        insight_type: ERROR_LOG_SPIKE,
        fingerprint: error_log_spike_fingerprint(about.map(|service| service.entity_id.as_str())),
        title: format!(
            "Error-log spike: {}x normal volume {place}",
            to_fixed(decision.multiplier, 1)
        ),
        detail_markdown: build_error_log_spike_detail(decision, prior_count, services),
        severity: decision.severity,
        evidence: json!({
            "logSpike": {
                "recentErrorCount": decision.recent_count,
                "baselineHourlyAverage": decision.baseline_hourly_average,
                "spikeMultiplier": decision.multiplier,
                "windowMinutes": ERROR_LOG_SPIKE_RECENT_WINDOW_MINUTES,
                "topServices": services
                    .iter()
                    .map(|service| service.evidence())
                    .collect::<Vec<_>>(),
            }
        }),
        service_name: about.map(|service| service.name().to_string()),
        resource_id: match about {
            Some(service) => Uuid::parse_str(&service.entity_id).ok(),
            None => Some(project_id),
        },
        telemetry_service_id: about.and_then(|service| service.place.as_ref()?.service_id()),
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: None,
    }
}

/// The candidates of one spike of `total` lines: one a service that had its lines, or one for the
/// project when none could be named (Node's `ErrorLogSpikeDetector.detect`). Each counts the lines
/// of the whole project but those `counts_set_apart` has of the entities set apart, its own
/// excepted, and is filed when that is a spike too.
pub fn error_log_spike_candidates(
    project_id: Uuid,
    total: ErrorLogCounts,
    counts_set_apart: &HashMap<String, ErrorLogCounts>,
    services: &[ErrorLogSpikeService],
    set_apart: &SetApart,
    sensitivity_multiplier: f64,
) -> Vec<InsightCandidate> {
    let candidate = |about: Option<&ErrorLogSpikeService>| {
        let own = about.map(|service| service.entity_id.as_str());
        let told = counts_set_apart
            .iter()
            .filter(|(entity, _)| Some(entity.as_str()) != own)
            .fold(total, |told, (_, counts)| ErrorLogCounts {
                recent: told.recent.saturating_sub(counts.recent),
                prior: told.prior.saturating_sub(counts.prior),
            });
        let decision = evaluate_error_log_spike(told.recent, told.prior, sensitivity_multiplier);
        let named: Vec<&ErrorLogSpikeService> = services
            .iter()
            .filter(|service| {
                Some(service.entity_id.as_str()) == own || !set_apart.has(&service.entity_id)
            })
            .collect();
        decision
            .is_spike
            .then(|| error_log_spike_candidate(project_id, about, &decision, told.prior, &named))
    };
    if services.is_empty() {
        return candidate(None).into_iter().collect();
    }
    services
        .iter()
        .filter_map(|service| candidate(Some(service)))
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

        let total = read_split_counts(ctx, baseline_start, recent_start).await?;
        let sensitivity = ctx.sensitivity_multiplier;
        if !evaluate_error_log_spike(total.recent, total.prior, sensitivity).is_spike {
            return Ok(Vec::new());
        }
        let counts_set_apart = read_counts_set_apart(ctx, baseline_start, recent_start).await?;

        let top = read_top_entities(ctx, recent_start).await?;
        let id_of = |entity_id: &str| Uuid::parse_str(entity_id).ok();
        let ids: Vec<Uuid> = top
            .iter()
            .filter_map(|(entity_id, _)| id_of(entity_id))
            .collect();
        let mut places = places(ctx.pool, ctx.project_id, &ids).await;
        let services: Vec<ErrorLogSpikeService> = top
            .into_iter()
            .map(|(entity_id, count)| ErrorLogSpikeService {
                place: id_of(&entity_id).and_then(|id| places.remove(&id)),
                entity_id,
                count,
            })
            .collect();
        Ok(error_log_spike_candidates(
            ctx.project_id,
            total,
            &counts_set_apart,
            &services,
            ctx.set_apart,
            sensitivity,
        ))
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

    const PROJECT: Uuid = Uuid::from_u128(0x18911);

    /// What is filed where nothing is set apart.
    fn filed(total: ErrorLogCounts, services: &[ErrorLogSpikeService]) -> Vec<InsightCandidate> {
        let (none, open) = (HashMap::new(), SetApart::default());
        error_log_spike_candidates(PROJECT, total, &none, services, &open, 1.0)
    }

    fn lines(recent: u64, prior: u64) -> ErrorLogCounts {
        ErrorLogCounts { recent, prior }
    }

    /// The lines of one resource.
    fn lines_of(kind: &str, id: u128, name: &str, count: u64) -> ErrorLogSpikeService {
        let place = Place {
            id: Uuid::from_u128(id),
            kind: kind.to_string(),
            name: name.to_string(),
        };
        ErrorLogSpikeService {
            entity_id: place.id.to_string(),
            place: Some(place),
            count,
        }
    }

    #[test]
    fn a_spike_files_one_insight_a_service_or_one_for_the_project() {
        let project = filed(lines(400, 240), &[]);
        assert_eq!(project.len(), 1);
        assert_eq!(project[0].fingerprint, "error-log-spike:project");
        assert_eq!(project[0].resource_id, Some(PROJECT));
        assert_eq!(
            project[0].title,
            "Error-log spike: 40.0x normal volume across the project"
        );

        let service_id = Uuid::from_u128(7);
        let services = [
            lines_of("Service", 7, "api", 300),
            ErrorLogSpikeService {
                entity_id: "host-1".to_string(),
                place: None,
                count: 100,
            },
        ];
        let candidates = filed(lines(400, 240), &services);
        assert_eq!(candidates.len(), 2);
        assert_eq!(
            candidates[0].fingerprint,
            format!("error-log-spike:{service_id}")
        );
        assert_eq!(candidates[0].telemetry_service_id, Some(service_id));
        assert_eq!(candidates[1].telemetry_service_id, None);
        assert_eq!(candidates[0].resource_id, Some(service_id));
        // No id tells what this one is about.
        assert_eq!(candidates[1].resource_id, None);
        assert_eq!(
            candidates[0].detail_markdown,
            "**Error-log spike detected**\n\n- Error/Fatal logs in the last 60 minutes: 400\n- Baseline: 10.00/hour over the prior 24h (240 total)\n- Spike multiplier: 40.0x\n\nTop contributing services in the spike window:\n- api: 300 error logs\n- host-1: 100 error logs"
        );
        assert_eq!(
            candidates[0].evidence["logSpike"]["topServices"][1]["count"],
            100
        );
    }

    #[test]
    fn a_spike_in_a_cluster_says_its_name_and_a_service_of_that_name_is_another() {
        let services = [
            lines_of("Service", 1, "nova-api", 300),
            lines_of("OpenStackCloud", 2, "nova-api", 100),
        ];
        let filed = filed(lines(400, 240), &services);
        let title = "Error-log spike: 40.0x normal volume in nova-api";
        for (insight, id) in filed.iter().zip([1, 2]) {
            assert_eq!(insight.title, title);
            assert_eq!(insight.service_name.as_deref(), Some("nova-api"));
            assert_eq!(insight.resource_id, Some(Uuid::from_u128(id)));
            assert!(
                insight.detail_markdown.ends_with(
                    "\n- nova-api: 300 error logs\n- nova-api (OpenStack Cloud): 100 error logs"
                ),
                "{}",
                insight.detail_markdown
            );
            assert_eq!(
                insight.evidence["logSpike"]["topServices"],
                json!([
                    { "serviceName": "nova-api", "count": 300 },
                    { "serviceName": "nova-api", "count": 100, "resourceType": "OpenStackCloud" },
                ])
            );
        }
        let services: Vec<Option<Uuid>> = filed
            .iter()
            .map(|insight| insight.telemetry_service_id)
            .collect();
        assert_eq!(services, [Some(Uuid::from_u128(1)), None]);
        assert!(!filed[0].is_about_no_service());
        assert!(filed[1].is_about_no_service());
    }

    #[test]
    fn an_insight_counts_and_names_the_services_its_readers_read() {
        let service = |id, name, count| lines_of("Service", id, name, count);
        let services = [
            service(1, "api", 500),
            service(2, "payroll", 300),
            service(3, "search", 200),
        ];
        // Of the project's 1000 lines, payroll wrote 300 and a service below the first three 40.
        let set_apart =
            SetApart::of([Uuid::from_u128(2), Uuid::from_u128(4)].map(|id| id.to_string()));
        let counts = HashMap::from([
            (Uuid::from_u128(2).to_string(), lines(300, 24)),
            (Uuid::from_u128(4).to_string(), lines(40, 216)),
        ]);
        let filed = error_log_spike_candidates(
            PROJECT,
            lines(1000, 480),
            &counts,
            &services,
            &set_apart,
            1.0,
        );
        let told: Vec<(&str, &serde_json::Value)> = filed
            .iter()
            .map(|insight| (insight.title.as_str(), &insight.evidence["logSpike"]))
            .collect();
        let (api, payroll) = (told[0].1, told[1].1);
        assert_eq!(told[0].0, "Error-log spike: 66.0x normal volume in api");
        assert_eq!(api["recentErrorCount"], 660);
        assert_eq!(api["baselineHourlyAverage"], 10.0);
        assert_eq!(
            api["topServices"],
            json!([{ "serviceName": "api", "count": 500 }, { "serviceName": "search", "count": 200 }])
        );
        assert_eq!(
            filed[0].detail_markdown,
            "**Error-log spike detected**\n\n- Error/Fatal logs in the last 60 minutes: 660\n- Baseline: 10.00/hour over the prior 24h (240 total)\n- Spike multiplier: 66.0x\n\nTop contributing services in the spike window:\n- api: 500 error logs\n- search: 200 error logs"
        );
        // Whoever reads payroll's insight reads payroll.
        assert_eq!(payroll["recentErrorCount"], 960);
        assert_eq!(payroll["topServices"].as_array().map(Vec::len), Some(3));
        assert_eq!(told[2].1, api);
        assert_eq!(filed.len(), 3);
    }

    #[test]
    fn a_spike_of_a_service_set_apart_is_told_to_its_own_readers() {
        let service = |id, name, count| lines_of("Service", id, name, count);
        let services = [service(1, "payroll", 900), service(2, "api", 100)];
        let set_apart = SetApart::of([Uuid::from_u128(1).to_string()]);
        // Without payroll's lines the project has its usual 100 an hour.
        let counts = HashMap::from([(Uuid::from_u128(1).to_string(), lines(900, 0))]);
        let total = lines(1000, 2400);
        let filed = error_log_spike_candidates(PROJECT, total, &counts, &services, &set_apart, 1.0);
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0].service_name.as_deref(), Some("payroll"));
        assert_eq!(filed[0].evidence["logSpike"]["recentErrorCount"], 1000);

        // The insight of the project as a whole counts none of it.
        let of_the_project =
            |total| error_log_spike_candidates(PROJECT, total, &counts, &[], &set_apart, 1.0);
        assert!(of_the_project(total).is_empty());
        let whole = of_the_project(lines(1300, 2400));
        assert_eq!(whole[0].evidence["logSpike"]["recentErrorCount"], 400);
        assert_eq!(whole[0].evidence["logSpike"]["topServices"], json!([]));
    }
}
