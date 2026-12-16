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
//! Not here yet: the automatic response policies' screening of each detection (Node queued a
//! `SecurityAutomaticResponse:Decide` job per policy it matched, a job this server does not run
//! yet: `ou_workers::not_ported`), and OneUptime AI's triage of a new case (Node's
//! `SecurityCaseTriage`, which the AI triage route of this server refuses too).

use crate::security_data_hooks::common::table;
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use crate::security_signals::entities::{
    entities_to_json, merge_security_entities, read_security_entities, SecurityEntity,
};
use crate::security_signals::matched_events::{
    keep_matched_events, read_matched_events, MatchedEvents,
};
use crate::security_signals::mitre::{normalize_mitre_ids, MitreIdKind};
use crate::security_signals::{
    cut_short_detection_text, has_taken_firing, security_case_grouping_key, take_firing,
    worse_severity, SEVERITY_CRITICAL, SEVERITY_FATAL, SEVERITY_HIGH, SEVERITY_INFORMATIONAL,
    SEVERITY_LOW,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_pg::{CreateBy, InteractionProps, PgRow, PgService};
use ou_markdown::FeedMarkdown;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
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

const LIMIT_PER_PROJECT: i64 = 200;
const RED_500: &str = "#ef4444";
const BLUE_500: &str = "#3b82f6";

/// One signal a detection source raised: a rule's match for one group, a threat-intel hit on one
/// indicator, an alert a connected product raised (`SecurityDetectionSignal`).
#[derive(Debug, Clone, Default)]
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

/// A row of a project's case priorities or statuses, as Node's `StateOrder` reads it.
#[derive(Debug, Clone)]
struct StateRow {
    id: Uuid,
    order: Option<f64>,
    created_at: Option<DateTime<Utc>>,
    flags: Vec<&'static str>,
}

const STATUS_FLAGS: [&str; 4] = [
    "isNewStatus",
    "isAcknowledgedStatus",
    "isContainedStatus",
    "isClosedStatus",
];
const PRIORITY_FLAGS: [&str; 5] = [
    "isCriticalPriority",
    "isHighPriority",
    "isMediumPriority",
    "isLowPriority",
    "isInformationalPriority",
];

/// A project's case priorities and statuses, read once for a batch (`SecurityCaseValues`).
#[derive(Debug, Clone, Default)]
struct CaseValues {
    priorities: Vec<StateRow>,
    statuses: Vec<StateRow>,
}

fn sorted(rows: &[StateRow]) -> Vec<StateRow> {
    let mut rows = rows.to_vec();
    rows.sort_by(|a, b| {
        let order = |row: &StateRow| row.order.unwrap_or(f64::INFINITY);
        order(a)
            .partial_cmp(&order(b))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.created_at.cmp(&b.created_at))
            .then(a.id.cmp(&b.id))
    });
    rows
}

/// The first row, in order, of each built-in flag (`getStateListBuiltInRows`).
fn built_in_rows(rows: &[StateRow], flags: &[&'static str]) -> BTreeMap<&'static str, StateRow> {
    let mut built_in = BTreeMap::new();
    for row in sorted(rows) {
        for flag in flags {
            if row.flags.contains(flag) && !built_in.contains_key(flag) {
                built_in.insert(*flag, row.clone());
            }
        }
    }
    built_in
}

impl CaseValues {
    async fn read(pool: &PgPool, project_id: Uuid) -> Result<Self, String> {
        let read = |table_name: &'static str, flags: &'static [&'static str]| async move {
            let columns: Vec<String> = flags.iter().map(|f| format!(r#""{f}""#)).collect();
            let sql = format!(
                r#"SELECT "_id", "order"::float8 AS "order", "createdAt", {}
                   FROM "{table_name}"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                   LIMIT {LIMIT_PER_PROJECT}"#,
                columns.join(", ")
            );
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project_id)
                .fetch_all(pool)
                .await
                .map_err(|e| format!("{table_name} could not be read: {e}"))?;
            Ok::<Vec<StateRow>, String>(
                rows.iter()
                    .filter_map(|row| {
                        let id: Uuid = row.try_get("_id").ok()?;
                        let flags_held = flags
                            .iter()
                            .copied()
                            .filter(|flag| {
                                row.try_get::<Option<bool>, _>(*flag)
                                    .ok()
                                    .flatten()
                                    .unwrap_or(false)
                            })
                            .collect();
                        Some(StateRow {
                            id,
                            order: row.try_get::<Option<f64>, _>("order").ok().flatten(),
                            created_at: row.try_get("createdAt").ok().flatten(),
                            flags: flags_held,
                        })
                    })
                    .collect(),
            )
        };
        Ok(Self {
            priorities: read("SecurityCasePriority", &PRIORITY_FLAGS).await?,
            statuses: read("SecurityCaseStatus", &STATUS_FLAGS).await?,
        })
    }

    /// The priority of `severity`'s level (`getPriorityForSeverity`).
    fn priority_for_severity(&self, severity: &str) -> Option<Uuid> {
        let flag = match severity {
            SEVERITY_FATAL | SEVERITY_CRITICAL => "isCriticalPriority",
            SEVERITY_HIGH => "isHighPriority",
            SEVERITY_LOW => "isLowPriority",
            SEVERITY_INFORMATIONAL => "isInformationalPriority",
            _ => "isMediumPriority",
        };
        built_in_rows(&self.priorities, &PRIORITY_FLAGS)
            .get(flag)
            .map(|row| row.id)
    }

    fn priority_rank(&self, id: Option<Uuid>) -> Option<usize> {
        let id = id?;
        sorted(&self.priorities).iter().position(|row| row.id == id)
    }

    /// Whether `priority` ranks above `than` (`isMoreUrgent`).
    fn is_more_urgent(&self, priority: Option<Uuid>, than: Option<Uuid>) -> bool {
        let Some(rank) = self.priority_rank(priority) else {
            return false;
        };
        self.priority_rank(than).is_none_or(|than| rank < than)
    }

    /// Whether `priority` is at least `minimum` (`isAtLeast`): any is, when there is no minimum.
    fn is_at_least(&self, priority: Option<Uuid>, minimum: Option<Uuid>) -> bool {
        let Some(minimum_rank) = self.priority_rank(minimum) else {
            return true;
        };
        self.priority_rank(priority)
            .is_some_and(|rank| rank <= minimum_rank)
    }

    /// The project's new status (`getStatusOfStage(New)`).
    fn new_status(&self) -> Option<Uuid> {
        built_in_rows(&self.statuses, &STATUS_FLAGS)
            .get("isNewStatus")
            .map(|row| row.id)
    }

    /// The statuses a case is open in: those that have not reached the closed one
    /// (`getOpenStatusIds`).
    fn open_status_ids(&self) -> Vec<Uuid> {
        let built_in = built_in_rows(&self.statuses, &STATUS_FLAGS);
        sorted(&self.statuses)
            .into_iter()
            .filter(|row| {
                let reached = row.order.and_then(|order| {
                    STATUS_FLAGS.iter().rev().find(|flag| {
                        built_in
                            .get(*flag)
                            .and_then(|b| b.order)
                            .is_some_and(|b_order| order >= b_order)
                    })
                });
                let stage = reached
                    .copied()
                    .or_else(|| row.flags.first().copied())
                    .unwrap_or("isNewStatus");
                stage != "isClosedStatus"
            })
            .map(|row| row.id)
            .collect()
    }
}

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
/// project, each under the project's lock.
pub async fn record_detections(
    deps: &ExecutorDeps,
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
        let project = record_project_detections(deps, project_id, project_signals).await;
        result.cases_opened += project.cases_opened;
        result.detections_added += project.detections_added;
        result.detections_repeated += project.detections_repeated;
        result.detections_already_taken += project.detections_already_taken;
    }
    result
}

/// A playbook launch to do once the project's lock is given back.
#[derive(Debug, Clone)]
struct Launch {
    case_id: Uuid,
    trigger: &'static str,
    source: String,
    detection_rule_id: Option<Uuid>,
}

async fn record_project_detections(
    deps: &ExecutorDeps,
    project_id: Uuid,
    signals: Vec<SecurityDetectionSignal>,
) -> SecurityCaseIngestResult {
    let semaphore = Semaphore::from_backend(deps.valkey.as_deref());
    let mut request = LockRequest::new("SecurityCaseIngest", project_id.to_string());
    request.lock_timeout = Some(Duration::from_millis(120_000));
    request.acquire_timeout = Some(Duration::from_millis(120_000));
    let held = match semaphore.lock(request).await {
        Ok(held) => held,
        Err(error) => {
            tracing::error!(
                %project_id,
                error = %error,
                "SecurityCaseIngest: the project's lock could not be taken; its signals wait for the next run"
            );
            return SecurityCaseIngestResult::default();
        }
    };
    let mut launches: Vec<Launch> = Vec::new();
    let result = record_under_lock(deps, project_id, &signals, &mut launches).await;
    if let Err(error) = semaphore.release(&held).await {
        tracing::warn!(%project_id, error = %error, "SecurityCaseIngest: the project's lock runs out on its own");
    }
    // Playbooks start once the lock is given back, as Node starts them.
    for launch in launches {
        launch_playbooks_for_case(
            &deps.service,
            &deps.pool,
            project_id,
            launch.case_id,
            launch.trigger,
            Some((&launch.source, launch.detection_rule_id)),
        )
        .await;
    }
    result
}

async fn read_known_detections(
    pool: &PgPool,
    project_id: Uuid,
    signals: &[SecurityDetectionSignal],
) -> Result<Vec<KnownDetection>, String> {
    let mut fingerprints: BTreeSet<String> = BTreeSet::new();
    for signal in signals {
        fingerprints.insert(cut_short_detection_text(&signal.fingerprint));
        for former in &signal.former_fingerprints {
            fingerprints.insert(cut_short_detection_text(former));
        }
    }
    let fingerprints: Vec<String> = fingerprints.into_iter().collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "fingerprint", "securityCaseId", "severity", "entities", "recentFiringKeys"
           FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "fingerprint" = ANY($2)
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&fingerprints)
    .bind(LIMIT_PER_PROJECT)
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
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(open_status_ids)
    .bind(case_ids)
    .bind(grouping_keys)
    .bind(LIMIT_PER_PROJECT * 2)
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
    std::iter::once(signal.firing_key.as_deref())
        .chain(signal.former_firing_keys.iter().map(|k| Some(k.as_str())))
        .any(|key| has_taken_firing(Some(&detection.recent_firing_keys), key))
}

async fn record_under_lock(
    deps: &ExecutorDeps,
    project_id: Uuid,
    signals: &[SecurityDetectionSignal],
    launches: &mut Vec<Launch>,
) -> SecurityCaseIngestResult {
    let mut result = SecurityCaseIngestResult::default();
    let prepared = async {
        let detections = read_known_detections(&deps.pool, project_id, signals).await?;
        let values = CaseValues::read(&deps.pool, project_id).await?;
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
            &values.open_status_ids(),
            &case_ids,
            &grouping_keys,
        )
        .await?;
        Ok::<_, String>((detections, values, open_cases))
    }
    .await;
    let (mut detections, values, mut open_cases) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            tracing::error!(%project_id, error = %error, "SecurityCaseIngest: the project's detections and cases could not be read");
            return result;
        }
    };

    for signal in signals {
        let recorded = record_signal(
            deps,
            signal,
            &values,
            &mut detections,
            &mut open_cases,
            launches,
            &mut result,
        )
        .await;
        if let Err(error) = recorded {
            tracing::error!(
                %project_id,
                title = %signal.title,
                error = %error,
                "SecurityCaseIngest: could not record the detection"
            );
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn record_signal(
    deps: &ExecutorDeps,
    signal: &SecurityDetectionSignal,
    values: &CaseValues,
    detections: &mut Vec<KnownDetection>,
    open_cases: &mut BTreeMap<Uuid, OpenCase>,
    launches: &mut Vec<Launch>,
    result: &mut SecurityCaseIngestResult,
) -> Result<(), String> {
    if let Some(repeated) = find_repeated(detections, signal, open_cases).cloned() {
        if has_detection_taken_firing(&repeated, signal) {
            result.detections_already_taken += 1;
            return Ok(());
        }
        let case_id = repeated
            .case_id
            .ok_or("A repeated detection has no case.")?;
        record_repeat(
            deps, signal, &repeated, case_id, values, open_cases, detections,
        )
        .await?;
        result.detections_repeated += 1;
        return Ok(());
    }

    let grouping_key =
        security_case_grouping_key(signal.group_value.as_deref(), &signal.fingerprint);
    if let Some(joined) = open_cases
        .values()
        .find(|case| case.grouping_key == grouping_key)
        .map(|case| case.id)
    {
        let detection = add_detection(deps, signal, joined, false, values, open_cases).await?;
        detections.push(detection);
        result.detections_added += 1;
        launches.push(Launch {
            case_id: joined,
            trigger: TRIGGER_DETECTION_ADDED,
            source: signal.source.clone(),
            detection_rule_id: signal.detection_rule_id,
        });
        return Ok(());
    }

    let opened = open_case(deps, signal, &grouping_key, values).await?;
    let opened_id = opened.id;
    open_cases.insert(opened_id, opened);
    let detection = add_detection(deps, signal, opened_id, true, values, open_cases).await?;
    detections.push(detection);
    result.cases_opened += 1;
    result.detections_added += 1;
    launches.push(Launch {
        case_id: opened_id,
        trigger: TRIGGER_CASE_OPENED,
        source: signal.source.clone(),
        detection_rule_id: signal.detection_rule_id,
    });
    Ok(())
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

async fn open_case(
    deps: &ExecutorDeps,
    signal: &SecurityDetectionSignal,
    grouping_key: &str,
    values: &CaseValues,
) -> Result<OpenCase, String> {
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
    data.insert("detectionCount".into(), json!(0));
    let mut create_by = CreateBy::new(data, InteractionProps::root());
    create_by
        .misc_data_props
        .insert(OPENED_BY_DETECTION_KEY.into(), Value::Bool(true));
    let case_table = table("SecurityCase").map_err(|e| e.to_string())?;
    let created = deps
        .service
        .create_with(case_table, create_by)
        .await
        .map_err(|e| format!("The case could not be opened: {e}"))?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or("The opened case has no id.")?;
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
    let priority_id = created
        .record
        .get("securityCasePriorityId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .or(priority);
    Ok(OpenCase {
        id,
        priority_id,
        grouping_key: grouping_key.to_string(),
        entities,
        mitre_tactics: tactics,
        mitre_techniques: techniques,
    })
}

async fn add_detection(
    deps: &ExecutorDeps,
    signal: &SecurityDetectionSignal,
    case_id: Uuid,
    is_opening_detection: bool,
    values: &CaseValues,
    open_cases: &mut BTreeMap<Uuid, OpenCase>,
) -> Result<KnownDetection, String> {
    let entities = merge_security_entities(&[&signal.entities]);
    let fingerprint = cut_short_detection_text(&signal.fingerprint);
    let mut data: PgRow = Map::new();
    data.insert("projectId".into(), json!(signal.project_id.to_string()));
    data.insert("securityCaseId".into(), json!(case_id.to_string()));
    data.insert(
        "title".into(),
        json!(cut_short_detection_text(&signal.title)),
    );
    data.insert(
        "description".into(),
        json!(signal.description.clone().unwrap_or_default()),
    );
    data.insert("severity".into(), json!(signal.severity));
    data.insert("source".into(), json!(signal.source));
    data.insert("fingerprint".into(), json!(fingerprint));
    data.insert("entities".into(), entities_to_json(&entities));
    data.insert(
        "mitreTactics".into(),
        json!(normalize_mitre_ids(
            &signal.mitre_tactics,
            MitreIdKind::Tactic
        )),
    );
    data.insert(
        "mitreTechniques".into(),
        json!(normalize_mitre_ids(
            &signal.mitre_techniques,
            MitreIdKind::Technique
        )),
    );
    data.insert("eventCount".into(), json!(signal.event_count));
    data.insert("fireCount".into(), json!(1));
    data.insert("firstSeenAt".into(), json!(iso(signal.seen_at)));
    data.insert("lastSeenAt".into(), json!(iso(signal.seen_at)));
    if let Some(rule_name) = signal.rule_name.as_deref().filter(|n| !n.is_empty()) {
        data.insert(
            "ruleName".into(),
            json!(cut_short_detection_text(rule_name)),
        );
    }
    if let Some(group) = signal.group_value.as_deref().filter(|g| !g.is_empty()) {
        data.insert("groupValue".into(), json!(cut_short_detection_text(group)));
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
            data.insert(column.into(), json!(id.to_string()));
        }
    }
    if let Some(sample) = signal.sample_message.as_deref().filter(|s| !s.is_empty()) {
        data.insert("sampleMessage".into(), json!(sample));
    }
    if let Some(uid) = signal.event_uid.as_deref().filter(|u| !u.is_empty()) {
        data.insert("eventUid".into(), json!(cut_short_detection_text(uid)));
    }
    let firing_keys = signal
        .firing_key
        .as_deref()
        .map(|key| take_firing(None, Some(key)));
    if let Some(keys) = &firing_keys {
        data.insert("recentFiringKeys".into(), json!(keys));
    }
    if let Some(firing) = &signal.matched_events {
        data.insert(
            "matchedEvents".into(),
            keep_matched_events(None, firing, None).to_json(),
        );
    }
    let detection_table = table("SecurityDetection").map_err(|e| e.to_string())?;
    let created = deps
        .service
        .create(detection_table, data, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|e| format!("The detection could not be added: {e}"))?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or("The added detection has no id.")?;

    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "detectionCount" = COALESCE("detectionCount", 0) + 1, "lastDetectedAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .bind(signal.seen_at)
    .execute(&deps.pool)
    .await
    .map_err(|e| format!("The case's detection count could not be raised: {e}"))?;

    if !is_opening_detection {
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
                posted_at: None,
            },
        )
        .await;
        widen_case(deps, case_id, signal, values, open_cases).await?;
    }

    Ok(KnownDetection {
        id,
        fingerprint,
        case_id: Some(case_id),
        severity: Some(signal.severity.clone()),
        entities,
        recent_firing_keys: firing_keys.map_or(Value::Null, |keys| json!(keys)),
    })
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
) -> Result<(), String> {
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
    let case_table = table("SecurityCase").map_err(|e| e.to_string())?;
    deps.service
        .update_one_by_id(case_table, case_id, update, None, &InteractionProps::root())
        .await
        .map_err(|e| format!("The case could not take in the detection: {e}"))?;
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
) -> Result<(), String> {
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
    sqlx::query(
        r#"UPDATE "SecurityDetection"
           SET "eventCount" = COALESCE("eventCount", 0) + $2,
               "fireCount" = COALESCE("fireCount", 0) + 1,
               "lastSeenAt" = $3,
               "severity" = $4,
               "entities" = $5,
               "eventUid" = COALESCE($6, "eventUid"),
               "sampleMessage" = COALESCE($7, "sampleMessage"),
               "recentFiringKeys" = COALESCE($8, "recentFiringKeys"),
               "matchedEvents" = COALESCE($9, "matchedEvents")
           WHERE "_id" = $1"#,
    )
    .bind(detection.id)
    .bind(i64::try_from(signal.event_count).unwrap_or(i64::MAX))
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
    .execute(&deps.pool)
    .await
    .map_err(|e| format!("The detection's counts could not be raised: {e}"))?;
    if let Some(known) = detections.iter_mut().find(|d| d.id == detection.id) {
        known.severity = Some(severity);
        known.entities = entities;
        if let Some(keys) = firing_keys {
            known.recent_firing_keys = json!(keys);
        }
    }
    sqlx::query(r#"UPDATE "SecurityCase" SET "lastDetectedAt" = $2 WHERE "_id" = $1"#)
        .bind(case_id)
        .bind(signal.seen_at)
        .execute(&deps.pool)
        .await
        .map_err(|e| format!("The case's last detection could not be written: {e}"))?;
    widen_case(deps, case_id, signal, values, open_cases).await
}

/// Starts the project's enabled playbooks of `trigger` that `case` and `detection` meet - their
/// minimum priority, detection source and rules - as runs of the case, through the run's hooks
/// that queue them (`SecurityPlaybookLauncher.launchForCase` with `doesPlaybookMatch`). Never
/// fails what started it; returns how many runs started.
pub async fn launch_playbooks_for_case(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    trigger: &str,
    detection: Option<(&str, Option<Uuid>)>,
) -> u64 {
    let playbooks = sqlx::query(
        r#"SELECT "_id", "minimumSecurityCasePriorityId", "detectionSource", "detectionRuleIds"
           FROM "SecurityPlaybook"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE AND "trigger" = $2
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
        if let Some(wanted) = wanted_source.filter(|s| !s.is_empty()) {
            if detection.is_none_or(|(source, _)| source != wanted) {
                continue;
            }
        }
        let rule_ids: Vec<String> = text_list(playbook.try_get("detectionRuleIds").ok().flatten())
            .into_iter()
            .filter(|id| !id.is_empty())
            .collect();
        if !rule_ids.is_empty() {
            let rule = detection.and_then(|(_, rule)| rule).map(|r| r.to_string());
            if rule.is_none_or(|rule| !rule_ids.contains(&rule)) {
                continue;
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

    fn row(order: f64, flags: &[&'static str]) -> StateRow {
        StateRow {
            id: Uuid::new_v4(),
            order: Some(order),
            created_at: None,
            flags: flags.to_vec(),
        }
    }

    #[test]
    fn a_severity_opens_its_case_at_the_priority_of_its_level() {
        let critical = row(1.0, &["isCriticalPriority"]);
        let high = row(2.0, &["isHighPriority"]);
        let medium = row(3.0, &["isMediumPriority"]);
        let values = CaseValues {
            priorities: vec![medium.clone(), critical.clone(), high.clone()],
            statuses: Vec::new(),
        };
        assert_eq!(values.priority_for_severity("Fatal"), Some(critical.id));
        assert_eq!(values.priority_for_severity("High"), Some(high.id));
        assert_eq!(values.priority_for_severity("Unknown"), Some(medium.id));
        assert_eq!(values.priority_for_severity("Low"), None);
        assert!(values.is_more_urgent(Some(critical.id), Some(high.id)));
        assert!(!values.is_more_urgent(Some(medium.id), Some(high.id)));
        assert!(values.is_more_urgent(Some(medium.id), None));
        assert!(values.is_at_least(Some(critical.id), Some(high.id)));
        assert!(!values.is_at_least(Some(medium.id), Some(high.id)));
        assert!(values.is_at_least(None, None));
    }

    #[test]
    fn a_case_is_open_until_its_status_reaches_the_closed_one() {
        let new = row(1.0, &["isNewStatus"]);
        let investigating = row(2.0, &["isAcknowledgedStatus"]);
        let custom = row(2.5, &[]);
        let closed = row(4.0, &["isClosedStatus"]);
        let after_closed = row(5.0, &[]);
        let values = CaseValues {
            priorities: Vec::new(),
            statuses: vec![
                closed.clone(),
                new.clone(),
                investigating.clone(),
                custom.clone(),
                after_closed.clone(),
            ],
        };
        assert_eq!(values.new_status(), Some(new.id));
        let open = values.open_status_ids();
        assert_eq!(open, vec![new.id, investigating.id, custom.id]);
    }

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
