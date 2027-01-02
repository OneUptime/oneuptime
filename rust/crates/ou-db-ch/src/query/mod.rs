//! Complete Schema-IR-driven ClickHouse `StatementGenerator`, attribute filter
//! compiler (`AttributeFilterStatement`, `AttributeKeyPrefilter`), aggregation
//! intervals, IANA timezone bucketing, 2-phase `to_sort_key_page_bound` CTE,
//! and single-pass Top-K window queries across all 35 ClickHouse tables.

use crate::client::{ClickHouseError, RowDeletionStatements};
use crate::patterns::{
    append_is_like_any, is_found_fast, not_by_index, text_of_row, text_operator_pattern,
};
use crate::settings::QuerySettings;
use crate::statement::{
    any_kept_out_of_plan, bare_identifier, escape_ilike_pattern, format_clickhouse_datetime,
    format_clickhouse_datetime64, is_kept_out_of_plan, parse_datetime_value, to_int32_array_text,
    ChParamType, ParamOptions, Statement, MAX_WILDCARD_PATTERNS,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_schema_ir::{ChColumnDescriptor, ChTableDescriptor};
use ou_wire::flatten_object;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Maximum recursion depth for detecting embedded TypeORM operators.
const MAX_FILTER_DEPTH_SEARCHED: usize = 8;
/// Maximum nesting depth for `$or` predicate groups.
const MAX_OR_GROUP_DEPTH: usize = 4;
/// Synthetic query key holding an array of query objects joined with `OR`
/// (`AND ((branch_0) OR (branch_1) ...)`), used to scope multi-project reads
/// independently per project (`ModelPermission.addTenantScopeToQuery`).
pub const QUERY_OR_GROUPS_KEY: &str = "$or";
/// Server-internal query operator `_type` emitted by `SecurityWatchlistQueryBinder`
/// when binding `OnWatchlist` / `NotOnWatchlist` on `SecurityEventItemV1`.
pub const BOUND_WATCHLIST_OP_TYPE: &str = "__BoundWatchlist";
/// Lambda variable name for array-column watchlist matching (`WATCHLIST_ELEMENT`).
const WATCHLIST_ELEMENT_VAR: &str = "__watchlist_element";
/// Maximum rows inspected by `exceptionScope` subquery.
pub const EXCEPTION_SCOPE_MAX_OCCURRENCES: usize = 10_000;
/// Time slack added around outer query bounds for `exceptionScope` (minutes).
pub const EXCEPTION_SCOPE_TIME_SLACK_MINUTES: i64 = 5;
/// Fallback lookback window for `exceptionScope` when outer query has no time filter.
pub const EXCEPTION_SCOPE_DEFAULT_LOOKBACK_DAYS: i64 = 7;
/// Maximum groups allowed in `topK.count` (`LIMIT_PER_PROJECT`).
pub const MAX_TOP_K_GROUPS: u32 = 10_000;
/// Maximum attribute keys allowed in `groupByAttributeKeys`, as in Node's `MetricService`
/// (`MAX_GROUP_BY_ATTRIBUTE_KEYS`). OpenStack's capacity history is grouped by five
/// (`OpenStack:RefreshCapacity`), the cloud costs by one of their tags.
pub const MAX_GROUP_BY_ATTRIBUTE_KEYS: usize = 10;
/// The longest name of such an attribute, in characters, as in Node
/// (`MAX_GROUP_BY_ATTRIBUTE_KEY_LENGTH`): the answer repeats it in each of its rows.
const MAX_GROUP_BY_ATTRIBUTE_KEY_LENGTH: usize = 256;

const SORT_KEY_PAGE_BOUND_ALIAS: &str = "__sort_key_page_bound";
const SORT_KEY_PAGE_VALUES_ALIAS: &str = "__sort_key_page_values";
/// What a count statement calls its result. No table has a column of this name: ClickHouse reads
/// a name in `WHERE` as the result's when a column has it too, and the metric table has a `count`
/// column, which every read of the table filters by (`read_filter_sql`).
pub(crate) const COUNT_RESULT: &str = "__count";

/// Sort direction matching `SortOrder`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortOrder {
    /// Ascending (`ASC`).
    #[serde(rename = "ASC", alias = "asc", alias = "Ascending")]
    Asc,
    /// Descending (`DESC`).
    #[serde(rename = "DESC", alias = "desc", alias = "Descending")]
    Desc,
}

impl SortOrder {
    /// SQL keyword.
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

/// Supported analytics aggregation functions (`AggregationType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AggregationType {
    /// `max(col)`
    Max,
    /// `min(col)`
    Min,
    /// `sum(col)`
    Sum,
    /// `avg(col)`
    Avg,
    /// `count(col)`
    Count,
    /// `quantile(0.5)(col)`
    P50,
    /// `quantile(0.75)(col)`
    P75,
    /// `quantile(0.9)(col)`
    P90,
    /// `quantile(0.95)(col)`
    P95,
    /// `quantile(0.99)(col)`
    P99,
}

impl AggregationType {
    /// Returns the quantile level for percentile aggregations, or `None`.
    pub const fn percentile_level(self) -> Option<f64> {
        match self {
            Self::P50 => Some(0.5),
            Self::P75 => Some(0.75),
            Self::P90 => Some(0.9),
            Self::P95 => Some(0.95),
            Self::P99 => Some(0.99),
            Self::Max | Self::Min | Self::Sum | Self::Avg | Self::Count => None,
        }
    }

    /// Compiles scalar aggregation SQL over `column`.
    pub fn to_sql_expression(self, column: &str) -> String {
        let func = match self {
            Self::Max => "max",
            Self::Min => "min",
            Self::Sum => "sum",
            Self::Avg => "avg",
            Self::Count => "count",
            Self::P50 | Self::P75 | Self::P90 | Self::P95 | Self::P99 => "quantile",
        };
        match self.percentile_level() {
            Some(level) => format!("{func}({level})({column})"),
            None => format!("{func}({column})"),
        }
    }
}

/// Time-bucketing intervals (`AggregationInterval.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AggregationInterval {
    /// 1 minute
    Minute,
    /// 5 minutes
    FiveMinutes,
    /// 15 minutes
    FifteenMinutes,
    /// 30 minutes
    ThirtyMinutes,
    /// 1 hour
    Hour,
    /// 1 day
    Day,
    /// 1 week
    Week,
    /// 1 month
    Month,
    /// 1 year
    Year,
    /// Collapse the entire window into a single bucket per group (`min(ts)`).
    Total,
}

impl AggregationInterval {
    /// Selects the bucket interval for `[start, end]` matching `AggregationIntervalUtil`:
    /// `<=3h`->1m, `<=12h`->5m, `<=24h`->15m, `<=3d`->30m, `<=7d`->1h,
    /// `<=6w`->1d, `<=6mo`->1w, `<=6y`->1mo, `>6y`->1y.
    pub fn for_window(
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        override_interval: Option<Self>,
    ) -> Self {
        if let Some(explicit) = override_interval {
            return explicit;
        }
        let diff_ms = end
            .timestamp_millis()
            .saturating_sub(start.timestamp_millis());
        const HOUR_MS: i64 = 3_600_000;
        const DAY_MS: i64 = 24 * HOUR_MS;

        if diff_ms <= 3 * HOUR_MS {
            Self::Minute
        } else if diff_ms <= 12 * HOUR_MS {
            Self::FiveMinutes
        } else if diff_ms <= 24 * HOUR_MS {
            Self::FifteenMinutes
        } else if diff_ms <= 3 * DAY_MS {
            Self::ThirtyMinutes
        } else if diff_ms <= 7 * DAY_MS {
            Self::Hour
        } else if diff_ms <= 7 * 6 * DAY_MS {
            Self::Day
        } else if diff_ms <= 30 * 6 * DAY_MS {
            Self::Week
        } else if diff_ms <= 365 * 6 * DAY_MS {
            Self::Month
        } else {
            Self::Year
        }
    }

    /// Returns `true` for calendar intervals (`Day`, `Week`, `Month`, `Year`)
    /// whose bucket boundaries depend on the reader's timezone.
    #[cfg(any(test, feature = "testing"))]
    pub const fn is_calendar(self) -> bool {
        matches!(self, Self::Day | Self::Week | Self::Month | Self::Year)
    }

    /// Returns `true` for `Total`.
    pub const fn is_total(self) -> bool {
        matches!(self, Self::Total)
    }

    /// Calendar SQL unit (`DAY`, `WEEK`, `MONTH`, `YEAR`), if applicable.
    pub const fn calendar_sql_unit(self) -> Option<&'static str> {
        match self {
            Self::Day => Some("DAY"),
            Self::Week => Some("WEEK"),
            Self::Month => Some("MONTH"),
            Self::Year => Some("YEAR"),
            _ => None,
        }
    }

    /// Builds the UTC ClickHouse bucket expression for `ts_expr`.
    pub fn build_utc_bucket_expr(self, ts_expr: &str) -> String {
        match self {
            Self::FiveMinutes => format!("toStartOfInterval({ts_expr}, INTERVAL 5 MINUTE)"),
            Self::FifteenMinutes => format!("toStartOfInterval({ts_expr}, INTERVAL 15 MINUTE)"),
            Self::ThirtyMinutes => format!("toStartOfInterval({ts_expr}, INTERVAL 30 MINUTE)"),
            Self::Minute => {
                format!("date_trunc('minute', toStartOfInterval({ts_expr}, INTERVAL 1 minute))")
            }
            Self::Hour => {
                format!("date_trunc('hour', toStartOfInterval({ts_expr}, INTERVAL 1 hour))")
            }
            Self::Day => format!("date_trunc('day', toStartOfInterval({ts_expr}, INTERVAL 1 day))"),
            Self::Week => {
                format!("date_trunc('week', toStartOfInterval({ts_expr}, INTERVAL 1 week))")
            }
            Self::Month => {
                format!("date_trunc('month', toStartOfInterval({ts_expr}, INTERVAL 1 month))")
            }
            Self::Year => {
                format!("date_trunc('year', toStartOfInterval({ts_expr}, INTERVAL 1 year))")
            }
            Self::Total => format!("min({ts_expr})"),
        }
    }
}

/// The refusal of a `timezone` that names no zone, in Node's words
/// (`INVALID_TIMEZONE_MESSAGE` in `Server/Types/AnalyticsDatabase/AggregateBy.ts`).
fn invalid_timezone() -> ClickHouseError {
    ClickHouseError::BadQuery(
        "timezone must be a time zone name from the list OneUptime supports, such as America/New_York."
            .to_string(),
    )
}

/// The time zone `raw` names, as ClickHouse takes it: spelled as the time zone database spells it,
/// whatever the case of `raw`, and by today's name where an old one is still in use
/// (`Asia/Calcutta` is `Asia/Kolkata`). A name that is none is refused in Node's words.
pub fn validate_and_canonicalize_timezone(raw: &str) -> Result<String, ClickHouseError> {
    let zone: ou_tz::Tz = raw.parse().map_err(|_| invalid_timezone())?;
    let name = match zone.name() {
        "Etc/UTC" | "Etc/UCT" | "UCT" | "Universal" | "Zulu" => "UTC",
        "Etc/GMT" | "GMT0" | "GMT+0" | "GMT-0" | "Greenwich" => "GMT",
        "US/Eastern" => "America/New_York",
        "US/Central" => "America/Chicago",
        "US/Mountain" => "America/Denver",
        "US/Pacific" => "America/Los_Angeles",
        "US/Alaska" => "America/Anchorage",
        "US/Hawaii" => "Pacific/Honolulu",
        "Asia/Calcutta" => "Asia/Kolkata",
        "Asia/Saigon" => "Asia/Ho_Chi_Minh",
        "Europe/Kiev" => "Europe/Kyiv",
        "Singapore" => "Asia/Singapore",
        "Japan" => "Asia/Tokyo",
        "GB" | "GB-Eire" => "Europe/London",
        name => name,
    };
    Ok(name.to_string())
}

/// Appends the bucket timestamp `SELECT` expression ([`build_bucket_start_statement`], or the
/// first time of all where nothing is cut) aliased as `alias`.
pub fn build_bucket_timestamp_select_statement(
    interval: AggregationInterval,
    ts_expr: &str,
    alias: &str,
    timezone: Option<&str>,
) -> Result<Statement, ClickHouseError> {
    let valid_alias = bare_identifier(alias)?;
    let start = build_bucket_start_statement(interval, ts_expr, timezone)?;
    let mut stmt = start.unwrap_or_else(|| Statement::from_sql(format!("min({ts_expr})")));
    stmt.push_sql(&format!(" as {valid_alias}"));
    Ok(stmt)
}

/// The start of the time bucket that `ts_expr` is in, with optional IANA timezone via bound
/// `toTimeZone(toDateTime(toStartOfInterval(..., {tz}), {tz}), 'UTC')`. `None` for a total,
/// which cuts nothing.
pub(crate) fn build_bucket_start_statement(
    interval: AggregationInterval,
    ts_expr: &str,
    timezone: Option<&str>,
) -> Result<Option<Statement>, ClickHouseError> {
    let resolved_tz = match timezone {
        Some(tz) => Some(validate_and_canonicalize_timezone(tz)?),
        None => None,
    };
    if interval.is_total() {
        return Ok(None);
    }

    let mut stmt = Statement::new();
    // A day, week, month or year starts at the reader's midnight in their
    // zone, UTC included, as in Node (`buildBucketTimestampStatement`): this
    // form answers a DateTime where the UTC grid answers a Date for a week,
    // a month or a year.
    if let (Some(unit), Some(zone)) = (interval.calendar_sql_unit(), resolved_tz) {
        stmt.push_sql(&format!(
            "toTimeZone(toDateTime(toStartOfInterval({ts_expr}, INTERVAL 1 {unit}, "
        ));
        stmt.push_param(ChParamType::String, zone.clone());
        stmt.push_sql("), ");
        stmt.push_param(ChParamType::String, zone);
        stmt.push_sql("), 'UTC')");
        return Ok(Some(stmt));
    }

    stmt.push_sql(&interval.build_utc_bucket_expr(ts_expr));
    Ok(Some(stmt))
}

/// Top-K ranking metric (`"max"` or `"avg"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TopKRankBy {
    /// Rank groups by maximum value across the window.
    Max,
    /// Rank groups by average value across the window.
    Avg,
}

impl TopKRankBy {
    /// SQL function name (`max` or `avg`).
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::Max => "max",
            Self::Avg => "avg",
        }
    }
}

/// Top-K group limit specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopKConfig {
    /// Number of groups to keep (`1..=10_000`).
    pub count: u32,
    /// Ranking metric (`max` or `avg`).
    pub rank_by: TopKRankBy,
}

/// Request specification for `to_find_statement`.
#[derive(Debug, Clone, Default)]
pub struct FindRequest {
    /// Filter query map.
    pub query: Map<String, Value>,
    /// Selected column names (`true` entries).
    pub select: Vec<String>,
    /// Ordered sort terms `(column, direction)`.
    pub sort: Vec<(String, SortOrder)>,
    /// Optional GROUP BY columns (overrides select when non-empty).
    pub group_by: Vec<String>,
    /// Maximum rows to return.
    pub limit: u32,
    /// Row offset.
    pub skip: u64,
}

/// Request specification for `to_count_statement`.
#[derive(Debug, Clone, Default)]
pub struct CountRequest {
    /// Filter query map.
    pub query: Map<String, Value>,
    /// Optional GROUP BY columns (uses `count(DISTINCT first_col)`).
    pub group_by: Vec<String>,
    /// Whether an exact count is requested (`throw`, no projection).
    pub exact: bool,
}

/// The number a count statement (`to_count_statement`, a projection router's `route_count`)
/// answered: none in the empty answer of a count that was stopped at its time limit.
pub fn count_in_answer(rows: &[Value]) -> Option<u64> {
    let count = rows.first()?.get(COUNT_RESULT)?;
    // Whether ClickHouse quotes a 64-bit number is a setting of its own.
    count
        .as_u64()
        .or_else(|| count.as_str().and_then(|text| text.parse().ok()))
}

/// Request specification for `to_aggregate_statement`.
#[derive(Debug, Clone)]
pub struct AggregateRequest {
    /// Filter query map.
    pub query: Map<String, Value>,
    /// Timestamp range start.
    pub start_timestamp: DateTime<Utc>,
    /// Timestamp range end.
    pub end_timestamp: DateTime<Utc>,
    /// Aggregation function (`Sum`, `Avg`, `Min`, `Max`, `Count`, `P50`..`P99`).
    pub aggregation_type: AggregationType,
    /// Column to aggregate (e.g. `value`, `durationUnixNano`).
    pub aggregate_column_name: String,
    /// Timestamp column to bucket by (e.g. `time`, `startTime`).
    pub aggregation_timestamp_column_name: String,
    /// Optional explicit bucket interval override.
    pub aggregation_interval: Option<AggregationInterval>,
    /// Optional IANA timezone for calendar bucketing.
    pub timezone: Option<String>,
    /// Optional model columns to group by.
    pub group_by: Vec<String>,
    /// Optional keys to group by, of the table's `attributes` or of the cloud costs' `tags` (at
    /// most [`MAX_GROUP_BY_ATTRIBUTE_KEYS`]).
    pub group_by_attribute_keys: Vec<String>,
    /// When grouping by attributes, answer each row with every attribute of its newest data point,
    /// the grouped ones over them.
    pub include_sample_attributes: bool,
    /// Optional single-pass Top-K ranking.
    pub top_k: Option<TopKConfig>,
    /// Sort terms (without any, the newest bucket first).
    pub sort: Vec<(String, SortOrder)>,
    /// Maximum rows returned (default 1000).
    pub limit: u32,
    /// Offset.
    pub skip: u64,
}

/// Compiled statement plus the projected output column names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledQuery {
    /// Parameterized ClickHouse SQL statement.
    pub statement: Statement,
    /// Projected column names in SELECT order.
    pub columns: Vec<String>,
    /// Recommended ClickHouse query settings for execution.
    pub settings: QuerySettings,
}

/// Maps a Schema-IR `ChColumnDescriptor.column_type` string to `ChParamType`.
pub fn column_type_to_param_type(col: &ChColumnDescriptor) -> ChParamType {
    match col.column_type {
        "Boolean" => ChParamType::Bool,
        "Number" => ChParamType::Int32,
        "Big Number" => ChParamType::Int64,
        "Long Number" => ChParamType::Int128,
        "UInt8" => ChParamType::UInt8,
        "UInt64" => ChParamType::UInt64,
        "Decimal" => ChParamType::Double,
        "Date" => ChParamType::DateTime,
        "DateTime64" => ChParamType::DateTime64,
        "JSON" | "JSON Array" => ChParamType::Json,
        "Array of Text" => ChParamType::ArrayString,
        "Array of Numbers" => ChParamType::ArrayInt32,
        "Array of Big Numbers" => ChParamType::ArrayInt64,
        "Array of Decimals" => ChParamType::ArrayFloat64,
        _ => ChParamType::String,
    }
}

/// Returns `true` when `col` is a `Map(String, String)` column.
pub fn is_map_column(col: &ChColumnDescriptor) -> bool {
    col.column_type == "Map(String, String)"
}

/// Returns `true` when `col` is a `JSON` or `JSON Array` column.
pub fn is_json_column(col: &ChColumnDescriptor) -> bool {
    matches!(col.column_type, "JSON" | "JSON Array")
}

/// Returns `true` when `col` is an `Array of Text` (`Array(String)`) column.
pub fn is_array_text_column(col: &ChColumnDescriptor) -> bool {
    col.column_type == "Array of Text"
}

/// Whether `col` holds a list, of texts or of numbers.
fn holds_a_list(col: &ChColumnDescriptor) -> bool {
    col.column_type.starts_with("Array of ")
}

/// Returns `true` when `col` is a `Text` column.
pub fn is_text_column(col: &ChColumnDescriptor) -> bool {
    col.column_type == "Text"
}

/// Detects whether a wire JSON value is, or holds within its lists and maps,
/// a Postgres TypeORM `FindOperator` / `EqualOperator` (`holdsPostgresQueryOperator`
/// in `StatementGenerator.ts`, #12542). As in Node, an operator is found at any
/// depth up to `MAX_FILTER_DEPTH_SEARCHED`; only the lists and maps at that
/// depth are not looked into.
pub fn holds_postgres_query_operator(value: &Value, depth: usize) -> bool {
    match value {
        Value::Array(items) => {
            depth < MAX_FILTER_DEPTH_SEARCHED
                && items
                    .iter()
                    .any(|el| holds_postgres_query_operator(el, depth + 1))
        }
        Value::Object(map) => {
            is_postgres_query_operator(map)
                || (depth < MAX_FILTER_DEPTH_SEARCHED
                    && map
                        .values()
                        .any(|v| holds_postgres_query_operator(v, depth + 1)))
        }
        _ => false,
    }
}

/// A TypeORM operator as it reaches the wire: its `@instanceof` mark or
/// class name, or the `_type`/`_value` pair a `FindOperator` serializes to.
fn is_postgres_query_operator(map: &Map<String, Value>) -> bool {
    let mark = map.get("@instanceof").and_then(Value::as_str);
    let ty = map.get("_type").and_then(Value::as_str);
    matches!(mark, Some("FindOperator" | "EqualOperator"))
        || matches!(ty, Some("FindOperator" | "EqualOperator"))
        || (map.contains_key("_value")
            && matches!(
                ty,
                Some(
                    "in" | "raw"
                        | "not"
                        | "moreThan"
                        | "moreThanOrEqual"
                        | "lessThan"
                        | "lessThanOrEqual"
                        | "between"
                        | "like"
                        | "ilike"
                        | "isNull"
                        | "equal"
                )
            ))
}

/// Unwraps a tagged scalar wire value (`{"_type": "ObjectID"|"DateTime"|..., "value": ...}`)
/// to its underlying scalar representation.
pub fn unwrap_wire_scalar(value: &Value) -> &Value {
    if let Some(obj) = value.as_object() {
        if let Some(ty) = obj.get("_type").and_then(Value::as_str) {
            if matches!(
                ty,
                "ObjectID"
                    | "DateTime"
                    | "Name"
                    | "Email"
                    | "Phone"
                    | "Color"
                    | "Domain"
                    | "Version"
                    | "IP"
                    | "Route"
                    | "URL"
                    | "Hostname"
                    | "HashedString"
                    | "Decimal"
                    | "Permission"
                    | "Port"
                    | "PositiveNumber"
            ) {
                if let Some(inner) = obj.get("value") {
                    return inner;
                }
            }
        }
    }
    value
}

/// Extracts a plain string representation of a primitive or tagged scalar wire value.
///
/// A list or a map where one value belongs is refused. Node binds its text
/// instead (`['a','b']` as the client writes a list, `[object Object]`), which
/// no stored value equals, so the filter quietly matches nothing. A number is
/// written as serde_json writes it: Node writes it with `String()`, which
/// differs only for a float with no fraction (`1.0` is "1") or beyond 1e21,
/// and no JSON a browser sends holds such a float.
pub fn wire_value_to_string(value: &Value) -> Result<String, ClickHouseError> {
    let unwrapped = unwrap_wire_scalar(value);
    match unwrapped {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Null => Ok(String::new()),
        other => Err(ClickHouseError::BadQuery(format!(
            "expected primitive value, got {other}"
        ))),
    }
}

/// Extracts a finite `f64` from a primitive wire value, rejecting null/blank/NaN.
pub fn wire_value_to_f64(value: &Value, context: &str) -> Result<f64, ClickHouseError> {
    let unwrapped = unwrap_wire_scalar(value);
    let parsed = match unwrapped {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok()
            }
        }
        _ => None,
    };
    match parsed {
        Some(v) if v.is_finite() => Ok(v),
        _ => Err(ClickHouseError::BadQuery(format!(
            "The filter for {context:?} needs a numeric value"
        ))),
    }
}

/// The whole number `value` is, by all of its digits: a time in nanoseconds
/// has more of them than an `f64` holds. `None` for one with a fraction and
/// for what is no number, which `wire_value_to_f64` reads or refuses.
fn whole_number(value: &Value) -> Option<i128> {
    match unwrap_wire_scalar(value) {
        Value::Number(number) => number
            .as_i64()
            .map(i128::from)
            .or_else(|| number.as_u64().map(i128::from)),
        Value::String(digits) => digits.trim().parse().ok(),
        _ => None,
    }
}

/// The query operators a column filter can hold, by the `_type` they travel
/// under; `MultiSearch`, which searches the fields it names rather than its
/// column, is read apart (`multi_search`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryOperatorKind {
    EqualTo,
    EqualToOrNull,
    NotEqual,
    NotEqualOrNull,
    GreaterThan,
    GreaterThanOrEqual,
    GreaterThanOrNull,
    LessThan,
    LessThanOrEqual,
    LessThanOrNull,
    InBetween,
    Includes,
    IncludesAll,
    IncludesNone,
    IncludesNoneOrNull,
    IsNull,
    NotNull,
    Search,
    StartsWith,
    EndsWith,
    NotContains,
    Wildcard,
    NotWildcard,
    OnWatchlist,
    NotOnWatchlist,
    BoundWatchlist,
}

/// The kind of query operator `value` is (`{"_type": ...}`), if it is one.
fn query_operator_kind(value: &Value) -> Option<QueryOperatorKind> {
    let ty = value.as_object()?.get("_type")?.as_str()?;
    Some(match ty {
        "EqualTo" => QueryOperatorKind::EqualTo,
        "EqualToOrNull" => QueryOperatorKind::EqualToOrNull,
        "NotEqual" => QueryOperatorKind::NotEqual,
        "NotEqualOrNull" => QueryOperatorKind::NotEqualOrNull,
        "GreaterThan" => QueryOperatorKind::GreaterThan,
        "GreaterThanOrEqual" => QueryOperatorKind::GreaterThanOrEqual,
        "GreaterThanOrNull" => QueryOperatorKind::GreaterThanOrNull,
        "LessThan" => QueryOperatorKind::LessThan,
        "LessThanOrEqual" => QueryOperatorKind::LessThanOrEqual,
        "LessThanOrNull" => QueryOperatorKind::LessThanOrNull,
        "InBetween" => QueryOperatorKind::InBetween,
        "Includes" => QueryOperatorKind::Includes,
        "IncludesAll" => QueryOperatorKind::IncludesAll,
        "IncludesNone" => QueryOperatorKind::IncludesNone,
        "IncludesNoneOrNull" => QueryOperatorKind::IncludesNoneOrNull,
        "IsNull" => QueryOperatorKind::IsNull,
        "NotNull" => QueryOperatorKind::NotNull,
        "Search" => QueryOperatorKind::Search,
        "StartsWith" => QueryOperatorKind::StartsWith,
        "EndsWith" => QueryOperatorKind::EndsWith,
        "NotContains" => QueryOperatorKind::NotContains,
        "Wildcard" => QueryOperatorKind::Wildcard,
        "NotWildcard" => QueryOperatorKind::NotWildcard,
        "OnWatchlist" => QueryOperatorKind::OnWatchlist,
        "NotOnWatchlist" => QueryOperatorKind::NotOnWatchlist,
        BOUND_WATCHLIST_OP_TYPE => QueryOperatorKind::BoundWatchlist,
        _ => return None,
    })
}

/// The `MultiSearch` operator `value` is, if it is one.
fn multi_search(value: &Value) -> Option<&Map<String, Value>> {
    value
        .as_object()
        .filter(|o| o.get("_type").and_then(Value::as_str) == Some("MultiSearch"))
}

/// Returns `true` when `value` is a serialized query operator object (`{"_type": ...}`).
fn is_query_operator(value: &Value) -> bool {
    query_operator_kind(value).is_some() || multi_search(value).is_some()
}

/// Whether the condition `value` has a text searched or held to a pattern, rather than compared.
fn searches_a_text(value: &Value) -> bool {
    use QueryOperatorKind as K;
    let searches = matches!(
        query_operator_kind(value),
        Some(
            K::Search
                | K::StartsWith
                | K::EndsWith
                | K::NotContains
                | K::Wildcard
                | K::NotWildcard
                | K::BoundWatchlist
        )
    );
    searches || multi_search(value).is_some()
}

/// Whether the condition `value` may take long on a single row, by what that row says: one that
/// has a text matched to a pattern, or searched for what is not found fast.
fn may_take_long(value: &Value) -> bool {
    use QueryOperatorKind as K;
    let is_for_a_text = matches!(
        query_operator_kind(value),
        Some(K::Search | K::NotContains | K::StartsWith | K::EndsWith)
    );
    if !is_for_a_text && multi_search(value).is_none() {
        return searches_a_text(value);
    }
    let text = value.get("value").map(wire_value_to_string);
    !matches!(text, Some(Ok(text)) if is_found_fast(&text))
}

mod attributes;
mod exception_spans;
mod map_key;
mod predicates;
mod profile_frames;
mod statements;

pub use attributes::*;
pub use exception_spans::ExceptionSpanScope;
pub use map_key::{
    attribute_keys, attribute_value, attribute_value_in, has_attribute, resource_attribute_key,
};
use map_key::{map_holds_a_value, MapKey};

/// Complete Schema-IR-driven ClickHouse query compiler for all 35 ClickHouse tables.
#[derive(Debug, Clone)]
pub struct StatementGenerator<'a> {
    table: &'a ChTableDescriptor,
    database: String,
}
