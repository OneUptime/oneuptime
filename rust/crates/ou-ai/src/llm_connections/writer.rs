//! A provider account's daily figures, kept as metrics exactly (Node's
//! `LlmProviderUsageWriter`).
//!
//! A read returns the provider's figure for every day of its window, and a day is read many
//! times: today grows all day, and the days before it can still be corrected. The metric table
//! only ever appends, so the writer never writes a figure twice: it reads what is stored for the
//! window (one sum per day and series) and writes only the difference between the provider's
//! figure and that sum. The sum of a day's points is then always the provider's latest figure.
//!
//! That heals on its own: a write that was lost is written again by the next read, a write that
//! landed twice is taken back by the next read with a negative point, and a series the provider
//! no longer reports for a day it still covers gets a point that cancels it.
//!
//! Points are stamped at the start of their UTC day - or of their hour, for a provider read by the
//! hour (Cursor), whose sums are then compared hour by hour, so a read of some hours of a day
//! leaves the day's other hours as they are - and belong to the connection's telemetry service, so who may read them, how long they are kept and which charts list them follow that
//! service. A provider that reports the money it charged has that cost written; one that counts
//! only tokens (Azure Monitor) has them priced at the project's prices, then the list prices,
//! and its cost says it is OneUptime's estimate (`oneuptime.llm.cost.estimated`).

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::rollup::key_for_service;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
    TimeoutOverflowMode,
};
use ou_telemetry::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use ou_telemetry::pipelines::{LlmModelPrice, LlmModelPriceService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::usage::{start_of_utc_day, UsageRecord, UsageWindow};

/// What a connected account cost, in US dollars, per UTC day (`LLM_PROVIDER_COST_METRIC_NAME`).
pub const LLM_PROVIDER_COST_METRIC_NAME: &str = "oneuptime.llm.provider.cost";
/// Tokens a connected account used per UTC day (`LLM_PROVIDER_TOKENS_METRIC_NAME`).
pub const LLM_PROVIDER_TOKENS_METRIC_NAME: &str = "oneuptime.llm.provider.tokens";
/// Requests a connected account served per UTC day (`LLM_PROVIDER_REQUESTS_METRIC_NAME`).
pub const LLM_PROVIDER_REQUESTS_METRIC_NAME: &str = "oneuptime.llm.provider.requests";
/// The three (`LlmProviderUsageMetricNames`).
pub const LLM_PROVIDER_USAGE_METRIC_NAMES: [&str; 3] = [
    LLM_PROVIDER_COST_METRIC_NAME,
    LLM_PROVIDER_TOKENS_METRIC_NAME,
    LLM_PROVIDER_REQUESTS_METRIC_NAME,
];

/// The connection a point came from (`LLM_CONNECTION_ID_ATTRIBUTE`).
pub const LLM_CONNECTION_ID_ATTRIBUTE: &str = "oneuptime.llm.connection.id";
/// Its name (`LLM_CONNECTION_NAME_ATTRIBUTE`).
pub const LLM_CONNECTION_NAME_ATTRIBUTE: &str = "oneuptime.llm.connection.name";
/// The provider, as OpenTelemetry's GenAI names it (`LLM_PROVIDER_NAME_ATTRIBUTE`).
pub const LLM_PROVIDER_NAME_ATTRIBUTE: &str = "gen_ai.provider.name";
/// The model (`LLM_PROVIDER_MODEL_ATTRIBUTE`).
pub const LLM_PROVIDER_MODEL_ATTRIBUTE: &str = "gen_ai.request.model";
/// Who used it (`LLM_PROVIDER_PERSON_ATTRIBUTE`).
pub const LLM_PROVIDER_PERSON_ATTRIBUTE: &str = "user.email";
/// The provider's project or workspace (`LLM_PROVIDER_PROJECT_ATTRIBUTE`).
pub const LLM_PROVIDER_PROJECT_ATTRIBUTE: &str = "oneuptime.llm.provider.project";
/// The key used (`LLM_PROVIDER_API_KEY_ATTRIBUTE`).
pub const LLM_PROVIDER_API_KEY_ATTRIBUTE: &str = "oneuptime.llm.provider.api_key";
/// Which tokens (`LLM_PROVIDER_TOKEN_TYPE_ATTRIBUTE`).
pub const LLM_PROVIDER_TOKEN_TYPE_ATTRIBUTE: &str = "gen_ai.token.type";
/// Whether OneUptime priced the tokens (`LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE`).
pub const LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE: &str = "oneuptime.llm.cost.estimated";

/// What a series is told apart by, in order (`LlmProviderSeriesAttributeKeys`).
pub const LLM_PROVIDER_SERIES_ATTRIBUTE_KEYS: [&str; 6] = [
    LLM_PROVIDER_MODEL_ATTRIBUTE,
    LLM_PROVIDER_PERSON_ATTRIBUTE,
    LLM_PROVIDER_PROJECT_ATTRIBUTE,
    LLM_PROVIDER_API_KEY_ATTRIBUTE,
    LLM_PROVIDER_TOKEN_TYPE_ATTRIBUTE,
    LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE,
];

/// The metric table.
const METRIC_TABLE: &str = "MetricItemV3";
/// Differences smaller than these are float noise, not usage (`TOKEN_EPSILON`, `COST_EPSILON`).
const TOKEN_EPSILON: f64 = 0.5;
const COST_EPSILON: f64 = 0.000_001;
/// How a service's rows are filed (`ServiceType.OpenTelemetry`).
const SERVICE_ENTITY_TYPE: &str = "OpenTelemetry";

/// How a provider's records are stamped (`LlmUsageBucket`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageBucket {
    /// A UTC day, as most providers total their usage.
    Day,
    /// An hour (Cursor).
    Hour,
}

/// Where a connection's points go (`LlmProviderUsageWriteTarget`).
#[derive(Debug, Clone, PartialEq)]
pub struct WriteTarget {
    /// The project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
    /// Its name.
    pub connection_name: String,
    /// `gen_ai.provider.name`'s value (`genAiProviderName`).
    pub gen_ai_provider_name: String,
    /// The connection's telemetry service.
    pub service_id: Uuid,
    /// Its name.
    pub service_name: String,
    /// How long the service keeps metrics, in days.
    pub retention_in_days: i64,
    /// For a provider that names no cost (`costIsEstimated`): the project's own prices its
    /// tokens are priced at before the list prices (`projectPriceOverrides`).
    pub price_overrides: Option<Vec<LlmModelPrice>>,
}

/// What a day of a model's tokens cost at list price, or the project's own
/// (`LlmUsageCost.estimateDailyCostUsd`): none for a model with no price, or no tokens - never a
/// guess. Every input token counts, cached ones included; a cached one at its cache price.
pub fn estimate_daily_cost_usd(record: &UsageRecord, overrides: &[LlmModelPrice]) -> Option<f64> {
    let count = |value: f64| {
        if value.is_finite() && value > 0.0 {
            value
        } else {
            0.0
        }
    };
    let cache_read = count(record.cache_read_tokens);
    let cache_write = count(record.cache_write_tokens);
    let output = count(record.output_tokens);
    let input = count(record.input_tokens).max(cache_read + cache_write);
    if record.model.is_empty() || (input == 0.0 && output == 0.0) {
        return None;
    }
    let price = LlmModelPriceService::find_price(&record.model, overrides)?;
    // Prompt length 0: the model's ordinary price, never its long-prompt one.
    let cache_read_price = price
        .cache_read_price_per_million
        .unwrap_or(price.input_price_per_million);
    let cache_write_price = price
        .cache_write_price_per_million
        .unwrap_or(price.input_price_per_million);
    let cost = ((input - cache_read - cache_write) * price.input_price_per_million
        + cache_read * cache_read_price
        + cache_write * cache_write_price
        + output * price.output_price_per_million)
        / 1_000_000.0;
    Some((cost * 1e8).round() / 1e8)
}

/// One series of one day (`LlmProviderSeriesPoint`).
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesPoint {
    /// Its UTC day.
    pub day: DateTime<Utc>,
    /// The metric.
    pub metric_name: String,
    /// The series attributes, `""` for one it lacks.
    pub attributes: BTreeMap<&'static str, String>,
    /// Its value.
    pub value: f64,
}

/// What a write did (`LlmProviderUsageWriteResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WriteSummary {
    /// Day-series the provider reported.
    pub series_count: usize,
    /// Points written: only series whose figure changed.
    pub points_written: usize,
    /// The window's input tokens, as the provider now reports them.
    pub input_tokens: f64,
    /// Its output tokens.
    pub output_tokens: f64,
    /// Its requests.
    pub requests: f64,
    /// Its cost, in US dollars.
    pub cost_usd: f64,
    /// The days of the window with any usage.
    pub days_with_usage: usize,
}

/// A series' identity: its day, its metric and every series attribute in order
/// (`seriesKey`).
fn series_key(point: &SeriesPoint) -> (i64, String, Vec<String>) {
    (
        point.day.timestamp_millis(),
        point.metric_name.clone(),
        LLM_PROVIDER_SERIES_ATTRIBUTE_KEYS
            .iter()
            .map(|key| point.attributes.get(key).cloned().unwrap_or_default())
            .collect(),
    )
}

/// The series points a set of records stands for (`toSeriesPoints`): tokens by type, requests
/// when the provider counts them, and the cost the provider reported. Records of the same
/// series add up.
/// `estimated_at`: the prices of a provider that names no cost (`costIsEstimated`), its own
/// project's first; none for one that reports what it charged.
pub fn to_series_points(
    records: &[UsageRecord],
    estimated_at: Option<&[LlmModelPrice]>,
) -> Vec<SeriesPoint> {
    let mut points: Vec<SeriesPoint> = Vec::new();
    let mut at: HashMap<(i64, String, Vec<String>), usize> = HashMap::new();
    let mut add = |day: DateTime<Utc>,
                   metric_name: &str,
                   attributes: BTreeMap<&'static str, String>,
                   value: f64| {
        if !value.is_finite() || value == 0.0 {
            return;
        }
        let point = SeriesPoint {
            day,
            metric_name: metric_name.to_string(),
            attributes,
            value,
        };
        let key = series_key(&point);
        match at.get(&key) {
            Some(index) => points[*index].value += value,
            None => {
                at.insert(key, points.len());
                points.push(point);
            }
        }
    };
    for record in records {
        let base: BTreeMap<&'static str, String> = [
            (LLM_PROVIDER_MODEL_ATTRIBUTE, record.model.clone()),
            (LLM_PROVIDER_PERSON_ATTRIBUTE, record.person.clone()),
            (LLM_PROVIDER_PROJECT_ATTRIBUTE, record.project.clone()),
            (LLM_PROVIDER_API_KEY_ATTRIBUTE, record.api_key.clone()),
            (LLM_PROVIDER_TOKEN_TYPE_ATTRIBUTE, String::new()),
            (LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE, String::new()),
        ]
        .into_iter()
        .collect();
        for (token_type, count) in [
            ("input", record.input_tokens),
            ("output", record.output_tokens),
            ("cache_read", record.cache_read_tokens),
            ("cache_write", record.cache_write_tokens),
        ] {
            let mut attributes = base.clone();
            attributes.insert(LLM_PROVIDER_TOKEN_TYPE_ATTRIBUTE, token_type.to_string());
            add(
                record.day,
                LLM_PROVIDER_TOKENS_METRIC_NAME,
                attributes,
                count,
            );
        }
        if let Some(requests) = record.requests {
            add(
                record.day,
                LLM_PROVIDER_REQUESTS_METRIC_NAME,
                base.clone(),
                requests,
            );
        }
        if let Some(cost) = record.cost_usd {
            let mut attributes = base.clone();
            attributes.insert(LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE, "false".to_string());
            add(record.day, LLM_PROVIDER_COST_METRIC_NAME, attributes, cost);
        } else if let Some(overrides) = estimated_at {
            if let Some(estimate) = estimate_daily_cost_usd(record, overrides) {
                let mut attributes = base.clone();
                attributes.insert(LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE, "true".to_string());
                add(
                    record.day,
                    LLM_PROVIDER_COST_METRIC_NAME,
                    attributes,
                    estimate,
                );
            }
        }
    }
    points
}

/// The points to write so storage matches the provider (`computeDeltas`): for every day-series
/// the provider reports or storage holds within the window, the provider's figure minus the
/// stored sum, where they differ.
pub fn compute_deltas(
    desired: &[SeriesPoint],
    stored: &[SeriesPoint],
    window: UsageWindow,
) -> Vec<SeriesPoint> {
    let in_window =
        |point: &&SeriesPoint| point.day >= window.start_day && point.day < window.end_day;
    let mut order: Vec<(i64, String, Vec<String>)> = Vec::new();
    let mut wanted: HashMap<(i64, String, Vec<String>), &SeriesPoint> = HashMap::new();
    for point in desired.iter().filter(in_window) {
        let key = series_key(point);
        if !wanted.contains_key(&key) {
            order.push(key.clone());
        }
        wanted.insert(key, point);
    }
    let mut had: HashMap<(i64, String, Vec<String>), SeriesPoint> = HashMap::new();
    for point in stored.iter().filter(in_window) {
        let key = series_key(point);
        match had.get_mut(&key) {
            Some(existing) => existing.value += point.value,
            None => {
                if !wanted.contains_key(&key) {
                    order.push(key.clone());
                }
                had.insert(key, point.clone());
            }
        }
    }
    let mut seen = HashSet::new();
    order
        .into_iter()
        .filter(|key| seen.insert(key.clone()))
        .filter_map(|key| {
            let want = wanted.get(&key).copied();
            let have = had.get(&key);
            let template = want.or(have)?;
            let delta =
                want.map_or(0.0, |point| point.value) - have.map_or(0.0, |point| point.value);
            let epsilon = if template.metric_name == LLM_PROVIDER_COST_METRIC_NAME {
                COST_EPSILON
            } else {
                TOKEN_EPSILON
            };
            (delta.abs() >= epsilon).then(|| SeriesPoint {
                value: delta,
                ..template.clone()
            })
        })
        .collect()
}

/// `time` as ClickHouse is sent it.
fn clickhouse_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

/// The stored sums of a connection's series over a window, one row per day (or hour, for a
/// provider read by the hour), metric and series attributes (`buildStoredSumsStatement`).
pub fn stored_sums_statement(
    target: &WriteTarget,
    window: UsageWindow,
    bucket: UsageBucket,
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(match bucket {
        UsageBucket::Day => {
            "SELECT toUnixTimestamp(toStartOfDay(time, 'UTC')) AS daySeconds, name AS metricName"
        }
        UsageBucket::Hour => {
            "SELECT toUnixTimestamp(toStartOfHour(time, 'UTC')) AS daySeconds, name AS metricName"
        }
    });
    for (index, key) in LLM_PROVIDER_SERIES_ATTRIBUTE_KEYS.iter().enumerate() {
        statement.push_sql(", attributes[");
        statement.push_param(ChParamType::String, *key);
        statement.push_sql(&format!("] AS attribute{index}"));
    }
    statement.push_sql(", sum(value) AS total FROM ");
    statement.push_sql(METRIC_TABLE);
    push_connection_filter(&mut statement, target, window.start_day, window.end_day);
    statement.push_sql(" GROUP BY daySeconds, metricName");
    for index in 0..LLM_PROVIDER_SERIES_ATTRIBUTE_KEYS.len() {
        statement.push_sql(&format!(", attribute{index}"));
    }
    statement
}

/// `WHERE` the connection's points of `[start, end)` are.
fn push_connection_filter(
    statement: &mut Statement,
    target: &WriteTarget,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) {
    statement.push_sql(" WHERE projectId = ");
    statement.push_param(ChParamType::String, target.project_id.to_string());
    statement.push_sql(" AND primaryEntityId = ");
    statement.push_param(ChParamType::String, target.service_id.to_string());
    statement.push_sql(" AND name IN (");
    for (index, name) in LLM_PROVIDER_USAGE_METRIC_NAMES.iter().enumerate() {
        if index > 0 {
            statement.push_sql(", ");
        }
        statement.push_param(ChParamType::String, *name);
    }
    statement.push_sql(") AND time >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    statement.push_sql(" AND time < ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    statement.push_sql(" AND attributes[");
    statement.push_param(ChParamType::String, LLM_CONNECTION_ID_ATTRIBUTE);
    statement.push_sql("] = ");
    statement.push_param(ChParamType::String, target.connection_id.to_string());
}

/// A number ClickHouse sent, as JSON or as text.
fn number_of(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// The stored-sums rows as series points (`readStoredSums`).
pub fn read_stored_sums(rows: &[Value]) -> Vec<SeriesPoint> {
    rows.iter()
        .filter_map(|row| {
            let day_seconds = number_of(row.get("daySeconds"));
            let total = number_of(row.get("total"));
            let metric_name = row.get("metricName").and_then(Value::as_str)?;
            if !day_seconds.is_finite() || !total.is_finite() {
                return None;
            }
            if !LLM_PROVIDER_USAGE_METRIC_NAMES.contains(&metric_name) {
                return None;
            }
            let day = DateTime::from_timestamp(day_seconds as i64, 0)?;
            let attributes = LLM_PROVIDER_SERIES_ATTRIBUTE_KEYS
                .iter()
                .enumerate()
                .map(|(index, key)| {
                    let value = row
                        .get(format!("attribute{index}").as_str())
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    (*key, value.to_string())
                })
                .collect();
            Some(SeriesPoint {
                day,
                metric_name: metric_name.to_string(),
                attributes,
                value: total,
            })
        })
        .collect()
}

/// The metric rows of a set of delta points, in the metric table's shape (`buildRows`).
pub fn build_rows(target: &WriteTarget, deltas: &[SeriesPoint], now: DateTime<Utc>) -> Vec<Value> {
    let service_entity_key =
        key_for_service(&target.project_id.to_string(), &target.service_name, None);
    // `createdAt` and `retentionDate` are whole-second `DateTime` columns.
    let created_at = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let retention_date = (now + Duration::days(target.retention_in_days.max(1)))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    deltas
        .iter()
        .map(|delta| {
            let mut attributes = Map::new();
            attributes.insert(
                LLM_CONNECTION_ID_ATTRIBUTE.to_string(),
                json!(target.connection_id.to_string()),
            );
            attributes.insert(
                LLM_CONNECTION_NAME_ATTRIBUTE.to_string(),
                json!(target.connection_name),
            );
            attributes.insert(
                LLM_PROVIDER_NAME_ATTRIBUTE.to_string(),
                json!(target.gen_ai_provider_name),
            );
            for key in LLM_PROVIDER_SERIES_ATTRIBUTE_KEYS {
                if let Some(value) = delta.attributes.get(key).filter(|value| !value.is_empty()) {
                    attributes.insert(key.to_string(), json!(value));
                }
            }
            let mut attribute_keys: Vec<String> = attributes.keys().cloned().collect();
            attribute_keys.sort();
            let nanos = u64::try_from(delta.day.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0);
            json!({
                "_id": Uuid::now_v7().to_string(),
                "projectId": target.project_id.to_string(),
                "primaryEntityId": target.service_id.to_string(),
                "primaryEntityType": SERVICE_ENTITY_TYPE,
                "entityKeys": [service_entity_key],
                "serviceEntityKey": service_entity_key,
                "hostEntityKey": "",
                "k8sPodEntityKey": "",
                "k8sNodeEntityKey": "",
                "k8sClusterEntityKey": "",
                "containerEntityKey": "",
                "createdAt": created_at,
                "name": delta.metric_name,
                "time": clickhouse_time(delta.day),
                "timeUnixNano": nanos,
                "startTime": clickhouse_time(delta.day),
                "startTimeUnixNano": nanos,
                "metricPointType": "Sum",
                "aggregationTemporality": "Delta",
                // A correction can be negative, so the series is not monotonic.
                "isMonotonic": false,
                "value": delta.value,
                "attributes": attributes,
                "attributeKeys": attribute_keys,
                "retentionDate": retention_date,
            })
        })
        .collect()
}

/// What `desired` adds up to (`summarize`).
pub fn summarize(desired: &[SeriesPoint], points_written: usize) -> WriteSummary {
    let mut summary = WriteSummary {
        series_count: desired.len(),
        points_written,
        ..WriteSummary::default()
    };
    let mut days = HashSet::new();
    for point in desired {
        days.insert(start_of_utc_day(point.day));
        let token_type = point
            .attributes
            .get(LLM_PROVIDER_TOKEN_TYPE_ATTRIBUTE)
            .map(String::as_str);
        match point.metric_name.as_str() {
            LLM_PROVIDER_COST_METRIC_NAME => summary.cost_usd += point.value,
            LLM_PROVIDER_REQUESTS_METRIC_NAME => summary.requests += point.value,
            _ if token_type == Some("input") => summary.input_tokens += point.value,
            _ if token_type == Some("output") => summary.output_tokens += point.value,
            _ => {}
        }
    }
    summary.days_with_usage = days.len();
    summary.cost_usd = (summary.cost_usd * 1e6).round() / 1e6;
    summary
}

/// The metric catalog's entries of the three metrics, for the connection's service
/// (`registerMetricTypes`): what lists them in the metric picker and the Metrics monitor builder.
pub fn metric_type_entries(service_id: Uuid) -> Vec<MetricTypeEntry> {
    [
        (
            LLM_PROVIDER_COST_METRIC_NAME,
            "What a connected AI provider account cost, in USD, per UTC day. Sum it over a day; oneuptime.llm.cost.estimated says whether OneUptime priced the tokens.",
            "USD",
        ),
        (
            LLM_PROVIDER_TOKENS_METRIC_NAME,
            "Tokens a connected AI provider account used per UTC day, by gen_ai.token.type (input counts cached tokens too).",
            "{token}",
        ),
        (
            LLM_PROVIDER_REQUESTS_METRIC_NAME,
            "Requests a connected AI provider account served per UTC day.",
            "{request}",
        ),
    ]
    .into_iter()
    .map(|(name, description, unit)| MetricTypeEntry {
        name: name.to_string(),
        description: Some(description.to_string()),
        unit: Some(unit.to_string()),
        is_monotonic: None,
        aggregation_temporality: None,
        service_ids: vec![service_id.to_string()],
    })
    .collect()
}

/// How long the read of the stored sums may take (`READ_QUERY_SETTINGS`): a minute, then it
/// fails rather than reads on.
fn read_query_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(60),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

/// Where a write reads and writes.
#[derive(Debug, Clone, Copy)]
pub struct WriteStores<'a> {
    /// The metric table's database.
    pub clickhouse: &'a ClickHouseClient,
    /// The catalog's database.
    pub pool: &'a sqlx::PgPool,
    /// The model service the catalog's new rows are made through.
    pub service: &'a ou_db_pg::PgService,
    /// The shared cache the catalog's fences are kept in, when the server has one.
    pub valkey: Option<&'a ou_cache::ValkeyCacheBackend>,
}

/// Brings storage in line with what the provider reports for the window (`write`): reads the
/// stored sums, writes the differences, and registers the metric names.
///
/// # Errors
///
/// When the stored sums cannot be read or the differences written: the read fails, and the next
/// one writes them.
pub async fn write(
    stores: WriteStores<'_>,
    target: &WriteTarget,
    window: UsageWindow,
    records: &[UsageRecord],
    now: DateTime<Utc>,
    bucket: UsageBucket,
) -> Result<WriteSummary, String> {
    let desired = to_series_points(records, target.price_overrides.as_deref());
    let stored_rows = stores
        .clickhouse
        .query_statement_json_values(
            &stored_sums_statement(target, window, bucket),
            &read_query_settings(),
        )
        .await
        .map_err(|error| format!("The stored usage could not be read: {error}"))?;
    let deltas = compute_deltas(&desired, &read_stored_sums(&stored_rows), window);
    if !deltas.is_empty() {
        let mut bytes = Vec::new();
        for row in build_rows(target, &deltas, now) {
            let line = serde_json::to_vec(&row).map_err(|error| error.to_string())?;
            bytes.extend_from_slice(&line);
            bytes.push(b'\n');
        }
        // Acknowledged once written, not once buffered: the next read must find these points
        // in the stored sums, or it would write them again.
        let written = stores
            .clickhouse
            .insert_json_each_row_bytes(METRIC_TABLE, &bytes);
        of_kept_rows(written)
            .await
            .map_err(|error| format!("The usage could not be written: {error}"))?;
    }
    index_metric_name_service_name_map(
        stores.pool,
        stores.service,
        stores.valkey,
        &target.project_id.to_string(),
        &metric_type_entries(target.service_id),
    )
    .await;
    Ok(summarize(&desired, deltas.len()))
}

/// What a connection's stored points add up to over a time range (`LlmProviderUsageTotals`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UsageTotals {
    /// Input tokens.
    pub input_tokens: f64,
    /// Output tokens.
    pub output_tokens: f64,
    /// Requests.
    pub requests: f64,
    /// Cost, in US dollars.
    pub cost_usd: f64,
    /// The UTC days that used anything.
    pub days_with_usage: usize,
}

/// What a connection's stored points add up to over `[start, end)`, by metric, token type and
/// UTC day (`buildTotalsStatement`).
pub fn totals_statement(
    target: &WriteTarget,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql("SELECT name AS metricName, attributes[");
    statement.push_param(ChParamType::String, LLM_PROVIDER_TOKEN_TYPE_ATTRIBUTE);
    statement.push_sql(
        "] AS tokenType, toUnixTimestamp(toStartOfDay(time, 'UTC')) AS daySeconds, sum(value) AS total FROM ",
    );
    statement.push_sql(METRIC_TABLE);
    push_connection_filter(&mut statement, target, start, end);
    statement.push_sql(" GROUP BY metricName, tokenType, daySeconds");
    statement
}

/// The totals rows added up (`readTotals`): a day counts when it used anything.
pub fn read_totals(rows: &[Value]) -> UsageTotals {
    let mut totals = UsageTotals::default();
    let mut days = HashSet::new();
    for row in rows {
        let total = number_of(row.get("total"));
        let day_seconds = number_of(row.get("daySeconds"));
        if !total.is_finite() || !day_seconds.is_finite() {
            continue;
        }
        let token_type = row.get("tokenType").and_then(Value::as_str);
        match row.get("metricName").and_then(Value::as_str) {
            Some(LLM_PROVIDER_COST_METRIC_NAME) => totals.cost_usd += total,
            Some(LLM_PROVIDER_REQUESTS_METRIC_NAME) => totals.requests += total,
            Some(LLM_PROVIDER_TOKENS_METRIC_NAME) => match token_type {
                Some("input") => totals.input_tokens += total,
                Some("output") => totals.output_tokens += total,
                _ => {}
            },
            _ => continue,
        }
        // Corrections can leave a day at zero: only usage counts it.
        if total > COST_EPSILON {
            days.insert(day_seconds as i64);
        }
    }
    totals.days_with_usage = days.len();
    totals.cost_usd = (totals.cost_usd * 1e6).round() / 1e6;
    totals.input_tokens = totals.input_tokens.round();
    totals.output_tokens = totals.output_tokens.round();
    totals.requests = totals.requests.round();
    totals
}

/// What a connection's stored points add up to over `[start, end)` (`readUsageTotals`): what a
/// provider read by the hour, a few hours at a time, says it used.
///
/// # Errors
///
/// When the stored points cannot be read.
pub async fn read_usage_totals(
    clickhouse: &ClickHouseClient,
    target: &WriteTarget,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<UsageTotals, String> {
    let rows = clickhouse
        .query_statement_json_values(
            &totals_statement(target, start, end),
            &read_query_settings(),
        )
        .await
        .map_err(|error| format!("The stored usage could not be read: {error}"))?;
    Ok(read_totals(&rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    }

    fn record(model: &str, input: f64, cost: Option<f64>) -> UsageRecord {
        UsageRecord {
            day: day("2026-12-10T00:00:00Z"),
            model: model.to_string(),
            person: "ada@example.com".to_string(),
            project: "Shop".to_string(),
            api_key: "ci".to_string(),
            input_tokens: input,
            output_tokens: 5.0,
            cache_read_tokens: 0.0,
            cache_write_tokens: 0.0,
            requests: Some(2.0),
            cost_usd: cost,
        }
    }

    fn window() -> UsageWindow {
        UsageWindow {
            start_day: day("2026-12-09T00:00:00Z"),
            end_day: day("2026-12-12T00:00:00Z"),
        }
    }

    #[test]
    fn records_become_series_points_that_add_up() {
        let points = to_series_points(
            &[
                record("gpt-4o", 100.0, Some(0.5)),
                record("gpt-4o", 50.0, Some(0.25)),
            ],
            None,
        );
        // input, output, requests and cost; no zero cache series.
        assert_eq!(points.len(), 4);
        let input = points
            .iter()
            .find(|point| {
                point
                    .attributes
                    .get(LLM_PROVIDER_TOKEN_TYPE_ATTRIBUTE)
                    .map(String::as_str)
                    == Some("input")
            })
            .map(|point| point.value);
        assert_eq!(input, Some(150.0));
        let cost = points
            .iter()
            .find(|point| point.metric_name == LLM_PROVIDER_COST_METRIC_NAME);
        assert_eq!(cost.map(|point| point.value), Some(0.75));
        assert_eq!(
            cost.and_then(|point| point.attributes.get(LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE))
                .map(String::as_str),
            Some("false")
        );
        let summary = summarize(&points, 4);
        assert_eq!(
            (
                summary.input_tokens,
                summary.output_tokens,
                summary.requests,
                summary.cost_usd
            ),
            (150.0, 10.0, 4.0, 0.75)
        );
        assert_eq!(summary.days_with_usage, 1);
    }

    #[test]
    fn only_the_difference_from_what_is_stored_is_written() {
        let desired = to_series_points(&[record("gpt-4o", 100.0, Some(0.5))], None);
        // Nothing stored: everything is written.
        assert_eq!(compute_deltas(&desired, &[], window()).len(), desired.len());
        // All stored, twice over in parts: nothing to write, or a correction.
        let mut stored = desired.clone();
        assert!(compute_deltas(&desired, &stored, window()).is_empty());
        let input_at = stored
            .iter()
            .position(|point| {
                point
                    .attributes
                    .get(LLM_PROVIDER_TOKEN_TYPE_ATTRIBUTE)
                    .map(String::as_str)
                    == Some("input")
            })
            .unwrap_or(0);
        stored[input_at].value = 160.0;
        let deltas = compute_deltas(&desired, &stored, window());
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0].value, -60.0);
        // A series the provider no longer reports is cancelled.
        let gone = compute_deltas(&[], &desired, window());
        assert_eq!(gone.len(), desired.len());
        assert!(gone.iter().all(|point| point.value < 0.0));
        // Outside the window nothing is touched.
        let outside = UsageWindow {
            start_day: day("2026-12-11T00:00:00Z"),
            end_day: day("2026-12-12T00:00:00Z"),
        };
        assert!(compute_deltas(&desired, &[], outside).is_empty());
    }

    #[test]
    fn the_tokens_of_a_provider_that_names_no_cost_are_priced() {
        let mut used = record("gpt-4o", 1_000_000.0, None);
        used.output_tokens = 500_000.0;
        used.cache_read_tokens = 200_000.0;
        let list = estimate_daily_cost_usd(&used, &[]);
        assert_eq!(
            list,
            LlmModelPriceService::compute_cost_usd("gpt-4o", 1_000_000, 500_000, 200_000, 0, &[])
        );
        assert!(list.is_some_and(|cost| cost > 0.0), "{list:?}");
        // The project's own price first; it prices cached tokens as input.
        let own = [LlmModelPrice {
            model_prefix: "gpt-4o".into(),
            input_price_per_million: 1.0,
            output_price_per_million: 2.0,
            cache_read_price_per_million: None,
            cache_write_price_per_million: None,
            long_prompt: None,
        }];
        assert_eq!(estimate_daily_cost_usd(&used, &own), Some(2.0));
        // Never a guess: no price, or no tokens.
        assert_eq!(
            estimate_daily_cost_usd(&record("zz-unknown-model", 10.0, None), &[]),
            None
        );
        let mut idle = record("gpt-4o", 0.0, None);
        idle.output_tokens = 0.0;
        assert_eq!(estimate_daily_cost_usd(&idle, &[]), None);

        let points = to_series_points(std::slice::from_ref(&used), Some(&own));
        let cost = points
            .iter()
            .find(|point| point.metric_name == LLM_PROVIDER_COST_METRIC_NAME);
        assert_eq!(cost.map(|point| point.value), Some(2.0));
        assert_eq!(
            cost.and_then(|point| point.attributes.get(LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE))
                .map(String::as_str),
            Some("true")
        );
        // A provider that reports what it charged is never priced.
        assert!(to_series_points(&[used], None)
            .iter()
            .all(|point| point.metric_name != LLM_PROVIDER_COST_METRIC_NAME));
    }

    #[test]
    fn stored_sums_are_read_back_as_the_same_series() {
        let desired = to_series_points(&[record("gpt-4o", 100.0, None)], None);
        let target = WriteTarget {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            connection_name: "OpenAI".to_string(),
            gen_ai_provider_name: "openai".to_string(),
            service_id: Uuid::nil(),
            service_name: "OpenAI".to_string(),
            retention_in_days: 15,
            price_overrides: None,
        };
        let rows: Vec<Value> = build_rows(&target, &desired, day("2026-12-10T05:00:00Z"))
            .iter()
            .map(|row| {
                let attributes = row["attributes"].as_object().cloned().unwrap_or_default();
                let mut read = json!({
                    "daySeconds": day("2026-12-10T00:00:00Z").timestamp().to_string(),
                    "metricName": row["name"],
                    "total": row["value"],
                });
                for (index, key) in LLM_PROVIDER_SERIES_ATTRIBUTE_KEYS.iter().enumerate() {
                    read[format!("attribute{index}")] =
                        attributes.get(*key).cloned().unwrap_or_else(|| json!(""));
                }
                read
            })
            .collect();
        let stored = read_stored_sums(&rows);
        assert!(compute_deltas(&desired, &stored, window()).is_empty());
        let row = &build_rows(&target, &desired, day("2026-12-10T05:00:00Z"))[0];
        assert_eq!(row["metricPointType"], json!("Sum"));
        assert_eq!(row["aggregationTemporality"], json!("Delta"));
        assert_eq!(row["time"], json!("2026-12-10 00:00:00.000"));
        assert_eq!(row["retentionDate"], json!("2026-12-25 05:00:00"));
        assert_eq!(
            row["attributes"][LLM_CONNECTION_ID_ATTRIBUTE],
            json!(Uuid::nil().to_string())
        );
        assert_eq!(
            row["attributes"][LLM_PROVIDER_NAME_ATTRIBUTE],
            json!("openai")
        );
        assert!(row["attributes"]
            .get(LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE)
            .is_none());
    }
}
