//! Automatic response, as the detection is made (Node's
//! `Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponse.ts`).
//!
//! The case ingest asks [`ActivePolicies`] about every detection it records: for one that a policy
//! in its trial run or on may act on, a decision job (`SecurityAutomaticResponse:Decide`) is
//! written with the detection. So nothing a policy does holds up the next project's detections,
//! and no decision is lost when the server stops right then. A decision that could not be made is
//! made again ([`NotDecided`]), and one that could not be made at all is left to a person, which
//! the case says ([`leave_to_a_person`]).
//!
//! [`decide`] decides under the project's lock, so two decisions never both take the hour's last
//! block, and runs every guardrail in order:
//!
//! 1. what it matches, with every fact read: every request the detection matched turned away,
//!    threat intel listing the address, the address the requests' own;
//! 2. an address already blocked, one whose block is on its way on the case, or one decided about
//!    lately, is left as it is;
//! 3. never a protected or own address: the blocklist's own check; one it cannot check is left for
//!    a person;
//! 4. never an address a proxy nothing vouches for forwarded: the address may be the client's own
//!    words;
//! 5. never an address a signed-in user used in the last 30 days, hashed addresses included; one
//!    it cannot tell about is left for a person. For failed sign-ins those count who used it
//!    before they began: the sign-in that ended them is the attack's, and its address is blocked;
//! 6. the repeat-offender ladder: the policy's first length, longer for an address blocked before;
//! 7. at most the project's hourly limit of automatic blocks: past it the policy stops, and pages
//!    the project's security owners, once an hour.
//!
//! Then a policy in its trial run records what it would have done, on its record and the case; a
//! policy that is on blocks through the playbook engine, as a person's block from a case is: a
//! one-step run of Block the address with the policy's id, whose step needs nobody's approval -
//! the project turned the policy on, and the step says who and when. What a guardrail decided is
//! recorded, and said on the case. While Security Events is switched off, nothing is screened or
//! decided.

use super::markdown::{
    describe_block_count, describe_signed_in_user_names, guessed_markdown, limit_markdown,
    limit_page_description_markdown, spared_markdown, trial_markdown,
};
use super::owners::{self, OwnersPage};
use super::policy::{
    is_acted_outcome, is_active_mode, is_listed_by_threat_intel_detection, match_detection,
    read_definition, read_hourly_limit, BlockDuration, DetectionFacts, Outcome, PolicyDefinition,
    ACTED_OUTCOMES, ACTION_CHALLENGE, LIMIT_WINDOW_IN_MS, SIGNED_IN_ADDRESS_LOOKBACK_IN_MS,
    SOURCE_DETECTION_RULE,
};
use super::repeat_offenders::{next_duration, read_record};
use super::signed_in::{
    read_failed_message, AttackedCheck, FailedSignIns, SignedInCheck, SignedInReader,
    SignedInSource, SignedInUser,
};
use crate::security_case_follow_ups::follow_up;
use crate::security_data_hooks::common::id_of;
use crate::security_data_hooks::security_block::find_covering_block_row;
use crate::security_data_hooks::security_block_rules::{
    check_failed_message, checked_value, reach_of, read_indicator, read_value, IndicatorValue,
    STATE_LIFTED,
};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use crate::security_protected_addresses::{
    describe_protection, AddressProtection, ProtectedAddresses, ProtectionCheck,
};
use crate::security_signals::matched_events::{read_matched_events, MatchedEvents};
use crate::security_threat_intel_lookup::find_active_indicators_by_values;
use crate::security_trusted_proxies::{read_trusted_proxies, PROXIES_NOT_READ};
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore, SemaphoreError};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgRow, PostgresErrorTranslator, RecordActorType,
};
use ou_jobs::EnqueueJob;
use ou_markdown::MarkdownText;
use ou_security::log_parsers::client_address_trust::{
    is_vouched_proxy, read_client_address_trust, read_forwarded_by, ClientAddressTrust,
    TrustedProxies, MAX_FORWARDED_BY,
};
use ou_wire::storable_json;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// The class of a security event that is a sign-in.
const AUTHENTICATION: &str = "Authentication";

/// The most earlier actions on an address a decision reads.
const EARLIER_ACTIONS_LIMIT: i64 = 50;

/// What the alert about the hourly limit is known by in its project.
const LIMIT_ALERT: &str = "automatic-response:hourly-limit";

/// The decision's job (`SECURITY_AUTOMATIC_RESPONSE_DECIDE_JOB`).
pub const DECIDE_JOB: &str = "SecurityAutomaticResponse:Decide";

/// One decision's turn on a worker, at most (`SECURITY_AUTOMATIC_RESPONSE_DECIDE_TIMEOUT_IN_MS`).
pub const DECIDE_TIMEOUT: StdDuration = StdDuration::from_secs(5 * 60);

/// How long a decision waits for the project's other ones before it leaves its worker to
/// something else ([`NotDecided::NotItsTurn`]).
const LONGEST_WAIT: StdDuration = StdDuration::from_secs(5);

/// How long an address a guardrail spared is not decided about again by the same policy: an
/// hour (`SECURITY_AUTOMATIC_RESPONSE_SPARED_AGAIN_AFTER_MS`).
pub const SPARED_AGAIN_AFTER_MS: i64 = 60 * 60 * 1000;

/// Ten minutes when OneUptime could not tell, or the block failed: a read that failed may work in
/// a moment (`SECURITY_AUTOMATIC_RESPONSE_CANNOT_TELL_AGAIN_AFTER_MS`).
pub const CANNOT_TELL_AGAIN_AFTER_MS: i64 = 10 * 60 * 1000;

/// The most active policies one screen reads.
const ACTIVE_POLICIES_LIMIT: i64 = 100;

const GRAY_500: &str = "#6b7280";
const INDIGO_500: &str = "#6366f1";
const RED_500: &str = "#ef4444";
const YELLOW_500: &str = "#ffbf53";

/// `SecurityPlaybookActionType.BlockAddress`.
const BLOCK_ADDRESS: &str = "Block Address";

/// A detection as the screen reads it, as it was just recorded
/// (`SecurityAutomaticResponseRecordedDetection`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedDetection {
    /// The case it was recorded on.
    pub security_case_id: Uuid,
    /// The detection.
    pub security_detection_id: Uuid,
    /// `SecurityDetectionSource`.
    pub source: String,
    /// The rule that made it.
    pub detection_rule_id: Option<Uuid>,
    /// Its ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
    /// The value its source grouped it on.
    pub group_value: Option<String>,
    /// When the first of the events it was recorded for happened: of this firing, as a detection
    /// made again keeps the events of its first.
    pub first_event_at: Option<DateTime<Utc>>,
    /// A setup test's: never acted on.
    pub is_setup_test: bool,
}

/// What a decision job carries (`SecurityAutomaticResponseJobData`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecideJob {
    /// The project.
    pub project_id: Uuid,
    /// The policy that may act.
    pub policy_id: Uuid,
    /// The case the detection was recorded on.
    pub security_case_id: Uuid,
    /// The detection.
    pub security_detection_id: Uuid,
    /// The address it is about, as blocks are written.
    pub address: String,
    /// When the first of the events that made it happened.
    pub first_event_at: Option<DateTime<Utc>>,
}

impl DecideJob {
    /// What a job carries, read defensively: one written by an older version, or broken, names
    /// nothing (`readSecurityAutomaticResponseJobData`).
    pub fn read(value: &Value) -> Option<Self> {
        let record = value.as_object()?;
        let id = |key: &str| {
            record
                .get(key)
                .and_then(Value::as_str)
                .and_then(|id| Uuid::try_parse(id).ok())
        };
        let address = read_value(record.get("address")?.as_str()?)?.value;
        Some(Self {
            project_id: id("projectId")?,
            policy_id: id("securityAutomaticResponsePolicyId")?,
            security_case_id: id("securityCaseId")?,
            security_detection_id: id("securityDetectionId")?,
            address,
            first_event_at: record.get("firstEventAt").and_then(read_time),
        })
    }

    /// As the job carries it.
    pub fn to_json(&self) -> Value {
        json!({
            "projectId": self.project_id.to_string(),
            "securityAutomaticResponsePolicyId": self.policy_id.to_string(),
            "securityCaseId": self.security_case_id.to_string(),
            "securityDetectionId": self.security_detection_id.to_string(),
            "address": self.address,
            "firstEventAt": self
                .first_event_at
                .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        })
    }
}

fn read_time(value: &Value) -> Option<DateTime<Utc>> {
    let time = DateTime::parse_from_rfc3339(value.as_str()?).ok()?;
    Some(time.with_timezone(&Utc))
}

/// What a decision came to (`SecurityAutomaticResponseDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// What the policy did about the address.
    pub outcome: Outcome,
    /// The address.
    pub address: String,
    /// Whether the policy was in its trial run.
    pub is_trial_run: bool,
    /// How long its block lasts, or would have.
    pub duration: Option<BlockDuration>,
    /// Why, when a guardrail decided.
    pub detail: Option<String>,
    /// The record of what it did.
    pub action_id: Option<Uuid>,
    /// The run of its block.
    pub run_id: Option<Uuid>,
}

/// What starts a policy's block through the playbook engine: a one-step run of Block the address
/// with the policy's id (`SecurityPlaybookRunService.startOneStepRun`), which the playbooks' own
/// crate runs.
#[async_trait]
pub trait OneStepBlockStarter: Send + Sync {
    /// Starts the run, as OneUptime, and writes the policy's `record` of it with it: both of them
    /// or neither. The run's id.
    ///
    /// # Errors
    ///
    /// Why it could not start: refused, or not right now ([`DbError::is_refusal`]).
    async fn start(
        &self,
        request: OneStepBlock,
        record: Arc<dyn WritesWithRecord>,
    ) -> Result<Uuid, DbError>;
}

/// A policy's block, as its run is started.
#[derive(Debug, Clone, PartialEq)]
pub struct OneStepBlock {
    /// The case's project.
    pub project_id: Uuid,
    /// The case.
    pub security_case_id: Uuid,
    /// The policy.
    pub policy_id: Uuid,
    /// Its name, which its run goes by.
    pub policy_name: String,
    /// The step, as a playbook stores it.
    pub step: Value,
    /// What it acts on.
    pub targets: Vec<Value>,
}

/// Whether Security Events is switched off on this server: then no policy acts - nothing is
/// screened or decided, no block is made and no trial run counts what it would have done
/// (`SecurityEventsSwitch.isOff`). A read that fails reads as on.
pub async fn is_security_events_off(deps: &ExecutorDeps) -> bool {
    ServerProducts::from_env(deps.service.clone(), deps.env.as_ref(), &mut Vec::new())
        .off_reason_of_server_work(ProductKey::SecurityEvents)
        .await
        .is_some()
}

/// A policy as the screen and the decision read it.
#[derive(Debug, Clone)]
struct PolicyRow {
    id: Uuid,
    name: Option<String>,
    mode: Option<String>,
    turned_on_at: Option<DateTime<Utc>>,
    turned_on_by_user_id: Option<Uuid>,
    definition: PolicyDefinition,
}

impl PolicyRow {
    fn is_trial_run(&self) -> bool {
        self.mode.as_deref() == Some("TrialRun")
    }

    /// What its record and its cases call it.
    fn display_name(&self) -> String {
        let name = self.name.as_deref().map(str::trim);
        name.filter(|name| !name.is_empty())
            .unwrap_or(self.definition.name.as_str())
            .trim()
            .to_string()
    }
}

fn policy_of(row: &sqlx::postgres::PgRow) -> Result<PolicyRow, sqlx::Error> {
    let kind: Option<String> = row.try_get("kind")?;
    let name: Option<String> = row.try_get("name")?;
    let block_action: Option<String> = row.try_get("blockAction")?;
    let duration: Option<String> = row.try_get("duration")?;
    let match_conditions: Option<Value> = row.try_get("matchConditions")?;
    Ok(PolicyRow {
        id: row.try_get("_id")?,
        mode: row.try_get("mode")?,
        turned_on_at: row.try_get("turnedOnAt")?,
        turned_on_by_user_id: row.try_get("turnedOnByUserId")?,
        definition: read_definition(
            kind.as_deref(),
            name.as_deref(),
            block_action.as_deref(),
            duration.as_deref(),
            match_conditions.as_ref(),
        ),
        name,
    })
}

const POLICY_COLUMNS: &str = r#""_id", "kind", "name", "mode", "blockAction", "duration",
    "matchConditions", "turnedOnAt", "turnedOnByUserId""#;

/// The project's policies in their trial run or on (`findActivePolicies`), read as OneUptime.
async fn active_policies(pool: &PgPool, project_id: Uuid) -> Result<Vec<PolicyRow>, sqlx::Error> {
    let sql = format!(
        r#"SELECT {POLICY_COLUMNS} FROM "SecurityAutomaticResponsePolicy"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "mode" IN ('TrialRun', 'On')
           LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(ACTIVE_POLICIES_LIMIT)
        .fetch_all(pool)
        .await?;
    rows.iter().map(policy_of).collect()
}

/// A project's policies in their trial run or on, as its detections are recorded.
#[derive(Debug, Default)]
pub(crate) struct ActivePolicies(Vec<PolicyRow>);

impl ActivePolicies {
    /// # Errors
    ///
    /// When they could not be read: no policy would act on a detection recorded without them.
    pub(crate) async fn read(deps: &ExecutorDeps, project_id: Uuid) -> Result<Self, String> {
        if is_security_events_off(deps).await {
            return Ok(Self::default());
        }
        let policies = active_policies(&deps.pool, project_id).await;
        policies
            .map(Self)
            .map_err(|error| format!("The automatic response policies could not be read: {error}"))
    }

    /// The decisions to make about a detection that is recorded `now`: one for each policy that may
    /// act on it (`SecurityAutomaticResponse.screen`). What the policy matches is looked at here, on
    /// the facts the detection is recorded with; the job reads the rest. A policy decides about an
    /// address once a minute, however many detections of the address arrive in it: a decision of
    /// the minute that still waits keeps its place, and another adds nothing.
    pub(crate) fn decisions_about(
        &self,
        project_id: Uuid,
        detection: &RecordedDetection,
        now: DateTime<Utc>,
    ) -> Vec<EnqueueJob> {
        let minute = now.timestamp().div_euclid(60);
        let rule = detection.detection_rule_id.map(|id| id.to_string());
        let facts = DetectionFacts {
            source: &detection.source,
            detection_rule_id: rule.as_deref(),
            mitre_techniques: &detection.mitre_techniques,
            group_value: detection.group_value.as_deref(),
            outcomes: None,
            is_threat_intel_listed: is_listed_by_threat_intel_detection(&detection.source),
            principal_addresses: None,
            is_setup_test: detection.is_setup_test,
        };
        let decide = |policy: &PolicyRow| {
            // What only the job can read - outcomes so far, the project's feeds - is left to it.
            let mut matches = policy.definition.matches.clone();
            matches.requires_every_request_turned_away = false;
            let address = match_detection(&matches, &facts).ok()?;
            let key = format!(
                "security-automatic-response-{}-{address}-{minute}",
                policy.id
            );
            let decision = DecideJob {
                project_id,
                policy_id: policy.id,
                security_case_id: detection.security_case_id,
                security_detection_id: detection.security_detection_id,
                address,
                first_event_at: detection.first_event_at,
            };
            let mut job = follow_up(DECIDE_JOB, decision.to_json());
            job.idempotency_key = Some(key);
            Some(job)
        };
        self.0.iter().filter_map(decide).collect()
    }
}

/// What a project protects, as the worker reads it: OneUptime Cloud's probe addresses
/// (`IP_WHITELIST`), OneUptime's own host (`HOST`) and the host status pages point their DNS at
/// (`STATUS_PAGE_CNAME_RECORD`) among it, as the server's own reader holds them.
pub fn worker_protected_addresses(deps: &ExecutorDeps) -> ProtectedAddresses {
    ProtectedAddresses::new(
        deps.pool.clone(),
        deps.env.get_non_empty("IP_WHITELIST").unwrap_or_default(),
        ou_http_kit::ssrf::SsrfPolicy::default(),
    )
    .with_oneuptime_hosts(
        deps.env.get_non_empty("HOST").unwrap_or_default(),
        deps.env
            .get_non_empty("STATUS_PAGE_CNAME_RECORD")
            .unwrap_or_default(),
    )
}

/// What a decision reads and writes with.
pub struct DecideDeps<'a> {
    /// The worker's.
    pub deps: &'a ExecutorDeps,
    /// What a project protects.
    pub protected: &'a ProtectedAddresses,
    /// What starts a policy's block.
    pub starter: &'a dyn OneStepBlockStarter,
    /// Whether another try follows soon: what a check could not read is asked for again then,
    /// before the address counts as one it cannot tell about.
    pub asks_again: bool,
}

/// Why a decision was not made. It is made again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotDecided {
    /// The project's other decisions come first: it is to look again in a moment.
    NotItsTurn,
    /// Something it needs could not be read or written.
    Failed(String),
}

impl std::fmt::Debug for DecideDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecideDeps").finish_non_exhaustive()
    }
}

/// A decision: under the project's lock, every guardrail in order, then what the policy does.
/// `None` when there was nothing to decide - the policy is off now, the address is blocked
/// already or was decided about lately, the case was closed meanwhile, or the detection is not the
/// policy's after all (`SecurityAutomaticResponse.decide`).
///
/// # Errors
///
/// The project's lock was not to be had, or what the decision reads or records could not be.
pub async fn decide(
    with: &DecideDeps<'_>,
    job: &DecideJob,
) -> Result<Option<Decision>, NotDecided> {
    // Switched off since the detection was screened: nothing is decided.
    if is_security_events_off(with.deps).await {
        return Ok(None);
    }
    let semaphore = Semaphore::from_backend(with.deps.valkey.as_deref());
    let mut request = LockRequest::new("SecurityAutomaticResponse", job.project_id.to_string());
    request.lock_timeout = Some(DECIDE_TIMEOUT);
    request.acquire_timeout = Some(LONGEST_WAIT);
    let held = semaphore.lock(request).await.map_err(|error| match error {
        SemaphoreError::Timeout { .. } => NotDecided::NotItsTurn,
        error => NotDecided::Failed(format!("The project's lock could not be taken: {error}")),
    })?;
    // Switched off while the decision waited for the project's lock: nothing is decided.
    let decided = if is_security_events_off(with.deps).await {
        Ok(None)
    } else {
        decide_locked(with, job).await
    };
    if let Err(error) = semaphore.release(&held).await {
        tracing::warn!(project_id = %job.project_id, %error, "SecurityAutomaticResponse: could not give back the project's lock; it runs out by itself");
    }
    decided.map_err(NotDecided::Failed)
}

/// Says on the case that a decision could not be made, for `why`, and that a person has to look at
/// the address: no other try follows.
pub async fn leave_to_a_person(deps: &ExecutorDeps, job: &DecideJob, why: &str) {
    tracing::error!(project_id = %job.project_id, policy_id = %job.policy_id, address = %job.address, "SecurityAutomaticResponse: the policy could not decide about the address: {why}");
    let policy = match read_policy(&deps.pool, job.project_id, job.policy_id).await {
        Ok(Some(policy)) if is_active_mode(policy.mode.as_deref()) => Some(policy),
        // It would not act any more.
        Ok(_) => return,
        Err(_) => None,
    };
    let name = policy.as_ref().map(PolicyRow::display_name);
    let line = spared_markdown(
        &job.address,
        name.as_deref().unwrap_or("automatic response"),
        &describe_undecided(&job.address),
        policy.is_some_and(|policy| policy.is_trial_run()),
    );
    write_timeline(
        deps,
        job.project_id,
        job.security_case_id,
        &line,
        YELLOW_500,
    )
    .await;
}

/// What a case says of an address no decision could be made about.
fn describe_undecided(address: &str) -> String {
    format!("OneUptime tried several times and could not read or write what the decision needs. Look at {address} yourself, and block it from this case if it should be.")
}

/// The detection as a decision reads it.
struct DetectionRow {
    title: Option<String>,
    source: Option<String>,
    detection_rule_id: Option<Uuid>,
    mitre_techniques: Vec<String>,
    group_value: Option<String>,
    matched: Option<MatchedEvents>,
    first_seen_at: Option<DateTime<Utc>>,
    security_case_id: Option<Uuid>,
    /// Its case was closed or deleted since: a person has decided about it.
    is_case_over: bool,
}

async fn read_policy(
    pool: &PgPool,
    project_id: Uuid,
    policy_id: Uuid,
) -> Result<Option<PolicyRow>, String> {
    let sql = format!(
        r#"SELECT {POLICY_COLUMNS} FROM "SecurityAutomaticResponsePolicy"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(policy_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?;
    row.as_ref()
        .map(policy_of)
        .transpose()
        .map_err(|error| error.to_string())
}

async fn read_detection(
    pool: &PgPool,
    project_id: Uuid,
    detection_id: Uuid,
) -> Result<Option<DetectionRow>, String> {
    let row = sqlx::query(
        r#"SELECT d."title", d."source", d."detectionRuleId", d."mitreTechniques",
                  d."groupValue", d."matchedEvents", d."firstSeenAt", d."securityCaseId",
                  EXISTS (SELECT 1 FROM "SecurityCase" c
                          WHERE c."_id" = d."securityCaseId"
                            AND (c."closedAt" IS NOT NULL OR c."deletedAt" IS NOT NULL)
                  ) AS "isCaseOver"
           FROM "SecurityDetection" d
           WHERE d."_id" = $1 AND d."projectId" = $2 AND d."deletedAt" IS NULL"#,
    )
    .bind(detection_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(row) = row else {
        return Ok(None);
    };
    let read = || -> Result<DetectionRow, sqlx::Error> {
        let techniques: Option<Value> = row.try_get("mitreTechniques")?;
        let matched: Option<Value> = row.try_get("matchedEvents")?;
        Ok(DetectionRow {
            title: row.try_get("title")?,
            source: row.try_get("source")?,
            detection_rule_id: row.try_get("detectionRuleId")?,
            mitre_techniques: techniques
                .as_ref()
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            group_value: row.try_get("groupValue")?,
            matched: read_matched_events(matched.as_ref()),
            first_seen_at: row.try_get("firstSeenAt")?,
            security_case_id: row.try_get("securityCaseId")?,
            is_case_over: row.try_get("isCaseOver")?,
        })
    };
    read().map(Some).map_err(|error| error.to_string())
}

/// The verified client addresses of a detection's kept events, as blocks are written
/// (`getPrincipalAddresses`).
pub fn principal_addresses(matched: Option<&MatchedEvents>) -> Vec<String> {
    let mut addresses: Vec<String> = Vec::new();
    for event in matched
        .map(|matched| matched.events.as_slice())
        .unwrap_or_default()
    {
        let read = event
            .get("principalIp")
            .and_then(Value::as_str)
            .and_then(read_value);
        if let Some(read) = read {
            if !addresses.contains(&read.value) {
                addresses.push(read.value);
            }
        }
    }
    addresses
}

/// When the address's first request of the detection happened: the earliest event the detection
/// kept, or - when it kept none - when it was first seen (`getFirstRequestAt`).
pub fn first_request_at(
    matched: Option<&MatchedEvents>,
    first_seen_at: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    first_event_at(matched).or(first_seen_at)
}

/// When the first of the events a detection kept happened.
pub fn first_event_at(matched: Option<&MatchedEvents>) -> Option<DateTime<Utc>> {
    let events = matched?.events.iter();
    events
        .filter_map(|event| event.get("time").and_then(read_time))
        .min()
}

/// Whether every event a detection kept is a sign-in.
fn is_about_sign_ins(matched: Option<&MatchedEvents>) -> bool {
    let class = |event: &Map<String, Value>| {
        event.get("className").and_then(Value::as_str) == Some(AUTHENTICATION)
    };
    matched.is_some_and(|matched| !matched.events.is_empty() && matched.events.iter().all(class))
}

/// Why a policy left an address for a person: its requests came through a proxy the project
/// trusts only because it is private (`UnvouchedForwarding`): the first such proxy from the
/// server out, or `""` when the event cannot say which proxies it came through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnvouchedForwarding {
    /// The proxy.
    pub hop: String,
}

/// Whether an event's address came through a proxy the project does not vouch for, read with its
/// trusted proxies as they are now (`readUnvouchedForwarding`).
pub fn read_unvouched_forwarding(
    attributes: &Map<String, Value>,
    proxies: &TrustedProxies,
) -> Option<UnvouchedForwarding> {
    if read_client_address_trust(attributes) != Some(ClientAddressTrust::TrustedProxy) {
        return None;
    }
    let forwarded_by = read_forwarded_by(attributes);
    for hop in forwarded_by.iter().rev() {
        if !is_vouched_proxy(hop, Some(proxies)) {
            return Some(UnvouchedForwarding { hop: hop.clone() });
        }
    }
    if forwarded_by.is_empty() || forwarded_by.len() >= MAX_FORWARDED_BY {
        return Some(UnvouchedForwarding { hop: String::new() });
    }
    None
}

/// Whether an event the detection kept names the address as a client that came through a proxy
/// the project does not vouch for: the first one it finds. A detection that kept no events cannot
/// say how its address was read, and is answered as one whose proxies OneUptime cannot name
/// (`SecurityAutomaticResponse.findUnvouchedForwarding`).
///
/// # Errors
///
/// When it came through a proxy the project may well vouch for: not all of its proxies could be
/// read.
async fn find_unvouched_forwarding(
    deps: &ExecutorDeps,
    project_id: Uuid,
    address: &str,
    matched: Option<&MatchedEvents>,
) -> Result<Option<UnvouchedForwarding>, String> {
    let kept = matched
        .map(|matched| matched.events.as_slice())
        .unwrap_or_default();
    if kept.is_empty() {
        return Ok(Some(UnvouchedForwarding { hop: String::new() }));
    }
    let empty = Map::new();
    let attributes_of = |event: &Map<String, Value>| -> Map<String, Value> {
        event
            .get("attributes")
            .and_then(Value::as_object)
            .unwrap_or(&empty)
            .clone()
    };
    // Only an address a trusted proxy forwarded came through one: the rest need no reading.
    let forwarded: Vec<Map<String, Value>> = kept
        .iter()
        .filter(|event| {
            event
                .get("principalIp")
                .and_then(Value::as_str)
                .and_then(read_value)
                .is_some_and(|read| read.value == address)
        })
        .map(attributes_of)
        .filter(|attributes| {
            read_client_address_trust(attributes) == Some(ClientAddressTrust::TrustedProxy)
        })
        .collect();
    if forwarded.is_empty() {
        return Ok(None);
    }
    let (proxies, is_complete) = read_trusted_proxies(deps, project_id).await;
    let unvouched = forwarded
        .iter()
        .find_map(|attributes| read_unvouched_forwarding(attributes, &proxies));
    if unvouched.is_some() && !is_complete {
        return Err("The project's trusted proxies could not be read.".to_string());
    }
    Ok(unvouched)
}

/// What a case says of an address when the project's proxies could not be read.
fn unread_proxies_message(value: &str) -> String {
    format!("OneUptime could not read the project's trusted proxies just now, so it cannot tell whether {value} is the client's own words. It is left for a person.")
}

/// What a case says of an address when the project's threat intel could not be read.
fn unread_threat_intel_message(value: &str) -> String {
    format!("OneUptime could not read the project's threat intel just now, so it cannot tell whether it lists {value}. It is left for a person.")
}

/// Why a policy left an address for a person because of a proxy (`describeAutomaticResponseUnvouched`).
pub fn describe_unvouched(value: &str, forwarding: &UnvouchedForwarding) -> String {
    if forwarding.hop.is_empty() {
        return format!("{value} came through proxies OneUptime can't name, so it can't tell whether one passed on the X-Forwarded-For the client wrote. An address is blocked automatically only when every proxy it came through is listed under Trusted Proxies or is one of your load balancers.");
    }
    let hop = &forwarding.hop;
    format!("{value} came through {hop}, a private address you haven't listed as a proxy. A TCP proxy there would pass on the X-Forwarded-For the client wrote, so {value} may be the client's own words. If {hop} is your HTTP proxy, add it to Trusted Proxies, and automatic response can act on what it forwards.")
}

/// Who a signed-in check found, as a policy's record says it (`describeAutomaticResponseSignedIn`).
pub fn describe_signed_in(value: &str, users: &[SignedInUser]) -> String {
    let names = |source: SignedInSource| -> Vec<String> {
        users
            .iter()
            .filter(|user| user.source == source)
            .map(|user| user.name.clone())
            .collect()
    };
    let from_requests = names(SignedInSource::Requests);
    let from_sign_ins = names(SignedInSource::IdentityProvider);
    let mut parts: Vec<String> = Vec::new();
    if !from_requests.is_empty() {
        parts.push(format!(
            "{} on your app's requests",
            describe_signed_in_user_names(&from_requests)
        ));
    }
    if !from_sign_ins.is_empty() {
        parts.push(format!(
            "{} signing in through your identity provider",
            describe_signed_in_user_names(&from_sign_ins)
        ));
    }
    format!("A signed-in user used {value} in the last 30 days: {}. An address someone signed in uses, such as an office's or a customer's, is never blocked automatically.", parts.join(", and "))
}

/// Why a policy blocked an address although OneUptime could not tell who uses it.
fn describe_guessed(value: &str, guessed: &[SignedInUser]) -> String {
    let names: Vec<String> = guessed.iter().map(|user| user.name.clone()).collect();
    format!(
        "A sign-in from {value} worked after failed ones ({}), so the policy blocks it, though OneUptime could not tell whether a signed-in user used it before.",
        describe_signed_in_user_names(&names)
    )
}

/// What protects an address, as a policy's record and the case say it: the record that protects
/// it is never named, as everyone who reads playbooks reads the record - the address is said to
/// be one of the project's own (`describeAutomaticResponseProtection`).
pub fn describe_policy_protection(value: &str, protection: &AddressProtection) -> String {
    let mut told = protection.clone();
    if told.source.is_record_source() {
        told.name = String::new();
        told.kind = None;
        told.location = None;
        told.record_id = None;
    }
    describe_protection(value, &told)
}

/// What a decision stopped at the project's hourly limit says on its record
/// (`describeAutomaticResponseLimit`).
pub fn describe_limit(limit: i64, is_trial_run: bool) -> String {
    if is_trial_run {
        format!(
            "The project's policies would have reached its limit of {} an hour.",
            describe_block_count(limit)
        )
    } else {
        format!(
            "The project's policies reached its limit of {} an hour.",
            describe_block_count(limit)
        )
    }
}

/// The step a policy's block is: Block the address, as the policy says and for the ladder's
/// length, with nobody's approval to wait for - the project turned the policy on, and the step
/// says who and when (`buildAutomaticResponseStep`).
pub fn automatic_response_step(
    block_action: &str,
    duration: BlockDuration,
    turned_on_by_user_id: Option<Uuid>,
    turned_on_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Value {
    let mut approval_turned_off = Map::new();
    if let Some(user) = turned_on_by_user_id {
        approval_turned_off.insert("byUserId".to_string(), json!(user.to_string()));
    }
    approval_turned_off.insert(
        "at".to_string(),
        json!(turned_on_at
            .unwrap_or(now)
            .to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    json!({
        "id": Uuid::new_v4().to_string(),
        "action": BLOCK_ADDRESS,
        "config": { "blockAction": block_action, "duration": duration.as_str() },
        "requiresApproval": false,
        "continueOnFailure": false,
        "onlyIfThreatIntelMatched": false,
        "approvalTurnedOff": Value::Object(approval_turned_off),
    })
}

/// What a project's check of a value finds, as the blocklist's one way in finds it for
/// OneUptime's own block (`SecurityBlockService.check`): the value as a block keeps it, or why
/// it cannot be one; the active block that covers it; what protects it.
#[derive(Debug, Clone)]
pub struct BlockCheck {
    /// The value as a block keeps it.
    pub value: Option<IndicatorValue>,
    /// Why it cannot be blocked.
    pub problem: Option<String>,
    /// Whether an active block covers it where it would be enforced.
    pub is_covered: bool,
    /// What protects it.
    pub protection: Option<ProtectionCheck>,
}

/// [`BlockCheck`] of `value` in `project_id`, as OneUptime (`SecurityBlockService.check` with
/// `isRoot`): never past the largest range.
///
/// # Errors
///
/// The blocklist cannot be read.
pub async fn check_block(
    deps: &ExecutorDeps,
    protected: &ProtectedAddresses,
    project_id: Uuid,
    value: &str,
    now: DateTime<Utc>,
) -> Result<BlockCheck, String> {
    let read = read_indicator(value.trim());
    let problem = checked_value(Some(value), false).err();
    let (Some(read), None) = (read.clone(), problem.as_ref()) else {
        return Ok(BlockCheck {
            value: read,
            problem,
            is_covered: false,
            protection: None,
        });
    };
    let reach = reach_of(Some(read.indicator_type.as_str()), None);
    let covering =
        find_covering_block_row(&deps.service, &project_id.to_string(), &read, reach, now)
            .await
            .map_err(|error| error.to_string())?;
    let protection = match read.block.as_ref() {
        Some(block) => protected.find_protection(project_id, block).await,
        None => protected.find_indicator_protection(project_id, &read).await,
    };
    Ok(BlockCheck {
        value: Some(read),
        problem: None,
        is_covered: covering.is_some(),
        protection: Some(protection),
    })
}

/// Whether a block of the address is on its way on the case already: a one-step run of Block
/// the address on it, waiting for its approval or running. The policy leaves the address to that
/// run (`SecurityAutomaticResponse.isBlockOnItsWay`).
async fn is_block_on_its_way(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    address: &str,
) -> Result<bool, String> {
    let rows = sqlx::query(
        r#"SELECT "steps", "stepResults" FROM "SecurityPlaybookRun"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
             AND "securityPlaybookId" IS NULL
             AND "status" IN ('Queued', 'Running', 'Waiting for Approval', 'Waiting for OneUptime AI')
           LIMIT 100"#,
    )
    .bind(project_id)
    .bind(case_id)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let key_of = |value: &str| {
        read_value(value).map_or_else(|| value.trim().to_lowercase(), |read| read.value)
    };
    let wanted = key_of(address);
    Ok(rows.iter().any(|row| {
        let steps: Option<Value> = row.try_get("steps").unwrap_or(None);
        let results: Option<Value> = row.try_get("stepResults").unwrap_or(None);
        let Some(Value::Array(steps)) = steps else {
            return false;
        };
        let [only] = steps.as_slice() else {
            return false;
        };
        if only.get("action").and_then(Value::as_str) != Some(BLOCK_ADDRESS) {
            return false;
        }
        // The values its step's targets name.
        results
            .as_ref()
            .and_then(Value::as_array)
            .and_then(|results| results.first())
            .and_then(|first| first.get("targets"))
            .and_then(Value::as_array)
            .is_some_and(|targets| {
                targets.iter().any(|target| {
                    target
                        .get("value")
                        .and_then(Value::as_str)
                        .is_some_and(|value| key_of(value) == wanted)
                })
            })
    }))
}

/// Whether the project's threat intel lists an address right now
/// (`SecurityAutomaticResponse.isListedByThreatIntel`).
///
/// # Errors
///
/// When it cannot be read.
async fn is_listed_by_threat_intel(
    deps: &ExecutorDeps,
    project_id: Uuid,
    address: &str,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let clickhouse = deps.clickhouse.as_ref().ok_or("There is no ClickHouse.")?;
    let addresses = [address.trim().to_lowercase()];
    let listed =
        find_active_indicators_by_values(clickhouse, &project_id.to_string(), &addresses, now)
            .await;
    listed
        .map(|indicators| !indicators.is_empty())
        .map_err(|error| error.to_string())
}

/// When a policy acted on an address, the first request it was about, and how long its block was
/// to last.
type EarlierAction = (DateTime<Utc>, Option<DateTime<Utc>>, Option<String>);

/// When the project's policies acted on the address in the window, each from the first request it
/// was about to the end of its block: a password guessed meanwhile is no sign-in of somebody who
/// works from there. A block that was lifted, by a person or on doubt, was wrong, and is left out.
async fn earlier_actions(
    pool: &PgPool,
    project_id: Uuid,
    address: &str,
    (since, until): (DateTime<Utc>, DateTime<Utc>),
) -> Result<Vec<(DateTime<Utc>, DateTime<Utc>)>, String> {
    let left = [
        Outcome::StoppedAtLimit,
        Outcome::Failed,
        Outcome::SparedCannotTell,
    ];
    let outcomes: Vec<String> = ACTED_OUTCOMES
        .iter()
        .copied()
        .chain(left.iter().map(|outcome| outcome.as_str()))
        .map(str::to_string)
        .collect();
    let rows: Vec<EarlierAction> = sqlx::query_as(
        r#"SELECT a."createdAt", a."firstRequestAt", a."duration"
           FROM "SecurityAutomaticResponseAction" a
           LEFT JOIN "SecurityBlock" b ON b."_id" = a."securityBlockId"
           WHERE a."projectId" = $1 AND a."value" = $2 AND a."outcome" = ANY($3)
             AND a."createdAt" >= $4 AND a."createdAt" < $5 AND a."doubtSeenAt" IS NULL
             AND b."state" IS DISTINCT FROM $6 AND a."deletedAt" IS NULL
           ORDER BY a."createdAt" DESC
           LIMIT $7"#,
    )
    .bind(project_id)
    .bind(address)
    .bind(&outcomes)
    .bind(since)
    .bind(until)
    .bind(STATE_LIFTED)
    .bind(EARLIER_ACTIONS_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let span = |(created, first, duration): EarlierAction| {
        // A detection made again and again keeps the time of its first.
        let hour_before = created - Duration::hours(1);
        let from = first.map_or(hour_before, |first| first.max(hour_before));
        let duration = duration.as_deref().and_then(BlockDuration::from_name);
        let length = duration.unwrap_or(BlockDuration::OneHour).in_ms();
        let to = length.map_or(until, |ms| created + Duration::milliseconds(ms));
        (from, to.min(until))
    };
    Ok(rows.into_iter().map(span).collect())
}

/// Whether the policy decided about the address lately, so it is left as it is: a block it made,
/// or would have made, still in force; an address a guardrail spared within the hour (ten minutes
/// when it could not tell, or the block failed). A trial run and the policy on are told apart
/// (`SecurityAutomaticResponse.wasDecidedLately`).
async fn was_decided_lately(
    pool: &PgPool,
    policy_id: Uuid,
    address: &str,
    is_trial_run: bool,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let latest = sqlx::query(
        r#"SELECT "createdAt", "outcome", "duration" FROM "SecurityAutomaticResponseAction"
           WHERE "securityAutomaticResponsePolicyId" = $1 AND "value" = $2
             AND "isTrialRun" = $3 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(policy_id)
    .bind(address)
    .bind(is_trial_run)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(latest) = latest else {
        return Ok(false);
    };
    let created: Option<DateTime<Utc>> = latest.try_get("createdAt").unwrap_or(None);
    let Some(created) = created else {
        return Ok(false);
    };
    let outcome: Option<String> = latest.try_get("outcome").unwrap_or(None);
    let duration: Option<String> = latest.try_get("duration").unwrap_or(None);
    let age = (now - created).num_milliseconds();
    if is_acted_outcome(outcome.as_deref()) {
        return Ok(age < BlockDuration::in_ms_or_a_day(duration.as_deref()));
    }
    if outcome.as_deref() == Some(Outcome::Failed.as_str())
        || outcome.as_deref() == Some(Outcome::SparedCannotTell.as_str())
    {
        return Ok(age < CANNOT_TELL_AGAIN_AFTER_MS);
    }
    Ok(age < SPARED_AGAIN_AFTER_MS)
}

/// The automatic blocks of the last hour the limit counts: the project's policies' blocks, and -
/// for a policy in its trial run - the blocks it would have made too, as if it were on
/// (`SecurityAutomaticResponse.countBlocksThisHour`).
///
/// # Errors
///
/// The records cannot be read.
pub async fn count_blocks_this_hour(
    pool: &PgPool,
    project_id: Uuid,
    policy_id: Uuid,
    is_trial_run: bool,
    now: DateTime<Utc>,
) -> Result<i64, String> {
    let since = now - Duration::milliseconds(LIMIT_WINDOW_IN_MS);
    let acted: Vec<String> = ACTED_OUTCOMES
        .iter()
        .map(|outcome| (*outcome).to_string())
        .collect();
    let live: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityAutomaticResponseAction"
           WHERE "projectId" = $1 AND "isTrialRun" = FALSE AND "outcome" = ANY($2)
             AND "createdAt" >= $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&acted)
    .bind(since)
    .fetch_one(pool)
    .await
    .map_err(|error| error.to_string())?;
    if !is_trial_run {
        return Ok(live);
    }
    let would_have: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityAutomaticResponseAction"
           WHERE "securityAutomaticResponsePolicyId" = $1 AND "isTrialRun" = TRUE
             AND "outcome" = ANY($2) AND "createdAt" >= $3 AND "deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .bind(&acted)
    .bind(since)
    .fetch_one(pool)
    .await
    .map_err(|error| error.to_string())?;
    Ok(live + would_have)
}

/// Whether the project's security owners were paged about the limit in the last hour
/// (`SecurityAutomaticResponse.wasPagedThisHour`).
///
/// # Errors
///
/// The records cannot be read.
pub async fn was_paged_this_hour(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let since = now - Duration::milliseconds(LIMIT_WINDOW_IN_MS);
    let paged: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityAutomaticResponseAction"
           WHERE "projectId" = $1 AND "outcome" = 'StoppedAtLimit' AND "isTrialRun" = FALSE
             AND "pagedAt" >= $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(since)
    .fetch_one(pool)
    .await
    .map_err(|error| error.to_string())?;
    Ok(paged > 0)
}

/// The hourly limit of automatic blocks the project is held to: its own, or 50
/// (`SecurityAutomaticResponseLimit.read`). Read afresh for every decision.
///
/// # Errors
///
/// The project cannot be read.
pub async fn read_limit(pool: &PgPool, project_id: Uuid) -> Result<i64, String> {
    let limit: Option<Option<i32>> = sqlx::query_scalar(
        r#"SELECT "securityAutomaticResponseMaxBlocksPerHour" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    Ok(read_hourly_limit(limit.flatten().map(Value::from).as_ref()))
}

/// The page at the limit: the project's security owners are paged about `policy_name` leaving
/// `address` alone (`SecurityAutomaticResponse.pageAtLimit`). Whether anyone was. While nobody can
/// be, each address asks for the page again: all of them within an hour about one alert.
async fn page_at_limit(
    deps: &ExecutorDeps,
    project_id: Uuid,
    policy_name: &str,
    address: &str,
    limit: i64,
    now: DateTime<Utc>,
) -> bool {
    let count = describe_block_count(limit);
    let title = format!("Automatic response stopped at its limit of {count} an hour");
    let description = limit_page_description_markdown(policy_name, address, limit);
    let page = OwnersPage {
        title: &title,
        description_in_markdown: description.as_str(),
        known_by: LIMIT_ALERT,
        raised_since: now - Duration::milliseconds(LIMIT_WINDOW_IN_MS),
    };
    owners::page(deps, project_id, &page).await
}

/// One line on the case's timeline, as OneUptime. Never fails.
async fn write_timeline(
    deps: &ExecutorDeps,
    project_id: Uuid,
    case_id: Uuid,
    markdown: &MarkdownText,
    color: &str,
) {
    create_security_case_feed_item(
        &deps.service,
        &SecurityCaseFeedItem {
            project_id: &project_id.to_string(),
            security_case_id: &case_id.to_string(),
            feed_info_in_markdown: markdown.as_str(),
            event_type: EVENT_RESPONSE_ACTION,
            more_information_in_markdown: None,
            display_color: Some(color),
            user_id: None,
            posted_at: None,
        },
    )
    .await;
}

/// What one decision records (`record`).
struct ActionRecord<'a> {
    outcome: Outcome,
    duration: Option<BlockDuration>,
    prior_block_count: Option<i64>,
    detail: Option<&'a str>,
}

/// The decision about one address of one detection, as it reads its facts.
struct Deciding<'a> {
    with: &'a DecideDeps<'a>,
    job: &'a DecideJob,
    policy: &'a PolicyRow,
    policy_name: String,
    is_trial_run: bool,
    case_id: Uuid,
    detection_title: String,
    first_request_at: Option<DateTime<Utc>>,
    address: String,
}

impl Deciding<'_> {
    /// What the policy did about the address, as its record keeps it.
    fn action_row(&self, record: &ActionRecord<'_>) -> PgRow {
        let mut data = PgRow::new();
        data.insert(
            "projectId".to_string(),
            json!(self.job.project_id.to_string()),
        );
        data.insert(
            "securityAutomaticResponsePolicyId".to_string(),
            json!(self.policy.id.to_string()),
        );
        data.insert(
            "policyName".to_string(),
            json!(self.policy_name.chars().take(100).collect::<String>()),
        );
        data.insert(
            "securityCaseId".to_string(),
            json!(self.case_id.to_string()),
        );
        data.insert("value".to_string(), json!(self.address));
        data.insert("outcome".to_string(), json!(record.outcome.as_str()));
        data.insert("isTrialRun".to_string(), json!(self.is_trial_run));
        data.insert(
            "blockAction".to_string(),
            json!(self.policy.definition.block_action),
        );
        data.insert(
            "detectionTitle".to_string(),
            json!(self.detection_title.chars().take(100).collect::<String>()),
        );
        if let Some(at) = self.first_request_at {
            data.insert(
                "firstRequestAt".to_string(),
                json!(at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        if let Some(duration) = record.duration {
            data.insert("duration".to_string(), json!(duration.as_str()));
        }
        if let Some(count) = record.prior_block_count {
            data.insert("priorBlockCount".to_string(), json!(count));
        }
        if let Some(detail) = record.detail {
            data.insert("detail".to_string(), json!(detail));
        }
        data
    }

    /// Records what the policy did about the address, as OneUptime: the model gives no role a
    /// write.
    async fn record(&self, record: ActionRecord<'_>) -> Result<Uuid, String> {
        let table = find_table("SecurityAutomaticResponseAction")
            .ok_or("Unknown table: SecurityAutomaticResponseAction")?;
        let data = self.action_row(&record);
        let created = self
            .with
            .deps
            .service
            .create(table, data, &InteractionProps::root(), Vec::new())
            .await
            .map_err(|error| error.to_string())?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::try_parse(id).ok())
            .ok_or_else(|| "The decision was recorded without an id.".to_string())
    }

    /// Writes on its record that the project's owners were paged about the address.
    async fn note_paged(&self, action_id: Uuid, now: DateTime<Utc>) -> Result<(), String> {
        let table = find_table("SecurityAutomaticResponseAction")
            .ok_or("Unknown table: SecurityAutomaticResponseAction")?;
        let mut data = PgRow::new();
        data.insert(
            "pagedAt".to_string(),
            json!(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        self.with
            .deps
            .service
            .update_one_by_id(table, action_id, data, None, &InteractionProps::root())
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn decision(&self, outcome: Outcome, duration: Option<BlockDuration>) -> Decision {
        Decision {
            outcome,
            address: self.address.clone(),
            is_trial_run: self.is_trial_run,
            duration,
            detail: None,
            action_id: None,
            run_id: None,
        }
    }

    /// A guardrail spared the address: recorded, and said on the case.
    async fn spare(&self, outcome: Outcome, detail: String) -> Result<Decision, String> {
        let action_id = self
            .record(ActionRecord {
                outcome,
                duration: None,
                prior_block_count: None,
                detail: Some(&detail),
            })
            .await?;
        let line = spared_markdown(&self.address, &self.policy_name, &detail, self.is_trial_run);
        write_timeline(
            self.with.deps,
            self.job.project_id,
            self.case_id,
            &line,
            GRAY_500,
        )
        .await;
        Ok(Decision {
            detail: Some(detail),
            action_id: Some(action_id),
            ..self.decision(outcome, None)
        })
    }

    /// Says on the case whose password was guessed from the address, when its block does not wait
    /// for what OneUptime cannot tell of it.
    async fn tell_of_guessed(&self, guessed: Option<&[SignedInUser]>) {
        let Some(guessed) = guessed else {
            return;
        };
        let line = guessed_markdown(&self.address, &self.policy_name, guessed);
        let project_id = self.job.project_id;
        write_timeline(self.with.deps, project_id, self.case_id, &line, YELLOW_500).await;
    }

    /// OneUptime could not tell about the address, since it could not read `what`: it is asked for
    /// again while another try follows soon, and the address is left to a person after that, as
    /// `detail` says.
    async fn could_not_read(
        &self,
        what: &str,
        error: &str,
        detail: String,
    ) -> Result<Decision, String> {
        if self.with.asks_again {
            return Err(format!("Could not read {what}: {error}"));
        }
        tracing::warn!(project_id = %self.job.project_id, policy = %self.policy.id, address = %self.address, error, "SecurityAutomaticResponse: could not read {what}, so the address is left to a person");
        self.spare(Outcome::SparedCannotTell, detail).await
    }
}

/// The record of a block, written with the block's run.
#[derive(Debug)]
struct BlockRecord {
    id: Uuid,
    row: PgRow,
}

impl BlockRecord {
    fn of(deciding: &Deciding<'_>, record: &ActionRecord<'_>) -> Self {
        let id = Uuid::new_v4();
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut row = deciding.action_row(record);
        row.insert("_id".to_string(), json!(id));
        row.insert("version".to_string(), json!(1));
        row.insert("createdAt".to_string(), json!(now));
        row.insert("updatedAt".to_string(), json!(now));
        row.insert(
            "createdByActorType".to_string(),
            json!(RecordActorType::System.as_str()),
        );
        Self { id, row }
    }
}

#[async_trait]
impl WritesWithRecord for BlockRecord {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        conn: &mut PgConnection,
        _before: &PgRow,
        run: &PgRow,
    ) -> Result<(), DbError> {
        let mut row = self.row.clone();
        row.insert(
            "securityPlaybookRunId".to_string(),
            json!(id_of(run, "_id")),
        );
        sqlx::query(
            r#"INSERT INTO "SecurityAutomaticResponseAction"
               SELECT * FROM jsonb_populate_record(NULL::"SecurityAutomaticResponseAction", $1)"#,
        )
        .bind(&*storable_json(&Value::Object(row)))
        .execute(conn)
        .await
        .map(|_| ())
        .map_err(|error| {
            let table = Some("SecurityAutomaticResponseAction");
            PostgresErrorTranslator::translate_sqlx(&error, table)
        })
    }
}

enum GuardrailVerdict {
    /// Nothing keeps the policy from acting. With those whose password was guessed from the
    /// address, when OneUptime cannot tell who else uses it.
    Proceed(Option<Vec<SignedInUser>>),
    Skip,
    Spared(Decision),
}

async fn check_automatic_response_guardrails(
    deciding: &Deciding<'_>,
    detection_matched: Option<&MatchedEvents>,
    now: DateTime<Utc>,
) -> Result<GuardrailVerdict, String> {
    let with = deciding.with;
    let deps = with.deps;
    let job = deciding.job;
    let address = &deciding.address;

    // Never a protected or own address, nor one blocked already.
    let check = check_block(deps, with.protected, job.project_id, address, now).await?;
    let Some(value) = check.value.as_ref().filter(|_| check.problem.is_none()) else {
        tracing::warn!(policy = %deciding.policy.id, %address, problem = ?check.problem, "SecurityAutomaticResponse: the policy found the address unblockable");
        return Ok(GuardrailVerdict::Skip);
    };
    if check.is_covered {
        return Ok(GuardrailVerdict::Skip);
    }
    // Nor one whose block is on its way on the case already.
    if is_block_on_its_way(&deps.pool, job.project_id, deciding.case_id, &value.value).await? {
        return Ok(GuardrailVerdict::Skip);
    }
    if let Some(protection) = check
        .protection
        .as_ref()
        .and_then(|found| found.protection.as_ref())
    {
        let detail = describe_policy_protection(address, protection);
        return Ok(GuardrailVerdict::Spared(
            deciding.spare(Outcome::SparedProtected, detail).await?,
        ));
    }
    if check
        .protection
        .as_ref()
        .is_some_and(|found| !found.unread_sources.is_empty())
    {
        let unread = check.protection.map(|found| found.unread_sources);
        let unread = format!("{:?}", unread.unwrap_or_default());
        return Ok(GuardrailVerdict::Spared(
            deciding
                .could_not_read("what is protected", &unread, check_failed_message(address))
                .await?,
        ));
    }

    // Never an address a proxy nothing vouches for forwarded: left for a person.
    match find_unvouched_forwarding(deps, job.project_id, address, detection_matched).await {
        Ok(None) => {}
        Ok(Some(unvouched)) => {
            let detail = describe_unvouched(address, &unvouched);
            return Ok(GuardrailVerdict::Spared(
                deciding
                    .spare(Outcome::SparedUnvouchedProxy, detail)
                    .await?,
            ));
        }
        Err(error) => {
            let detail = unread_proxies_message(address);
            return Ok(GuardrailVerdict::Spared(
                deciding
                    .could_not_read("the proxies", &error, detail)
                    .await?,
            ));
        }
    }

    // Never an address a signed-in user used in the last 30 days.
    let checked = match check_signed_in(deciding, detection_matched, now).await {
        Ok(checked) => checked,
        Err(error) => {
            let detail = read_failed_message(address);
            let left = deciding.could_not_read("who signed in from the address", &error, detail);
            return Ok(GuardrailVerdict::Spared(left.await?));
        }
    };
    let spared = match checked.check {
        SignedInCheck::None => return Ok(GuardrailVerdict::Proceed(None)),
        // The block of an address a password was guessed from does not wait for what OneUptime
        // cannot tell.
        SignedInCheck::CannotTell(_) if !checked.guessed.is_empty() => {
            return Ok(GuardrailVerdict::Proceed(Some(checked.guessed)));
        }
        SignedInCheck::SignedIn(users) => {
            let detail = describe_signed_in(address, &users);
            deciding.spare(Outcome::SparedSignedIn, detail).await?
        }
        SignedInCheck::CannotTell(reason) => {
            deciding.spare(Outcome::SparedCannotTell, reason).await?
        }
    };
    Ok(GuardrailVerdict::Spared(spared))
}

/// Whether a signed-in user used the address in the last 30 days: up to now, or, when the
/// detection is about sign-ins, up to the first of them, and whose sign-in from it ended them.
async fn check_signed_in(
    deciding: &Deciding<'_>,
    matched: Option<&MatchedEvents>,
    now: DateTime<Utc>,
) -> Result<AttackedCheck, String> {
    let deps = deciding.with.deps;
    let (job, address) = (deciding.job, &deciding.address);
    let clickhouse = deps.clickhouse.as_ref().ok_or("There is no ClickHouse.")?;
    let (proxies, is_complete) = read_trusted_proxies(deps, job.project_id).await;
    let reader = SignedInReader {
        pool: &deps.pool,
        clickhouse,
        encryption_secret: deps.service.encryption_secret(),
        proxies: &proxies,
    };
    let since = now - Duration::milliseconds(SIGNED_IN_ADDRESS_LOOKBACK_IN_MS);
    let began_at = job.first_event_at.or_else(|| first_event_at(matched));
    let checked = if let Some(began_at) = began_at.filter(|_| is_about_sign_ins(matched)) {
        let before = (since, began_at);
        let failed = FailedSignIns {
            began_at,
            earlier: earlier_actions(&deps.pool, job.project_id, address, before).await?,
        };
        let check = reader.check_attacked(job.project_id, address, (since, now), &failed);
        check.await?
    } else {
        let check = reader.check_for_decision(job.project_id, address, (since, now));
        AttackedCheck {
            check: check.await?,
            guessed: Vec::new(),
        }
    };
    // A proxy that could not be read may have forwarded a user whom a header only names now.
    if !is_complete && matches!(checked.check, SignedInCheck::CannotTell(_)) {
        return Err(PROXIES_NOT_READ.to_string());
    }
    Ok(checked)
}

async fn execute_automatic_block(
    deciding: &Deciding<'_>,
    outcome: Outcome,
    (duration, prior): (BlockDuration, i64),
    guessed: Option<&[SignedInUser]>,
    now: DateTime<Utc>,
) -> Result<Decision, String> {
    let with = deciding.with;
    let deps = with.deps;
    let job = deciding.job;
    let policy = deciding.policy;
    let definition = &policy.definition;

    let detail = guessed.map(|guessed| describe_guessed(&deciding.address, guessed));
    let record = ActionRecord {
        outcome,
        duration: Some(duration),
        prior_block_count: Some(prior),
        detail: detail.as_deref(),
    };
    // A trial run records what it would have done, and does nothing else.
    if deciding.is_trial_run {
        let action_id = deciding.record(record).await?;
        let line = trial_markdown(
            definition.block_action,
            &deciding.address,
            duration,
            &deciding.policy_name,
            prior,
        );
        write_timeline(deps, job.project_id, deciding.case_id, &line, INDIGO_500).await;
        deciding.tell_of_guessed(guessed).await;
        return Ok(Decision {
            detail,
            action_id: Some(action_id),
            ..deciding.decision(outcome, Some(duration))
        });
    }

    // On: the block, through the engine, as a person's block from a case is.
    let block = Arc::new(BlockRecord::of(deciding, &record));
    let request = OneStepBlock {
        project_id: job.project_id,
        security_case_id: deciding.case_id,
        policy_id: policy.id,
        policy_name: deciding.policy_name.clone(),
        step: automatic_response_step(
            definition.block_action,
            duration,
            policy.turned_on_by_user_id,
            policy.turned_on_at,
            now,
        ),
        targets: vec![json!({
            "type": "IP Address",
            "value": deciding.address,
            "reason": "Grouped On",
            "state": "Proposed",
        })],
    };
    let record_with_it = Arc::<BlockRecord>::clone(&block);
    match with.starter.start(request, record_with_it).await {
        Ok(run_id) => {
            let actions = "SecurityAutomaticResponseAction";
            deps.service.announce_insert(actions, &[block.id]).await;
            deciding.tell_of_guessed(guessed).await;
            Ok(Decision {
                detail,
                action_id: Some(block.id),
                run_id: Some(run_id),
                ..deciding.decision(outcome, Some(duration))
            })
        }
        // It may work in a moment, and nothing of it is written.
        Err(error) if !error.is_refusal() => {
            Err(format!("The block could not be started: {error}"))
        }
        Err(error) => {
            let error = error.to_string();
            let detail = if error.trim().is_empty() {
                "The block could not be started.".to_string()
            } else {
                error
            };
            let record = ActionRecord {
                outcome: Outcome::Failed,
                detail: Some(&detail),
                ..record
            };
            let action_id = deciding.record(record).await?;
            let line = spared_markdown(&deciding.address, &deciding.policy_name, &detail, false);
            write_timeline(deps, job.project_id, deciding.case_id, &line, RED_500).await;
            Ok(Decision {
                detail: Some(detail),
                action_id: Some(action_id),
                ..deciding.decision(Outcome::Failed, Some(duration))
            })
        }
    }
}

async fn decide_locked(with: &DecideDeps<'_>, job: &DecideJob) -> Result<Option<Decision>, String> {
    let deps = with.deps;
    let now = Utc::now();
    let Some(policy) = read_policy(&deps.pool, job.project_id, job.policy_id).await? else {
        return Ok(None);
    };
    if !is_active_mode(policy.mode.as_deref()) {
        return Ok(None);
    }
    let is_trial_run = policy.is_trial_run();
    let definition = &policy.definition;

    let Some(detection) =
        read_detection(&deps.pool, job.project_id, job.security_detection_id).await?
    else {
        return Ok(None);
    };
    let Some(case_id) = detection
        .security_case_id
        .filter(|_| !detection.is_case_over)
    else {
        return Ok(None);
    };
    let source = detection
        .source
        .clone()
        .filter(|source| !source.is_empty())
        .unwrap_or_else(|| SOURCE_DETECTION_RULE.to_string());
    let mut unread_threat_intel = None;
    let mut is_threat_intel_listed = is_listed_by_threat_intel_detection(&source);
    if definition.matches.requires_threat_intel && is_threat_intel_listed != Some(true) {
        match is_listed_by_threat_intel(deps, job.project_id, &job.address, now).await {
            Ok(is_listed) => is_threat_intel_listed = Some(is_listed),
            Err(error) => unread_threat_intel = Some(error),
        }
    }
    let principals = principal_addresses(detection.matched.as_ref());
    let rule = detection.detection_rule_id.map(|id| id.to_string());
    let facts = DetectionFacts {
        source: &source,
        detection_rule_id: rule.as_deref(),
        mitre_techniques: &detection.mitre_techniques,
        group_value: detection.group_value.as_deref(),
        outcomes: detection.matched.as_ref().map(|matched| &matched.outcomes),
        is_threat_intel_listed,
        principal_addresses: Some(principals.as_slice()),
        is_setup_test: false,
    };
    let Ok(address) = match_detection(&definition.matches, &facts) else {
        return Ok(None);
    };
    if was_decided_lately(&deps.pool, policy.id, &address, is_trial_run, now).await? {
        return Ok(None);
    }
    let deciding = Deciding {
        with,
        job,
        policy: &policy,
        policy_name: policy.display_name(),
        is_trial_run,
        case_id,
        detection_title: detection.title.clone().unwrap_or_default(),
        first_request_at: first_request_at(detection.matched.as_ref(), detection.first_seen_at),
        address: address.clone(),
    };

    let matched = detection.matched.as_ref();
    let guessed = match check_automatic_response_guardrails(&deciding, matched, now).await? {
        GuardrailVerdict::Proceed(guessed) => guessed,
        GuardrailVerdict::Skip => return Ok(None),
        GuardrailVerdict::Spared(decision) => return Ok(Some(decision)),
    };
    // Known-bad addresses are what the policy is for, and whether this is one could not be read.
    if let Some(error) = unread_threat_intel {
        let detail = unread_threat_intel_message(&address);
        let left = deciding.could_not_read("the project's threat intel", &error, detail);
        return left.await.map(Some);
    }

    // Repeat offenders get longer blocks; the shortest length is the safe one.
    let prior_block_count = match read_record(&deps.pool, job.project_id, &address, now, &[]).await
    {
        Ok(record) => record.offence_count,
        Err(error) => {
            tracing::warn!(%address, %error, "SecurityAutomaticResponse: could not read how often the address was blocked before; its block is the policy's first length");
            0
        }
    };
    let prior = i64::try_from(prior_block_count).unwrap_or(i64::MAX);
    let duration = next_duration(definition.duration, prior_block_count);

    // At most the project's hourly limit of automatic blocks, read as this decision is made.
    let limit = read_limit(&deps.pool, job.project_id).await?;
    if count_blocks_this_hour(&deps.pool, job.project_id, policy.id, is_trial_run, now).await?
        >= limit
    {
        // Once an hour a project: until then the next stops say its owners were paged.
        let was_paged = was_paged_this_hour(&deps.pool, job.project_id, now).await?;
        let detail = describe_limit(limit, is_trial_run);
        let action_id = deciding
            .record(ActionRecord {
                outcome: Outcome::StoppedAtLimit,
                duration: Some(duration),
                prior_block_count: Some(prior),
                detail: Some(&detail),
            })
            .await?;
        // Recorded first, so a decision that is made again pages nobody a second time.
        let policy_name = &deciding.policy_name;
        let is_paged = !is_trial_run
            && !was_paged
            && page_at_limit(deps, job.project_id, policy_name, &address, limit, now).await;
        if is_paged {
            if let Err(error) = deciding.note_paged(action_id, now).await {
                tracing::error!(project_id = %job.project_id, %action_id, %error, "SecurityAutomaticResponse: that the project's owners were paged could not be written down, so the next stop at the limit pages them again");
            }
        }
        let line = limit_markdown(
            definition.block_action,
            &address,
            policy_name,
            limit,
            (was_paged || is_paged, is_trial_run),
        );
        write_timeline(deps, job.project_id, case_id, &line, YELLOW_500).await;
        return Ok(Some(Decision {
            detail: Some(detail),
            action_id: Some(action_id),
            ..deciding.decision(Outcome::StoppedAtLimit, Some(duration))
        }));
    }

    // Switched off while the decision read its facts, under the lock: the block does not start,
    // and a trial run counts nothing.
    if is_security_events_off(deps).await {
        return Ok(None);
    }
    let outcome = if definition.block_action == ACTION_CHALLENGE {
        Outcome::Challenged
    } else {
        Outcome::Blocked
    };

    execute_automatic_block(
        &deciding,
        outcome,
        (duration, prior),
        guessed.as_deref(),
        now,
    )
    .await
    .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security::log_parsers::client_address_trust::to_trusted_proxies;

    #[test]
    fn a_decision_job_names_its_project_policy_case_detection_and_a_public_address() {
        let job = DecideJob {
            project_id: Uuid::new_v4(),
            policy_id: Uuid::new_v4(),
            security_case_id: Uuid::new_v4(),
            security_detection_id: Uuid::new_v4(),
            address: "35.205.11.131".to_string(),
            first_event_at: read_time(&json!("2026-12-20T10:00:00.250Z")),
        };
        assert_eq!(DecideJob::read(&job.to_json()), Some(job.clone()));
        // One an older version queued names no time.
        let mut older = job.to_json();
        older["firstEventAt"] = Value::Null;
        let read = DecideJob::read(&older);
        assert_eq!(read.and_then(|job| job.first_event_at), None);
        let mut broken = job.to_json();
        broken["securityCaseId"] = json!("not-an-id");
        assert_eq!(DecideJob::read(&broken), None);
        let mut no_address = job.to_json();
        no_address["address"] = json!("jane@example.com");
        assert_eq!(DecideJob::read(&no_address), None);
    }

    #[test]
    fn an_address_a_private_proxy_forwarded_is_left_for_a_person() {
        let attributes = |trust: &str, forwarded_by: &str| -> Map<String, Value> {
            let mut map = Map::new();
            map.insert(
                "oneuptime.request.client_address_trust".to_string(),
                json!(trust),
            );
            map.insert(
                "oneuptime.request.forwarded_by".to_string(),
                json!(forwarded_by),
            );
            map
        };
        let listed = to_trusted_proxies("10.0.0.5");
        assert_eq!(
            read_unvouched_forwarding(&attributes("trusted-proxy", "10.0.0.9"), &listed),
            Some(UnvouchedForwarding {
                hop: "10.0.0.9".to_string()
            })
        );
        assert_eq!(
            read_unvouched_forwarding(&attributes("trusted-proxy", "10.0.0.5"), &listed),
            None
        );
        assert_eq!(
            read_unvouched_forwarding(&attributes("trusted-proxy", ""), &listed),
            Some(UnvouchedForwarding { hop: String::new() })
        );
        assert_eq!(
            read_unvouched_forwarding(&attributes("peer", ""), &listed),
            None
        );
        assert!(describe_unvouched(
            "35.205.11.131",
            &UnvouchedForwarding {
                hop: "10.0.0.9".to_string()
            }
        )
        .starts_with(
            "35.205.11.131 came through 10.0.0.9, a private address you haven't listed as a proxy."
        ));
    }

    #[test]
    fn a_policys_step_blocks_for_the_ladders_length_with_nobodys_approval() {
        let now = Utc::now();
        let user = Uuid::new_v4();
        let step =
            automatic_response_step("Challenge", BlockDuration::OneDay, Some(user), None, now);
        assert_eq!(step["action"], "Block Address");
        assert_eq!(
            step["config"],
            json!({ "blockAction": "Challenge", "duration": "OneDay" })
        );
        assert_eq!(step["requiresApproval"], false);
        assert_eq!(step["approvalTurnedOff"]["byUserId"], user.to_string());
        assert_eq!(
            step["approvalTurnedOff"]["at"],
            now.to_rfc3339_opts(SecondsFormat::Millis, true)
        );
    }

    #[test]
    fn who_signed_in_is_said_by_where_they_were_seen() {
        let user = |name: &str, source| SignedInUser {
            name: name.to_string(),
            source,
            last_seen_at: None,
        };
        assert_eq!(
            describe_signed_in(
                "35.205.11.131",
                &[
                    user("jane@example.com", SignedInSource::Requests),
                    user("bob@example.com", SignedInSource::IdentityProvider),
                ]
            ),
            "A signed-in user used 35.205.11.131 in the last 30 days: jane@example.com on your app's requests, and bob@example.com signing in through your identity provider. An address someone signed in uses, such as an office's or a customer's, is never blocked automatically."
        );
    }
}
