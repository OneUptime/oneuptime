//! What is known of the Cosmos DB account a query of ServerSideLatency reads (Node's
//! `findCosmosLatencyEvidence` in `DataMigrations/MoveMonitorsOffRetiredCloudMetrics`, and
//! `CloudResourceMetrics.findReportedPoints`): how many points each latency that replaces it
//! reported in the last 30 days for what the query's filter matches, the latency the account's
//! row kept at its last read, and whether its API connects through the gateway alone (its
//! inventory's kind, MongoDB). A filter that is not all text says nothing.

use super::moves::{
    get_cosmos_latency_replacement, CosmosConnectionMode, CosmosLatencyEvidence,
    RetiredCloudMetricQuery,
};
use super::reads::read_text_attributes;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ClickHouseError, ParamOptions,
    QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_model_hooks::js;
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// The look-back a Cosmos DB account's latencies are counted over, as a resource's page says
/// "not reported in" (`CLOUD_UNREPORTED_LOOK_BACK_DAYS`, `COSMOS_EVIDENCE_LOOK_BACK_MS`).
pub const COSMOS_EVIDENCE_LOOK_BACK_DAYS: i64 = 30;

/// The metric store's table (`AnalyticsTableName.Metric`).
const METRIC_TABLE: &str = "MetricItemV3";

/// How long one read of what reported may run (`LAST_REPORTED_SETTINGS`).
const REPORTED_TIME_LIMIT_SECONDS: u32 = 20;

/// `CloudProvider.Azure`.
const AZURE: &str = "azure";

/// Why what an account reported could not be read: the query is then left where it is.
#[derive(Debug, thiserror::Error)]
pub enum EvidenceError {
    /// The server set no metric store.
    #[error("no ClickHouse is configured, so what the account reported cannot be read")]
    NoClickHouse,
    /// The metric store could not be read.
    #[error("ClickHouse could not be read: {0}")]
    ClickHouse(#[from] ClickHouseError),
    /// The account's row could not be read.
    #[error("the account's row could not be read: {0}")]
    Postgres(#[from] sqlx::Error),
}

/// How many points each of `names` reported for what `attributes` match, within
/// `[since, until]` (`buildReportedPointsStatement`): one ClickHouse read, grouped by name.
pub fn reported_points_statement(
    project_id: Uuid,
    attributes: &BTreeMap<String, String>,
    names: &[String],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(format!(
        "SELECT name, count() AS points FROM {METRIC_TABLE} WHERE projectId = "
    ));
    statement.push_text_param(&project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND time >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    statement.push_sql(" AND time <= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(until));
    statement.push_sql(" AND retentionDate >= now() AND name IN ");
    let names: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
    statement.push_text_in_list(&names, false);
    // In key order, as `Object.entries(...).sort()` lists them.
    for (key, value) in attributes {
        statement.push_sql(" AND attributes[");
        statement.push_text_param(key, ParamOptions::plain());
        statement.push_sql("] = ");
        statement.push_text_param(value, ParamOptions::plain());
    }
    statement.push_sql(" GROUP BY name LIMIT 500");
    statement
}

/// `CloudResourceMetrics.findReportedPoints`: the points each of `names` reported, by its
/// name in lower case; a name that reported none is not there.
pub async fn find_reported_points(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    attributes: &BTreeMap<String, String>,
    names: &[String],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<HashMap<String, i64>, ClickHouseError> {
    let mut found = HashMap::new();
    if names.is_empty() {
        return Ok(found);
    }
    let settings = QuerySettings {
        max_execution_time_secs: Some(REPORTED_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = clickhouse
        .query_statement_json_values(
            &reported_points_statement(project_id, attributes, names, since, until),
            &settings,
        )
        .await?;
    for row in rows {
        let name = row
            .get("name")
            .filter(|name| !js::is_falsy(Some(name)))
            .map(js::to_string)
            .unwrap_or_default()
            .to_lowercase();
        let points = row.get("points").map_or(f64::NAN, js::to_number);
        if !name.is_empty() && points.is_finite() && points > 0.0 {
            // A count of points: a whole number.
            found.insert(name, points as i64);
        }
    }
    Ok(found)
}

/// The account's own row - its last read's readings and its properties - where the query's
/// filter names one account by its id (`findAccountRow`).
async fn find_account_row(
    pool: &PgPool,
    project_id: Uuid,
    query: &RetiredCloudMetricQuery,
    attributes: &BTreeMap<String, String>,
) -> Result<Option<(Option<Value>, Option<Value>)>, sqlx::Error> {
    let Some(resource) = MonitoredResource::of(&query.metric_name, attributes) else {
        return Ok(None);
    };
    sqlx::query_as(
        r#"SELECT "cloudReadings", "cloudProperties" FROM "CloudResource" WHERE "projectId" = $1 AND "resourceIdentifier" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project_id)
    .bind(resource.identifier())
    .fetch_optional(pool)
    .await
}

/// Whether the account's row kept a reading of the latency stored as `name` at its last read
/// (`hasReading`: `getCloudReadingKey("azure", name)` in `readCloudResourceReadings`).
///
/// TODO(#14927, readings): the readings of a row are read by `cloud_reads::health`
/// (`reading_key`, `read_readings`), which the readings pull request ports and which is not on
/// `main` yet. Until it is, an account's last reading is not counted as one point of its
/// latency: only what ClickHouse holds is.
fn has_reading(_readings: Option<&Value>, _provider: &str, _name: &str) -> bool {
    false
}

/// `findCosmosLatencyEvidence`: what is known of the Cosmos DB account `query` reads, as of
/// `now`; none for a query whose filter is not all text, or that names no ServerSideLatency.
pub async fn find_cosmos_latency_evidence(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    query: &RetiredCloudMetricQuery,
    now: DateTime<Utc>,
) -> Result<Option<CosmosLatencyEvidence>, EvidenceError> {
    let attributes = read_text_attributes(&query.attributes);
    let direct = get_cosmos_latency_replacement(&query.metric_name, CosmosConnectionMode::Direct);
    let gateway = get_cosmos_latency_replacement(&query.metric_name, CosmosConnectionMode::Gateway);
    let (Some(attributes), Some(direct), Some(gateway)) = (attributes, direct, gateway) else {
        return Ok(None);
    };
    let clickhouse = clickhouse.ok_or(EvidenceError::NoClickHouse)?;
    let points = find_reported_points(
        clickhouse,
        project_id,
        &attributes,
        &[direct.clone(), gateway.clone()],
        now - Duration::days(COSMOS_EVIDENCE_LOOK_BACK_DAYS),
        now,
    )
    .await?;
    let (readings, properties) = find_account_row(pool, project_id, query, &attributes)
        .await?
        .unwrap_or((None, None));
    let points_of = |name: &str| {
        points.get(name).copied().unwrap_or(0)
            + i64::from(has_reading(readings.as_ref(), AZURE, name))
    };
    let kind = properties
        .as_ref()
        .and_then(|properties| properties.get("kind"))
        .and_then(Value::as_str);
    Ok(Some(CosmosLatencyEvidence {
        direct_points: points_of(&direct),
        gateway_points: points_of(&gateway),
        is_gateway_only: kind.is_some_and(|kind| js::trim(kind).to_lowercase() == "mongodb"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_reported_is_read_of_the_query_s_own_filter_by_name_in_a_bounded_read() {
        let project_id = Uuid::nil();
        let attributes = BTreeMap::from([
            ("b".to_string(), "2".to_string()),
            ("a".to_string(), "1".to_string()),
        ]);
        let since = DateTime::<Utc>::UNIX_EPOCH;
        let until = since + Duration::days(COSMOS_EVIDENCE_LOOK_BACK_DAYS);
        let statement = reported_points_statement(
            project_id,
            &attributes,
            &["Azure_ServerSideLatencyDirect_Average".to_string()],
            since,
            until,
        );
        assert!(
            statement.sql.starts_with("SELECT name, count() AS points FROM MetricItemV3 WHERE projectId = {p0:String} AND time >= {p1:DateTime64(9)} AND time <= {p2:DateTime64(9)} AND retentionDate >= now() AND name IN "),
            "{}",
            statement.sql
        );
        assert!(
            statement.sql.ends_with(" GROUP BY name LIMIT 500"),
            "{}",
            statement.sql
        );
        // The names in lower case; the attributes in key order, each a parameter.
        let values: Vec<&str> = statement.params.values().map(String::as_str).collect();
        assert_eq!(
            values,
            vec![
                "00000000-0000-0000-0000-000000000000",
                "1970-01-01 00:00:00.000000000",
                "1970-01-31 00:00:00.000000000",
                "['azure_serversidelatencydirect_average']",
                "a",
                "1",
                "b",
                "2",
            ]
        );
        assert_eq!(statement.sql.matches(" AND attributes[").count(), 2);
    }
}
