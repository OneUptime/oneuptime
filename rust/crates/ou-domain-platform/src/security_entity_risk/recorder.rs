//! The risk of each user, host and address (Node's `SecurityEntityRiskRecorder`): every detection
//! source hands what it found here, and each finding adds its points to the risk of the entities it
//! names - one row per entity (`SecurityEntityRisk`), its sources in it ([`super::score`] says how
//! they count). When an entity's risk from sources new since its last risk case reaches the
//! project's threshold, and the project opens cases from risk, a detection about the entity is
//! handed to the case ingest: it joins the open case about the entity, or opens one.
//!
//! One project's risk is written under one lock, by the sources and by the refresh every 15
//! minutes alike, so two of them never add to one row at once. The cases are recorded once the lock
//! is given back. Never fails: what was found is recorded already where it belongs, and risk that
//! could not be written must not fail the run that found it.

use super::score::{
    add_observation, compute, criticality_weight, entity_risk_key, find_criticality_rule,
    is_criticality, is_risk_entity_type, read_contributions, read_risk_case_threshold,
    risk_detection_severity, risk_entities, risk_level, risk_since_last_case,
    should_raise_risk_case, update_history, Contribution, CriticalityRule, Observation, Summary,
    ENTITY_RISK_HISTORY_IN_DAYS, ENTITY_RISK_WINDOW_IN_DAYS,
};
use crate::security_case_ingest::{record_detections, SecurityDetectionSignal};
use crate::security_signals::entities::SecurityEntity;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_markdown::FeedMarkdown;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::BTreeMap;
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
pub struct RiskSettings {
    /// Whether risk opens cases.
    pub is_risk_case_enabled: bool,
    /// At what.
    pub threshold: i64,
}

/// What a call did (`SecurityEntityRiskRecordResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecordResult {
    /// Rows written.
    pub entities_updated: u64,
    /// Risk cases raised.
    pub risk_cases_raised: u64,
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

/// `entityRiskMarkdown`: what a risk case says. The entity's value and the sources' names come
/// from events and people, so each is code or escaped text.
fn risk_markdown(
    (entity_type, entity_value): (&str, &str),
    summary: &Summary,
    level: &str,
    threshold: i64,
    criticality: Option<&str>,
) -> String {
    let count = summary.contributors.len();
    let mut parts = vec![FeedMarkdown::builder()
        .lit("The risk of ")
        .lit(&FeedMarkdown::code(entity_value).into_string())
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

/// `buildEntityRiskSignal`: the detection an entity's risk raises.
fn risk_signal(
    project_id: Uuid,
    (entity_type, entity_value): (&str, &str),
    summary: &Summary,
    criticality: Option<&str>,
    threshold: i64,
    now: DateTime<Utc>,
) -> SecurityDetectionSignal {
    let level = risk_level(summary.score, threshold);
    SecurityDetectionSignal {
        project_id,
        source: "Entity Risk".to_string(),
        fingerprint: format!("entity-risk:{}", entity_risk_key(entity_value)),
        title: format!("{level} risk — {entity_value}"),
        description: Some(risk_markdown(
            (entity_type, entity_value),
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

    /// `getSettings`: whether the project opens cases from risk, and at what.
    pub async fn settings(&self, project_id: Uuid) -> RiskSettings {
        let row = sqlx::query(
            r#"SELECT "enableSecurityRiskCases", "securityRiskCaseThreshold" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .ok()
        .flatten();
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
        RiskSettings {
            is_risk_case_enabled: enabled == Some(true),
            threshold: read_risk_case_threshold(threshold.map(|t| json!(t)).as_ref()),
        }
    }

    /// `SecurityEntityCriticalityService.getRules`: the project's list, as the score reads it - an
    /// entry for a kind that carries no risk names nobody. Of a list too long to be read whole,
    /// what somebody wrote comes first, before what OneUptime keeps in it.
    pub async fn criticality_rules(&self, project_id: Uuid) -> Vec<CriticalityRule> {
        let rows = sqlx::query(
            r#"SELECT "value", "entityType", "criticality" FROM "SecurityEntityCriticality"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY ("createdByActorType" = 'System') IS TRUE LIMIT $2"#,
        )
        .bind(project_id)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(&self.deps.pool)
        .await
        .unwrap_or_default();
        rows.iter()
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
            .collect()
    }

    /// The lock a project's risk is written under: waited for two minutes at most.
    async fn lock_project(&self, project_id: Uuid) -> Option<ou_cache::redis_semaphore::HeldLock> {
        let semaphore = Semaphore::from_backend(self.deps.valkey.as_deref());
        let mut request = LockRequest::new(LOCK_NAMESPACE, project_id.to_string());
        request.lock_timeout = Some(StdDuration::from_secs(120));
        request.acquire_timeout = Some(StdDuration::from_secs(120));
        match semaphore.lock(request).await {
            Ok(held) => Some(held),
            Err(error) => {
                tracing::error!(%project_id, error = %error, "SecurityEntityRiskRecorder: the project's risk lock could not be taken");
                None
            }
        }
    }

    async fn release(&self, held: &ou_cache::redis_semaphore::HeldLock) {
        let semaphore = Semaphore::from_backend(self.deps.valkey.as_deref());
        if let Err(error) = semaphore.release(held).await {
            tracing::debug!(error = %error, "SecurityEntityRiskRecorder: the risk lock runs out on its own");
        }
    }
}

impl EntityRisk {
    /// `record`: the findings' risk, project by project. Never fails.
    pub async fn record(&self, findings: Vec<RiskFinding>) -> RecordResult {
        let mut by_project: BTreeMap<Uuid, Vec<RiskFinding>> = BTreeMap::new();
        for finding in findings {
            if finding.observation.points <= 0 {
                continue;
            }
            by_project
                .entry(finding.project_id)
                .or_default()
                .push(finding);
        }
        let mut result = RecordResult::default();
        for (project_id, findings) in by_project {
            let project = self.record_project(project_id, findings).await;
            result.entities_updated += project.entities_updated;
            result.risk_cases_raised += project.risk_cases_raised;
        }
        result
    }

    /// `recordProject`: one project's findings, under its lock; the cases raised once it is given
    /// back.
    async fn record_project(&self, project_id: Uuid, findings: Vec<RiskFinding>) -> RecordResult {
        let Some(held) = self.lock_project(project_id).await else {
            return RecordResult::default();
        };
        let mut signals: Vec<SecurityDetectionSignal> = Vec::new();
        let mut updated = 0;
        let now = crate::security_data_hooks::common::now();
        let settings = self.settings(project_id).await;
        let rules = self.criticality_rules(project_id).await;
        // Each entity's observations, at most ENTITIES_PER_CALL entities, in the order named.
        let mut keys: Vec<String> = Vec::new();
        let mut by_key: BTreeMap<String, ((String, String), Vec<Observation>)> = BTreeMap::new();
        for finding in &findings {
            // A finding from the future (a skewed clock) counts from now.
            let mut observation = finding.observation.clone();
            observation.seen_at = observation.seen_at.min(now);
            for (entity_type, value) in risk_entities(&finding.entities) {
                let key = entity_risk_key(&value);
                if !by_key.contains_key(&key) {
                    if by_key.len() >= ENTITIES_PER_CALL {
                        continue;
                    }
                    keys.push(key.clone());
                    by_key.insert(key.clone(), ((entity_type, value), Vec::new()));
                }
                if let Some((_, observations)) = by_key.get_mut(&key) {
                    observations.push(observation.clone());
                }
            }
        }
        if !keys.is_empty() {
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT {ROW_COLUMNS} FROM "SecurityEntityRisk"
                   WHERE "projectId" = $1 AND "entityKey" = ANY($2) AND "deletedAt" IS NULL LIMIT $3"#
            )))
            .bind(project_id)
            .bind(&keys)
            .bind(LIMIT_PER_PROJECT)
            .fetch_all(&self.deps.pool)
            .await;
            match rows {
                Ok(rows) => {
                    let rows_by_key: BTreeMap<String, RiskRow> = rows
                        .iter()
                        .filter_map(read_row)
                        .filter_map(|row| Some((row.entity_key.clone()?, row)))
                        .collect();
                    for key in &keys {
                        let Some(((entity_type, value), observations)) = by_key.get(key) else {
                            continue;
                        };
                        let row = rows_by_key.get(key);
                        let counted =
                            read_contributions(row.and_then(|row| row.contributions.as_ref()));
                        let mut contributions = counted.clone();
                        let mut is_changed = false;
                        let mut ordered = observations.clone();
                        ordered.sort_by_key(|observation| observation.seen_at);
                        for observation in &ordered {
                            if let Some(next) = add_observation(&contributions, observation, now) {
                                contributions = next;
                                is_changed = true;
                            }
                        }
                        // Every finding a firing its sources counted already: the risk is as that
                        // firing left it, so nothing is written.
                        if row.is_some() && !is_changed {
                            continue;
                        }
                        let entity = match row {
                            Some(row) => (
                                row.entity_type
                                    .clone()
                                    .unwrap_or_else(|| entity_type.clone()),
                                row.entity_value.clone().unwrap_or_else(|| value.clone()),
                            ),
                            None => (entity_type.clone(), value.clone()),
                        };
                        match self
                            .write_row(&RiskRowWrite {
                                project_id,
                                entity_key: key,
                                entity: &entity,
                                row,
                                contributions: &contributions,
                                rules: &rules,
                                settings,
                                now,
                            })
                            .await
                        {
                            Ok(signal) => {
                                updated += 1;
                                signals.extend(signal);
                            }
                            Err(error) => {
                                tracing::error!(%project_id, error = %error, "SecurityEntityRiskRecorder: could not record the risk of an entity of the project");
                            }
                        }
                    }
                }
                Err(error) => {
                    tracing::error!(%project_id, error = %error, "SecurityEntityRiskRecorder: could not record the risk of the project's findings");
                }
            }
        }
        self.release(&held).await;
        let raised = signals.len() as u64;
        if !signals.is_empty() {
            record_detections(&self.deps, signals).await;
        }
        RecordResult {
            entities_updated: updated,
            risk_cases_raised: raised,
        }
    }

    /// `writeRow`: one entity's row once its sources are what they are now - its score and
    /// criticality, its ATT&CK ids, when its next source stops counting, and its history. The
    /// detection its risk raises, when it raises one, the row marked with when.
    async fn write_row(
        &self,
        write: &RiskRowWrite<'_>,
    ) -> Result<Option<SecurityDetectionSignal>, String> {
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
        let since = risk_since_last_case(
            &summary.contributors,
            row.and_then(|row| row.risk_case_at),
            criticality.as_deref(),
            now,
        );
        let raises_case =
            should_raise_risk_case(settings.is_risk_case_enabled, settings.threshold, since);
        let history = update_history(
            row.and_then(|row| row.risk_history.as_ref()),
            summary.score,
            now,
        );
        // When nothing counts any more, the last finding's time stays: when the risk went quiet.
        let last_risk_at = summary
            .last_risk_at
            .or_else(|| row.and_then(|row| row.last_risk_at));
        let contributors = json!(summary.contributors);
        match row {
            Some(row) => {
                let mut sql = String::from(
                    r#"UPDATE "SecurityEntityRisk" SET "riskScore" = $2, "criticality" = $3,
                       "contributorCount" = $4, "contributions" = $5, "mitreTactics" = $6,
                       "mitreTechniques" = $7, "firstRiskAt" = $8, "lastRiskAt" = $9,
                       "riskExpiresAt" = $10, "riskHistory" = $11, "updatedAt" = $12"#,
                );
                if raises_case {
                    sql.push_str(r#", "riskCaseAt" = $12"#);
                }
                sql.push_str(r#" WHERE "_id" = $1"#);
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(row.id)
                    .bind(i32::try_from(summary.score).unwrap_or(i32::MAX))
                    .bind(criticality.as_deref())
                    .bind(i32::try_from(summary.contributors.len()).unwrap_or(i32::MAX))
                    .bind(&contributors)
                    .bind(json!(summary.mitre_tactics))
                    .bind(json!(summary.mitre_techniques))
                    .bind(summary.first_risk_at)
                    .bind(last_risk_at)
                    .bind(summary.expires_at)
                    .bind(&history)
                    .bind(now)
                    .execute(&self.deps.pool)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            None => {
                let mut data = serde_json::Map::from_iter([
                    ("projectId".to_string(), json!(project_id.to_string())),
                    ("entityType".to_string(), json!(entity_type)),
                    ("entityValue".to_string(), json!(entity_value)),
                    ("entityKey".to_string(), json!(entity_key)),
                    ("riskScore".to_string(), json!(summary.score)),
                    (
                        "contributorCount".to_string(),
                        json!(summary.contributors.len()),
                    ),
                    ("contributions".to_string(), contributors),
                    ("mitreTactics".to_string(), json!(summary.mitre_tactics)),
                    (
                        "mitreTechniques".to_string(),
                        json!(summary.mitre_techniques),
                    ),
                    ("riskHistory".to_string(), history),
                ]);
                if let Some(criticality) = &criticality {
                    data.insert("criticality".to_string(), json!(criticality));
                }
                for (column, at) in [
                    ("firstRiskAt", summary.first_risk_at),
                    ("lastRiskAt", last_risk_at),
                    ("riskExpiresAt", summary.expires_at),
                    ("riskCaseAt", raises_case.then_some(now)),
                ] {
                    if let Some(at) = at {
                        data.insert(column.to_string(), json!(iso(at)));
                    }
                }
                self.deps
                    .service
                    .create(
                        crate::security_data_hooks::common::table("SecurityEntityRisk")
                            .map_err(|error| error.to_string())?,
                        data,
                        &ou_db_pg::InteractionProps::root(),
                        Vec::new(),
                    )
                    .await
                    .map_err(|error| error.to_string())?;
            }
        }
        Ok(raises_case.then(|| {
            risk_signal(
                project_id,
                (entity_type, entity_value),
                &summary,
                criticality.as_deref(),
                settings.threshold,
                now,
            )
        }))
    }
}

impl EntityRisk {
    /// `refreshProject`: one project's rows worked out again - those whose next source has stopped
    /// counting by now, or every one (`whole`: the project's Entity Criticality list changed). A
    /// score that falls never opens a case, but one that rises - an entity newly marked as
    /// mattering more - can. How many rows it worked out again.
    pub async fn refresh_project(&self, project_id: Uuid, whole: bool) -> u64 {
        let Some(held) = self.lock_project(project_id).await else {
            return 0;
        };
        let now = crate::security_data_hooks::common::now();
        let settings = self.settings(project_id).await;
        let rules = self.criticality_rules(project_id).await;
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
        .await;
        let mut refreshed = 0;
        let mut signals: Vec<SecurityDetectionSignal> = Vec::new();
        match rows {
            Ok(rows) => {
                for row in rows.iter().filter_map(read_row) {
                    let (Some(key), Some(value)) =
                        (row.entity_key.clone(), row.entity_value.clone())
                    else {
                        continue;
                    };
                    if key.is_empty() || value.is_empty() {
                        continue;
                    }
                    let entity = (row.entity_type.clone().unwrap_or_default(), value);
                    let contributions = read_contributions(row.contributions.as_ref());
                    match self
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
                        .await
                    {
                        Ok(signal) => {
                            refreshed += 1;
                            signals.extend(signal);
                        }
                        Err(error) => {
                            tracing::error!(%project_id, error = %error, "SecurityEntityRiskRecorder: could not refresh an entity's risk in the project");
                        }
                    }
                }
            }
            Err(error) => {
                tracing::error!(%project_id, error = %error, "SecurityEntityRiskRecorder: could not read the project's entity risk");
            }
        }
        self.release(&held).await;
        if !signals.is_empty() {
            record_detections(&self.deps, signals).await;
        }
        refreshed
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
            tracing::error!(error = %error, "SecurityEntityRiskRecorder: the entities due a refresh could not be read");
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
