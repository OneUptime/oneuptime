//! The daily usage rows (`TelemetryUsageBilling`), staged as Node's
//! `TelemetryUsageBillingService` stages them: for one project and product,
//! every complete UTC day of the last week that has telemetry the product
//! bills and no usage row yet, oldest first (`stageUnstagedDays`), each day
//! one row per resource that sent any (`stageUsageOfDay`).
//!
//! - A day already staged costs nothing; a day without telemetry costs one
//!   read that stops at its first row (`getDaysWithRows`); each day staged is
//!   one usage scan per table of the product, its bytes ClickHouse's
//!   `byteSize(*)` of each row (`groupTelemetryUsageByService`), session
//!   replay's the recorded `payloadBytes` of each finalized session
//!   (`groupSessionReplayUsageByEntity`).
//! - Traces and Logs are billed for their rows and the exceptions found in
//!   them together, and say how much of that the exceptions were
//!   (`exceptionDataIngestedInGB`), never on top of it.
//! - OneUptime's own rows are left out: its monitors', alerts', incidents',
//!   SLOs' and the other resource types never billed, and the metric names
//!   only OneUptime writes (`billed`).
//! - Telemetry is billed for the days it is kept, as each of its rows was
//!   stamped when it arrived: by its resource's retention (Service, Host,
//!   Kubernetes cluster and the rest, held to the project's maximum), else
//!   the project's default, or by a setting for its type, its severity or
//!   its status ([`billed_days`]). Session replay for its application's
//!   replay retention.
//! - The day's rows are written in one transaction holding the project's
//!   staging lock for the product, skipping each resource the day has a row
//!   for: two stagers of a day never count a resource twice
//!   (`insertUnstagedRowsOfDay`).
//! - A day that fails stays unstaged for the next run, and the other days
//!   still stage; the first failure is answered once they have.

use crate::telemetry_usage::billed::{
    billed_days, is_billing_excluded_entity_type, AttributeFilter, UsageProduct, UsageTable,
    EXCEPTION_TABLE, LOG_TABLE, METRIC_TABLE, PROFILE_SAMPLE_TABLE, PROFILE_TABLE,
    RUM_SESSION_TABLE, SECURITY_EVENT_TABLE, SPAN_TABLE, TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES,
    TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES,
};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, to_array_text, ChParamType, ClickHouseClient, QuerySettings,
    Statement,
};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use uuid::Uuid;

/// How many complete UTC days back staging looks for usage it never staged
/// (`TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS`): a day a run did not reach -
/// a deploy mid-run, a scan over its time cap - is staged by the next.
pub const TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS: i64 = 7;

/// The retention a usage row records when nothing says otherwise
/// (`TelemetryUsageBilling.DEFAULT_RETENTION_IN_DAYS`).
pub const DEFAULT_RETENTION_IN_DAYS: i64 = 15;

/// The days a session replay is kept when its application says nothing
/// (`DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS`).
pub const DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS: i64 = 7;

/// The retentions a session replay may be kept for
/// (`SESSION_REPLAY_ALLOWED_RETENTION_DAYS`).
pub const SESSION_REPLAY_ALLOWED_RETENTION_DAYS: [i64; 5] = [1, 7, 14, 30, 90];

/// How many first-row reads one statement joins (`FIRST_ROW_READS_PER_STATEMENT`):
/// each binds its own parameters, and ClickHouse takes 1,000 a request.
pub const FIRST_ROW_READS_PER_STATEMENT: usize = 50;

/// The time cap of every usage read (`maxExecutionTimeInSeconds: 120`). It
/// fails rather than stops part way: a partial scan would count a day short.
pub const USAGE_SCAN_MAX_EXECUTION_TIME_SECONDS: u32 = 120;

/// The rows one INSERT writes at most.
const INSERT_CHUNK_SIZE: usize = 500;

/// The resource tables that keep a telemetry retention of their own
/// (`buildTelemetryRetentionMap`), in Node's order. Databases are mostly
/// discovered, so only those with an override are read.
const RESOURCE_RETENTION_TABLES: [(&str, bool); 13] = [
    ("Service", false),
    ("Host", false),
    ("DockerHost", false),
    ("PodmanHost", false),
    ("KubernetesCluster", false),
    ("ProxmoxCluster", false),
    ("OpenStackCloud", false),
    ("VMwareVCenter", false),
    ("XcpNgPool", false),
    ("CephCluster", false),
    ("StorageArray", false),
    ("DatabaseServer", true),
    ("IoTFleet", false),
];

/// The one `GlobalConfig` row (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// The days of a project's product with usage rows (`findBy({ day: QueryHelper.any(...) })`).
const STAGED_DAYS_SQL: &str = r#"SELECT DISTINCT "day" FROM "TelemetryUsageBilling" WHERE "projectId" = $1 AND "productType" = $2 AND "day" = ANY($3) AND "deletedAt" IS NULL"#;

/// The resources a day of one product already has usage rows for, read
/// under the staging lock (`STAGED_RESOURCES_OF_DAY_STATEMENT`).
pub const STAGED_RESOURCES_OF_DAY_SQL: &str = r#"SELECT DISTINCT "primaryEntityId" FROM "TelemetryUsageBilling" WHERE "projectId" = $1 AND "productType" = $2 AND "day" = $3 AND "deletedAt" IS NULL"#;

/// The lock a project's staging of a product is written under
/// (`ProjectLimitLock.LOCK_STATEMENT`).
const LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

/// One day's rows, written together (`createMany`): a new id each, created
/// at the day's UTC midnight.
const INSERT_ROWS_SQL: &str = r#"INSERT INTO "TelemetryUsageBilling" ("_id", "version", "projectId", "productType", "day", "createdAt", "updatedAt", "primaryEntityId", "primaryEntityType", "dataIngestedInGB", "exceptionDataIngestedInGB", "retainTelemetryDataForDays", "totalCostInUSD", "isReportedToBillingProvider")
SELECT u."id", 1, $1, $2, $3, $4, now(), u."entityId", u."entityType", u."gb"::numeric, u."exceptionGb"::numeric, u."retention", u."cost"::numeric, false
FROM UNNEST($5::uuid[], $6::uuid[], $7::text[], $8::text[], $9::text[], $10::int4[], $11::text[]) AS u("id", "entityId", "entityType", "gb", "exceptionGb", "retention", "cost")"#;

const SERVER_RETENTION_LIMIT_SQL: &str = r#"SELECT "maxTelemetryRetentionInDays" FROM "GlobalConfig" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#;

const PROJECT_RETENTION_SQL: &str = r#"SELECT "defaultTelemetryRetentionInDays", "maxTelemetryRetentionInDays" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#;

const SESSION_REPLAY_RETENTION_SQL: &str = r#"SELECT "_id", "sessionReplayRetentionInDays" FROM "RumApplication" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#;

/// Why staging a day, or reading what to stage, failed.
#[derive(Debug)]
pub enum StagingError {
    /// ClickHouse refused or failed a read.
    ClickHouse(String),
    /// PostgreSQL refused or failed a read or a write.
    Postgres(sqlx::Error),
    /// A scan answered a resource that is not one a usage row can name.
    BadResource(String),
}

impl fmt::Display for StagingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClickHouse(message) => write!(f, "ClickHouse: {message}"),
            Self::Postgres(error) => write!(f, "PostgreSQL: {error}"),
            Self::BadResource(id) => write!(
                f,
                "the usage scan answered the resource {id:?}, which is not a UUID"
            ),
        }
    }
}

impl std::error::Error for StagingError {}

impl From<sqlx::Error> for StagingError {
    fn from(error: sqlx::Error) -> Self {
        Self::Postgres(error)
    }
}

impl From<ou_db_ch::ClickHouseError> for StagingError {
    fn from(error: ou_db_ch::ClickHouseError) -> Self {
        Self::ClickHouse(error.to_string())
    }
}

/// What a staged row costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageCost {
    /// Nothing: usage metered where billing is off (`isBillable: false`).
    /// Every path that charges takes only rows that cost something, so it is
    /// never charged, then or later.
    Free,
    /// Its product's price for its retention (`isBillable: true`,
    /// `TelemetryMeteredPlan.getTotalCostInUSD`).
    Billed,
}

/// The size a row is counted at where ClickHouse's `byteSize(*)` answers 0
/// for its group (`getAverageRowSizeForProduct`, at Node's defaults of the
/// `AVERAGE_*_ROW_SIZE_IN_BYTES` settings): never, for a row ClickHouse
/// holds, so the settings set nothing and are not read.
fn fallback_row_bytes(product: UsageProduct) -> f64 {
    match product {
        UsageProduct::Profiles => PROFILE_ROW_BYTES,
        UsageProduct::SessionReplay => SESSION_REPLAY_SESSION_BYTES,
        UsageProduct::SecurityEvents => SECURITY_EVENT_ROW_BYTES,
        UsageProduct::Traces | UsageProduct::Logs | UsageProduct::Metrics => TELEMETRY_ROW_BYTES,
    }
}

/// A span, log, metric or exception row (`AVERAGE_*_ROW_SIZE_IN_BYTES`'s 1024).
const TELEMETRY_ROW_BYTES: f64 = 1024.0;
/// A profile (`AVERAGE_PROFILE_ROW_SIZE_IN_BYTES`'s 1024).
const PROFILE_ROW_BYTES: f64 = 1024.0;
/// A profile sample (`AVERAGE_PROFILE_SAMPLE_ROW_SIZE_IN_BYTES`'s 512).
const PROFILE_SAMPLE_ROW_BYTES: f64 = 512.0;
/// A session replay (`AVERAGE_SESSION_REPLAY_SESSION_SIZE_IN_BYTES`'s 49152).
const SESSION_REPLAY_SESSION_BYTES: f64 = 49152.0;
/// A security event (`AVERAGE_SECURITY_EVENT_ROW_SIZE_IN_BYTES`'s 2048).
const SECURITY_EVENT_ROW_BYTES: f64 = 2048.0;

/// What one resource sent of one product in a window
/// (`TelemetryResourceUsage`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceUsage {
    /// What kind of resource the id names; a row of no type is a real
    /// Service's (`OpenTelemetry`).
    pub primary_entity_type: String,
    /// Everything the product bills, in bytes.
    pub bytes: f64,
    /// For Traces and Logs, how many of those bytes were exception rows:
    /// inside `bytes`, never added to it.
    pub exception_bytes: Option<f64>,
    /// `bytes` by the days they are kept, [`DAYS_NOT_SAID`] for those whose
    /// rows do not say.
    pub bytes_by_days: BTreeMap<i64, f64>,
}

impl ResourceUsage {
    /// The days its bytes are kept, on average, and what they cost with
    /// `cost`, where its telemetry is kept for `general_in_days`. The average
    /// is what its size on disk follows, and its cost beside its GB.
    fn retention_and_cost(
        &self,
        product: UsageProduct,
        cost: UsageCost,
        general_in_days: i64,
    ) -> (i64, f64) {
        let mut byte_days = 0.0;
        let mut cost_in_usd = 0.0;
        for (days, bytes) in &self.bytes_by_days {
            let kept_in_days = match *days {
                DAYS_NOT_SAID => general_in_days,
                days => days,
            };
            byte_days += bytes * kept_in_days as f64;
            if cost == UsageCost::Billed {
                let billed_for = billed_days(kept_in_days, general_in_days);
                cost_in_usd += product.cost_in_usd(bytes_to_gb(*bytes), billed_for);
            }
        }
        ((byte_days / self.bytes).round() as i64, cost_in_usd)
    }
}

/// One group a usage scan answers (`groupTelemetryUsageByService`).
#[derive(Debug, Clone, PartialEq)]
struct ScannedGroup {
    primary_entity_id: String,
    primary_entity_type: Option<String>,
    kept_in_days: i64,
    row_count: f64,
    estimated_bytes: f64,
}

/// The complete UTC days of the catch-up window at `now`, oldest first,
/// ending yesterday: today is still being written (`getStagingWindowDays`).
pub fn staging_window_days(now: DateTime<Utc>) -> Vec<NaiveDate> {
    let today = now.date_naive();
    (1..=TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS)
        .rev()
        .filter_map(|days_back| today.checked_sub_signed(Duration::days(days_back)))
        .collect()
}

/// A usage row's `day` (`getUsageDayString`): a stored key, `Sep 09, 2026`,
/// that staging finds a day's rows by. Written in any other shape, the rows
/// already stored would not be found, and their usage staged twice.
pub fn usage_day_string(day: NaiveDate) -> String {
    day.format("%b %d, %Y").to_string()
}

/// A UTC day as the day reads name it: `2026-09-09`.
fn utc_date_key(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

/// The first moment of `day`, UTC.
pub fn start_of_day(day: NaiveDate) -> DateTime<Utc> {
    day.and_time(NaiveTime::MIN).and_utc()
}

/// The last moment of `day`, UTC, to the millisecond (`getEndOfDay`).
fn end_of_day(day: NaiveDate) -> DateTime<Utc> {
    start_of_day(day) + Duration::days(1) - Duration::milliseconds(1)
}

/// The lock a project's staging of `product` is written under
/// (`ProjectLimitLock.getLockKey`, `getTelemetryUsageStagingLockName`).
pub fn staging_lock_key(product: UsageProduct, project_id: Uuid) -> String {
    format!(
        "project-limit:telemetry-usage-staging-{}:{}",
        product.as_str(),
        project_id.hyphenated()
    )
}

/// A number ClickHouse answers, whichever way its JSON writes it: 64-bit
/// and wider sums come as strings.
fn json_number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
    .max(0.0)
}

/// A number as JavaScript writes it for PostgreSQL's `numeric`: every digit
/// it holds, never an exponent.
fn numeric_text(value: f64) -> String {
    format!("{value}")
}

/// Bytes as GB (`DiskSize.byteSizeToGB`).
pub fn bytes_to_gb(bytes: f64) -> f64 {
    bytes / 1024.0 / 1024.0 / 1024.0
}

/// The days of rows that do not say when they arrived, or how long they are
/// kept.
const DAYS_NOT_SAID: i64 = 0;

/// The days a row is kept, as it was stamped when it arrived, to the nearest
/// day; [`DAYS_NOT_SAID`] where it does not say.
const KEPT_IN_DAYS_SQL: &str = "if(toUnixTimestamp(createdAt) = 0 OR retentionDate <= createdAt, 0, intDiv(toUnixTimestamp(retentionDate) - toUnixTimestamp(createdAt) + 43200, 86400))";

/// The settings every usage read runs under: two minutes, failing past it.
fn usage_read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(USAGE_SCAN_MAX_EXECUTION_TIME_SECONDS),
        ..QuerySettings::default()
    }
}

/// What a read leaves out (`appendBilledRowsFilter`).
#[derive(Debug, Clone, Copy, Default)]
struct BilledRows<'a> {
    exclude_names: &'a [&'a str],
    exclude_entity_types: &'a [&'a str],
    attribute_filter: Option<AttributeFilter>,
}

impl BilledRows<'_> {
    /// The filter inside the WHERE, each value a parameter: a row of no type
    /// is compared as `''`, so it is always kept.
    fn append_to(&self, statement: &mut Statement) {
        if !self.exclude_names.is_empty() {
            statement.push_sql(" AND name NOT IN ");
            statement.push_param(ChParamType::ArrayString, text_array(self.exclude_names));
        }
        if !self.exclude_entity_types.is_empty() {
            statement.push_sql(" AND ifNull(primaryEntityType, '') NOT IN ");
            statement.push_param(
                ChParamType::ArrayString,
                text_array(self.exclude_entity_types),
            );
        }
        if let Some(filter) = self.attribute_filter {
            statement.push_sql(" AND attributes[");
            statement.push_param(ChParamType::String, filter.key);
            statement.push_sql(if filter.is_equal { "] = " } else { "] != " });
            statement.push_param(ChParamType::String, filter.value);
        }
    }
}

fn text_array(values: &[&str]) -> String {
    let owned: Vec<String> = values.iter().map(|value| (*value).to_string()).collect();
    to_array_text(&owned)
}

/// A read of `table`'s rows of `project_id` between `start` and `end`,
/// both included, from `select`.
fn window_read(
    database: &str,
    select: &str,
    table: UsageTable,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(select);
    statement.push_sql(" FROM ");
    statement.push_identifier(database);
    statement.push_sql(".");
    statement.push_identifier(table.table);
    statement.push_sql(" WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(&format!(" AND {} >= ", table.timestamp_column));
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    statement.push_sql(&format!(" AND {} <= ", table.timestamp_column));
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    statement
}

/// Stages telemetry usage rows into PostgreSQL from what ClickHouse holds.
#[derive(Debug, Clone, Copy)]
pub struct UsageStaging<'a> {
    /// Where the usage rows and the retentions are.
    pub pool: &'a PgPool,
    /// Where the telemetry is.
    pub clickhouse: &'a ClickHouseClient,
}

impl UsageStaging<'_> {
    /// Stages every day of the catch-up window at `now`, from `earliest_day`
    /// on, that has telemetry `product` bills and no usage row yet, oldest
    /// first, each at `cost` (`stageUnstagedDays`). A day that fails stays
    /// unstaged and the others still stage; the first failure is answered
    /// once they have. How many rows it wrote, else.
    pub async fn stage_unstaged_days(
        &self,
        project_id: Uuid,
        product: UsageProduct,
        earliest_day: Option<DateTime<Utc>>,
        cost: UsageCost,
        now: DateTime<Utc>,
    ) -> Result<u64, StagingError> {
        let usage_days: Vec<NaiveDate> = staging_window_days(now)
            .into_iter()
            .filter(|day| earliest_day.is_none_or(|earliest| start_of_day(*day) >= earliest))
            .collect();
        if usage_days.is_empty() {
            return Ok(0);
        }

        let day_strings: Vec<String> = usage_days.iter().copied().map(usage_day_string).collect();
        let staged: BTreeSet<String> = sqlx::query_scalar::<_, String>(STAGED_DAYS_SQL)
            .bind(project_id)
            .bind(product.as_str())
            .bind(&day_strings)
            .fetch_all(self.pool)
            .await?
            .into_iter()
            .collect();
        let unstaged: Vec<NaiveDate> = usage_days
            .into_iter()
            .filter(|day| !staged.contains(&usage_day_string(*day)))
            .collect();
        if unstaged.is_empty() {
            return Ok(0);
        }

        // Only the unstaged days: never the staged ones between them.
        let with_telemetry = self
            .days_with_telemetry(project_id, product, &unstaged)
            .await?;

        let mut written = 0;
        let mut first_failure: Option<StagingError> = None;
        for day in unstaged {
            if !with_telemetry.contains(&utc_date_key(day)) {
                continue;
            }
            match self
                .stage_usage_of_day(project_id, product, day, cost)
                .await
            {
                Ok(rows) => written += rows,
                Err(error) => {
                    tracing::error!(
                        "Failed to stage {product} usage of {} for project {project_id}; the next run retries it: {error}",
                        usage_day_string(day)
                    );
                    first_failure.get_or_insert(error);
                }
            }
        }
        match first_failure {
            Some(error) => Err(error),
            None => Ok(written),
        }
    }

    /// Which of `days`, as `YYYY-MM-DD`, the project has rows on that
    /// `product` bills, from the tables its scan reads with the same rows
    /// left out (`getDaysWithTelemetry`). A day whose rows are all ones
    /// billing leaves out has nothing to stage, and is not scanned.
    pub async fn days_with_telemetry(
        &self,
        project_id: Uuid,
        product: UsageProduct,
        days: &[NaiveDate],
    ) -> Result<BTreeSet<String>, StagingError> {
        let types = TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES;
        let typed = BilledRows {
            exclude_entity_types: types,
            ..BilledRows::default()
        };
        let reads: Vec<(UsageTable, BilledRows<'_>)> = match product {
            UsageProduct::Traces => vec![
                (SPAN_TABLE, typed),
                (
                    EXCEPTION_TABLE,
                    BilledRows {
                        attribute_filter: UsageProduct::Traces.billed_exceptions(),
                        ..typed
                    },
                ),
            ],
            UsageProduct::Logs => vec![
                (LOG_TABLE, typed),
                (
                    EXCEPTION_TABLE,
                    BilledRows {
                        attribute_filter: UsageProduct::Logs.billed_exceptions(),
                        ..typed
                    },
                ),
            ],
            UsageProduct::Metrics => vec![(
                METRIC_TABLE,
                BilledRows {
                    exclude_names: TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES,
                    ..typed
                },
            )],
            UsageProduct::SecurityEvents => vec![(SECURITY_EVENT_TABLE, typed)],
            UsageProduct::SessionReplay => vec![(RUM_SESSION_TABLE, typed)],
            UsageProduct::Profiles => vec![(PROFILE_TABLE, typed), (PROFILE_SAMPLE_TABLE, typed)],
        };
        let mut found = BTreeSet::new();
        for (table, billed) in reads {
            found.extend(self.days_with_rows(table, project_id, days, billed).await?);
        }
        Ok(found)
    }

    /// Which of `days` the project has a billed row of `table` on, each day
    /// asked by a read that stops at its first row, fifty to a statement
    /// (`getDaysWithRows`, `readFirstRows`).
    async fn days_with_rows(
        &self,
        table: UsageTable,
        project_id: Uuid,
        days: &[NaiveDate],
        billed: BilledRows<'_>,
    ) -> Result<BTreeSet<String>, StagingError> {
        let asked: BTreeSet<NaiveDate> = days.iter().copied().collect();
        let reads: Vec<Statement> = asked
            .iter()
            .map(|day| {
                let select = format!(
                    "SELECT toString(toDate({}, 'UTC')) AS day",
                    table.timestamp_column
                );
                let mut read = window_read(
                    self.clickhouse.database(),
                    &select,
                    table,
                    project_id,
                    start_of_day(*day),
                    end_of_day(*day),
                );
                billed.append_to(&mut read);
                read
            })
            .collect();

        let mut found = BTreeSet::new();
        for batch in reads.chunks(FIRST_ROW_READS_PER_STATEMENT) {
            let mut statement = Statement::from_sql("SELECT day FROM (");
            for (index, read) in batch.iter().enumerate() {
                statement.push_sql(if index == 0 { "(" } else { " UNION ALL (" });
                statement.append(read);
                statement.push_sql(" LIMIT 1)");
            }
            statement.push_sql(")");
            let rows = self
                .clickhouse
                .query_statement_json_values(&statement, &usage_read_settings())
                .await?;
            found.extend(
                rows.iter()
                    .filter_map(|row| row.get("day").and_then(Value::as_str))
                    .filter(|day| !day.is_empty())
                    .map(str::to_string),
            );
        }
        Ok(found)
    }

    /// One scan of `table`: each resource's rows of the window, and their
    /// bytes, by the days they are kept (`groupTelemetryUsageByService`).
    /// Resource types are left out after the scan, which reads each
    /// resource's type.
    async fn group_usage(
        &self,
        table: UsageTable,
        project_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        billed: BilledRows<'_>,
    ) -> Result<Vec<ScannedGroup>, StagingError> {
        let select = format!("SELECT primaryEntityId AS primaryEntityId, primaryEntityType AS primaryEntityType, {KEPT_IN_DAYS_SQL} AS keptInDays, count() AS rowCount, sum(byteSize(*)) AS estimatedBytes");
        let mut statement = window_read(
            self.clickhouse.database(),
            &select,
            table,
            project_id,
            start,
            end,
        );
        billed.append_to(&mut statement);
        statement.push_sql(" GROUP BY primaryEntityId, primaryEntityType, keptInDays");
        self.read_groups(&statement).await
    }

    /// Session replay's scan: the newest finalized header of each session
    /// that started in the window, its recorded `payloadBytes`, never the
    /// chunks (`groupSessionReplayUsageByEntity`).
    async fn group_session_replay_usage(
        &self,
        project_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<ScannedGroup>, StagingError> {
        let inner = window_read(
            self.clickhouse.database(),
            "SELECT projectId, sessionId, primaryEntityId, primaryEntityType, payloadBytes",
            RUM_SESSION_TABLE,
            project_id,
            start,
            end,
        );
        let mut statement = Statement::from_sql(
            "SELECT primaryEntityId AS primaryEntityId, primaryEntityType AS primaryEntityType, count() AS rowCount, sum(payloadBytes) AS estimatedBytes FROM (",
        );
        statement.append(&inner);
        statement.push_sql(
            " AND isFinalized = 1 ORDER BY version DESC LIMIT 1 BY projectId, sessionId) GROUP BY primaryEntityId, primaryEntityType",
        );
        self.read_groups(&statement).await
    }

    async fn read_groups(&self, statement: &Statement) -> Result<Vec<ScannedGroup>, StagingError> {
        let rows = self
            .clickhouse
            .query_statement_json_values(statement, &usage_read_settings())
            .await?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let primary_entity_id = row
                    .get("primaryEntityId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())?
                    .to_string();
                let primary_entity_type = row
                    .get("primaryEntityType")
                    .and_then(Value::as_str)
                    .filter(|kind| !kind.trim().is_empty())
                    .map(str::to_string);
                Some(ScannedGroup {
                    primary_entity_id,
                    primary_entity_type,
                    kept_in_days: json_number(row.get("keptInDays")) as i64,
                    row_count: json_number(row.get("rowCount")),
                    estimated_bytes: json_number(row.get("estimatedBytes")),
                })
            })
            .collect())
    }

    /// How many bytes of `product` each resource of the project sent between
    /// `start` and `end`, keyed by resource id (`getTelemetryUsageByResource`).
    /// Every resource that sent any is found - Services, hosts, clusters,
    /// the unattributed bucket - but OneUptime's own, never billed. A scan
    /// that fails fails the window: it is never taken for no usage.
    pub async fn usage_by_resource(
        &self,
        project_id: Uuid,
        product: UsageProduct,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<BTreeMap<String, ResourceUsage>, StagingError> {
        #[derive(Default)]
        struct Totals {
            primary_entity_type: Option<String>,
            bytes: f64,
            exception_bytes: f64,
            bytes_by_days: BTreeMap<i64, f64>,
        }

        let row_bytes = fallback_row_bytes(product);
        let exception_row_bytes = TELEMETRY_ROW_BYTES;
        let profile_sample_row_bytes = PROFILE_SAMPLE_ROW_BYTES;

        let mut totals: BTreeMap<String, Totals> = BTreeMap::new();
        let mut add = |groups: Vec<ScannedGroup>, fallback_row_bytes: f64, is_exceptions: bool| {
            for group in groups {
                let bytes = if group.estimated_bytes > 0.0 {
                    group.estimated_bytes
                } else {
                    group.row_count * fallback_row_bytes
                };
                let entry = totals.entry(group.primary_entity_id).or_default();
                entry.bytes += bytes;
                *entry.bytes_by_days.entry(group.kept_in_days).or_default() += bytes;
                if is_exceptions {
                    entry.exception_bytes += bytes;
                }
                if entry.primary_entity_type.is_none() {
                    entry.primary_entity_type = group.primary_entity_type;
                }
            }
        };

        let plain = BilledRows::default();
        match product {
            UsageProduct::Traces | UsageProduct::Logs => {
                let own_table = if product == UsageProduct::Traces {
                    SPAN_TABLE
                } else {
                    LOG_TABLE
                };
                add(
                    self.group_usage(own_table, project_id, start, end, plain)
                        .await?,
                    row_bytes,
                    false,
                );
                let exceptions = BilledRows {
                    attribute_filter: product.billed_exceptions(),
                    ..plain
                };
                add(
                    self.group_usage(EXCEPTION_TABLE, project_id, start, end, exceptions)
                        .await?,
                    exception_row_bytes,
                    true,
                );
            }
            UsageProduct::Metrics => {
                let names = BilledRows {
                    exclude_names: TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES,
                    ..plain
                };
                add(
                    self.group_usage(METRIC_TABLE, project_id, start, end, names)
                        .await?,
                    row_bytes,
                    false,
                );
            }
            UsageProduct::SecurityEvents => add(
                self.group_usage(SECURITY_EVENT_TABLE, project_id, start, end, plain)
                    .await?,
                row_bytes,
                false,
            ),
            UsageProduct::SessionReplay => add(
                self.group_session_replay_usage(project_id, start, end)
                    .await?,
                row_bytes,
                false,
            ),
            UsageProduct::Profiles => {
                add(
                    self.group_usage(PROFILE_TABLE, project_id, start, end, plain)
                        .await?,
                    row_bytes,
                    false,
                );
                add(
                    self.group_usage(PROFILE_SAMPLE_TABLE, project_id, start, end, plain)
                        .await?,
                    profile_sample_row_bytes,
                    false,
                );
            }
        }

        Ok(totals
            .into_iter()
            .filter(|(_, usage)| {
                !is_billing_excluded_entity_type(usage.primary_entity_type.as_deref())
            })
            .map(|(id, usage)| {
                let exception_bytes = product
                    .bills_exceptions()
                    .then(|| usage.exception_bytes.min(usage.bytes));
                (
                    id,
                    ResourceUsage {
                        primary_entity_type: usage
                            .primary_entity_type
                            .unwrap_or_else(|| "OpenTelemetry".to_string()),
                        bytes: usage.bytes,
                        exception_bytes,
                        bytes_by_days: usage.bytes_by_days,
                    },
                )
            })
            .collect())
    }

    /// Stages one UTC day of `product`: a row per resource that sent any,
    /// at `cost`, but the resources the day has a row for already
    /// (`stageUsageOfDay`). How many rows it wrote.
    pub async fn stage_usage_of_day(
        &self,
        project_id: Uuid,
        product: UsageProduct,
        day: NaiveDate,
        cost: UsageCost,
    ) -> Result<u64, StagingError> {
        let usage = self
            .usage_by_resource(project_id, product, start_of_day(day), end_of_day(day))
            .await?;
        if usage.is_empty() {
            return Ok(0);
        }

        let (retention_by_resource, default_retention) = if product == UsageProduct::SessionReplay {
            (
                self.session_replay_retention_map(project_id).await?,
                session_replay_retention_in_days(None),
            )
        } else {
            let limits = self.project_retention_limits(project_id).await?;
            (
                self.telemetry_retention_map(project_id, limits.effective_max)
                    .await?,
                limits.default_retention(),
            )
        };

        let mut rows = Vec::with_capacity(usage.len());
        for (resource_id, resource) in usage {
            let gb = bytes_to_gb(resource.bytes);
            if !gb.is_finite() || gb <= 0.0 {
                continue;
            }
            let entity_id = Uuid::parse_str(&resource_id)
                .map_err(|_| StagingError::BadResource(resource_id.clone()))?;
            let general_retention = retention_by_resource
                .get(&entity_id)
                .copied()
                .unwrap_or(default_retention);
            let (retention_in_days, total_cost_in_usd) =
                resource.retention_and_cost(product, cost, general_retention);
            let exception_gb = resource
                .exception_bytes
                .map(bytes_to_gb)
                .filter(|part| product.bills_exceptions() && part.is_finite())
                .map(|part| part.max(0.0).min(gb.max(0.0)));
            rows.push(StagedRow {
                primary_entity_id: entity_id,
                primary_entity_type: resource.primary_entity_type,
                data_ingested_in_gb: gb,
                exception_data_ingested_in_gb: exception_gb,
                retention_in_days,
                total_cost_in_usd,
            });
        }

        self.insert_unstaged_rows_of_day(project_id, product, day, rows)
            .await
    }

    /// Writes the rows of the resources the day has no row for yet, in one
    /// transaction holding the project's staging lock for `product`, and
    /// answers how many it wrote (`insertUnstagedRowsOfDay`).
    async fn insert_unstaged_rows_of_day(
        &self,
        project_id: Uuid,
        product: UsageProduct,
        day: NaiveDate,
        rows: Vec<StagedRow>,
    ) -> Result<u64, StagingError> {
        if rows.is_empty() {
            return Ok(0);
        }
        let day_string = usage_day_string(day);
        let mut transaction = self.pool.begin().await?;
        sqlx::query(LOCK_SQL)
            .bind(staging_lock_key(product, project_id))
            .execute(&mut *transaction)
            .await?;
        let staged: BTreeSet<Uuid> = sqlx::query_scalar::<_, Uuid>(STAGED_RESOURCES_OF_DAY_SQL)
            .bind(project_id)
            .bind(product.as_str())
            .bind(&day_string)
            .fetch_all(&mut *transaction)
            .await?
            .into_iter()
            .collect();
        let unstaged: Vec<StagedRow> = rows
            .into_iter()
            .filter(|row| !staged.contains(&row.primary_entity_id))
            .collect();

        let mut written = 0;
        for chunk in unstaged.chunks(INSERT_CHUNK_SIZE) {
            let ids: Vec<Uuid> = chunk.iter().map(|_| Uuid::new_v4()).collect();
            let entity_ids: Vec<Uuid> = chunk.iter().map(|row| row.primary_entity_id).collect();
            let entity_types: Vec<String> = chunk
                .iter()
                .map(|row| row.primary_entity_type.clone())
                .collect();
            let gbs: Vec<String> = chunk
                .iter()
                .map(|row| numeric_text(row.data_ingested_in_gb))
                .collect();
            let exception_gbs: Vec<Option<String>> = chunk
                .iter()
                .map(|row| row.exception_data_ingested_in_gb.map(numeric_text))
                .collect();
            let retentions: Vec<i32> = chunk
                .iter()
                .map(|row| i32::try_from(row.retention_in_days).unwrap_or(i32::MAX))
                .collect();
            let costs: Vec<String> = chunk
                .iter()
                .map(|row| numeric_text(row.total_cost_in_usd))
                .collect();
            written += sqlx::query(INSERT_ROWS_SQL)
                .bind(project_id)
                .bind(product.as_str())
                .bind(&day_string)
                .bind(start_of_day(day))
                .bind(&ids)
                .bind(&entity_ids)
                .bind(&entity_types)
                .bind(&gbs)
                .bind(&exception_gbs)
                .bind(&retentions)
                .bind(&costs)
                .execute(&mut *transaction)
                .await?
                .rows_affected();
        }
        transaction.commit().await?;
        Ok(written)
    }

    /// The project's retention default and maximum
    /// (`getProjectDefaultRetentionInDays`, `TelemetryRetentionLimits.getEffectiveProjectMax`).
    async fn project_retention_limits(
        &self,
        project_id: Uuid,
    ) -> Result<ProjectRetentionLimits, StagingError> {
        let server_max: Option<i64> =
            sqlx::query_scalar::<_, Option<i32>>(SERVER_RETENTION_LIMIT_SQL)
                .bind(GLOBAL_CONFIG_ID)
                .fetch_optional(self.pool)
                .await?
                .flatten()
                .map(i64::from)
                .filter(|days| *days >= 1);
        let project: Option<(Option<i32>, Option<i32>)> = sqlx::query_as(PROJECT_RETENTION_SQL)
            .bind(project_id)
            .fetch_optional(self.pool)
            .await?;
        let (default_days, project_max) = project.unwrap_or((None, None));
        Ok(ProjectRetentionLimits {
            default_in_days: default_days.map(i64::from),
            effective_max: effective_retention_max(
                server_max,
                project_max.map(i64::from).filter(|days| *days >= 0),
            ),
        })
    }

    /// Each resource of the project with a telemetry retention of its own,
    /// held to the project's maximum (`buildTelemetryRetentionMap`).
    async fn telemetry_retention_map(
        &self,
        project_id: Uuid,
        effective_max: Option<i64>,
    ) -> Result<HashMap<Uuid, i64>, StagingError> {
        let mut retention = HashMap::new();
        for (table, only_overrides) in RESOURCE_RETENTION_TABLES {
            let only = if only_overrides {
                r#" AND "retainTelemetryDataForDays" IS NOT NULL"#
            } else {
                ""
            };
            let sql = format!(
                r#"SELECT "_id", "retainTelemetryDataForDays" FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL{only}"#
            );
            let rows: Vec<(Uuid, Option<i32>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(project_id)
                .fetch_all(self.pool)
                .await?;
            for (id, days) in rows {
                if let Some(days) = days.filter(|days| *days != 0) {
                    retention.insert(id, clamp_retention(i64::from(days), effective_max));
                }
            }
        }
        Ok(retention)
    }

    /// Each RUM application of the project and the days its replays are
    /// kept (`buildSessionReplayRetentionMap`).
    async fn session_replay_retention_map(
        &self,
        project_id: Uuid,
    ) -> Result<HashMap<Uuid, i64>, StagingError> {
        let rows: Vec<(Uuid, Option<i32>)> = sqlx::query_as(SESSION_REPLAY_RETENTION_SQL)
            .bind(project_id)
            .fetch_all(self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(id, days)| (id, session_replay_retention_in_days(days.map(i64::from))))
            .collect())
    }
}

/// One resource's row of a day, not yet written.
#[derive(Debug, Clone, PartialEq)]
struct StagedRow {
    primary_entity_id: Uuid,
    primary_entity_type: String,
    data_ingested_in_gb: f64,
    exception_data_ingested_in_gb: Option<f64>,
    retention_in_days: i64,
    total_cost_in_usd: f64,
}

/// A project's retention default and the most any of its telemetry is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProjectRetentionLimits {
    default_in_days: Option<i64>,
    effective_max: Option<i64>,
}

impl ProjectRetentionLimits {
    /// The project's default, 15 days when it has none, held to its maximum.
    fn default_retention(&self) -> i64 {
        let days = self
            .default_in_days
            .filter(|days| *days != 0)
            .unwrap_or(DEFAULT_RETENTION_IN_DAYS);
        clamp_retention(days, self.effective_max)
    }
}

/// The most days a project's telemetry is kept: its own override where it
/// has one (0 for none at all), else the instance's
/// (`resolveEffectiveTelemetryRetentionMaximum`).
pub fn effective_retention_max(
    server_max: Option<i64>,
    project_override: Option<i64>,
) -> Option<i64> {
    match project_override {
        Some(days) => (days > 0).then_some(days),
        None => server_max.filter(|days| *days >= 1),
    }
}

/// `days`, held to `max` where there is one (`clampTelemetryRetentionDays`).
pub fn clamp_retention(days: i64, max: Option<i64>) -> i64 {
    match max {
        Some(max) if max > 0 => days.min(max),
        _ => days,
    }
}

/// The days an application's replays are kept: its own retention, else 7,
/// raised to the next one a replay may be kept for
/// (`getApplicationSessionReplayRetentionInDays`).
pub fn session_replay_retention_in_days(application_days: Option<i64>) -> i64 {
    let requested = application_days.unwrap_or(DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS);
    if requested <= 0 {
        return DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS;
    }
    SESSION_REPLAY_ALLOWED_RETENTION_DAYS
        .into_iter()
        .find(|allowed| requested <= *allowed)
        .unwrap_or(
            SESSION_REPLAY_ALLOWED_RETENTION_DAYS[SESSION_REPLAY_ALLOWED_RETENTION_DAYS.len() - 1],
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn the_window_is_the_week_before_today_oldest_first() {
        let now = Utc
            .with_ymd_and_hms(2026, 3, 2, 0, 30, 0)
            .single()
            .unwrap_or_default();
        let days: Vec<String> = staging_window_days(now)
            .into_iter()
            .map(utc_date_key)
            .collect();
        assert_eq!(
            days,
            [
                "2026-02-23",
                "2026-02-24",
                "2026-02-25",
                "2026-02-26",
                "2026-02-27",
                "2026-02-28",
                "2026-03-01"
            ]
        );
    }

    #[test]
    fn a_day_is_stored_as_node_wrote_it() {
        let day = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap_or_default();
        assert_eq!(usage_day_string(day), "Sep 09, 2026");
        assert_eq!(
            format_clickhouse_datetime64(end_of_day(day)),
            "2026-09-09 23:59:59.999000000"
        );
        assert_eq!(
            staging_lock_key(UsageProduct::SessionReplay, Uuid::nil()),
            "project-limit:telemetry-usage-staging-Session Replay:00000000-0000-0000-0000-000000000000"
        );
    }

    #[test]
    fn retention_is_held_to_the_project_maximum() {
        assert_eq!(effective_retention_max(Some(30), None), Some(30));
        assert_eq!(effective_retention_max(Some(30), Some(0)), None);
        assert_eq!(effective_retention_max(Some(30), Some(90)), Some(90));
        assert_eq!(effective_retention_max(None, None), None);
        assert_eq!(clamp_retention(60, Some(30)), 30);
        assert_eq!(clamp_retention(60, None), 60);
        let limits = ProjectRetentionLimits {
            default_in_days: None,
            effective_max: Some(10),
        };
        assert_eq!(limits.default_retention(), 10);
        let unlimited = ProjectRetentionLimits {
            default_in_days: Some(0),
            effective_max: None,
        };
        assert_eq!(unlimited.default_retention(), DEFAULT_RETENTION_IN_DAYS);
    }

    #[test]
    fn replays_are_kept_for_the_next_retention_a_replay_may_have() {
        assert_eq!(session_replay_retention_in_days(None), 7);
        assert_eq!(session_replay_retention_in_days(Some(1)), 1);
        assert_eq!(session_replay_retention_in_days(Some(10)), 14);
        assert_eq!(session_replay_retention_in_days(Some(365)), 90);
        assert_eq!(session_replay_retention_in_days(Some(0)), 7);
    }

    #[test]
    fn numbers_are_written_whole_for_numeric() {
        assert_eq!(
            numeric_text(1.0 / 1024.0 / 1024.0),
            "0.00000095367431640625"
        );
        assert_eq!(numeric_text(0.0), "0");
        assert_eq!(
            json_number(Some(&Value::String("12345678901234567890".into()))),
            12345678901234567890.0
        );
        assert_eq!(json_number(None), 0.0);
    }

    #[test]
    fn a_row_byte_size_does_not_count_falls_back_on_nodes_averages() {
        assert_eq!(fallback_row_bytes(UsageProduct::Logs), 1024.0);
        assert_eq!(fallback_row_bytes(UsageProduct::Profiles), 1024.0);
        assert_eq!(fallback_row_bytes(UsageProduct::SessionReplay), 49152.0);
        assert_eq!(fallback_row_bytes(UsageProduct::SecurityEvents), 2048.0);
    }

    #[test]
    fn staging_error_display_and_json_number_edge_cases() {
        let ch_err = StagingError::ClickHouse("timeout".to_string());
        assert!(ch_err.to_string().contains("ClickHouse: timeout"));
        let pg_err = StagingError::from(sqlx::Error::RowNotFound);
        assert!(pg_err.to_string().contains("PostgreSQL:"));
        let bad_res = StagingError::BadResource("not-a-uuid".to_string());
        assert!(bad_res.to_string().contains("not-a-uuid"));
        assert_eq!(json_number(Some(&Value::Bool(true))), 0.0);
        assert_eq!(json_number(Some(&serde_json::json!(-5))), 0.0);
        assert_eq!(json_number(Some(&serde_json::json!(42))), 42.0);
    }

    #[tokio::test]
    async fn staging_edge_paths_cover_empty_window_fallback_bytes_bad_resource_and_partial_day_error(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug)
               VALUES ($1, NOW(), NOW(), 1, 'StagingEdge', $2)"#,
        )
        .bind(project_id)
        .bind(format!("staging-edge-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        // Mock ClickHouse HTTP server:
        // - day discovery returns 2026-03-01 and 2026-02-28
        // - scan for 2026-02-28 returns a non-UUID primaryEntityId -> StagingError::BadResource
        // - scan for 2026-03-01 returns estimatedBytes = 0 with rowCount = 4 -> fallback_row_bytes!
        let valid_entity = Uuid::new_v4();
        let valid_entity_str = valid_entity.to_string();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let valid_id = valid_entity_str.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = if req.contains("SELECT day FROM") {
                        "{\"day\":\"2026-02-28\"}\n{\"day\":\"2026-03-01\"}\n".to_string()
                    } else if req.contains("2026-02-28") {
                        "{\"primaryEntityId\":\"not-a-uuid\",\"primaryEntityType\":\"Service\",\"rowCount\":2,\"estimatedBytes\":0}\n".to_string()
                    } else {
                        format!(
                            "{{\"primaryEntityId\":\"{valid_id}\",\"primaryEntityType\":\"\",\"rowCount\":4,\"estimatedBytes\":0}}\n"
                        )
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        let ch = ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new(format!("http://{addr}")))?;
        let staging = UsageStaging {
            pool: &pool,
            clickhouse: &ch,
        };
        let now = Utc
            .with_ymd_and_hms(2026, 3, 2, 12, 0, 0)
            .single()
            .ok_or("bad date")?;

        // 1. earliest_day after yesterday -> usage_days.is_empty() returns Ok(0).
        let empty = staging
            .stage_unstaged_days(
                project_id,
                UsageProduct::SecurityEvents,
                Some(now),
                UsageCost::Free,
                now,
            )
            .await?;
        assert_eq!(empty, 0);

        // 2. 2026-02-28 fails with BadResource, while 2026-03-01 still stages using fallback_row_bytes!
        let res = staging
            .stage_unstaged_days(
                project_id,
                UsageProduct::SecurityEvents,
                None,
                UsageCost::Free,
                now,
            )
            .await;
        assert!(matches!(res, Err(StagingError::BadResource(_))));

        // 2026-03-01 row WAS written despite 2026-02-28 failing!
        let staged_rows: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "TelemetryUsageBilling" WHERE "projectId" = $1 AND "day" = 'Mar 01, 2026'"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(staged_rows, 1);

        // 3. Re-running with earliest_day = 2026-03-01 finds all days already staged -> Ok(0).
        let march_1 = start_of_day(NaiveDate::from_ymd_opt(2026, 3, 1).ok_or("bad date")?);
        let already = staging
            .stage_unstaged_days(
                project_id,
                UsageProduct::SecurityEvents,
                Some(march_1),
                UsageCost::Free,
                now,
            )
            .await?;
        assert_eq!(already, 0);

        handle.abort();
        Ok(())
    }
}
