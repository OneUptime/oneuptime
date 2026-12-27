//! The queries queue discovery reads a window's messaging telemetry with (the SQL half of
//! Node's `MessageQueueDiscovery.ts`): one grouped query over the spans and one over the
//! curated broker and messaging client datapoints, selecting and grouping on exactly the keys
//! the resolvers read, so every span or datapoint of a group resolves as each of them did at
//! ingest; and the query of the projects that sent such datapoints.
//!
//! Node's comments say why each rule holds; this keeps their names, so the two read side by
//! side. The parity test holds the text to the SQL Node's own builders write.

use crate::metric_catalog::{message_queue_broker_metric_names, MESSAGING_CLIENT_METRIC_NAMES};
use crate::metric_catalog_data::MESSAGE_QUEUE_METRICS;
use crate::resolver::{
    messaging_metric_resolver_input_attributes, messaging_resolver_input_attributes,
    AZURE_MESSAGING_PROVIDER_NAMESPACES, AZURE_RESOURCE_PROVIDER_ATTRIBUTES,
    MESSAGING_DESTINATION_ATTRIBUTES, MESSAGING_SYSTEM_ATTRIBUTE,
    MESSAGING_TEMPORARY_FLAG_ATTRIBUTES, MESSAGING_TRIGGER_ATTRIBUTES,
    RABBITMQ_ROUTING_KEY_ATTRIBUTES,
};
use crate::system::{
    messaging_broker_metrics_source, messaging_system_descriptor, BrokerMetricsSource,
};

/// `MESSAGE_QUEUE_SPAN_SQL_MARKER`.
pub const MESSAGE_QUEUE_SPAN_SQL_MARKER: &str = "message-queue-span-discovery";
/// `MESSAGE_QUEUE_METRIC_SQL_MARKER`.
pub const MESSAGE_QUEUE_METRIC_SQL_MARKER: &str = "message-queue-metric-discovery";
/// `MESSAGE_QUEUE_METRIC_PROJECTS_SQL_MARKER`.
pub const MESSAGE_QUEUE_METRIC_PROJECTS_SQL_MARKER: &str = "message-queue-metric-projects";

/// `MESSAGE_QUEUE_LATE_METRIC_MINUTES`: how much further back than the span window the metric
/// query reads the metrics a cloud provider's monitoring API reports late.
pub const MESSAGE_QUEUE_LATE_METRIC_MINUTES: i64 = 45;

/// `MESSAGE_QUEUE_DISCOVERY_EXCLUDED_SPAN_KIND`: the one stored span kind the span query
/// leaves out.
pub const MESSAGE_QUEUE_DISCOVERY_EXCLUDED_SPAN_KIND: &str = "SPAN_KIND_SERVER";

/// `MESSAGE_QUEUE_DISCOVERY_SHADOWED_VALUE`: what a destination key the resolver reads only
/// for blankness holds in the span query's rows (rule 2).
pub const MESSAGE_QUEUE_DISCOVERY_SHADOWED_VALUE: &str = "*";

/// `MESSAGE_QUEUE_NATS_GENERATED_SUBJECTS`: the NATS subjects the resolver names no queue for,
/// lowercased (rule 1).
pub const MESSAGE_QUEUE_NATS_GENERATED_SUBJECTS: [&str; 2] = ["_inbox", "$js.ack"];

/// `MESSAGE_QUEUE_RABBITMQ_DEFAULT_EXCHANGES`: the non-empty spellings of RabbitMQ's default
/// exchange, lowercased (rule 3).
pub const MESSAGE_QUEUE_RABBITMQ_DEFAULT_EXCHANGES: [&str; 2] = ["amq.default", "<default>"];

/// `MESSAGE_QUEUE_RANKED_ROWS_PER_CAPPED_ROW`: how many grouped rows, per row the cap keeps,
/// are ranked for it.
pub const MESSAGE_QUEUE_RANKED_ROWS_PER_CAPPED_ROW: i64 = 50;

/// `MESSAGE_QUEUE_DISCOVERY_MAX_EXECUTION_SECONDS`: the queue queries end on the server first.
pub const MESSAGE_QUEUE_DISCOVERY_MAX_EXECUTION_SECONDS: u64 = 45;

/// `QUERY_SETTINGS` of `ServiceDependencyDiscovery.ts`.
const QUERY_SETTINGS: &str = "SETTINGS max_execution_time = 60, timeout_overflow_mode = 'break', max_memory_usage = 2000000000, max_bytes_before_external_group_by = 1000000000, max_bytes_before_external_sort = 1000000000";

/// `AnalyticsTableName.Span`.
const SPAN_TABLE: &str = "SpanItemV3";
/// `AnalyticsTableName.Metric`.
const METRIC_TABLE: &str = "MetricItemV3";

/// `SpanStatus.Error`.
const SPAN_STATUS_ERROR: i64 = 2;

/// `notRumClientRowSql` (#10539): a RUM client's rows are never read.
const NOT_RUM_CLIENT_ROW_SQL: &str = "(ifNull(primaryEntityType, '') != 'RealUserMonitor' AND NOT has(attributeKeys, 'resource.oneuptime.rum.client.kind'))";

/// A window a query reads (`MessageQueueDiscoveryWindow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryWindow {
    /// The project.
    pub project_id: String,
    /// ClickHouse `DateTime64` expressions, `toDateTime64('…', 9)`.
    pub start_sql: String,
    /// The window's end, likewise.
    pub end_sql: String,
    /// The grouped rows returned at most.
    pub max_rows: i64,
}

/// `uniqueSorted`.
fn unique_sorted(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut values: Vec<String> = values.into_iter().collect();
    values.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    values.dedup();
    values
}

/// `MESSAGE_QUEUE_DISCOVERY_METRIC_NAMES`: every curated broker metric and every messaging
/// client metric, the names the metric query reads.
pub fn message_queue_discovery_metric_names() -> Vec<String> {
    unique_sorted(
        message_queue_broker_metric_names()
            .into_iter()
            .chain(MESSAGING_CLIENT_METRIC_NAMES)
            .map(str::to_string),
    )
}

/// `MESSAGE_QUEUE_LATE_METRIC_NAMES`: the curated metrics a cloud provider's monitoring API
/// reports, read further back.
pub fn message_queue_late_metric_names() -> Vec<String> {
    unique_sorted(
        MESSAGE_QUEUE_METRICS
            .iter()
            .filter(|descriptor| {
                matches!(
                    messaging_broker_metrics_source(descriptor.system),
                    BrokerMetricsSource::CloudMonitoring(..)
                )
            })
            .map(|descriptor| descriptor.metric_name.to_string()),
    )
}

/// `escapeSql`: a text inside a ClickHouse string literal.
pub fn escape_sql(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\'', "\\'")
}

/// `sqlString`.
fn sql_string(value: &str) -> String {
    format!("'{}'", escape_sql(value))
}

/// `sqlArray`.
fn sql_array<S: AsRef<str>>(values: &[S]) -> String {
    let values: Vec<String> = values
        .iter()
        .map(|value| sql_string(value.as_ref()))
        .collect();
    format!("[{}]", values.join(", "))
}

/// `sqlTuple`.
fn sql_tuple<S: AsRef<str>>(values: &[S]) -> String {
    let values: Vec<String> = values
        .iter()
        .map(|value| sql_string(value.as_ref()))
        .collect();
    format!("({})", values.join(", "))
}

/// `getMessagingDiscoveryColumn`: the column a query selects the attribute at `index` of its
/// key list as.
pub fn messaging_discovery_column(index: usize) -> String {
    format!("a{index}")
}

/// The trigger keys whose mere presence (non-blank) admits a span.
fn presence_trigger_attributes() -> Vec<&'static str> {
    MESSAGING_TRIGGER_ATTRIBUTES
        .iter()
        .copied()
        .filter(|key| !AZURE_RESOURCE_PROVIDER_ATTRIBUTES.contains(key))
        .collect()
}

/// `spanKindSql`.
fn span_kind_sql() -> String {
    format!(
        "ifNull(kind, '') != {}",
        sql_string(MESSAGE_QUEUE_DISCOVERY_EXCLUDED_SPAN_KIND)
    )
}

/// `attributeColumnsSql`.
fn attribute_columns_sql(keys: &[&str]) -> String {
    keys.iter()
        .enumerate()
        .map(|(index, key)| {
            format!(
                "attributes[{}] AS {}",
                sql_string(key),
                messaging_discovery_column(index)
            )
        })
        .collect::<Vec<_>>()
        .join(",\n      ")
}

/// `attributeColumnNames`.
fn attribute_column_names(keys: &[&str]) -> String {
    (0..keys.len())
        .map(messaging_discovery_column)
        .collect::<Vec<_>>()
        .join(", ")
}

/// `rowCap`: a usable LIMIT, at least 1.
fn row_cap(max_rows: i64) -> i64 {
    max_rows.max(1)
}

/// `spanTriggerSql`.
fn span_trigger_sql() -> String {
    let mut checks = vec![format!(
        "hasAny(attributeKeys, {})",
        sql_array(&presence_trigger_attributes())
    )];
    for key in AZURE_RESOURCE_PROVIDER_ATTRIBUTES {
        checks.push(format!(
            "multiSearchAnyCaseInsensitive(attributes[{}], {})",
            sql_string(key),
            sql_array(&AZURE_MESSAGING_PROVIDER_NAMESPACES)
        ));
    }
    checks.join(" OR ")
}

/// `systemSpellings`: a system's spellings the catalog maps to it, lowercased.
fn system_spellings(system: &str) -> Vec<String> {
    let spellings: Vec<String> = match messaging_system_descriptor(system) {
        Some(descriptor) => std::iter::once(descriptor.system)
            .chain(descriptor.aliases.iter().copied())
            .map(str::to_lowercase)
            .collect(),
        None => vec![system.to_lowercase()],
    };
    unique_sorted(spellings)
}

/// `storedAttributeSql`.
fn stored_attribute_sql(key: &str) -> String {
    format!("attributes[{}]", sql_string(key))
}

/// `destinationTextAlias`.
fn destination_text_alias(position: usize) -> String {
    format!("destinationText{position}")
}

const STORED_DESTINATIONS_ALIAS: &str = "storedDestinations";
const FIRST_STORED_DESTINATION_ALIAS: &str = "firstStoredDestination";

/// `spanAliasesSql`.
fn span_aliases_sql() -> String {
    let mut aliases: Vec<String> = MESSAGING_DESTINATION_ATTRIBUTES
        .iter()
        .enumerate()
        .map(|(position, key)| {
            format!(
                "match({}, '[!-~]') AS {}",
                stored_attribute_sql(key),
                destination_text_alias(position)
            )
        })
        .collect();
    aliases.push(format!(
        "concat({}) AS {STORED_DESTINATIONS_ALIAS}",
        MESSAGING_DESTINATION_ATTRIBUTES
            .iter()
            .map(|key| stored_attribute_sql(key))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    aliases.push(format!(
        "lower(ifNull(coalesce({}), '')) AS {FIRST_STORED_DESTINATION_ALIAS}",
        MESSAGING_DESTINATION_ATTRIBUTES
            .iter()
            .map(|key| format!("nullIf({}, '')", stored_attribute_sql(key)))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    aliases.join(",\n          ")
}

/// `anyDestinationTextSql`: whether any of the first `count` destination keys certainly
/// holds text.
fn any_destination_text_sql(count: usize) -> String {
    format!(
        "({})",
        (0..count.min(MESSAGING_DESTINATION_ATTRIBUTES.len()))
            .map(destination_text_alias)
            .collect::<Vec<_>>()
            .join(" OR ")
    )
}

/// `certainlyNoQueueSql` (rule 1).
fn certainly_no_queue_sql() -> String {
    let mut checks: Vec<String> = MESSAGING_TEMPORARY_FLAG_ATTRIBUTES
        .iter()
        .map(|key| format!("lower({}) = 'true'", stored_attribute_sql(key)))
        .collect();
    let mut generated = vec![format!(
        "{FIRST_STORED_DESTINATION_ALIAS} IN {}",
        sql_tuple(&MESSAGE_QUEUE_NATS_GENERATED_SUBJECTS)
    )];
    for subject in MESSAGE_QUEUE_NATS_GENERATED_SUBJECTS {
        generated.push(format!(
            "startsWith({FIRST_STORED_DESTINATION_ALIAS}, {})",
            sql_string(&format!("{subject}."))
        ));
    }
    checks.push(format!(
        "(lower({}) IN {} AND ({}))",
        stored_attribute_sql(MESSAGING_SYSTEM_ATTRIBUTE),
        sql_tuple(&system_spellings("nats")),
        generated.join(" OR ")
    ));
    checks.join(" OR ")
}

/// `destinationColumnSql` (rule 2).
fn destination_column_sql(key: &str) -> String {
    let stored = stored_attribute_sql(key);
    match MESSAGING_DESTINATION_ATTRIBUTES
        .iter()
        .position(|candidate| *candidate == key)
    {
        Some(position) if position > 0 => format!(
            "if({} AND {}, {}, {stored})",
            any_destination_text_sql(position),
            destination_text_alias(position),
            sql_string(MESSAGE_QUEUE_DISCOVERY_SHADOWED_VALUE)
        ),
        _ => stored,
    }
}

/// `routingKeyColumnSql` (rule 3).
fn routing_key_column_sql(key: &str) -> String {
    format!(
        "if({} AND NOT multiSearchAny({STORED_DESTINATIONS_ALIAS}, {}) AND NOT multiSearchAnyCaseInsensitive({STORED_DESTINATIONS_ALIAS}, {}), '', {})",
        any_destination_text_sql(MESSAGING_DESTINATION_ATTRIBUTES.len()),
        sql_array(&[":", ","]),
        sql_array(&MESSAGE_QUEUE_RABBITMQ_DEFAULT_EXCHANGES),
        stored_attribute_sql(key)
    )
}

/// `spanAttributeColumnSql`.
fn span_attribute_column_sql(key: &str) -> String {
    if MESSAGING_DESTINATION_ATTRIBUTES.contains(&key) {
        destination_column_sql(key)
    } else if RABBITMQ_ROUTING_KEY_ATTRIBUTES.contains(&key) {
        routing_key_column_sql(key)
    } else {
        stored_attribute_sql(key)
    }
}

/// `spanAttributeColumnsSql`.
fn span_attribute_columns_sql(keys: &[&str]) -> String {
    keys.iter()
        .enumerate()
        .map(|(index, key)| {
            format!(
                "{} AS {}",
                span_attribute_column_sql(key),
                messaging_discovery_column(index)
            )
        })
        .collect::<Vec<_>>()
        .join(",\n          ")
}

/// `rotationSql`: a row's place in this run's rotating order.
fn rotation_sql(start_sql: &str, values: &str) -> String {
    format!("cityHash64(toUnixTimestamp64Milli({start_sql}), {values}) AS rotation")
}

/// `rotatingShareOrderSql`: each share's busiest row, a rotating one, its next busiest, and so
/// on, through a top-N heap of the grouped rows.
fn rotating_share_order_sql(
    grouped_sql: &str,
    columns: &str,
    share_sql: &str,
    count_column: &str,
    max_rows: i64,
) -> String {
    let cap = row_cap(max_rows);
    format!(
        "SELECT {columns}
    FROM (
      SELECT
        *,
        row_number() OVER (PARTITION BY {share_sql} ORDER BY {count_column} DESC, rotation) AS busiestRank,
        row_number() OVER (PARTITION BY {share_sql} ORDER BY rotation) AS rotationRank
      FROM ({grouped_sql}
        ORDER BY {count_column} DESC, rotation
        LIMIT {}
      )
    )
    ORDER BY least(2 * busiestRank - 1, 2 * rotationRank), {count_column} DESC, rotation
    LIMIT {cap}",
        cap * MESSAGE_QUEUE_RANKED_ROWS_PER_CAPPED_ROW
    )
}

/// `withSettings`: a SETTINGS clause with `overrides` in place of the settings of the same
/// name, or after them.
fn with_settings(clause: &str, overrides: &[(&str, String)]) -> String {
    let mut settings: Vec<(String, String)> = Vec::new();
    let body = clause.trim();
    let body = body.strip_prefix("SETTINGS").map_or(body, str::trim_start);
    for setting in body.split(',') {
        let (name, value) = setting.split_once('=').unwrap_or((setting, ""));
        let (name, value) = (name.trim().to_string(), value.trim().to_string());
        match settings.iter_mut().find(|(existing, _)| *existing == name) {
            Some(slot) => slot.1 = value,
            None => settings.push((name, value)),
        }
    }
    for (name, value) in overrides {
        match settings.iter_mut().find(|(existing, _)| existing == name) {
            Some(slot) => slot.1.clone_from(value),
            None => settings.push((name.to_string(), value.clone())),
        }
    }
    format!(
        "SETTINGS {}",
        settings
            .iter()
            .map(|(name, value)| format!("{name} = {value}"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `MESSAGE_QUEUE_DISCOVERY_QUERY_SETTINGS`: `QUERY_SETTINGS`' memory limit and spills, and a
/// time limit of its own at which the query fails.
pub fn message_queue_discovery_query_settings() -> String {
    with_settings(
        QUERY_SETTINGS,
        &[
            (
                "max_execution_time",
                MESSAGE_QUEUE_DISCOVERY_MAX_EXECUTION_SECONDS.to_string(),
            ),
            ("timeout_overflow_mode", "'throw'".to_string()),
        ],
    )
}

fn build_messaging_span_discovery_sql_with_project_expr(
    window: &DiscoveryWindow,
    project_expr: &str,
) -> String {
    let keys = messaging_resolver_input_attributes();
    let columns = attribute_column_names(&keys);
    let share = messaging_discovery_column(
        keys.iter()
            .position(|key| *key == MESSAGING_SYSTEM_ATTRIBUTE)
            .unwrap_or_default(),
    );
    let grouped = format!(
        "
        WITH
          {aliases}
        SELECT
          kind,
          {attribute_columns},
          count() AS spanCount,
          countIf(statusCode = {SPAN_STATUS_ERROR}) AS errorCount,
          toUnixTimestamp64Milli(max(startTime)) AS lastSeenUnixMs,
          {rotation}
        FROM {SPAN_TABLE}
        WHERE projectId = {project_expr}
          AND startTime >= {start}
          AND startTime < {end}
          AND {kind}
          AND {NOT_RUM_CLIENT_ROW_SQL}
          AND hasAny(attributeKeys, {triggers})
          AND ({trigger})
          AND NOT ({no_queue})
        GROUP BY kind, {columns}",
        aliases = span_aliases_sql(),
        attribute_columns = span_attribute_columns_sql(&keys),
        rotation = rotation_sql(&window.start_sql, &format!("ifNull(kind, ''), {columns}")),
        start = window.start_sql,
        end = window.end_sql,
        kind = span_kind_sql(),
        triggers = sql_array(&MESSAGING_TRIGGER_ATTRIBUTES),
        trigger = span_trigger_sql(),
        no_queue = certainly_no_queue_sql(),
    );
    format!(
        "
    /* {MESSAGE_QUEUE_SPAN_SQL_MARKER} */
    {}
    {}
  ",
        rotating_share_order_sql(
            &grouped,
            &format!("kind, {columns}, spanCount, errorCount, lastSeenUnixMs"),
            &share,
            "spanCount",
            window.max_rows,
        ),
        message_queue_discovery_query_settings()
    )
}

/// `buildMessagingSpanDiscoverySql`: one row per span kind and value of every attribute the
/// span resolver reads, folded where it reads no more than a placeholder, with how many
/// spans, how many failed and when the newest started.
#[cfg(any(test, feature = "testkit"))]
pub fn build_messaging_span_discovery_sql(window: &DiscoveryWindow) -> String {
    build_messaging_span_discovery_sql_with_project_expr(window, &sql_string(&window.project_id))
}

/// Returns `(prefix, suffix)` around the `projectId = <param>` placeholder so callers
/// backed by `ou_db_ch::Statement` can bind `projectId` as a query parameter instead of
/// interpolating a string literal.
pub fn build_messaging_span_discovery_sql_parts(window: &DiscoveryWindow) -> (String, String) {
    const SENTINEL: &str = "__OU_MQ_PROJECT_PARAM__";
    let rendered = build_messaging_span_discovery_sql_with_project_expr(window, SENTINEL);
    rendered
        .split_once(SENTINEL)
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .unwrap_or((rendered, String::new()))
}

/// `metricWindowSql`: the window, reaching further back for the cloud-monitoring metrics
/// alone.
fn metric_window_sql(start_sql: &str, end_sql: &str) -> String {
    format!(
        "time >= {start_sql} - INTERVAL {MESSAGE_QUEUE_LATE_METRIC_MINUTES} MINUTE
      AND time < {end_sql}
      AND (time >= {start_sql} OR name IN {})",
        sql_tuple(&message_queue_late_metric_names())
    )
}

fn build_messaging_metric_discovery_sql_with_project_expr(
    window: &DiscoveryWindow,
    project_expr: &str,
) -> String {
    let keys = messaging_metric_resolver_input_attributes();
    let columns = attribute_column_names(&keys);
    let grouped = format!(
        "
        SELECT
          name,
          {attribute_columns},
          count() AS pointCount,
          toUnixTimestamp64Milli(max(time)) AS lastSeenUnixMs,
          {rotation}
        FROM {METRIC_TABLE}
        WHERE projectId = {project_expr}
          AND name IN {names}
          AND {time}
          AND {NOT_RUM_CLIENT_ROW_SQL}
        GROUP BY name, {columns}",
        attribute_columns = attribute_columns_sql(&keys),
        rotation = rotation_sql(&window.start_sql, &format!("name, {columns}")),
        names = sql_tuple(&message_queue_discovery_metric_names()),
        time = metric_window_sql(&window.start_sql, &window.end_sql),
    );
    format!(
        "
    /* {MESSAGE_QUEUE_METRIC_SQL_MARKER} */
    {}
    {}
  ",
        rotating_share_order_sql(
            &grouped,
            &format!("name, {columns}, pointCount, lastSeenUnixMs"),
            "name",
            "pointCount",
            window.max_rows,
        ),
        message_queue_discovery_query_settings()
    )
}

/// `buildMessagingMetricDiscoverySql`: one row per metric name and value of every attribute
/// the datapoint resolver reads, over the window's curated broker and messaging client
/// datapoints, with how many and when the newest was taken.
#[cfg(any(test, feature = "testkit"))]
pub fn build_messaging_metric_discovery_sql(window: &DiscoveryWindow) -> String {
    build_messaging_metric_discovery_sql_with_project_expr(window, &sql_string(&window.project_id))
}

/// Returns `(prefix, suffix)` around the `projectId = <param>` placeholder for
/// parameterized `ou_db_ch::Statement` execution.
pub fn build_messaging_metric_discovery_sql_parts(window: &DiscoveryWindow) -> (String, String) {
    const SENTINEL: &str = "__OU_MQ_PROJECT_PARAM__";
    let rendered = build_messaging_metric_discovery_sql_with_project_expr(window, SENTINEL);
    rendered
        .split_once(SENTINEL)
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .unwrap_or((rendered, String::new()))
}

/// `buildMessagingMetricProjectsSql`: the projects that sent a datapoint the metric query
/// reads, in the window it reads them in.
pub fn build_messaging_metric_projects_sql(
    start_sql: &str,
    end_sql: &str,
    max_projects: i64,
) -> String {
    format!(
        "
    /* {MESSAGE_QUEUE_METRIC_PROJECTS_SQL_MARKER} */
    SELECT DISTINCT projectId
    FROM {METRIC_TABLE}
    WHERE name IN {}
      AND {}
    LIMIT {}
    {}
  ",
        sql_tuple(&message_queue_discovery_metric_names()),
        metric_window_sql(start_sql, end_sql),
        row_cap(max_projects),
        message_queue_discovery_query_settings()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_system_spellings_and_settings_override_merging() {
        assert_eq!(system_spellings("CustomBroker"), vec!["custombroker"]);

        let merged = with_settings(
            "SETTINGS max_threads = 2, max_threads = 4",
            &[
                ("max_threads", "8".to_string()),
                ("timeout_overflow_mode", "'break'".to_string()),
            ],
        );
        assert_eq!(
            merged,
            "SETTINGS max_threads = 8, timeout_overflow_mode = 'break'"
        );

        let window = DiscoveryWindow {
            project_id: "proj-1".to_string(),
            start_sql: "toDateTime64('2026-01-01 00:00:00.000000000', 9)".to_string(),
            end_sql: "toDateTime64('2026-01-01 00:15:00.000000000', 9)".to_string(),
            max_rows: 10,
        };
        let (span_pre, span_post) = build_messaging_span_discovery_sql_parts(&window);
        assert_eq!(
            format!("{span_pre}'proj-1'{span_post}"),
            build_messaging_span_discovery_sql(&window)
        );
        let (metric_pre, metric_post) = build_messaging_metric_discovery_sql_parts(&window);
        assert_eq!(
            format!("{metric_pre}'proj-1'{metric_post}"),
            build_messaging_metric_discovery_sql(&window)
        );
    }
}
