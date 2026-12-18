//! Complete Schema-IR-driven ClickHouse `StatementGenerator`, attribute filter
//! compiler (`AttributeFilterStatement`, `AttributeKeyPrefilter`), aggregation
//! intervals, IANA timezone bucketing, 2-phase `to_sort_key_page_bound` CTE,
//! and single-pass Top-K window queries across all 35 ClickHouse tables.

use crate::client::{ClickHouseError, RowDeletionStatements};
use crate::settings::QuerySettings;
use crate::statement::{
    any_kept_out_of_plan, bare_identifier, escape_ilike_pattern, format_clickhouse_datetime,
    format_clickhouse_datetime64, glob_to_like_pattern, is_kept_out_of_plan, parse_datetime_value,
    to_int32_array_text, ChParamType, ParamOptions, Statement, MAX_WILDCARD_PATTERNS,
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
/// Max URL bytes per watchlist `exactValues` hex-encoded parameter chunk (`100 KiB`).
const MAX_WATCHLIST_CHUNK_BYTES: usize = 100 * 1024;
/// Maximum rows inspected by `exceptionScope` subquery.
pub const EXCEPTION_SCOPE_MAX_OCCURRENCES: usize = 10_000;
/// Time slack added around outer query bounds for `exceptionScope` (minutes).
pub const EXCEPTION_SCOPE_TIME_SLACK_MINUTES: i64 = 5;
/// Fallback lookback window for `exceptionScope` when outer query has no time filter.
pub const EXCEPTION_SCOPE_DEFAULT_LOOKBACK_DAYS: i64 = 7;
/// Maximum groups allowed in `topK.count` (`LIMIT_PER_PROJECT`).
pub const MAX_TOP_K_GROUPS: u32 = 10_000;
/// Maximum attribute keys allowed in `groupByAttributeKeys`: Node's `MetricService`
/// (`MAX_GROUP_BY_ATTRIBUTE_KEYS`), the one reader that grouped by them. OpenStack's capacity
/// history is grouped by five (`OpenStack:RefreshCapacity`).
pub const MAX_GROUP_BY_ATTRIBUTE_KEYS: usize = 10;

const SORT_KEY_PAGE_BOUND_ALIAS: &str = "__sort_key_page_bound";
const SORT_KEY_PAGE_VALUES_ALIAS: &str = "__sort_key_page_values";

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

/// Node accepts only the names of its zone list (`Timezone.ts`, through
/// `TimezoneAlias.isListedName`), spelled as the list spells them; that list
/// is not ported, so this checks the shape of an IANA name instead, after
/// trimming it, and refuses what it refuses in Node's words.
///
/// Validates and canonicalizes an IANA timezone name (supporting common legacy
/// aliases like `US/Pacific-New` -> `America/Los_Angeles`, `Asia/Calcutta` ->
/// `Asia/Kolkata`, `Etc/UTC` -> `UTC`), refusing malformed/SQL-like inputs.
pub fn validate_and_canonicalize_timezone(raw: &str) -> Result<String, ClickHouseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(invalid_timezone());
    }

    // Check legacy aliases first
    let canonical = match trimmed {
        "Etc/UTC" | "Etc/UCT" | "UCT" | "Universal" | "Zulu" | "UTC" => "UTC",
        "Etc/GMT" | "GMT" | "GMT0" | "GMT+0" | "GMT-0" | "Greenwich" => "GMT",
        "US/Eastern" => "America/New_York",
        "US/Central" => "America/Chicago",
        "US/Mountain" => "America/Denver",
        "US/Pacific" | "US/Pacific-New" => "America/Los_Angeles",
        "US/Alaska" => "America/Anchorage",
        "US/Hawaii" => "Pacific/Honolulu",
        "Asia/Calcutta" => "Asia/Kolkata",
        "Asia/Saigon" => "Asia/Ho_Chi_Minh",
        "Europe/Kiev" => "Europe/Kyiv",
        "Singapore" => "Asia/Singapore",
        "Japan" => "Asia/Tokyo",
        "GB" | "GB-Eire" => "Europe/London",
        other => other,
    };

    if matches!(canonical, "UTC" | "GMT") {
        return Ok(canonical.to_string());
    }

    // Strict IANA `Area/Location[/Sublocation]` check: letters, digits, `_`, `-`, `+`, `/`
    let segments: Vec<&str> = canonical.split('/').collect();
    if segments.len() < 2 || segments.len() > 3 {
        return Err(invalid_timezone());
    }
    const VALID_AREAS: &[&str] = &[
        "Africa",
        "America",
        "Antarctica",
        "Arctic",
        "Asia",
        "Atlantic",
        "Australia",
        "Etc",
        "Europe",
        "Indian",
        "Pacific",
    ];
    if !VALID_AREAS.contains(&segments[0]) {
        return Err(invalid_timezone());
    }
    for seg in &segments[1..] {
        if seg.is_empty()
            || !seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
        {
            return Err(invalid_timezone());
        }
    }
    Ok(canonical.to_string())
}

/// Appends the bucket timestamp `SELECT` expression (with optional IANA timezone
/// via bound `toTimeZone(toDateTime(toStartOfInterval(..., {tz}), {tz}), 'UTC')`)
/// aliased as `alias`.
pub fn build_bucket_timestamp_select_statement(
    interval: AggregationInterval,
    ts_expr: &str,
    alias: &str,
    timezone: Option<&str>,
) -> Result<Statement, ClickHouseError> {
    let valid_alias = bare_identifier(alias)?;
    let resolved_tz = match timezone {
        Some(tz) => Some(validate_and_canonicalize_timezone(tz)?),
        None => None,
    };

    let mut stmt = Statement::new();
    if interval.is_total() {
        stmt.push_sql(&format!("min({ts_expr}) as {valid_alias}"));
        return Ok(stmt);
    }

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
        stmt.push_sql(&format!("), 'UTC') as {valid_alias}"));
        return Ok(stmt);
    }

    stmt.push_sql(&format!(
        "{} as {valid_alias}",
        interval.build_utc_bucket_expr(ts_expr)
    ));
    Ok(stmt)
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
    /// Optional attribute map keys to group by (max 4, supported on `MetricItemV3`).
    pub group_by_attribute_keys: Vec<String>,
    /// When grouping by attributes, answer each row with every attribute of its newest data point,
    /// the grouped ones over them.
    pub include_sample_attributes: bool,
    /// Optional single-pass Top-K ranking.
    pub top_k: Option<TopKConfig>,
    /// Sort terms (defaults to `aggregation_timestamp_column_name ASC`).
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

// ============================================================================
// AttributeKeyPrefilter & AttributeFilterStatement
// ============================================================================

/// `indexHint(hasAny(attributeKeys, [...]))` — prunes granules via
/// `idx_attribute_keys` bloom filter without decompressing key arrays per row.
pub fn granules_with_any_attribute_key(keys: &[String]) -> Statement {
    let mut stmt = Statement::from_sql("indexHint(hasAny(attributeKeys, ");
    stmt.push_text_array_param(keys, ParamOptions::plain());
    stmt.push_sql("))");
    stmt
}

/// `indexHint(hasAny(attributeKeys, [key])) AND mapContains(attributes, key)`.
pub fn rows_with_attribute(key: &str) -> Statement {
    let mut stmt = granules_with_any_attribute_key(&[key.to_string()]);
    stmt.push_sql(" AND mapContains(attributes, ");
    stmt.push_text_param(key, ParamOptions::plain());
    stmt.push_sql(")");
    stmt
}

/// `has(mapValues(attributes), v)` or `hasAny(mapValues(attributes), [...])` —
/// bloom prefilter over `idx_attribute_values` before case-insensitive `arrayExists`.
pub fn attribute_values_present(values: &[String]) -> Result<Statement, ClickHouseError> {
    if values.is_empty() {
        return Err(ClickHouseError::BadQuery(
            "An attribute value filter needs at least one value".to_string(),
        ));
    }
    let opts = if any_kept_out_of_plan(values) {
        ParamOptions::read_by_index()
    } else {
        ParamOptions::plain()
    };
    let mut stmt = Statement::new();
    if values.len() == 1 {
        stmt.push_sql("has(mapValues(attributes), ");
        stmt.push_text_param(&values[0], opts);
        stmt.push_sql(")");
    } else {
        stmt.push_sql("hasAny(mapValues(attributes), ");
        stmt.push_text_array_param(values, opts);
        stmt.push_sql(")");
    }
    Ok(stmt)
}

/// Normalizes a raw attribute filter JSON value to a `{ "_type": ..., "value": ... }`
/// operator matching `AttributeFilterStatement.toAttributeOperator`.
pub fn to_attribute_operator(value: &Value) -> Value {
    match value {
        Value::Array(items) => serde_json::json!({ "_type": "Includes", "value": items }),
        Value::Object(_) => value.clone(),
        Value::String(s) if s.is_empty() => serde_json::json!({ "_type": "IsNull" }),
        other => serde_json::json!({ "_type": "EqualTo", "value": other }),
    }
}

/// The refusal of an attribute filter value that is a list or a map where
/// `AttributeFilterStatement.ts` (`requirePrimitive`) wants one value.
fn invalid_attribute_value(attribute_key: &str) -> ClickHouseError {
    ClickHouseError::BadQuery(format!(
        "Invalid value in the attribute filter for \"{attribute_key}\""
    ))
}

/// The text of an attribute filter's value as `AttributeFilterStatement.ts`
/// reads it (`requirePrimitive`, then `String()`): nothing is '', and a list
/// or a map, tagged scalars included, is refused.
fn attribute_text(value: &Value, attribute_key: &str) -> Result<String, ClickHouseError> {
    match value {
        Value::Array(_) | Value::Object(_) => Err(invalid_attribute_value(attribute_key)),
        other => wire_value_to_string(other),
    }
}

/// The values of an "is any of" attribute filter, each read as
/// `attribute_text` reads one; a value that is not a list holds none
/// (`membershipValues`).
fn attribute_values(value: &Value, attribute_key: &str) -> Result<Vec<String>, ClickHouseError> {
    value.as_array().map_or(Ok(Vec::new()), |items| {
        items
            .iter()
            .map(|item| attribute_text(item, attribute_key))
            .collect()
    })
}

/// The globs of a Wildcard attribute filter: each of its list, or its one
/// value, read as `attribute_text` reads one, blanks left out (`globTexts`).
fn attribute_globs(value: &Value, attribute_key: &str) -> Result<Vec<String>, ClickHouseError> {
    let entries = value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    let mut globs = Vec::with_capacity(entries.len());
    for entry in entries {
        let glob = attribute_text(entry, attribute_key)?;
        if !glob.is_empty() {
            globs.push(glob);
        }
    }
    Ok(globs)
}

/// The threshold of a numeric attribute filter as `numeric` reads it in
/// `AttributeFilterStatement.ts`: `Number()` of the value, so `true` is 1, a
/// text of white space 0 and `"0x1F"` 31; refused when nothing, blank or not
/// a finite number.
fn attribute_threshold(value: &Value, attribute_key: &str) -> Result<f64, ClickHouseError> {
    let threshold = match value {
        Value::Array(_) | Value::Object(_) => return Err(invalid_attribute_value(attribute_key)),
        Value::Null => None,
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => Some(js_number(text)),
        Value::Number(number) => number.as_f64(),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
    };
    threshold.filter(|t| t.is_finite()).ok_or_else(|| {
        ClickHouseError::BadQuery(format!(
            "The attribute filter for \"{attribute_key}\" needs a numeric value"
        ))
    })
}

/// `Number(text)` in JavaScript: the white space around it is ignored, so a
/// blank is 0; `0x`, `0o` and `0b` literals are integers and `Infinity` is
/// infinite; any other text that is not a decimal literal is NaN.
fn js_number(text: &str) -> f64 {
    let text = text.trim_matches(is_js_white_space);
    if text.is_empty() {
        return 0.0;
    }
    let radix_literal = [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ]
    .into_iter()
    .find_map(|(prefix, radix)| text.strip_prefix(prefix).map(|digits| (digits, radix)));
    if let Some((digits, radix)) = radix_literal {
        return js_digits_in_radix(digits, radix);
    }
    let unsigned = text.strip_prefix(|c| c == '+' || c == '-').unwrap_or(text);
    if unsigned == "Infinity" {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    // Rust reads `inf` and `nan` too; JavaScript reads no letter but an exponent's.
    if unsigned
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        text.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

/// The integer `digits` write in `radix`, as `Number("0x…")` reads it; NaN
/// for no digit or a digit the radix has not.
fn js_digits_in_radix(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    digits
        .chars()
        .try_fold(0.0_f64, |total, c| {
            c.to_digit(radix)
                .map(|d| total * f64::from(radix) + f64::from(d))
        })
        .unwrap_or(f64::NAN)
}

/// White space as JavaScript's `Number()` and `trim()` read it.
fn is_js_white_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Compiles one serialized attribute filter operator into a case-insensitive
/// `arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8({k}) AND ..., mapKeys(attributes), mapValues(attributes))`
/// predicate with `idx_attribute_values` bloom prefilter (`AttributeFilterStatement.ts`).
pub fn append_attribute_operator_filter(
    statement: &mut Statement,
    attribute_key: &str,
    operator: &Value,
) -> Result<(), ClickHouseError> {
    let Some(op_obj) = operator.as_object() else {
        return Err(ClickHouseError::BadQuery(format!(
            "Unsupported attribute filter for \"{attribute_key}\""
        )));
    };
    let op_type = op_obj.get("_type").and_then(Value::as_str).unwrap_or("");
    let raw_value = op_obj.get("value").unwrap_or(&Value::Null);

    let build_matches = |predicate: Statement| -> Statement {
        let mut s = Statement::from_sql("arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(");
        s.push_text_param(attribute_key, ParamOptions::plain());
        s.push_sql(") AND ");
        s.append(&predicate);
        s.push_sql(", mapKeys(attributes), mapValues(attributes))");
        s
    };

    let has_non_empty = || -> Statement { build_matches(Statement::from_sql("v != ''")) };

    match op_type {
        "EqualTo" => {
            let text = attribute_text(raw_value, attribute_key)?;
            if text.is_empty() {
                statement.push_sql(" AND NOT ");
                statement.append(&has_non_empty());
            } else {
                let prefilter = attribute_values_present(std::slice::from_ref(&text))?;
                let mut pred = Statement::from_sql("v = ");
                pred.push_text_param(
                    &text,
                    if is_kept_out_of_plan(&text) {
                        ParamOptions::keep_out_of_plan()
                    } else {
                        ParamOptions::plain()
                    },
                );
                statement.push_sql(" AND ");
                statement.append(&prefilter);
                statement.push_sql(" AND ");
                statement.append(&build_matches(pred));
            }
        }
        "NotEqual" => {
            let text = attribute_text(raw_value, attribute_key)?;
            if text.is_empty() {
                statement.push_sql(" AND ");
                statement.append(&has_non_empty());
            } else {
                let mut pred = Statement::from_sql("v = ");
                pred.push_text_param(
                    &text,
                    if is_kept_out_of_plan(&text) {
                        ParamOptions::keep_out_of_plan()
                    } else {
                        ParamOptions::plain()
                    },
                );
                statement.push_sql(" AND NOT ");
                statement.append(&build_matches(pred));
            }
        }
        "Search" | "NotContains" | "StartsWith" | "EndsWith" => {
            let text = attribute_text(raw_value, attribute_key)?;
            let escaped = escape_ilike_pattern(&text);
            let pattern = match op_type {
                "StartsWith" => format!("{escaped}%"),
                "EndsWith" => format!("%{escaped}"),
                _ => format!("%{escaped}%"),
            };
            let opts = if is_kept_out_of_plan(&text) || is_kept_out_of_plan(&pattern) {
                ParamOptions::keep_out_of_plan()
            } else {
                ParamOptions::plain()
            };
            let mut pred = Statement::from_sql("v ILIKE ");
            pred.push_text_param(&pattern, opts);
            if op_type == "NotContains" {
                statement.push_sql(" AND NOT ");
            } else {
                statement.push_sql(" AND ");
            }
            statement.append(&build_matches(pred));
        }
        "Wildcard" | "NotWildcard" => {
            let globs = attribute_globs(raw_value, attribute_key)?;
            if globs.is_empty() {
                return Ok(());
            }
            if globs.len() > MAX_WILDCARD_PATTERNS {
                return Err(ClickHouseError::BadQuery(format!(
                    "The attribute filter for \"{attribute_key}\" has more than {MAX_WILDCARD_PATTERNS} patterns"
                )));
            }
            let keep = any_kept_out_of_plan(&globs);
            let patterns: Vec<String> = globs.iter().map(|g| glob_to_like_pattern(g)).collect();
            let mut disj = Statement::from_sql("(");
            for (idx, pat) in patterns.iter().enumerate() {
                if idx > 0 {
                    disj.push_sql(" OR ");
                }
                disj.push_sql("v ILIKE ");
                let opts = if keep || is_kept_out_of_plan(pat) {
                    ParamOptions::keep_out_of_plan()
                } else {
                    ParamOptions::plain()
                };
                disj.push_text_param(pat, opts);
            }
            disj.push_sql(")");
            if op_type == "NotWildcard" {
                statement.push_sql(" AND NOT ");
            } else {
                statement.push_sql(" AND ");
            }
            statement.append(&build_matches(disj));
        }
        "GreaterThan" | "GreaterThanOrEqual" | "LessThan" | "LessThanOrEqual" => {
            let cmp = match op_type {
                "GreaterThan" => ">",
                "GreaterThanOrEqual" => ">=",
                "LessThan" => "<",
                _ => "<=",
            };
            let threshold = attribute_threshold(raw_value, attribute_key)?;
            let mut pred = Statement::from_sql(format!("toFloat64OrNull(v) {cmp} "));
            pred.push_param(ChParamType::Double, threshold.to_string());
            statement.push_sql(" AND ");
            statement.append(&build_matches(pred));
        }
        "IsNull" => {
            statement.push_sql(" AND NOT ");
            statement.append(&has_non_empty());
        }
        "NotNull" => {
            statement.push_sql(" AND ");
            statement.append(&has_non_empty());
        }
        "Includes" | "IncludesNone" => {
            let values = attribute_values(raw_value, attribute_key)?;
            if values.is_empty() {
                return Ok(());
            }
            let mut pred = Statement::from_sql("v IN (");
            pred.push_text_in_list(&values, any_kept_out_of_plan(&values));
            pred.push_sql(")");
            let m = build_matches(pred);
            if op_type == "IncludesNone" {
                statement.push_sql(" AND NOT ");
                statement.append(&m);
            } else {
                let prefilter = attribute_values_present(&values)?;
                statement.push_sql(" AND ");
                statement.append(&prefilter);
                statement.push_sql(" AND ");
                statement.append(&m);
            }
        }
        _ => {
            return Err(ClickHouseError::BadQuery(format!(
                "Unsupported attribute filter for \"{attribute_key}\""
            )));
        }
    }
    Ok(())
}

/// Compiles an entire map of request attribute filters into AND-ed predicates
/// after validating every key with `validate_key`.
pub fn append_attribute_filters<F>(
    statement: &mut Statement,
    attributes: &Map<String, Value>,
    mut validate_key: F,
) -> Result<(), ClickHouseError>
where
    F: FnMut(&str) -> Result<(), ClickHouseError>,
{
    for (key, value) in attributes {
        validate_key(key)?;
        let op = to_attribute_operator(value);
        append_attribute_operator_filter(statement, key, &op)?;
    }
    Ok(())
}

/// The globs of a Wildcard filter on a column or a map key, as Node's
/// `Wildcard.fromJSON` reads them: each entry of a list as its text (nothing
/// is ''), or the one value, '' when it is nothing, `false` or 0. A blank glob
/// is kept: it matches a blank value.
fn extract_glob_texts(raw: &Value) -> Result<Vec<String>, ClickHouseError> {
    match raw {
        Value::Array(entries) => entries.iter().map(wire_value_to_string).collect(),
        Value::Null | Value::Bool(false) => Ok(vec![String::new()]),
        Value::Number(n) if n.as_f64() == Some(0.0) => Ok(vec![String::new()]),
        other => Ok(vec![wire_value_to_string(other)?]),
    }
}

fn extract_string_list(raw: &Value) -> Result<Vec<String>, ClickHouseError> {
    let Some(arr) = raw.as_array() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        out.push(wire_value_to_string(entry)?);
    }
    Ok(out)
}

// ============================================================================
// Schema-IR-Driven StatementGenerator
// ============================================================================

/// How much of a column name a refused sort quotes back (`MAX_QUOTED_LENGTH`
/// in `SortValidator.ts`).
const MAX_QUOTED_SORT_COLUMN_CHARS: usize = 60;

/// An aggregate as [`StatementGenerator::to_grouped_statement`] writes it: a value of each time
/// bucket and group of the rows a source gives.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AggregateShape<'a> {
    /// What is asked: the groups, the order and how many rows.
    pub(crate) req: &'a AggregateRequest,
    /// The length of a bucket.
    pub(crate) interval: AggregationInterval,
    /// The value, over the source's columns.
    pub(crate) value: &'a str,
    /// The `FROM` clause, filters and all, with each attribute key's value as
    /// [`push_attribute_group_values`] names it.
    pub(crate) source: &'a Statement,
    /// Whether a read of the top groups ranks them by the column itself, rather than by the
    /// values of their buckets: every aggregation of the same rows then keeps the same groups, so
    /// a count read beside an average is of the series the average shows.
    pub(crate) ranks_by_column: bool,
}

/// What an aggregate groups by beside time: its columns, then its attribute keys' values.
fn group_terms(req: &AggregateRequest) -> Vec<String> {
    let values = (0..req.group_by_attribute_keys.len()).map(|idx| format!("__attr_grp_{idx}"));
    req.group_by.iter().cloned().chain(values).collect()
}

/// Each attribute key's value of a row, out of its map `map`, as `__attr_grp_<i>`; with a sample
/// asked for, the whole map and the row's time too
/// (`MetricService.appendAttributeGroupExtractionColumns`).
pub(crate) fn push_attribute_group_values(stmt: &mut Statement, req: &AggregateRequest, map: &str) {
    if req.group_by_attribute_keys.is_empty() {
        return;
    }
    for (idx, key) in req.group_by_attribute_keys.iter().enumerate() {
        stmt.push_sql(&format!(", {map}["));
        stmt.push_text_param(key, ParamOptions::plain());
        stmt.push_sql(&format!("] AS __attr_grp_{idx}"));
    }
    if req.include_sample_attributes {
        stmt.push_sql(&format!(
            ", {map} AS __sample_attrs, {} AS __sample_time",
            req.aggregation_timestamp_column_name
        ));
    }
}

/// The attribute keys with the group's values, as the row's `attributes`; with a sample asked
/// for, over the whole map of the group's newest data point
/// (`MetricService.appendAttributeGroupMapColumn`).
fn push_attribute_group_map(stmt: &mut Statement, req: &AggregateRequest) {
    if req.group_by_attribute_keys.is_empty() {
        return;
    }
    let (opening, closing) = match req.include_sample_attributes {
        true => (
            ", mapUpdate(argMax(__sample_attrs, __sample_time), map(",
            ")) AS attributes",
        ),
        false => (", map(", ") AS attributes"),
    };
    stmt.push_sql(opening);
    for (idx, key) in req.group_by_attribute_keys.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(", ");
        }
        stmt.push_text_param(key, ParamOptions::plain());
        stmt.push_sql(&format!(", __attr_grp_{idx}"));
    }
    stmt.push_sql(closing);
}

/// The top groups of an aggregate and how many groups there are in all (`__total_groups`), in one
/// read of the table (`MetricService.buildSinglePassTopKStatement`): the groups are ranked over
/// the whole window, and counted before they are trimmed. Its order and its limit are the
/// caller's to add.
fn top_groups_statement(
    shape: AggregateShape<'_>,
    top_k: TopKConfig,
) -> Result<Statement, ClickHouseError> {
    let AggregateShape {
        req,
        interval,
        value,
        source,
        ranks_by_column,
    } = shape;
    let agg_col = req.aggregate_column_name.as_str();
    let ts_col = req.aggregation_timestamp_column_name.as_str();
    let rank_by = top_k.rank_by.as_sql();
    let terms = group_terms(req);
    let groups = terms.join(", ");
    let ties = terms
        .iter()
        .map(|term| format!("{term} ASC NULLS LAST"))
        .collect::<Vec<_>>()
        .join(", ");
    let listed = |columns: &[String]| -> String {
        columns.iter().map(|column| format!(", {column}")).collect()
    };
    let map = (!req.group_by_attribute_keys.is_empty()).then(|| "attributes".to_string());
    let answered: Vec<String> = req.group_by.iter().cloned().chain(map.clone()).collect();
    let answered = listed(&answered);

    if interval.is_total() {
        let mut stmt = Statement::from_sql(format!(
            "SELECT __agg_value AS {agg_col}, __agg_time AS {ts_col}{answered}, __total_groups FROM (SELECT {value} AS __agg_value, min({ts_col}) AS __agg_time{}",
            listed(&req.group_by)
        ));
        push_attribute_group_map(&mut stmt, req);
        let score = match ranks_by_column {
            true => {
                stmt.push_sql(&format!(", {rank_by}({agg_col}) AS __group_score"));
                "__group_score"
            }
            false => "__agg_value",
        };
        stmt.push_sql(", count() OVER () AS __total_groups");
        stmt.append(source);
        stmt.push_sql(&format!(
            " GROUP BY {groups} ORDER BY {score} DESC NULLS LAST, {ties} LIMIT "
        ));
        stmt.push_param(ChParamType::Int32, top_k.count.to_string());
        stmt.push_sql(")");
        return Ok(stmt);
    }

    let over_group = format!("OVER (PARTITION BY {groups})");
    // What a bucket adds to its group's score, and the score.
    let (ranked, score) = match (ranks_by_column, top_k.rank_by) {
        (true, TopKRankBy::Max) => (
            format!(", max({agg_col}) AS __rank_val"),
            format!("max(__rank_val) {over_group}"),
        ),
        (true, TopKRankBy::Avg) => (
            format!(
                ", ifNull(sum(toFloat64({agg_col})), 0) AS __rank_sum, count({agg_col}) AS __rank_cnt"
            ),
            format!(
                "sum(__rank_sum) {over_group} / nullIf(sum(__rank_cnt) {over_group}, 0)"
            ),
        ),
        (false, _) => (
            String::new(),
            format!("{rank_by}(__agg_value) {over_group}"),
        ),
    };
    let carried: Vec<String> = terms.iter().cloned().chain(map).collect();
    let carried = listed(&carried);
    let mut stmt = Statement::from_sql(format!(
        "SELECT __agg_value AS {agg_col}, __agg_time AS {ts_col}{answered}, __total_groups FROM (\
         SELECT __agg_value, __agg_time{answered}, __group_rank, max(__group_rank) OVER () AS __total_groups FROM (\
         SELECT __agg_value, __agg_time{answered}, dense_rank() OVER (ORDER BY __group_score DESC NULLS LAST, {ties}) AS __group_rank FROM (\
         SELECT __agg_value, __agg_time{carried}, {score} AS __group_score FROM (\
         SELECT {value} AS __agg_value, "
    ));
    stmt.append(&build_bucket_timestamp_select_statement(
        interval,
        ts_col,
        "__agg_time",
        req.timezone.as_deref(),
    )?);
    stmt.push_sql(&listed(&terms));
    push_attribute_group_map(&mut stmt, req);
    stmt.push_sql(&ranked);
    stmt.append(source);
    stmt.push_sql(&format!(
        " GROUP BY __agg_time, {groups})))) WHERE __group_rank <= "
    ));
    stmt.push_param(ChParamType::Int32, top_k.count.to_string());
    Ok(stmt)
}

/// A moment to the whole second, as `createdAt` keeps when a row arrived (`floorToSecond`).
fn floor_to_second(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(at.timestamp(), 0).unwrap_or(at)
}

/// Complete Schema-IR-driven ClickHouse query compiler for all 35 ClickHouse tables.
#[derive(Debug, Clone)]
pub struct StatementGenerator<'a> {
    table: &'a ChTableDescriptor,
    database: String,
    cluster_name: Option<String>,
}

impl<'a> StatementGenerator<'a> {
    /// Creates a `StatementGenerator` targeting `table` in `database`.
    pub fn new(table: &'a ChTableDescriptor, database: impl Into<String>) -> Self {
        Self {
            table,
            database: database.into(),
            cluster_name: None,
        }
    }

    /// Configures an optional ClickHouse cluster name for `ON CLUSTER '<name>'`
    /// mutations and deletes.
    pub fn with_cluster(mut self, cluster_name: impl Into<String>) -> Self {
        let name = cluster_name.into();
        if !name.trim().is_empty() {
            self.cluster_name = Some(name);
        }
        self
    }

    /// Returns the underlying Schema-IR table descriptor.
    pub const fn table(&self) -> &'a ChTableDescriptor {
        self.table
    }

    /// Returns the database name.
    pub fn database(&self) -> &str {
        &self.database
    }

    /// Returns the local storage table name (`<tableName>Local`).
    pub fn local_table_name(&self) -> String {
        format!("{}Local", self.table.table_name)
    }

    fn on_cluster_clause(&self) -> String {
        match &self.cluster_name {
            Some(c) => format!(" ON CLUSTER '{}'", c.replace('\'', "")),
            None => String::new(),
        }
    }

    /// Automatic read filter applied to every read:
    /// - `AND retentionDate >= now()` for tables with a `retentionDate` column.
    /// - `AND (isNotNull(value) OR isNotNull(count))` for `MetricItemV3`.
    pub fn read_filter_sql(&self, table_alias: Option<&str>) -> String {
        let mut sql = String::new();
        if self.table.find_column("retentionDate").is_some() {
            match table_alias {
                Some(alias) => sql.push_str(&format!(" AND {alias}.retentionDate >= now()")),
                None => sql.push_str(" AND retentionDate >= now()"),
            }
        }
        if self.table.table_name == "MetricItemV3" {
            match table_alias {
                Some(alias) => sql.push_str(&format!(
                    " AND (isNotNull({alias}.value) OR isNotNull({alias}.count))"
                )),
                None => sql.push_str(" AND (isNotNull(value) OR isNotNull(count))"),
            }
        }
        sql
    }

    /// Compiles a wire query map into an `AND ...` SQL fragment to append after `WHERE TRUE`.
    pub fn to_where_statement(
        &self,
        query: &Map<String, Value>,
        table_alias: Option<&str>,
    ) -> Result<Statement, ClickHouseError> {
        self.to_where_statement_inner(query, table_alias, 0)
    }

    /// Compiles a list of query maps joined with `OR` (`AND ((branch_0) OR (branch_1) ...)`),
    /// or `AND 0` when `branches` is empty.
    pub fn to_where_or_branches(
        &self,
        branches: &[Map<String, Value>],
        table_alias: Option<&str>,
    ) -> Result<Statement, ClickHouseError> {
        let mut stmt = Statement::new();
        let values: Vec<Value> = branches.iter().cloned().map(Value::Object).collect();
        self.append_or_groups(&mut stmt, &Value::Array(values), table_alias, 0)?;
        Ok(stmt)
    }

    fn to_where_statement_inner(
        &self,
        query: &Map<String, Value>,
        table_alias: Option<&str>,
        depth: usize,
    ) -> Result<Statement, ClickHouseError> {
        let mut stmt = Statement::new();
        for (key, value) in query {
            // A null filter is no filter. Node binds null as `\N`, which
            // ClickHouse reads as '' for a text column (so it matches the blank
            // rows) and refuses for a number or a date column.
            if value.is_null() {
                continue;
            }
            if holds_postgres_query_operator(value, 0) {
                return Err(ClickHouseError::BadQuery(format!(
                    "The filter on {key} uses a Postgres (TypeORM) query operator, which ClickHouse cannot read. Use ClickHouse's: Includes, InBetween and the others in Types/BaseDatabase, or Server/Types/AnalyticsDatabase/QueryHelper."
                )));
            }

            // 1. MultiSearch synthetic operator
            if let Some(search) = multi_search(value) {
                self.append_multi_search(&mut stmt, search, table_alias)?;
                continue;
            }

            // 2. Synthetic scope & OR group keys
            match key.as_str() {
                QUERY_OR_GROUPS_KEY => {
                    self.append_or_groups(&mut stmt, value, table_alias, depth)?;
                    continue;
                }
                "entityScope" => {
                    self.append_entity_scope(&mut stmt, value, table_alias)?;
                    continue;
                }
                "resourceEntityScopes" => {
                    self.append_resource_entity_scopes(&mut stmt, value, table_alias)?;
                    continue;
                }
                "exceptionScope" => {
                    self.append_exception_scope(&mut stmt, query, value, table_alias)?;
                    continue;
                }
                "securityEventScope" => {
                    self.append_security_event_scope(&mut stmt, value, table_alias)?;
                    continue;
                }
                "securityEventArrival" => {
                    self.append_security_event_arrival(&mut stmt, value, table_alias)?;
                    continue;
                }
                _ => {}
            }

            // 3. Real table column lookup
            let Some(col) = self.table.find_column(key) else {
                return Err(ClickHouseError::BadQuery(format!("Unknown column: {key}")));
            };

            self.append_column_predicate(&mut stmt, col, value, table_alias)?;
        }
        Ok(stmt)
    }

    fn append_or_groups(
        &self,
        stmt: &mut Statement,
        value: &Value,
        table_alias: Option<&str>,
        depth: usize,
    ) -> Result<(), ClickHouseError> {
        if depth >= MAX_OR_GROUP_DEPTH {
            return Err(ClickHouseError::BadQuery(
                "OR filter nesting exceeds maximum depth".to_string(),
            ));
        }
        let Some(branches) = value.as_array() else {
            return Err(ClickHouseError::BadQuery(format!(
                "{QUERY_OR_GROUPS_KEY} filter must be an array of query objects"
            )));
        };
        if branches.is_empty() {
            stmt.push_sql(" AND 0");
            return Ok(());
        }
        stmt.push_sql(" AND (");
        for (idx, branch_val) in branches.iter().enumerate() {
            let Some(branch_map) = branch_val.as_object() else {
                return Err(ClickHouseError::BadQuery(format!(
                    "{QUERY_OR_GROUPS_KEY} filter branch must be a query object"
                )));
            };
            if idx > 0 {
                stmt.push_sql(" OR ");
            }
            let mut branch_stmt =
                self.to_where_statement_inner(branch_map, table_alias, depth + 1)?;
            if let Some(stripped) = branch_stmt.sql.strip_prefix(" AND ") {
                branch_stmt.sql = stripped.to_string();
            }
            if branch_stmt.is_empty() {
                stmt.push_sql("(TRUE)");
            } else {
                stmt.push_sql("(");
                stmt.append(&branch_stmt);
                stmt.push_sql(")");
            }
        }
        stmt.push_sql(")");
        Ok(())
    }

    fn append_column_predicate(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        // Array of query operators AND-ed onto one column
        if let Some(arr) = value.as_array() {
            if !arr.is_empty() && arr.iter().all(is_query_operator) {
                for op in arr {
                    // A MultiSearch searches the fields it names, whichever
                    // column holds it: Node compiles each element as a filter
                    // of its own (`toWhereStatement({ [key]: operator })`).
                    match multi_search(op) {
                        Some(search) => self.append_multi_search(stmt, search, table_alias)?,
                        None => self.append_column_predicate(stmt, col, op, table_alias)?,
                    }
                }
                return Ok(());
            }
        }

        // Map(String, String) filtering
        if is_map_column(col) {
            if is_query_operator(value) {
                let op_name = value
                    .as_object()
                    .and_then(|o| o.get("_type"))
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown");
                return Err(ClickHouseError::BadQuery(format!(
                    "Unsupported query operator {op_name} on column: {}",
                    col.key
                )));
            }
            if let Some(map_obj) = value.as_object() {
                return self.append_map_column_filter(stmt, col, map_obj, table_alias);
            }
            return Err(ClickHouseError::BadQuery(format!(
                "Map column {} requires an object filter",
                col.key
            )));
        }

        // JSON / JSON Array flattening
        if is_json_column(col) {
            if is_query_operator(value) {
                let op_name = value
                    .as_object()
                    .and_then(|o| o.get("_type"))
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown");
                return Err(ClickHouseError::BadQuery(format!(
                    "Unsupported query operator {op_name} on column: {}",
                    col.key
                )));
            }
            if let Some(json_obj) = value.as_object() {
                let flat = flatten_object(json_obj);
                for (flat_key, flat_val) in flat {
                    match flat_val {
                        Value::String(s) if !s.is_empty() => {
                            stmt.push_sql(" AND JSONExtractString(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql(", ");
                            stmt.push_text_param(&flat_key, ParamOptions::plain());
                            stmt.push_sql(") = ");
                            stmt.push_text_param(&s, ParamOptions::plain());
                        }
                        Value::Number(n) => {
                            if let Some(i) = n.as_i64() {
                                if i != 0 {
                                    stmt.push_sql(" AND JSONExtractInt(");
                                    stmt.push_column_ref(col.key, table_alias);
                                    stmt.push_sql(", ");
                                    stmt.push_text_param(&flat_key, ParamOptions::plain());
                                    stmt.push_sql(") = ");
                                    stmt.push_param(ChParamType::Int32, i.to_string());
                                }
                            }
                        }
                        Value::Bool(b) if b => {
                            stmt.push_sql(" AND JSONExtractBool(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql(", ");
                            stmt.push_text_param(&flat_key, ParamOptions::plain());
                            stmt.push_sql(") = ");
                            stmt.push_param(ChParamType::Bool, "true");
                        }
                        _ => {}
                    }
                }
                return Ok(());
            }
        }

        // Tagged QueryOperator dispatch
        if let (Some(kind), Some(obj)) = (query_operator_kind(value), value.as_object()) {
            return self.append_operator_on_column(stmt, col, kind, obj, table_alias);
        }

        // Bare scalar / ObjectID / DateTime equality
        stmt.push_sql(" AND ");
        self.append_equals_value(stmt, col, value, table_alias)
    }

    fn append_operator_on_column(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        kind: QueryOperatorKind,
        obj: &Map<String, Value>,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        use QueryOperatorKind as K;
        let op_type = obj.get("_type").and_then(Value::as_str).unwrap_or_default();
        let raw_val = obj.get("value").unwrap_or(&Value::Null);
        let is_arr = is_array_text_column(col);
        let is_txt = is_text_column(col);

        match kind {
            K::OnWatchlist | K::NotOnWatchlist => Err(ClickHouseError::BadQuery(
                "A watchlist is matched only in a search of security events.".to_string(),
            )),
            K::BoundWatchlist => {
                let mut expr = Statement::new();
                expr.push_column_ref(col.key, table_alias);
                stmt.push_sql(" AND ");
                self.append_bound_watchlist(stmt, &expr, obj, is_arr)
            }
            K::EqualTo => {
                if !is_arr && raw_val.is_null() {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NULL");
                } else if is_arr {
                    let s = wire_value_to_string(raw_val)?;
                    stmt.push_sql(" AND has(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_param(
                        &s,
                        if is_kept_out_of_plan(&s) {
                            ParamOptions::read_by_index()
                        } else {
                            ParamOptions::plain()
                        },
                    );
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(" AND ");
                    self.append_equals_value(stmt, col, raw_val, table_alias)?;
                }
                Ok(())
            }
            K::EqualToOrNull => {
                if is_arr {
                    return Err(ClickHouseError::BadQuery(format!(
                        "Unsupported query operator EqualToOrNull on column: {}",
                        col.key
                    )));
                }
                stmt.push_sql(" AND (");
                self.append_equals_value(stmt, col, raw_val, table_alias)?;
                stmt.push_sql(" OR ");
                stmt.push_column_ref(col.key, table_alias);
                if is_txt {
                    stmt.push_sql(" IS NULL OR ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" = '')");
                } else {
                    stmt.push_sql(" IS NULL)");
                }
                Ok(())
            }
            K::NotEqual => {
                if !is_arr && raw_val.is_null() {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NOT NULL");
                } else if is_arr {
                    let s = wire_value_to_string(raw_val)?;
                    stmt.push_sql(" AND NOT has(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_param(
                        &s,
                        if is_kept_out_of_plan(&s) {
                            ParamOptions::keep_out_of_plan()
                        } else {
                            ParamOptions::plain()
                        },
                    );
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" != ");
                    self.push_typed_value(stmt, col, raw_val, true)?;
                }
                Ok(())
            }
            K::NotEqualOrNull => {
                if is_arr {
                    let s = wire_value_to_string(raw_val)?;
                    stmt.push_sql(" AND NOT has(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_param(
                        &s,
                        if is_kept_out_of_plan(&s) {
                            ParamOptions::keep_out_of_plan()
                        } else {
                            ParamOptions::plain()
                        },
                    );
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(" AND (");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" != ");
                    self.push_typed_value(stmt, col, raw_val, true)?;
                    stmt.push_sql(" OR ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NULL)");
                }
                Ok(())
            }
            K::GreaterThan | K::GreaterThanOrEqual | K::LessThan | K::LessThanOrEqual => {
                let sym = match op_type {
                    "GreaterThan" => ">",
                    "GreaterThanOrEqual" => ">=",
                    "LessThan" => "<",
                    _ => "<=",
                };
                stmt.push_sql(" AND ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(&format!(" {sym} "));
                self.push_typed_value(stmt, col, raw_val, false)
            }
            K::GreaterThanOrNull | K::LessThanOrNull => {
                let sym = if op_type == "GreaterThanOrNull" {
                    ">="
                } else {
                    "<="
                };
                stmt.push_sql(" AND (");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(&format!(" {sym} "));
                self.push_typed_value(stmt, col, raw_val, false)?;
                stmt.push_sql(" OR ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" IS NULL)");
                Ok(())
            }
            // A range missing an end is refused here; Node sends it with
            // the end's parameter unset, which ClickHouse refuses
            // (UNKNOWN_QUERY_PARAMETER).
            K::InBetween => {
                let start_v = obj.get("startValue").ok_or_else(|| {
                    ClickHouseError::BadQuery(format!(
                        "InBetween on {} missing startValue",
                        col.key
                    ))
                })?;
                let end_v = obj.get("endValue").ok_or_else(|| {
                    ClickHouseError::BadQuery(format!("InBetween on {} missing endValue", col.key))
                })?;
                let includes_end = obj
                    .get("includesEnd")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let end_op = if includes_end { "<=" } else { "<" };

                stmt.push_sql(" AND ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" >= ");
                self.push_typed_value(stmt, col, start_v, false)?;
                stmt.push_sql(" AND ");
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(&format!(" {end_op} "));
                self.push_typed_value(stmt, col, end_v, false)
            }
            // A value that is not a list is no list, so no filter, here and
            // in the IncludesNone forms below (as AttributeFilterStatement's
            // membershipValues reads one). Node's `Includes.fromJSON` iterates
            // it instead: a text becomes the list of its characters, and a
            // number fails to deserialize.
            K::Includes => {
                let Some(arr) = raw_val.as_array() else {
                    return Ok(());
                };
                if arr.is_empty() {
                    return Ok(());
                }
                if is_arr {
                    let strs = extract_string_list(raw_val)?;
                    let opts = if any_kept_out_of_plan(&strs) {
                        ParamOptions::read_by_index()
                    } else {
                        ParamOptions::plain()
                    };
                    stmt.push_sql(" AND hasAny(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_array_param(&strs, opts);
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IN ");
                    self.push_includes_list(stmt, col, arr)?;
                }
                Ok(())
            }
            K::IncludesAll => {
                if !is_arr {
                    return Err(ClickHouseError::BadQuery(format!(
                        "Unsupported query operator IncludesAll on column: {}",
                        col.key
                    )));
                }
                let strs = extract_string_list(raw_val)?;
                if !strs.is_empty() {
                    stmt.push_sql(" AND hasAll(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_array_param(&strs, ParamOptions::plain());
                    stmt.push_sql(")");
                }
                Ok(())
            }
            K::IncludesNone => {
                let Some(arr) = raw_val.as_array() else {
                    return Ok(());
                };
                if arr.is_empty() {
                    return Ok(());
                }
                if is_arr {
                    let strs = extract_string_list(raw_val)?;
                    let opts = if any_kept_out_of_plan(&strs) {
                        ParamOptions::keep_out_of_plan()
                    } else {
                        ParamOptions::plain()
                    };
                    stmt.push_sql(" AND NOT hasAny(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_array_param(&strs, opts);
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" NOT IN ");
                    self.push_includes_list(stmt, col, arr)?;
                }
                Ok(())
            }
            K::IncludesNoneOrNull => {
                let Some(arr) = raw_val.as_array() else {
                    return Ok(());
                };
                if arr.is_empty() {
                    return Ok(());
                }
                if is_arr {
                    let strs = extract_string_list(raw_val)?;
                    let opts = if any_kept_out_of_plan(&strs) {
                        ParamOptions::keep_out_of_plan()
                    } else {
                        ParamOptions::plain()
                    };
                    stmt.push_sql(" AND NOT hasAny(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(", ");
                    stmt.push_text_array_param(&strs, opts);
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(" AND (");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" NOT IN ");
                    self.push_includes_list(stmt, col, arr)?;
                    stmt.push_sql(" OR ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NULL)");
                }
                Ok(())
            }
            K::IsNull => {
                if is_arr {
                    stmt.push_sql(" AND empty(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(")");
                } else if is_txt {
                    stmt.push_sql(" AND (");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NULL OR ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" = '')");
                } else {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NULL");
                }
                Ok(())
            }
            K::NotNull => {
                if is_arr {
                    stmt.push_sql(" AND notEmpty(");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(")");
                } else if is_txt {
                    stmt.push_sql(" AND (");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NOT NULL AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" != '')");
                } else {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NOT NULL");
                }
                Ok(())
            }
            K::Search | K::StartsWith | K::EndsWith | K::NotContains => {
                let raw_text = wire_value_to_string(raw_val)?;
                let escaped = escape_ilike_pattern(&raw_text);
                let pattern = match op_type {
                    "StartsWith" => format!("{escaped}%"),
                    "EndsWith" => format!("%{escaped}"),
                    _ => format!("%{escaped}%"),
                };
                let opts = if is_kept_out_of_plan(&raw_text) {
                    ParamOptions::keep_out_of_plan()
                } else {
                    ParamOptions::plain()
                };
                if is_arr {
                    if op_type == "NotContains" {
                        stmt.push_sql(" AND NOT arrayExists(x -> x ILIKE ");
                    } else {
                        stmt.push_sql(" AND arrayExists(x -> x ILIKE ");
                    }
                    stmt.push_text_param(&pattern, opts);
                    stmt.push_sql(", ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(")");
                } else if op_type == "NotContains" {
                    stmt.push_sql(" AND (NOT (");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" ILIKE ");
                    stmt.push_text_param(&pattern, opts);
                    stmt.push_sql(") OR ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" IS NULL)");
                } else {
                    stmt.push_sql(" AND ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(" ILIKE ");
                    stmt.push_text_param(&pattern, opts);
                }
                Ok(())
            }
            K::Wildcard | K::NotWildcard => {
                let globs = extract_glob_texts(raw_val)?;
                if globs.is_empty() {
                    return Ok(());
                }
                if globs.len() > MAX_WILDCARD_PATTERNS {
                    return Err(ClickHouseError::BadQuery(format!(
                        "A wildcard filter cannot carry more than {MAX_WILDCARD_PATTERNS} patterns"
                    )));
                }
                let negated = op_type == "NotWildcard";
                let keep = any_kept_out_of_plan(&globs);
                let patterns: Vec<String> = globs.iter().map(|g| glob_to_like_pattern(g)).collect();

                if is_arr {
                    stmt.push_sql(if negated {
                        " AND NOT arrayExists(x -> ("
                    } else {
                        " AND arrayExists(x -> ("
                    });
                    for (idx, pat) in patterns.iter().enumerate() {
                        if idx > 0 {
                            stmt.push_sql(" OR ");
                        }
                        stmt.push_sql("x ILIKE ");
                        let opts = if keep || is_kept_out_of_plan(pat) {
                            ParamOptions::keep_out_of_plan()
                        } else {
                            ParamOptions::plain()
                        };
                        stmt.push_text_param(pat, opts);
                    }
                    stmt.push_sql("), ");
                    stmt.push_column_ref(col.key, table_alias);
                    stmt.push_sql(")");
                } else {
                    stmt.push_sql(if negated { " AND (NOT (" } else { " AND (" });
                    for (idx, pat) in patterns.iter().enumerate() {
                        if idx > 0 {
                            stmt.push_sql(" OR ");
                        }
                        stmt.push_column_ref(col.key, table_alias);
                        stmt.push_sql(" ILIKE ");
                        let opts = if keep || is_kept_out_of_plan(pat) {
                            ParamOptions::keep_out_of_plan()
                        } else {
                            ParamOptions::plain()
                        };
                        stmt.push_text_param(pat, opts);
                    }
                    if negated {
                        stmt.push_sql(") OR ");
                        stmt.push_column_ref(col.key, table_alias);
                        stmt.push_sql(" IS NULL)");
                    } else {
                        stmt.push_sql(")");
                    }
                }
                Ok(())
            }
        }
    }

    fn append_map_column_filter(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        map_obj: &Map<String, Value>,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        // Node also prunes KubernetesCostAllocationV1.labels on labelKeys
        // (its mapKeysColumn); that prefilter only skips granules, so leaving
        // it out reads more and answers the same.
        let has_attribute_keys =
            col.key == "attributes" && self.table.find_column("attributeKeys").is_some();

        for (map_key, map_entry) in map_obj {
            if map_entry.is_null() {
                continue;
            }
            self.append_single_map_entry(
                stmt,
                col,
                map_key,
                map_entry,
                has_attribute_keys,
                table_alias,
            )?;
        }
        Ok(())
    }

    fn append_single_map_entry(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        map_key: &str,
        map_entry: &Value,
        has_attribute_keys: bool,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        // Array of operators AND-ed onto one attribute key
        if let Some(arr) = map_entry.as_array() {
            if !arr.is_empty() && arr.iter().all(is_query_operator) {
                for op in arr {
                    self.append_single_map_entry(
                        stmt,
                        col,
                        map_key,
                        op,
                        has_attribute_keys,
                        table_alias,
                    )?;
                }
                return Ok(());
            }
        }

        let append_key_prefilter = |s: &mut Statement, skip: bool| {
            if !skip && has_attribute_keys {
                s.push_sql(" AND (empty(");
                s.push_column_ref("attributeKeys", table_alias);
                s.push_sql(") OR hasAny(");
                s.push_column_ref("attributeKeys", table_alias);
                s.push_sql(", ");
                s.push_text_array_param(&[map_key.to_string()], ParamOptions::plain());
                s.push_sql("))");
            }
        };

        let append_subscript = |s: &mut Statement| {
            s.push_column_ref(col.key, table_alias);
            s.push_sql("[");
            s.push_text_param(map_key, ParamOptions::plain());
            s.push_sql("]");
        };

        if let Some(obj) = map_entry.as_object() {
            if let Some(op_type) = obj.get("_type").and_then(Value::as_str) {
                if is_query_operator(map_entry) {
                    let raw_val = obj.get("value").unwrap_or(&Value::Null);
                    match op_type {
                        "OnWatchlist" | "NotOnWatchlist" => {
                            return Err(ClickHouseError::BadQuery(
                                "A watchlist is matched only in a search of security events."
                                    .to_string(),
                            ));
                        }
                        BOUND_WATCHLIST_OP_TYPE => {
                            let mut expr = Statement::new();
                            append_subscript(&mut expr);
                            let negated =
                                obj.get("negated").and_then(Value::as_bool).unwrap_or(false);
                            if !negated {
                                append_key_prefilter(stmt, false);
                            }
                            stmt.push_sql(" AND ");
                            return self.append_bound_watchlist(stmt, &expr, obj, false);
                        }
                        "IsNull" => {
                            stmt.push_sql(" AND ((NOT mapContains(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql(", ");
                            stmt.push_text_param(map_key, ParamOptions::plain());
                            stmt.push_sql(")) OR ");
                            append_subscript(stmt);
                            stmt.push_sql(" = '')");
                            return Ok(());
                        }
                        "NotNull" => {
                            append_key_prefilter(stmt, false);
                            stmt.push_sql(" AND mapContains(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql(", ");
                            stmt.push_text_param(map_key, ParamOptions::plain());
                            stmt.push_sql(") AND ");
                            append_subscript(stmt);
                            stmt.push_sql(" != ''");
                            return Ok(());
                        }
                        "Search" | "StartsWith" | "EndsWith" | "NotContains" => {
                            let raw_text = wire_value_to_string(raw_val)?;
                            let escaped = escape_ilike_pattern(&raw_text);
                            let pattern = match op_type {
                                "StartsWith" => format!("{escaped}%"),
                                "EndsWith" => format!("%{escaped}"),
                                _ => format!("%{escaped}%"),
                            };
                            let opts = if is_kept_out_of_plan(&raw_text) {
                                ParamOptions::keep_out_of_plan()
                            } else {
                                ParamOptions::plain()
                            };
                            stmt.push_sql(if op_type == "NotContains" {
                                " AND NOT arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8("
                            } else {
                                " AND arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8("
                            });
                            stmt.push_text_param(map_key, ParamOptions::plain());
                            stmt.push_sql(") AND v ILIKE ");
                            stmt.push_text_param(&pattern, opts);
                            stmt.push_sql(", mapKeys(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql("), mapValues(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql("))");
                            return Ok(());
                        }
                        "Wildcard" | "NotWildcard" => {
                            let globs = extract_glob_texts(raw_val)?;
                            if globs.is_empty() {
                                return Ok(());
                            }
                            if globs.len() > MAX_WILDCARD_PATTERNS {
                                return Err(ClickHouseError::BadQuery(format!(
                                    "A wildcard filter cannot carry more than {MAX_WILDCARD_PATTERNS} patterns"
                                )));
                            }
                            let keep = any_kept_out_of_plan(&globs);
                            let patterns: Vec<String> =
                                globs.iter().map(|g| glob_to_like_pattern(g)).collect();
                            stmt.push_sql(if op_type == "NotWildcard" {
                                " AND NOT arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8("
                            } else {
                                " AND arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8("
                            });
                            stmt.push_text_param(map_key, ParamOptions::plain());
                            stmt.push_sql(") AND (");
                            for (idx, pat) in patterns.iter().enumerate() {
                                if idx > 0 {
                                    stmt.push_sql(" OR ");
                                }
                                stmt.push_sql("v ILIKE ");
                                let opts = if keep || is_kept_out_of_plan(pat) {
                                    ParamOptions::keep_out_of_plan()
                                } else {
                                    ParamOptions::plain()
                                };
                                stmt.push_text_param(pat, opts);
                            }
                            stmt.push_sql("), mapKeys(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql("), mapValues(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql("))");
                            return Ok(());
                        }
                        "EqualTo" => {
                            let eq_val = wire_value_to_string(raw_val)?;
                            append_key_prefilter(stmt, eq_val.is_empty());
                            stmt.push_sql(" AND ");
                            append_subscript(stmt);
                            if is_kept_out_of_plan(&eq_val) {
                                stmt.push_sql(" IN ");
                                stmt.push_hex_set_param(&[eq_val]);
                            } else {
                                stmt.push_sql(" = ");
                                stmt.push_text_param(&eq_val, ParamOptions::plain());
                            }
                            return Ok(());
                        }
                        "NotEqual" => {
                            let ne_val = wire_value_to_string(raw_val)?;
                            stmt.push_sql(" AND ");
                            append_subscript(stmt);
                            stmt.push_sql(" != ");
                            stmt.push_text_param(
                                &ne_val,
                                if is_kept_out_of_plan(&ne_val) {
                                    ParamOptions::keep_out_of_plan()
                                } else {
                                    ParamOptions::plain()
                                },
                            );
                            return Ok(());
                        }
                        // A threshold that is no number is refused, as
                        // AttributeFilterStatement's `numeric` refuses one.
                        // Node's map branch reads it with Number(): a blank is
                        // 0, and other text NaN, which matches no row.
                        "GreaterThan" | "GreaterThanOrEqual" | "LessThan" | "LessThanOrEqual" => {
                            let sym = match op_type {
                                "GreaterThan" => ">",
                                "GreaterThanOrEqual" => ">=",
                                "LessThan" => "<",
                                _ => "<=",
                            };
                            let num = wire_value_to_f64(raw_val, map_key)?;
                            append_key_prefilter(stmt, false);
                            stmt.push_sql(" AND toFloat64OrNull(");
                            append_subscript(stmt);
                            stmt.push_sql(&format!(") {sym} "));
                            stmt.push_param(ChParamType::Double, num.to_string());
                            return Ok(());
                        }
                        // InBetween and the OrNull forms are read as their
                        // names say. Node has no branch for them on a map key:
                        // it compares the key's value with the operator's text
                        // (QueryOperator.toString), so NotEqualOrNull "x"
                        // matches the rows that equal "x", and a range matches
                        // none.
                        "InBetween" => {
                            let start_v = obj.get("startValue").unwrap_or(&Value::Null);
                            let end_v = obj.get("endValue").unwrap_or(&Value::Null);
                            let includes_end = obj
                                .get("includesEnd")
                                .and_then(Value::as_bool)
                                .unwrap_or(true);
                            let end_op = if includes_end { "<=" } else { "<" };
                            let start_num = wire_value_to_f64(start_v, map_key)?;
                            let end_num = wire_value_to_f64(end_v, map_key)?;
                            append_key_prefilter(stmt, false);
                            stmt.push_sql(" AND toFloat64OrNull(");
                            append_subscript(stmt);
                            stmt.push_sql(") >= ");
                            stmt.push_param(ChParamType::Double, start_num.to_string());
                            stmt.push_sql(" AND toFloat64OrNull(");
                            append_subscript(stmt);
                            stmt.push_sql(&format!(") {end_op} "));
                            stmt.push_param(ChParamType::Double, end_num.to_string());
                            return Ok(());
                        }
                        "EqualToOrNull" => {
                            let eq_val = wire_value_to_string(raw_val)?;
                            stmt.push_sql(" AND (NOT mapContains(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql(", ");
                            stmt.push_text_param(map_key, ParamOptions::plain());
                            stmt.push_sql(") OR ");
                            append_subscript(stmt);
                            stmt.push_sql(" = ");
                            stmt.push_text_param(&eq_val, ParamOptions::plain());
                            stmt.push_sql(")");
                            return Ok(());
                        }
                        "NotEqualOrNull" => {
                            let ne_val = wire_value_to_string(raw_val)?;
                            stmt.push_sql(" AND (NOT mapContains(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql(", ");
                            stmt.push_text_param(map_key, ParamOptions::plain());
                            stmt.push_sql(") OR ");
                            append_subscript(stmt);
                            stmt.push_sql(" != ");
                            stmt.push_text_param(&ne_val, ParamOptions::plain());
                            stmt.push_sql(")");
                            return Ok(());
                        }
                        "IncludesNone" => {
                            // "is none of": a row without the attribute reads
                            // '' and passes, as in Node.
                            let vals = extract_string_list(raw_val)?;
                            if vals.is_empty() {
                                return Ok(());
                            }
                            stmt.push_sql(" AND ");
                            append_subscript(stmt);
                            stmt.push_sql(" NOT IN ");
                            stmt.push_text_in_list(&vals, false);
                            return Ok(());
                        }
                        "IncludesNoneOrNull" => {
                            let vals = extract_string_list(raw_val)?;
                            if vals.is_empty() {
                                return Ok(());
                            }
                            stmt.push_sql(" AND (NOT mapContains(");
                            stmt.push_column_ref(col.key, table_alias);
                            stmt.push_sql(", ");
                            stmt.push_text_param(map_key, ParamOptions::plain());
                            stmt.push_sql(") OR ");
                            append_subscript(stmt);
                            stmt.push_sql(" NOT IN ");
                            stmt.push_text_in_list(&vals, false);
                            stmt.push_sql(")");
                            return Ok(());
                        }
                        "Includes" => {
                            let vals = extract_string_list(raw_val)?;
                            if vals.is_empty() {
                                return Ok(());
                            }
                            append_key_prefilter(stmt, vals.iter().any(String::is_empty));
                            stmt.push_sql(" AND ");
                            append_subscript(stmt);
                            stmt.push_sql(" IN ");
                            stmt.push_text_in_list(&vals, any_kept_out_of_plan(&vals));
                            return Ok(());
                        }
                        // Any other operator is refused. Node compares the
                        // key's value with its text, '[object Object]' for a
                        // list, so it quietly matches nothing.
                        other => {
                            return Err(ClickHouseError::BadQuery(format!(
                                "Unsupported query operator {other} on map key: {map_key}"
                            )));
                        }
                    }
                }
            }
        }

        // Bare map value equality
        let eq_val = wire_value_to_string(map_entry)?;
        append_key_prefilter(stmt, eq_val.is_empty());
        stmt.push_sql(" AND ");
        append_subscript(stmt);
        if is_kept_out_of_plan(&eq_val) {
            stmt.push_sql(" IN ");
            stmt.push_hex_set_param(&[eq_val]);
        } else {
            stmt.push_sql(" = ");
            stmt.push_text_param(&eq_val, ParamOptions::plain());
        }
        Ok(())
    }

    /// Compiles a server-bound watchlist operator (`__BoundWatchlist`) into
    /// parameterized ClickHouse SQL matching Node's `SecurityWatchlistMatch.ts`:
    /// exact values (hex-kept-out-of-plan set chunks), wildcard patterns (`LIKE`),
    /// IP CIDR ranges (`isIPAddressInRange`), threat intel feeds (`GLOBAL IN`),
    /// array column wrapping (`arrayExists`), and negation (`NOT (...)`).
    fn append_bound_watchlist(
        &self,
        stmt: &mut Statement,
        expr: &Statement,
        obj: &Map<String, Value>,
        is_array: bool,
    ) -> Result<(), ClickHouseError> {
        let negated = obj.get("negated").and_then(Value::as_bool).unwrap_or(false);
        let exact_values: Vec<String> = obj
            .get("exactValues")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let patterns: Vec<String> = obj
            .get("patterns")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let ranges: Vec<String> = obj
            .get("ranges")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let threat_feed = obj.get("threatIntelFeed").and_then(Value::as_object);

        let build_text_match = |target: &Statement| -> Statement {
            let mut parts: Vec<Statement> = Vec::new();

            // Exact values chunked so no hex parameter exceeds 100 KiB.
            if !exact_values.is_empty() {
                let mut current: Vec<String> = Vec::new();
                let mut current_bytes = 0usize;
                let flush = |chunk: &mut Vec<String>, parts: &mut Vec<Statement>| {
                    if chunk.is_empty() {
                        return;
                    }
                    let mut p = Statement::from_sql("lowerUTF8(");
                    p.append(target);
                    p.push_sql(") IN ");
                    p.push_hex_set_param(chunk);
                    parts.push(p);
                    chunk.clear();
                };
                for val in &exact_values {
                    let est = val.len() * 2 + 12;
                    if !current.is_empty() && current_bytes + est > MAX_WATCHLIST_CHUNK_BYTES {
                        flush(&mut current, &mut parts);
                        current_bytes = 0;
                    }
                    current.push(val.clone());
                    current_bytes += est;
                }
                flush(&mut current, &mut parts);
            }

            // Wildcard patterns: `lowerUTF8(expr) LIKE <hex-wrapped LIKE pattern>`.
            for pat in &patterns {
                let like_pat = glob_to_like_pattern(pat);
                let mut p = Statement::from_sql("lowerUTF8(");
                p.append(target);
                p.push_sql(") LIKE ");
                p.push_text_param(&like_pat, ParamOptions::keep_out_of_plan());
                parts.push(p);
            }

            // IP CIDR ranges: `(isIPv4String(e) OR isIPv6String(e)) AND (isIPAddressInRange(e, cidr) OR ...)`.
            if !ranges.is_empty() {
                let mut p = Statement::from_sql("((isIPv4String(");
                p.append(target);
                p.push_sql(") OR isIPv6String(");
                p.append(target);
                p.push_sql(")) AND (");
                for (idx, cidr) in ranges.iter().enumerate() {
                    if idx > 0 {
                        p.push_sql(" OR ");
                    }
                    p.push_sql("isIPAddressInRange(");
                    p.append(target);
                    p.push_sql(", ");
                    p.push_text_param(cidr, ParamOptions::keep_out_of_plan());
                    p.push_sql(")");
                }
                p.push_sql("))");
                parts.push(p);
            }

            // Threat intel feed: `lowerUTF8(expr) GLOBAL IN (SELECT lowerUTF8(indicatorValue) ...)`.
            if let Some(feed) = threat_feed {
                if let (Some(pid), Some(fid)) = (
                    feed.get("projectId").and_then(Value::as_str),
                    feed.get("feedId").and_then(Value::as_str),
                ) {
                    let mut p = Statement::from_sql("lowerUTF8(");
                    p.append(target);
                    p.push_sql(") GLOBAL IN (SELECT lowerUTF8(indicatorValue) FROM ");
                    p.push_identifier(&self.database);
                    p.push_sql(".ThreatIntelIndicatorItemV1 FINAL WHERE projectId = ");
                    p.push_param(ChParamType::String, pid.to_string());
                    p.push_sql(" AND feedId = ");
                    p.push_param(ChParamType::String, fid.to_string());
                    p.push_sql(" AND revoked = 0 AND validUntil >= now()");
                    if let Some(types) = feed.get("indicatorTypes").and_then(Value::as_array) {
                        let type_strs: Vec<String> = types
                            .iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect();
                        if !type_strs.is_empty() {
                            p.push_sql(" AND indicatorType IN ");
                            p.push_text_array_param(&type_strs, ParamOptions::plain());
                        }
                    }
                    p.push_sql(")");
                    parts.push(p);
                }
            }

            if parts.is_empty() {
                Statement::from_sql("0")
            } else if parts.len() == 1 {
                parts.remove(0)
            } else {
                let mut combined = Statement::from_sql("(");
                for (idx, part) in parts.iter().enumerate() {
                    if idx > 0 {
                        combined.push_sql(" OR ");
                    }
                    combined.append(part);
                }
                combined.push_sql(")");
                combined
            }
        };

        let inner = if is_array {
            let elem = Statement::from_sql(WATCHLIST_ELEMENT_VAR);
            let mut arr_stmt =
                Statement::from_sql(format!("arrayExists({WATCHLIST_ELEMENT_VAR} -> "));
            arr_stmt.append(&build_text_match(&elem));
            arr_stmt.push_sql(", ");
            arr_stmt.append(expr);
            arr_stmt.push_sql(")");
            arr_stmt
        } else {
            build_text_match(expr)
        };

        if negated {
            stmt.push_sql("NOT (");
            stmt.append(&inner);
            stmt.push_sql(")");
        } else {
            stmt.push_sql("(");
            stmt.append(&inner);
            stmt.push_sql(")");
        }
        Ok(())
    }

    fn append_multi_search(
        &self,
        stmt: &mut Statement,
        obj: &Map<String, Value>,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        let term = obj.get("value").and_then(Value::as_str).unwrap_or("");
        let Some(fields) = obj.get("fields").and_then(Value::as_array) else {
            return Ok(());
        };
        if term.is_empty() || fields.is_empty() {
            return Ok(());
        }
        let resolved: Vec<&ChColumnDescriptor> = fields
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|f| self.table.find_column(f))
            .collect();
        if resolved.is_empty() {
            return Ok(());
        }
        let pattern = format!("%{}%", escape_ilike_pattern(term));
        let opts = if is_kept_out_of_plan(term) {
            ParamOptions::keep_out_of_plan()
        } else {
            ParamOptions::plain()
        };
        stmt.push_sql(" AND (");
        for (idx, col) in resolved.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(" OR ");
            }
            stmt.push_column_ref(col.key, table_alias);
            stmt.push_sql(" ILIKE ");
            stmt.push_text_param(&pattern, opts);
        }
        stmt.push_sql(")");
        Ok(())
    }

    fn append_entity_scope(
        &self,
        stmt: &mut Statement,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        if !self
            .table
            .find_column("entityKeys")
            .is_some_and(is_array_text_column)
        {
            return Ok(());
        }
        let Some(obj) = value.as_object() else {
            return Ok(());
        };
        let keys: Vec<String> = obj
            .get("entityKeys")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let attr_key = obj
            .get("attributeKey")
            .and_then(Value::as_str)
            .unwrap_or("");
        let attr_val = obj
            .get("attributeValue")
            .map(wire_value_to_string)
            .transpose()?
            .unwrap_or_default();
        let attrs_col = self
            .table
            .find_column("attributes")
            .filter(|c| is_map_column(c));
        let has_attr = !attr_key.is_empty() && attrs_col.is_some();

        if keys.is_empty() && !has_attr {
            return Ok(());
        }
        if !keys.is_empty() && has_attr {
            stmt.push_sql(" AND (hasAny(");
            stmt.push_column_ref("entityKeys", table_alias);
            stmt.push_sql(", ");
            stmt.push_text_array_param(&keys, ParamOptions::plain());
            stmt.push_sql(") OR ");
            stmt.push_column_ref("attributes", table_alias);
            stmt.push_sql("[");
            stmt.push_text_param(attr_key, ParamOptions::plain());
            stmt.push_sql("] = ");
            stmt.push_text_param(&attr_val, ParamOptions::plain());
            stmt.push_sql(")");
        } else if !keys.is_empty() {
            stmt.push_sql(" AND hasAny(");
            stmt.push_column_ref("entityKeys", table_alias);
            stmt.push_sql(", ");
            stmt.push_text_array_param(&keys, ParamOptions::plain());
            stmt.push_sql(")");
        } else {
            stmt.push_sql(" AND ");
            stmt.push_column_ref("attributes", table_alias);
            stmt.push_sql("[");
            stmt.push_text_param(attr_key, ParamOptions::plain());
            stmt.push_sql("] = ");
            stmt.push_text_param(&attr_val, ParamOptions::plain());
        }
        Ok(())
    }

    fn append_resource_entity_scopes(
        &self,
        stmt: &mut Statement,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        let Some(scopes) = value.as_array() else {
            return Ok(());
        };
        let has_primary = self.table.find_column("primaryEntityId").is_some();
        let has_entity_keys = self
            .table
            .find_column("entityKeys")
            .is_some_and(is_array_text_column);
        let has_attrs = self
            .table
            .find_column("attributes")
            .is_some_and(is_map_column);

        for scope_val in scopes {
            let Some(scope) = scope_val.as_object() else {
                continue;
            };
            let entity_ids: Vec<String> = scope
                .get("entityIds")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let entity_keys: Vec<String> = scope
                .get("entityKeys")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let attr_key = scope
                .get("attributeKey")
                .and_then(Value::as_str)
                .unwrap_or("");
            let attr_values: Vec<String> = scope
                .get("attributeValues")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let is_excluded = scope
                .get("isExcluded")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let mut branches: Vec<Statement> = Vec::new();
            if !entity_ids.is_empty() && has_primary {
                let mut b = Statement::new();
                b.push_column_ref("primaryEntityId", table_alias);
                b.push_sql(" IN ");
                b.push_text_array_param(&entity_ids, ParamOptions::plain());
                branches.push(b);
            }
            if !entity_keys.is_empty() && has_entity_keys {
                let mut b = Statement::from_sql("hasAny(");
                b.push_column_ref("entityKeys", table_alias);
                b.push_sql(", ");
                b.push_text_array_param(&entity_keys, ParamOptions::plain());
                b.push_sql(")");
                branches.push(b);
            }
            if !attr_values.is_empty() && !attr_key.is_empty() && has_attrs {
                let mut b = Statement::new();
                b.push_column_ref("attributes", table_alias);
                b.push_sql("[");
                b.push_text_param(attr_key, ParamOptions::plain());
                b.push_sql("] IN ");
                b.push_text_array_param(&attr_values, ParamOptions::plain());
                branches.push(b);
            }
            if branches.is_empty() {
                continue;
            }
            stmt.push_sql(if is_excluded { " AND NOT (" } else { " AND (" });
            for (idx, b) in branches.iter().enumerate() {
                if idx > 0 {
                    stmt.push_sql(" OR ");
                }
                stmt.append(b);
            }
            stmt.push_sql(")");
        }
        Ok(())
    }

    fn append_exception_scope(
        &self,
        stmt: &mut Statement,
        outer_query: &Map<String, Value>,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        if self.table.find_column("traceId").is_none() || self.table.find_column("spanId").is_none()
        {
            return Ok(());
        }
        let project_id = outer_query
            .get("projectId")
            .and_then(|v| wire_value_to_string(v).ok())
            .unwrap_or_default();

        let Some(scope) = value.as_object() else {
            stmt.push_sql(" AND 0");
            return Ok(());
        };
        let fingerprint = scope
            .get("fingerprint")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if fingerprint.is_empty() || project_id.is_empty() {
            stmt.push_sql(" AND 0");
            return Ok(());
        }

        let mut fingerprints = vec![fingerprint.to_string()];
        if let Some(merged) = scope.get("mergedFingerprints").and_then(Value::as_array) {
            for fp in merged.iter().filter_map(Value::as_str) {
                if !fp.is_empty() && !fingerprints.iter().any(|x| x == fp) {
                    fingerprints.push(fp.to_string());
                }
            }
        }
        let primary_entity_id = scope
            .get("primaryEntityId")
            .and_then(|v| wire_value_to_string(v).ok())
            .filter(|s| !s.is_empty());

        let (lower, upper) = resolve_exception_scope_time_bounds(outer_query);

        stmt.push_sql(" AND (");
        stmt.push_column_ref("traceId", table_alias);
        stmt.push_sql(", ");
        stmt.push_column_ref("spanId", table_alias);
        stmt.push_sql(
            ") GLOBAL IN (SELECT traceId, spanId FROM ExceptionItemV3 WHERE projectId = ",
        );
        stmt.push_param(ChParamType::String, project_id);

        if fingerprints.len() > 1 {
            stmt.push_sql(" AND fingerprint IN (");
            stmt.push_text_array_param(&fingerprints, ParamOptions::plain());
            stmt.push_sql(")");
        } else {
            stmt.push_sql(" AND fingerprint = ");
            stmt.push_text_param(fingerprint, ParamOptions::plain());
        }

        if let Some(peid) = primary_entity_id {
            stmt.push_sql(" AND primaryEntityId = ");
            stmt.push_param(ChParamType::String, peid);
        }

        stmt.push_sql(" AND time >= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(lower));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(upper));
        stmt.push_sql(&format!(
            " AND retentionDate >= now() ORDER BY time DESC LIMIT {EXCEPTION_SCOPE_MAX_OCCURRENCES})"
        ));
        Ok(())
    }

    fn append_security_event_scope(
        &self,
        stmt: &mut Statement,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        if !self
            .table
            .find_column("observables")
            .is_some_and(is_array_text_column)
        {
            stmt.push_sql(" AND 0");
            return Ok(());
        }
        let Some(scope) = value.as_object() else {
            stmt.push_sql(" AND 0");
            return Ok(());
        };

        let mut branches: Vec<Statement> = Vec::new();
        let observables: Vec<String> = scope
            .get("observables")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !observables.is_empty() {
            let mut b = Statement::from_sql("hasAny(");
            b.push_column_ref("observables", table_alias);
            b.push_sql(", ");
            b.push_text_array_param(&observables, ParamOptions::plain());
            b.push_sql(")");
            branches.push(b);
        }

        let attr_key = scope
            .get("attributeKey")
            .and_then(Value::as_str)
            .unwrap_or("");
        let attr_values: Vec<String> = scope
            .get("attributeValues")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !attr_key.is_empty()
            && !attr_values.is_empty()
            && self
                .table
                .find_column("attributes")
                .is_some_and(is_map_column)
        {
            // Only SecurityEventItemV1 holds observables, and it keeps its
            // attribute keys too: the key is looked for there first.
            let key_present = self.table.find_column("attributeKeys").map(|_| {
                let mut p = Statement::from_sql("has(");
                p.push_column_ref("attributeKeys", table_alias);
                p.push_sql(", ");
                p.push_text_param(attr_key, ParamOptions::plain());
                p.push_sql(") AND ");
                p
            });
            let mut b = Statement::from_sql("(");
            b.append(&key_present.unwrap_or_default());
            b.push_column_ref("attributes", table_alias);
            b.push_sql("[");
            b.push_text_param(attr_key, ParamOptions::plain());
            if attr_values.len() == 1 {
                b.push_sql("] = ");
                b.push_text_param(&attr_values[0], ParamOptions::plain());
            } else {
                b.push_sql("] IN ");
                b.push_text_array_param(&attr_values, ParamOptions::plain());
            }
            b.push_sql(")");
            branches.push(b);
        }

        if branches.is_empty() {
            stmt.push_sql(" AND 0");
            return Ok(());
        }
        stmt.push_sql(" AND (");
        for (idx, b) in branches.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(" OR ");
            }
            stmt.append(b);
        }
        stmt.push_sql(")");
        Ok(())
    }

    fn append_security_event_arrival(
        &self,
        stmt: &mut Statement,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        if self.table.find_column("createdAt").is_none() || self.table.find_column("time").is_none()
        {
            stmt.push_sql(" AND 0");
            return Ok(());
        }
        let Some(obj) = value.as_object() else {
            stmt.push_sql(" AND 0");
            return Ok(());
        };
        let (Some(after_v), Some(until_v)) = (obj.get("arrivedAfter"), obj.get("arrivedUntil"))
        else {
            stmt.push_sql(" AND 0");
            return Ok(());
        };
        let (Ok(after), Ok(until)) = (parse_datetime_value(after_v), parse_datetime_value(until_v))
        else {
            stmt.push_sql(" AND 0");
            return Ok(());
        };
        // Whole seconds, as `createdAt` keeps an arrival (`readSecurityEventArrivalRange`).
        let (after, until) = (floor_to_second(after), floor_to_second(until));
        if until <= after {
            stmt.push_sql(" AND 0");
            return Ok(());
        }
        // What arrived in the range, within a day of when it happened - the condition a
        // scheduled detection rule judges what arrived with (`isDetectionArrivalCandidate`),
        // and no bound on when it happened besides: a source's clock may run ahead of its
        // arrival, and the read's own `time` range holds it to the parts of the table it is in.
        stmt.push_sql(" AND (");
        stmt.push_column_ref("createdAt", table_alias);
        stmt.push_sql(" > ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(after));
        stmt.push_sql(" AND ");
        stmt.push_column_ref("createdAt", table_alias);
        stmt.push_sql(" <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(until));
        stmt.push_sql(" AND ");
        stmt.push_column_ref("time", table_alias);
        stmt.push_sql(" >= ");
        stmt.push_column_ref("createdAt", table_alias);
        stmt.push_sql(" - toIntervalSecond(86400))");
        Ok(())
    }

    fn append_equals_value(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        value: &Value,
        table_alias: Option<&str>,
    ) -> Result<(), ClickHouseError> {
        let param_ty = column_type_to_param_type(col);
        if is_text_column(col) {
            let text = wire_value_to_string(value)?;
            if is_kept_out_of_plan(&text) {
                stmt.push_column_ref(col.key, table_alias);
                stmt.push_sql(" IN ");
                stmt.push_hex_set_param(&[text]);
                return Ok(());
            }
        }
        stmt.push_column_ref(col.key, table_alias);
        stmt.push_sql(" = ");
        if param_ty == ChParamType::String {
            let text = wire_value_to_string(value)?;
            stmt.push_text_param(&text, ParamOptions::plain());
            Ok(())
        } else {
            self.push_typed_value(stmt, col, value, false)
        }
    }

    fn push_typed_value(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        value: &Value,
        keep_if_sensitive: bool,
    ) -> Result<(), ClickHouseError> {
        let param_ty = column_type_to_param_type(col);
        match param_ty {
            ChParamType::DateTime => {
                let dt = parse_datetime_value(value)?;
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(dt));
            }
            ChParamType::DateTime64 => {
                let dt = parse_datetime_value(value)?;
                stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(dt));
            }
            ChParamType::String => {
                let s = wire_value_to_string(value)?;
                let opts = if keep_if_sensitive && is_kept_out_of_plan(&s) {
                    ParamOptions::keep_out_of_plan()
                } else {
                    ParamOptions::plain()
                };
                stmt.push_text_param(&s, opts);
            }
            ChParamType::Bool => {
                let b = match unwrap_wire_scalar(value) {
                    Value::Bool(b) => *b,
                    Value::String(s) if s.eq_ignore_ascii_case("true") || s == "1" => true,
                    Value::String(s) if s.eq_ignore_ascii_case("false") || s == "0" => false,
                    Value::Number(n) if n.as_i64() == Some(1) => true,
                    Value::Number(n) if n.as_i64() == Some(0) => false,
                    other => {
                        return Err(ClickHouseError::BadQuery(format!(
                            "expected boolean for column {}, got {other}",
                            col.key
                        )));
                    }
                };
                stmt.push_param(ChParamType::Bool, if b { "true" } else { "false" });
            }
            ChParamType::Int32
            | ChParamType::Int64
            | ChParamType::Int128
            | ChParamType::UInt8
            | ChParamType::UInt64
            | ChParamType::Double => {
                let num = wire_value_to_f64(value, col.key)?;
                let formatted = if param_ty == ChParamType::Double {
                    num.to_string()
                } else {
                    (num as i128).to_string()
                };
                stmt.push_param(param_ty, formatted);
            }
            // A bare list on an array of text: the array equal to it, as in Node.
            ChParamType::ArrayString if value.is_array() => {
                let texts = extract_string_list(value)?;
                stmt.push_text_array_param(&texts, ParamOptions::plain());
            }
            other => {
                let s = wire_value_to_string(value)?;
                stmt.push_param(other, s);
            }
        }
        Ok(())
    }

    fn push_includes_list(
        &self,
        stmt: &mut Statement,
        col: &ChColumnDescriptor,
        arr: &[Value],
    ) -> Result<(), ClickHouseError> {
        let all_ints = arr.iter().all(|v| unwrap_wire_scalar(v).is_i64());
        if all_ints && matches!(column_type_to_param_type(col), ChParamType::Int32) {
            let nums: Vec<i32> = arr
                .iter()
                .filter_map(|v| unwrap_wire_scalar(v).as_i64())
                .filter_map(|n| i32::try_from(n).ok())
                .collect();
            stmt.push_param(ChParamType::ArrayInt32, to_int32_array_text(&nums));
            return Ok(());
        }
        let mut strs = Vec::with_capacity(arr.len());
        for elem in arr {
            strs.push(wire_value_to_string(elem)?);
        }
        stmt.push_text_in_list(&strs, any_kept_out_of_plan(&strs));
        Ok(())
    }

    // ========================================================================
    // High-Level Statement Builders (Find, Count, Aggregate, Exists, Update, Delete)
    // ========================================================================

    /// Builds a `SELECT ...` statement with auto-`_id`, default sort, pagination-stable
    /// `_id` tiebreaker, and 2-phase `to_sort_key_page_bound` CTE when applicable.
    pub fn to_find_statement(&self, req: &FindRequest) -> Result<CompiledQuery, ClickHouseError> {
        let has_group_by = !req.group_by.is_empty();
        let has_id_column = self.table.find_column("_id").is_some();

        // Columns to select
        let mut selected_cols: Vec<String> = if has_group_by {
            req.group_by.clone()
        } else if req.select.is_empty() {
            self.table
                .columns()
                .iter()
                .map(|c| c.key.to_string())
                .collect()
        } else {
            req.select.clone()
        };

        if !has_group_by && has_id_column && !selected_cols.iter().any(|c| c == "_id") {
            selected_cols.push("_id".to_string());
        }

        for col_name in &selected_cols {
            if self.table.find_column(col_name).is_none() {
                return Err(ClickHouseError::BadQuery(format!(
                    "Unknown column: {col_name}"
                )));
            }
        }

        // Default sort + pagination-stable `_id` tiebreaker
        let base_sort: Vec<(String, SortOrder)> = if req.sort.is_empty() {
            vec![(self.table.default_sort_column.to_string(), SortOrder::Desc)]
        } else {
            req.sort.clone()
        };
        for (col_name, _) in &base_sort {
            if self.table.find_column(col_name).is_none() {
                return Err(self.no_column_to_sort_by(col_name));
            }
        }
        let mut stable_sort = base_sort.clone();
        if !has_group_by && has_id_column && !stable_sort.iter().any(|(c, _)| c == "_id") {
            let tie_dir = stable_sort
                .last()
                .map(|(_, d)| *d)
                .unwrap_or(SortOrder::Desc);
            stable_sort.push(("_id".to_string(), tie_dir));
        }

        let where_stmt = self.to_where_statement(&req.query, None)?;
        let read_filter = self.read_filter_sql(None);
        let page_bound = self.to_sort_key_page_bound(req, &base_sort, has_group_by)?;

        let mut stmt = Statement::new();
        if let Some((ref with_clause, _, _)) = page_bound {
            stmt.append(with_clause);
        }

        stmt.push_sql("SELECT ");
        for (idx, col_name) in selected_cols.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(", ");
            }
            stmt.push_identifier(col_name);
        }
        stmt.push_sql(" FROM ");
        stmt.push_identifier(&self.database);
        stmt.push_sql(".");
        stmt.push_identifier(self.table.table_name);
        stmt.push_sql(" WHERE TRUE");
        stmt.append(&where_stmt);
        stmt.push_sql(&read_filter);

        if let Some((_, ref bound_where, _)) = page_bound {
            stmt.append(bound_where);
        }

        if has_group_by {
            stmt.push_sql(" GROUP BY ");
            for (idx, col_name) in req.group_by.iter().enumerate() {
                if idx > 0 {
                    stmt.push_sql(", ");
                }
                stmt.push_identifier(col_name);
            }
        }

        stmt.push_sql(" ORDER BY ");
        for (idx, (col_name, dir)) in stable_sort.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(", ");
            }
            stmt.push_identifier(col_name);
            stmt.push_sql(" ");
            stmt.push_sql(dir.as_sql());
        }

        let effective_limit = if req.limit == 0 { 10 } else { req.limit };
        stmt.push_sql(" LIMIT ");
        stmt.push_param(ChParamType::Int32, effective_limit.to_string());
        stmt.push_sql(" OFFSET ");
        if let Some((_, _, ref offset_expr)) = page_bound {
            stmt.append(offset_expr);
        } else {
            stmt.push_param(ChParamType::Int64, req.skip.to_string());
        }

        let settings = QuerySettings::for_find();
        stmt.push_sql(&settings.to_sql_clause());

        Ok(CompiledQuery {
            statement: stmt,
            columns: selected_cols,
            settings,
        })
    }

    /// 2-phase `to_sort_key_page_bound` CTE (`AnalyticsDatabaseService.ts` #4710):
    /// active when no GROUP BY, table has `_id`, leading sort key is non-nullable
    /// and in `table.sort_keys()`, query has no `_id`, and `limit >= 1`.
    fn to_sort_key_page_bound(
        &self,
        req: &FindRequest,
        base_sort: &[(String, SortOrder)],
        has_group_by: bool,
    ) -> Result<Option<(Statement, Statement, Statement)>, ClickHouseError> {
        if has_group_by || req.limit == 0 || req.query.contains_key("_id") {
            return Ok(None);
        }
        if self.table.find_column("_id").is_none() {
            return Ok(None);
        }
        // The base sort always has a leading key: the request's, or the
        // table's default sort column.
        let Some((leading_key, leading_dir)) = base_sort.first().filter(|(key, _)| {
            self.table.sort_keys().contains(&key.as_str())
                && self.table.find_column(key).is_some_and(|c| c.required)
        }) else {
            return Ok(None);
        };

        let is_desc = *leading_dir != SortOrder::Asc;
        let narrow_where = self.to_where_statement(&req.query, None)?;
        let read_filter = self.read_filter_sql(None);
        let skip_plus_one = req.skip.saturating_add(1);
        let skip_plus_limit = req.skip.saturating_add(u64::from(req.limit));

        let mut with_clause = Statement::from_sql(format!(
            "WITH (SELECT (arraySlice({SORT_KEY_PAGE_VALUES_ALIAS}, "
        ));
        with_clause.push_param(ChParamType::Int64, skip_plus_one.to_string());
        with_clause.push_sql(&format!(
            "), countEqual(arraySlice({SORT_KEY_PAGE_VALUES_ALIAS}, 1, "
        ));
        with_clause.push_param(ChParamType::Int64, req.skip.to_string());
        with_clause.push_sql(&format!("), {SORT_KEY_PAGE_VALUES_ALIAS}["));
        with_clause.push_param(ChParamType::Int64, skip_plus_one.to_string());
        with_clause.push_sql("])) FROM (SELECT ");
        with_clause.push_sql(if is_desc {
            "arrayReverseSort"
        } else {
            "arraySort"
        });
        with_clause.push_sql("(groupArray(");
        with_clause.push_identifier(leading_key);
        with_clause.push_sql(&format!(")) AS {SORT_KEY_PAGE_VALUES_ALIAS} FROM (SELECT "));
        with_clause.push_identifier(leading_key);
        with_clause.push_sql(" FROM ");
        with_clause.push_identifier(&self.database);
        with_clause.push_sql(".");
        with_clause.push_identifier(self.table.table_name);
        with_clause.push_sql(" WHERE TRUE");
        with_clause.append(&narrow_where);
        with_clause.push_sql(&read_filter);
        with_clause.push_sql(" ORDER BY ");
        with_clause.push_identifier(leading_key);
        with_clause.push_sql(if is_desc {
            " DESC LIMIT "
        } else {
            " ASC LIMIT "
        });
        with_clause.push_param(ChParamType::Int64, skip_plus_limit.to_string());
        with_clause.push_sql(&format!("))) AS {SORT_KEY_PAGE_BOUND_ALIAS} "));

        let mut bound_where = Statement::from_sql(" AND ");
        bound_where.push_identifier(leading_key);
        bound_where.push_sql(&format!(
            " GLOBAL IN (SELECT arrayJoin(tupleElement({SORT_KEY_PAGE_BOUND_ALIAS}, 1)))"
        ));

        let offset_expr = Statement::from_sql(format!(
            "ifNull(tupleElement({SORT_KEY_PAGE_BOUND_ALIAS}, 2), 0)"
        ));

        Ok(Some((with_clause, bound_where, offset_expr)))
    }

    /// Builds a `SELECT count() AS count` statement (`exact: true` -> `throw` +
    /// no projection; default -> `break` + projections allowed).
    pub fn to_count_statement(&self, req: &CountRequest) -> Result<CompiledQuery, ClickHouseError> {
        let where_stmt = self.to_where_statement(&req.query, None)?;
        let read_filter = self.read_filter_sql(None);

        let mut stmt = Statement::new();
        if let Some(first_group) = req.group_by.first() {
            if self.table.find_column(first_group).is_none() {
                return Err(ClickHouseError::BadQuery(format!(
                    "Unknown column: {first_group}"
                )));
            }
            stmt.push_sql("SELECT count(DISTINCT ");
            stmt.push_identifier(first_group);
            stmt.push_sql(") AS count");
        } else {
            stmt.push_sql("SELECT count() AS count");
        }

        stmt.push_sql(" FROM ");
        stmt.push_identifier(&self.database);
        stmt.push_sql(".");
        stmt.push_identifier(self.table.table_name);
        stmt.push_sql(" WHERE TRUE");
        stmt.append(&where_stmt);
        stmt.push_sql(&read_filter);

        let settings = QuerySettings::for_count(req.exact);
        stmt.push_sql(&settings.to_sql_clause());

        Ok(CompiledQuery {
            statement: stmt,
            columns: vec!["count".to_string()],
            settings,
        })
    }

    /// Builds a time-bucketed or `Total` aggregate statement with UTC/IANA timezone
    /// support, `groupByAttributeKeys` + `includeSampleAttributes`, and single-pass
    /// `topK` window ranking with `__total_groups`.
    pub fn to_aggregate_statement(
        &self,
        req: &AggregateRequest,
    ) -> Result<CompiledQuery, ClickHouseError> {
        let agg_col = bare_identifier(&req.aggregate_column_name)?;
        let ts_col = bare_identifier(&req.aggregation_timestamp_column_name)?;
        if self.table.find_column(agg_col).is_none() {
            return Err(ClickHouseError::BadQuery(format!(
                "Unknown aggregate column: {agg_col}"
            )));
        }
        if self.table.find_column(ts_col).is_none() {
            return Err(ClickHouseError::BadQuery(format!(
                "Unknown timestamp column: {ts_col}"
            )));
        }

        for g in &req.group_by {
            if self.table.find_column(g).is_none() {
                return Err(ClickHouseError::BadQuery(format!("Unknown column: {g}")));
            }
        }

        let has_attr_keys = !req.group_by_attribute_keys.is_empty();
        if has_attr_keys {
            if self
                .table
                .find_column("attributes")
                .is_none_or(|c| !is_map_column(c))
            {
                return Err(ClickHouseError::BadQuery(format!(
                    "groupByAttributeKeys is not supported for {}.",
                    self.table.table_name
                )));
            }
            if req.group_by_attribute_keys.len() > MAX_GROUP_BY_ATTRIBUTE_KEYS {
                return Err(ClickHouseError::BadQuery(format!(
                    "groupByAttributeKeys supports at most {MAX_GROUP_BY_ATTRIBUTE_KEYS} keys."
                )));
            }
        }

        if let Some(tk) = req.top_k {
            if tk.count == 0 || tk.count > MAX_TOP_K_GROUPS {
                return Err(ClickHouseError::BadQuery(format!(
                    "A top series read keeps 1 to {MAX_TOP_K_GROUPS} series."
                )));
            }
        }

        let interval = AggregationInterval::for_window(
            req.start_timestamp,
            req.end_timestamp,
            req.aggregation_interval,
        );
        let where_stmt = self.to_where_statement(&req.query, Some(self.table.table_name))?;
        let read_filter = self.read_filter_sql(Some(self.table.table_name));
        let source = self.aggregate_source(req, &[agg_col], &where_stmt, &read_filter);
        self.to_grouped_statement(AggregateShape {
            req,
            interval,
            value: &req.aggregation_type.to_sql_expression(agg_col),
            source: &source,
            ranks_by_column: true,
        })
    }

    /// ` FROM` the rows an aggregate is over, `columns` being what its value reads. Grouped by
    /// attribute keys, they are read one level down with each key's value beside them
    /// ([`push_attribute_group_values`]): the map of those values is answered as `attributes`,
    /// which would otherwise stand for the column everywhere the statement reads it, and
    /// ClickHouse refuses it as neither grouped nor aggregated.
    pub(crate) fn aggregate_source(
        &self,
        req: &AggregateRequest,
        columns: &[&str],
        where_stmt: &Statement,
        read_filter: &str,
    ) -> Statement {
        let is_nested = !req.group_by_attribute_keys.is_empty();
        let mut source = Statement::from_sql(" FROM ");
        if is_nested {
            let mut read = vec![req.aggregation_timestamp_column_name.as_str()];
            for column in columns
                .iter()
                .copied()
                .chain(req.group_by.iter().map(String::as_str))
            {
                if !read.contains(&column) {
                    read.push(column);
                }
            }
            source.push_sql(&format!("(SELECT {}", read.join(", ")));
            push_attribute_group_values(&mut source, req, "attributes");
            source.push_sql(" FROM ");
        }
        source.push_identifier(&self.database);
        source.push_sql(".");
        source.push_identifier(self.table.table_name);
        source.push_sql(" WHERE TRUE");
        source.append(where_stmt);
        source.push_sql(read_filter);
        if is_nested {
            source.push_sql(")");
        }
        source
    }

    /// The statement of an aggregate, whatever its value and its rows: one row for each time
    /// bucket and group, of the top groups alone when the request asks for them.
    pub(crate) fn to_grouped_statement(
        &self,
        shape: AggregateShape<'_>,
    ) -> Result<CompiledQuery, ClickHouseError> {
        let AggregateShape {
            req,
            interval,
            value,
            source,
            ..
        } = shape;
        let agg_col = req.aggregate_column_name.as_str();
        let ts_col = req.aggregation_timestamp_column_name.as_str();
        let has_attr_keys = !req.group_by_attribute_keys.is_empty();

        let mut sort_terms: Vec<(&str, SortOrder)> = Vec::with_capacity(req.sort.len());
        for (column, direction) in &req.sort {
            if self.table.find_column(column).is_none() {
                return Err(self.no_column_to_sort_by(column));
            }
            sort_terms.push((column, *direction));
        }
        if sort_terms.is_empty() {
            sort_terms.push((ts_col, SortOrder::Asc));
        }
        let mut columns = vec![agg_col.to_string(), ts_col.to_string()];
        columns.extend(req.group_by.iter().cloned());
        if has_attr_keys && !columns.iter().any(|c| c == "attributes") {
            columns.push("attributes".to_string());
        }

        // Node's MetricService alone reads topK (the generic AnalyticsDatabaseService ignores
        // it); only metric charts send one, and this applies it on any table. A top series read
        // is of groups: without any, it reads as one that asked for none.
        let top_k = req
            .top_k
            .filter(|_| !req.group_by.is_empty() || has_attr_keys);
        let mut stmt = match top_k {
            Some(top_k) => top_groups_statement(shape, top_k)?,
            None => {
                let mut stmt = Statement::from_sql(format!("SELECT {value} as {agg_col}, "));
                stmt.append(&build_bucket_timestamp_select_statement(
                    interval,
                    ts_col,
                    ts_col,
                    req.timezone.as_deref(),
                )?);
                for column in &req.group_by {
                    stmt.push_sql(", ");
                    stmt.push_identifier(column);
                }
                push_attribute_group_map(&mut stmt, req);
                stmt.append(source);

                let by_time = (!interval.is_total()).then(|| ts_col.to_string());
                let terms: Vec<String> = by_time.into_iter().chain(group_terms(req)).collect();
                if terms.is_empty() {
                    stmt.push_sql(" HAVING count() > 0");
                } else {
                    stmt.push_sql(&format!(" GROUP BY {}", terms.join(", ")));
                }
                stmt
            }
        };

        stmt.push_sql(" ORDER BY ");
        for (idx, (column, direction)) in sort_terms.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(", ");
            }
            stmt.push_identifier(column);
            stmt.push_sql(" ");
            stmt.push_sql(direction.as_sql());
        }
        let limit = if req.limit == 0 { 1000 } else { req.limit };
        stmt.push_sql(" LIMIT ");
        stmt.push_param(ChParamType::Int32, limit.to_string());
        stmt.push_sql(" OFFSET ");
        stmt.push_param(ChParamType::Int64, req.skip.to_string());
        let settings = QuerySettings::for_aggregate();
        stmt.push_sql(&settings.to_sql_clause());

        Ok(CompiledQuery {
            statement: stmt,
            columns,
            settings,
        })
    }

    /// The refusal of a sort by a column the table has not, in the words of
    /// Node's `toSortStatement`: the name quoted as `SortValidator.quote`
    /// quotes it (JSON, cut at 60 characters) and the table's default sort
    /// column as the example.
    fn no_column_to_sort_by(&self, column: &str) -> ClickHouseError {
        let shown = match column.char_indices().nth(MAX_QUOTED_SORT_COLUMN_CHARS) {
            Some((cut, _)) => format!("{}...", &column[..cut]),
            None => column.to_string(),
        };
        ClickHouseError::BadQuery(format!(
            "{} have no column {} to sort by. Sort by one of their columns, as in {{ {}: \"DESC\" }}.",
            self.table.plural_name,
            serde_json::Value::from(shown),
            serde_json::Value::from(self.table.default_sort_column),
        ))
    }

    /// Builds a `SELECT 1 as existsFlag ... LIMIT 1` statement.
    pub fn to_exists_statement(
        &self,
        query: &Map<String, Value>,
    ) -> Result<CompiledQuery, ClickHouseError> {
        let where_stmt = self.to_where_statement(query, None)?;
        let read_filter = self.read_filter_sql(None);

        let mut stmt = Statement::from_sql("SELECT 1 as existsFlag FROM ");
        stmt.push_identifier(&self.database);
        stmt.push_sql(".");
        stmt.push_identifier(self.table.table_name);
        stmt.push_sql(" WHERE TRUE");
        stmt.append(&where_stmt);
        stmt.push_sql(&read_filter);
        stmt.push_sql(" LIMIT 1");

        let settings = QuerySettings::for_exists();
        stmt.push_sql(&settings.to_sql_clause());

        Ok(CompiledQuery {
            statement: stmt,
            columns: vec!["existsFlag".to_string()],
            settings,
        })
    }

    /// Builds an `ALTER TABLE <db>.<localTable> [ON CLUSTER ...] UPDATE ... WHERE TRUE ...`
    /// statement (`StatementGenerator.toUpdateStatement`).
    pub fn to_update_statement(
        &self,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
    ) -> Result<Statement, ClickHouseError> {
        if data.is_empty() {
            return Err(ClickHouseError::BadQuery(
                "Update payload must specify at least one column.".to_string(),
            ));
        }

        let mut set_stmt = Statement::new();
        let mut first = true;
        for (key, value) in data {
            let Some(col) = self.table.find_column(key) else {
                return Err(ClickHouseError::BadQuery(format!("Unknown column: {key}")));
            };
            let valid_col = bare_identifier(col.key)?;
            if !first {
                set_stmt.push_sql(", ");
            }
            first = false;
            set_stmt.push_sql(valid_col);
            set_stmt.push_sql(" = ");
            self.push_typed_value(&mut set_stmt, col, value, false)?;
        }

        let where_stmt = self.to_where_statement(query, None)?;
        let local_table = self.local_table_name();
        let on_cluster = self.on_cluster_clause();

        let mut stmt = Statement::from_sql("ALTER TABLE ");
        stmt.push_identifier(&self.database);
        stmt.push_sql(".");
        stmt.push_identifier(&local_table);
        stmt.push_sql(&on_cluster);
        stmt.push_sql(" UPDATE ");
        stmt.append(&set_stmt);
        stmt.push_sql(" WHERE TRUE");
        stmt.append(&where_stmt);
        Ok(stmt)
    }

    /// Builds paired lightweight (`DELETE FROM <db>.<localTable>`) and mutation
    /// (`ALTER TABLE <db>.<localTable> DELETE`) statements (`RowDeletion.toStatements`).
    pub fn to_delete_statements(
        &self,
        query: &Map<String, Value>,
    ) -> Result<RowDeletionStatements, ClickHouseError> {
        let where_stmt = self.to_where_statement(query, None)?;
        let local_table = self.local_table_name();
        let on_cluster = self.on_cluster_clause();
        let qualified_table = format!("{}.{local_table}", self.database);

        let mut lightweight = Statement::from_sql("DELETE FROM ");
        lightweight.push_identifier(&self.database);
        lightweight.push_sql(".");
        lightweight.push_identifier(&local_table);
        lightweight.push_sql(&on_cluster);
        lightweight.push_sql(" WHERE TRUE");
        lightweight.append(&where_stmt);

        let mut mutation = Statement::from_sql("ALTER TABLE ");
        mutation.push_identifier(&self.database);
        mutation.push_sql(".");
        mutation.push_identifier(&local_table);
        mutation.push_sql(&on_cluster);
        mutation.push_sql(" DELETE WHERE TRUE");
        mutation.append(&where_stmt);

        Ok(RowDeletionStatements {
            table: qualified_table,
            lightweight,
            mutation,
        })
    }
}

/// A bound given as a tagged date (`{"_type": "DateTime", ...}`) is read
/// here. Node's comparison operators keep their value as the JSON it came
/// in (`GreaterThan.fromJSON`), which `toValidDate` does not read, so Node
/// falls back to the 7 days before now for such a bound: a scope looked at
/// with an older time filter finds none of its occurrences there.
fn resolve_exception_scope_time_bounds(
    query: &Map<String, Value>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let raw_time = query.get("startTime").or_else(|| query.get("time"));
    let mut lower: Option<DateTime<Utc>> = None;
    let mut upper: Option<DateTime<Utc>> = None;

    if let Some(val) = raw_time {
        if let Some(obj) = val.as_object() {
            match obj.get("_type").and_then(Value::as_str) {
                Some("InBetween") => {
                    lower = obj
                        .get("startValue")
                        .and_then(|v| parse_datetime_value(v).ok());
                    upper = obj
                        .get("endValue")
                        .and_then(|v| parse_datetime_value(v).ok());
                }
                Some("GreaterThan" | "GreaterThanOrEqual") => {
                    lower = obj.get("value").and_then(|v| parse_datetime_value(v).ok());
                }
                Some("LessThan" | "LessThanOrEqual") => {
                    upper = obj.get("value").and_then(|v| parse_datetime_value(v).ok());
                }
                _ => {
                    if let Ok(pt) = parse_datetime_value(val) {
                        lower = Some(pt);
                        upper = Some(pt);
                    }
                }
            }
        } else if let Ok(pt) = parse_datetime_value(val) {
            lower = Some(pt);
            upper = Some(pt);
        }
    }

    let now = Utc::now();
    let slack = ChronoDuration::minutes(EXCEPTION_SCOPE_TIME_SLACK_MINUTES);
    let upper_bound = upper.unwrap_or(now) + slack;
    let lower_bound = match lower {
        Some(l) => l - slack,
        None => upper.unwrap_or(now) - ChronoDuration::days(EXCEPTION_SCOPE_DEFAULT_LOOKBACK_DAYS),
    };
    (lower_bound, upper_bound)
}
