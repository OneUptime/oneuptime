//! What a chart of logs or spans asks for: how it is drawn, what it measures and what it is split
//! by. What Node's routes refuse is refused in the same words, rather than answered with another
//! chart.

use super::*;

/// The rows of a top list and of a table when the request does not say how many.
const DEFAULT_CHART_ROWS: i64 = 10;
const MAX_CHART_ROWS: i64 = 1000;
/// The most fields a chart is split by.
const MAX_DIMENSIONS: usize = 2;
/// The most points a chart over time is answered with.
const MAX_CHART_POINTS: usize = 50_000;

const NUMBER_NEEDS_A_FIELD: &str = "A sum, an average, a minimum, a maximum or a percentile reads a numeric log attribute. Set aggregationField to its key, such as duration_ms.";
const FIELD_HOLDS_NO_NUMBER: &str = "A sum, an average, a minimum, a maximum or a percentile reads a numeric log attribute, such as duration_ms. A log's severity, service, trace and span hold no number.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChartType {
    TimeSeries,
    TopList,
    Table,
}

impl ChartType {
    pub(super) fn of(body: &Map<String, Value>) -> Result<Self, AnalyticsApiError> {
        match text_or(body, "chartType", "timeseries") {
            Some("timeseries") => Ok(Self::TimeSeries),
            Some("toplist") => Ok(Self::TopList),
            Some("table") => Ok(Self::Table),
            _ => Err(AnalyticsApiError::BadData("Invalid chartType".into())),
        }
    }

    /// The fields the chart is split by.
    pub(super) fn dimensions(
        self,
        body: &Map<String, Value>,
    ) -> Result<Vec<String>, AnalyticsApiError> {
        let dimensions = extract_group_by_vec(body);
        let refusal = match self {
            Self::TopList if dimensions.is_empty() => {
                "groupBy with at least one dimension is required for top list".to_string()
            }
            Self::Table if dimensions.is_empty() => {
                "groupBy with at least one dimension is required for table".to_string()
            }
            _ if dimensions.len() > MAX_DIMENSIONS => {
                format!("groupBy supports at most {MAX_DIMENSIONS} dimensions")
            }
            _ => return Ok(dimensions),
        };
        Err(AnalyticsApiError::BadData(refusal))
    }
}

/// What `body` says under `name`: `default` when it says nothing, None when it is no text.
fn text_or<'a>(body: &'a Map<String, Value>, name: &str, default: &'a str) -> Option<&'a str> {
    match body.get(name) {
        None | Some(Value::Null) => Some(default),
        Some(Value::String(text)) if text.is_empty() => Some(default),
        Some(value) => value.as_str(),
    }
}

/// A whole number, which the settings of a dashboard's widget hold as text.
fn whole_number(body: &Map<String, Value>, name: &str) -> Option<i64> {
    let number = match body.get(name)? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    number.is_finite().then_some(number.trunc() as i64)
}

pub(super) fn chart_rows(body: &Map<String, Value>) -> i64 {
    whole_number(body, "limit")
        .unwrap_or(DEFAULT_CHART_ROWS)
        .clamp(1, MAX_CHART_ROWS)
}

/// How many minutes a bar of the chart holds.
pub(super) fn chart_bucket_minutes(req: &ScopedSignalRequest) -> u64 {
    let requested = whole_number(&req.body, "bucketSizeInMinutes")
        .and_then(|minutes| u64::try_from(minutes).ok());
    compute_bucket_minutes(req.start, req.end, requested)
}

/// Adds the value of a dimension: one of the signal's own columns, or an attribute, whatever
/// else the table calls by that name.
pub(super) fn push_dimension(
    stmt: &mut Statement,
    sig: SignalSpec,
    field: &str,
) -> Result<(), AnalyticsApiError> {
    let field = normalize_facet_key(field);
    if resource_facet_service_type(field).is_some() {
        stmt.push_sql("toString(primaryEntityId)");
    } else if sig.dimensions.contains(&field) {
        stmt.push_sql(&format!("toString({field})"));
    } else {
        validate_attribute_key(field)?;
        push_attribute(stmt, field);
    }
    Ok(())
}

fn push_attribute(stmt: &mut Statement, key: &str) {
    stmt.push_sql("attributes[");
    stmt.push_text_param(key, ParamOptions::plain());
    stmt.push_sql("]");
}

/// What a statement calls the fields a chart is split by.
pub(super) fn split_names(fields: &[String]) -> &'static [&'static str] {
    const NAMES: [&str; MAX_DIMENSIONS] = ["g_0", "g_1"];
    &NAMES[..fields.len().min(MAX_DIMENSIONS)]
}

/// Adds the fields a chart is split by to what is selected.
pub(super) fn push_split(
    stmt: &mut Statement,
    sig: SignalSpec,
    fields: &[String],
) -> Result<(), AnalyticsApiError> {
    for (field, name) in fields.iter().zip(split_names(fields)) {
        stmt.push_sql(", ");
        push_dimension(stmt, sig, field)?;
        stmt.push_sql(&format!(" AS {name}"));
    }
    Ok(())
}

/// What a row of a chart is of: its values in the fields the chart is split by.
pub(super) fn group_values(row: &Map<String, Value>, fields: &[String]) -> Value {
    let values = fields.iter().zip(split_names(fields)).map(|(field, name)| {
        let value = row.get(*name).and_then(Value::as_str).unwrap_or("");
        (field.clone(), json!(value))
    });
    Value::Object(values.collect())
}

/// Ends the statement of a chart over time that has a bar or a point of each of `lines` at a time.
/// It answers the newest, and one more than a chart has: that says whether there are older ones.
pub(super) fn push_newest_points(stmt: &mut Statement, lines: &[&str]) {
    let point = [&[BUCKET][..], lines].concat();
    let limit = MAX_CHART_POINTS + 1;
    stmt.push_sql(&format!(
        " GROUP BY {} ORDER BY {} DESC LIMIT {limit}",
        point.join(", "),
        point.join(" DESC, ")
    ));
}

/// The rows of a chart over time as it is drawn, from left to right. A chart with more points than
/// an answer holds loses its beginning, and never what is happening now. It loses whole bars, as
/// the last one that was read may lack some of its lines.
pub(super) fn points_as_drawn(mut rows: Vec<Value>) -> Vec<Value> {
    if rows.len() > MAX_CHART_POINTS {
        let cut = rows.last().map(|row| row[BUCKET].clone());
        let whole = rows.partition_point(|row| Some(&row[BUCKET]) != cut.as_ref());
        // One bar of more lines than that is all there is to show.
        rows.truncate(if whole == 0 { MAX_CHART_POINTS } else { whole });
    }
    rows.reverse();
    rows
}

/// Keeps the rows of the kinds of resource among `fields`: a host's rows for the hosts.
pub(super) fn append_resource_kind_filters(stmt: &mut Statement, fields: &[String]) {
    for field in fields {
        if let Some(kind) = resource_facet_service_type(normalize_facet_key(field)) {
            append_primary_entity_type_is(stmt, kind, false);
        }
    }
}

/// Keeps the same, and a service's rows for the services (`TraceAggregationService.ts:2760`).
pub(super) fn append_resource_dimension_filters(stmt: &mut Statement, fields: &[String]) {
    append_resource_kind_filters(stmt, fields);
    let is_service = |field: &String| normalize_facet_key(field) == "primaryEntityId";
    if fields.iter().any(is_service) {
        append_primary_entity_type_is_service(stmt, false);
    }
}

/// Leaves out the rows without one of the attributes among `fields`.
pub(super) fn append_attribute_dimension_filters(
    stmt: &mut Statement,
    sig: SignalSpec,
    fields: &[String],
) {
    for field in fields {
        let field = normalize_facet_key(field);
        if resource_facet_service_type(field).is_none() && !sig.dimensions.contains(&field) {
            stmt.push_sql(" AND ");
            stmt.append(&rows_with_attribute(field));
        }
    }
}

/// What a chart of logs measures.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum LogMeasure {
    Count,
    /// How many values a field has.
    Values(String),
    /// A ClickHouse aggregate of the numbers an attribute holds.
    Number {
        aggregate: &'static str,
        attribute: String,
    },
}

impl LogMeasure {
    pub(super) fn of(body: &Map<String, Value>) -> Result<Self, AnalyticsApiError> {
        let field = body
            .get("aggregationField")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|field| !field.is_empty());
        let aggregate = match text_or(body, "aggregation", "count") {
            Some("count") => return Ok(Self::Count),
            Some("unique") => {
                let Some(field) = field else {
                    return Ok(Self::Count);
                };
                validate_attribute_key(field)?;
                return Ok(Self::Values(field.to_string()));
            }
            Some("sum") => "sum",
            Some("avg") => "avg",
            Some("min") => "min",
            Some("max") => "max",
            Some("p50") => "quantile(0.50)",
            Some("p90") => "quantile(0.90)",
            Some("p95") => "quantile(0.95)",
            Some("p99") => "quantile(0.99)",
            _ => return Err(AnalyticsApiError::BadData("Invalid aggregation".into())),
        };
        let field = field.ok_or_else(|| AnalyticsApiError::BadData(NUMBER_NEEDS_A_FIELD.into()))?;
        validate_attribute_key(field)?;
        if SIG_LOG.dimensions.contains(&field) || resource_facet_service_type(field).is_some() {
            return Err(AnalyticsApiError::BadData(FIELD_HOLDS_NO_NUMBER.into()));
        }
        Ok(Self::Number {
            aggregate,
            attribute: field.to_string(),
        })
    }

    /// Adds what is measured of a group of logs.
    pub(super) fn push_to(&self, stmt: &mut Statement) {
        match self {
            Self::Count => {
                stmt.push_sql("count()");
            }
            Self::Values(field) if SIG_LOG.dimensions.contains(&field.as_str()) => {
                stmt.push_sql(&format!("uniq({field})"));
            }
            // A log without the attribute has no value of it, and is not one more.
            Self::Values(attribute) => {
                stmt.push_sql("uniqIf(");
                push_attribute(stmt, attribute);
                stmt.push_sql(", mapContains(attributes, ");
                stmt.push_text_param(attribute, ParamOptions::plain());
                stmt.push_sql("))");
            }
            Self::Number {
                aggregate,
                attribute,
            } => {
                stmt.push_sql(&format!("{aggregate}(toFloat64OrNull("));
                push_attribute(stmt, attribute);
                stmt.push_sql("))");
            }
        }
    }

    /// Leaves out the logs that hold nothing to measure. One without the attribute, or with
    /// "n/a", "12ms" or "nan" in it, is no 0, and a group of such logs has no value.
    pub(super) fn append_filter(&self, stmt: &mut Statement) {
        if let Self::Number { attribute, .. } = self {
            // Rows from before there was a list of their keys have an empty one.
            stmt.push_sql(" AND (empty(attributeKeys) OR hasAny(attributeKeys, ");
            stmt.push_text_array_param(std::slice::from_ref(attribute), ParamOptions::plain());
            stmt.push_sql(")) AND isFinite(toFloat64OrNull(");
            push_attribute(stmt, attribute);
            stmt.push_sql("))");
        }
    }
}

/// What a chart of spans measures, as SQL.
pub(super) fn span_measure(body: &Map<String, Value>) -> Result<&'static str, AnalyticsApiError> {
    match text_or(body, "metric", "count") {
        Some("count") => Ok("count()"),
        Some("errorCount") => Ok("countIf(statusCode = 2)"),
        Some("avgDuration") => Ok("avg(durationUnixNano) / 1e6"),
        Some("minDuration") => Ok("min(durationUnixNano) / 1e6"),
        Some("maxDuration") => Ok("max(durationUnixNano) / 1e6"),
        Some("p50Duration") => Ok("quantile(0.50)(durationUnixNano) / 1e6"),
        Some("p90Duration") => Ok("quantile(0.90)(durationUnixNano) / 1e6"),
        Some("p95Duration") => Ok("quantile(0.95)(durationUnixNano) / 1e6"),
        Some("p99Duration") => Ok("quantile(0.99)(durationUnixNano) / 1e6"),
        _ => Err(AnalyticsApiError::BadData("Invalid metric".into())),
    }
}
