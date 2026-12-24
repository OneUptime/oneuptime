//! What a drop or sample filter being written would take, before it is saved or turned on
//! (Node's `DropFilterImpactAPI` and `Telemetry/DropFilterImpact`):
//!
//! - `POST /telemetry/logs/drop-filter-impact`
//! - `POST /telemetry/traces/drop-filter-impact`
//!
//! with `{ filterQuery, action: "drop" | "sample", samplePercentage?, name? }`. The drop filter
//! forms ask while a filter is written, and a filter's Enable before it is turned on; an API
//! caller or a pipeline asks before it writes one. The answer is Node's `DropFilterImpact`:
//!
//! - how many of the last day's records the filter matches, its query read as ingest reads it
//!   (one bounded ClickHouse count, over the services whose records the person may read), and of
//!   those how many Security Events' log scan reads, where it reads the project's logs;
//! - whether Security Events reads the signal at all, and whether the filter is one of
//!   OneUptime's own OpenStack filters, which keep the lines Security Events reads;
//! - for a sample of records Security Events reads, its enabled rules that fire at a count, and
//!   about how many each then needs of what the sample keeps.
//!
//! It reads; it changes nothing, and it never refuses a filter for what it would take.
//!
//! - the monitors, dashboards, saved views, recording rules and request SLOs whose queries can
//!   keep the same records (`findTelemetryQueryReaders`, through
//!   [`crate::telemetry_field_readers`]): named where the person may read them, counted where
//!   they may not.
//!
//! Not worked out here yet, and answered as not checked, which the form says, so the answer
//! never claims that nothing reads them: how many of a trace filter's spans Security Events'
//! Traces source reads, and its rules that fire at a count, whose scan is not ported (#14511).

use crate::caller_guard::{holds_any_of, CallerGuard, Check};
use crate::dashboards_integrations::dashboard_pg_service;
use crate::security_log_scan::prefilter_condition;
use crate::service_map_details::{ok, read_body, server_failure, thrown};
use crate::state::PlatformDomainState;
use crate::telemetry_field_readers::{
    dashboard_readers, does_drop_filter_reach_query, monitor_readers, recording_rule_readers,
    saved_view_readers, slo_readers, DropFilterReading, ReadQuery, ReaderQuestion,
};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::read_scope::{PgResourceScopeStore, ReadScopes};
use ou_analytics_api::scope::{
    may_operate_on_table, CallerContext, OperationKind, TelemetryReadScope, TelemetryServiceFilter,
};
use ou_db_ch::statement::{format_clickhouse_datetime64, ParamOptions};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement, TimeoutOverflowMode};
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, HeldPermissions, InteractionProps, PgService,
    RbacEngine,
};
use ou_schema_ir::{find_ch_table, ChColumnDescriptor, ChTableDescriptor};
use ou_security::log_parsers::security_log_prefilter;
use ou_telemetry::pipelines::{
    compile_filter, is_openstack_default_drop_filter, CompiledFilter, DropFilterAction,
    DropFilterRule, FilterComparison, FilterOp,
};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// How far back the records a filter matches are counted (`DROP_FILTER_IMPACT_LOOKBACK_IN_HOURS`).
pub const LOOKBACK_IN_HOURS: i64 = 24;

/// How long the count may run (`DROP_FILTER_COUNT_TIME_LIMIT_IN_SECONDS`).
pub const COUNT_TIME_LIMIT_IN_SECONDS: u32 = 10;

/// The smallest share a sample keeps (`MIN_SAMPLE_PERCENTAGE`).
const MIN_SAMPLE_PERCENTAGE: f64 = 1.0;
/// The largest (`MAX_SAMPLE_PERCENTAGE`).
const MAX_SAMPLE_PERCENTAGE: f64 = 99.0;

/// The most detection rules of a project read (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// `UserMiddleware.MISSING_PERMISSION_MESSAGE`.
const MISSING_PERMISSION: &str = "You do not have the required permission to perform this action.";

/// The kinds of saved record whose readers Node's lookup names, in the order a page lists them.
const READER_KINDS: [&str; 5] = [
    "Monitor",
    "Dashboard",
    "SavedView",
    "RecordingRule",
    "ServiceLevelObjective",
];

/// The attributes map's column type (`TableColumnType.MapStringString`).
const MAP_STRING_STRING: &str = "Map(String, String)";

/// The fields ingest stamps only on a record the filter let through: the filter never reads them.
const STAMPED_AFTER_THE_FILTER: [&str; 3] = ["_id", "createdAt", "retentionDate"];

/// Who may ask anything: someone signed in or holding a key (`requireUserAuthentication`).
static SIGNED_IN: CallerGuard = CallerGuard::sent(&[Check::SignedIn]);

/// The records a filter takes: a log's, or a span's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// `LogDropFilter`, over `LogItemV3`.
    Log,
    /// `TraceDropFilter`, over `SpanItemV3`.
    Trace,
}

impl Signal {
    /// As an answer names it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Log => "log",
            Self::Trace => "trace",
        }
    }

    /// The words a refusal names the records with (`RECORD_NOUN`).
    const fn record_noun(self) -> &'static str {
        match self {
            Self::Log => "logs",
            Self::Trace => "spans",
        }
    }

    /// The drop filters of the signal, whose writers may ask.
    const fn filter_table(self) -> &'static str {
        match self {
            Self::Log => "LogDropFilter",
            Self::Trace => "TraceDropFilter",
        }
    }

    /// The records the filter would take.
    const fn records_table(self) -> &'static str {
        match self {
            Self::Log => "LogItemV3",
            Self::Trace => "SpanItemV3",
        }
    }

    /// The column a record's time is in, which the table is sorted by.
    const fn time_column(self) -> &'static str {
        match self {
            Self::Log => "time",
            Self::Trace => "startTime",
        }
    }

    /// The scan of Security Events that reads the signal's records (`scanOfSignal`).
    const fn scan(self) -> &'static str {
        match self {
            Self::Log => "logs",
            Self::Trace => "traces",
        }
    }
}

/// What a filter does with the records it matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Keeps none of them.
    Drop,
    /// Keeps a share of them.
    Sample,
}

impl Action {
    const fn name(self) -> &'static str {
        match self {
            Self::Drop => "drop",
            Self::Sample => "sample",
        }
    }
}

/// A filter being written or turned on, as its form or a saved row holds it
/// (`DropFilterImpactRequest`).
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// Whose records.
    pub signal: Signal,
    /// The query, as written.
    pub filter_query: String,
    /// What it does with what it matches.
    pub action: Action,
    /// The share a sample keeps.
    pub sample_percentage: Option<f64>,
    /// Its name: one of OneUptime's own defaults is known by its name and query.
    pub name: Option<String>,
}

/// The share a filter keeps of what it matches (`getDropFilterKeepPercentage`): 0 for Drop, its
/// percentage for Sample, and everything for a sample the engine cannot honour.
pub fn keep_percentage(action: Action, sample_percentage: Option<&Value>) -> f64 {
    if action != Action::Sample {
        return 0.0;
    }
    match sample_percentage.and_then(Value::as_f64) {
        Some(percentage)
            if percentage.is_finite()
                && (MIN_SAMPLE_PERCENTAGE..=MAX_SAMPLE_PERCENTAGE).contains(&percentage) =>
        {
            percentage
        }
        _ => 100.0,
    }
}

/// About how many a rule needs to reach its count when only `keep_percentage` is kept
/// (`getNeededWhenSampled`); `None` where nothing is kept.
pub fn needed_when_sampled(threshold: u64, keep_percentage: f64) -> Option<u64> {
    if keep_percentage <= 0.0 {
        return None;
    }
    // A threshold and a share between 1 and 99: the product fits a float exactly enough.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let needed = ((threshold as f64) * 100.0 / keep_percentage).ceil() as u64;
    Some(needed)
}

/// What a sample with no share is refused with, as the filter's own save refuses it.
fn sample_percentage_required(signal: Signal) -> String {
    format!(
        "Sample percentage is required when the action is \"Sample\". Enter the percentage of matching {} to keep, between 1 and 99.",
        signal.record_noun()
    )
}

/// The request held to what a saved filter of the signal may say (`readDropFilterImpactRequest`):
/// a query, and an action with its share. Anything else is refused in the words the filter's
/// own save refuses it with.
pub fn read_request(body: &Value, signal: Signal) -> Result<Request, String> {
    let empty = Map::new();
    let json = body.as_object().unwrap_or(&empty);
    let filter_query = match json.get("filterQuery") {
        Some(Value::String(query)) if !query.trim().is_empty() => query.clone(),
        _ => {
            return Err(format!(
                "Filter query is required. A drop filter with an empty query matches every record, which would discard all of this project's {}. Add a condition, or delete the filter.",
                signal.record_noun()
            ))
        }
    };
    // `json["action"] ?? "drop"`: a null is no action.
    let action = match json.get("action") {
        None | Some(Value::Null) => Action::Drop,
        Some(Value::String(action)) if action == "drop" => Action::Drop,
        Some(Value::String(action)) if action == "sample" => Action::Sample,
        Some(_) => return Err("Choose the action: \"drop\" or \"sample\".".to_string()),
    };
    let sample_percentage = json.get("samplePercentage");
    if action == Action::Sample && keep_percentage(action, sample_percentage) >= 100.0 {
        return Err(sample_percentage_required(signal));
    }
    Ok(Request {
        signal,
        filter_query,
        action,
        sample_percentage: match action {
            Action::Sample => sample_percentage.and_then(Value::as_f64),
            Action::Drop => None,
        },
        name: json.get("name").and_then(Value::as_str).map(str::to_string),
    })
}

// ============================================================================
// The filter's query as a ClickHouse condition (`TelemetryFilterQuerySql`)
// ============================================================================

/// The columns a record of the signal carries when a drop filter reads it, by name: the
/// fields a query names that are no attribute (`getFilterRowColumns`).
pub fn filter_row_columns(
    table: &'static ChTableDescriptor,
) -> BTreeMap<&'static str, &'static ChColumnDescriptor> {
    table
        .columns()
        .iter()
        .filter(|column| {
            !STAMPED_AFTER_THE_FILTER.contains(&column.key) && is_identifier(column.key)
        })
        .map(|column| (column.key, column))
        .collect()
}

/// `/^[A-Za-z_][A-Za-z0-9_]*$/`.
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// An attribute as the engine reads it: its own key, else `resource.<key>`, else `""`.
fn push_attribute(statement: &mut Statement, key: &str) {
    statement.push_sql("if(mapContains(attributes, ");
    statement.push_text_param(key, ParamOptions::plain());
    statement.push_sql("), attributes[");
    statement.push_text_param(key, ParamOptions::plain());
    statement.push_sql("], attributes[");
    statement.push_text_param(&format!("resource.{key}"), ParamOptions::plain());
    statement.push_sql("])");
}

/// A column's value as the text the engine compares (`String(value)`): a list joins its items
/// with commas, the attributes map is an object. The column's name is the table's own.
fn push_column_text(statement: &mut Statement, column: &ChColumnDescriptor) {
    match column.column_type {
        MAP_STRING_STRING => {
            statement.push_sql("'[object Object]'");
        }
        "Array of Text" => {
            statement.push_sql("arrayStringConcat(");
            statement.push_identifier(column.key);
            statement.push_sql(", ',')");
        }
        "Array of Numbers" | "Array of Big Numbers" | "Array of Decimals" => {
            statement.push_sql("arrayStringConcat(arrayMap(x -> toString(x), ");
            statement.push_identifier(column.key);
            statement.push_sql("), ',')");
        }
        _ => {
            statement.push_sql("toString(");
            statement.push_identifier(column.key);
            statement.push_sql(")");
        }
    }
}

/// What the engine compares a condition's field as (`getRowFieldValue`): `attributes.<key>`
/// and a field the row lacks are attributes, a column with no value is read as the attribute.
fn push_field_text(
    statement: &mut Statement,
    field: &str,
    columns: &BTreeMap<&'static str, &'static ChColumnDescriptor>,
) {
    if let Some(key) = field.strip_prefix("attributes.") {
        push_attribute(statement, key);
        return;
    }
    let Some(column) = columns.get(field) else {
        push_attribute(statement, field);
        return;
    };
    if column.required || column.column_type == MAP_STRING_STRING {
        push_column_text(statement, column);
        return;
    }
    statement.push_sql("ifNull(");
    push_column_text(statement, column);
    statement.push_sql(", ");
    push_attribute(statement, field);
    statement.push_sql(")");
}

fn push_comparison(
    statement: &mut Statement,
    comparison: &FilterComparison,
    columns: &BTreeMap<&'static str, &'static ChColumnDescriptor>,
) {
    let field = comparison.field.as_str();
    match &comparison.op {
        FilterOp::Eq(value) | FilterOp::Ne(value) => {
            statement.push_sql("(");
            push_field_text(statement, field, columns);
            statement.push_sql(if matches!(comparison.op, FilterOp::Eq(_)) {
                " = "
            } else {
                " != "
            });
            statement.push_text_param(value, ParamOptions::plain());
            statement.push_sql(")");
        }
        // A pattern without `%`: the text anywhere, whatever the case.
        FilterOp::LikeSubstring(lowered) => {
            statement.push_sql("(positionCaseInsensitiveUTF8(");
            push_field_text(statement, field, columns);
            statement.push_sql(", ");
            statement.push_text_param(lowered, ParamOptions::plain());
            statement.push_sql(") > 0)");
        }
        // With `%`: the whole value against the very pattern the engine compiled, which RE2
        // reads the same way.
        FilterOp::LikeRegex(_, pattern) => {
            statement.push_sql("match(");
            push_field_text(statement, field, columns);
            statement.push_sql(", ");
            statement.push_text_param(pattern, ParamOptions::plain());
            statement.push_sql(")");
        }
        FilterOp::In(values) => {
            if values.is_empty() {
                statement.push_sql("0");
                return;
            }
            let mut values: Vec<String> = values.iter().cloned().collect();
            values.sort();
            statement.push_sql("has(");
            statement.push_text_array_param(&values, ParamOptions::plain());
            statement.push_sql(", ");
            push_field_text(statement, field, columns);
            statement.push_sql(")");
        }
    }
}

fn push_filter(
    statement: &mut Statement,
    filter: &CompiledFilter,
    columns: &BTreeMap<&'static str, &'static ChColumnDescriptor>,
) {
    match filter {
        CompiledFilter::AlwaysTrue => {
            statement.push_sql("1");
        }
        CompiledFilter::AlwaysFalse => {
            statement.push_sql("0");
        }
        CompiledFilter::Comparison(comparison) => push_comparison(statement, comparison, columns),
        CompiledFilter::And(left, right) | CompiledFilter::Or(left, right) => {
            statement.push_sql("(");
            push_filter(statement, left, columns);
            statement.push_sql(if matches!(filter, CompiledFilter::And(..)) {
                " AND "
            } else {
                " OR "
            });
            push_filter(statement, right, columns);
            statement.push_sql(")");
        }
        CompiledFilter::Not(inner) => {
            statement.push_sql("(NOT ");
            push_filter(statement, inner, columns);
            statement.push_sql(")");
        }
    }
}

/// The condition a record of `table` meets when the filter's query matches it, for a `WHERE` or
/// a `countIf` (`buildTelemetryFilterCondition`).
pub fn filter_condition(table: &'static ChTableDescriptor, filter: &CompiledFilter) -> Statement {
    let mut statement = Statement::from_sql("");
    push_filter(&mut statement, filter, &filter_row_columns(table));
    statement
}

// ============================================================================
// The count (`DropFilterRecordCount`)
// ============================================================================

/// How a count ended (`DropFilterRecordCountState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountState {
    /// Counted.
    Counted,
    /// Ran out of its time and was stopped.
    TimedOut,
    /// The records could not be read just now.
    Failed,
    /// The person may not read these records: they are not counted for them.
    NotPermitted,
}

impl CountState {
    const fn name(self) -> &'static str {
        match self {
            Self::Counted => "counted",
            Self::TimedOut => "timedOut",
            Self::Failed => "failed",
            Self::NotPermitted => "notPermitted",
        }
    }
}

/// How many of the last day's records the filter matches (`DropFilterRecordCount`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordCount {
    /// How the count ended.
    pub state: CountState,
    /// The records of the window, of the services counted.
    pub total: u64,
    /// Of those, the ones the filter's query matches.
    pub matched: u64,
    /// Of the matched, the ones Security Events reads; `None` where it reads none of the signal.
    pub security_events_read: Option<u64>,
    /// Counted over only the services whose records the person may read.
    pub is_scoped: bool,
}

impl RecordCount {
    const fn of(state: CountState) -> Self {
        Self {
            state,
            total: 0,
            matched: 0,
            security_events_read: None,
            is_scoped: false,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "state": self.state.name(),
            "lookbackInHours": LOOKBACK_IN_HOURS,
            "total": self.total,
            "matched": self.matched,
            "securityEventsRead": self.security_events_read,
            "isScoped": self.is_scoped,
            "timeLimitInSeconds": COUNT_TIME_LIMIT_IN_SECONDS,
        })
    }
}

/// Parameters for building a ClickHouse drop-filter impact count statement.
#[derive(Debug)]
pub struct DropFilterCountQuery<'a> {
    /// Target ClickHouse database name.
    pub database: &'a str,
    /// Telemetry signal being counted.
    pub signal: Signal,
    /// ClickHouse table descriptor for `signal`.
    pub table: &'static ChTableDescriptor,
    /// Project UUID string.
    pub project_id: &'a str,
    /// Compiled drop filter predicate.
    pub filter: &'a CompiledFilter,
    /// Inclusive window start.
    pub since: DateTime<Utc>,
    /// Exclusive window end.
    pub until: DateTime<Utc>,
    /// Optional security prefilter predicate to count alongside matched records.
    pub security_prefilter: Option<Statement>,
    /// Optional service visibility filter for the caller.
    pub service_filter: Option<&'a TelemetryServiceFilter>,
}

/// The count's statement (`buildDropFilterCountStatement`): every record of the window, those
/// the filter matches, and of those the ones `security_prefilter` holds, over the services
/// `service_filter` leaves.
pub fn count_statement(query: DropFilterCountQuery<'_>) -> Statement {
    let DropFilterCountQuery {
        database,
        signal,
        table,
        project_id,
        filter,
        since,
        until,
        security_prefilter,
        service_filter,
    } = query;
    let mut statement = Statement::from_sql("SELECT count() AS total, countIf((");
    statement.append(&filter_condition(table, filter));
    statement.push_sql(") AS isMatched) AS matched");
    if let Some(prefilter) = security_prefilter {
        statement.push_sql(", countIf(isMatched AND ");
        statement.append(&prefilter);
        statement.push_sql(") AS securityRead");
    }
    statement.push_sql(" FROM ");
    statement.push_identifier(database);
    statement.push_sql(".");
    statement.push_identifier(table.table_name);
    statement.push_sql(" WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND ");
    statement.push_identifier(signal.time_column());
    statement.push_sql(" >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    statement.push_sql(" AND ");
    statement.push_identifier(signal.time_column());
    statement.push_sql(" <= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(until));
    statement.push_sql(" AND retentionDate >= now()");
    if let Some(filter) = service_filter {
        filter.append_to_statement(&mut statement, "primaryEntityId");
    }
    statement
}

/// The count stops past its time, and says so (`getQuerySettings`).
fn count_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(COUNT_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    }
}

/// A count ClickHouse wrote, as a number or as text; none for anything else (`readCount`).
fn read_count(row: Option<&Value>, key: &str) -> u64 {
    match row.and_then(|row| row.get(key)) {
        Some(Value::Number(number)) => number.as_u64().unwrap_or_default(),
        Some(Value::String(text)) => text.trim().parse().unwrap_or_default(),
        _ => 0,
    }
}

/// The services whose records of the signal the person may read: `Ok(None)` for every one,
/// `Err(true)` for a person who may read none of them, `Err(false)` when it could not be told.
async fn service_filter_of(
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
    table: &'static ChTableDescriptor,
) -> Result<Option<TelemetryServiceFilter>, bool> {
    if props.is_root || props.is_master_admin {
        return Ok(None);
    }
    let rows = props
        .tenant_access(project_id)
        .map(|access| access.permissions.clone())
        .unwrap_or_default();
    let held = HeldPermissions::from_rows(&rows, &[]);
    let allowed = held.allowed.iter().cloned().collect();
    let blocked = held.blocked.iter().cloned().collect();
    if !may_operate_on_table(&allowed, &blocked, table, OperationKind::Read) {
        return Err(true);
    }
    let mut caller = CallerContext {
        tenant_id: Some(project_id.to_string()),
        api_key: props.api_key_id.clone(),
        user_id: props.user_id.clone(),
        can_write: !props.is_read_only_credential,
        ..CallerContext::default()
    };
    caller.permission_rows.insert(project_id.to_string(), rows);
    let scoped = ReadScopes::new(Arc::new(PgResourceScopeStore::new(pool.clone())))
        .scope_to_table(caller, table, OperationKind::Read)
        .await
        .map_err(|error| {
            tracing::warn!(%project_id, table = table.table_name, %error, "drop filter impact: which services' records the person may read could not be told");
            false
        })?;
    let scope = TelemetryReadScope {
        readable_ids: scoped.readable_resource_ids,
        blocked_ids: scoped.blocked_resource_ids,
    };
    Ok((!scope.is_project_wide()).then(|| scope.to_service_filter(None, None)))
}

/// What a count is asked of: whose records, the filter's query, and whether what Security Events
/// reads of them is counted too.
struct CountAsked<'a> {
    project_id: &'a str,
    signal: Signal,
    filter: &'a CompiledFilter,
    count_security_events: bool,
    now: DateTime<Utc>,
}

/// The count for the person asking (`countDropFilterRecords`): over the services whose records
/// they may read, or not at all when they may read none.
async fn count_records(
    state: &PlatformDomainState,
    pool: &PgPool,
    props: &InteractionProps,
    asked: &CountAsked<'_>,
) -> RecordCount {
    let CountAsked {
        project_id,
        signal,
        filter,
        count_security_events,
        now,
    } = *asked;
    let Some(table) = find_ch_table(signal.records_table()) else {
        return RecordCount::of(CountState::Failed);
    };
    let mut count = RecordCount::of(CountState::Failed);
    let service_filter = match service_filter_of(pool, props, project_id, table).await {
        Ok(filter) => filter,
        Err(true) => return RecordCount::of(CountState::NotPermitted),
        Err(false) => return count,
    };
    count.is_scoped = service_filter.is_some();
    let Some(client) = state.store.clickhouse_client() else {
        tracing::warn!(%project_id, "drop filter impact: this server has no ClickHouse database to count records in");
        return count;
    };
    let statement = count_statement(DropFilterCountQuery {
        database: client.database(),
        signal,
        table,
        project_id,
        filter,
        since: now - Duration::hours(LOOKBACK_IN_HOURS),
        until: now,
        security_prefilter: count_security_events
            .then(|| prefilter_condition(&security_log_prefilter())),
        service_filter: service_filter.as_ref(),
    });
    match run_count(client, &statement).await {
        Ok(rows) => {
            let row = rows.first();
            count.state = CountState::Counted;
            count.total = read_count(row, "total");
            count.matched = read_count(row, "matched");
            count.security_events_read =
                count_security_events.then(|| read_count(row, "securityRead"));
        }
        Err(error) if error.is_timeout() => count.state = CountState::TimedOut,
        Err(error) => {
            tracing::warn!(%project_id, signal = signal.name(), %error, "drop filter impact: the records a filter matches could not be counted");
        }
    }
    count
}

async fn run_count(
    client: &ClickHouseClient,
    statement: &Statement,
) -> Result<Vec<Value>, ou_db_ch::ClickHouseError> {
    client
        .query_statement_json_values(statement, &count_settings())
        .await
}

// ============================================================================
// Security Events
// ============================================================================

/// The scans of Security Events that read a project's records of the signal
/// (`findSecurityEventsSources`): "Your logs" reads every log line and follows one into its
/// request's span, the Traces source reads every span. `None` when it could not be read.
pub(crate) async fn security_events_sources(
    pool: &PgPool,
    project_id: Uuid,
    signal: Signal,
) -> Option<Vec<&'static str>> {
    let read: Result<(bool, bool), sqlx::Error> = sqlx::query_as(
        r#"SELECT
              EXISTS (
                SELECT 1 FROM "SecurityLogSource"
                WHERE "projectId" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
              ),
              ($2 AND EXISTS (
                SELECT 1 FROM "SecurityTelemetrySource"
                WHERE "projectId" = $1 AND "kind" = 'traces' AND "isEnabled" = TRUE
                  AND "deletedAt" IS NULL
              ))"#,
    )
    .bind(project_id)
    .bind(signal == Signal::Trace)
    .fetch_one(pool)
    .await;
    match read {
        Ok((logs, traces)) => Some(
            [(logs, "logs"), (traces, "traces")]
                .into_iter()
                .filter_map(|(reads, source)| reads.then_some(source))
                .collect(),
        ),
        Err(error) => {
            tracing::warn!(%project_id, signal = signal.name(), %error, "drop filter impact: whether Security Events reads a project's records could not be read");
            None
        }
    }
}

/// An enabled Security Events rule that fires once a group reaches a count
/// (`DropFilterThresholdRule`).
#[derive(Debug, Clone, PartialEq)]
pub struct ThresholdRule {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The count it fires at.
    pub threshold: u64,
    /// The window it counts in.
    pub window_in_minutes: u64,
    /// About how many it takes to fire when only the sample's share is kept.
    pub needed_when_sampled: Option<u64>,
    /// It counts different values (accounts, addresses) rather than events.
    pub counts_distinct: bool,
}

/// A whole number a row holds, as a number or as text.
fn whole_number(value: Option<&Value>) -> Option<f64> {
    let number = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse().ok()?,
        _ => return None,
    };
    number.is_finite().then(|| number.floor())
}

/// A refusal of the person's own permissions: what they may not read, not what failed.
const fn is_permission_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::NotAuthenticated(_) | DbError::PaymentRequired(_)
    )
}

/// The enabled Security Events rules that fire once a group reaches a count above one, with
/// about how many each needs of what a sample keeps (`findThresholdRules`): named where the
/// person may read them, counted where they may not.
async fn threshold_rules(
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
    keep_percentage: f64,
) -> Value {
    let unchecked = json!({ "rules": [], "hiddenCount": 0, "isChecked": false });
    let Some(table) = find_table("DetectionRule") else {
        return unchecked;
    };
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    query.insert("isEnabled".to_string(), json!(true));
    query.insert(
        "matchCountThreshold".to_string(),
        json!({ "_type": "GreaterThan", "value": 1 }),
    );
    let select = selecting(&[
        "_id",
        "name",
        "matchCountThreshold",
        "evaluationIntervalInMinutes",
        "distinctCountField",
    ]);
    let rules = match service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            tracing::warn!(%project_id, %error, "drop filter impact: the project's detection rules could not be read");
            return unchecked;
        }
    };
    let ids: Vec<String> = rules.iter().filter_map(id_of).collect();
    let mut visible: HashSet<String> = HashSet::new();
    if !ids.is_empty() {
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id));
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        );
        let limit = u32::try_from(ids.len()).unwrap_or(LIMIT_PER_PROJECT);
        match service
            .find_by(
                table,
                query,
                Some(&selecting(&["_id"])),
                None,
                0,
                limit,
                props,
                false,
            )
            .await
        {
            Ok(found) => visible = found.rows.iter().filter_map(id_of).collect(),
            Err(error) if is_permission_refusal(&error) => {}
            Err(error) => {
                tracing::warn!(%project_id, %error, "drop filter impact: which detection rules the person may read could not be told");
                return unchecked;
            }
        }
    }
    let mut named: Vec<ThresholdRule> = Vec::new();
    let mut hidden_count = 0u64;
    for rule in &rules {
        let Some(id) = id_of(rule) else {
            continue;
        };
        let Some(threshold) = whole_number(rule.get("matchCountThreshold")).filter(|t| *t > 1.0)
        else {
            continue;
        };
        if !visible.contains(&id) {
            hidden_count += 1;
            continue;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let threshold = threshold as u64;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let window_in_minutes = whole_number(rule.get("evaluationIntervalInMinutes"))
            .map_or(0, |minutes| minutes.max(0.0) as u64);
        named.push(ThresholdRule {
            id,
            name: rule
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            threshold,
            window_in_minutes,
            needed_when_sampled: needed_when_sampled(threshold, keep_percentage),
            counts_distinct: rule
                .get("distinctCountField")
                .is_some_and(|field| !matches!(field, Value::Null) && field.as_str() != Some("")),
        });
    }
    named.sort_by(|a, b| {
        a.threshold
            .cmp(&b.threshold)
            .then_with(|| a.name.cmp(&b.name))
    });
    json!({
        "rules": named.iter().map(|rule| json!({
            "id": rule.id,
            "name": rule.name,
            "threshold": rule.threshold,
            "windowInMinutes": rule.window_in_minutes,
            "neededWhenSampled": rule.needed_when_sampled,
            "countsDistinct": rule.counts_distinct,
        })).collect::<Vec<_>>(),
        "hiddenCount": hidden_count,
        "isChecked": true,
    })
}

fn selecting(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// A row's id, in lower case.
fn id_of(row: &ou_db_pg::PgRow) -> Option<String> {
    row.get("_id")
        .and_then(Value::as_str)
        .map(|id| id.trim().to_lowercase())
        .filter(|id| !id.is_empty())
}

// ============================================================================
// The answer (`findDropFilterImpact`)
// ============================================================================

/// What reads the same records, kind by kind (`getEmptyTelemetryFieldReadersByKind`).
fn readers(is_checked: bool) -> Value {
    Value::Object(
        READER_KINDS
            .iter()
            .map(|kind| {
                (
                    (*kind).to_string(),
                    json!({ "readers": [], "hiddenCount": 0, "isChecked": is_checked }),
                )
            })
            .collect(),
    )
}

/// A number as JavaScript writes it: a whole one without its fraction.
#[allow(clippy::cast_possible_truncation)]
fn js_number(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9.0e15 {
        json!(number as i64)
    } else {
        json!(number)
    }
}

/// What the filter would take, for the person asking: only what they may read is named or
/// counted.
async fn find_impact(
    state: &PlatformDomainState,
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
    request: &Request,
    now: DateTime<Utc>,
) -> Result<Value, Response> {
    let signal = request.signal;
    let keep = keep_percentage(
        request.action,
        request.sample_percentage.map(|p| json!(p)).as_ref(),
    );
    if keep >= 100.0 {
        return Err(thrown(
            ExceptionCode::BadDataException,
            sample_percentage_required(signal),
        ));
    }
    let mut impact = json!({
        "signal": signal.name(),
        "action": request.action.name(),
        "keepPercentage": js_number(keep),
        "isQueryReadable": true,
        "count": RecordCount::of(CountState::Failed).to_json(),
        "readers": readers(false),
        "securityEvents": {
            "isChecked": false,
            "sources": [],
            "thresholdRules": { "rules": [], "hiddenCount": 0, "isChecked": true },
            "keepsWhatSecurityEventsReads": false,
        },
    });
    let filter = compile_filter(&request.filter_query, false);
    if matches!(filter, CompiledFilter::AlwaysFalse) {
        // A query ingest cannot read matches nothing, so it takes no record, and nothing reads
        // what it takes.
        impact["isQueryReadable"] = json!(false);
        impact["count"] = RecordCount::of(CountState::Counted).to_json();
        impact["readers"] = readers(true);
        impact["securityEvents"]["isChecked"] = json!(true);
        return Ok(impact);
    }
    let project_uuid = Uuid::try_parse(project_id).map_err(|_| {
        thrown(
            ExceptionCode::BadDataException,
            "Asking what a filter would drop needs a project: send its ID in the tenantid header.",
        )
    })?;
    let sources = security_events_sources(pool, project_uuid, signal).await;
    let scans_the_signal = sources
        .as_ref()
        .is_some_and(|sources| sources.contains(&signal.scan()));
    // The Traces source's scan is not ported: what it reads of a trace filter's spans is not
    // worked out here, and the answer says it was not checked.
    let reads_unknown_spans = signal == Signal::Trace && scans_the_signal;
    impact["securityEvents"]["isChecked"] = json!(sources.is_some() && !reads_unknown_spans);
    // Named as a source only where what it reads is counted: a source the answer names and counts
    // none of would say it takes nothing from it.
    impact["securityEvents"]["sources"] = json!(sources
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|source| !(reads_unknown_spans && *source == "traces"))
        .collect::<Vec<_>>());
    let keeps_what_security_events_reads = signal == Signal::Log
        && scans_the_signal
        && is_openstack_default_drop_filter(&DropFilterRule {
            id: String::new(),
            name: request.name.clone().unwrap_or_default(),
            filter_query: request.filter_query.clone(),
            action: DropFilterAction::Drop,
            sample_percentage: None,
            sort_order: 0,
        });
    impact["securityEvents"]["keepsWhatSecurityEventsReads"] =
        json!(keeps_what_security_events_reads);
    let count_security_events = signal == Signal::Log && scans_the_signal;
    let asked = CountAsked {
        project_id,
        signal,
        filter: &filter,
        count_security_events,
        now,
    };
    // The count and the monitors whose queries the filter reaches, read together.
    let row_fields: BTreeSet<&'static str> = find_ch_table(signal.records_table())
        .map(|table| filter_row_columns(table).into_keys().collect())
        .unwrap_or_default();
    let reading = DropFilterReading {
        signal,
        filter: &filter,
        row_fields: &row_fields,
    };
    let service = dashboard_pg_service(pool, state);
    let reaches = |query: &ReadQuery| does_drop_filter_reach_query(&reading, query);
    let question = ReaderQuestion::Query(&reaches);
    let (count, monitors, dashboards, saved_views, recording_rules, slos) = tokio::join!(
        count_records(state, pool, props, &asked),
        monitor_readers(&service, props, project_id, question),
        dashboard_readers(&service, props, project_id, question),
        saved_view_readers(&service, props, project_id, question),
        recording_rule_readers(&service, props, project_id, question),
        slo_readers(pool, &service, props, project_id, question),
    );
    impact["count"] = count.to_json();
    for (kind, readers) in [
        ("Monitor", monitors),
        ("Dashboard", dashboards),
        ("SavedView", saved_views),
        ("RecordingRule", recording_rules),
        ("ServiceLevelObjective", slos),
    ] {
        impact["readers"][kind] = json!({
            "readers": readers.readers,
            "hiddenCount": readers.hidden_count,
            "isChecked": readers.is_checked,
        });
    }
    if request.action == Action::Sample && reads_unknown_spans {
        impact["securityEvents"]["thresholdRules"] =
            json!({ "rules": [], "hiddenCount": 0, "isChecked": false });
    } else if request.action == Action::Sample
        && count_security_events
        && !keeps_what_security_events_reads
        && (count.state != CountState::Counted || count.security_events_read.unwrap_or(0) > 0)
    {
        impact["securityEvents"]["thresholdRules"] =
            threshold_rules(&service, props, project_id, keep).await;
    }
    Ok(impact)
}

// ============================================================================
// The routes
// ============================================================================

/// `UserMiddleware.requirePermission` over the signal's drop filters' create and update
/// permissions together (`DROP_FILTER_IMPACT_PERMISSIONS`): a master admin passes; anyone else
/// needs a project in the request, a role in it, and one of the permissions, no block on them.
fn require_write_permission(props: &InteractionProps, signal: Signal) -> Result<(), Response> {
    if props.is_master_admin {
        return Ok(());
    }
    let refused = |message: &str| {
        PlatformError::Refused {
            code: ExceptionCode::NotAuthorizedException,
            message: message.to_string(),
        }
        .into_response()
    };
    let Some(project_id) = props.normalized_tenant_id() else {
        return Err(refused("Project ID is required to access this resource."));
    };
    if props.tenant_access(&project_id).is_none() {
        return Err(refused(
            "You do not have permission to access this project.",
        ));
    }
    let Some(table) = find_table(signal.filter_table()) else {
        return Err(refused(MISSING_PERMISSION));
    };
    let mut permissions: Vec<&'static str> =
        RbacEngine::table_permissions(table, DatabaseRequestType::Create).to_vec();
    for &permission in RbacEngine::table_permissions(table, DatabaseRequestType::Update) {
        if !permissions.contains(&permission) {
            permissions.push(permission);
        }
    }
    if !holds_any_of(props, &permissions, None, false) {
        return Err(refused(MISSING_PERMISSION));
    }
    Ok(())
}

async fn impact_route(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Bytes,
    signal: Signal,
) -> Response {
    let body = match read_body(body) {
        Ok(body) => body,
        Err(refused) => return refused,
    };
    if let Some(refused) = SIGNED_IN.refuse_caller(headers, &body) {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    if let Err(refused) = require_write_permission(&props, signal) {
        return refused;
    }
    let Some(project_id) = props.normalized_tenant_id() else {
        return thrown(
            ExceptionCode::BadDataException,
            "Asking what a filter would drop needs a project: send its ID in the tenantid header.",
        );
    };
    let request = match read_request(&body, signal) {
        Ok(request) => request,
        Err(refusal) => return thrown(ExceptionCode::BadDataException, refusal),
    };
    let Some(pool) = state.store.pg_pool() else {
        return server_failure(
            "This server is not connected to a PostgreSQL database, so it cannot say what a filter would take.",
            headers,
        );
    };
    match find_impact(state, pool, &props, &project_id, &request, Utc::now()).await {
        Ok(impact) => ok(impact),
        Err(refused) => refused,
    }
}

/// `POST /telemetry/logs/drop-filter-impact`.
pub async fn post_log_drop_filter_impact(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    impact_route(&state, &headers, &body, Signal::Log).await
}

/// `POST /telemetry/traces/drop-filter-impact`.
pub async fn post_trace_drop_filter_impact(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    impact_route(&state, &headers, &body, Signal::Trace).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_held_to_what_a_saved_filter_may_say() {
        let log = |body: Value| read_request(&body, Signal::Log);
        assert_eq!(
            log(json!({ "filterQuery": "  " })),
            Err("Filter query is required. A drop filter with an empty query matches every record, which would discard all of this project's logs. Add a condition, or delete the filter.".to_string())
        );
        assert_eq!(
            log(json!({ "filterQuery": "a = 'b'", "action": "keep" })),
            Err("Choose the action: \"drop\" or \"sample\".".to_string())
        );
        assert_eq!(
            read_request(
                &json!({ "filterQuery": "a = 'b'", "action": "sample", "samplePercentage": "50" }),
                Signal::Trace
            ),
            Err(sample_percentage_required(Signal::Trace))
        );
        assert_eq!(
            log(json!({ "filterQuery": "a = 'b'", "action": "sample", "samplePercentage": 100 })),
            Err(sample_percentage_required(Signal::Log))
        );
        assert_eq!(
            log(json!({ "filterQuery": "a = 'b'", "action": null, "name": "Mine" })),
            Ok(Request {
                signal: Signal::Log,
                filter_query: "a = 'b'".to_string(),
                action: Action::Drop,
                sample_percentage: None,
                name: Some("Mine".to_string()),
            })
        );
        assert_eq!(
            log(json!({ "filterQuery": "a = 'b'", "action": "sample", "samplePercentage": 2.5 }))
                .map(|request| request.sample_percentage),
            Ok(Some(2.5))
        );
    }

    #[test]
    fn a_sample_keeps_its_share_and_rules_need_more() {
        assert_eq!(keep_percentage(Action::Drop, Some(&json!(50))), 0.0);
        assert_eq!(keep_percentage(Action::Sample, Some(&json!(10))), 10.0);
        assert_eq!(keep_percentage(Action::Sample, Some(&json!(0.5))), 100.0);
        assert_eq!(keep_percentage(Action::Sample, None), 100.0);
        assert_eq!(needed_when_sampled(10, 10.0), Some(100));
        assert_eq!(needed_when_sampled(5, 30.0), Some(17));
        assert_eq!(needed_when_sampled(5, 0.0), None);
        assert_eq!(js_number(25.0), json!(25));
        assert_eq!(js_number(2.5), json!(2.5));
    }

    #[test]
    fn a_query_is_read_as_ingest_reads_it() -> Result<(), String> {
        let logs = find_ch_table("LogItemV3").ok_or("no LogItemV3")?;
        let columns = filter_row_columns(logs);
        for stamped in STAMPED_AFTER_THE_FILTER {
            assert!(!columns.contains_key(stamped), "{stamped}");
        }
        assert!(columns.contains_key("body"));
        assert!(columns.contains_key("severityText"));
        let sql = |query: &str| filter_condition(logs, &compile_filter(query, false)).sql;
        let attribute = sql("attributes.user = 'a'");
        assert!(
            attribute.starts_with("(if(mapContains(attributes, "),
            "{attribute}"
        );
        assert!(attribute.contains(" = "), "{attribute}");
        let column = filter_condition(logs, &compile_filter("severityText != 'DEBUG'", false));
        assert!(column.sql.starts_with("(toString({p"), "{}", column.sql);
        assert!(column.sql.contains(" != "), "{}", column.sql);
        assert!(column.params.values().any(|value| value == "severityText"));
        // A column that may hold no value is read as the attribute in its place.
        let nullable = sql("body = 'x'");
        assert!(nullable.starts_with("(ifNull(toString({p"), "{nullable}");
        let like = sql("body LIKE 'timeout'");
        assert!(like.contains("positionCaseInsensitiveUTF8("), "{like}");
        let pattern = sql("body LIKE 'GET %/health'");
        assert!(pattern.starts_with("match("), "{pattern}");
        let list = sql("severityText IN ('DEBUG', 'TRACE') AND NOT body LIKE 'x'");
        assert!(list.starts_with("(has("), "{list}");
        assert!(list.contains(" AND (NOT "), "{list}");
        assert!(matches!(
            compile_filter("body ! 'x'", false),
            CompiledFilter::AlwaysFalse
        ));
        Ok(())
    }

    #[test]
    fn the_longest_and_deepest_filter_is_written_on_a_servers_stack() -> std::io::Result<()> {
        let filter = format!(
            "{}{}{}",
            "NOT (".repeat(64),
            vec!["body = 'a'"; 1_000].join(" AND "),
            ")".repeat(64)
        );
        let written = ou_testkit::on_a_server_thread(move || {
            let filter = compile_filter(&filter, false);
            find_ch_table("LogItemV3").map(|logs| filter_condition(logs, &filter).sql)
        })?;
        let written = written.unwrap_or_default();
        assert_eq!(written.matches(" AND ").count(), 999, "{written}");
        assert_eq!(written.matches("(NOT ").count(), 64, "{written}");
        Ok(())
    }

    #[test]
    fn every_reader_kind_is_answered() {
        let answer = readers(false);
        for kind in READER_KINDS {
            assert_eq!(
                answer[kind],
                json!({ "readers": [], "hiddenCount": 0, "isChecked": false })
            );
        }
    }
}
