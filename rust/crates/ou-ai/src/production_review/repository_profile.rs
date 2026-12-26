//! WHAT PRODUCTION DOES WITH A REPOSITORY'S CODE, READ ONCE FOR ALL OF ITS PULL REQUESTS (Node's
//! `ProductionReviewRepositoryProfile`).
//!
//! A production review is unattended work that every push to every pull request starts, and
//! most of what it reads does not depend on the pull request at all: how busy each of the
//! repository's services is, the operations they serve, which operations run which code, where
//! their CPU time goes, and which of their recent deploys OneUptime suspects. So that is read
//! for the repository - over the last hour of traces and profiles, the last week of deploys -
//! kept for half an hour, and every review of the repository's pull requests in that time
//! matches its own change against the same reads.
//!
//! Every read is bounded and stands on its own: one that fails or takes too long leaves its
//! part out (`unread`), and the review says so, rather than fail the review or wait on it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::CacheBackend;
use ou_db_ch::statement::{ChParamType, Statement};
use ou_db_ch::{ClickHouseClient, QuerySettings, TimeoutOverflowMode};
use ou_db_pg::{DbError, InteractionProps};
use ou_telemetry::profile_frames::{frame_origin, FrameOrigin};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::limits::PRODUCTION_REVIEW_WINDOWS;
use super::report::ProductionReviewSection;
use crate::change_impact::{ChangeImpactVerdict, ChangeWindowStats, NewExceptionType};
use crate::code_fix::profile_evidence::{resolve_kind, share_of};
use crate::code_fix::telemetry_scope::ScopedService;
use crate::code_task::telemetry::TelemetryReads;
use crate::recent_changes::{
    check_impact, group_recorded_changes, ChangeFields, ChangeTelemetry, RecordedChange,
    IMPACT_CHECK_BUDGET, MAX_CHANGES_READ,
};

/// How long a repository's reads are kept (`REPOSITORY_PROFILE_CACHE_SECONDS`), and kept when
/// some failed (`PARTIAL_REPOSITORY_PROFILE_CACHE_SECONDS`).
pub const REPOSITORY_PROFILE_CACHE: Duration = Duration::from_secs(30 * 60);
pub const PARTIAL_REPOSITORY_PROFILE_CACHE: Duration = Duration::from_secs(5 * 60);

/// The longest one read may take before its part is left out
/// (`REPOSITORY_PROFILE_READ_TIMEOUT_MS`).
pub const REPOSITORY_PROFILE_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// The busiest operations of the repository's services read (`MAX_OPERATIONS_READ`).
pub const MAX_OPERATIONS_READ: u32 = 500;

/// Spans the code location sample reads, and the groups it keeps
/// (`CODE_LOCATION_SAMPLE_SIZE`, `MAX_CODE_LOCATIONS`).
pub const CODE_LOCATION_SAMPLE_SIZE: u32 = 20_000;
pub const MAX_CODE_LOCATIONS: u32 = 500;

/// The busiest services whose profiles are read, and their functions kept
/// (`MAX_PROFILED_SERVICES`, `MAX_FUNCTIONS_PER_SERVICE`).
pub const MAX_PROFILED_SERVICES: usize = 5;
pub const MAX_FUNCTIONS_PER_SERVICE: usize = 150;

/// The functions of a service's profile read before its own are picked out.
const FUNCTION_LIST_LIMIT: u32 = 500;

/// The cache namespace a repository's reads are kept under (`CACHE_NAMESPACE`).
const CACHE_NAMESPACE: &str = "production-review-repository";

/// The attributes a span names the file of its code by, old and new
/// (`CODE_FILE_PATH_ATTRIBUTE_KEYS`), and its function (`CODE_FUNCTION_ATTRIBUTE_KEYS`).
const CODE_FILE_PATH_KEYS: [&str; 2] = ["code.filepath", "code.file.path"];
const CODE_FUNCTION_KEYS: [&str; 2] = ["code.function", "code.function.name"];

/// The time limit of the code location sample (`CODE_LOCATION_SAMPLE_TIME_LIMIT_IN_SECONDS`).
const CODE_LOCATION_SAMPLE_TIME_LIMIT_SECONDS: u32 = 20;

/// The time limit of the traffic read, and the share of it a cut-short read is taken for
/// (`LATENCY_PROFILE_MAX_EXECUTION_SECONDS`, `LATENCY_PROFILE_PARTIAL_ELAPSED_RATIO`).
const LATENCY_PROFILE_MAX_EXECUTION_SECONDS: u32 = 45;
const LATENCY_PROFILE_PARTIAL_ELAPSED_RATIO: f64 = 0.9;

/// The time limit of an interactive read of spans (`INTERACTIVE_READ_TIME_LIMIT`).
const INTERACTIVE_READ_TIME_LIMIT_SECONDS: u32 = 45;

/// How busy one service is (`ServiceTraffic`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceTraffic {
    pub service_id: Uuid,
    /// Spans in the traces window.
    pub count: u64,
    pub p99_ms: f64,
}

/// One operation of a service (`ServiceOperation`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceOperation {
    pub service_id: Uuid,
    pub name: String,
    pub count: u64,
    pub error_count: u64,
    pub p95_ms: f64,
}

/// Which code an operation runs (`CodeLocation`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeLocation {
    pub service_id: Uuid,
    /// The operation (span name) the code runs in.
    pub name: String,
    pub file_path: String,
    pub function_name: String,
    pub count: u64,
}

/// One function of a service's own code in its profile (`ProfiledFunction`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfiledFunction {
    pub service_id: Uuid,
    pub function_name: String,
    pub file_name: String,
    pub total_percent: f64,
    pub self_percent: f64,
    /// What the profile measures: "CPU time".
    pub kind: String,
}

/// A deploy of a service OneUptime suspects (`SuspectDeploy`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuspectDeploy {
    pub service_id: Uuid,
    /// When, as an ISO time.
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// What got worse after it.
    pub impact: String,
}

/// What production does with a repository's code (`RepositoryProductionProfile`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryProductionProfile {
    /// When it was read, as an ISO time.
    pub read_at: String,
    pub traffic: Vec<ServiceTraffic>,
    pub operations: Vec<ServiceOperation>,
    pub code_locations: Vec<CodeLocation>,
    pub functions: Vec<ProfiledFunction>,
    pub suspect_deploys: Vec<SuspectDeploy>,
    /// The parts that could not be read.
    pub unread: Vec<ProductionReviewSection>,
}

/// What a repository's profile is read from: its services' spans, profiles and change events.
#[async_trait]
pub trait RepositoryReads: ChangeTelemetry {
    /// Spans and p99 of each service over the window (`readTraffic`): an error when the read
    /// was cut short, since a partial answer is no answer.
    async fn traffic(
        &self,
        project_id: Uuid,
        service_ids: &[Uuid],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<ServiceTraffic>, String>;

    /// The busiest operations of the services, with their errors and p95 (`readOperations`).
    async fn operations(
        &self,
        project_id: Uuid,
        service_ids: &[Uuid],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<ServiceOperation>, String>;

    /// Which operations run which code, from spans that say (`readCodeLocations`).
    async fn code_locations(
        &self,
        project_id: Uuid,
        service_ids: &[Uuid],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<CodeLocation>, String>;

    /// The functions of one service's own code its profiles spend time in, with their share of
    /// the window, the busiest first; none when it has no profile in the window.
    async fn functions(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<ProfiledFunction>, String>;

    /// The change events of the services in the window, the latest first, at most
    /// [`MAX_CHANGES_READ`].
    async fn changes(
        &self,
        project_id: Uuid,
        service_ids: &[Uuid],
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Result<Vec<RecordedChange>, String>;
}

/// A read that may fail or run out of time (`readWithin`): its part, or none.
async fn read_within<T>(
    section: &str,
    timeout: Duration,
    read: impl std::future::Future<Output = Result<T, String>>,
) -> Option<T> {
    match tokio::time::timeout(timeout, read).await {
        Ok(Ok(value)) => Some(value),
        Ok(Err(error)) => {
            tracing::warn!("Production review: could not read {section} for a repository: {error}");
            None
        }
        Err(_) => {
            tracing::warn!(
                "Production review: could not read {section} for a repository: the read took too long"
            );
            None
        }
    }
}

/// The services' ids, sorted (`lowerIds`).
fn sorted_ids(services: &[ScopedService]) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = services.iter().map(|service| service.id).collect();
    ids.sort_by_key(ToString::to_string);
    ids
}

/// The key a repository's reads are kept by (`getCacheKey`): per repository and per set of
/// services, so a repository whose services change is read again.
pub fn cache_key(project_id: Uuid, code_repository_id: Uuid, services: &[ScopedService]) -> String {
    let ids: Vec<String> = sorted_ids(services)
        .iter()
        .map(ToString::to_string)
        .collect();
    let digest = hex::encode(Sha256::digest(ids.join(",").as_bytes()));
    let services = digest.get(..16).unwrap_or(&digest);
    format!("{project_id}:{code_repository_id}:{services}")
}

/// The services, busiest first; those with no traffic keep their order last (`busiest`).
pub fn busiest(service_ids: &[Uuid], traffic: &[ServiceTraffic]) -> Vec<Uuid> {
    let counts: HashMap<Uuid, u64> = traffic
        .iter()
        .map(|entry| (entry.service_id, entry.count))
        .collect();
    let mut sorted = service_ids.to_vec();
    sorted.sort_by_key(|id| std::cmp::Reverse(counts.get(id).copied().unwrap_or(0)));
    sorted
}

/// A time as the profile and the review write it.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A repository's production profile, kept for a while (Node's
/// `ProductionReviewRepositoryProfile`).
pub struct RepositoryProfile {
    reads: Arc<dyn RepositoryReads>,
    cache: Option<Arc<dyn CacheBackend>>,
    /// How long one read may take ([`REPOSITORY_PROFILE_READ_TIMEOUT`]).
    read_timeout: Duration,
}

/// Nothing of the reads is printed.
impl std::fmt::Debug for RepositoryProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepositoryProfile")
            .field("cached", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl RepositoryProfile {
    /// A profile read with `reads`, kept in `cache` when there is one.
    pub fn new(reads: Arc<dyn RepositoryReads>, cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self {
            reads,
            cache,
            read_timeout: REPOSITORY_PROFILE_READ_TIMEOUT,
        }
    }

    /// The repository's reads, from the cache while they are fresh (`get`).
    pub async fn get(
        &self,
        project_id: Uuid,
        code_repository_id: Uuid,
        services: &[ScopedService],
    ) -> RepositoryProductionProfile {
        let key = format!(
            "{CACHE_NAMESPACE}:{}",
            cache_key(project_id, code_repository_id, services)
        );
        if let Some(cache) = &self.cache {
            match cache.get(&key).await {
                Ok(Some(text)) => {
                    if let Ok(profile) = serde_json::from_str::<RepositoryProductionProfile>(&text)
                    {
                        return profile;
                    }
                }
                Ok(None) => {}
                Err(error) => tracing::debug!(
                    "Production review: could not read a repository's cached reads: {error}"
                ),
            }
        }
        let profile = self.read(project_id, services, Utc::now()).await;
        if let Some(cache) = &self.cache {
            let keep_for = if profile.unread.is_empty() {
                REPOSITORY_PROFILE_CACHE
            } else {
                PARTIAL_REPOSITORY_PROFILE_CACHE
            };
            match serde_json::to_string(&profile) {
                Ok(text) => {
                    if let Err(error) = cache.set(&key, text, keep_for).await {
                        tracing::debug!(
                            "Production review: could not keep a repository's reads: {error}"
                        );
                    }
                }
                Err(error) => tracing::debug!(
                    "Production review: could not keep a repository's reads: {error}"
                ),
            }
        }
        profile
    }

    /// Every read, at once, each on its own (`read`).
    pub async fn read(
        &self,
        project_id: Uuid,
        services: &[ScopedService],
        now: DateTime<Utc>,
    ) -> RepositoryProductionProfile {
        let service_ids = sorted_ids(services);
        if service_ids.is_empty() {
            return RepositoryProductionProfile {
                read_at: iso(now),
                traffic: Vec::new(),
                operations: Vec::new(),
                code_locations: Vec::new(),
                functions: Vec::new(),
                suspect_deploys: Vec::new(),
                unread: Vec::new(),
            };
        }
        let traces_start = now - chrono::Duration::hours(PRODUCTION_REVIEW_WINDOWS.traces_hours);
        let (reads, timeout) = (self.reads.as_ref(), self.read_timeout);
        let (traffic, operations, code_locations, suspect_deploys) = tokio::join!(
            read_within(
                "traffic",
                timeout,
                reads.traffic(project_id, &service_ids, traces_start, now)
            ),
            read_within(
                "operations",
                timeout,
                reads.operations(project_id, &service_ids, traces_start, now)
            ),
            read_within(
                "code locations",
                timeout,
                reads.code_locations(project_id, &service_ids, traces_start, now)
            ),
            read_within(
                "deploys",
                timeout,
                self.read_suspect_deploys(project_id, &service_ids, now)
            ),
        );
        // The busiest services' profiles: their traffic says which they are.
        let profiled: Vec<Uuid> = busiest(&service_ids, traffic.as_deref().unwrap_or_default())
            .into_iter()
            .take(MAX_PROFILED_SERVICES)
            .collect();
        let profiles_start =
            now - chrono::Duration::hours(PRODUCTION_REVIEW_WINDOWS.profiles_hours);
        let functions = read_within("profiles", timeout, async {
            let mut functions = Vec::new();
            for service_id in &profiled {
                functions.extend(
                    reads
                        .functions(project_id, *service_id, profiles_start, now)
                        .await?,
                );
            }
            Ok(functions)
        })
        .await;
        let mut unread = Vec::new();
        if traffic.is_none() {
            unread.push(ProductionReviewSection::Services);
        }
        if operations.is_none() || code_locations.is_none() {
            unread.push(ProductionReviewSection::Operations);
        }
        if functions.is_none() {
            unread.push(ProductionReviewSection::Profiles);
        }
        if suspect_deploys.is_none() {
            unread.push(ProductionReviewSection::Deploys);
        }
        RepositoryProductionProfile {
            read_at: iso(now),
            traffic: traffic.unwrap_or_default(),
            operations: operations.unwrap_or_default(),
            code_locations: code_locations.unwrap_or_default(),
            functions: functions.unwrap_or_default(),
            suspect_deploys: suspect_deploys.unwrap_or_default(),
            unread,
        }
    }

    /// The services' deploys and other changes in the deploys window that OneUptime suspects
    /// (`readSuspectDeploys`): their error rate, latency or exceptions measurably got worse in
    /// the half hour after ([`check_impact`], as the code agent's `recent_deploys` reads them).
    async fn read_suspect_deploys(
        &self,
        project_id: Uuid,
        service_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Vec<SuspectDeploy>, String> {
        let since = now - chrono::Duration::days(PRODUCTION_REVIEW_WINDOWS.deploys_days);
        let recorded = self
            .reads
            .changes(project_id, service_ids, since, now)
            .await?;
        // One deploy's events folded into one change, the latest first.
        let mut changes = group_recorded_changes(&recorded);
        changes.reverse();
        let telemetry: Arc<dyn ChangeTelemetry> = self.reads.clone();
        check_impact(
            telemetry,
            project_id,
            &mut changes,
            now,
            IMPACT_CHECK_BUDGET,
        )
        .await;
        Ok(changes
            .into_iter()
            .filter_map(|change| {
                let impact = change.impact?;
                let service_id = change.service_id?;
                (impact.verdict == ChangeImpactVerdict::Suspect).then(|| SuspectDeploy {
                    service_id,
                    at: iso(change.time),
                    version: change.fields.version.or(change.fields.commit_sha),
                    impact: impact.reasons.join("; "),
                })
            })
            .collect())
    }
}

/// The repository's reads on ClickHouse (spans, change events, exceptions), PostgreSQL
/// (exception groups) and the Profiler's own reads (profiles), as OneUptime itself, held to the
/// project.
#[derive(Clone)]
pub struct ClickHouseRepositoryReads {
    clickhouse: ClickHouseClient,
    pool: PgPool,
    profiles: Option<Arc<dyn TelemetryReads>>,
}

/// Nothing of the stores is printed.
impl std::fmt::Debug for ClickHouseRepositoryReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseRepositoryReads")
            .field("reads_profiles", &self.profiles.is_some())
            .finish_non_exhaustive()
    }
}

/// A time as ClickHouse reads a `DateTime64(9)` parameter.
fn clickhouse_time(at: DateTime<Utc>) -> String {
    ou_db_ch::format_clickhouse_datetime64(at)
}

/// ` AND primaryEntityId IN (...)` (`TelemetryReadScope.appendServiceFilter`).
fn push_services(statement: &mut Statement, service_ids: &[Uuid]) {
    if service_ids.is_empty() {
        return;
    }
    statement.push_sql(" AND primaryEntityId IN (");
    for (index, id) in service_ids.iter().enumerate() {
        if index > 0 {
            statement.push_sql(", ");
        }
        statement.push_param(ChParamType::String, id.to_string());
    }
    statement.push_sql(")");
}

/// The rows of the services themselves: a host's, a cluster's or a monitor's keep theirs under
/// the same column (`primaryEntityTypeIsService`).
const SERVICES_ONLY: &str =
    " AND (assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry') AND isNotNull(primaryEntityType))";

/// A number ClickHouse wrote, as a number or as text.
fn number(row: &Value, key: &str) -> f64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
    .max(0.0)
}

/// A count ClickHouse wrote.
fn count(row: &Value, key: &str) -> u64 {
    number(row, key) as u64
}

/// A text ClickHouse wrote.
fn text(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// A service's id as a row names it.
fn service_of(row: &Value, key: &str) -> Option<Uuid> {
    Uuid::parse_str(text(row, key).trim()).ok()
}

/// Rounded to two places, as `Math.round(x * 100) / 100` rounds.
fn two_places(value: f64) -> f64 {
    (value * 100.0 + 0.5).floor() / 100.0
}

impl ClickHouseRepositoryReads {
    /// Reads on `clickhouse` and `pool`, and the profiles through `profiles` when given.
    pub fn new(
        clickhouse: ClickHouseClient,
        pool: PgPool,
        profiles: Option<Arc<dyn TelemetryReads>>,
    ) -> Self {
        Self {
            clickhouse,
            pool,
            profiles,
        }
    }

    async fn rows(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
    ) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_rows::<Value>(statement, settings)
            .await
            .map_err(|error| error.to_string())
    }

    /// `getAnalyticsTable` grouped by `group_by`, of the services' spans in the window.
    fn analytics_table(
        project_id: Uuid,
        service_ids: &[Uuid],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        by_name: bool,
        limit: u32,
    ) -> Statement {
        let mut statement = Statement::new();
        statement
            .push_sql(
                "SELECT count() AS cnt, countIf(statusCode = 2) AS err_cnt, \
                 quantile(0.95)(durationUnixNano) / 1000000 AS p95_ms, \
                 quantile(0.99)(durationUnixNano) / 1000000 AS p99_ms, \
                 toString(primaryEntityId) AS g0",
            )
            .push_sql(if by_name {
                ", toString(name) AS g1"
            } else {
                ""
            })
            .push_sql(" FROM SpanItemV3 WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND startTime >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(" AND startTime <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(end))
            .push_sql(" AND retentionDate >= now()")
            .push_sql(SERVICES_ONLY);
        push_services(&mut statement, service_ids);
        statement
            .push_sql(if by_name {
                " GROUP BY g0, g1"
            } else {
                " GROUP BY g0"
            })
            .push_sql(" ORDER BY cnt DESC LIMIT ")
            .push_param(ChParamType::UInt64, limit.to_string());
        statement
    }

    fn interactive() -> QuerySettings {
        QuerySettings {
            max_execution_time_secs: Some(INTERACTIVE_READ_TIME_LIMIT_SECONDS),
            bound_scan_memory: true,
            ..QuerySettings::default()
        }
    }
}

#[async_trait]
impl ChangeTelemetry for ClickHouseRepositoryReads {
    async fn window_stats(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<ChangeWindowStats, String> {
        let spans = Self::analytics_table(project_id, &[service_id], start, end, false, 1);
        let mut exceptions = Statement::new();
        exceptions
            .push_sql("SELECT count() AS cnt FROM ExceptionItemV3 WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND primaryEntityId = ")
            .push_param(ChParamType::String, service_id.to_string())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(" AND time <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(end));
        let settings = Self::interactive();
        let (spans, exceptions) = tokio::join!(
            self.rows(&spans, &settings),
            self.rows(&exceptions, &settings)
        );
        let spans = spans?;
        let span = spans.first();
        Ok(ChangeWindowStats {
            duration_minutes: (end - start).num_milliseconds().max(0) as f64 / 60_000.0,
            span_count: span.map_or(0, |row| count(row, "cnt")),
            error_span_count: span.map_or(0, |row| count(row, "err_cnt")),
            p99_ms: span.map_or(0.0, |row| number(row, "p99_ms")),
            exception_count: exceptions?.first().map_or(0, |row| count(row, "cnt")),
        })
    }

    async fn new_exception_types(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        version: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<NewExceptionType>, String> {
        read_new_exception_types(&self.pool, project_id, service_id, version, from, to).await
    }
}

/// The exception types of a service first seen in `version`, first seen between `from` and `to`,
/// without those merged into another one (`RecentChangesContext.readNewExceptionTypes`).
pub(crate) async fn read_new_exception_types(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
    version: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<NewExceptionType>, String> {
    let rows = sqlx::query(
        r#"SELECT "exceptionType", "message", "occuranceCount", "stackTrace"
           FROM "TelemetryException"
           WHERE "projectId" = $1 AND "primaryEntityId" = $2 AND "firstSeenInRelease" = $3
             AND "firstSeenAt" >= $4 AND "firstSeenAt" <= $5 AND "deletedAt" IS NULL
             AND "mergedIntoTelemetryExceptionId" IS NULL
             AND "formerFingerprintOfTelemetryExceptionId" IS NULL
           ORDER BY "occuranceCount" DESC NULLS LAST
           LIMIT 5"#,
    )
    .bind(project_id)
    .bind(service_id)
    .bind(version)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    rows.iter()
        .map(|row| {
            let text = |column: &str| {
                row.try_get::<Option<String>, _>(column)
                    .map(Option::unwrap_or_default)
            };
            Ok(NewExceptionType {
                exception_type: text("exceptionType")?,
                message: text("message")?,
                occurrence_count: row
                    .try_get::<Option<i32>, _>("occuranceCount")?
                    .unwrap_or(0)
                    .max(0) as u64,
                stack_trace: row
                    .try_get::<Option<String>, _>("stackTrace")?
                    .filter(|trace| !trace.is_empty()),
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(|error| error.to_string())
}

#[async_trait]
impl RepositoryReads for ClickHouseRepositoryReads {
    async fn traffic(
        &self,
        project_id: Uuid,
        service_ids: &[Uuid],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<ServiceTraffic>, String> {
        // Written so the per-minute projection answers it (`getServiceLatencyProfile`): the
        // time on the projection's key, the aggregates its own, no retention filter.
        let mut statement = Statement::new();
        statement
            .push_sql(
                "SELECT primaryEntityId, count() AS cnt, quantile(0.99)(durationUnixNano) AS p99_ns \
                 FROM SpanItemV3 WHERE projectId = ",
            )
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND toStartOfMinute(startTime) >= toStartOfMinute(")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(") AND toStartOfMinute(startTime) < toStartOfMinute(")
            .push_param(ChParamType::DateTime64, clickhouse_time(end))
            .push_sql(")");
        push_services(&mut statement, service_ids);
        statement
            .push_sql(" GROUP BY primaryEntityId ORDER BY cnt DESC LIMIT ")
            .push_param(ChParamType::UInt64, service_ids.len().to_string());
        let settings = QuerySettings {
            max_execution_time_secs: Some(LATENCY_PROFILE_MAX_EXECUTION_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Break),
            ..QuerySettings::default()
        };
        let started = std::time::Instant::now();
        let rows = self.rows(&statement, &settings).await?;
        // A read that ran to its time limit may hold part of the counts only.
        if started.elapsed().as_secs_f64()
            >= f64::from(LATENCY_PROFILE_MAX_EXECUTION_SECONDS)
                * LATENCY_PROFILE_PARTIAL_ELAPSED_RATIO
        {
            return Err("the traffic read was cut short".to_string());
        }
        Ok(rows
            .iter()
            .filter_map(|row| {
                Some(ServiceTraffic {
                    service_id: service_of(row, "primaryEntityId")?,
                    count: count(row, "cnt"),
                    p99_ms: two_places(number(row, "p99_ns") / 1_000_000.0),
                })
            })
            .collect())
    }

    async fn operations(
        &self,
        project_id: Uuid,
        service_ids: &[Uuid],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<ServiceOperation>, String> {
        let statement = Self::analytics_table(
            project_id,
            service_ids,
            start,
            end,
            true,
            MAX_OPERATIONS_READ,
        );
        let rows = self.rows(&statement, &Self::interactive()).await?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let name = text(row, "g1");
                (!name.is_empty()).then_some(())?;
                Some(ServiceOperation {
                    service_id: service_of(row, "g0")?,
                    name,
                    count: count(row, "cnt"),
                    error_count: count(row, "err_cnt"),
                    p95_ms: two_places(number(row, "p95_ms")),
                })
            })
            .collect())
    }

    async fn code_locations(
        &self,
        project_id: Uuid,
        service_ids: &[Uuid],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<CodeLocation>, String> {
        if service_ids.is_empty() {
            return Ok(Vec::new());
        }
        let [old_file, new_file] = CODE_FILE_PATH_KEYS;
        let [old_function, new_function] = CODE_FUNCTION_KEYS;
        let mut statement = Statement::new();
        statement.push_sql(
            "SELECT serviceId, name, f1, f2, fn1, fn2, count() AS cnt FROM \
             (SELECT toString(primaryEntityId) AS serviceId, name, attributes[",
        );
        statement
            .push_param(ChParamType::String, old_file)
            .push_sql("] AS f1, attributes[")
            .push_param(ChParamType::String, new_file)
            .push_sql("] AS f2, attributes[")
            .push_param(ChParamType::String, old_function)
            .push_sql("] AS fn1, attributes[")
            .push_param(ChParamType::String, new_function)
            .push_sql("] AS fn2 FROM SpanItemV3 WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND startTime >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(" AND startTime <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(end))
            .push_sql(" AND (has(attributeKeys, ")
            .push_param(ChParamType::String, old_file)
            .push_sql(") OR has(attributeKeys, ")
            .push_param(ChParamType::String, new_file)
            .push_sql(") OR has(attributeKeys, ")
            .push_param(ChParamType::String, old_function)
            .push_sql(") OR has(attributeKeys, ")
            .push_param(ChParamType::String, new_function)
            .push_sql("))");
        push_services(&mut statement, service_ids);
        statement
            .push_sql(" AND retentionDate >= now() LIMIT ")
            .push_param(ChParamType::UInt64, CODE_LOCATION_SAMPLE_SIZE.to_string())
            .push_sql(") GROUP BY serviceId, name, f1, f2, fn1, fn2 ORDER BY cnt DESC LIMIT ")
            .push_param(ChParamType::UInt64, MAX_CODE_LOCATIONS.to_string());
        let settings = QuerySettings {
            max_execution_time_secs: Some(CODE_LOCATION_SAMPLE_TIME_LIMIT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            bound_scan_memory: true,
            ..QuerySettings::default()
        };
        let rows = self.rows(&statement, &settings).await?;
        let first_of = |row: &Value, keys: [&str; 2]| {
            keys.iter()
                .map(|key| text(row, key))
                .find(|value| !value.is_empty())
                .unwrap_or_default()
        };
        Ok(rows
            .iter()
            .filter_map(|row| {
                let location = CodeLocation {
                    service_id: service_of(row, "serviceId")?,
                    name: text(row, "name"),
                    file_path: first_of(row, ["f1", "f2"]),
                    function_name: first_of(row, ["fn1", "fn2"]),
                    count: count(row, "cnt"),
                };
                (!location.name.is_empty()
                    && (!location.file_path.is_empty() || !location.function_name.is_empty()))
                .then_some(location)
            })
            .collect())
    }

    async fn functions(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<ProfiledFunction>, String> {
        let Some(profiles) = &self.profiles else {
            return Err("this server reads no profiles".to_string());
        };
        let props = InteractionProps::root().pinned_to_tenant(&project_id.to_string());
        let mut scope = Map::from_iter([
            ("serviceIds".to_string(), json!([service_id.to_string()])),
            ("startTime".to_string(), json!(iso(start))),
            ("endTime".to_string(), json!(iso(end))),
        ]);
        let types = profiles
            .profile_types(&props, project_id, &Value::Object(scope.clone()))
            .await
            .map_err(|error: DbError| error.to_string())?;
        let activity: Vec<Map<String, Value>> = types
            .get("profileTypes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .cloned()
            .collect();
        let Some(kind) = resolve_kind(&activity, None) else {
            return Ok(Vec::new());
        };
        scope.insert("profileTypes".to_string(), json!(kind.types));
        scope.insert("limit".to_string(), json!(FUNCTION_LIST_LIMIT));
        scope.insert("sortBy".to_string(), json!("totalValue"));
        let list = profiles
            .function_list(&props, project_id, &Value::Object(scope))
            .await
            .map_err(|error: DbError| error.to_string())?;
        let window_total = number(&list, "windowTotal");
        if window_total <= 0.0 {
            return Ok(Vec::new());
        }
        let kind_name = kind.describe();
        Ok(list
            .get("functions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|item| {
                let (file, function) = (text(item, "fileName"), text(item, "functionName"));
                !file.is_empty()
                    && !function.is_empty()
                    && frame_origin(&file, &function, &text(item, "frameType")) == FrameOrigin::Own
            })
            .take(MAX_FUNCTIONS_PER_SERVICE)
            .map(|item| ProfiledFunction {
                service_id,
                function_name: text(item, "functionName"),
                file_name: text(item, "fileName"),
                total_percent: share_of(number(item, "totalValue"), window_total),
                self_percent: share_of(number(item, "selfValue"), window_total),
                kind: kind_name.clone(),
            })
            .collect())
    }

    async fn changes(
        &self,
        project_id: Uuid,
        service_ids: &[Uuid],
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Result<Vec<RecordedChange>, String> {
        let mut statement = Statement::new();
        statement
            .push_sql(
                "SELECT _id, time, eventType, title, primaryEntityId, attributes \
                 FROM ChangeEventV1 WHERE projectId = ",
            )
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(since))
            .push_sql(" AND time <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(until));
        push_services(&mut statement, service_ids);
        statement
            .push_sql(" ORDER BY time DESC LIMIT ")
            .push_param(ChParamType::UInt64, MAX_CHANGES_READ.to_string());
        let rows = self.rows(&statement, &Self::interactive()).await?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                // A change with no time is not one (`toRecordedChange`).
                let time = ou_db_ch::parse_datetime_value(row.get("time")?).ok()?;
                let attributes = row
                    .get("attributes")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let event_type = text(row, "eventType");
                Some(RecordedChange {
                    id: text(row, "_id"),
                    time,
                    event_type: if event_type.is_empty() {
                        "change".to_string()
                    } else {
                        event_type
                    },
                    title: text(row, "title"),
                    service_id: service_of(row, "primaryEntityId"),
                    fields: ChangeFields::read(&attributes),
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ou_cache::LocalCacheBackend;
    use parking_lot::Mutex;

    use super::*;

    const PROJECT: Uuid = Uuid::from_u128(0x7f809102_1111_4222_8333_444455556666);
    const REPOSITORY: Uuid = Uuid::from_u128(0x7f809102_2222_4222_8333_444455556666);
    const BUSY: Uuid = Uuid::from_u128(0x7f809102_aaaa_4222_8333_444455556666);
    const QUIET: Uuid = Uuid::from_u128(0x7f809102_bbbb_4222_8333_444455556666);

    fn service(id: Uuid) -> ScopedService {
        ScopedService {
            id,
            name: id.to_string(),
            method: "name-match",
            evidence: String::new(),
            path_in_repository: None,
        }
    }

    /// Reads of the test's own, and what they were asked.
    #[derive(Default)]
    struct Reads {
        fail_traffic: bool,
        slow_operations: bool,
        changes: Vec<RecordedChange>,
        traffic_reads: AtomicUsize,
        functions_asked: Mutex<Vec<Uuid>>,
        samples: AtomicUsize,
    }

    #[async_trait]
    impl ChangeTelemetry for Reads {
        async fn window_stats(
            &self,
            _project_id: Uuid,
            _service_id: Uuid,
            start: DateTime<Utc>,
            end: DateTime<Utc>,
        ) -> Result<ChangeWindowStats, String> {
            // Failing spans jump after the change.
            let after = self.changes.iter().any(|change| change.time <= start);
            Ok(ChangeWindowStats {
                duration_minutes: (end - start).num_minutes() as f64,
                span_count: 1000,
                error_span_count: if after { 64 } else { 2 },
                p99_ms: 200.0,
                exception_count: 0,
            })
        }

        async fn new_exception_types(
            &self,
            _project_id: Uuid,
            _service_id: Uuid,
            _version: &str,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
        ) -> Result<Vec<NewExceptionType>, String> {
            Ok(Vec::new())
        }
    }

    #[async_trait]
    impl RepositoryReads for Reads {
        async fn traffic(
            &self,
            _project_id: Uuid,
            _service_ids: &[Uuid],
            _start: DateTime<Utc>,
            _end: DateTime<Utc>,
        ) -> Result<Vec<ServiceTraffic>, String> {
            self.traffic_reads.fetch_add(1, Ordering::SeqCst);
            if self.fail_traffic {
                return Err("ClickHouse is down".to_string());
            }
            Ok(vec![
                ServiceTraffic {
                    service_id: QUIET,
                    count: 10,
                    p99_ms: 5.0,
                },
                ServiceTraffic {
                    service_id: BUSY,
                    count: 12_431,
                    p99_ms: 840.12,
                },
            ])
        }

        async fn operations(
            &self,
            _project_id: Uuid,
            _service_ids: &[Uuid],
            _start: DateTime<Utc>,
            _end: DateTime<Utc>,
        ) -> Result<Vec<ServiceOperation>, String> {
            if self.slow_operations {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Ok(vec![ServiceOperation {
                service_id: BUSY,
                name: "GET /a".to_string(),
                count: 3200,
                error_count: 13,
                p95_ms: 840.46,
            }])
        }

        async fn code_locations(
            &self,
            _project_id: Uuid,
            _service_ids: &[Uuid],
            _start: DateTime<Utc>,
            _end: DateTime<Utc>,
        ) -> Result<Vec<CodeLocation>, String> {
            self.samples.fetch_add(1, Ordering::SeqCst);
            Ok(vec![CodeLocation {
                service_id: BUSY,
                name: "GET /a".to_string(),
                file_path: "/app/src/a.ts".to_string(),
                function_name: "handleA".to_string(),
                count: 40,
            }])
        }

        async fn functions(
            &self,
            _project_id: Uuid,
            service_id: Uuid,
            _start: DateTime<Utc>,
            _end: DateTime<Utc>,
        ) -> Result<Vec<ProfiledFunction>, String> {
            self.functions_asked.lock().push(service_id);
            Ok(vec![ProfiledFunction {
                service_id,
                function_name: "handleA".to_string(),
                file_name: "/app/src/a.ts".to_string(),
                total_percent: 12.0,
                self_percent: 4.0,
                kind: "CPU time".to_string(),
            }])
        }

        async fn changes(
            &self,
            _project_id: Uuid,
            _service_ids: &[Uuid],
            _since: DateTime<Utc>,
            _until: DateTime<Utc>,
        ) -> Result<Vec<RecordedChange>, String> {
            Ok(self.changes.clone())
        }
    }

    fn profile_of(reads: Reads) -> (Arc<Reads>, RepositoryProfile) {
        let reads = Arc::new(reads);
        (reads.clone(), RepositoryProfile::new(reads, None))
    }

    #[tokio::test]
    async fn every_part_is_read_by_service_the_busiest_services_profiles_first() {
        let (reads, profile) = profile_of(Reads::default());
        let read = profile
            .read(PROJECT, &[service(QUIET), service(BUSY)], Utc::now())
            .await;
        assert_eq!(read.traffic.len(), 2);
        assert_eq!(read.operations.len(), 1);
        assert_eq!(read.code_locations.len(), 1);
        assert_eq!(
            read.functions
                .iter()
                .map(|function| function.service_id)
                .collect::<Vec<_>>(),
            [BUSY, QUIET]
        );
        assert_eq!(read.unread, Vec::<ProductionReviewSection>::new());
        assert_eq!(*reads.functions_asked.lock(), [BUSY, QUIET]);
        // One bounded sample of the code locations, for every service.
        assert_eq!(reads.samples.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_read_that_fails_leaves_its_part_out_and_says_which() {
        let (_, profile) = profile_of(Reads {
            fail_traffic: true,
            ..Reads::default()
        });
        let read = profile.read(PROJECT, &[service(BUSY)], Utc::now()).await;
        assert!(read.traffic.is_empty());
        assert_eq!(read.operations.len(), 1);
        assert_eq!(read.unread, [ProductionReviewSection::Services]);
    }

    #[tokio::test]
    async fn a_read_that_takes_too_long_leaves_its_part_out() {
        let (_, mut profile) = profile_of(Reads {
            slow_operations: true,
            ..Reads::default()
        });
        profile.read_timeout = Duration::from_millis(200);
        let read = profile.read(PROJECT, &[service(BUSY)], Utc::now()).await;
        assert!(read.operations.is_empty());
        assert_eq!(read.code_locations.len(), 1);
        assert_eq!(read.unread, [ProductionReviewSection::Operations]);
    }

    #[tokio::test]
    async fn at_most_the_five_busiest_services_profiles_are_read() {
        let (reads, profile) = profile_of(Reads::default());
        let services: Vec<ScopedService> = (0..8u128)
            .map(|index| {
                service(Uuid::from_u128(
                    0x7f809102_cc00_4222_8333_444455556666 + index,
                ))
            })
            .collect();
        profile.read(PROJECT, &services, Utc::now()).await;
        assert_eq!(reads.functions_asked.lock().len(), MAX_PROFILED_SERVICES);
    }

    #[tokio::test]
    async fn only_the_deploys_oneuptime_suspects_are_kept() {
        let deployed = Utc::now() - chrono::Duration::hours(2);
        let change = |id: &str, service_id: Option<Uuid>, minutes: i64| RecordedChange {
            id: id.to_string(),
            time: deployed + chrono::Duration::minutes(minutes),
            event_type: "deployment".to_string(),
            title: format!("Deploy {id}"),
            service_id,
            fields: ChangeFields {
                version: Some("v1.4.2".to_string()),
                ..ChangeFields::default()
            },
        };
        let (_, profile) = profile_of(Reads {
            changes: vec![
                change("a", Some(BUSY), 0),
                // The same deploy's next event, and a change of no service.
                change("b", Some(BUSY), 5),
                change("c", None, 1),
            ],
            ..Reads::default()
        });
        let read = profile.read(PROJECT, &[service(BUSY)], Utc::now()).await;
        assert_eq!(
            read.suspect_deploys,
            [SuspectDeploy {
                service_id: BUSY,
                at: iso(deployed),
                version: Some("v1.4.2".to_string()),
                impact: "span error rate 0.2% → 6.4%".to_string(),
            }]
        );
    }

    #[tokio::test]
    async fn no_services_nothing_read() {
        let (reads, profile) = profile_of(Reads::default());
        let read = profile.read(PROJECT, &[], Utc::now()).await;
        assert_eq!(reads.traffic_reads.load(Ordering::SeqCst), 0);
        assert!(read.unread.is_empty() && read.traffic.is_empty());
    }

    #[tokio::test]
    async fn the_reads_are_kept_and_a_cached_copy_is_used_as_it_is() {
        let reads = Arc::new(Reads::default());
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(100));
        let profile = RepositoryProfile::new(reads.clone(), Some(cache.clone()));
        let services = [service(BUSY), service(QUIET)];
        let first = profile.get(PROJECT, REPOSITORY, &services).await;
        let again = profile.get(PROJECT, REPOSITORY, &services).await;
        assert_eq!(first, again);
        assert_eq!(reads.traffic_reads.load(Ordering::SeqCst), 1);
        // Something that is not a profile is not one.
        let key = format!(
            "{CACHE_NAMESPACE}:{}",
            cache_key(PROJECT, REPOSITORY, &services)
        );
        cache
            .set(&key, "{\"readAt\": 1}".to_string(), Duration::from_secs(60))
            .await
            .ok();
        profile.get(PROJECT, REPOSITORY, &services).await;
        assert_eq!(reads.traffic_reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn the_cache_key_follows_the_set_of_services_in_any_order() {
        let one = cache_key(PROJECT, REPOSITORY, &[service(BUSY), service(QUIET)]);
        assert_eq!(
            one,
            cache_key(PROJECT, REPOSITORY, &[service(QUIET), service(BUSY)])
        );
        assert_ne!(one, cache_key(PROJECT, REPOSITORY, &[service(BUSY)]));
        assert!(one.starts_with(&format!("{PROJECT}:{REPOSITORY}:")));
        assert_eq!(one.rsplit(':').next().map(str::len), Some(16));
    }

    fn precise(at: DateTime<Utc>) -> String {
        at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
    }

    fn to_the_second(at: DateTime<Utc>) -> String {
        at.format("%Y-%m-%d %H:%M:%S").to_string()
    }

    /// `count` spans of `service`'s `name` at `at`, the first `errors` failed, each `ms` long.
    fn spans(
        service: Uuid,
        kind_of_owner: &str,
        name: &str,
        at: DateTime<Utc>,
        (count, errors, ms): (i64, i64, i64),
        attributes: Value,
    ) -> Vec<Value> {
        (0..count)
            .map(|index| {
                let start = at + chrono::Duration::milliseconds(index * 100);
                let end = start + chrono::Duration::milliseconds(ms);
                let nanos = |at: DateTime<Utc>| at.timestamp_nanos_opt().unwrap_or_default();
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": PROJECT.to_string(),
                    "primaryEntityId": service.to_string(),
                    "primaryEntityType": kind_of_owner,
                    "startTime": precise(start),
                    "endTime": precise(end),
                    "startTimeUnixNano": nanos(start),
                    "endTimeUnixNano": nanos(end),
                    "durationUnixNano": ms * 1_000_000,
                    "traceId": Uuid::new_v4().simple().to_string(),
                    "spanId": format!("{index:016x}"),
                    "statusCode": if index < errors { 2 } else { 1 },
                    "name": name,
                    "kind": "SPAN_KIND_SERVER",
                    "isRootSpan": true,
                    "attributes": attributes,
                    "retentionDate": to_the_second(start + chrono::Duration::days(15)),
                    "createdAt": to_the_second(start)
                })
            })
            .collect()
    }

    async fn insert(
        clickhouse: &ClickHouseClient,
        table: &str,
        rows: &[Value],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
        clickhouse
            .insert_json_each_row_bytes(table, lines.as_bytes())
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn the_reads_are_written_as_clickhouse_answers_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_database, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
            return Ok(());
        };
        let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let now = Utc::now();
        let hour_ago = now - chrono::Duration::hours(1);
        let at = now - chrono::Duration::minutes(20);
        let code = json!({ "code.filepath": "/app/src/a.ts", "code.function.name": "handleA" });
        let mut rows = spans(BUSY, "OpenTelemetry", "GET /a", at, (100, 10, 40), code);
        rows.extend(spans(QUIET, "", "POST /b", at, (5, 0, 400), json!({})));
        // A host's spans keep its id in the same column: not a service's operations.
        rows.extend(spans(BUSY, "Host", "host check", at, (7, 0, 1), json!({})));
        // Another project's.
        let mut other = spans(QUIET, "OpenTelemetry", "GET /x", at, (3, 0, 1), json!({}));
        for row in &mut other {
            row["projectId"] = json!(Uuid::new_v4().to_string());
        }
        rows.extend(other);
        insert(&clickhouse, "SpanItemV3Local", &rows).await?;
        let reads = ClickHouseRepositoryReads::new(clickhouse.clone(), pool, None);

        let mut traffic = reads
            .traffic(PROJECT, &[BUSY, QUIET], hour_ago, now)
            .await?;
        traffic.sort_by_key(|entry| std::cmp::Reverse(entry.count));
        assert_eq!(
            traffic
                .iter()
                .map(|entry| (entry.service_id, entry.count))
                .collect::<Vec<_>>(),
            [(BUSY, 107), (QUIET, 5)]
        );
        let operations = reads
            .operations(PROJECT, &[BUSY, QUIET], hour_ago, now)
            .await?;
        assert_eq!(
            operations
                .iter()
                .map(|operation| (
                    operation.service_id,
                    operation.name.as_str(),
                    operation.count,
                    operation.error_count
                ))
                .collect::<Vec<_>>(),
            [(BUSY, "GET /a", 100, 10), (QUIET, "POST /b", 5, 0)]
        );
        assert!((operations[1].p95_ms - 400.0).abs() < 1.0, "{operations:?}");
        assert_eq!(
            reads
                .code_locations(PROJECT, &[BUSY, QUIET], hour_ago, now)
                .await?,
            [CodeLocation {
                service_id: BUSY,
                name: "GET /a".to_string(),
                file_path: "/app/src/a.ts".to_string(),
                function_name: "handleA".to_string(),
                count: 100,
            }]
        );
        assert!(reads
            .code_locations(PROJECT, &[], hour_ago, now)
            .await?
            .is_empty());

        // The window either side of a change: its spans, and its exceptions.
        let exceptions: Vec<Value> = (0..3)
            .map(|index| {
                let time = at + chrono::Duration::seconds(index);
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": PROJECT.to_string(),
                    "primaryEntityId": BUSY.to_string(),
                    "primaryEntityType": "OpenTelemetry",
                    "time": precise(time),
                    "timeUnixNano": time.timestamp_nanos_opt().unwrap_or_default(),
                    "exceptionType": "TypeError",
                    "fingerprint": "f-1",
                    "retentionDate": to_the_second(time + chrono::Duration::days(15)),
                    "createdAt": to_the_second(time)
                })
            })
            .collect();
        insert(&clickhouse, "ExceptionItemV3Local", &exceptions).await?;
        let stats = reads.window_stats(PROJECT, BUSY, hour_ago, now).await?;
        assert_eq!(
            (
                stats.span_count,
                stats.error_span_count,
                stats.exception_count
            ),
            (100, 10, 3)
        );
        assert!((stats.duration_minutes - 60.0).abs() < 0.01);
        let quiet = reads
            .window_stats(PROJECT, QUIET, now, now + chrono::Duration::minutes(5))
            .await?;
        assert_eq!((quiet.span_count, quiet.exception_count), (0, 0));

        // A deploy's change event, read with its fields.
        insert(
            &clickhouse,
            "ChangeEventV1Local",
            &[json!({
                "_id": "change-1",
                "projectId": PROJECT.to_string(),
                "primaryEntityId": BUSY.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "time": precise(at),
                "eventType": "deployment",
                "title": "Deploy v1.4.2",
                "attributes": { "service.version": "v1.4.2", "vcs.ref.head.revision": "abc123" },
                "retentionDate": to_the_second(at + chrono::Duration::days(365)),
                "createdAt": to_the_second(at)
            })],
        )
        .await?;
        let changes = reads
            .changes(
                PROJECT,
                &[BUSY, QUIET],
                now - chrono::Duration::days(7),
                now,
            )
            .await?;
        assert_eq!(changes.len(), 1);
        assert_eq!(
            (
                changes[0].id.as_str(),
                changes[0].service_id,
                changes[0].fields.version.as_deref(),
                changes[0].fields.commit_sha.as_deref()
            ),
            ("change-1", Some(BUSY), Some("v1.4.2"), Some("abc123"))
        );
        assert!((changes[0].time - at).num_milliseconds().abs() < 1);
        assert!(reads
            .changes(PROJECT, &[QUIET], now - chrono::Duration::days(7), now)
            .await?
            .is_empty());
        // A server that reads no profiles says so: its part is left out, never empty.
        assert!(reads.functions(PROJECT, BUSY, hour_ago, now).await.is_err());
        Ok(())
    }

    #[test]
    fn the_busiest_services_come_first_the_rest_in_their_order() {
        let traffic = [ServiceTraffic {
            service_id: QUIET,
            count: 5,
            p99_ms: 1.0,
        }];
        assert_eq!(busiest(&[BUSY, QUIET], &traffic), [QUIET, BUSY]);
        assert_eq!(busiest(&[BUSY, QUIET], &[]), [BUSY, QUIET]);
    }
}

#[cfg(test)]
#[path = "repository_profile_tests.rs"]
mod coverage_tests;
