//! The telemetry a check read, as the incidents and alerts it opens keep it (`telemetryQuery`,
//! `packages/Common/Types/Telemetry/TelemetryQuery.ts`): their pages show those logs, spans,
//! exceptions, security events and data points, of the window that was judged.
//!
//! It follows from the step and the end of the window. The check says only what a metric monitor
//! narrowed its queries to (`queryAttributes`), and which exceptions it counted that a mobile app
//! reported late (`firstLateExceptionAt`, `countedFingerprints`).

use super::attribute_filters::attributes_of;
use super::exceptions::exceptions_asked_for;
use super::security_events::watchlists_asked_for;
use super::{json_f64, parse_span_status_codes, typed_text};
use crate::criteria_types::{is_metric_backed_monitor_type, monitor_type};
use crate::infra_scoping::{
    default_metric_lookback_seconds, extract_lookback_seconds_with_default, metric_config_for_step,
    non_empty_str, string_list, DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS, DEFAULT_LLM_LOOKBACK_SECONDS,
    DEFAULT_LOGS_LOOKBACK_SECONDS, DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
    DEFAULT_TRACES_LOOKBACK_SECONDS, MAX_LLM_LOOKBACK_SECONDS,
};
use crate::json::items;
use crate::step_metrics::view_of_step;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_config::js;
use ou_db_pg::whole_json;
use serde_json::{json, Map, Value};
use sqlx::types::Json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// What is called what on the metrics of a host, a container and a fleet, and on its logs.
const HOST: &str = "resource.host.name";
const RUNTIME: &str = "resource.container.runtime";
const UNIT: &str = "resource.systemd.unit.name";
const UNIT_OF_A_LOG: &str = "systemd.unit.name";
const FLEET: &str = "resource.iot.fleet.name";

/// How many rows a repair reads at a time.
const ROWS_AT_ONCE: i64 = 500;

/// What an earlier build of this server kept in place of a query: the settings of the step, under
/// their own name.
const FORMERLY_KEPT: [(&str, &str); 5] = [
    ("logMonitor", monitor_type::LOGS),
    ("traceMonitor", monitor_type::TRACES),
    ("metricMonitor", monitor_type::METRICS),
    ("exceptionMonitor", monitor_type::EXCEPTIONS),
    ("llmMonitor", monitor_type::LLM),
];

/// The telemetry the check of a step read, up to the time it was `evaluatedAt`. None for a
/// monitor that read none, and for Profiles monitors: no page shows theirs.
pub(crate) fn telemetry_query(
    (project_id, monitor_type): (Uuid, &str),
    step: &Map<String, Value>,
    check: &Value,
) -> Option<Value> {
    let ends_at = check.get("evaluatedAt")?.as_str()?;
    let ends_at = DateTime::parse_from_rfc3339(ends_at).ok()?.to_utc();
    if is_metric_backed_monitor_type(monitor_type) {
        return data_points(monitor_type, step, check, ends_at);
    }
    let of = |settings: &str| Asked {
        settings: step.get(settings).and_then(Value::as_object),
        ends_at,
        query: Map::new(),
    };
    let (telemetry_type, mut query) = match monitor_type {
        monitor_type::LOGS => ("Log", logs(of("logMonitor"))),
        monitor_type::TRACES => ("Trace", spans(of("traceMonitor"))),
        monitor_type::EXCEPTIONS => ("Exception", exceptions(of("exceptionMonitor"), check)),
        monitor_type::SECURITY_EVENTS => (
            "SecurityEvent",
            security_events(of("securityEventsMonitor")),
        ),
        monitor_type::LLM => ("Trace", answers(of("llmMonitor"))),
        _ => return None,
    };
    if monitor_type != monitor_type::LLM {
        let project = json!({ "_type": "ObjectID", "value": project_id });
        query.insert("projectId".to_string(), project);
    }
    Some(json!({
        "telemetryType": telemetry_type,
        "telemetryQuery": query,
        "metricViewData": null,
    }))
}

/// What a step asks for, written as the query of a page.
struct Asked<'a> {
    settings: Option<&'a Map<String, Value>>,
    ends_at: DateTime<Utc>,
    query: Map<String, Value>,
}

impl Asked<'_> {
    fn setting(&self, name: &str) -> Option<&Value> {
        self.settings?.get(name)
    }

    /// The rows whose `column` holds one of the values chosen in `setting`.
    fn any_of(mut self, column: &str, setting: &str) -> Self {
        let is_blank = |value: &&Value| value.as_str().is_some_and(|text| text.trim().is_empty());
        let chosen = items(self.setting(setting)).iter();
        let chosen: Vec<Value> = chosen.filter(|value| !is_blank(value)).cloned().collect();
        if !chosen.is_empty() {
            let any_of = json!({ "_type": "Includes", "value": chosen });
            self.query.insert(column.to_string(), any_of);
        }
        self
    }

    /// The rows whose `column` holds the text typed in `setting`.
    fn text(mut self, column: &str, setting: &str) -> Self {
        if let Some(text) = typed_text(self.setting(setting)) {
            let holds = json!({ "_type": "Search", "value": text });
            self.query.insert(column.to_string(), holds);
        }
        self
    }

    fn attributes(mut self) -> Self {
        let filters = self.settings.and_then(attributes_of);
        if let Some(filters) = filters.filter(|filters| !filters.is_empty()) {
            let filters = Value::Object(filters.clone());
            self.query.insert("attributes".to_string(), filters);
        }
        self
    }

    /// The rows of the `seconds` before the check.
    fn window(mut self, column: &str, seconds: i64) -> Map<String, Value> {
        let window = window(self.ends_at, seconds);
        self.query.insert(column.to_string(), window);
        self.query
    }

    fn seconds(&self, setting: &str, or_else: i64) -> i64 {
        extract_lookback_seconds_with_default(self.settings, setting, None, or_else)
    }
}

/// The time from `seconds` before `end`, up to and without `end`.
fn window(end: DateTime<Utc>, seconds: i64) -> Value {
    let text = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    json!({
        "_type": "InBetween",
        "startValue": text(end - Duration::seconds(seconds)),
        "endValue": text(end),
        "includesEnd": false,
    })
}

fn logs(asked: Asked<'_>) -> Map<String, Value> {
    let seconds = asked.seconds("lastXSecondsOfLogs", DEFAULT_LOGS_LOOKBACK_SECONDS);
    asked
        .any_of("primaryEntityId", "telemetryServiceIds")
        .any_of("entityKeys", "entityKeys")
        .any_of("severityText", "severityTexts")
        .text("body", "body")
        .attributes()
        .window("time", seconds)
}

fn spans(asked: Asked<'_>) -> Map<String, Value> {
    let seconds = asked.seconds("lastXSecondsOfSpans", DEFAULT_TRACES_LOOKBACK_SECONDS);
    let statuses = parse_span_status_codes(asked.setting("spanStatuses"));
    let least = json_f64(asked.setting("minimumDurationInMs"));
    let least = least.filter(|ms| ms.is_finite() && *ms > 0.0);
    let mut query = asked
        .any_of("primaryEntityId", "telemetryServiceIds")
        .any_of("entityKeys", "entityKeys")
        .text("name", "spanName")
        .attributes()
        .window("startTime", seconds);
    if !statuses.is_empty() {
        let any_of = json!({ "_type": "Includes", "value": statuses });
        query.insert("statusCode".to_string(), any_of);
    }
    if let Some(ms) = least {
        let nanoseconds = (ms * 1_000_000.0).round() as u64;
        let at_least = json!({ "_type": "GreaterThanOrEqual", "value": nanoseconds });
        query.insert("durationUnixNano".to_string(), at_least);
    }
    query
}

fn exceptions(asked: Asked<'_>, check: &Value) -> Map<String, Value> {
    let seconds = asked.seconds(
        "lastXSecondsOfExceptions",
        DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS,
    );
    let chosen = exceptions_asked_for(asked.settings);
    let mut query = asked
        .any_of("primaryEntityId", "telemetryServiceIds")
        .any_of("entityKeys", "entityKeys")
        .text("message", "message")
        .window("time", seconds);
    query.extend(chosen);
    // A crash that was reported late happened before the window. The page shows what was counted
    // since then, and not all that happened in that time.
    let first = check.get("firstLateExceptionAt").and_then(Value::as_str);
    if let (Some(first), Some(window)) = (first, query.get_mut("time")) {
        window["startValue"] = json!(first);
        if let Some(counted) = check.get("countedFingerprints") {
            let counted = json!({ "_type": "Includes", "value": counted });
            query.insert("fingerprint".to_string(), counted);
        }
    }
    query
}

fn security_events(asked: Asked<'_>) -> Map<String, Value> {
    let seconds = asked.seconds(
        "lastXSecondsOfEvents",
        DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
    );
    let on_lists = asked.settings.map(watchlists_asked_for);
    let mut query = asked
        .any_of("primaryEntityId", "telemetryServiceIds")
        .any_of("severityName", "severityNames")
        .any_of("className", "classNames")
        .text("message", "messageContains")
        .attributes()
        .window("time", seconds);
    for (field, on_lists) in on_lists.into_iter().flatten() {
        query.insert(field.to_string(), Value::Array(on_lists));
    }
    query
}

/// The answers of AI models, which are spans.
fn answers(asked: Asked<'_>) -> Map<String, Value> {
    let seconds = extract_lookback_seconds_with_default(
        asked.settings,
        "lastXSecondsOfCalls",
        Some("lastXSecondsOfSpans"),
        DEFAULT_LLM_LOOKBACK_SECONDS,
    )
    .min(MAX_LLM_LOOKBACK_SECONDS);
    let mut query = asked
        .any_of("primaryEntityId", "telemetryServiceIds")
        .window("startTime", seconds);
    query.insert("isLlmSpan".to_string(), json!(true));
    query
}

/// The data points a metric monitor read: its queries and formulas as the step has them, but each
/// metric by the name it is stored under, what the monitor narrowed each query to, the services
/// it read them for, and where the logs and traces of the host, container or fleet it watches are.
fn data_points(
    monitor_type: &str,
    step: &Map<String, Value>,
    check: &Value,
    ends_at: DateTime<Utc>,
) -> Option<Value> {
    let settings = metric_config_for_step(step, monitor_type);
    let setting = |name: &str| settings.and_then(|settings| settings.get(name));
    let seconds = extract_lookback_seconds_with_default(
        settings,
        "lastXSecondsOfMetrics",
        None,
        default_metric_lookback_seconds(monitor_type),
    );
    let is_promql = setting("queryLanguage").and_then(Value::as_str) == Some("PromQL");
    let (queries, formulas) = if is_promql {
        let expression = non_empty_str(setting("promQLQuery"))?;
        (vec![promql_query(expression)], Vec::new())
    } else {
        let view = view_of_step(settings, step)?;
        let list = |name: &str| items(view.get(name)).to_vec();
        (list("queryConfigs"), list("formulaConfigs"))
    };

    let mut kept = Map::from_iter([
        ("telemetryType".to_string(), json!("Metric")),
        ("telemetryQuery".to_string(), Value::Null),
    ]);
    let read_with = items(check.get("queryAttributes"));
    if read_with.len() == queries.len() {
        let added = queries.iter().zip(read_with);
        let added: Vec<Value> = added
            .map(|(query, read)| added_filters(query, read))
            .collect();
        kept.insert("metricQueryScopes".to_string(), Value::Array(added));
    }
    if monitor_type == monitor_type::METRICS {
        let mut services = string_list(setting("telemetryServiceIds"));
        let mut seen = std::collections::HashSet::new();
        services.retain(|service| seen.insert(service.clone()));
        if !services.is_empty() {
            kept.insert("metricServiceIds".to_string(), json!(services));
        }
    }
    if let Some(of_signals) = logs_and_traces_of(monitor_type, read_with) {
        kept.insert("metricSignalScopes".to_string(), of_signals);
    }
    let view = json!({
        "startAndEndDate": window(ends_at, seconds),
        "queryConfigs": queries,
        "formulaConfigs": formulas,
    });
    kept.insert("metricViewData".to_string(), view);
    Some(Value::Object(kept))
}

/// The one query of a step written in PromQL (`MonitorStepMetricMonitorUtil.getPromQLViewConfig`).
fn promql_query(expression: &str) -> Value {
    json!({
        "id": "promql",
        "metricAliasData": { "metricVariable": "promql", "title": expression },
        "metricQueryData": { "filterData": {} },
    })
}

/// The filters a query was read with that are not its own; null for none.
fn added_filters(query: &Value, read_with: &Value) -> Value {
    let own = query.pointer("/metricQueryData/filterData/attributes");
    let read_with = read_with.as_object().into_iter().flatten();
    let added: Map<String, Value> = read_with
        .filter(|(attribute, filter)| {
            own.and_then(|own| own.get(attribute.as_str())) != Some(*filter)
        })
        .map(|(attribute, filter)| (attribute.clone(), filter.clone()))
        .collect();
    if added.is_empty() {
        Value::Null
    } else {
        Value::Object(added)
    }
}

/// Where the logs and the traces of a monitored host, container host or fleet are
/// (`MonitorResourceSignalScope`): by the filters its queries were read with that a log or a span
/// has too, and the names of those that neither has.
fn logs_and_traces_of(monitor_type: &str, read_with: &[Value]) -> Option<Value> {
    const CONTAINER: [&str; 2] = ["resource.container.name", "resource.container.image.name"];
    const DEVICE: [&str; 2] = ["device.id", "iot.device.type"];
    let on_host = (HOST, HOST);
    let on_fleet = (FLEET, FLEET);
    let (of_logs, of_traces, of_neither) = match monitor_type {
        monitor_type::HOST => (vec![on_host, (UNIT, UNIT_OF_A_LOG)], on_host, None),
        monitor_type::DOCKER | monitor_type::PODMAN => {
            (vec![on_host, (RUNTIME, RUNTIME)], on_host, Some(CONTAINER))
        }
        monitor_type::IOT_DEVICE => (vec![on_fleet], on_fleet, Some(DEVICE)),
        _ => return None,
    };
    let filters_on = |attribute: &str| {
        let filters = read_with.iter().filter_map(|read| read.get(attribute));
        filters
            .filter(|filter| takes_some(filter))
            .collect::<Vec<_>>()
    };
    let of = |carried: &[(&str, &str)]| {
        let mut attributes = Map::new();
        let mut not_carried = Vec::new();
        for (on_metrics, name) in carried {
            // What is read last says it: several values leave none to look for.
            let Some(last) = filters_on(on_metrics).pop() else {
                continue;
            };
            match one_value(last) {
                Some(value) => {
                    attributes.insert((*name).to_string(), json!(value));
                }
                None => not_carried.push(*on_metrics),
            }
        }
        let others = of_neither.into_iter().flatten();
        not_carried.extend(others.filter(|attribute| !filters_on(attribute).is_empty()));
        json!({ "attributes": attributes, "notCarried": not_carried })
    };
    Some(json!({ "logs": of(&of_logs), "traces": of(&[of_traces]) }))
}

/// Whether a filter on an attribute asks for anything.
fn takes_some(filter: &Value) -> bool {
    match filter {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Object(one) if one.get("_type") == Some(&json!("Includes")) => {
            !items(one.get("value")).is_empty()
        }
        _ => true,
    }
}

/// The one value a filter takes: none for several, and none for a pattern.
fn one_value(filter: &Value) -> Option<String> {
    match filter {
        Value::String(text) => (!text.trim().is_empty()).then(|| text.clone()),
        Value::Number(_) | Value::Bool(_) => Some(js::value_to_string(filter)),
        Value::Object(one) => {
            let [only] = items(one.get("value")) else {
                return None;
            };
            match one.get("_type")?.as_str()? {
                "Includes" => one_value(only),
                "Wildcard" => literal_of(only.as_str()?),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The text a pattern without a wildcard stands for.
fn literal_of(pattern: &str) -> Option<String> {
    let mut text = String::new();
    let mut characters = pattern.chars();
    while let Some(character) = characters.next() {
        match character {
            '*' | '?' => return None,
            '\\' => text.push(characters.next().unwrap_or('\\')),
            other => text.push(other),
        }
    }
    (!text.trim().is_empty()).then_some(text)
}

/// Writes the telemetry of incidents and alerts anew that an earlier build of this server opened:
/// it kept the settings of the step there, which no page can read.
pub async fn repair_former_telemetry_queries(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let mut repaired = 0;
    for table in ["Incident", "Alert"] {
        let read = format!(
            r#"SELECT "_id", "projectId", "telemetryQuery",
                      coalesce("createdStateLog"->>'evaluatedAt', to_json("createdAt")#>>'{{}}')
                          AS "evaluatedAt"
               FROM "{table}"
               WHERE "telemetryQuery" IS NOT NULL AND NOT "telemetryQuery" ? 'telemetryType'
                 AND "_id" > $1
               ORDER BY "_id" LIMIT {ROWS_AT_ONCE}"#
        );
        let write = format!(r#"UPDATE "{table}" SET "telemetryQuery" = $2 WHERE "_id" = $1"#);
        let mut after = Uuid::nil();
        loop {
            let rows = sqlx::query(sqlx::AssertSqlSafe(read.clone()))
                .bind(after)
                .fetch_all(pool)
                .await?;
            if rows.is_empty() {
                break;
            }
            for row in &rows {
                after = row.try_get("_id")?;
                let Some(former) = whole_json(row, "telemetryQuery", table, after) else {
                    continue;
                };
                let (project_id, at) = (row.try_get("projectId")?, row.try_get("evaluatedAt")?);
                sqlx::query(sqlx::AssertSqlSafe(write.clone()))
                    .bind(after)
                    .bind(in_place_of(&former, project_id, at).map(Json))
                    .execute(pool)
                    .await?;
                repaired += 1;
            }
        }
    }
    Ok(repaired)
}

/// The query of a record that keeps the settings of a step in its place.
fn in_place_of(former: &Value, project_id: Uuid, evaluated_at: &str) -> Option<Value> {
    let step = former.as_object()?;
    let of_type = FORMERLY_KEPT
        .iter()
        .find(|(key, _)| step.contains_key(*key));
    let (_, monitor_type) = of_type?;
    let check = json!({ "evaluatedAt": evaluated_at });
    telemetry_query((project_id, monitor_type), step, &check)
}

#[cfg(test)]
mod tests;
