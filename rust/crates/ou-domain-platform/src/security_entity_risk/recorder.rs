//! The risk of each user, host and address (Node's `SecurityEntityRiskRecorder`): every detection
//! source hands what it found here, and each finding adds its points to the risk of the entities it
//! names - one row per entity (`SecurityEntityRisk`), its sources in it ([`super::score`] says how
//! they count). When an entity's risk from sources new since its last risk case reaches the
//! project's threshold, and the project opens cases from risk, a detection about the entity is
//! handed to the case ingest: it joins the open case about the entity, or opens one.
//!
//! One project's risk is written under one lock, by the sources and by the refresh every 15
//! minutes alike, so two of them never add to one row at once. The cases are recorded once the lock
//! is given back, and an entity is marked as having raised its case only then: until it is, the
//! refresh finds it due, and raises the case that could not be written. A source that judges the
//! same events again when something could not be written is told so
//! ([`EntityRisk::record_of_run`]); for any other, risk is what may be missing, and it goes on.
//! One that is brought its events once, as a connected product's alerts are, notes their risk
//! before it stores them ([`EntityRisk::note`]): no server that stops in between loses it.

use super::score::{
    add_observation, compute, criticality_weight, entity_risk_key, find_criticality_rule,
    is_criticality, is_risk_entity_type, read_contributions, read_risk_case_threshold,
    risk_detection_severity, risk_entities, risk_level, risk_since_last_case,
    should_raise_risk_case, update_history, Contribution, CriticalityRule, Observation, Summary,
    ENTITY_RISK_HISTORY_IN_DAYS, ENTITY_RISK_WINDOW_IN_DAYS,
};
use crate::data_security::feed::store_link;
use crate::data_security::integrations::dashboard_of;
use crate::data_security::kinds::data_store_key_of_entity;
use crate::security_case_ingest::{
    record_detections_of_run, SecurityDetectionSignal, LONGEST_WAIT_FOR_CASES,
};
use crate::security_kept_matches::{Failure, Unwritten, Written};
use crate::security_signals::entities::SecurityEntity;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore, SemaphoreError};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_runtime::job_failures::one_failed;
use ou_wire::{storable_json, storable_text};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// The most entities one call takes in, per project (`ENTITY_RISK_ENTITIES_PER_CALL`).
pub const ENTITIES_PER_CALL: usize = 500;
/// The most rows one turn of the refresh works out again, per project
/// (`ENTITY_RISK_REFRESH_ROWS_PER_PROJECT`).
pub const REFRESH_ROWS_PER_PROJECT: i64 = 2000;
/// The most projects one turn of the refresh visits (`ENTITY_RISK_REFRESH_PROJECTS_PER_TURN`).
pub const REFRESH_PROJECTS_PER_TURN: usize = 500;
/// The most rows of a project one read takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;
/// The detection an entity's risk raises is named so (`ENTITY_RISK_DETECTION_NAME`).
pub const ENTITY_RISK_DETECTION_NAME: &str = "Risk threshold";
/// The sources a risk case's description lists (`ENTITY_RISK_MARKDOWN_SOURCE_LIMIT`).
const MARKDOWN_SOURCE_LIMIT: usize = 10;
/// The lock a project's risk is written under.
const LOCK_NAMESPACE: &str = "SecurityEntityRisk";
/// `SecurityEntityRisk.entityValue` is `character varying(500)`.
const MAX_ENTITY_VALUE_LENGTH: usize = 500;

fn cut_entity_value(value: &str) -> String {
    if value.chars().count() <= MAX_ENTITY_VALUE_LENGTH {
        return value.to_string();
    }
    let kept: String = value
        .chars()
        .take(MAX_ENTITY_VALUE_LENGTH.saturating_sub(1))
        .collect();
    format!("{kept}…")
}

/// What a detection source found about entities (`SecurityRiskFinding`).
#[derive(Debug, Clone, Default)]
pub struct RiskFinding {
    /// The project.
    pub project_id: Uuid,
    /// The entities it names: (type, value).
    pub entities: Vec<(String, String)>,
    /// The finding, as one source's observation (its `seen_at`, firing key and all).
    pub observation: Observation,
}

/// The project's say in its risk (`SecurityEntityRiskSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RiskSettings {
    /// Whether risk opens cases.
    pub(crate) is_risk_case_enabled: bool,
    /// At what.
    pub(crate) threshold: i64,
}

/// `getSettings`: whether the project opens cases from risk, and at what.
///
/// # Errors
///
/// When the project cannot be read.
pub(crate) async fn risk_settings(pool: &PgPool, project_id: Uuid) -> Result<RiskSettings, String> {
    let row = sqlx::query(
        r#"SELECT "enableSecurityRiskCases", "securityRiskCaseThreshold" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("The project's risk settings could not be read: {error}"))?;
    let enabled = row.as_ref().and_then(|row| {
        row.try_get::<Option<bool>, _>("enableSecurityRiskCases")
            .ok()
            .flatten()
    });
    let threshold = row.as_ref().and_then(|row| {
        row.try_get::<Option<i32>, _>("securityRiskCaseThreshold")
            .ok()
            .flatten()
    });
    Ok(RiskSettings {
        is_risk_case_enabled: enabled == Some(true),
        threshold: read_risk_case_threshold(threshold.map(|t| json!(t)).as_ref()),
    })
}

/// What a call did (`SecurityEntityRiskRecordResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecordResult {
    /// Rows written.
    pub entities_updated: u64,
    /// Risk cases raised.
    pub risk_cases_raised: u64,
}

/// Risk that is written, and the cases it raises: those are for [`EntityRisk::raise`], once the
/// cases of the findings themselves are there. Until then their entities are due a refresh, which
/// raises them when nobody else does.
#[derive(Debug, Default)]
pub(crate) struct NotedRisk {
    entities_updated: u64,
    raised: Vec<RaisedCase>,
}

impl NotedRisk {
    /// This, and what was noted after it: of an entity whose risk raises a case in both, the
    /// later one.
    pub(crate) fn and(mut self, later: Self) -> Self {
        self.entities_updated += later.entities_updated;
        self.raised.retain(|case| {
            let is_same = |other: &RaisedCase| {
                other.signal.project_id == case.signal.project_id
                    && other.entity_key == case.entity_key
            };
            !later.raised.iter().any(is_same)
        });
        self.raised.extend(later.raised);
        self
    }
}

/// What a source found about one entity.
struct ObservedEntity {
    key: String,
    /// Its type and value.
    entity: (String, String),
    observations: Vec<Observation>,
}

/// The entities the findings name, at most [`ENTITIES_PER_CALL`], in the order named.
fn observed_entities(findings: &[RiskFinding]) -> Vec<ObservedEntity> {
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut observed: Vec<ObservedEntity> = Vec::new();
    for finding in findings {
        for entity in risk_entities(&finding.entities) {
            let key = entity_risk_key(&entity.1);
            let place = match places.get(&key) {
                Some(place) => *place,
                None if observed.len() >= ENTITIES_PER_CALL => continue,
                None => {
                    places.insert(key.clone(), observed.len());
                    observed.push(ObservedEntity {
                        key,
                        entity,
                        observations: Vec::new(),
                    });
                    observed.len() - 1
                }
            };
            if let Some(entity) = observed.get_mut(place) {
                entity.observations.push(finding.observation.clone());
            }
        }
    }
    observed
}

/// A case an entity's risk raises, and what its row says once the case is there.
#[derive(Debug)]
struct RaisedCase {
    signal: SecurityDetectionSignal,
    entity_key: String,
    /// When its risk raised the one before.
    last_case_at: Option<DateTime<Utc>>,
    raised_at: DateTime<Utc>,
    /// When its next source stops counting.
    expires_at: Option<DateTime<Utc>>,
}

/// A risk row, as the recorder reads it (`ROW_SELECT`).
#[derive(Debug, Clone)]
struct RiskRow {
    id: Uuid,
    entity_type: Option<String>,
    entity_value: Option<String>,
    entity_key: Option<String>,
    contributions: Option<Value>,
    risk_history: Option<Value>,
    risk_case_at: Option<DateTime<Utc>>,
    last_risk_at: Option<DateTime<Utc>>,
}

const ROW_COLUMNS: &str = r#""_id", "entityType", "entityValue", "entityKey", "contributions", "riskHistory", "riskCaseAt", "riskScore", "lastRiskAt""#;

fn read_row(row: &sqlx::postgres::PgRow) -> Option<RiskRow> {
    Some(RiskRow {
        id: row.try_get("_id").ok()?,
        entity_type: row.try_get("entityType").ok().flatten(),
        entity_value: row.try_get("entityValue").ok().flatten(),
        entity_key: row.try_get("entityKey").ok().flatten(),
        contributions: row.try_get("contributions").ok().flatten(),
        risk_history: row.try_get("riskHistory").ok().flatten(),
        risk_case_at: row.try_get("riskCaseAt").ok().flatten(),
        last_risk_at: row.try_get("lastRiskAt").ok().flatten(),
    })
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `getDateAsFormattedString`.
fn formatted_date(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %-I:%M %p UTC").to_string()
}

/// The entity risk of the project's users, hosts and addresses: the server's stores.
#[derive(Clone)]
pub struct EntityRisk {
    deps: ExecutorDeps,
}

impl std::fmt::Debug for EntityRisk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EntityRisk").finish_non_exhaustive()
    }
}

/// Human-readable display label and optional dashboard link for a data store entity so risk
/// cases name the store ("S3 bucket s3-site") instead of its internal key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DataStoreDisplay {
    label: String,
    link: String,
}

fn short_data_store_kind(kind: &str) -> &str {
    match kind.trim() {
        "AWS S3 Bucket" => "S3 bucket",
        "AWS RDS Instance" => "RDS instance",
        "AWS Aurora Cluster" => "Aurora cluster",
        "AWS RDS Snapshot" => "RDS snapshot",
        "AWS DynamoDB Table" => "DynamoDB table",
        "AWS Redshift Cluster" => "Redshift cluster",
        "AWS DocumentDB Cluster" => "DocumentDB cluster",
        "AWS OpenSearch Domain" => "OpenSearch domain",
        "AWS ElastiCache Cluster" => "ElastiCache cluster",
        "AWS EFS File System" => "EFS file system",
        "Azure Storage Account" => "Azure storage account",
        "Azure SQL Database" => "Azure SQL database",
        "Azure Cosmos DB Account" => "Azure Cosmos DB account",
        "Azure PostgreSQL Server" => "Azure PostgreSQL server",
        "Azure MySQL Server" => "Azure MySQL server",
        "Google Cloud Storage Bucket" => "Cloud Storage bucket",
        "Google Cloud SQL Instance" => "Cloud SQL instance",
        "Google BigQuery Dataset" => "BigQuery dataset",
        "Google Firestore Database" => "Firestore database",
        "Google Spanner Instance" => "Spanner instance",
        "Google Bigtable Instance" => "Bigtable instance",
        other => other,
    }
}

fn format_data_store_display_label(kind: &str, name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let kind_label = short_data_store_kind(kind);
    if kind_label.is_empty() {
        Some(name.to_string())
    } else {
        Some(format!("{kind_label} {name}"))
    }
}

async fn resolve_data_store_display(
    deps: &ExecutorDeps,
    project_id: Uuid,
    entity_value: &str,
) -> Option<DataStoreDisplay> {
    let store_key = data_store_key_of_entity(entity_value)?;
    let row = match sqlx::query(
        r#"SELECT "_id", "name", "kind"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "storeKey" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(store_key)
    .fetch_optional(&deps.pool)
    .await
    {
        Ok(Some(row)) => Some(row),
        Ok(None) => match Uuid::parse_str(store_key) {
            Ok(id) => sqlx::query(
                r#"SELECT "_id", "name", "kind"
                   FROM "DataStore"
                   WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(id)
            .fetch_optional(&deps.pool)
            .await
            .ok()
            .flatten(),
            Err(_) => None,
        },
        Err(_) => None,
    }?;
    let id: Uuid = row.try_get("_id").ok()?;
    let name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_default();
    let kind: String = row
        .try_get::<Option<String>, _>("kind")
        .ok()
        .flatten()
        .unwrap_or_default();
    let label = format_data_store_display_label(&kind, &name)?;
    let link = store_link(&dashboard_of(deps), project_id, id);
    Some(DataStoreDisplay { label, link })
}

/// `entityRiskMarkdown`: what a risk case says. The entity's value and the sources' names come
/// from events and people, so each is code or escaped text.
fn risk_markdown(
    (entity_type, entity_value): (&str, &str),
    store_display: Option<&DataStoreDisplay>,
    summary: &Summary,
    level: &str,
    threshold: i64,
    criticality: Option<&str>,
) -> String {
    let count = summary.contributors.len();
    let entity_ref = match store_display {
        Some(display) => {
            FeedMarkdown::link(MarkdownArg::Text(&display.label), &display.link).into_string()
        }
        None => FeedMarkdown::code(entity_value).into_string(),
    };
    let mut parts = vec![FeedMarkdown::builder()
        .lit("The risk of ")
        .lit(&entity_ref)
        .lit(" (")
        .text(entity_type)
        .lit(&format!(
            ") reached **{}**, {level} against the project's threshold of {threshold}. {count} source{} found it in the last {ENTITY_RISK_WINDOW_IN_DAYS} days:",
            summary.score,
            if count == 1 { "" } else { "s" }
        ))
        .build()
        .into_string()];
    let shown: Vec<String> = summary
        .contributors
        .iter()
        .take(MARKDOWN_SOURCE_LIMIT)
        .map(|contribution| {
            let name = if contribution.source_name.is_empty() {
                &contribution.source
            } else {
                &contribution.source_name
            };
            let last = ou_security::log_parsers::js::js_date_parse(&contribution.last_seen_at)
                .map(formatted_date)
                .unwrap_or_default();
            let fired = if contribution.hits == 1 {
                "once".to_string()
            } else {
                format!("{} times", contribution.hits)
            };
            format!(
                "- {}",
                FeedMarkdown::builder()
                    .lit("**")
                    .text(name)
                    .lit("** (")
                    .text(&contribution.source)
                    .lit(", ")
                    .text(&contribution.severity)
                    .lit(&format!(
                        "): {} point{}, fired {fired}, last ",
                        contribution.points,
                        if contribution.points == 1 { "" } else { "s" }
                    ))
                    .text(&last)
                    .build()
                    .into_string()
            )
        })
        .collect();
    parts.push(shown.join("\n"));
    if count > MARKDOWN_SOURCE_LIMIT {
        parts.push(format!(
            "And {} more, on the entity's page.",
            count - MARKDOWN_SOURCE_LIMIT
        ));
    }
    if let Some(criticality) = criticality {
        parts.push(
            FeedMarkdown::builder()
                .lit("Its criticality, ")
                .text(criticality)
                .lit(&format!(
                    ", weighs its risk ×{}.",
                    ou_security::log_parsers::js::js_number_to_string(criticality_weight(Some(
                        criticality
                    )))
                ))
                .build()
                .into_string(),
        );
    }
    parts.join("\n\n")
}

/// `buildEntityRiskSignal`: the detection an entity's risk raises at `now`, its first since the
/// one of `last_case_at`.
fn risk_signal(
    project_id: Uuid,
    (entity_type, entity_value): (&str, &str),
    store_display: Option<&DataStoreDisplay>,
    summary: &Summary,
    criticality: Option<&str>,
    threshold: i64,
    (last_case_at, now): (Option<DateTime<Utc>>, DateTime<Utc>),
) -> SecurityDetectionSignal {
    let level = risk_level(summary.score, threshold);
    let title_subject = store_display.map_or(entity_value, |display| display.label.as_str());
    SecurityDetectionSignal {
        project_id,
        source: "Entity Risk".to_string(),
        fingerprint: format!("entity-risk:{}", entity_risk_key(entity_value)),
        title: format!("{level} risk — {title_subject}"),
        description: Some(risk_markdown(
            (entity_type, entity_value),
            store_display,
            summary,
            level,
            threshold,
            criticality,
        )),
        severity: risk_detection_severity(summary.score, threshold).to_string(),
        event_count: summary
            .contributors
            .iter()
            .map(|contribution| u64::try_from(contribution.hits).unwrap_or(0))
            .sum(),
        group_value: Some(entity_value.to_string()),
        entities: vec![SecurityEntity::new(entity_type, entity_value)],
        mitre_tactics: summary.mitre_tactics.clone(),
        mitre_techniques: summary.mitre_techniques.clone(),
        rule_name: Some(ENTITY_RISK_DETECTION_NAME.to_string()),
        seen_at: now,
        // Raised again until its row says that the case is there.
        firing_key: Some(format!(
            "risk:{}",
            last_case_at.map_or(0, |at| at.timestamp_millis())
        )),
        is_brought_again: true,
        ..SecurityDetectionSignal::default()
    }
}

struct RiskRowWrite<'a> {
    project_id: Uuid,
    entity_key: &'a str,
    entity: &'a (String, String),
    row: Option<&'a RiskRow>,
    contributions: &'a [Contribution],
    rules: &'a [CriticalityRule],
    settings: RiskSettings,
    now: DateTime<Utc>,
}

impl EntityRisk {
    /// Over the server's stores.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }

    /// `SecurityEntityCriticalityService.getRules`: the project's list, as the score reads it - an
    /// entry for a kind that carries no risk names nobody. Of a list too long to be read whole,
    /// what somebody wrote comes first, before what OneUptime keeps in it.
    ///
    /// # Errors
    ///
    /// When the list cannot be read.
    pub async fn criticality_rules(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<CriticalityRule>, String> {
        let rows = sqlx::query(
            r#"SELECT "value", "entityType", "criticality" FROM "SecurityEntityCriticality"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY ("createdByActorType" = 'System') IS TRUE LIMIT $2"#,
        )
        .bind(project_id)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("The project's critical entities could not be read: {error}"))?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let value: String = row.try_get::<Option<String>, _>("value").ok().flatten()?;
                let entity_type: Option<String> = row.try_get("entityType").ok().flatten();
                let criticality: String = row
                    .try_get::<Option<String>, _>("criticality")
                    .ok()
                    .flatten()?;
                if value.is_empty()
                    || !is_criticality(&criticality)
                    || entity_type
                        .as_deref()
                        .is_some_and(|kind| !kind.is_empty() && !is_risk_entity_type(kind))
                {
                    return None;
                }
                Some(CriticalityRule {
                    value,
                    entity_type: entity_type.filter(|kind| is_risk_entity_type(kind)),
                    criticality,
                })
            })
            .collect())
    }

    /// The lock a project's risk is written under, waited for `wait` at most.
    async fn lock_project(&self, project_id: Uuid, wait: StdDuration) -> Result<HeldLock, Failure> {
        let semaphore = Semaphore::from_backend(self.deps.valkey.as_deref());
        let mut request = LockRequest::new(LOCK_NAMESPACE, project_id.to_string());
        request.lock_timeout = Some(StdDuration::from_secs(120));
        request.acquire_timeout = Some(wait.max(StdDuration::from_secs(1)));
        semaphore.lock(request).await.map_err(|error| {
            let said = format!("The project's risk lock could not be taken: {error}");
            match error {
                SemaphoreError::Timeout { .. } => Failure::of_busy("risk", said),
                _ => Failure::from(said),
            }
        })
    }

    async fn release(&self, held: &HeldLock) {
        let semaphore = Semaphore::from_backend(self.deps.valkey.as_deref());
        if let Err(error) = semaphore.release(held).await {
            tracing::debug!(error = %error, "SecurityEntityRiskRecorder: the risk lock runs out on its own");
        }
    }
}

impl EntityRisk {
    /// `record`: the findings' risk, project by project. Never fails.
    pub async fn record(&self, findings: Vec<RiskFinding>) -> RecordResult {
        let noted = self.note(findings).await;
        RecordResult {
            entities_updated: noted.entities_updated,
            risk_cases_raised: self.raise(noted).await,
        }
    }

    /// Writes the findings' risk, project by project, and raises no case yet. Never fails.
    pub(crate) async fn note(&self, findings: Vec<RiskFinding>) -> NotedRisk {
        let mut by_project: BTreeMap<Uuid, Vec<RiskFinding>> = BTreeMap::new();
        for finding in findings {
            by_project
                .entry(finding.project_id)
                .or_default()
                .push(finding);
        }
        let mut noted = NotedRisk::default();
        for (project_id, findings) in by_project {
            let (project, _) = self
                .note_project(project_id, findings, LONGEST_WAIT_FOR_CASES)
                .await;
            noted = noted.and(project);
        }
        noted
    }

    /// Raises the cases of risk that was noted: how many are there. The others stay due, for the
    /// next refresh.
    pub(crate) async fn raise(&self, noted: NotedRisk) -> u64 {
        let mut by_project: BTreeMap<Uuid, Vec<RaisedCase>> = BTreeMap::new();
        for case in noted.raised {
            by_project
                .entry(case.signal.project_id)
                .or_default()
                .push(case);
        }
        let mut there = 0;
        for (project_id, raised) in by_project {
            there += self
                .raise_cases(project_id, raised, LONGEST_WAIT_FOR_CASES)
                .await;
        }
        there
    }

    /// The risk of what a run found, all of one project's, for a source that judges the same
    /// events again when something could not be written: what of it could not be. A case that risk
    /// raises is none of it, as the refresh raises it again. `wait` is how long it waits for the
    /// project's lock.
    pub(crate) async fn record_of_run(
        &self,
        project_id: Uuid,
        findings: Vec<RiskFinding>,
        wait: StdDuration,
    ) -> Unwritten {
        let (noted, unwritten) = self.note_project(project_id, findings, wait).await;
        // Once the lock is given back.
        self.raise_cases(project_id, noted.raised, wait).await;
        unwritten
    }

    /// `recordProject`: one project's findings, written under its lock. What was, and what could
    /// not be.
    async fn note_project(
        &self,
        project_id: Uuid,
        mut findings: Vec<RiskFinding>,
        wait: StdDuration,
    ) -> (NotedRisk, Unwritten) {
        findings.retain(|finding| finding.observation.points > 0);
        let observed = observed_entities(&findings);
        let mut noted = NotedRisk::default();
        let mut unwritten = Unwritten::default();
        if observed.is_empty() {
            return (noted, unwritten);
        }
        let held = match self.lock_project(project_id, wait).await {
            Ok(held) => held,
            Err(failure) => {
                tracing::error!(%project_id, error = %failure, "SecurityEntityRiskRecorder: could not record the risk of the project's findings");
                unwritten.add(Written::Risk, observed.len(), failure);
                return (noted, unwritten);
            }
        };
        let written = self
            .write_observed(project_id, &observed, &mut noted, &mut unwritten)
            .await;
        self.release(&held).await;
        if let Err(failure) = written {
            tracing::error!(%project_id, error = %failure, "SecurityEntityRiskRecorder: could not record the risk of the project's findings");
            unwritten.add(Written::Risk, observed.len(), failure);
        }
        (noted, unwritten)
    }

    /// Adds what was found to each entity's row, and `noted` those rows and the cases they raise.
    async fn write_observed(
        &self,
        project_id: Uuid,
        observed: &[ObservedEntity],
        noted: &mut NotedRisk,
        unwritten: &mut Unwritten,
    ) -> Result<(), Failure> {
        let now = crate::security_data_hooks::common::now();
        let settings = risk_settings(&self.deps.pool, project_id).await?;
        let rules = self.criticality_rules(project_id).await?;
        let keys: Vec<&str> = observed.iter().map(|entity| entity.key.as_str()).collect();
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {ROW_COLUMNS} FROM "SecurityEntityRisk"
               WHERE "projectId" = $1 AND "entityKey" = ANY($2) AND "deletedAt" IS NULL LIMIT $3"#
        )))
        .bind(project_id)
        .bind(&keys)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| Failure::of_statement("The risk rows could not be read", &error))?;
        let rows_by_key: BTreeMap<String, RiskRow> = rows
            .iter()
            .filter_map(read_row)
            .filter_map(|row| Some((row.entity_key.clone()?, row)))
            .collect();
        for entity in observed {
            let row = rows_by_key.get(&entity.key);
            let mut contributions =
                read_contributions(row.and_then(|row| row.contributions.as_ref()));
            let mut is_changed = false;
            let mut ordered = entity.observations.clone();
            for observation in &mut ordered {
                // A finding from the future (a skewed clock) counts from now.
                observation.seen_at = observation.seen_at.min(now);
            }
            ordered.sort_by_key(|observation| observation.seen_at);
            for observation in &ordered {
                if let Some(next) = add_observation(&contributions, observation, now) {
                    contributions = next;
                    is_changed = true;
                }
            }
            // Every finding a firing its sources counted already: the risk is as that firing left
            // it, so nothing is written.
            if row.is_some() && !is_changed {
                continue;
            }
            let (entity_type, value) = &entity.entity;
            let named = match row {
                Some(row) => (
                    row.entity_type
                        .clone()
                        .unwrap_or_else(|| entity_type.clone()),
                    row.entity_value.clone().unwrap_or_else(|| value.clone()),
                ),
                None => (entity_type.clone(), value.clone()),
            };
            let written = self
                .write_row(&RiskRowWrite {
                    project_id,
                    entity_key: &entity.key,
                    entity: &named,
                    row,
                    contributions: &contributions,
                    rules: &rules,
                    settings,
                    now,
                })
                .await;
            match written {
                Ok(case) => {
                    noted.entities_updated += 1;
                    noted.raised.extend(case);
                }
                Err(failure) => {
                    tracing::error!(%project_id, error = %failure, "SecurityEntityRiskRecorder: could not record the risk of an entity of the project");
                    unwritten.add(Written::Risk, 1, failure);
                }
            }
        }
        Ok(())
    }

    /// Records the cases that risk raises, and marks on the row of each entity that its case is
    /// there: how many are. The others stay due, for the next refresh.
    async fn raise_cases(
        &self,
        project_id: Uuid,
        raised: Vec<RaisedCase>,
        wait: StdDuration,
    ) -> u64 {
        if raised.is_empty() {
            return 0;
        }
        let signals: Vec<SecurityDetectionSignal> =
            raised.iter().map(|case| case.signal.clone()).collect();
        let ingested = record_detections_of_run(&self.deps, project_id, &signals, wait).await;
        let missing: BTreeSet<String> = ingested
            .not_recorded
            .into_iter()
            .map(|(fingerprint, _)| fingerprint)
            .collect();
        let mut there = 0;
        for case in &raised {
            if missing.contains(&case.signal.fingerprint) {
                continue;
            }
            there += 1;
            let marked = sqlx::query(
                r#"UPDATE "SecurityEntityRisk"
                   SET "riskCaseAt" = $3, "riskExpiresAt" = $4, "updatedAt" = now()
                   WHERE "projectId" = $1 AND "entityKey" = $2 AND "deletedAt" IS NULL
                     AND "riskCaseAt" IS NOT DISTINCT FROM $5"#,
            )
            .bind(project_id)
            .bind(&case.entity_key)
            .bind(case.raised_at)
            .bind(case.expires_at)
            .bind(case.last_case_at)
            .execute(&self.deps.pool)
            .await;
            if let Err(error) = marked {
                tracing::error!(%project_id, %error, "SecurityEntityRiskRecorder: an entity could not be marked as having raised its case; the next refresh does it");
            }
        }
        there
    }

    /// `writeRow`: one entity's row once its sources are what they are now - its score and
    /// criticality, its ATT&CK ids, when its next source stops counting, and its history. The case
    /// its risk raises, when it raises one: the entity is due a refresh until that is there.
    async fn write_row(&self, write: &RiskRowWrite<'_>) -> Result<Option<RaisedCase>, Failure> {
        let RiskRowWrite {
            project_id,
            entity_key,
            entity: (entity_type, entity_value),
            row,
            contributions,
            rules,
            settings,
            now,
        } = *write;
        let criticality = find_criticality_rule((entity_type, entity_value), rules)
            .map(|rule| rule.criticality.clone());
        let summary = compute(contributions, criticality.as_deref(), now);
        let last_case_at = row.and_then(|row| row.risk_case_at);
        let since = risk_since_last_case(
            &summary.contributors,
            last_case_at,
            criticality.as_deref(),
            now,
        );
        let raises_case =
            should_raise_risk_case(settings.is_risk_case_enabled, settings.threshold, since);
        let refresh_at = if raises_case {
            Some(now)
        } else {
            summary.expires_at
        };
        let history = update_history(
            row.and_then(|row| row.risk_history.as_ref()),
            summary.score,
            now,
        );
        // When nothing counts any more, the last finding's time stays: when the risk went quiet.
        let last_risk_at = summary
            .last_risk_at
            .or_else(|| row.and_then(|row| row.last_risk_at));
        let contributors = storable_json(&json!(summary.contributors)).into_owned();
        let mitre_tactics = storable_json(&json!(summary.mitre_tactics)).into_owned();
        let mitre_techniques = storable_json(&json!(summary.mitre_techniques)).into_owned();
        let history = storable_json(&history).into_owned();
        match row {
            Some(row) => {
                sqlx::query(
                    r#"UPDATE "SecurityEntityRisk" SET "riskScore" = $2, "criticality" = $3,
                       "contributorCount" = $4, "contributions" = $5, "mitreTactics" = $6,
                       "mitreTechniques" = $7, "firstRiskAt" = $8, "lastRiskAt" = $9,
                       "riskExpiresAt" = $10, "riskHistory" = $11, "updatedAt" = $12
                       WHERE "_id" = $1"#,
                )
                .bind(row.id)
                .bind(i32::try_from(summary.score).unwrap_or(i32::MAX))
                .bind(
                    criticality
                        .as_deref()
                        .map(|value| storable_text(value).into_owned()),
                )
                .bind(i32::try_from(summary.contributors.len()).unwrap_or(i32::MAX))
                .bind(&contributors)
                .bind(&mitre_tactics)
                .bind(&mitre_techniques)
                .bind(summary.first_risk_at)
                .bind(last_risk_at)
                .bind(refresh_at)
                .bind(&history)
                .bind(now)
                .execute(&self.deps.pool)
                .await
                .map_err(|error| {
                    Failure::of_statement("The risk row could not be written", &error)
                })?;
            }
            None => {
                let stored_entity_value = cut_entity_value(&storable_text(entity_value));
                let mut data = serde_json::Map::from_iter([
                    ("projectId".to_string(), json!(project_id.to_string())),
                    ("entityType".to_string(), json!(entity_type)),
                    ("entityValue".to_string(), json!(stored_entity_value)),
                    ("entityKey".to_string(), json!(entity_key)),
                    ("riskScore".to_string(), json!(summary.score)),
                    (
                        "contributorCount".to_string(),
                        json!(summary.contributors.len()),
                    ),
                    ("contributions".to_string(), contributors),
                    ("mitreTactics".to_string(), mitre_tactics),
                    ("mitreTechniques".to_string(), mitre_techniques),
                    ("riskHistory".to_string(), history),
                ]);
                if let Some(criticality) = &criticality {
                    data.insert("criticality".to_string(), json!(criticality));
                }
                for (column, at) in [
                    ("firstRiskAt", summary.first_risk_at),
                    ("lastRiskAt", last_risk_at),
                    ("riskExpiresAt", refresh_at),
                ] {
                    if let Some(at) = at {
                        data.insert(column.to_string(), json!(iso(at)));
                    }
                }
                self.deps
                    .service
                    .create(
                        crate::security_data_hooks::common::table("SecurityEntityRisk")
                            .map_err(|error| Failure::from(error.to_string()))?,
                        data,
                        &ou_db_pg::InteractionProps::root(),
                        Vec::new(),
                    )
                    .await
                    .map_err(|error| {
                        Failure::of_write("The risk row could not be created", &error)
                    })?;
            }
        }
        let raised = if raises_case {
            let store_display =
                resolve_data_store_display(&self.deps, project_id, entity_value).await;
            Some(RaisedCase {
                signal: risk_signal(
                    project_id,
                    (entity_type, entity_value),
                    store_display.as_ref(),
                    &summary,
                    criticality.as_deref(),
                    settings.threshold,
                    (last_case_at, now),
                ),
                entity_key: entity_key.to_string(),
                last_case_at,
                raised_at: now,
                expires_at: summary.expires_at,
            })
        } else {
            None
        };
        Ok(raised)
    }
}

impl EntityRisk {
    /// `refreshProject`: one project's rows worked out again - those whose next source has stopped
    /// counting by now, or every one (`whole`: the project's Entity Criticality list changed). A
    /// score that falls never opens a case, but one that rises - an entity newly marked as
    /// mattering more - can. How many rows it worked out again.
    pub async fn refresh_project(&self, project_id: Uuid, whole: bool) -> u64 {
        let wait = LONGEST_WAIT_FOR_CASES;
        let held = match self.lock_project(project_id, wait).await {
            Ok(held) => held,
            Err(failure) => {
                tracing::error!(%project_id, error = %failure, "SecurityEntityRiskRecorder: the project's entity risk waits for the next refresh");
                return 0;
            }
        };
        let refreshed = self.write_refreshed(project_id, whole).await;
        self.release(&held).await;
        match refreshed {
            Ok((refreshed, raised)) => {
                self.raise_cases(project_id, raised, wait).await;
                refreshed
            }
            Err(error) => {
                tracing::error!(%project_id, error, "SecurityEntityRiskRecorder: the project's entity risk waits for the next refresh");
                0
            }
        }
    }

    /// The rows of a refresh, written: how many, and the cases their risk raises.
    async fn write_refreshed(
        &self,
        project_id: Uuid,
        whole: bool,
    ) -> Result<(u64, Vec<RaisedCase>), String> {
        let now = crate::security_data_hooks::common::now();
        let settings = risk_settings(&self.deps.pool, project_id).await?;
        let rules = self.criticality_rules(project_id).await?;
        let condition = if whole {
            ""
        } else {
            r#" AND "riskExpiresAt" <= $3"#
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {ROW_COLUMNS} FROM "SecurityEntityRisk"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL{condition}
               ORDER BY "riskExpiresAt" ASC NULLS LAST LIMIT $2"#
        )))
        .bind(project_id)
        .bind(REFRESH_ROWS_PER_PROJECT)
        .bind(now)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("The project's entity risk could not be read: {error}"))?;
        let mut refreshed = 0;
        let mut raised = Vec::new();
        for row in rows.iter().filter_map(read_row) {
            let (Some(key), Some(value)) = (row.entity_key.clone(), row.entity_value.clone())
            else {
                continue;
            };
            if key.is_empty() || value.is_empty() {
                continue;
            }
            let entity = (row.entity_type.clone().unwrap_or_default(), value);
            let contributions = read_contributions(row.contributions.as_ref());
            let written = self
                .write_row(&RiskRowWrite {
                    project_id,
                    entity_key: &key,
                    entity: &entity,
                    row: Some(&row),
                    contributions: &contributions,
                    rules: &rules,
                    settings,
                    now,
                })
                .await;
            match written {
                Ok(case) => {
                    refreshed += 1;
                    raised.extend(case);
                }
                Err(failure) => {
                    tracing::error!(%project_id, error = %failure, "SecurityEntityRiskRecorder: could not refresh an entity's risk in the project");
                }
            }
        }
        Ok((refreshed, raised))
    }

    /// `refreshDue`: every project with an entity whose next source has stopped counting is
    /// refreshed, and the entities quiet for [`ENTITY_RISK_HISTORY_IN_DAYS`] days are forgotten.
    /// How many rows it worked out again, and how many it forgot.
    pub async fn refresh_due(&self) -> (u64, u64) {
        let now = crate::security_data_hooks::common::now();
        let due: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "projectId" FROM "SecurityEntityRisk"
               WHERE "deletedAt" IS NULL AND "riskExpiresAt" <= $1
               ORDER BY "riskExpiresAt" ASC LIMIT $2"#,
        )
        .bind(now)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(&self.deps.pool)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(error = %error, "SecurityEntityRiskRecorder: the entities due a refresh could not be read"); one_failed("security entities", &error);
            Vec::new()
        });
        let mut projects: Vec<Uuid> = Vec::new();
        for project_id in due {
            if !projects.contains(&project_id) && projects.len() < REFRESH_PROJECTS_PER_TURN {
                projects.push(project_id);
            }
        }
        let mut refreshed = 0;
        for project_id in projects {
            refreshed += self.refresh_project(project_id, false).await;
        }
        (refreshed, self.forget_quiet_entities(now).await)
    }

    /// `forgetQuietEntities`: the entities nothing has added to for
    /// [`ENTITY_RISK_HISTORY_IN_DAYS`] days - their score long 0, their history holding nothing
    /// newer - deleted, as OneUptime.
    pub async fn forget_quiet_entities(&self, now: DateTime<Utc>) -> u64 {
        let quiet_since = now - Duration::days(ENTITY_RISK_HISTORY_IN_DAYS);
        let table = match crate::security_data_hooks::common::table("SecurityEntityRisk") {
            Ok(table) => table,
            Err(error) => {
                tracing::error!(error = %error, "SecurityEntityRiskRecorder: could not forget the entities whose risk went quiet");
                one_failed("security entities", &error);
                return 0;
            }
        };
        let mut delete = ou_db_pg::DeleteBy::new(
            serde_json::Map::from_iter([
                ("riskScore".to_string(), json!(0)),
                (
                    "lastRiskAt".to_string(),
                    json!({ "_type": "LessThan", "value": iso(quiet_since) }),
                ),
            ]),
            ou_db_pg::InteractionProps::root(),
        );
        delete.limit = u32::try_from(LIMIT_PER_PROJECT).unwrap_or(10_000);
        match self.deps.service.delete_by(table, delete).await {
            Ok(forgotten) => forgotten,
            Err(error) => {
                tracing::error!(error = %error, "SecurityEntityRiskRecorder: could not forget the entities whose risk went quiet");
                0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_entity_risk::score::{compute, Observation};

    #[test]
    fn data_store_risk_signal_uses_store_name_and_link_while_keeping_store_key() {
        let project_id = Uuid::new_v4();
        let store_id = Uuid::new_v4();
        let now = Utc::now();
        let obs = Observation {
            source_key: "data-security:public-read".to_string(),
            source: "Data Security".to_string(),
            source_name: "Public bucket".to_string(),
            severity: "Critical".to_string(),
            points: 200,
            seen_at: now,
            ..Observation::default()
        };
        let contribs = add_observation(&[], &obs, now).unwrap_or_default();
        let summary = compute(&contribs, None, now);
        let entity_value = "data-store:cloud:aws:AWS S3 Bucket:arn:aws:s3:::s3-site";
        let expected_path =
            format!("http://localhost/dashboard/{project_id}/data-security/stores/{store_id}");
        let label = format_data_store_display_label("AWS S3 Bucket", "s3-site")
            .unwrap_or_else(|| "s3-site".to_string());
        let display = DataStoreDisplay {
            label,
            link: expected_path.clone(),
        };

        let signal = risk_signal(
            project_id,
            ("Data Store", entity_value),
            Some(&display),
            &summary,
            None,
            100,
            (None, now),
        );
        assert_eq!(signal.title, "High risk — S3 bucket s3-site");
        assert_eq!(
            signal.fingerprint,
            format!("entity-risk:{}", entity_risk_key(entity_value))
        );
        assert_eq!(signal.group_value.as_deref(), Some(entity_value));
        assert_eq!(
            signal.entities,
            vec![SecurityEntity {
                entity_type: "Data Store".to_string(),
                value: entity_value.to_string(),
            }]
        );
        let desc = signal.description.as_deref().unwrap_or_default();
        assert!(
            desc.contains(&format!("[S3 bucket s3-site]({expected_path})")),
            "description did not link store: {desc}",
        );
        assert!(
            !desc.contains(entity_value),
            "description exposed internal key: {desc}",
        );

        // When no DataStore row can be resolved, fall back to the entity value cleanly.
        let fallback = risk_signal(
            project_id,
            ("Data Store", entity_value),
            None,
            &summary,
            None,
            100,
            (None, now),
        );
        assert_eq!(fallback.title, format!("High risk — {entity_value}"));
    }
}
