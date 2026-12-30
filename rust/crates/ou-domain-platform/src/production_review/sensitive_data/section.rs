//! The Sensitive data section of a production review (Node's
//! `ProductionReview/ProductionReviewSensitiveData.ts` at `9d77202ce4e`).
//!
//! The rules over the diff ([`super::rules`]) say what the change writes to telemetry, does to a
//! store or adds a column for. What the project already knows in production makes each point
//! sharper:
//!
//! - telemetry: where the service's own telemetry held the same kind of data in the last
//!   `held_before_days` days, from Data Security's findings on the service's telemetry stores
//!   and, for a web or mobile app's front-end code, on its RUM application's session replays;
//!   and whether a scrub rule already masks it at ingest, which is still a point: the code
//!   writes it, and every place that reads it before ingest reads it whole;
//! - infrastructure: the project's store the resource is, found by the names the diff knows it
//!   by - its sensitivity says how bad the point is, and a store marked Public By Design makes
//!   no point for being public at all;
//! - migrations, for a private repository alone: the store the table a column is added to is
//!   in, what that store holds, whether it is reachable from outside or unencrypted, which the
//!   new column then is too, and the table's columns already found holding what the new one is
//!   for. It says nothing of how bad the point is: the new column's own data says that.
//!
//! Everything production knows is kept apart from what the diff shows
//! (`ProductionReviewLeakJson::production`), so a public repository's comment, and a reader who
//! may not read Data Security, are shown the point without it. Read as OneUptime: what a reader
//! may see of it is decided where the review is read.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_ai::code_fix::telemetry_scope::ScopedService;
use ou_ai::production_review::diff::{ChangedCode, ChangedCodeFile};
use ou_ai::production_review::runner::SensitiveDataInput;
use ou_ai::production_review::scope::{
    front_end_applications, may_be_front_end, touched_services, ProductionReviewScope,
    RumApplicationOfRepository,
};
use ou_ai::production_review::sensitive_report::{
    ProductionReviewLeakHeldBeforeJson, ProductionReviewLeakJson,
    ProductionReviewLeakProductionJson, ProductionReviewLeakStoreJson,
    ProductionReviewLeakTableColumnJson, ProductionReviewLeakTableJson,
    ProductionReviewSensitiveDataJson, SensitiveDataLeakKind, SensitiveDataSink,
    EXPOSURES_A_COLUMN_INHERITS, PUBLIC_BY_DESIGN_CHECK_IDS, PUBLIC_STORE_CHECK_IDS,
    SENSITIVE_DATA_LIMITS,
};
use ou_database_agent::js::{js_trim, locale_compare, utf16_prefix};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::candidate::{to_leak_point, LeakPointInput, SensitiveDataCandidate};
use super::names::ProjectDataTypeHints;
use super::rules::{find_sensitive_data, SensitiveDataFileInput};
use crate::data_security::ai::input::DataTypeNamer;
use crate::data_security::checks::{check_of, custom_data_type_id, CheckedFinding};
use crate::data_security::kinds::{
    kind, kind_info, provider, telemetry_store_key, telemetry_store_key_owner,
};
use crate::data_security::risk::Sensitivity;
use crate::data_security::rum_session_places::{
    rum_session_part, rum_telemetry_leak_signal, RumTelemetryLeakSignal,
};
use crate::data_security::telemetry_scrub_coverage::{
    find_covering_scrub_rule, scrub_coverage, ScrubCoverage, TelemetryFindingReference,
};

/// The places of production one point names: the nearest few.
const MAX_HELD_BEFORE: usize = 2;
/// The findings of the services' telemetry read for one review.
const MAX_FINDINGS_READ: i64 = 500;
/// The stores read for one review's resources.
const MAX_STORES_READ: i64 = 50;
/// A store's own data types it names, the most sensitive first.
const MAX_STORE_DATA_TYPES: usize = 3;
/// The tables of one review's migrations looked up.
const MAX_TABLES_READ: usize = 5;
/// The findings of one table's columns read.
const MAX_TABLE_FINDINGS_READ: i64 = 200;
/// The watched tables of one review's table names read.
const MAX_TABLE_ASSETS_READ: i64 = 50;
/// The columns a migration's point names of what its table already holds.
const MAX_SAME_DATA_COLUMNS: usize = 3;
/// A table's kinds of data a point names, the most sensitive first.
const MAX_TABLE_DATA_TYPES: usize = 3;
/// The project's own data types read (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;
/// The owner kind of a RUM application's place (`TelemetryLeakFixOwnerKind.RumApplication`).
const RUM_APPLICATION_OWNER_KIND: &str = "RumApplication";
/// A finding of a database's column (`DataStoreLocationKind.Column`).
const COLUMN_LOCATION_KIND: &str = "Column";

/// `STORE_KINDS_OF_SINK`: the store kinds that hold each sink's writes.
fn store_kinds_of_sink(sink: SensitiveDataSink) -> &'static [&'static str] {
    match sink {
        SensitiveDataSink::Log => &[kind::TELEMETRY_LOGS, kind::TELEMETRY_SESSION_REPLAYS],
        SensitiveDataSink::Span => &[
            kind::TELEMETRY_TRACES,
            kind::TELEMETRY_EXCEPTIONS,
            kind::TELEMETRY_SESSION_REPLAYS,
        ],
        SensitiveDataSink::Metric => &[kind::TELEMETRY_METRICS],
        SensitiveDataSink::AiPrompt => &[kind::TELEMETRY_AI_CONVERSATIONS],
        // An exception's message and what reports it: the service's exceptions.
        SensitiveDataSink::Exception => &[kind::TELEMETRY_EXCEPTIONS],
        // Who a recorded session is: a RUM application's sessions, never a service's.
        SensitiveDataSink::Session => &[kind::TELEMETRY_SESSION_REPLAYS],
    }
}

/// `SESSION_REPLAY_PLACE_OF_SINK`: where in a RUM application's session replays a sink's write
/// lands - its kind of record, and the prefix of its place.
fn session_replay_place_of_sink(
    sink: SensitiveDataSink,
) -> Option<(RumTelemetryLeakSignal, &'static str)> {
    match sink {
        SensitiveDataSink::Log => Some((RumTelemetryLeakSignal::RumLogs, "logs.")),
        SensitiveDataSink::Span => Some((RumTelemetryLeakSignal::RumSpans, "spans.")),
        SensitiveDataSink::Session => Some((RumTelemetryLeakSignal::RumSessions, "")),
        _ => None,
    }
}

/// `providerOfResource`: a resource's cloud, by how its type is written.
fn provider_of_resource(resource_type: &str) -> Option<&'static str> {
    let lower = resource_type.to_lowercase();
    if lower.starts_with("aws") {
        return Some(provider::AWS);
    }
    if lower.starts_with("azurerm") || lower.starts_with("microsoft.") || lower.starts_with("azure")
    {
        return Some(provider::AZURE);
    }
    if lower.starts_with("google") || lower.starts_with("gcp") {
        return Some(provider::GCP);
    }
    None
}

/// A store, as the section reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreRow {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub sensitivity: Option<String>,
    pub sensitivity_override: Option<String>,
    pub is_public_by_design: bool,
    pub data_type_ids: Vec<String>,
    pub service_id: Option<Uuid>,
    pub store_key: Option<String>,
    pub exposure: Option<String>,
    /// Its configuration says it is not encrypted at rest (`posture.encryptedAtRest === false`).
    pub is_not_encrypted_at_rest: bool,
    pub environment: Option<String>,
    pub is_archived: bool,
}

/// `effectiveSensitivity`.
fn effective_sensitivity(store: &StoreRow) -> Sensitivity {
    store
        .sensitivity_override
        .as_deref()
        .filter(|level| !level.is_empty())
        .or(store.sensitivity.as_deref())
        .and_then(Sensitivity::parse)
        .unwrap_or(Sensitivity::Public)
}

/// `isSensitive`: Confidential or more.
fn is_sensitive(sensitivity: Sensitivity) -> bool {
    sensitivity >= Sensitivity::Confidential
}

/// A finding, as the section reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindingRow {
    pub data_store_id: Option<Uuid>,
    pub data_type_id: String,
    pub data_type_name: String,
    pub location: String,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub is_scrubbed: bool,
    pub sensitivity: Option<String>,
}

/// A table Data Observability watches, named like a migration's (`TableAsset`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableAsset {
    pub data_store_id: Option<Uuid>,
    pub name: String,
    pub schema_name: String,
    /// A service the repository serves reads or writes it.
    pub is_used_by_repository: bool,
}

/// What a review reads of the tables its migrations add columns to (`TableKnowledge`).
#[derive(Debug, Clone, Default)]
pub struct TableKnowledge {
    pub stores: Vec<StoreRow>,
    pub findings: Vec<FindingRow>,
    pub assets: Vec<TableAsset>,
}

/// What a review reads of production's telemetry for its telemetry points
/// (`TelemetryKnowledge`).
#[derive(Debug, Clone, Default)]
pub struct TelemetryKnowledge {
    pub services_by_path: HashMap<String, Vec<ScopedService>>,
    pub applications_by_path: HashMap<String, Vec<RumApplicationOfRepository>>,
    pub stores: Vec<StoreRow>,
    pub findings: Vec<FindingRow>,
    pub coverage: ScrubCoverage,
}

/// A column's location, read for a table (`ParsedColumnLocation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedColumnLocation {
    /// The table with what comes before it: "public.customers".
    pub table: String,
    pub column: String,
}

/// `parseColumnLocation`: a finding's location of a database column - "schema.table.column", a
/// warehouse's "table.column", a database's "db.schema.table.column" - read for `table`; none
/// when it is a column of another table.
pub fn parse_column_location(location: &str, table: &str) -> Option<ParsedColumnLocation> {
    let parts: Vec<&str> = location.split('.').collect();
    let wanted = js_trim(table).to_lowercase();
    // The table is one of the first three parts, and a column follows it.
    for index in 0..3.min(parts.len().saturating_sub(1)) {
        if parts[index].to_lowercase() == wanted {
            let column = parts[index + 1..].join(".");
            return (!column.is_empty()).then(|| ParsedColumnLocation {
                table: parts[..=index].join("."),
                column,
            });
        }
    }
    None
}

fn iso(at: Option<DateTime<Utc>>) -> String {
    at.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

fn time_of(at: Option<DateTime<Utc>>) -> i64 {
    at.map_or(0, |at| at.timestamp_millis())
}

/// `namesBySensitivity`: the kinds of data findings name, the most sensitive first, each once.
fn names_by_sensitivity(findings: &[&FindingRow]) -> Vec<String> {
    let mut ranked: Vec<&FindingRow> = findings.to_vec();
    ranked.sort_by(|a, b| {
        let rank = |finding: &FindingRow| {
            finding
                .sensitivity
                .as_deref()
                .and_then(Sensitivity::parse)
                .unwrap_or(Sensitivity::Public)
        };
        rank(b).cmp(&rank(a))
    });
    let mut names: Vec<String> = Vec::new();
    for finding in ranked {
        let name = utf16_prefix(&finding.data_type_name, 100).to_string();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// `severityOrNull`: whether Data Security raises an issue for the check at the sensitivity.
fn raises_an_issue(check_id: &str, sensitivity: Sensitivity) -> bool {
    check_of(check_id).is_some_and(|check| check.severity_on(sensitivity).is_some())
}

/// What a review reads to say what production knows of its Sensitive data points.
#[derive(Clone)]
pub struct SensitiveDataSection {
    pool: PgPool,
    scope: Arc<ProductionReviewScope>,
}

impl std::fmt::Debug for SensitiveDataSection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SensitiveDataSection")
            .finish_non_exhaustive()
    }
}

impl SensitiveDataSection {
    pub fn new(pool: PgPool, scope: Arc<ProductionReviewScope>) -> Self {
        Self { pool, scope }
    }

    /// `find`: the section for a pull request's files, or one with no points when the rules find
    /// nothing. A blocking point fails the check only while the repository's switch is on.
    pub async fn find(
        &self,
        input: SensitiveDataInput<'_>,
    ) -> Result<ProductionReviewSensitiveDataJson, String> {
        let project_types = self.read_project_types(input.project_id).await;
        let files: Vec<SensitiveDataFileInput<'_>> = input
            .files
            .iter()
            .map(|file| SensitiveDataFileInput {
                filename: &file.filename,
                status: &file.status,
                patch: file.patch.as_deref(),
            })
            .collect();
        let rules = find_sensitive_data(&files, &project_types);
        let section = |points: Vec<ProductionReviewLeakJson>| ProductionReviewSensitiveDataJson {
            points,
            more_count: u64::try_from(rules.more_count).unwrap_or(u64::MAX),
            dropped_count: 0,
            is_fail_on: input.is_fail_on,
            is_ai_read: false,
            ai_note: None,
        };
        if rules.candidates.is_empty() {
            return Ok(section(Vec::new()));
        }
        let stores = self
            .read_resource_stores(input.project_id, &rules.candidates)
            .await;
        let telemetry = self
            .read_telemetry_knowledge(&input, &rules.candidates)
            .await;
        // A migration's table, for a private repository alone.
        let tables =
            if !table_names(&rules.candidates).is_empty() && input.privacy.is_private().await {
                Some(
                    self.read_table_knowledge(input.project_id, &rules.candidates, input.services)
                        .await,
                )
            } else {
                None
            };
        let mut occurrences = HashMap::new();
        let points = rules
            .candidates
            .iter()
            .filter_map(|candidate| {
                to_point(
                    candidate,
                    &stores,
                    &telemetry,
                    tables.as_ref(),
                    input.is_fail_on,
                    &mut occurrences,
                )
            })
            .collect();
        Ok(section(points))
    }

    /// `readProjectTypes`: the project's own data types, by their hints - none when they cannot
    /// be read: the catalog's still are.
    pub async fn read_project_types(&self, project_id: Uuid) -> Vec<ProjectDataTypeHints> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "sensitivity", "category", "nameHints"
               FROM "DataSecurityCustomDataType"
               WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(&self.pool)
        .await;
        let rows = match rows {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!("Production review: the project's own data types could not be read, so only the catalog's are: {error}");
                return Vec::new();
            }
        };
        rows.iter()
            .filter_map(|row| {
                let id: Uuid = row.try_get("_id").ok()?;
                let sensitivity = row
                    .try_get::<Option<String>, _>("sensitivity")
                    .ok()
                    .flatten()
                    .and_then(|level| Sensitivity::parse(&level))?;
                let hints: Vec<String> =
                    match row.try_get::<Option<Value>, _>("nameHints").ok().flatten() {
                        Some(Value::Array(hints)) if !hints.is_empty() => hints
                            .into_iter()
                            .filter_map(|hint| hint.as_str().map(str::to_string))
                            .collect(),
                        _ => return None,
                    };
                let name: String = row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                Some(ProjectDataTypeHints {
                    id: custom_data_type_id(&id.to_string()),
                    name: utf16_prefix(&name, 100).to_string(),
                    sensitivity,
                    category: row
                        .try_get::<Option<String>, _>("category")
                        .ok()
                        .flatten()
                        .filter(|category| !category.is_empty()),
                    name_hints: hints,
                })
            })
            .collect()
    }

    /// `readResourceStores`: the project's stores the infrastructure points' resources are, by
    /// the names the diff knows them by. None when none is known, or they cannot be read.
    pub async fn read_resource_stores(
        &self,
        project_id: Uuid,
        candidates: &[SensitiveDataCandidate],
    ) -> Vec<StoreRow> {
        let mut names: Vec<String> = Vec::new();
        for candidate in candidates
            .iter()
            .filter(|candidate| candidate.kind == SensitiveDataLeakKind::Infrastructure)
        {
            for name in candidate.resource_names.iter().flatten() {
                if !name.is_empty() && !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        if names.is_empty() {
            return Vec::new();
        }
        let lowered: Vec<String> = names
            .iter()
            .take(100)
            .map(|name| js_trim(name).to_lowercase())
            .collect();
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {STORE_COLUMNS} FROM "DataStore"
               WHERE "projectId" = $1 AND LOWER("name") = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#
        )))
        .bind(project_id)
        .bind(&lowered)
        .bind(MAX_STORES_READ)
        .fetch_all(&self.pool)
        .await;
        match rows {
            Ok(rows) => rows.iter().filter_map(store_of).collect(),
            Err(error) => {
                tracing::warn!("Production review: the stores a change's infrastructure declares could not be read: {error}");
                Vec::new()
            }
        }
    }

    /// `readTelemetryKnowledge`: what the services' telemetry already holds of the kinds of data
    /// the telemetry points write - Data Security's findings of the last days on their telemetry
    /// stores, and on the session replays of the RUM applications whose front end a point's file
    /// may be - and the project's scrub rules.
    async fn read_telemetry_knowledge(
        &self,
        input: &SensitiveDataInput<'_>,
        candidates: &[SensitiveDataCandidate],
    ) -> TelemetryKnowledge {
        let telemetry: Vec<&SensitiveDataCandidate> = candidates
            .iter()
            .filter(|candidate| candidate.kind == SensitiveDataLeakKind::Telemetry)
            .collect();
        if telemetry.is_empty() {
            return TelemetryKnowledge::default();
        }
        // The services each file's code runs in: its own, in a monorepo.
        let mut services_by_path: HashMap<String, Vec<ScopedService>> = HashMap::new();
        for candidate in &telemetry {
            if input.services.is_empty() || services_by_path.contains_key(&candidate.path) {
                continue;
            }
            let changed = ChangedCode {
                files: vec![ChangedCodeFile {
                    path: candidate.path.clone(),
                    previous_path: None,
                    status: "modified".to_string(),
                    base_lines: Vec::new(),
                    function_names: Vec::new(),
                    routes: Vec::new(),
                    has_patch: true,
                }],
                file_count: 1,
                code_file_count: 1,
                is_truncated: false,
            };
            services_by_path.insert(
                candidate.path.clone(),
                touched_services(input.services, &changed)
                    .into_iter()
                    .cloned()
                    .collect(),
            );
        }
        let applications_by_path = self.read_applications_by_path(input, &telemetry).await;
        let mut service_ids: Vec<Uuid> = Vec::new();
        for service in services_by_path.values().flatten() {
            if !service_ids.contains(&service.id) {
                service_ids.push(service.id);
            }
        }
        let mut application_ids: Vec<Uuid> = Vec::new();
        for application in applications_by_path.values().flatten() {
            if !application_ids.contains(&application.id) {
                application_ids.push(application.id);
            }
        }
        let mut data_type_ids: Vec<String> = Vec::new();
        for named in telemetry.iter().flat_map(|candidate| &candidate.data_types) {
            if !data_type_ids.contains(&named.id) {
                data_type_ids.push(named.id.clone());
            }
        }
        let none = TelemetryKnowledge {
            services_by_path,
            applications_by_path,
            ..TelemetryKnowledge::default()
        };
        if service_ids.is_empty() && application_ids.is_empty() {
            return none;
        }
        match self
            .read_telemetry_rows(input, &service_ids, &application_ids, &data_type_ids)
            .await
        {
            Ok((stores, findings)) => {
                let coverage = match scrub_coverage(&self.pool, input.project_id).await {
                    Ok(coverage) => coverage,
                    Err(error) => {
                        tracing::debug!(
                            "Production review: the scrub rules could not be read: {error}"
                        );
                        ScrubCoverage::default()
                    }
                };
                TelemetryKnowledge {
                    stores,
                    findings,
                    coverage,
                    ..none
                }
            }
            Err(error) => {
                tracing::warn!("Production review: what production's telemetry holds could not be read: {error}");
                none
            }
        }
    }

    async fn read_telemetry_rows(
        &self,
        input: &SensitiveDataInput<'_>,
        service_ids: &[Uuid],
        application_ids: &[Uuid],
        data_type_ids: &[String],
    ) -> Result<(Vec<StoreRow>, Vec<FindingRow>), sqlx::Error> {
        let mut stores: Vec<StoreRow> = Vec::new();
        if !service_ids.is_empty() {
            let kinds = [
                kind::TELEMETRY_LOGS,
                kind::TELEMETRY_TRACES,
                kind::TELEMETRY_EXCEPTIONS,
                kind::TELEMETRY_METRICS,
                kind::TELEMETRY_AI_CONVERSATIONS,
            ];
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT {STORE_COLUMNS} FROM "DataStore"
                   WHERE "projectId" = $1 AND "serviceId" = ANY($2) AND "kind" = ANY($3)
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT $4"#
            )))
            .bind(input.project_id)
            .bind(service_ids)
            .bind(&kinds[..])
            .bind(MAX_STORES_READ)
            .fetch_all(&self.pool)
            .await?;
            stores.extend(rows.iter().filter_map(store_of));
        }
        // A RUM application's session replays: no service's, keyed by the application.
        if !application_ids.is_empty() {
            let keys: Vec<String> = application_ids
                .iter()
                .map(|id| telemetry_store_key(&id.to_string(), kind::TELEMETRY_SESSION_REPLAYS))
                .collect();
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT {STORE_COLUMNS} FROM "DataStore"
                   WHERE "projectId" = $1 AND "kind" = $2 AND "storeKey" = ANY($3)
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT $4"#
            )))
            .bind(input.project_id)
            .bind(kind::TELEMETRY_SESSION_REPLAYS)
            .bind(&keys)
            .bind(MAX_STORES_READ)
            .fetch_all(&self.pool)
            .await?;
            stores.extend(rows.iter().filter_map(store_of));
        }
        let store_ids: Vec<Uuid> = stores.iter().map(|store| store.id).collect();
        let since = input.now - Duration::days(SENSITIVE_DATA_LIMITS.held_before_days);
        let findings = if store_ids.is_empty() || data_type_ids.is_empty() {
            Vec::new()
        } else {
            let rows = sqlx::query(
                r#"SELECT "dataStoreId", "dataTypeId", "dataTypeName", "location", "lastSeenAt",
                          "isScrubbed", "sensitivity"
                   FROM "DataStoreFinding"
                   WHERE "projectId" = $1 AND "dataStoreId" = ANY($2) AND "dataTypeId" = ANY($3)
                     AND "lastSeenAt" >= $4 AND "isSuppressed" = false AND "deletedAt" IS NULL
                   ORDER BY "lastSeenAt" DESC
                   LIMIT $5"#,
            )
            .bind(input.project_id)
            .bind(&store_ids)
            .bind(data_type_ids)
            .bind(since)
            .bind(MAX_FINDINGS_READ)
            .fetch_all(&self.pool)
            .await?;
            rows.iter().filter_map(finding_of).collect()
        };
        Ok((stores, findings))
    }

    /// `readApplicationsByPath`: the RUM applications each telemetry point's file may be the
    /// front end of - asked of the repository only when a point writes where a front end can,
    /// from a file a browser or a mobile app may run. None when they cannot be read.
    async fn read_applications_by_path(
        &self,
        input: &SensitiveDataInput<'_>,
        candidates: &[&SensitiveDataCandidate],
    ) -> HashMap<String, Vec<RumApplicationOfRepository>> {
        let mut by_path: HashMap<String, Vec<RumApplicationOfRepository>> = HashMap::new();
        let front_end: Vec<&&SensitiveDataCandidate> = candidates
            .iter()
            .filter(|candidate| {
                candidate
                    .sink
                    .is_some_and(|sink| session_replay_place_of_sink(sink).is_some())
                    && may_be_front_end(&candidate.path)
            })
            .collect();
        if front_end.is_empty() {
            return by_path;
        }
        let applications = self
            .scope
            .rum_applications(input.project_id, input.code_repository_id, input.services)
            .await;
        if applications.is_empty() {
            return by_path;
        }
        for candidate in front_end {
            by_path.entry(candidate.path.clone()).or_insert_with(|| {
                front_end_applications(&candidate.path, &applications)
                    .into_iter()
                    .cloned()
                    .collect()
            });
        }
        by_path
    }

    /// `readTableKnowledge`: what Data Security knows of the tables the migration candidates add
    /// columns to - the findings in their columns, the watched tables named like them (and which
    /// of those the repository's own services read or write), and the stores they are all in.
    /// Nothing when it cannot be read: the points stand as the diff alone says them.
    pub async fn read_table_knowledge(
        &self,
        project_id: Uuid,
        candidates: &[SensitiveDataCandidate],
        services: &[ScopedService],
    ) -> TableKnowledge {
        let tables = table_names(candidates);
        if tables.is_empty() {
            return TableKnowledge::default();
        }
        match self.read_table_rows(project_id, &tables, services).await {
            Ok(knowledge) => knowledge,
            Err(error) => {
                tracing::warn!("Production review: what Data Security knows of a migration's tables could not be read: {error}");
                TableKnowledge::default()
            }
        }
    }

    async fn read_table_rows(
        &self,
        project_id: Uuid,
        tables: &[String],
        services: &[ScopedService],
    ) -> Result<TableKnowledge, sqlx::Error> {
        let mut findings: Vec<FindingRow> = Vec::new();
        // A table at a time: its name followed by a column, in any schema.
        for table in tables {
            let rows = sqlx::query(
                r#"SELECT "dataStoreId", "dataTypeId", "dataTypeName", "location", "lastSeenAt",
                          "isScrubbed", "sensitivity", "matchCount", "isConfirmed", "isAiSuggested"
                   FROM "DataStoreFinding"
                   WHERE "projectId" = $1 AND "locationKind" = $2
                     AND CAST("location" AS TEXT) ILIKE $3 AND "isSuppressed" = false
                     AND "deletedAt" IS NULL
                   ORDER BY "lastSeenAt" DESC
                   LIMIT $4"#,
            )
            .bind(project_id)
            .bind(COLUMN_LOCATION_KIND)
            .bind(format!(
                "%{}%",
                escape_like(&format!("{table}.").to_lowercase())
            ))
            .bind(MAX_TABLE_FINDINGS_READ)
            .fetch_all(&self.pool)
            .await?;
            for row in &rows {
                let counted = CheckedFinding {
                    match_count: row
                        .try_get::<Option<i64>, _>("matchCount")
                        .ok()
                        .flatten()
                        .or_else(|| {
                            row.try_get::<Option<i32>, _>("matchCount")
                                .ok()
                                .flatten()
                                .map(i64::from)
                        })
                        .unwrap_or(0),
                    is_confirmed: row
                        .try_get::<Option<bool>, _>("isConfirmed")
                        .ok()
                        .flatten()
                        .unwrap_or(false),
                    is_ai_suggested: row
                        .try_get::<Option<bool>, _>("isAiSuggested")
                        .ok()
                        .flatten()
                        .unwrap_or(false),
                    ..CheckedFinding::default()
                }
                .is_counted();
                let Some(finding) = finding_of(row) else {
                    continue;
                };
                if counted && parse_column_location(&finding.location, table).is_some() {
                    findings.push(finding);
                }
            }
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "schemaName", "dataStoreId" FROM "DataAsset"
               WHERE "projectId" = $1 AND "isDropped" = false AND LOWER("name") = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(tables)
        .bind(MAX_TABLE_ASSETS_READ)
        .fetch_all(&self.pool)
        .await?;
        let mut assets: Vec<(Uuid, TableAsset)> = Vec::new();
        for row in &rows {
            let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            assets.push((
                id,
                TableAsset {
                    data_store_id: row.try_get::<Option<Uuid>, _>("dataStoreId").ok().flatten(),
                    name: row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    schema_name: row
                        .try_get::<Option<String>, _>("schemaName")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    is_used_by_repository: false,
                },
            ));
        }
        // The watched tables the repository's own services read or write.
        let asset_ids: Vec<Uuid> = assets.iter().map(|(id, _)| *id).collect();
        if !asset_ids.is_empty() && !services.is_empty() {
            let service_ids: Vec<Uuid> = services.iter().map(|service| service.id).collect();
            let used: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "dataAssetId" FROM "DataAssetUsage"
                   WHERE "projectId" = $1 AND "dataAssetId" = ANY($2) AND "serviceId" = ANY($3)
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT $4"#,
            )
            .bind(project_id)
            .bind(&asset_ids)
            .bind(&service_ids)
            .bind(MAX_TABLE_ASSETS_READ * 2)
            .fetch_all(&self.pool)
            .await?;
            let used: HashSet<Uuid> = used.into_iter().collect();
            for (id, asset) in &mut assets {
                asset.is_used_by_repository = used.contains(id);
            }
        }
        let mut store_ids: Vec<Uuid> = Vec::new();
        for id in findings
            .iter()
            .filter_map(|finding| finding.data_store_id)
            .chain(assets.iter().filter_map(|(_, asset)| asset.data_store_id))
        {
            if !store_ids.contains(&id) {
                store_ids.push(id);
            }
        }
        store_ids.truncate(usize::try_from(MAX_STORES_READ).unwrap_or(50));
        let stores = if store_ids.is_empty() {
            Vec::new()
        } else {
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT {STORE_COLUMNS} FROM "DataStore"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT $3"#
            )))
            .bind(project_id)
            .bind(&store_ids)
            .bind(MAX_STORES_READ)
            .fetch_all(&self.pool)
            .await?;
            rows.iter()
                .filter_map(store_of)
                .filter(|store| !store.is_archived)
                .collect()
        };
        Ok(TableKnowledge {
            stores,
            findings,
            assets: assets.into_iter().map(|(_, asset)| asset).collect(),
        })
    }
}

/// The columns a store is read with.
const STORE_COLUMNS: &str = r#""_id", "name", "kind", "sensitivity", "sensitivityOverride",
    "isPublicByDesign", "dataTypeIds", "serviceId", "storeKey", "exposure", "posture",
    "environment", "isArchived""#;

fn store_of(row: &sqlx::postgres::PgRow) -> Option<StoreRow> {
    let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
    Some(StoreRow {
        id: row.try_get("_id").ok()?,
        name: text("name").unwrap_or_default(),
        kind: text("kind").unwrap_or_default(),
        sensitivity: text("sensitivity"),
        sensitivity_override: text("sensitivityOverride"),
        is_public_by_design: row
            .try_get::<Option<bool>, _>("isPublicByDesign")
            .ok()
            .flatten()
            == Some(true),
        data_type_ids: match row
            .try_get::<Option<Value>, _>("dataTypeIds")
            .ok()
            .flatten()
        {
            Some(Value::Array(ids)) => ids
                .into_iter()
                .filter_map(|id| id.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        },
        service_id: row.try_get::<Option<Uuid>, _>("serviceId").ok().flatten(),
        store_key: text("storeKey"),
        exposure: text("exposure"),
        is_not_encrypted_at_rest: row
            .try_get::<Option<Value>, _>("posture")
            .ok()
            .flatten()
            .and_then(|posture| posture.get("encryptedAtRest").cloned())
            == Some(Value::Bool(false)),
        environment: text("environment"),
        is_archived: row.try_get::<Option<bool>, _>("isArchived").ok().flatten() == Some(true),
    })
}

fn finding_of(row: &sqlx::postgres::PgRow) -> Option<FindingRow> {
    let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
    Some(FindingRow {
        data_store_id: row.try_get::<Option<Uuid>, _>("dataStoreId").ok().flatten(),
        data_type_id: text("dataTypeId").unwrap_or_default(),
        data_type_name: text("dataTypeName").unwrap_or_default(),
        location: text("location").unwrap_or_default(),
        last_seen_at: row
            .try_get::<Option<DateTime<Utc>>, _>("lastSeenAt")
            .ok()
            .flatten(),
        is_scrubbed: row.try_get::<Option<bool>, _>("isScrubbed").ok().flatten() == Some(true),
        sensitivity: text("sensitivity"),
    })
}

/// `escapeLikePattern`: LIKE's own characters, escaped.
fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in js_trim(text).chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// `getTableNames`: the tables the migration candidates add columns to, as their rules name
/// them, in lower case, each once - as many as a review looks up.
pub fn table_names(candidates: &[SensitiveDataCandidate]) -> Vec<String> {
    let mut tables: Vec<String> = Vec::new();
    for candidate in candidates {
        let table = js_trim(candidate.where_.as_deref().unwrap_or_default()).to_lowercase();
        if candidate.kind == SensitiveDataLeakKind::Migration
            && !table.is_empty()
            && !tables.contains(&table)
        {
            tables.push(table);
        }
    }
    tables.truncate(MAX_TABLES_READ);
    tables
}

/// `toStoreJSON`.
fn to_store_json(store: &StoreRow, sensitivity: Sensitivity) -> ProductionReviewLeakStoreJson {
    let namer = DataTypeNamer::without_custom_types();
    ProductionReviewLeakStoreJson {
        data_store_id: store.id.to_string(),
        name: utf16_prefix(&store.name, 200).to_string(),
        sensitivity: sensitivity.as_str().to_string(),
        data_type_names: store
            .data_type_ids
            .iter()
            .take(MAX_STORE_DATA_TYPES)
            .map(|id| namer.name_of(id, None))
            .collect(),
        exposure: None,
        is_not_encrypted_at_rest: None,
    }
}

/// `findStore`: the store an infrastructure candidate's resource is - one whose name is one the
/// diff knows the resource by, of the resource's cloud when the resource's type says which.
pub fn find_store<'a>(
    candidate: &SensitiveDataCandidate,
    stores: &'a [StoreRow],
) -> Option<&'a StoreRow> {
    let names: Vec<String> = candidate
        .resource_names
        .iter()
        .flatten()
        .map(|name| name.to_lowercase())
        .collect();
    if names.is_empty() {
        return None;
    }
    let cloud = provider_of_resource(candidate.resource_type.as_deref().unwrap_or_default());
    names.iter().find_map(|name| {
        stores.iter().find(|store| {
            store.name.to_lowercase() == *name
                && match (cloud, kind_info(&store.kind)) {
                    (Some(cloud), Some(info)) => info.provider == cloud,
                    _ => true,
                }
        })
    })
}

/// One store a telemetry candidate's writes reach: whose it is, and where in it they land
/// (`HeldPlace`).
struct HeldPlace<'a> {
    store: &'a StoreRow,
    owner_id: String,
    owner_name: String,
    owner_kind: Option<&'static str>,
    /// Where in the store, lower case.
    location: String,
    /// A session replay store's kind of record the write is; none for a service's store.
    signal: Option<RumTelemetryLeakSignal>,
}

/// What production's telemetry held of a candidate, and the rule that masks it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeldBefore {
    pub held_before: Vec<ProductionReviewLeakHeldBeforeJson>,
    pub masked_by: Option<String>,
}

/// `readHeldBefore`: where production's telemetry held what a telemetry candidate writes, the
/// nearest places first - its own location before another of the same kind of data - and the
/// scrub rule that masks it at ingest, if one does.
pub fn read_held_before(
    candidate: &SensitiveDataCandidate,
    telemetry: &TelemetryKnowledge,
) -> HeldBefore {
    let services: &[ScopedService] = telemetry
        .services_by_path
        .get(&candidate.path)
        .map_or(&[], Vec::as_slice);
    let applications: &[RumApplicationOfRepository] = telemetry
        .applications_by_path
        .get(&candidate.path)
        .map_or(&[], Vec::as_slice);
    let kinds: &[&str] = candidate.sink.map_or(&[], store_kinds_of_sink);
    let replay_place = candidate.sink.and_then(session_replay_place_of_sink);
    let location = candidate.location.as_deref().unwrap_or_default();
    let replay_location = replay_place
        .map(|(_, prefix)| {
            format!(
                "{prefix}{}",
                if location.is_empty() {
                    "body"
                } else {
                    location
                }
            )
        })
        .unwrap_or_default();
    let type_ids: HashSet<&str> = candidate
        .data_types
        .iter()
        .map(|named| named.id.as_str())
        .collect();
    let mut places: HashMap<Uuid, HeldPlace<'_>> = HashMap::new();
    for store in &telemetry.stores {
        if !kinds.contains(&store.kind.as_str()) {
            continue;
        }
        // A RUM application's session replays: the application its key names.
        if store.kind == kind::TELEMETRY_SESSION_REPLAYS {
            let owner = store
                .store_key
                .as_deref()
                .and_then(telemetry_store_key_owner)
                .unwrap_or_default()
                .to_lowercase();
            let application = applications
                .iter()
                .find(|application| application.id.to_string() == owner);
            if let (Some(application), Some((signal, _))) = (application, replay_place) {
                places.insert(
                    store.id,
                    HeldPlace {
                        store,
                        owner_id: application.id.to_string(),
                        owner_name: application.name.clone(),
                        owner_kind: Some(RUM_APPLICATION_OWNER_KIND),
                        location: replay_location.to_lowercase(),
                        signal: Some(signal),
                    },
                );
            }
            continue;
        }
        let service = store
            .service_id
            .and_then(|id| services.iter().find(|service| service.id == id));
        if let Some(service) = service {
            places.insert(
                store.id,
                HeldPlace {
                    store,
                    owner_id: service.id.to_string(),
                    owner_name: service.name.clone(),
                    owner_kind: None,
                    location: location.to_lowercase(),
                    signal: None,
                },
            );
        }
    }
    let place_of = |finding: &FindingRow| finding.data_store_id.and_then(|id| places.get(&id));
    let is_at_its_place = |finding: &FindingRow| {
        place_of(finding).is_some_and(|place| finding.location.to_lowercase() == place.location)
    };
    let matching: Vec<&FindingRow> = telemetry
        .findings
        .iter()
        .filter(|finding| {
            let Some(place) = place_of(finding) else {
                return false;
            };
            type_ids.contains(finding.data_type_id.as_str())
                // A session replay's finding of the candidate's own kind of record alone - and
                // of a session, its own part: a tag's point is told of what the sessions' tags
                // held, a user's of what their users' details held.
                && match place.signal {
                    None => true,
                    Some(signal) => {
                        rum_telemetry_leak_signal(Some(&place.store.kind), Some(&finding.location))
                            == Some(signal)
                            && (signal != RumTelemetryLeakSignal::RumSessions
                                || rum_session_part(Some(&finding.location))
                                    == rum_session_part(Some(&place.location)))
                    }
                }
        })
        .collect();
    let same_location_first = matching
        .iter()
        .filter(|finding| is_at_its_place(finding))
        .chain(matching.iter().filter(|finding| !is_at_its_place(finding)));
    let mut held = HeldBefore::default();
    for finding in same_location_first {
        if held.held_before.len() >= MAX_HELD_BEFORE {
            break;
        }
        let Some(place) = place_of(finding).filter(|_| !finding.location.is_empty()) else {
            continue;
        };
        held.held_before.push(ProductionReviewLeakHeldBeforeJson {
            service_id: place.owner_id.clone(),
            service_name: place.owner_name.clone(),
            owner_kind: place.owner_kind.map(str::to_string),
            store_kind: place.store.kind.clone(),
            location: utf16_prefix(&finding.location, 300).to_string(),
            data_type_name: utf16_prefix(&finding.data_type_name, 100).to_string(),
            last_seen_at: iso(finding.last_seen_at),
        });
        if finding.is_scrubbed && held.masked_by.is_none() && is_at_its_place(finding) {
            held.masked_by = Some(String::new());
        }
    }
    let at = if location.is_empty() {
        "body"
    } else {
        location
    };
    // A scrub rule of the service, or of every service, that reaches the place.
    for service in services {
        for store_kind in kinds
            .iter()
            .filter(|kind| **kind != kind::TELEMETRY_SESSION_REPLAYS)
        {
            for named in &candidate.data_types {
                let service_id = service.id.to_string();
                if let Some(rule) = find_covering_scrub_rule(
                    &telemetry.coverage,
                    &TelemetryFindingReference {
                        kind: store_kind,
                        data_type_id: &named.id,
                        location: at,
                        service_id: Some(&service_id),
                        is_found_by_context: None,
                        is_found_by_model: None,
                    },
                ) {
                    held.masked_by = Some(utf16_prefix(&rule.name, 200).to_string());
                    return held;
                }
            }
        }
    }
    // A front end's records are no service's: only a rule of every service reaches its browser
    // logs and spans, and of a session's details its tags alone - none a session's user.
    if replay_place.is_some()
        && !applications.is_empty()
        && kinds.contains(&kind::TELEMETRY_SESSION_REPLAYS)
    {
        for named in &candidate.data_types {
            if let Some(rule) = find_covering_scrub_rule(
                &telemetry.coverage,
                &TelemetryFindingReference {
                    kind: kind::TELEMETRY_SESSION_REPLAYS,
                    data_type_id: &named.id,
                    location: &replay_location,
                    service_id: None,
                    is_found_by_context: None,
                    is_found_by_model: None,
                },
            ) {
                held.masked_by = Some(utf16_prefix(&rule.name, 200).to_string());
                return held;
            }
        }
    }
    held
}

/// `readTableKnown`: what Data Security knows of a migration candidate's table - the store it
/// is in (the one the repository's own services use, else one of production's, else the one
/// whose columns were found holding data most lately) and what that store and the table hold.
/// None when no store of the project is known to hold a table of that name.
pub fn read_table_known(
    candidate: &SensitiveDataCandidate,
    knowledge: &TableKnowledge,
) -> Option<(ProductionReviewLeakStoreJson, ProductionReviewLeakTableJson)> {
    let table = js_trim(candidate.where_.as_deref().unwrap_or_default()).to_lowercase();
    if candidate.kind != SensitiveDataLeakKind::Migration || table.is_empty() {
        return None;
    }
    let findings: Vec<&FindingRow> = knowledge
        .findings
        .iter()
        .filter(|finding| parse_column_location(&finding.location, &table).is_some())
        .collect();
    let assets: Vec<&TableAsset> = knowledge
        .assets
        .iter()
        .filter(|asset| asset.name.to_lowercase() == table && asset.data_store_id.is_some())
        .collect();
    let holding: Vec<&StoreRow> = knowledge
        .stores
        .iter()
        .filter(|store| {
            findings
                .iter()
                .any(|finding| finding.data_store_id == Some(store.id))
                || assets
                    .iter()
                    .any(|asset| asset.data_store_id == Some(store.id))
        })
        .collect();
    if holding.is_empty() {
        return None;
    }
    let rank_of =
        |store: &StoreRow| -> [i64; 4] {
            let own: Vec<&&FindingRow> = findings
                .iter()
                .filter(|finding| finding.data_store_id == Some(store.id))
                .collect();
            let newest = own
                .iter()
                .map(|finding| time_of(finding.last_seen_at))
                .fold(0, i64::max);
            [
                i64::from(assets.iter().any(|asset| {
                    asset.data_store_id == Some(store.id) && asset.is_used_by_repository
                })),
                i64::from(
                    store.environment.as_deref()
                        == Some(crate::data_security::kinds::environment::PRODUCTION),
                ),
                i64::from(!own.is_empty()),
                newest,
            ]
        };
    let mut ranked = holding;
    ranked.sort_by(|a, b| {
        rank_of(b)
            .cmp(&rank_of(a))
            .then_with(|| locale_compare(&a.name, &b.name))
    });
    let store = ranked[0];
    let mut in_store: Vec<&FindingRow> = findings
        .iter()
        .copied()
        .filter(|finding| finding.data_store_id == Some(store.id))
        .collect();
    in_store.sort_by_key(|finding| std::cmp::Reverse(time_of(finding.last_seen_at)));
    let asset = assets
        .iter()
        .find(|asset| asset.data_store_id == Some(store.id));
    let type_ids: HashSet<&str> = candidate
        .data_types
        .iter()
        .map(|named| named.id.as_str())
        .collect();
    let located = in_store
        .first()
        .and_then(|finding| parse_column_location(&finding.location, &table));
    let asset_name = asset
        .map(|asset| {
            [asset.schema_name.as_str(), asset.name.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(".")
        })
        .unwrap_or_default();
    let table_name = located
        .map(|located| located.table)
        .filter(|name| !name.is_empty())
        .or_else(|| (!asset_name.is_empty()).then_some(asset_name))
        .or_else(|| candidate.where_.clone())
        .unwrap_or_default();
    let mut store_json = to_store_json(store, effective_sensitivity(store));
    store_json.exposure = store
        .exposure
        .clone()
        .filter(|exposure| EXPOSURES_A_COLUMN_INHERITS.contains(&exposure.as_str()));
    store_json.is_not_encrypted_at_rest = store.is_not_encrypted_at_rest.then_some(true);
    Some((
        store_json,
        ProductionReviewLeakTableJson {
            name: utf16_prefix(&table_name, 200).to_string(),
            data_type_names: names_by_sensitivity(&in_store)
                .into_iter()
                .take(MAX_TABLE_DATA_TYPES)
                .collect(),
            same_data: in_store
                .iter()
                .filter(|finding| type_ids.contains(finding.data_type_id.as_str()))
                .take(MAX_SAME_DATA_COLUMNS)
                .map(|finding| ProductionReviewLeakTableColumnJson {
                    location: utf16_prefix(&finding.location, 300).to_string(),
                    data_type_name: utf16_prefix(&finding.data_type_name, 100).to_string(),
                    last_seen_at: iso(finding.last_seen_at),
                })
                .collect(),
            other_store_count: u64::try_from(ranked.len() - 1).unwrap_or(0),
        },
    ))
}

/// `toPoint`: a candidate as the point the review keeps - or none when what the project knows
/// says it is none: a store marked Public By Design, made public; a store whose data Data
/// Security would raise nothing for.
pub fn to_point(
    candidate: &SensitiveDataCandidate,
    stores: &[StoreRow],
    telemetry: &TelemetryKnowledge,
    tables: Option<&TableKnowledge>,
    is_fail_on: bool,
    occurrences: &mut HashMap<String, usize>,
) -> Option<ProductionReviewLeakJson> {
    let mut sensitivity = candidate.sensitivity;
    let mut is_blocking = candidate.is_blocking;
    let mut production = ProductionReviewLeakProductionJson::default();
    if candidate.kind == SensitiveDataLeakKind::Infrastructure {
        if let Some(store) = find_store(candidate, stores) {
            if store.is_public_by_design
                && PUBLIC_BY_DESIGN_CHECK_IDS.contains(&candidate.check_id.as_str())
            {
                return None;
            }
            sensitivity = effective_sensitivity(store);
            // Data Security raises no issue on this store for it: no point either.
            if !raises_an_issue(&candidate.check_id, sensitivity) {
                return None;
            }
            is_blocking = PUBLIC_STORE_CHECK_IDS.contains(&candidate.check_id.as_str())
                && is_sensitive(sensitivity);
            production.store = Some(to_store_json(store, sensitivity));
        }
    }
    if candidate.kind == SensitiveDataLeakKind::Telemetry {
        let known = read_held_before(candidate, telemetry);
        if !known.held_before.is_empty() {
            production.held_before = Some(known.held_before);
        }
        production.masked_at_ingest_by = known.masked_by;
    }
    // A migration's table: the store it is in and what it holds - which sharpens what the point
    // says, never how bad it is.
    if candidate.kind == SensitiveDataLeakKind::Migration {
        if let Some((store, table)) = tables.and_then(|tables| read_table_known(candidate, tables))
        {
            production.store = Some(store);
            production.table = Some(table);
        }
    }
    Some(to_leak_point(LeakPointInput {
        candidate,
        known_sensitivity: Some(sensitivity),
        is_blocking: Some(is_blocking),
        is_fail_on,
        occurrences,
        production: Some(production),
    }))
}

#[cfg(test)]
mod tests;
