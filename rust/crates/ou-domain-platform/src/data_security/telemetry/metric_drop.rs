//! Drop This Metric impact & execution for findings in metric names (Node's
//! `TelemetryMetricDrop.ts`, `MetricNameUsers.ts`, and `TelemetryScrubCoverage.ts` drop helpers
//! at `9d77202ce4e`).
//!
//! Computes how many distinct metrics written by the service in the last 24 hours match the
//! data type's Drop rule regex (from `MetricItemAggMV1m`, never exposing metric names), lists
//! every monitor, dashboard widget, Metric SLO, and recording rule (following output metric
//! chains) reading them (naming only what the caller may read and counting hidden ones), and
//! creates the `MetricPipelineRule(ruleType="Drop")` when `confirmDataLoss == true`.

use super::scanner::{
    append_owners_in, append_where, read_text, TelemetryReadWindow, TelemetrySampleSource,
};
use super::scrub_it::{
    cut_text, read_finding_service_id, read_telemetry_finding_for_caller,
    DATA_SECURITY_SCRUB_RULE_NAME_PREFIX, MAX_METRIC_RULE_NAME_LENGTH, MAX_RULE_DESCRIPTION_LENGTH,
};
use crate::data_security::jobs::queue_evaluation;
use crate::data_security::scrub_pattern_of_data_type::build_scrub_pattern_for_data_type;
use crate::data_security::telemetry_scrub_coverage::{
    find_covering_scrub_rule, is_found_by_shape_alone, scrub_coverage, TelemetryFindingReference,
};
use crate::data_security::telemetry_scrub_target::is_metric_name_finding;
use chrono::{DateTime, Duration, Utc};
use ou_data_classifier::custom_data_type_detector::is_custom_data_type_id;
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_database_agent::js::{is_js_uuid, js_trim};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_domain_core::metric_readers::{
    find_metric_readers_pg, FindMetricReadersOptions, MetricNameReference, MetricOutputReaders,
    MetricReader, MetricReaderKind, MetricReaderWidget, MetricReadersOfKind,
};
use ou_model_hooks::linear_pattern::linear_regexp;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Lookback window in hours for counting distinct metric names (`METRIC_DROP_LOOKBACK_IN_HOURS`).
pub const METRIC_DROP_LOOKBACK_IN_HOURS: i64 = 24;
/// Maximum distinct metric names counted per service (`MAX_METRIC_NAMES_COUNTED`).
pub const MAX_METRIC_NAMES_COUNTED: usize = 10_000;
/// ClickHouse query execution timeout (`READ_TIME_LIMIT_IN_SECONDS`).
const READ_TIME_LIMIT_IN_SECONDS: u32 = 20;
/// Name infix for generated Drop rules (`METRIC_DROP_RULE_NAME`).
pub const METRIC_DROP_RULE_NAME: &str = "drop metrics named with ";

/// Exact refusal when `confirmDataLoss` is not `true`.
pub const CONFIRM_DATA_LOSS_MESSAGE: &str =
    "Dropping these metrics loses their new data points for good. Confirm that you want them dropped.";

/// Reason a metric-name finding cannot be dropped (`DataSecurityDropMetricUnavailableReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DropMetricUnavailableReason {
    NotAMetricName,
    NoPattern,
    NoService,
}

impl DropMetricUnavailableReason {
    /// Exact user-facing refusal sentence (`METRIC_DROP_UNAVAILABLE_SENTENCES`).
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::NotAMetricName => {
                "Drop This Metric is for findings in a metric's name. Scrub It hides the other findings in metrics."
            }
            Self::NoPattern => {
                "No pattern can find this data type in a metric's name, so no rule could tell those metrics apart. Rename the metrics in your code, and send what varies in their names as an attribute instead."
            }
            Self::NoService => {
                "The service these metrics were sent under no longer exists, so no new metrics of it are left to drop."
            }
        }
    }
}

/// Existing covering Drop rule summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExistingDropRule {
    pub id: String,
    pub name: String,
}

/// One dashboard widget reading a dropped metric (`DataSecurityMetricUserWidget`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricUserWidget {
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    pub r#type: String,
}

/// One monitor, dashboard, SLO, or recording rule reading a dropped metric
/// (`DataSecurityMetricUser`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricUser {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widgets: Option<Vec<MetricUserWidget>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_metric_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_readers: Option<MetricOutputReaders>,
}

/// Response payload for `POST /api/data-store-finding/:id/drop-metric-impact`
/// (`DataSecurityDropMetricImpact`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropMetricImpact {
    pub is_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<DropMetricUnavailableReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_rule: Option<ExistingDropRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_name: Option<String>,
    pub metrics_matched: usize,
    pub is_metrics_matched_capped: bool,
    pub metrics_counted: bool,
    pub monitors: Vec<MetricUser>,
    pub dashboards: Vec<MetricUser>,
    pub slos: Vec<MetricUser>,
    pub recording_rules: Vec<MetricUser>,
    pub monitors_checked: bool,
    pub dashboards_checked: bool,
    pub slos_checked: bool,
    pub recording_rules_checked: bool,
    pub monitors_hidden: usize,
    pub dashboards_hidden: usize,
    pub slos_hidden: usize,
    pub recording_rules_hidden: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_rules_hidden_output_readers: Option<MetricOutputReaders>,
}

/// Response payload for `POST /api/data-store-finding/:id/drop-metric`
/// (`DataSecurityDropMetricResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropMetricResult {
    pub rule_id: String,
    pub rule_name: String,
}

/// Planned Drop `MetricPipelineRule`.
#[derive(Debug, Clone)]
pub struct PlannedMetricDropRule {
    pub service_id: Uuid,
    pub name: String,
    pub description: String,
    pub filters: Vec<Value>,
}

/// Builds the Drop filter matching a data type's shape in a metric's name
/// (`buildMetricDropFilters`).
pub fn build_metric_drop_filters(data_type_id: &str) -> Option<Vec<Value>> {
    if is_custom_data_type_id(data_type_id) {
        return None;
    }
    let pattern = build_scrub_pattern_for_data_type(data_type_id)?;
    Some(vec![json!({
        "checkOn": "Metric Name",
        "conditionType": "Matches Regex",
        "value": pattern,
    })])
}

/// Checks whether a finding can have a Drop rule created (`getMetricDropUnavailableReason`).
pub fn get_metric_drop_unavailable_reason(
    store_kind: &str,
    location: &str,
    data_type_id: &str,
    service_id: Option<Uuid>,
    is_found_by_context: Option<bool>,
    is_found_by_model: Option<bool>,
) -> Option<DropMetricUnavailableReason> {
    if !is_metric_name_finding(Some(store_kind), Some(location)) {
        return Some(DropMetricUnavailableReason::NotAMetricName);
    }
    let data_type_id = js_trim(data_type_id);
    let reference = TelemetryFindingReference {
        kind: store_kind,
        data_type_id,
        location,
        service_id: None,
        is_found_by_context,
        is_found_by_model,
    };
    if build_metric_drop_filters(data_type_id).is_none() || !is_found_by_shape_alone(&reference) {
        return Some(DropMetricUnavailableReason::NoPattern);
    }
    if service_id.is_none() {
        return Some(DropMetricUnavailableReason::NoService);
    }
    None
}

/// Builds the Drop `MetricPipelineRule` metadata (`buildMetricDropRule`).
pub fn build_metric_drop_rule(
    store_kind: &str,
    location: &str,
    data_type_id: &str,
    service_id: Option<Uuid>,
    is_found_by_context: Option<bool>,
    is_found_by_model: Option<bool>,
) -> Result<PlannedMetricDropRule, DbError> {
    if let Some(reason) = get_metric_drop_unavailable_reason(
        store_kind,
        location,
        data_type_id,
        service_id,
        is_found_by_context,
        is_found_by_model,
    ) {
        return Err(DbError::BadData(reason.sentence().to_string()));
    }
    let Some(sid) = service_id else {
        return Err(DbError::BadData(
            DropMetricUnavailableReason::NoService
                .sentence()
                .to_string(),
        ));
    };
    let Some(filters) = build_metric_drop_filters(js_trim(data_type_id)) else {
        return Err(DbError::BadData(
            DropMetricUnavailableReason::NoPattern
                .sentence()
                .to_string(),
        ));
    };
    let data_type_name = built_in_data_type(js_trim(data_type_id))
        .map(|dt| dt.name)
        .unwrap_or("Custom data type");
    let name = cut_text(
        &format!("{DATA_SECURITY_SCRUB_RULE_NAME_PREFIX}{METRIC_DROP_RULE_NAME}{data_type_name}"),
        MAX_METRIC_RULE_NAME_LENGTH,
    );
    let description = cut_text(
        &format!(
            "Made by Data Security (\"Drop This Metric\") from a finding of {data_type_name} in this service's metric names. It drops every new data point of the service's metrics whose name holds {} before it is stored: those points are lost for good. What is stored already stays until its retention ends. Delete this rule to store them again.",
            data_type_name.to_lowercase()
        ),
        MAX_RULE_DESCRIPTION_LENGTH,
    );
    Ok(PlannedMetricDropRule {
        service_id: sid,
        name,
        description,
        filters,
    })
}

/// Builds the ClickHouse query listing distinct metric names written by `service_id` in `[since, until]`
/// from `MetricItemAggMV1m` (`buildServiceMetricNamesStatement`).
pub fn build_service_metric_names_statement(
    project_id: Uuid,
    service_id: &str,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    limit: usize,
) -> Statement {
    let mut statement = Statement::new();
    statement
        .push_sql("SELECT DISTINCT name AS metricName FROM MetricItemAggMV1m WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND primaryEntityId = ");
    statement.push_text_param(service_id, ParamOptions::plain());
    statement.push_sql(" AND bucketTime >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    statement.push_sql(" AND bucketTime <= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(until));
    statement.push_sql(" AND retentionDate >= now() LIMIT ");
    statement.push_param(ChParamType::UInt64, limit.max(1).to_string());
    statement
}

/// Builds the ClickHouse query listing distinct metric names carrying `attribute_key`
/// (`buildMetricNamesWithAttributeStatement`).
pub fn build_metric_names_with_attribute_statement(
    project_id: Uuid,
    service_id: &str,
    attribute_key: &str,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    limit: usize,
) -> Statement {
    let source = TelemetrySampleSource::Metrics.definition();
    let mut statement = Statement::new();
    statement.push_sql("SELECT DISTINCT name AS metricName FROM ");
    statement.push_sql(source.table);
    append_where(
        &mut statement,
        source,
        TelemetryReadWindow {
            project_id,
            since,
            until,
        },
    );
    append_owners_in(&mut statement, source, &[service_id.to_string()]);
    statement.push_sql(" AND has(attributeKeys, ");
    statement.push_text_param(attribute_key, ParamOptions::plain());
    statement.push_sql(") LIMIT ");
    statement.push_param(ChParamType::UInt64, limit.max(1).to_string());
    statement
}

/// Compiles linear-time regex matchers for Drop filters (`buildDroppedNameMatcher`).
pub fn build_dropped_name_matcher(filters: &[Value]) -> Box<dyn Fn(&str) -> bool + Send + Sync> {
    let mut regexes = Vec::with_capacity(filters.len());
    for filter in filters {
        let pattern = filter
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match linear_regexp(pattern, "") {
            Ok(re) => regexes.push(re),
            Err(_) => return Box::new(|_| false),
        }
    }
    Box::new(move |metric_name: &str| regexes.iter().all(|re| re.test(metric_name)))
}

/// Whether a metric reference reads a metric dropped by `service_id`'s Drop rule
/// (`MetricNameUsers.isReferenceDropped`).
pub fn is_reference_dropped(
    reference: &MetricNameReference,
    service_id: &str,
    is_name_dropped: &(dyn Fn(&str) -> bool + Sync),
) -> bool {
    if let Some(ids) = reference.service_ids.as_deref() {
        let target = service_id.to_lowercase();
        if !ids.iter().any(|id| id.eq_ignore_ascii_case(&target)) {
            return false;
        }
    }
    is_name_dropped(&reference.metric_name)
}

fn to_metric_user(reader: MetricReader) -> MetricUser {
    MetricUser {
        id: reader.id,
        name: reader.name,
        widgets: reader.widgets.map(|ws| {
            ws.into_iter()
                .map(|w: MetricReaderWidget| MetricUserWidget {
                    id: w.id,
                    title: w.title,
                    r#type: w.r#type,
                })
                .collect()
        }),
        output_metric_name: reader.output_metric_name,
        output_readers: reader.output_readers,
    }
}

fn users_of(
    kind: MetricReadersOfKind,
) -> (Vec<MetricUser>, bool, usize, Option<MetricOutputReaders>) {
    (
        kind.readers.into_iter().map(to_metric_user).collect(),
        kind.is_checked,
        kind.hidden_count,
        kind.hidden_output_readers,
    )
}

fn drop_query_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(READ_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        additional_settings: BTreeMap::new(),
        ..QuerySettings::default()
    }
}

async fn count_dropped_metrics(
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    service_id: &str,
    now: DateTime<Utc>,
    is_name_dropped: &(dyn Fn(&str) -> bool + Send + Sync),
) -> (usize, bool, bool) {
    let Some(ch) = clickhouse else {
        return (0, false, false);
    };
    let since = now - Duration::hours(METRIC_DROP_LOOKBACK_IN_HOURS);
    let stmt = build_service_metric_names_statement(
        project_id,
        service_id,
        since,
        now,
        MAX_METRIC_NAMES_COUNTED + 1,
    );
    let settings = drop_query_settings();
    match ch.query_statement_json_values(&stmt, &settings).await {
        Ok(rows) => {
            let is_capped = rows.len() > MAX_METRIC_NAMES_COUNTED;
            let matched = rows
                .iter()
                .take(MAX_METRIC_NAMES_COUNTED)
                .filter(|row| {
                    let name = read_text(row.get("metricName"));
                    is_name_dropped(&name)
                })
                .count();
            (matched, is_capped, true)
        }
        Err(error) => {
            tracing::warn!(
                %project_id,
                service_id,
                %error,
                "DataSecurity: could not count the metrics a drop rule would drop"
            );
            (0, false, false)
        }
    }
}

/// Computes `POST /api/data-store-finding/:id/drop-metric-impact` (`getDropMetricImpact`).
#[allow(clippy::too_many_arguments)]
pub async fn get_drop_metric_impact(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<DropMetricImpact, DbError> {
    let finding =
        read_telemetry_finding_for_caller(pool, service, project_id, finding_id, props).await?;

    let mut impact = DropMetricImpact {
        is_available: false,
        unavailable_reason: None,
        existing_rule: None,
        rule_name: None,
        metrics_matched: 0,
        is_metrics_matched_capped: false,
        metrics_counted: false,
        monitors: Vec::new(),
        dashboards: Vec::new(),
        slos: Vec::new(),
        recording_rules: Vec::new(),
        monitors_checked: false,
        dashboards_checked: false,
        slos_checked: false,
        recording_rules_checked: false,
        monitors_hidden: 0,
        dashboards_hidden: 0,
        slos_hidden: 0,
        recording_rules_hidden: 0,
        recording_rules_hidden_output_readers: None,
    };

    let service_id = read_finding_service_id(
        &finding.store_kind,
        finding.service_id,
        finding.store_key.as_deref(),
    );
    if let Some(reason) = get_metric_drop_unavailable_reason(
        &finding.store_kind,
        &finding.location,
        &finding.data_type_id,
        service_id,
        finding.is_found_by_context,
        finding.is_found_by_model,
    ) {
        impact.unavailable_reason = Some(reason);
        return Ok(impact);
    }

    let Some(sid) = service_id else {
        impact.unavailable_reason = Some(DropMetricUnavailableReason::NoService);
        return Ok(impact);
    };
    let sid_str = sid.to_string();

    let planned = build_metric_drop_rule(
        &finding.store_kind,
        &finding.location,
        &finding.data_type_id,
        Some(sid),
        finding.is_found_by_context,
        finding.is_found_by_model,
    )?;

    let coverage = scrub_coverage(pool, project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let existing = find_covering_scrub_rule(
        &coverage,
        &TelemetryFindingReference {
            kind: &finding.store_kind,
            data_type_id: &finding.data_type_id,
            location: &finding.location,
            service_id: Some(&sid_str),
            is_found_by_context: finding.is_found_by_context,
            is_found_by_model: finding.is_found_by_model,
        },
    );

    impact.is_available = true;
    impact.rule_name = Some(planned.name);
    if let Some(rule) = existing {
        impact.existing_rule = Some(ExistingDropRule {
            id: rule.id.clone(),
            name: rule.name.clone(),
        });
    }

    let is_name_dropped = build_dropped_name_matcher(&planned.filters);
    let ((matched, is_capped, is_counted), readers) = tokio::join!(
        count_dropped_metrics(
            clickhouse,
            project_id,
            &sid_str,
            now,
            is_name_dropped.as_ref()
        ),
        find_metric_readers_pg(
            pool,
            service,
            project_id,
            props,
            FindMetricReadersOptions {
                keeps_references: false,
                follows_output_metrics: true,
            },
            |reference| is_reference_dropped(reference, &sid_str, is_name_dropped.as_ref()),
        ),
    );

    impact.metrics_matched = matched;
    impact.is_metrics_matched_capped = is_capped;
    impact.metrics_counted = is_counted;

    let (monitors, monitors_checked, monitors_hidden, _) =
        users_of(readers.get(MetricReaderKind::Monitor).clone());
    let (dashboards, dashboards_checked, dashboards_hidden, _) =
        users_of(readers.get(MetricReaderKind::Dashboard).clone());
    let (slos, slos_checked, slos_hidden, _) =
        users_of(readers.get(MetricReaderKind::ServiceLevelObjective).clone());
    let (recording_rules, recording_rules_checked, recording_rules_hidden, hidden_outputs) =
        users_of(readers.get(MetricReaderKind::MetricRecordingRule).clone());

    impact.monitors = monitors;
    impact.dashboards = dashboards;
    impact.slos = slos;
    impact.recording_rules = recording_rules;
    impact.monitors_checked = monitors_checked;
    impact.dashboards_checked = dashboards_checked;
    impact.slos_checked = slos_checked;
    impact.recording_rules_checked = recording_rules_checked;
    impact.monitors_hidden = monitors_hidden;
    impact.dashboards_hidden = dashboards_hidden;
    impact.slos_hidden = slos_hidden;
    impact.recording_rules_hidden = recording_rules_hidden;
    impact.recording_rules_hidden_output_readers = hidden_outputs;

    Ok(impact)
}

/// Counts monitors, dashboards, recording rules and SLOs reading the metrics of `service_id`
/// carrying `attribute_key` (`findMetricScrubRuleReaders`, #10753). Returns `None` if ClickHouse
/// or any reader kind could not be checked so the caller conservatively waits for approval.
#[allow(clippy::too_many_arguments)]
pub async fn find_metric_scrub_rule_readers(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    service: &PgService,
    project_id: Uuid,
    service_id: &str,
    attribute_key: &str,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Option<BTreeMap<String, usize>> {
    let ch = clickhouse?;
    let since = now - Duration::hours(METRIC_DROP_LOOKBACK_IN_HOURS);
    let stmt = build_metric_names_with_attribute_statement(
        project_id,
        service_id,
        attribute_key,
        since,
        now,
        MAX_METRIC_NAMES_COUNTED + 1,
    );
    let settings = QuerySettings {
        max_execution_time_secs: Some(READ_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::background()
    };
    let rows = match ch.query_statement_json_values(&stmt, &settings).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                %project_id,
                service_id,
                attribute_key,
                %error,
                "DataSecurity: could not read which metrics carry attribute"
            );
            return None;
        }
    };
    let names: Vec<String> = rows
        .iter()
        .map(|row| read_text(row.get("metricName")))
        .filter(|name| !name.is_empty())
        .collect();
    let is_every_metric = names.len() > MAX_METRIC_NAMES_COUNTED;
    let carrying: std::collections::HashSet<String> = names.into_iter().collect();
    let readers = find_metric_readers_pg(
        pool,
        service,
        project_id,
        props,
        FindMetricReadersOptions {
            keeps_references: false,
            follows_output_metrics: true,
        },
        |reference| {
            is_reference_dropped(reference, service_id, &|metric_name: &str| {
                is_every_metric || carrying.contains(metric_name)
            })
        },
    )
    .await;
    let (monitors, monitors_checked, monitors_hidden, _) =
        users_of(readers.get(MetricReaderKind::Monitor).clone());
    let (dashboards, dashboards_checked, dashboards_hidden, _) =
        users_of(readers.get(MetricReaderKind::Dashboard).clone());
    let (slos, slos_checked, slos_hidden, _) =
        users_of(readers.get(MetricReaderKind::ServiceLevelObjective).clone());
    let (recording_rules, recording_rules_checked, recording_rules_hidden, _) =
        users_of(readers.get(MetricReaderKind::MetricRecordingRule).clone());
    if !monitors_checked || !dashboards_checked || !slos_checked || !recording_rules_checked {
        return None;
    }
    let mut counts = BTreeMap::new();
    counts.insert("Monitor".to_string(), monitors.len() + monitors_hidden);
    counts.insert(
        "Dashboard".to_string(),
        dashboards.len() + dashboards_hidden,
    );
    counts.insert("SavedView".to_string(), 0);
    counts.insert(
        "RecordingRule".to_string(),
        recording_rules.len() + recording_rules_hidden,
    );
    counts.insert(
        "ServiceLevelObjective".to_string(),
        slos.len() + slos_hidden,
    );
    Some(counts)
}

/// Executes `POST /api/data-store-finding/:id/drop-metric` (`createDropRuleForFinding` + route).
pub async fn drop_metric(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    finding_id: Uuid,
    confirm_data_loss: bool,
    props: &InteractionProps,
) -> Result<DropMetricResult, DbError> {
    if !confirm_data_loss {
        return Err(DbError::BadData(CONFIRM_DATA_LOSS_MESSAGE.to_string()));
    }

    let finding =
        read_telemetry_finding_for_caller(pool, service, project_id, finding_id, props).await?;
    let location = js_trim(&finding.location).to_string();
    let data_type_id = js_trim(&finding.data_type_id).to_string();
    let service_id = read_finding_service_id(
        &finding.store_kind,
        finding.service_id,
        finding.store_key.as_deref(),
    );
    let planned = build_metric_drop_rule(
        &finding.store_kind,
        &location,
        &data_type_id,
        service_id,
        finding.is_found_by_context,
        finding.is_found_by_model,
    )?;

    let sid_str = planned.service_id.to_string();
    let coverage = scrub_coverage(pool, project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let result = if let Some(existing) = find_covering_scrub_rule(
        &coverage,
        &TelemetryFindingReference {
            kind: &finding.store_kind,
            data_type_id: &data_type_id,
            location: &location,
            service_id: Some(&sid_str),
            is_found_by_context: finding.is_found_by_context,
            is_found_by_model: finding.is_found_by_model,
        },
    ) {
        DropMetricResult {
            rule_id: existing.id.clone(),
            rule_name: existing.name.clone(),
        }
    } else {
        let table = find_table("MetricPipelineRule")
            .ok_or_else(|| DbError::Database("MetricPipelineRule table missing".to_string()))?;
        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("serviceId".to_string(), json!(sid_str));
        data.insert("name".to_string(), json!(planned.name));
        data.insert("description".to_string(), json!(planned.description));
        data.insert("ruleType".to_string(), json!("Drop"));
        data.insert("filterCondition".to_string(), json!("All"));
        data.insert("filters".to_string(), Value::Array(planned.filters));
        data.insert("isEnabled".to_string(), Value::Bool(true));

        let created = service.create(table, data, props, Vec::new()).await?;
        let rule_id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .filter(|s| is_js_uuid(s))
            .ok_or_else(|| DbError::BadData("The scrub rule was not saved.".to_string()))?
            .to_string();
        let rule_name = created
            .record
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&planned.name)
            .to_string();
        DropMetricResult { rule_id, rule_name }
    };

    sqlx::query(
        r#"UPDATE "DataStoreFinding" SET "isScrubbed" = true, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(finding.id)
    .bind(project_id)
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    queue_evaluation(pool, project_id).await;

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::kinds::kind;
    use crate::data_security::telemetry_scrub_target::METRIC_NAME_LOCATION;

    #[test]
    fn unavailable_reasons_match_node_rules() {
        let svc = Some(Uuid::new_v4());
        assert_eq!(
            get_metric_drop_unavailable_reason(
                kind::TELEMETRY_METRICS,
                "attributes.user.email",
                "email-address",
                svc,
                Some(false),
                Some(false)
            ),
            Some(DropMetricUnavailableReason::NotAMetricName)
        );
        assert_eq!(
            get_metric_drop_unavailable_reason(
                kind::TELEMETRY_METRICS,
                METRIC_NAME_LOCATION,
                "person-name",
                svc,
                Some(false),
                Some(false)
            ),
            Some(DropMetricUnavailableReason::NoPattern)
        );
        assert_eq!(
            get_metric_drop_unavailable_reason(
                kind::TELEMETRY_METRICS,
                METRIC_NAME_LOCATION,
                "email-address",
                None,
                Some(false),
                Some(false)
            ),
            Some(DropMetricUnavailableReason::NoService)
        );
        assert_eq!(
            get_metric_drop_unavailable_reason(
                kind::TELEMETRY_METRICS,
                METRIC_NAME_LOCATION,
                "email-address",
                svc,
                Some(false),
                Some(false)
            ),
            None
        );
    }

    #[test]
    fn dropped_name_matcher_filters_by_shape() {
        let filters = build_metric_drop_filters("email-address").unwrap_or_default();
        let matcher = build_dropped_name_matcher(&filters);
        assert!(matcher("requests.alice@example.com.count"));
        assert!(!matcher("http.server.duration"));
    }

    #[test]
    fn is_reference_dropped_respects_service_scope() {
        let svc = "11111111-1111-4111-8111-111111111111";
        let other = "22222222-2222-4222-8222-222222222222";
        let filters = build_metric_drop_filters("email-address").unwrap_or_default();
        let matcher = build_dropped_name_matcher(&filters);

        let all_svcs = MetricNameReference {
            metric_name: "req.alice@example.com".to_string(),
            service_ids: None,
            attributes: None,
        };
        assert!(is_reference_dropped(&all_svcs, svc, matcher.as_ref()));

        let same_svc = MetricNameReference {
            metric_name: "req.alice@example.com".to_string(),
            service_ids: Some(vec![svc.to_string()]),
            attributes: None,
        };
        assert!(is_reference_dropped(&same_svc, svc, matcher.as_ref()));

        let other_svc = MetricNameReference {
            metric_name: "req.alice@example.com".to_string(),
            service_ids: Some(vec![other.to_string()]),
            attributes: None,
        };
        assert!(!is_reference_dropped(&other_svc, svc, matcher.as_ref()));
    }
}
