//! The bridge from detections to cases, as Node's `SecurityCase/SecurityCaseIngest.ts` builds it:
//! every detection source - detection rules, the threat-intel matcher, the threats security
//! products write in the logs, the alerts of connected products - hands its signals here.
//!
//! 1. A signal whose detection is already in an open case (same fingerprint) is a repeat: the
//!    detection's counts and last-seen time go up, and the case takes in what it adds. A repeat
//!    of a firing the detection took already adds nothing (#10489).
//! 2. A new signal about an entity an open case is already about joins that case: one
//!    compromised host is one case, however many rules see it. The case's priority rises to the
//!    new detection's, and the Detection Added playbooks run.
//! 3. Anything else opens a case - through the case's own hooks, which number it, set its
//!    targets and tell its people - and the Case Opened playbooks run.
//!
//! A closed case takes nothing new. One project's signals are recorded under one lock, so two
//! workers recording signals about the same host at once cannot open two cases.
//!
//! What could not be recorded is told to its source, which keeps it and brings it again
//! ([`Ingested`]). Of a signal that is brought again, the firing's name says whether it is
//! recorded already, in a case that was closed since too. A detection is written with what its
//! case says of it, and with the case it opens, all together or not at all; what a case takes in
//! of a detection that joins or repeats is written first, so another try finds it done.
//!
//! Once the lock is given back, every detection recorded - opened, joined or repeated - is
//! screened by the project's automatic response policies first, before its playbooks start: a
//! policy acts as the detection is made ([`crate::security_automatic_response::decide::screen`]).
//! Newly opened non-setup-test cases are also queued for automatic OneUptime AI triage when the
//! project has AI triage enabled ([`crate::security_case_triage::triage_new_case`]).

use crate::security_automatic_response::decide::{screen, RecordedDetection};
use crate::security_case_triage::triage_new_case;
use crate::security_case_values::CaseValues;
use crate::security_data_hooks::common::{id_of, table};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use crate::security_kept_matches::Failure;
use crate::security_signals::entities::{
    entities_to_json, merge_security_entities, read_security_entities, SecurityEntity,
};
use crate::security_signals::matched_events::{
    keep_matched_events, read_matched_events, MatchedEvents,
};
use crate::security_signals::{
    cut_short_detection_text, has_taken_firing, security_case_grouping_key, take_firing,
    worse_severity,
};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::ProjectLlm;
use ou_cache::redis_semaphore::{LockRequest, Semaphore, SemaphoreError};
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::RecordActorType;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow, PgService, PostgresErrorTranslator};
use ou_markdown::FeedMarkdown;
use ou_security::mitre::{normalize_mitre_ids, MitreIdKind};
use ou_wire::storable_json;
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// `SecurityDetectionSource.DetectionRule`.
pub const SOURCE_DETECTION_RULE: &str = "Detection Rule";
/// `SecurityDetectionSource.ThreatIntel`.
pub const SOURCE_THREAT_INTEL: &str = "Threat Intel";
/// `SecurityDetectionSource.ConnectedProduct`.
pub const SOURCE_CONNECTED_PRODUCT: &str = "Connected Product";

/// `SecurityPlaybookTrigger.CaseOpened`.
pub const TRIGGER_CASE_OPENED: &str = "Case Opened";
/// `SecurityPlaybookTrigger.DetectionAdded`.
pub const TRIGGER_DETECTION_ADDED: &str = "Detection Added";

/// What a case's create carries to say the detection ingest opened it, so its hooks leave the
/// person's "opened" line and the Case Opened playbooks to the ingest
/// (`SECURITY_CASE_OPENED_BY_DETECTION_KEY`).
pub const OPENED_BY_DETECTION_KEY: &str = "openedByDetection";

/// The most of a project's cases and of its playbooks one read takes, the newest first
/// (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;
const RED_500: &str = "#ef4444";
const BLUE_500: &str = "#3b82f6";

/// One signal a detection source raised: a rule's match for one group, a threat-intel hit on one
/// indicator, an alert a connected product raised (`SecurityDetectionSignal`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityDetectionSignal {
    /// The project.
    pub project_id: Uuid,
    /// `SecurityDetectionSource`.
    pub source: String,
    /// Stable for "the same signal": the source and what it fired for.
    pub fingerprint: String,
    /// The fingerprints the same signal had before (#11130).
    pub former_fingerprints: Vec<String>,
    /// Its title.
    pub title: String,
    /// Markdown OneUptime wrote around the source's text.
    pub description: Option<String>,
    /// Its OCSF severity.
    pub severity: String,
    /// Security events behind this firing.
    pub event_count: u64,
    /// The value the source grouped on - the entity the signal is about - if any.
    pub group_value: Option<String>,
    /// What it is about.
    pub entities: Vec<SecurityEntity>,
    /// ATT&CK tactics.
    pub mitre_tactics: Vec<String>,
    /// ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
    /// The rule that fired, by name.
    pub rule_name: Option<String>,
    /// The detection rule that fired.
    pub detection_rule_id: Option<Uuid>,
    /// The threat-intel feed that matched.
    pub threat_intel_feed_id: Option<Uuid>,
    /// The connection whose product raised it.
    pub security_event_connection_id: Option<Uuid>,
    /// One of its events' messages.
    pub sample_message: Option<String>,
    /// The security event that records it (a Detection Finding, the imported alert).
    pub event_uid: Option<String>,
    /// The events this firing matched, as its source read them.
    pub matched_events: Option<MatchedEvents>,
    /// When it was seen.
    pub seen_at: DateTime<Utc>,
    /// The name of the firing this signal is, from a source that can judge the same events twice.
    pub firing_key: Option<String>,
    /// The names the same firing had before (#11130).
    pub former_firing_keys: Vec<String>,
    /// Whether its source brings it again, so it may be recorded already.
    pub is_brought_again: bool,
    /// Raised by the setup test (`SecuritySetup.runTest`): skips automatic response policies,
    /// AI triage, and external playbooks so a test never notifies, pages, or contains anything.
    pub is_setup_test: bool,
}

/// What [`record_detections`] did (`SecurityCaseIngestResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SecurityCaseIngestResult {
    /// Cases the signals opened.
    pub cases_opened: u64,
    /// Detections they added to cases.
    pub detections_added: u64,
    /// Detections they repeated.
    pub detections_repeated: u64,
    /// Signals whose firing their detection had taken already.
    pub detections_already_taken: u64,
}

/// What became of a project's signals.
#[derive(Debug, Default)]
pub(crate) struct Ingested {
    pub(crate) result: SecurityCaseIngestResult,
    /// The fingerprints of those that were not recorded, each with why.
    pub(crate) not_recorded: Vec<(String, Failure)>,
}

/// How long signals wait for the project's lock, at most.
pub(crate) const LONGEST_WAIT_FOR_CASES: Duration = Duration::from_secs(120);

/// An open case a signal can land in.
#[derive(Debug, Clone)]
struct OpenCase {
    id: Uuid,
    priority_id: Option<Uuid>,
    grouping_key: String,
    entities: Vec<SecurityEntity>,
    mitre_tactics: Vec<String>,
    mitre_techniques: Vec<String>,
}

/// A detection a signal can repeat.
#[derive(Debug, Clone)]
struct KnownDetection {
    id: Uuid,
    fingerprint: String,
    case_id: Option<Uuid>,
    severity: Option<String>,
    entities: Vec<SecurityEntity>,
    recent_firing_keys: Value,
}

fn text_list(value: Option<Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Records `signals` as detections of cases (`SecurityCaseIngest.recordDetections`), project by
/// project, each under the project's lock. For a source that cannot bring them again: what could
/// not be recorded is logged.
pub async fn record_detections(
    deps: &ExecutorDeps,
    signals: Vec<SecurityDetectionSignal>,
) -> SecurityCaseIngestResult {
    record_detections_with_ai(deps, None, signals).await
}

/// Records `signals` as detections of cases and queues automatic OneUptime AI triage for newly
/// opened non-setup-test cases using `project_llm` (or direct DB provider/limit checks when
/// `None`).
pub async fn record_detections_with_ai(
    deps: &ExecutorDeps,
    project_llm: Option<&dyn ProjectLlm>,
    signals: Vec<SecurityDetectionSignal>,
) -> SecurityCaseIngestResult {
    let mut by_project: BTreeMap<Uuid, Vec<SecurityDetectionSignal>> = BTreeMap::new();
    for signal in signals {
        by_project
            .entry(signal.project_id)
            .or_default()
            .push(signal);
    }
    let mut result = SecurityCaseIngestResult::default();
    for (project_id, project_signals) in by_project {
        let recorded = record_project_detections(
            deps,
            project_llm,
            project_id,
            &project_signals,
            LONGEST_WAIT_FOR_CASES,
        );
        let project = match recorded.await {
            Ok(project) => project.result,
            Err(error) => {
                tracing::error!(%project_id, "SecurityCaseIngest: the project's signals were not recorded: {error}");
                continue;
            }
        };
        result.cases_opened += project.cases_opened;
        result.detections_added += project.detections_added;
        result.detections_repeated += project.detections_repeated;
        result.detections_already_taken += project.detections_already_taken;
    }
    result
}

/// Records `signals`, all of one project's, for a source that keeps each until it is recorded:
/// what was done, and the fingerprints of those that could not be.
///
/// # Errors
///
/// When nothing was recorded, since the project's lock was not to be had or its cases could not
/// be read.
pub(crate) async fn record_kept_detections(
    deps: &ExecutorDeps,
    project_id: Uuid,
    signals: Vec<SecurityDetectionSignal>,
) -> Result<(SecurityCaseIngestResult, Vec<String>), String> {
    let wait = LONGEST_WAIT_FOR_CASES;
    let recorded = record_project_detections(deps, None, project_id, &signals, wait).await;
    let Ingested {
        result,
        not_recorded,
    } = recorded.map_err(|error| error.to_string())?;
    let not_recorded = not_recorded.into_iter().map(|(fingerprint, _)| fingerprint);
    Ok((result, not_recorded.collect()))
}

/// Records what a run found, all of one project's, for a source that judges the same events again
/// when something could not be recorded. `wait` is how long it waits for the project's lock.
pub(crate) async fn record_detections_of_run(
    deps: &ExecutorDeps,
    project_llm: Option<&dyn ProjectLlm>,
    project_id: Uuid,
    signals: &[SecurityDetectionSignal],
    wait: Duration,
) -> Ingested {
    if signals.is_empty() {
        return Ingested::default();
    }
    record_project_detections(deps, project_llm, project_id, signals, wait)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%project_id, "SecurityCaseIngest: the project's signals were not recorded: {error}");
            Ingested {
                result: SecurityCaseIngestResult::default(),
                not_recorded: signals
                    .iter()
                    .map(|signal| (signal.fingerprint.clone(), error.clone()))
                    .collect(),
            }
        })
}

/// A playbook launch (and optional AI triage) to run once the project's lock is given back.
#[derive(Debug, Clone)]
struct Launch {
    case_id: Uuid,
    trigger: &'static str,
    source: String,
    detection_rule_id: Option<Uuid>,
    only_playbooks_that_stay_inside: bool,
    triage_with_ai: bool,
}

async fn record_project_detections(
    deps: &ExecutorDeps,
    project_llm: Option<&dyn ProjectLlm>,
    project_id: Uuid,
    signals: &[SecurityDetectionSignal],
    wait: Duration,
) -> Result<Ingested, Failure> {
    let semaphore = Semaphore::from_backend(deps.valkey.as_deref());
    let mut request = LockRequest::new("SecurityCaseIngest", project_id.to_string());
    request.lock_timeout = Some(Duration::from_secs(120));
    request.acquire_timeout = Some(wait.clamp(Duration::from_secs(1), LONGEST_WAIT_FOR_CASES));
    let held = semaphore.lock(request).await.map_err(|error| {
        let said = format!("The project's lock could not be taken: {error}");
        match error {
            SemaphoreError::Timeout { .. } => Failure::of_busy("cases", said),
            _ => Failure::from(said),
        }
    })?;
    let mut launches: Vec<Launch> = Vec::new();
    let mut recorded: Vec<RecordedDetection> = Vec::new();
    let result = record_under_lock(deps, project_id, signals, &mut launches, &mut recorded).await;
    if let Err(error) = semaphore.release(&held).await {
        tracing::warn!(%project_id, error = %error, "SecurityCaseIngest: the project's lock runs out on its own");
    }
    // Automatic response first: a policy acts as the detection is made (never fails).
    screen(deps, project_id, &recorded).await;
    // Playbooks and AI triage start once the lock is given back, as Node starts them.
    for launch in launches {
        launch_playbooks(
            &deps.service,
            &deps.pool,
            PlaybookLaunch {
                project_id,
                case_id: launch.case_id,
                trigger: launch.trigger,
                detections: &[(launch.source.as_str(), launch.detection_rule_id)],
                only_playbooks_that_stay_inside: launch.only_playbooks_that_stay_inside,
            },
        )
        .await;
        if launch.triage_with_ai {
            let _triage_run_id =
                triage_new_case(&deps.pool, project_llm, project_id, launch.case_id).await;
        }
    }
    result
}

/// The detections `signals` may repeat, the newest first: those of the project's open cases, one
/// for each fingerprint. A closed case takes nothing new, and what the project keeps of its closed
/// cases only grows, so theirs are not asked for.
async fn read_known_detections(
    pool: &PgPool,
    project_id: Uuid,
    open_status_ids: &[Uuid],
    signals: &[SecurityDetectionSignal],
) -> Result<Vec<KnownDetection>, String> {
    let fingerprints: BTreeSet<String> = signals.iter().flat_map(fingerprints_of).collect();
    let fingerprints: Vec<String> = fingerprints.into_iter().collect();
    let rows = sqlx::query(
        r#"SELECT * FROM (
               SELECT DISTINCT ON (d."fingerprint") d."_id", d."fingerprint", d."securityCaseId",
                      d."severity", d."entities", d."recentFiringKeys", d."createdAt"
               FROM "SecurityDetection" d
               JOIN "SecurityCase" c ON c."_id" = d."securityCaseId"
               WHERE d."projectId" = $1 AND d."deletedAt" IS NULL AND d."fingerprint" = ANY($2)
                 AND c."projectId" = $1 AND c."deletedAt" IS NULL
                 AND c."securityCaseStatusId" = ANY($3)
               ORDER BY d."fingerprint", d."createdAt" DESC, d."_id"
           ) known
           ORDER BY "createdAt" DESC, "_id""#,
    )
    .bind(project_id)
    .bind(&fingerprints)
    .bind(open_status_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("SecurityDetection could not be read: {e}"))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some(KnownDetection {
                id: row.try_get("_id").ok()?,
                fingerprint: row
                    .try_get::<Option<String>, _>("fingerprint")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                case_id: row.try_get("securityCaseId").ok().flatten(),
                severity: row.try_get("severity").ok().flatten(),
                entities: read_security_entities(
                    row.try_get::<Option<Value>, _>("entities")
                        .ok()
                        .flatten()
                        .as_ref(),
                ),
                recent_firing_keys: row
                    .try_get::<Option<Value>, _>("recentFiringKeys")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null),
            })
        })
        .collect())
}

/// The firings of the signals that are brought again which a detection has taken, also one whose
/// case is closed or deleted since: each with the detection's fingerprint.
async fn read_taken_firings(
    pool: &PgPool,
    project_id: Uuid,
    signals: &[SecurityDetectionSignal],
) -> Result<BTreeSet<(String, String)>, String> {
    let brought_again = || signals.iter().filter(|signal| signal.is_brought_again);
    let firings: BTreeSet<&str> = brought_again().flat_map(firing_names).collect();
    if firings.is_empty() {
        return Ok(BTreeSet::new());
    }
    let fingerprints: BTreeSet<String> = brought_again().flat_map(fingerprints_of).collect();
    let taken: Vec<(String, Value)> = sqlx::query_as(
        r#"SELECT "fingerprint", "recentFiringKeys" FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "fingerprint" = ANY($2) AND "recentFiringKeys" ?| $3"#,
    )
    .bind(project_id)
    .bind(fingerprints.into_iter().collect::<Vec<_>>())
    .bind(firings.into_iter().collect::<Vec<_>>())
    .fetch_all(pool)
    .await
    .map_err(|e| format!("The firings taken already could not be read: {e}"))?;
    Ok(taken
        .into_iter()
        .flat_map(|(fingerprint, keys)| {
            text_list(Some(keys))
                .into_iter()
                .map(move |key| (fingerprint.clone(), key))
        })
        .collect())
}

/// The fingerprints a signal's detection may have, as a detection keeps them.
fn fingerprints_of(signal: &SecurityDetectionSignal) -> impl Iterator<Item = String> + '_ {
    std::iter::once(&signal.fingerprint)
        .chain(&signal.former_fingerprints)
        .map(|fingerprint| cut_short_detection_text(fingerprint))
}

/// The names a signal's firing may have been taken under.
fn firing_names(signal: &SecurityDetectionSignal) -> impl Iterator<Item = &str> {
    signal
        .firing_key
        .iter()
        .chain(&signal.former_firing_keys)
        .map(String::as_str)
        .filter(|name| !name.is_empty())
}

/// The project's open cases the signals may land in: `case_ids`, which hold a detection one of
/// them may repeat, and those grouped by `grouping_keys`.
async fn read_open_cases(
    pool: &PgPool,
    project_id: Uuid,
    open_status_ids: &[Uuid],
    case_ids: &[Uuid],
    grouping_keys: &[String],
) -> Result<BTreeMap<Uuid, OpenCase>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "securityCasePriorityId", "groupingKey", "entities",
                  "mitreTactics", "mitreTechniques"
           FROM "SecurityCase"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "securityCaseStatusId" = ANY($2)
             AND ("_id" = ANY($3) OR "groupingKey" = ANY($4))
           ORDER BY ("_id" = ANY($3)) DESC, "createdAt" DESC
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(open_status_ids)
    .bind(case_ids)
    .bind(grouping_keys)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("SecurityCase could not be read: {e}"))?;
    let mut cases = BTreeMap::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        cases.insert(
            id,
            OpenCase {
                id,
                priority_id: row.try_get("securityCasePriorityId").ok().flatten(),
                grouping_key: row
                    .try_get::<Option<String>, _>("groupingKey")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                entities: read_security_entities(
                    row.try_get::<Option<Value>, _>("entities")
                        .ok()
                        .flatten()
                        .as_ref(),
                ),
                mitre_tactics: text_list(row.try_get("mitreTactics").ok().flatten()),
                mitre_techniques: text_list(row.try_get("mitreTechniques").ok().flatten()),
            },
        );
    }
    Ok(cases)
}

/// The detection `signal` repeats: the one with its fingerprint whose case is still open, or one
/// recorded under a fingerprint it had before (`findRepeatedDetection`).
fn find_repeated<'a>(
    detections: &'a [KnownDetection],
    signal: &SecurityDetectionSignal,
    open_cases: &BTreeMap<Uuid, OpenCase>,
) -> Option<&'a KnownDetection> {
    let fingerprint = cut_short_detection_text(&signal.fingerprint);
    let in_open_case =
        |d: &KnownDetection| d.case_id.is_some_and(|case| open_cases.contains_key(&case));
    if let Some(found) = detections
        .iter()
        .find(|d| d.fingerprint == fingerprint && in_open_case(d))
    {
        return Some(found);
    }
    let formers: Vec<String> = signal
        .former_fingerprints
        .iter()
        .map(|f| cut_short_detection_text(f))
        .collect();
    if formers.is_empty() {
        return None;
    }
    detections
        .iter()
        .find(|d| !d.fingerprint.is_empty() && formers.contains(&d.fingerprint) && in_open_case(d))
}

fn has_detection_taken_firing(
    detection: &KnownDetection,
    signal: &SecurityDetectionSignal,
) -> bool {
    firing_names(signal)
        .any(|name| has_taken_firing(Some(&detection.recent_firing_keys), Some(name)))
}

async fn record_under_lock(
    deps: &ExecutorDeps,
    project_id: Uuid,
    signals: &[SecurityDetectionSignal],
    launches: &mut Vec<Launch>,
    recorded: &mut Vec<RecordedDetection>,
) -> Result<Ingested, Failure> {
    let mut ingested = Ingested::default();
    let prepared = async {
        let values = CaseValues::read(&deps.pool, project_id).await?;
        let open_status_ids = values.open_status_ids();
        let detections =
            read_known_detections(&deps.pool, project_id, &open_status_ids, signals).await?;
        let grouping_keys: Vec<String> = signals
            .iter()
            .map(|s| security_case_grouping_key(s.group_value.as_deref(), &s.fingerprint))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let case_ids: Vec<Uuid> = detections
            .iter()
            .filter_map(|d| d.case_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let open_cases = read_open_cases(
            &deps.pool,
            project_id,
            &open_status_ids,
            &case_ids,
            &grouping_keys,
        )
        .await?;
        let taken = read_taken_firings(&deps.pool, project_id, signals).await?;
        Ok::<_, String>((detections, values, open_cases, taken))
    }
    .await;
    let (mut detections, values, mut open_cases, taken) = prepared.map_err(|error| {
        format!("The project's detections and cases could not be read: {error}")
    })?;

    for signal in signals {
        let is_taken = signal.is_brought_again
            && fingerprints_of(signal).any(|fingerprint| {
                firing_names(signal)
                    .any(|name| taken.contains(&(fingerprint.clone(), name.to_string())))
            });
        if is_taken {
            ingested.result.detections_already_taken += 1;
            continue;
        }
        let outcome = record_signal(
            deps,
            signal,
            &values,
            &mut detections,
            &mut open_cases,
            (launches, recorded),
            &mut ingested.result,
        )
        .await;
        if let Err(error) = outcome {
            tracing::error!(
                %project_id,
                title = %signal.title,
                error = %error,
                "SecurityCaseIngest: could not record the detection"
            );
            let not_recorded = (signal.fingerprint.clone(), error);
            ingested.not_recorded.push(not_recorded);
        }
    }
    Ok(ingested)
}

async fn record_signal(
    deps: &ExecutorDeps,
    signal: &SecurityDetectionSignal,
    values: &CaseValues,
    detections: &mut Vec<KnownDetection>,
    open_cases: &mut BTreeMap<Uuid, OpenCase>,
    (launches, recorded): (&mut Vec<Launch>, &mut Vec<RecordedDetection>),
    result: &mut SecurityCaseIngestResult,
) -> Result<(), Failure> {
    if let Some(repeated) = find_repeated(detections, signal, open_cases).cloned() {
        if has_detection_taken_firing(&repeated, signal) {
            result.detections_already_taken += 1;
            return Ok(());
        }
        let case_id = repeated
            .case_id
            .ok_or_else(|| "A repeated detection has no case.".to_string())?;
        record_repeat(
            deps, signal, &repeated, case_id, values, open_cases, detections,
        )
        .await?;
        result.detections_repeated += 1;
        recorded.push(recorded_detection(signal, case_id, repeated.id));
        return Ok(());
    }

    let grouping_key =
        security_case_grouping_key(signal.group_value.as_deref(), &signal.fingerprint);
    if let Some(joined) = open_cases
        .values()
        .find(|case| case.grouping_key == grouping_key)
        .map(|case| case.id)
    {
        let detection = join_case(deps, signal, joined, values, open_cases).await?;
        recorded.push(recorded_detection(signal, joined, detection.id));
        detections.push(detection);
        result.detections_added += 1;
        launches.push(Launch {
            case_id: joined,
            trigger: TRIGGER_DETECTION_ADDED,
            source: signal.source.clone(),
            detection_rule_id: signal.detection_rule_id,
            only_playbooks_that_stay_inside: signal.is_setup_test,
            triage_with_ai: false,
        });
        return Ok(());
    }

    let (opened, detection) = open_case(deps, signal, &grouping_key, values).await?;
    let opened_id = opened.id;
    open_cases.insert(opened_id, opened);
    recorded.push(recorded_detection(signal, opened_id, detection.id));
    detections.push(detection);
    result.cases_opened += 1;
    result.detections_added += 1;
    launches.push(Launch {
        case_id: opened_id,
        trigger: TRIGGER_CASE_OPENED,
        source: signal.source.clone(),
        detection_rule_id: signal.detection_rule_id,
        only_playbooks_that_stay_inside: signal.is_setup_test,
        triage_with_ai: !signal.is_setup_test,
    });
    Ok(())
}

/// A signal as the automatic response policies screen it, once recorded as a detection of a case
/// (`toRecordedDetection`).
fn recorded_detection(
    signal: &SecurityDetectionSignal,
    security_case_id: Uuid,
    security_detection_id: Uuid,
) -> RecordedDetection {
    RecordedDetection {
        security_case_id,
        security_detection_id,
        source: signal.source.clone(),
        detection_rule_id: signal.detection_rule_id,
        mitre_techniques: normalize_mitre_ids(&signal.mitre_techniques, MitreIdKind::Technique),
        group_value: signal.group_value.clone(),
        is_setup_test: signal.is_setup_test,
    }
}

/// `🛡️ Case opened by the detection **<title>** (<source>).` (`caseOpenedFromDetectionMarkdown`).
fn case_opened_from_detection_markdown(title: &str, source: &str) -> String {
    FeedMarkdown::builder()
        .lit("🛡️ Case opened by the detection **")
        .text(title)
        .lit("** (")
        .text(source)
        .lit(").")
        .build()
        .into_string()
}

/// `⚡ New detection: **<title>** (<severity>).` (`detectionAddedMarkdown`).
fn detection_added_markdown(title: &str, severity: &str) -> String {
    FeedMarkdown::builder()
        .lit("⚡ New detection: **")
        .text(title)
        .lit("** (")
        .text(severity)
        .lit(").")
        .build()
        .into_string()
}

/// Opens a case with the detection `signal` becomes, both of them or neither.
async fn open_case(
    deps: &ExecutorDeps,
    signal: &SecurityDetectionSignal,
    grouping_key: &str,
    values: &CaseValues,
) -> Result<(OpenCase, KnownDetection), Failure> {
    let entities = merge_security_entities(&[&signal.entities]);
    let tactics = normalize_mitre_ids(&signal.mitre_tactics, MitreIdKind::Tactic);
    let techniques = normalize_mitre_ids(&signal.mitre_techniques, MitreIdKind::Technique);
    let priority = values.priority_for_severity(&signal.severity);
    let mut data: PgRow = Map::new();
    data.insert("projectId".into(), json!(signal.project_id.to_string()));
    data.insert(
        "title".into(),
        json!(cut_short_detection_text(&signal.title)),
    );
    data.insert(
        "description".into(),
        json!(signal.description.clone().unwrap_or_default()),
    );
    if let Some(priority) = priority {
        data.insert("securityCasePriorityId".into(), json!(priority.to_string()));
    }
    if let Some(status) = values.new_status() {
        data.insert("securityCaseStatusId".into(), json!(status.to_string()));
    }
    data.insert("source".into(), json!(signal.source));
    data.insert("entities".into(), entities_to_json(&entities));
    data.insert("mitreTactics".into(), json!(tactics));
    data.insert("mitreTechniques".into(), json!(techniques));
    data.insert("firstDetectedAt".into(), json!(iso(signal.seen_at)));
    data.insert("lastDetectedAt".into(), json!(iso(signal.seen_at)));
    data.insert("groupingKey".into(), json!(grouping_key));
    data.insert("detectionCount".into(), json!(1));
    let detection = Arc::new(NewDetection::of(signal));
    let mut create_by = CreateBy::new(data, InteractionProps::root());
    create_by
        .misc_data_props
        .insert(OPENED_BY_DETECTION_KEY.into(), Value::Bool(true));
    create_by
        .writes
        .push(Arc::<NewDetection>::clone(&detection));
    let could_not = "The case could not be opened";
    let case_table = table("SecurityCase").map_err(|error| Failure::of_write(could_not, &error))?;
    let created = deps
        .service
        .create_with(case_table, create_by)
        .await
        .map_err(|error| Failure::of_write(could_not, &error))?;
    let id = id_of(&created.record, "_id")
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| "The opened case has no id.".to_string())?;
    (deps.service)
        .announce_insert("SecurityDetection", &[detection.id])
        .await;
    let project = signal.project_id.to_string();
    let case = id.to_string();
    let markdown = case_opened_from_detection_markdown(&signal.title, &signal.source);
    create_security_case_feed_item(
        &deps.service,
        &SecurityCaseFeedItem {
            project_id: &project,
            security_case_id: &case,
            feed_info_in_markdown: &markdown,
            event_type: "CaseOpened",
            more_information_in_markdown: None,
            display_color: Some(RED_500),
            user_id: None,
            posted_at: None,
        },
    )
    .await;
    let priority_id = id_of(&created.record, "securityCasePriorityId")
        .and_then(|id| Uuid::parse_str(&id).ok())
        .or(priority);
    let opened = OpenCase {
        id,
        priority_id,
        grouping_key: grouping_key.to_string(),
        entities,
        mitre_tactics: tactics,
        mitre_techniques: techniques,
    };
    Ok((opened, detection.known(id)))
}

/// The detection a signal becomes, ready to be written with what its case says of it.
#[derive(Debug)]
struct NewDetection {
    id: Uuid,
    fingerprint: String,
    severity: String,
    entities: Vec<SecurityEntity>,
    firing_keys: Vec<String>,
    /// Its row but for its case.
    row: PgRow,
}

impl NewDetection {
    fn of(signal: &SecurityDetectionSignal) -> Self {
        let id = Uuid::new_v4();
        let now = iso(Utc::now());
        let entities = merge_security_entities(&[&signal.entities]);
        let fingerprint = cut_short_detection_text(&signal.fingerprint);
        let mut row: PgRow = Map::new();
        row.insert("_id".into(), json!(id));
        row.insert("version".into(), json!(1));
        row.insert("createdAt".into(), json!(now));
        row.insert("updatedAt".into(), json!(now));
        row.insert("projectId".into(), json!(signal.project_id));
        row.insert(
            "title".into(),
            json!(cut_short_detection_text(&signal.title)),
        );
        row.insert(
            "description".into(),
            json!(signal.description.clone().unwrap_or_default()),
        );
        row.insert("severity".into(), json!(signal.severity));
        row.insert("source".into(), json!(signal.source));
        row.insert("fingerprint".into(), json!(fingerprint));
        row.insert("entities".into(), entities_to_json(&entities));
        row.insert(
            "mitreTactics".into(),
            json!(normalize_mitre_ids(
                &signal.mitre_tactics,
                MitreIdKind::Tactic
            )),
        );
        row.insert(
            "mitreTechniques".into(),
            json!(normalize_mitre_ids(
                &signal.mitre_techniques,
                MitreIdKind::Technique
            )),
        );
        row.insert(
            "eventCount".into(),
            json!(i32::try_from(signal.event_count).unwrap_or(i32::MAX)),
        );
        row.insert("fireCount".into(), json!(1));
        row.insert("firstSeenAt".into(), json!(iso(signal.seen_at)));
        row.insert("lastSeenAt".into(), json!(iso(signal.seen_at)));
        row.insert(
            "createdByActorType".into(),
            json!(RecordActorType::System.as_str()),
        );
        if let Some(rule_name) = signal.rule_name.as_deref().filter(|n| !n.is_empty()) {
            row.insert(
                "ruleName".into(),
                json!(cut_short_detection_text(rule_name)),
            );
        }
        if let Some(group) = signal.group_value.as_deref().filter(|g| !g.is_empty()) {
            row.insert("groupValue".into(), json!(cut_short_detection_text(group)));
        }
        for (column, id) in [
            ("detectionRuleId", signal.detection_rule_id),
            ("threatIntelFeedId", signal.threat_intel_feed_id),
            (
                "securityEventConnectionId",
                signal.security_event_connection_id,
            ),
        ] {
            if let Some(id) = id {
                row.insert(column.into(), json!(id));
            }
        }
        if let Some(sample) = signal.sample_message.as_deref().filter(|s| !s.is_empty()) {
            row.insert("sampleMessage".into(), json!(sample));
        }
        if let Some(uid) = signal.event_uid.as_deref().filter(|u| !u.is_empty()) {
            row.insert("eventUid".into(), json!(cut_short_detection_text(uid)));
        }
        let firing_keys = take_firing(None, signal.firing_key.as_deref());
        if !firing_keys.is_empty() {
            row.insert("recentFiringKeys".into(), json!(firing_keys));
        }
        if let Some(firing) = &signal.matched_events {
            row.insert(
                "matchedEvents".into(),
                keep_matched_events(None, firing, None).to_json(),
            );
        }
        Self {
            id,
            fingerprint,
            severity: signal.severity.clone(),
            entities,
            firing_keys,
            row,
        }
    }

    async fn insert(&self, case_id: Uuid, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        let mut row = self.row.clone();
        row.insert("securityCaseId".into(), json!(case_id));
        sqlx::query(
            r#"INSERT INTO "SecurityDetection"
               SELECT * FROM jsonb_populate_record(NULL::"SecurityDetection", $1)"#,
        )
        .bind(&*storable_json(&Value::Object(row)))
        .execute(conn)
        .await
        .map(|_| ())
    }

    /// The detection as one the next signals can repeat, on the case it was written to.
    fn known(&self, case_id: Uuid) -> KnownDetection {
        KnownDetection {
            id: self.id,
            fingerprint: self.fingerprint.clone(),
            case_id: Some(case_id),
            severity: Some(self.severity.clone()),
            entities: self.entities.clone(),
            recent_firing_keys: json!(self.firing_keys),
        }
    }
}

/// A detection opens a case: it is written with it.
#[async_trait]
impl WritesWithRecord for NewDetection {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        conn: &mut PgConnection,
        _before: &PgRow,
        case: &PgRow,
    ) -> Result<(), DbError> {
        let case_id = id_of(case, "_id")
            .and_then(|id| Uuid::parse_str(&id).ok())
            .ok_or_else(|| DbError::Database("The new case has no id.".to_string()))?;
        self.insert(case_id, conn).await.map_err(|error| {
            PostgresErrorTranslator::translate_sqlx(&error, Some("SecurityDetection"))
        })
    }
}

/// Adds the detection `signal` becomes to an open case.
async fn join_case(
    deps: &ExecutorDeps,
    signal: &SecurityDetectionSignal,
    case_id: Uuid,
    values: &CaseValues,
    open_cases: &mut BTreeMap<Uuid, OpenCase>,
) -> Result<KnownDetection, Failure> {
    // The timeline names the detection before what it changes on the case.
    let joined_at = Utc::now();
    widen_case(deps, case_id, signal, values, open_cases).await?;
    let detection = NewDetection::of(signal);
    let written = async {
        let mut tx = deps.pool.begin().await?;
        detection.insert(case_id, &mut tx).await?;
        sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "detectionCount" = COALESCE("detectionCount", 0) + 1,
                   "firstDetectedAt" = LEAST("firstDetectedAt", $2),
                   "lastDetectedAt" = GREATEST("lastDetectedAt", $2)
               WHERE "_id" = $1"#,
        )
        .bind(case_id)
        .bind(signal.seen_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    };
    written.await.map_err(|error| {
        Failure::of_statement("The detection could not be added to its case", &error)
    })?;
    (deps.service)
        .announce_insert("SecurityDetection", &[detection.id])
        .await;
    let project = signal.project_id.to_string();
    let case = case_id.to_string();
    let markdown = detection_added_markdown(&signal.title, &signal.severity);
    create_security_case_feed_item(
        &deps.service,
        &SecurityCaseFeedItem {
            project_id: &project,
            security_case_id: &case,
            feed_info_in_markdown: &markdown,
            event_type: "DetectionAdded",
            more_information_in_markdown: None,
            display_color: Some(BLUE_500),
            user_id: None,
            posted_at: Some(joined_at),
        },
    )
    .await;
    Ok(detection.known(case_id))
}

/// A case takes in what a joining or repeating detection adds: its entities and ATT&CK ids, and
/// its severity's priority when that ranks above the case's; through the case's hooks, so the
/// feed says why the case went up (`widenCase`).
async fn widen_case(
    deps: &ExecutorDeps,
    case_id: Uuid,
    signal: &SecurityDetectionSignal,
    values: &CaseValues,
    open_cases: &mut BTreeMap<Uuid, OpenCase>,
) -> Result<(), Failure> {
    let Some(case) = open_cases.get_mut(&case_id) else {
        return Ok(());
    };
    let entities = merge_security_entities(&[&case.entities, &signal.entities]);
    let tactics = normalize_mitre_ids(
        &[case.mitre_tactics.clone(), signal.mitre_tactics.clone()].concat(),
        MitreIdKind::Tactic,
    );
    let techniques = normalize_mitre_ids(
        &[
            case.mitre_techniques.clone(),
            signal.mitre_techniques.clone(),
        ]
        .concat(),
        MitreIdKind::Technique,
    );
    let signal_priority = values.priority_for_severity(&signal.severity);
    let raises_priority =
        signal_priority.is_some() && values.is_more_urgent(signal_priority, case.priority_id);
    let mut update: PgRow = Map::new();
    if entities != case.entities {
        update.insert("entities".into(), entities_to_json(&entities));
    }
    if tactics != case.mitre_tactics {
        update.insert("mitreTactics".into(), json!(tactics));
    }
    if techniques != case.mitre_techniques {
        update.insert("mitreTechniques".into(), json!(techniques));
    }
    if raises_priority {
        if let Some(priority) = signal_priority {
            update.insert("securityCasePriorityId".into(), json!(priority.to_string()));
        }
    }
    if update.is_empty() {
        return Ok(());
    }
    let could_not = "The case could not take in the detection";
    let case_table = table("SecurityCase").map_err(|error| Failure::of_write(could_not, &error))?;
    deps.service
        .update_one_by_id(case_table, case_id, update, None, &InteractionProps::root())
        .await
        .map_err(|error| Failure::of_write(could_not, &error))?;
    case.entities = entities;
    case.mitre_tactics = tactics;
    case.mitre_techniques = techniques;
    if raises_priority {
        case.priority_id = signal_priority;
    }
    Ok(())
}

async fn record_repeat(
    deps: &ExecutorDeps,
    signal: &SecurityDetectionSignal,
    detection: &KnownDetection,
    case_id: Uuid,
    values: &CaseValues,
    open_cases: &mut BTreeMap<Uuid, OpenCase>,
    detections: &mut [KnownDetection],
) -> Result<(), Failure> {
    let severity = worse_severity(detection.severity.as_deref(), &signal.severity);
    let entities = merge_security_entities(&[&detection.entities, &signal.entities]);
    let firing_keys = signal
        .firing_key
        .as_deref()
        .map(|key| take_firing(Some(&detection.recent_firing_keys), Some(key)));
    let merged = match &signal.matched_events {
        Some(firing) => {
            let stored: Option<Value> = sqlx::query_scalar(
                r#"SELECT "matchedEvents" FROM "SecurityDetection" WHERE "_id" = $1"#,
            )
            .bind(detection.id)
            .fetch_optional(&deps.pool)
            .await
            .map_err(|e| format!("What the detection kept could not be read: {e}"))?
            .flatten();
            let kept = read_matched_events(stored.as_ref());
            Some(keep_matched_events(kept.as_ref(), firing, None))
        }
        None => None,
    };
    widen_case(deps, case_id, signal, values, open_cases).await?;
    let written = async {
        let mut tx = deps.pool.begin().await?;
        sqlx::query(
            r#"UPDATE "SecurityDetection"
               SET "eventCount" = LEAST(COALESCE("eventCount", 0) + $2, 2147483647),
                   "fireCount" = COALESCE("fireCount", 0) + 1,
                   "lastSeenAt" = GREATEST("lastSeenAt", $3),
                   "severity" = $4,
                   "entities" = $5,
                   "eventUid" = COALESCE($6, "eventUid"),
                   "sampleMessage" = COALESCE($7, "sampleMessage"),
                   "recentFiringKeys" = COALESCE($8, "recentFiringKeys"),
                   "matchedEvents" = COALESCE($9, "matchedEvents")
               WHERE "_id" = $1"#,
        )
        .bind(detection.id)
        .bind(i64::from(
            i32::try_from(signal.event_count).unwrap_or(i32::MAX),
        ))
        .bind(signal.seen_at)
        .bind(&severity)
        .bind(entities_to_json(&entities))
        .bind(
            signal
                .event_uid
                .as_deref()
                .filter(|u| !u.is_empty())
                .map(cut_short_detection_text),
        )
        .bind(signal.sample_message.as_deref().filter(|s| !s.is_empty()))
        .bind(firing_keys.as_ref().map(|keys| json!(keys)))
        .bind(merged.as_ref().map(MatchedEvents::to_json))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"UPDATE "SecurityCase" SET "lastDetectedAt" = GREATEST("lastDetectedAt", $2)
               WHERE "_id" = $1"#,
        )
        .bind(case_id)
        .bind(signal.seen_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    };
    written.await.map_err(|error| {
        Failure::of_statement("The detection's counts could not be raised", &error)
    })?;
    if let Some(known) = detections.iter_mut().find(|d| d.id == detection.id) {
        known.severity = Some(severity);
        known.entities = entities;
        if let Some(keys) = firing_keys {
            known.recent_firing_keys = json!(keys);
        }
    }
    Ok(())
}

/// Playbook action types whose steps only read and write the case inside OneUptime
/// (`SECURITY_PLAYBOOK_INSIDE_CATEGORIES`: Case, Investigate, FlowControl).
const INSIDE_ONEUPTIME_ACTIONS: [&str; 10] = [
    "Assign Case",
    "Set Case Priority",
    "Set Case Status",
    "Add Case Note",
    "Add Case Labels",
    "Add Case Tasks",
    "Check Threat Intel",
    "Look Up Entity Activity",
    "Preserve Evidence",
    "Stop Run",
];

/// Whether every step in a playbook's stored `steps` JSON array stays inside OneUptime
/// (`doStepsStayInsideOneUptime`). Any unrecognized or malformed step errs on the side of false.
pub fn do_steps_stay_inside_oneuptime(steps: Option<&Value>) -> bool {
    let Some(Value::Array(items)) = steps else {
        return false;
    };
    items.iter().all(|step| {
        step.as_object()
            .and_then(|obj| obj.get("action"))
            .and_then(Value::as_str)
            .is_some_and(|action| INSIDE_ONEUPTIME_ACTIONS.contains(&action))
    })
}

/// The trigger of a playbook that runs when OneUptime AI's triage reads a case as Likely Malicious
/// (`SecurityPlaybookTrigger.TriagedAsLikelyMalicious`).
pub(crate) const TRIAGED_AS_LIKELY_MALICIOUS: &str = "Triaged as Likely Malicious";

/// What starts playbooks on a case (`SecurityPlaybookLauncher.launchForCase`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PlaybookLaunch<'a> {
    /// The case's project.
    pub(crate) project_id: Uuid,
    /// The case.
    pub(crate) case_id: Uuid,
    /// The event, as a playbook's trigger names it.
    pub(crate) trigger: &'a str,
    /// The detections it is about, each its source and its rule: the one behind the event or, for
    /// an event about the whole case, each of the case's, any of which may meet a playbook's
    /// conditions. None for a case opened by hand.
    pub(crate) detections: &'a [(&'a str, Option<Uuid>)],
    /// Only the playbooks whose every step stays inside OneUptime: for the setup test's case, so
    /// a test never tells, pages, escalates or contains anything.
    pub(crate) only_playbooks_that_stay_inside: bool,
}

/// Whether a playbook limited to a detection source and to detection rules is for `detection`;
/// none of either is for every one, a case opened by hand included (`doesPlaybookMatch`).
fn is_for_detection(
    wanted_source: Option<&str>,
    rule_ids: &[String],
    detection: Option<(&str, Option<Uuid>)>,
) -> bool {
    let is_from_source =
        wanted_source.is_none_or(|wanted| detection.is_some_and(|(source, _)| source == wanted));
    // A playbook that was saved with its rule's ID in capitals is for that rule too.
    let is_by_rule = rule_ids.is_empty()
        || detection.and_then(|(_, rule)| rule).is_some_and(|rule| {
            let rule = rule.to_string();
            rule_ids.iter().any(|id| id.eq_ignore_ascii_case(&rule))
        });
    is_from_source && is_by_rule
}

/// Whether the playbook already ran on the case for this trigger (`hasRunOnCase`).
async fn has_run_on_case(
    pool: &PgPool,
    launch: PlaybookLaunch<'_>,
    playbook_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "SecurityPlaybookRun"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "securityPlaybookId" = $3
                 AND "trigger" = $4 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(launch.project_id)
    .bind(launch.case_id)
    .bind(playbook_id)
    .bind(launch.trigger)
    .fetch_one(pool)
    .await
}

/// Starts the project's enabled playbooks of the event that the case and one of its detections
/// meet - their minimum priority, detection source and rules - as runs of the case, through the
/// run's hooks that queue them. The case's triage starts each playbook once per case: one triaged
/// again never runs it a second time. Never fails what started it; returns how many runs started.
pub(crate) async fn launch_playbooks(
    service: &PgService,
    pool: &PgPool,
    launch: PlaybookLaunch<'_>,
) -> u64 {
    let PlaybookLaunch {
        project_id,
        case_id,
        trigger,
        detections,
        only_playbooks_that_stay_inside,
    } = launch;
    let playbooks = sqlx::query(
        r#"SELECT "_id", "minimumSecurityCasePriorityId", "detectionSource", "detectionRuleIds", "steps"
           FROM "SecurityPlaybook"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE AND "trigger" = $2
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(trigger)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await;
    let playbooks = match playbooks {
        Ok(rows) if !rows.is_empty() => rows,
        Ok(_) => return 0,
        Err(error) => {
            tracing::error!(%project_id, %case_id, error = %error, "SecurityPlaybookLauncher: the playbooks could not be read");
            return 0;
        }
    };
    let case_priority: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "securityCasePriorityId" FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let Some(case_priority) = case_priority else {
        return 0;
    };
    let values = match CaseValues::read(pool, project_id).await {
        Ok(values) => values,
        Err(error) => {
            tracing::error!(%project_id, error = %error, "SecurityPlaybookLauncher: the case priorities could not be read");
            return 0;
        }
    };
    let Ok(run_table) = table("SecurityPlaybookRun") else {
        return 0;
    };
    let mut started = 0;
    for playbook in playbooks {
        let Ok(playbook_id) = playbook.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let minimum: Option<Uuid> = playbook
            .try_get("minimumSecurityCasePriorityId")
            .ok()
            .flatten();
        if !values.is_at_least(case_priority, minimum) {
            continue;
        }
        let wanted_source: Option<String> = playbook.try_get("detectionSource").ok().flatten();
        let wanted_source = wanted_source.filter(|source| !source.is_empty());
        let rule_ids: Vec<String> = text_list(playbook.try_get("detectionRuleIds").ok().flatten())
            .into_iter()
            .filter(|id| !id.is_empty())
            .collect();
        let is_for = |detection| is_for_detection(wanted_source.as_deref(), &rule_ids, detection);
        let is_for_one = if detections.is_empty() {
            is_for(None)
        } else {
            detections.iter().any(|detection| is_for(Some(*detection)))
        };
        if !is_for_one {
            continue;
        }
        if only_playbooks_that_stay_inside {
            let steps: Option<Value> = playbook.try_get("steps").ok().flatten();
            if !do_steps_stay_inside_oneuptime(steps.as_ref()) {
                continue;
            }
        }
        if trigger == TRIAGED_AS_LIKELY_MALICIOUS {
            match has_run_on_case(pool, launch, playbook_id).await {
                Ok(false) => {}
                Ok(true) => continue,
                Err(error) => {
                    tracing::error!(%case_id, %playbook_id, error = %error, "SecurityPlaybookLauncher: whether the playbook ran on the case could not be read, so it was not started");
                    continue;
                }
            }
        }
        let mut data: PgRow = Map::new();
        data.insert("projectId".into(), json!(project_id.to_string()));
        data.insert("securityCaseId".into(), json!(case_id.to_string()));
        data.insert("securityPlaybookId".into(), json!(playbook_id.to_string()));
        data.insert("trigger".into(), json!(trigger));
        match service
            .create(run_table, data, &InteractionProps::root(), Vec::new())
            .await
        {
            Ok(_) => started += 1,
            Err(error) => {
                tracing::error!(%case_id, %playbook_id, error = %error, "SecurityPlaybookLauncher: could not start the playbook");
            }
        }
    }
    started
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_feed_lines_escape_what_the_detection_wrote() {
        assert_eq!(
            case_opened_from_detection_markdown("Brute *force*", "Detection Rule"),
            "🛡️ Case opened by the detection **Brute \\*force\\*** (Detection Rule)."
        );
        assert_eq!(
            detection_added_markdown("x", "High"),
            "⚡ New detection: **x** (High)."
        );
    }
}
