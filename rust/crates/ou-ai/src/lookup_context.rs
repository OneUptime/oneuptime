//! What a project has, so OneUptime AI calls its other tools with exact names and ids
//! (`lookup_context`, Node's `LookupContextTool` in `Common/Server/Utils/AI/Toolbox/ContextTools.ts`):
//! what `type` asks for - the project's telemetry services (a name to its id), its metrics' names,
//! or the keys of a signal's attributes, one metric's too, to know what `query_metrics` can filter
//! or group it by.
//!
//! The keys are read as Node's `TelemetryAttributeService.fetchAttributes` read them: from the
//! signal's rows of the last day, within a budget of rows read, each key once, in the order
//! `localeCompare` puts them, at most 5000; the lookup then keeps those holding `nameSearch` and
//! shows the first 200.
//!
//! The toolbox reads as OneUptime, for the project, and Ask AI offers it only to whoever may read
//! every table it reads (`ask_ai::tools`). So it reads the keys of the telemetry a project member
//! reads - logs, metrics, traces and exceptions - and not a security event's, which only the
//! Security roles read.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_pg::{escape_like_literal, find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::agentic::ToolExecutionOutcome;
use crate::telemetry_read_scope::TelemetryScope;
use crate::toolbox::{
    ClickHouseQueryClient, COMPANY_AI_CHATS_NOT_LEFT_OUT_MESSAGE, TELEMETRY_NOT_HELD_MESSAGE,
};

/// Viewer RBAC, ClickHouse telemetry scopes, and company AI chat privacy for [`lookup_context`].
#[derive(Clone, Copy, Default)]
pub(crate) struct LookupContextAccess<'a> {
    pub viewer: Option<(&'a PgService, &'a InteractionProps)>,
    pub telemetry_scopes: Option<&'a BTreeMap<String, TelemetryScope>>,
    pub reads_company_ai_chats: bool,
}

/// The most services a lookup lists (Node's `limit: 100`).
const MAX_SERVICES: i64 = 100;

/// The most metric names a lookup lists (Node's `limit: 200`).
const MAX_METRIC_NAMES: i64 = 200;

/// The most attribute keys a lookup shows.
const MAX_ATTRIBUTE_KEYS_SHOWN: usize = 200;

/// The most keys a signal's key list keeps (`ATTRIBUTE_KEYS_LIMIT`).
const ATTRIBUTE_KEYS_LIMIT: usize = 5000;

/// How far back keys are read (`TelemetryAttributeService.LOOKBACK_WINDOW_IN_DAYS`): keys change
/// slowly, so a day holds nearly every one in use.
const ATTRIBUTE_KEYS_LOOKBACK_DAYS: i64 = 1;

/// The most rows one key list reads (`ROWS_READ_BUDGET`): ClickHouse then answers with the keys
/// it found by then, so a busy project's day is read in seconds.
const ATTRIBUTE_KEYS_ROWS_READ_BUDGET: u64 = 1_000_000;

/// The kinds of telemetry whose keys a lookup may be asked for (`TelemetryType`).
const TELEMETRY_TYPES: [&str; 6] = [
    "Metric",
    "Trace",
    "Log",
    "Exception",
    "Profile",
    "SecurityEvent",
];

/// Where a kind of telemetry's keys are read (`TelemetryAttributeService.getTelemetrySource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeySource {
    table: &'static str,
    /// The column a row's time is in.
    time_column: &'static str,
    /// The table keeps every version of a point (a metric OneUptime records itself), read
    /// through each point's latest.
    keeps_versions: bool,
}

/// Where `telemetry_type`'s keys are read, `metric_name`'s for a metric; none for a profile,
/// which has none, and for a security event (see the module's words).
fn key_source(telemetry_type: &str, metric_name: Option<&str>) -> Option<KeySource> {
    let source = |table, time_column, keeps_versions| KeySource {
        table,
        time_column,
        keeps_versions,
    };
    match telemetry_type {
        "Log" => Some(source("LogItemV3", "time", false)),
        "Metric" if metric_name.is_some_and(ou_db_ch::is_mutable_metric_name) => {
            Some(source("MutableMetricItem", "time", true))
        }
        "Metric" => Some(source("MetricItemV3", "time", false)),
        "Trace" => Some(source("SpanItemV3", "startTime", false)),
        "Exception" => Some(source("ExceptionItemV3", "time", false)),
        _ => None,
    }
}

/// A text argument, trimmed, when it holds anything (`ToolArgs.getString`).
fn text_argument<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// `text` as ClickHouse reads a quoted string's inside.
fn clickhouse_text(text: &str) -> String {
    ou_db_ch::escape_clickhouse_string(text)
}

fn outcome(answer: Value, row_count: usize) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        success: true,
        text: answer.to_string(),
        row_count: Some(row_count),
        error_message: None,
        details: None,
    }
}

/// `lookup_context` for `project_id`, as `args` ask it, held to `access`.
pub(crate) async fn lookup_context(
    pool: &PgPool,
    clickhouse: Option<&dyn ClickHouseQueryClient>,
    project_id: Uuid,
    args: &Value,
    access: LookupContextAccess<'_>,
) -> Result<ToolExecutionOutcome, String> {
    let name_search = text_argument(args, "nameSearch");
    match text_argument(args, "type") {
        Some("services") => services(pool, project_id, name_search, access.viewer).await,
        Some("metricNames") => metric_names(pool, project_id, name_search, access.viewer).await,
        Some("attributeKeys") => {
            attribute_keys(pool, clickhouse, project_id, args, name_search, access).await
        }
        other => Err(format!(
            "Invalid lookup type: {}. Use one of: services, metricNames, attributeKeys.",
            other.unwrap_or("undefined")
        )),
    }
}

/// `%text%` for `ILIKE ... ESCAPE '\'` (`QueryHelper.search`).
fn search_pattern(name_search: Option<&str>) -> Option<String> {
    name_search.map(|text| format!("%{}%", escape_like_literal(text)))
}

fn pg_row_string(row: &Map<String, Value>, key: &str) -> Option<String> {
    let val = row.get(key)?;
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Object(obj) if obj.contains_key("_type") => {
            obj.get("value").and_then(Value::as_str).map(str::to_string)
        }
        _ => None,
    }
}

/// The project's telemetry services, by name, each with its id.
async fn services(
    pool: &PgPool,
    project_id: Uuid,
    name_search: Option<&str>,
    viewer: Option<(&PgService, &InteractionProps)>,
) -> Result<ToolExecutionOutcome, String> {
    if let Some((service, props)) = viewer {
        let table = find_table("Service").ok_or_else(|| "Unknown table: Service".to_string())?;
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        if let Some(search) = name_search {
            query.insert(
                "name".to_string(),
                json!({ "_type": "Search", "value": search }),
            );
        }
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
        ]);
        let sort = Map::from_iter([("name".to_string(), json!("ASC"))]);
        let found = service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                u32::try_from(MAX_SERVICES).unwrap_or(100),
                props,
                false,
            )
            .await
            .map_err(|error| format!("Could not read the project's services: {error}"))?;
        let services: Vec<Value> = found
            .rows
            .iter()
            .map(|row| {
                json!({
                    "id": pg_row_string(row, "_id"),
                    "name": pg_row_string(row, "name"),
                })
            })
            .collect();
        let count = services.len();
        return Ok(outcome(json!({ "services": services }), count));
    }

    let rows = sqlx::query(
        r#"SELECT "_id", "name" FROM "Service"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND ($2::text IS NULL OR CAST("name" AS TEXT) ILIKE $2 ESCAPE '\')
           ORDER BY "name" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(search_pattern(name_search))
    .bind(MAX_SERVICES)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("Could not read the project's services: {error}"))?;
    let services: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<Uuid, _>("_id").ok().map(|id| id.to_string()),
                "name": row.try_get::<Option<String>, _>("name").ok().flatten(),
            })
        })
        .collect();
    let count = services.len();
    Ok(outcome(json!({ "services": services }), count))
}

/// The names of the project's metrics.
async fn metric_names(
    pool: &PgPool,
    project_id: Uuid,
    name_search: Option<&str>,
    viewer: Option<(&PgService, &InteractionProps)>,
) -> Result<ToolExecutionOutcome, String> {
    if let Some((service, props)) = viewer {
        let table =
            find_table("MetricType").ok_or_else(|| "Unknown table: MetricType".to_string())?;
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        if let Some(search) = name_search {
            query.insert(
                "name".to_string(),
                json!({ "_type": "Search", "value": search }),
            );
        }
        let select = Map::from_iter([("name".to_string(), Value::Bool(true))]);
        let sort = Map::from_iter([("name".to_string(), json!("ASC"))]);
        let found = service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                u32::try_from(MAX_METRIC_NAMES).unwrap_or(200),
                props,
                false,
            )
            .await
            .map_err(|error| format!("Could not read the project's metric names: {error}"))?;
        let names: Vec<Option<String>> = found
            .rows
            .iter()
            .map(|row| pg_row_string(row, "name"))
            .collect();
        let count = names.len();
        return Ok(outcome(json!({ "metricNames": names }), count));
    }

    let names: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "name" FROM "MetricType"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND ($2::text IS NULL OR CAST("name" AS TEXT) ILIKE $2 ESCAPE '\')
           ORDER BY "name" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(search_pattern(name_search))
    .bind(MAX_METRIC_NAMES)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("Could not read the project's metric names: {error}"))?;
    let count = names.len();
    Ok(outcome(json!({ "metricNames": names }), count))
}

/// The keys of a signal's attributes: those holding `name_search`, the first 200 shown, and how
/// many there are.
async fn attribute_keys(
    pool: &PgPool,
    clickhouse: Option<&dyn ClickHouseQueryClient>,
    project_id: Uuid,
    args: &Value,
    name_search: Option<&str>,
    access: LookupContextAccess<'_>,
) -> Result<ToolExecutionOutcome, String> {
    let telemetry_type = text_argument(args, "telemetryType").unwrap_or("Log");
    if !TELEMETRY_TYPES.contains(&telemetry_type) {
        return Err(format!("Invalid telemetryType: {telemetry_type}"));
    }
    // One metric's keys, when one is named: what query_metrics can filter and group it by.
    let metric_name = text_argument(args, "metricName").filter(|_| telemetry_type == "Metric");
    let keys = match key_source(telemetry_type, metric_name) {
        Some(source) => {
            let clickhouse = clickhouse.ok_or_else(|| {
                "ClickHouse query client is not configured for telemetry tool execution."
                    .to_string()
            })?;
            read_keys(pool, clickhouse, project_id, source, metric_name, access).await?
        }
        None => Vec::new(),
    };
    let wanted = name_search.map(str::to_lowercase);
    let found: Vec<String> = keys
        .into_iter()
        .filter(|key| {
            wanted
                .as_deref()
                .is_none_or(|wanted| key.to_lowercase().contains(wanted))
        })
        .collect();
    let count = found.len();
    let shown: Vec<&String> = found.iter().take(MAX_ATTRIBUTE_KEYS_SHOWN).collect();
    let mut answer = json!({
        "telemetryType": telemetry_type,
        "attributeKeys": shown,
        "count": count,
    });
    if let (Some(name), Some(fields)) = (metric_name, answer.as_object_mut()) {
        fields.insert("metricName".to_string(), json!(name));
    }
    Ok(outcome(answer, count))
}

/// The SQL that lists `source`'s keys for the project since `since` (`buildAttributesStatement`,
/// `buildMutableMetricAttributesStatement`), with any viewer telemetry scopes and company AI chat
/// exclusions applied right beside `projectId`.
fn keys_sql(
    source: KeySource,
    project_id: Uuid,
    metric_name: Option<&str>,
    since: &str,
    scope_conditions: &[String],
) -> String {
    let name = metric_name
        .map(|name| format!(" AND name = '{}'", clickhouse_text(name)))
        .unwrap_or_default();
    let extra = if scope_conditions.is_empty() {
        String::new()
    } else {
        format!(" AND {}", scope_conditions.join(" AND "))
    };
    let (table, time) = (source.table, source.time_column);
    if source.keeps_versions {
        // Each point's latest version, as the metric's own reads take it.
        return format!(
            "SELECT arrayDistinct(arrayFlatten(groupUniqArrayArray(attributeKeys))) AS keys FROM (\
             SELECT argMax({time}, version) AS {time}, argMax(attributes, version) AS attributes, \
             argMax(attributeKeys, version) AS attributeKeys, \
             argMax(retentionDate, version) AS retentionDate, argMax(isDeleted, version) AS isDeleted \
             FROM {table} WHERE projectId = '{project_id}'{extra}{name} \
             GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
             ) WHERE isDeleted = false AND retentionDate >= now() \
             AND {time} >= parseDateTime64BestEffort('{since}') AND NOT empty(attributeKeys)"
        );
    }
    format!(
        "SELECT arrayDistinct(arrayFlatten(groupUniqArrayArray(attributeKeys))) AS keys \
         FROM {table} WHERE projectId = '{project_id}'{extra} AND NOT empty(attributeKeys) \
         AND {time} >= parseDateTime64BestEffort('{since}'){name}"
    )
}

/// What one key list may read: the shared scan bounds, and for a table of plain rows a budget
/// of rows read (`keyListSettings`). A table that keeps every version of a point is small and
/// read whole: a budget would cut a point's versions in half.
fn keys_settings(source: KeySource) -> Vec<(&'static str, String)> {
    let mut settings = vec![
        (
            "max_block_size",
            ou_db_ch::settings::AGGREGATION_SCAN_MAX_BLOCK_SIZE.to_string(),
        ),
        (
            "preferred_block_size_bytes",
            ou_db_ch::settings::AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_BYTES.to_string(),
        ),
        (
            "max_threads",
            ou_db_ch::settings::AGGREGATION_SCAN_MAX_THREADS.to_string(),
        ),
    ];
    if !source.keeps_versions {
        settings.push((
            "max_rows_to_read",
            ATTRIBUTE_KEYS_ROWS_READ_BUDGET.to_string(),
        ));
        settings.push(("read_overflow_mode", "break".to_string()));
    }
    settings
}

/// `source`'s keys for the project: each once, trimmed, in `localeCompare`'s order, at most
/// [`ATTRIBUTE_KEYS_LIMIT`] (`fetchAttributesFromDatabase`), scoped to `access`.
async fn read_keys(
    pool: &PgPool,
    clickhouse: &dyn ClickHouseQueryClient,
    project_id: Uuid,
    source: KeySource,
    metric_name: Option<&str>,
    access: LookupContextAccess<'_>,
) -> Result<Vec<String>, String> {
    let mut scope_conditions = Vec::new();
    if let Some(scopes) = access.telemetry_scopes {
        let scope_table = if source.table == "MutableMetricItem" {
            "MetricItemV3"
        } else {
            source.table
        };
        let scope = scopes
            .get(scope_table)
            .ok_or_else(|| TELEMETRY_NOT_HELD_MESSAGE.to_string())?;
        if !scope.is_project_wide() {
            scope_conditions.extend(scope.conditions());
        }
    }
    if !access.reads_company_ai_chats && source.table == "SpanItemV3" {
        let restricted = crate::insight_scan::restricted_service_ids(pool, project_id)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "the company AI tools' services were not read");
                COMPANY_AI_CHATS_NOT_LEFT_OUT_MESSAGE.to_string()
            })?;
        if !restricted.is_empty() {
            let mut left_out: Vec<String> = restricted
                .iter()
                .map(|id| format!("'{}'", clickhouse_text(&id.to_lowercase())))
                .collect();
            left_out.sort();
            scope_conditions.push(format!("primaryEntityId NOT IN ({})", left_out.join(", ")));
        }
    }
    let since = (Utc::now() - ChronoDuration::days(ATTRIBUTE_KEYS_LOOKBACK_DAYS))
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let rows = clickhouse
        .query_json_rows_with_settings(
            &keys_sql(source, project_id, metric_name, &since, &scope_conditions),
            &keys_settings(source),
        )
        .await?;
    let mut keys: Vec<String> = rows
        .first()
        .and_then(|row| row.get("keys"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string)
        .collect();
    keys.sort_by(|a, b| locale_compare(a, b).then_with(|| a.cmp(b)));
    keys.dedup();
    keys.truncate(ATTRIBUTE_KEYS_LIMIT);
    Ok(keys)
}

/// CLDR root's order of the ASCII characters that weigh, before the letters: spaces, then
/// punctuation and symbols, then digits.
const ROOT_ORDER_BEFORE_LETTERS: &str =
    "\t\n\u{b}\u{c}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789";

/// A character's place in ICU's root order, case aside; none for a control character, which
/// weighs nothing.
fn root_primary(c: char) -> Option<u32> {
    if let Some(at) = ROOT_ORDER_BEFORE_LETTERS.chars().position(|o| o == c) {
        return u32::try_from(at).ok();
    }
    if c.is_ascii_alphabetic() {
        return Some(0x100 + u32::from(c.to_ascii_lowercase()) - u32::from('a'));
    }
    if c.is_control() {
        return None;
    }
    Some(0x200 + u32::from(c.to_lowercase().next().unwrap_or(c)))
}

/// `a.localeCompare(b)` as Node's default locale orders ASCII text (as
/// `ou_database_agent::js::locale_compare` does): spaces, punctuation and symbols in CLDR's
/// order, digits, then letters, case aside; where that ties, a lower case letter before its
/// capital.
fn locale_compare(a: &str, b: &str) -> Ordering {
    let primaries = |text: &str| text.chars().filter_map(root_primary).collect::<Vec<_>>();
    let cases = |text: &str| {
        text.chars()
            .filter(|c| root_primary(*c).is_some())
            .map(char::is_uppercase)
            .collect::<Vec<_>>()
    };
    primaries(a)
        .cmp(&primaries(b))
        .then_with(|| cases(a).cmp(&cases(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_ordered_as_locale_compare_orders_them() {
        let mut keys = vec![
            "http.method",
            "Host.name",
            "http_method",
            "host.name",
            "2xx",
            "a b",
        ];
        keys.sort_by(|a, b| locale_compare(a, b).then_with(|| a.cmp(b)));
        assert_eq!(
            keys,
            [
                "2xx",
                "a b",
                "host.name",
                "Host.name",
                "http_method",
                "http.method"
            ]
        );
    }

    #[test]
    fn a_metric_recorded_by_oneuptime_is_read_through_its_latest_versions() {
        assert_eq!(
            key_source("Metric", Some("oneuptime.incident.time-to-resolve")),
            Some(KeySource {
                table: "MutableMetricItem",
                time_column: "time",
                keeps_versions: true,
            })
        );
        assert_eq!(
            key_source("Metric", Some("cart.size")).map(|source| source.table),
            Some("MetricItemV3")
        );
        assert_eq!(
            key_source("Trace", None).map(|source| source.time_column),
            Some("startTime")
        );
        assert_eq!(key_source("Profile", None), None);
        assert_eq!(key_source("SecurityEvent", None), None);
        let settings = keys_settings(KeySource {
            table: "MutableMetricItem",
            time_column: "time",
            keeps_versions: true,
        });
        assert!(settings.iter().all(|(name, _)| *name != "max_rows_to_read"));
    }

    #[test]
    fn a_metric_name_is_quoted_as_clickhouse_reads_it() {
        let sql = keys_sql(
            KeySource {
                table: "MetricItemV3",
                time_column: "time",
                keeps_versions: false,
            },
            Uuid::nil(),
            Some("it's\\here"),
            "2026-12-18T10:00:00.000Z",
            &["primaryEntityId IN ('svc-1')".to_string()],
        );
        assert!(sql.ends_with(" AND name = 'it\\'s\\\\here'"), "{sql}");
        assert!(
            sql.contains("projectId = '00000000-0000-0000-0000-000000000000' AND primaryEntityId IN ('svc-1')"),
            "{sql}"
        );

        let mutable_sql = keys_sql(
            KeySource {
                table: "MutableMetricItem",
                time_column: "time",
                keeps_versions: true,
            },
            Uuid::nil(),
            Some("oneuptime.incident.time-to-resolve"),
            "2026-12-18T10:00:00.000Z",
            &["primaryEntityId IN ('svc-1')".to_string()],
        );
        assert!(
            mutable_sql.contains("FROM MutableMetricItem WHERE projectId = '00000000-0000-0000-0000-000000000000' AND primaryEntityId IN ('svc-1')"),
            "{mutable_sql}"
        );
    }
}

#[cfg(test)]
#[path = "lookup_context_tests.rs"]
mod coverage_tests;
