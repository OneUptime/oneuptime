//! What changed in a connection's accounts, kept as change events (`CloudChangeRecorder`,
//! `CloudResourceIndex`, `getCloudChangeTitle`).
//!
//! Each change a cloud's activity log or health feed gives ([`CloudChange`]) becomes one
//! `ChangeEventV1` row, written once:
//!
//! - A change is claimed in the shared cache by its project, cloud, account and event id before
//!   it is written, so two reads that overlap (each starts twenty minutes before the last one
//!   stopped) never write it twice. It counts as recorded once it is written: its claim says so
//!   for three days from then on. Until then the claim holds for ten minutes, and a read that
//!   meets it hands the change back ([`RecordOutcome::being_written`]), as the one that has it may
//!   have stopped. A claim the cache cannot answer writes the change: a repeat is better than a
//!   change left out.
//! - It is filed under the Cloud Resource it names, found by every name the cloud gives it
//!   ([`ResourceIndex`]), and under the account's `CloudAccount` row.
//! - What cannot be written is handed back ([`RecordOutcome::unwritten`]) and its claims let go,
//!   so the lane reads that stretch again.
//! - Changes made by the account's Cloud AI agent are attributed to OneUptime AI and linked to
//!   their runner job, step, remediation suggestion, AI run, and incident or alert
//!   ([`super::ai_change_attribution`]).
//! - Changes made in OneUptime's own AWS role session (remembered on `AssumeRole`) are marked
//!   `oneuptime-cloud-connection` ([`super::oneuptime_aws_sessions`]).

use super::ai_change_attribution::{read_attribution, CloudAiChangeMatch};
use super::oneuptime_aws_sessions::{find_own_changes, AwsCallerSession, OneUptimeAwsSessionKey};
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_db_ch::change_events::{
    build_change_event_db_row, ParsedChangeEventEntry, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
    MAX_CHANGE_EVENT_DESCRIPTION_LENGTH, MAX_CHANGE_EVENT_TITLE_LENGTH,
};
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::ClickHouseClient;
use ou_model_hooks::js;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

/// How many rows one write sends (`WRITE_BATCH_SIZE`).
const WRITE_BATCH_SIZE: usize = 200;
/// How many of an account's archived resources changes are matched against, the last archived
/// first (`LIMIT_MAX`); its live ones are all matched.
const INDEX_MAX_ARCHIVED_RESOURCES: i64 = 10_000;
/// The claims' namespace in the shared cache (`CLOUD_CHANGE_CLAIM_NAMESPACE`).
pub const CLOUD_CHANGE_CLAIM_NAMESPACE: &str = "cloud-change-recorded";
/// How long the claim of a change that is written is kept (`CLOUD_CHANGE_CLAIM_SECONDS`): longer
/// than any read looks back.
pub const CLOUD_CHANGE_CLAIM: Duration = Duration::from_secs(3 * 24 * 60 * 60);
/// How long a read has for writing a change before another may write it.
const TIME_TO_WRITE: Duration = Duration::from_secs(10 * 60);
/// What a claim says while its change is being written.
const BEING_WRITTEN: &str = "writing";
/// What it says once the change is written.
const WRITTEN: &str = "1";
/// The most resource ids a change keeps (`CLOUD_CHANGE_RESOURCE_IDS_KEPT`).
pub const CLOUD_CHANGE_RESOURCE_IDS_KEPT: usize = 20;
const CLOUD_CHANGE_RESOURCE_ID_MAX_LENGTH: usize = 300;

/// The attribute keys a cloud change writes (`ChangeEventAttribute`).
pub mod attribute {
    pub const SOURCE: &str = "oneuptime.change.source";
    pub const STATUS: &str = "oneuptime.change.status";
    pub const RESOURCE_TYPE: &str = "oneuptime.resource.type";
    pub const RESOURCE_ID: &str = "oneuptime.resource.id";
    pub const CLOUD_PROVIDER: &str = "cloud.provider";
    pub const CLOUD_ACCOUNT_ID: &str = "cloud.account.id";
    pub const CLOUD_REGION: &str = "cloud.region";
    pub const CLOUD_RESOURCE_ID: &str = "cloud.resource_id";
    pub const CLOUD_RESOURCE_IDS: &str = "oneuptime.cloud.resource_ids";
    pub const CLOUD_RESOURCE_NAME: &str = "oneuptime.cloud.resource_name";
    pub const CLOUD_OPERATION: &str = "oneuptime.cloud.operation";
    pub const CLOUD_ACTOR: &str = "oneuptime.cloud.actor";
    pub const CLOUD_EVENT_ID: &str = "oneuptime.cloud.event_id";
    pub const CLOUD_GRANTS_ACCESS: &str = "oneuptime.cloud.grants_access";
    pub const CLOUD_CHANGES_POSTURE: &str = "oneuptime.cloud.changes_posture";
    pub const CLOUD_REMOVES_PROTECTION: &str = "oneuptime.cloud.removes_protection";
    pub const CLOUD_ACCOUNT_RECORD_ID: &str = "oneuptime.cloud_account.id";
    pub const MADE_BY: &str = "oneuptime.change.made_by";
    pub const RUNNER_JOB_ID: &str = "oneuptime.runner_job.id";
    pub const AUTO_REMEDIATION_SUGGESTION_ID: &str = "oneuptime.auto_remediation_suggestion.id";
    pub const AI_STEP: &str = "oneuptime.ai.step";
    pub const AI_RUN_ID: &str = "oneuptime.ai_run.id";
    pub const INCIDENT_ID: &str = "oneuptime.incident.id";
    pub const ALERT_ID: &str = "oneuptime.alert.id";
}

/// Value of `oneuptime.change.made_by` when OneUptime AI made the change (`ChangeEventSource.OneUptimeAi`).
pub const MADE_BY_ONEUPTIME_AI: &str = "oneuptime-ai";
/// Value of `oneuptime.change.made_by` when OneUptime's own AWS session made the change
/// (`CHANGE_MADE_BY_CLOUD_CONNECTION`).
pub const MADE_BY_CLOUD_CONNECTION: &str = "oneuptime-cloud-connection";

/// Whether a change is something someone did, or the provider's own event about the account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// A call the activity log recorded.
    Change,
    /// An AWS Health, Azure Service or Resource Health, or Google Cloud Service Health event.
    Health,
}

/// A resource a change touched, as its log names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchedResource {
    pub id: String,
    pub resource_type: Option<String>,
}

/// One change a cloud's activity log or health feed gave (`CloudChange`).
#[derive(Debug, Clone, PartialEq)]
pub struct CloudChange {
    pub kind: ChangeKind,
    /// `aws`, `azure` or `gcp`.
    pub provider: String,
    pub account_id: String,
    /// The Region it happened in; "" for a global service.
    pub region: String,
    pub time: DateTime<Utc>,
    /// The cloud's own id of the event: what a change is written once by.
    pub event_id: String,
    /// What was called ("ec2:RunInstances"), or the health event's type.
    pub operation: String,
    /// Who did it: an IAM user or role, an Azure caller, a Google principal.
    pub actor: String,
    /// AWS: CloudTrail's `userIdentity.arn`, used to recognize the account's Cloud AI agent.
    pub actor_identity: Option<String>,
    /// AWS: who signed the call when it could be OneUptime's own session (`OneUptimeAwsSessions`).
    pub actor_session: Option<AwsCallerSession>,
    /// Whether it gave someone outside access (a snapshot shared), when the log says.
    pub grants_access: Option<bool>,
    /// Whether it changed how a resource is protected (a table's encryption), when it says.
    pub changes_posture: Option<bool>,
    /// Whether it turned a bucket's versioning or access logging off, or on, when it says.
    pub removes_protection: Option<bool>,
    pub resources: Vec<TouchedResource>,
    pub failed: bool,
    /// A health event's own title and description, as the provider wrote them.
    pub title: Option<String>,
    pub description: Option<String>,
}

const SCALING_WORDS: [&str; 7] = [
    "setdesiredcapacity",
    "updateautoscalinggroup",
    "putscalingpolicy",
    "executepolicy",
    "scale",
    "resize",
    "setinstancehealth",
];

const DEPLOY_WORDS: [&str; 9] = [
    "updatefunctioncode",
    "publishversion",
    "createdeployment",
    "registertaskdefinition",
    "updateservice",
    "deploy",
    "/deployments/write",
    "createrevision",
    "replaceservice",
];

const ROLLBACK_WORDS: [&str; 2] = ["rollback", "revert"];

/// The change event's type (`classifyCloudChange`): a health event is the provider's, else a
/// rollback, a scaling, a deployment or a change of configuration, by what was called.
pub fn classify(change: &CloudChange) -> &'static str {
    if change.kind == ChangeKind::Health {
        return "provider-event";
    }
    let operation = change.operation.to_lowercase();
    if ROLLBACK_WORDS.iter().any(|word| operation.contains(word)) {
        return "rollback";
    }
    if SCALING_WORDS.iter().any(|word| operation.contains(word)) {
        return "scaling";
    }
    if DEPLOY_WORDS.iter().any(|word| operation.contains(word)) {
        return "deployment";
    }
    "config-change"
}

/// `clamp`: trimmed, and cut to `max` UTF-16 units with an ellipsis.
pub fn clamp(text: &str, max: usize) -> String {
    let trimmed = js::trim(text);
    if js::length(trimmed) <= max {
        return trimmed.to_string();
    }
    format!(
        "{}…",
        js::slice(trimmed, max.saturating_sub(1)).trim_end_matches(js::is_space)
    )
}

/// The ids of the resources a change touched, each once, lower-cased, one a line
/// (`getCloudChangeResourceIds`): what a resource's page finds its changes by.
pub fn resource_ids(change: &CloudChange) -> String {
    let mut ids: Vec<String> = Vec::new();
    for resource in &change.resources {
        let id = js::trim(&resource.id).to_lowercase();
        let id = collapse_line_breaks(&id);
        let id = js::slice(&id, CLOUD_CHANGE_RESOURCE_ID_MAX_LENGTH).to_string();
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
        if ids.len() >= CLOUD_CHANGE_RESOURCE_IDS_KEPT {
            break;
        }
    }
    ids.join("\n")
}

/// `.replace(/[\r\n]+/g, " ")`.
fn collapse_line_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_break = false;
    for c in text.chars() {
        if c == '\r' || c == '\n' {
            if !in_break {
                out.push(' ');
            }
            in_break = true;
        } else {
            out.push(c);
            in_break = false;
        }
    }
    out
}

/// A cloud change's title (`getCloudChangeTitle`, in English): "{operation} on {resource}",
/// "Failed: …" when it failed, the operation alone when it names no resource.
pub fn change_title(operation: &str, resource: &str, failed: bool) -> String {
    let operation = js::trim(operation);
    let resource = js::trim(resource);
    match (resource.is_empty(), failed) {
        (true, false) => operation.to_string(),
        (true, true) => format!("Failed: {operation}"),
        (false, false) => format!("{operation} on {resource}"),
        (false, true) => format!("Failed: {operation} on {resource}"),
    }
}

/// An AWS Health event type in words (`describeAwsHealthEventType`):
/// "AWS_EC2_INSTANCE_SCHEDULED_RETIREMENT" is "EC2 instance scheduled retirement".
pub fn describe_aws_health_event_type(code: &str) -> String {
    let mut words: Vec<&str> = code.split('_').filter(|word| !word.is_empty()).collect();
    if words.first() == Some(&"AWS") {
        words.remove(0);
    }
    if words.is_empty() {
        return code.to_string();
    }
    let service = words.remove(0).to_string();
    std::iter::once(service)
        .chain(words.iter().map(|word| word.to_lowercase()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A Cloud Resource a change is filed under: its row and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    pub id: Uuid,
    pub name: String,
}

/// A Cloud Resource as the index knows it (`CloudIndexedResource`).
#[derive(Debug, Clone)]
pub struct IndexedResource {
    pub id: Uuid,
    pub name: String,
    pub provider_resource_id: String,
    pub resource_type: String,
}

/// The last segment of an ARN, an ARM id or a resource name (`lastSegment`).
pub fn last_segment(value: &str) -> &str {
    let cut = match (value.rfind('/'), value.rfind(':')) {
        (Some(slash), Some(colon)) => Some(slash.max(colon)),
        (slash, colon) => slash.or(colon),
    };
    match cut {
        Some(at) if at + 1 < value.len() => &value[at + 1..],
        _ => value,
    }
}

/// The Cloud Resources of one account, by every name a change may give them
/// (`CloudResourceIndex`): the provider id whole, its last segment with its type, its last
/// segment alone, and for Google Cloud the full name without its service. A short name two
/// resources answer to is never guessed, and two resources of different types are never the
/// same one.
#[derive(Debug, Default)]
pub struct ResourceIndex {
    by_key: HashMap<String, IndexEntry>,
    ambiguous: HashSet<String>,
}

impl ResourceIndex {
    pub fn new(rows: &[IndexedResource]) -> Self {
        let mut index = Self::default();
        for row in rows {
            let id = js::trim(&row.provider_resource_id).to_lowercase();
            if id.is_empty() {
                continue;
            }
            let entry = IndexEntry {
                id: row.id,
                name: row.name.clone(),
            };
            index.add(id.clone(), &entry);
            index.add(
                format!("{}|{}", row.resource_type.to_lowercase(), last_segment(&id)),
                &entry,
            );
            index.add(format!("|{}", last_segment(&id)), &entry);
            if let Some(rest) = id.strip_prefix("//") {
                if let Some(service_end) = rest.find('/') {
                    if service_end + 2 > 0 {
                        index.add(rest[service_end + 1..].to_string(), &entry);
                    }
                }
            }
        }
        index
    }

    fn add(&mut self, key: String, entry: &IndexEntry) {
        if let Some(existing) = self.by_key.get(&key) {
            if existing.id != entry.id {
                self.ambiguous.insert(key);
                return;
            }
        }
        self.by_key.insert(key, entry.clone());
    }

    /// The resource a change's resource names, if one alone answers to it (`find`).
    pub fn find(&self, resource: &TouchedResource) -> Option<&IndexEntry> {
        let id = js::trim(&resource.id).to_lowercase();
        if id.is_empty() {
            return None;
        }
        let mut keys = vec![id.clone()];
        if let Some(resource_type) = resource.resource_type.as_deref().filter(|t| !t.is_empty()) {
            keys.push(format!(
                "{}|{}",
                resource_type.to_lowercase(),
                last_segment(&id)
            ));
        }
        keys.push(format!("|{}", last_segment(&id)));
        keys.iter()
            .filter(|key| !self.ambiguous.contains(*key))
            .find_map(|key| self.by_key.get(key))
    }
}

/// One change as a change event (`buildCloudChangeEntry`), with optional OneUptime AI and
/// OneUptime AWS session attribution.
pub fn build_entry_with_attribution(
    change: &CloudChange,
    resource: Option<&IndexEntry>,
    account_record_id: Option<Uuid>,
    made_by_oneuptime_ai: Option<&CloudAiChangeMatch>,
    made_in_own_session: Option<&OneUptimeAwsSessionKey>,
) -> ParsedChangeEventEntry {
    let subject = resource
        .map(|resource| resource.name.clone())
        .filter(|name| !name.is_empty())
        .or_else(|| change.resources.first().map(|first| first.id.clone()))
        .unwrap_or_default();
    let place = if change.region.is_empty() {
        change.account_id.clone()
    } else {
        format!("{} ({})", change.account_id, change.region)
    };
    let health = change.kind == ChangeKind::Health;
    let title = if health {
        change
            .title
            .clone()
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| change.operation.clone())
    } else {
        change_title(&change.operation, &subject, change.failed)
    };
    let description = if health {
        change
            .description
            .clone()
            .filter(|description| !description.is_empty())
            .unwrap_or_else(|| {
                format!(
                    "{}, published by the cloud provider for account {place}.",
                    change.operation
                )
            })
    } else {
        let actor = if change.actor.is_empty() {
            "Someone"
        } else {
            change.actor.as_str()
        };
        let verb = if change.failed { "tried to run" } else { "ran" };
        let on = if change.resources.is_empty() {
            String::new()
        } else {
            format!(
                ", on {}",
                change
                    .resources
                    .iter()
                    .take(5)
                    .map(|resource| resource.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        format!(
            "{actor} {verb} {} in account {place}{on}.",
            change.operation
        )
    };

    let mut attributes: BTreeMap<String, String> = BTreeMap::new();
    let mut put = |key: &str, value: String| {
        attributes.insert(key.to_string(), value);
    };
    put(
        attribute::SOURCE,
        if health { "cloud-health" } else { "cloud" }.to_string(),
    );
    put(attribute::CLOUD_PROVIDER, change.provider.clone());
    put(attribute::CLOUD_ACCOUNT_ID, change.account_id.clone());
    put(attribute::CLOUD_OPERATION, clamp(&change.operation, 300));
    put(attribute::CLOUD_EVENT_ID, clamp(&change.event_id, 300));
    if !health {
        put(
            attribute::STATUS,
            if change.failed { "failed" } else { "succeeded" }.to_string(),
        );
    }
    if !change.region.is_empty() {
        put(attribute::CLOUD_REGION, change.region.clone());
    }
    if !change.actor.is_empty() {
        put(attribute::CLOUD_ACTOR, clamp(&change.actor, 300));
    }
    if let Some(first) = change
        .resources
        .first()
        .filter(|first| !first.id.is_empty())
    {
        put(attribute::CLOUD_RESOURCE_ID, clamp(&first.id, 1000));
    }
    let ids = resource_ids(change);
    if !ids.is_empty() {
        put(attribute::CLOUD_RESOURCE_IDS, ids);
    }
    if !health {
        if let Some(grants) = change.grants_access {
            put(attribute::CLOUD_GRANTS_ACCESS, grants.to_string());
        }
        if let Some(posture) = change.changes_posture {
            put(attribute::CLOUD_CHANGES_POSTURE, posture.to_string());
        }
        if let Some(removes) = change.removes_protection {
            put(attribute::CLOUD_REMOVES_PROTECTION, removes.to_string());
        }
    }
    if let Some(resource) = resource {
        put(attribute::RESOURCE_TYPE, "CloudResource".to_string());
        put(attribute::RESOURCE_ID, resource.id.to_string());
        if !health && !resource.name.is_empty() {
            put(attribute::CLOUD_RESOURCE_NAME, clamp(&resource.name, 300));
        }
    }
    if let Some(account) = account_record_id {
        put(attribute::CLOUD_ACCOUNT_RECORD_ID, account.to_string());
    }
    if !health {
        if let Some(ai_match) = made_by_oneuptime_ai {
            put(attribute::MADE_BY, MADE_BY_ONEUPTIME_AI.to_string());
            if let Some(job) = &ai_match.job {
                put(attribute::RUNNER_JOB_ID, job.job_id.to_string());
                put(attribute::AI_STEP, job.step.as_str().to_string());
                if let Some(suggestion_id) = job.suggestion_id {
                    put(
                        attribute::AUTO_REMEDIATION_SUGGESTION_ID,
                        suggestion_id.to_string(),
                    );
                }
                if let Some(ai_run_id) = job.ai_run_id {
                    put(attribute::AI_RUN_ID, ai_run_id.to_string());
                }
                if let Some(incident_id) = job.incident_id {
                    put(attribute::INCIDENT_ID, incident_id.to_string());
                } else if let Some(alert_id) = job.alert_id {
                    put(attribute::ALERT_ID, alert_id.to_string());
                }
            }
        } else if made_in_own_session.is_some() {
            put(attribute::MADE_BY, MADE_BY_CLOUD_CONNECTION.to_string());
        }
    }

    ParsedChangeEventEntry {
        time: Some(change.time),
        event_type: classify(change).to_string(),
        title: clamp(&title, MAX_CHANGE_EVENT_TITLE_LENGTH),
        description: clamp(&description, MAX_CHANGE_EVENT_DESCRIPTION_LENGTH),
        attributes,
    }
}

/// A change's claim in the shared cache (`getCloudChangeClaimKey`, under its namespace).
pub fn claim_key(project_id: Uuid, change: &CloudChange) -> String {
    format!(
        "{CLOUD_CHANGE_CLAIM_NAMESPACE}-{project_id}:{}:{}:{}",
        change.provider,
        change.account_id.to_lowercase(),
        change.event_id
    )
}

/// What a recording did (`CloudChangeRecordOutcome`).
#[derive(Debug, Default)]
pub struct RecordOutcome {
    pub recorded: usize,
    pub already_recorded: usize,
    /// The event ids of what could not be written: read again.
    pub unwritten: Vec<String>,
    /// The event ids of what another read was writing: read again too, as that one may have
    /// stopped before it was done.
    pub being_written: Vec<String>,
}

/// Where the changes go: the shared cache that claims them and recalls OneUptime's own AWS
/// session keys, and ClickHouse.
#[derive(Clone, Copy)]
pub struct ChangeSink<'a> {
    pub pool: &'a PgPool,
    pub claims: Option<&'a dyn AtomicCacheBackend>,
    pub cache: Option<&'a dyn CacheBackend>,
    pub clickhouse: Option<&'a ClickHouseClient>,
}

impl std::fmt::Debug for ChangeSink<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangeSink")
            .field("has_claims", &self.claims.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("has_clickhouse", &self.clickhouse.is_some())
            .finish()
    }
}

/// What the shared cache says of a change.
enum Claim {
    /// This read has it to write.
    Held,
    /// It is written.
    Written,
    /// Another read has it to write.
    BeingWritten,
    /// It has no event id, or the cache cannot answer: this read writes it.
    Unknown,
}

/// `claim`: claims the change of `key` for this read, unless it is written or another read has it.
async fn claim(sink: &ChangeSink<'_>, key: &str, change: &CloudChange) -> Claim {
    let Some(claims) = sink.claims.filter(|_| !change.event_id.is_empty()) else {
        return Claim::Unknown;
    };
    let claimed = claims
        .set_if_absent(key, BEING_WRITTEN.to_string(), TIME_TO_WRITE)
        .await;
    match claimed {
        Ok(true) => return Claim::Held,
        Ok(false) => {}
        Err(_) => return Claim::Unknown,
    }
    let Some(cache) = sink.cache else {
        return Claim::Written;
    };
    match cache.get(key).await {
        Ok(Some(says)) if says == WRITTEN => Claim::Written,
        // One that cannot be read may be of a change that is still being written.
        _ => Claim::BeingWritten,
    }
}

/// A change to write, and whether this read holds its claim.
#[derive(Debug, Clone, Copy)]
struct Pending<'c> {
    change: &'c CloudChange,
    claimed: bool,
}

/// `release`: the claims this read holds of what it could not write, let go.
async fn release(sink: &ChangeSink<'_>, project_id: Uuid, pending: &[Pending<'_>]) {
    let Some(claims) = sink.claims else {
        return;
    };
    for entry in pending.iter().filter(|entry| entry.claimed) {
        let _ = claims
            .delete_if_value(&claim_key(project_id, entry.change), BEING_WRITTEN)
            .await;
    }
}

/// Has the claims this read holds of the changes in `batch`, which is written, say so.
async fn say_written(sink: &ChangeSink<'_>, project_id: Uuid, batch: &[(Pending<'_>, Value)]) {
    let Some(claims) = sink.claims else {
        return;
    };
    for (entry, _) in batch.iter().filter(|(entry, _)| entry.claimed) {
        let key = claim_key(project_id, entry.change);
        // A claim the cache does not change lapses: the change is then written again by a read
        // that meets it.
        let _ = claims
            .set_if_changed(&key, WRITTEN.to_string(), CLOUD_CHANGE_CLAIM)
            .await;
    }
}

/// The resources of one account the changes are matched against (`loadIndex`). Archived ones too:
/// a change that removed a resource may be read when its row is archived already.
async fn load_index(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    account_id: &str,
) -> Result<ResourceIndex, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "providerResourceId", "cloudResourceType" FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudProvider" = $2
             AND LOWER("cloudAccountId") = LOWER(TRIM($3)) AND "deletedAt" IS NULL
             AND ("isArchived" = FALSE OR "_id" IN (
                 SELECT "_id" FROM "CloudResource"
                 WHERE "projectId" = $1 AND "cloudProvider" = $2
                   AND LOWER("cloudAccountId") = LOWER(TRIM($3)) AND "deletedAt" IS NULL
                   AND "isArchived" = TRUE
                 ORDER BY "archivedAt" DESC NULLS LAST
                 LIMIT $4))"#,
    )
    .bind(project_id)
    .bind(provider)
    .bind(account_id)
    .bind(INDEX_MAX_ARCHIVED_RESOURCES)
    .fetch_all(pool)
    .await?;
    let mut resources = Vec::with_capacity(rows.len());
    for row in rows {
        let provider_resource_id: Option<String> = row.try_get("providerResourceId")?;
        let Some(provider_resource_id) = provider_resource_id.filter(|id| !id.is_empty()) else {
            continue;
        };
        resources.push(IndexedResource {
            id: row.try_get("_id")?,
            name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            provider_resource_id,
            resource_type: row
                .try_get::<Option<String>, _>("cloudResourceType")?
                .unwrap_or_default(),
        });
    }
    Ok(ResourceIndex::new(&resources))
}

/// The account's `CloudAccount` row (`CloudAccountService.findAccount`).
async fn find_account(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    account_id: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "provider" = $2
             AND LOWER("accountId") = LOWER(TRIM($3)) AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(provider)
    .bind(account_id)
    .fetch_optional(pool)
    .await
}

/// Each change as its row, filed under its resource and its account, account by account
/// (`buildRows`).
async fn build_rows<'c>(
    pool: &PgPool,
    cache: Option<&dyn CacheBackend>,
    project_id: Uuid,
    provider: &str,
    pending: &[Pending<'c>],
    now: DateTime<Utc>,
) -> Result<Vec<(Pending<'c>, Value)>, sqlx::Error> {
    let mut accounts: Vec<&str> = Vec::new();
    for entry in pending {
        if !accounts.contains(&entry.change.account_id.as_str()) {
            accounts.push(&entry.change.account_id);
        }
    }
    let mut rows = Vec::with_capacity(pending.len());
    let project_id_text = project_id.to_string();
    for account_id in accounts {
        let index = load_index(pool, project_id, provider, account_id).await?;
        let account = find_account(pool, project_id, provider, account_id).await?;
        let account_pending: Vec<Pending<'c>> = pending
            .iter()
            .copied()
            .filter(|entry| entry.change.account_id == account_id)
            .collect();
        let account_changes: Vec<&CloudChange> =
            account_pending.iter().map(|entry| entry.change).collect();
        let ai_attribution = match account {
            Some(account_record_id) => Some(
                read_attribution(
                    pool,
                    project_id,
                    provider,
                    account_record_id,
                    account_id,
                    &account_changes,
                    &index,
                    now,
                )
                .await,
            ),
            None => None,
        };
        let own_sessions = if provider == "aws" {
            find_own_changes(cache, &project_id_text, &account_changes).await
        } else {
            HashMap::new()
        };
        for (idx, entry) in account_pending.into_iter().enumerate() {
            let resource = entry
                .change
                .resources
                .iter()
                .find_map(|touched| index.find(touched));
            let made_by_ai = ai_attribution
                .as_ref()
                .and_then(|attr| attr.match_change(entry.change, resource.map(|r| r.id)));
            let own_session = own_sessions.get(&idx);
            let row = build_change_event_db_row(
                &build_entry_with_attribution(
                    entry.change,
                    resource,
                    account,
                    made_by_ai.as_ref(),
                    own_session,
                ),
                &project_id_text,
                None,
                DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
                None,
                now,
            );
            rows.push((entry, row));
        }
    }
    Ok(rows)
}

/// `CloudChangeRecorder.record`: the changes, each written once. Never fails: what could not be
/// written is handed back.
pub async fn record(
    sink: &ChangeSink<'_>,
    project_id: Uuid,
    provider: &str,
    changes: &[CloudChange],
    now: DateTime<Utc>,
) -> RecordOutcome {
    let mut outcome = RecordOutcome::default();
    if changes.is_empty() {
        return outcome;
    }
    let mut pending: Vec<Pending<'_>> = Vec::new();
    // The claims this read holds: a change may be in it twice.
    let mut held: HashSet<String> = HashSet::new();
    for change in changes {
        let key = claim_key(project_id, change);
        if held.contains(&key) {
            outcome.already_recorded += 1;
            continue;
        }
        let claimed = match claim(sink, &key, change).await {
            Claim::Held => {
                held.insert(key);
                true
            }
            Claim::Unknown => false,
            Claim::Written => {
                outcome.already_recorded += 1;
                continue;
            }
            Claim::BeingWritten => {
                outcome.being_written.push(change.event_id.clone());
                continue;
            }
        };
        pending.push(Pending { change, claimed });
    }
    let give_back = |outcome: &mut RecordOutcome, rest: &[Pending<'_>]| {
        outcome
            .unwritten
            .extend(rest.iter().map(|entry| entry.change.event_id.clone()));
    };
    let built = match sink.clickhouse {
        None => Err("ClickHouse is not configured".to_string()),
        Some(_) => build_rows(sink.pool, sink.cache, project_id, provider, &pending, now)
            .await
            .map_err(|error| error.to_string()),
    };
    let (Some(clickhouse), Ok(entries)) = (sink.clickhouse, built.as_ref()) else {
        let error = built.err().unwrap_or_default();
        tracing::error!("Cloud changes of project {project_id} could not be recorded: {error}");
        release(sink, project_id, &pending).await;
        give_back(&mut outcome, &pending);
        return outcome;
    };
    for (batch_index, batch) in entries.chunks(WRITE_BATCH_SIZE).enumerate() {
        let mut payload = Vec::new();
        for (_, row) in batch {
            if serde_json::to_writer(&mut payload, row).is_ok() {
                payload.push(b'\n');
            }
        }
        let written = clickhouse.insert_json_each_row_bytes("ChangeEventV1", &payload);
        if let Err(error) = of_kept_rows(written).await {
            tracing::error!("Cloud changes of project {project_id} could not be recorded: {error}");
            let rest: Vec<Pending<'_>> = entries[batch_index * WRITE_BATCH_SIZE..]
                .iter()
                .map(|(entry, _)| *entry)
                .collect();
            release(sink, project_id, &rest).await;
            give_back(&mut outcome, &rest);
            break;
        }
        outcome.recorded += batch.len();
        say_written(sink, project_id, batch).await;
    }
    outcome
}

/// What Node's change modules made of the same inputs (at `9d77202ce4e`, by a script run against
/// them): the parity tests' fixture.
#[cfg(test)]
pub(crate) const fn tests_fixture() -> &'static str {
    include_str!("fixtures/node_cloud_changes.json")
}

/// A change as Node's JSON of it, and back: for the parity tests of the readers.
#[cfg(test)]
pub(crate) mod json {
    use super::{ChangeKind, CloudChange, TouchedResource};
    use chrono::{DateTime, SecondsFormat, Utc};
    use serde_json::{json, Map, Value};

    fn text(value: &Value, key: &str) -> String {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    /// Node's `CloudChange` as JSON (`JSON.stringify`): what is undefined is left out.
    pub fn to_json(change: &CloudChange) -> Value {
        let mut object = Map::new();
        object.insert(
            "kind".to_string(),
            json!(match change.kind {
                ChangeKind::Change => "change",
                ChangeKind::Health => "health",
            }),
        );
        object.insert("provider".to_string(), json!(change.provider));
        object.insert("accountId".to_string(), json!(change.account_id));
        object.insert("region".to_string(), json!(change.region));
        object.insert(
            "time".to_string(),
            json!(change.time.to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        object.insert("eventId".to_string(), json!(change.event_id));
        object.insert("operation".to_string(), json!(change.operation));
        object.insert("actor".to_string(), json!(change.actor));
        if let Some(grants) = change.grants_access {
            object.insert("grantsAccess".to_string(), json!(grants));
        }
        if let Some(posture) = change.changes_posture {
            object.insert("changesPosture".to_string(), json!(posture));
        }
        object.insert(
            "resources".to_string(),
            Value::Array(
                change
                    .resources
                    .iter()
                    .map(|resource| match &resource.resource_type {
                        Some(resource_type) => json!({ "id": resource.id, "type": resource_type }),
                        None => json!({ "id": resource.id }),
                    })
                    .collect(),
            ),
        );
        object.insert("failed".to_string(), json!(change.failed));
        if let Some(title) = &change.title {
            object.insert("title".to_string(), json!(title));
        }
        if let Some(description) = &change.description {
            object.insert("description".to_string(), json!(description));
        }
        Value::Object(object)
    }

    /// A change from Node's JSON of it.
    pub fn from_json(value: &Value) -> CloudChange {
        CloudChange {
            kind: if text(value, "kind") == "health" {
                ChangeKind::Health
            } else {
                ChangeKind::Change
            },
            provider: text(value, "provider"),
            account_id: text(value, "accountId"),
            region: text(value, "region"),
            time: DateTime::parse_from_rfc3339(&text(value, "time"))
                .map(|time| time.with_timezone(&Utc))
                .unwrap_or_default(),
            event_id: text(value, "eventId"),
            operation: text(value, "operation"),
            actor: text(value, "actor"),
            actor_identity: value
                .get("actorIdentity")
                .and_then(Value::as_str)
                .map(str::to_string),
            actor_session: None,
            grants_access: value.get("grantsAccess").and_then(Value::as_bool),
            changes_posture: value.get("changesPosture").and_then(Value::as_bool),
            removes_protection: None,
            resources: value
                .get("resources")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|resource| TouchedResource {
                    id: text(resource, "id"),
                    resource_type: resource
                        .get("type")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                })
                .collect(),
            failed: value
                .get("failed")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            title: value
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_string),
            description: value
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string),
        }
    }

    /// Node's answer for a reader's input, `null` for none.
    pub fn or_null(change: Option<CloudChange>) -> Value {
        change.as_ref().map_or(Value::Null, to_json)
    }
}

#[cfg(test)]
mod tests {
    use super::json::from_json;
    use super::*;
    use serde_json::json;

    /// One change as a change event (`buildCloudChangeEntry`), without AI or own-session attribution.
    fn build_entry(
        change: &CloudChange,
        resource: Option<&IndexEntry>,
        account_record_id: Option<Uuid>,
    ) -> ParsedChangeEventEntry {
        build_entry_with_attribution(change, resource, account_record_id, None, None)
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const NODE: &str = super::tests_fixture();

    #[test]
    fn a_change_becomes_the_change_event_node_made_of_it() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let resource = IndexEntry {
            id: Uuid::parse_str("6f9619ff-8b86-d011-b42d-00c04fc964ff")?,
            name: "web-1".to_string(),
        };
        let account = Uuid::parse_str("0b6f4a6e-7d0a-4b8e-9d3c-1f2e3d4c5b6a")?;
        let entries = node["entries"].as_array().ok_or("no entries")?;
        assert_eq!(entries.len(), 24);
        for case in entries {
            let change = from_json(&case["change"]);
            let entry = build_entry(
                &change,
                (case["withResource"] == true).then_some(&resource),
                (case["withAccount"] == true).then_some(account),
            );
            let made = json!({
                "time": entry.time.map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
                "eventType": entry.event_type,
                "title": entry.title,
                "description": entry.description,
                "attributes": entry.attributes,
            });
            assert_eq!(made, case["entry"], "{}", case["change"]);
        }
        for case in node["classify"].as_array().ok_or("no classify")? {
            let change = CloudChange {
                kind: if case[1] == "health" {
                    ChangeKind::Health
                } else {
                    ChangeKind::Change
                },
                operation: case[0].as_str().unwrap_or_default().to_string(),
                ..from_json(&json!({}))
            };
            assert_eq!(classify(&change), case[2], "{}", case[0]);
        }
        let many = from_json(&node["resourceIds"]["change"]);
        assert_eq!(resource_ids(&many), node["resourceIds"]["ids"]);
        Ok(())
    }

    #[test]
    fn a_change_finds_the_resource_node_found_and_never_guesses() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let rows: Vec<IndexedResource> = node["index"]["rows"]
            .as_array()
            .ok_or("no rows")?
            .iter()
            .map(|row| -> Result<IndexedResource, uuid::Error> {
                Ok(IndexedResource {
                    id: Uuid::parse_str(row["id"].as_str().unwrap_or_default())?,
                    name: row["name"].as_str().unwrap_or_default().to_string(),
                    provider_resource_id: row["providerResourceId"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    resource_type: row["type"].as_str().unwrap_or_default().to_string(),
                })
            })
            .collect::<Result<_, _>>()?;
        let index = ResourceIndex::new(&rows);
        for case in node["index"]["finds"].as_array().ok_or("no finds")? {
            let touched = TouchedResource {
                id: case[0]["id"].as_str().unwrap_or_default().to_string(),
                resource_type: case[0]["type"].as_str().map(str::to_string),
            };
            let found = index.find(&touched).map(|entry| entry.id.to_string());
            assert_eq!(json!(found), case[1], "{}", case[0]);
        }
        Ok(())
    }

    #[test]
    fn a_title_and_a_health_type_read_as_nodes() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        for case in node["healthCodes"].as_array().ok_or("no codes")? {
            assert_eq!(
                describe_aws_health_event_type(case[0].as_str().unwrap_or_default()),
                case[1]
            );
        }
        assert_eq!(change_title(" op ", "", false), "op");
        assert_eq!(change_title("op", " ", true), "Failed: op");
        assert_eq!(clamp(&"é".repeat(10), 5), "éééé…");
        Ok(())
    }

    #[test]
    fn attributed_entries_write_oneuptime_ai_and_own_session_attributes() -> TestResult {
        use crate::cloud_reads::ai_change_attribution::{CloudAiChangeJob, CloudAiChangeStep};
        use crate::cloud_reads::oneuptime_aws_sessions::AwsRolePurpose;

        let job_id = Uuid::new_v4();
        let suggestion_id = Uuid::new_v4();
        let ai_run_id = Uuid::new_v4();
        let incident_id = Uuid::new_v4();
        let alert_id = Uuid::new_v4();
        let account_row = Uuid::new_v4();
        let service_row = Uuid::new_v4();

        let change = CloudChange {
            kind: ChangeKind::Change,
            provider: "aws".to_string(),
            account_id: "123456789012".to_string(),
            region: "us-east-1".to_string(),
            time: Utc::now(),
            event_id: "evt-ai".to_string(),
            operation: "ecs:UpdateService".to_string(),
            actor: "oneuptime-ai-scale-out-1a2b3c4d".to_string(),
            actor_identity: Some(
                "arn:aws:sts::123456789012:assumed-role/OneUptimeAiAgentWrite/oneuptime-ai-scale-out-1a2b3c4d"
                    .to_string(),
            ),
            actor_session: None,
            grants_access: None,
            changes_posture: None,
            removes_protection: None,
            resources: vec![TouchedResource {
                id: "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api".to_string(),
                resource_type: None,
            }],
            failed: false,
            title: None,
            description: None,
        };
        let resource = IndexEntry {
            id: service_row,
            name: "checkout-api".to_string(),
        };
        let fix_job = CloudAiChangeJob {
            job_id,
            step: CloudAiChangeStep::Fix,
            from: Utc::now(),
            to: Some(Utc::now()),
            target_id: None,
            target_row_id: Some(service_row),
            suggestion_id: Some(suggestion_id),
            ai_run_id: Some(ai_run_id),
            incident_id: Some(incident_id),
            alert_id: Some(alert_id),
        };
        let own_session = OneUptimeAwsSessionKey {
            connection_id: Uuid::new_v4().to_string(),
            role_arn: "arn:aws:iam::123456789012:role/OneUptimeReadOnly".to_string(),
            purpose: AwsRolePurpose::CloudConnect,
            issued_at_ms: 1000,
            expires_at_ms: 2000,
        };

        // AI fix takes precedence over own session and writes incidentId (not alertId when both set).
        let entry = build_entry_with_attribution(
            &change,
            Some(&resource),
            Some(account_row),
            Some(&CloudAiChangeMatch {
                job: Some(fix_job.clone()),
            }),
            Some(&own_session),
        );
        assert_eq!(
            entry.attributes.get(attribute::MADE_BY).map(String::as_str),
            Some(MADE_BY_ONEUPTIME_AI)
        );
        assert_eq!(
            entry
                .attributes
                .get(attribute::RUNNER_JOB_ID)
                .map(String::as_str),
            Some(job_id.to_string().as_str())
        );
        assert_eq!(
            entry.attributes.get(attribute::AI_STEP).map(String::as_str),
            Some("fix")
        );
        assert_eq!(
            entry
                .attributes
                .get(attribute::AUTO_REMEDIATION_SUGGESTION_ID)
                .map(String::as_str),
            Some(suggestion_id.to_string().as_str())
        );
        assert_eq!(
            entry
                .attributes
                .get(attribute::AI_RUN_ID)
                .map(String::as_str),
            Some(ai_run_id.to_string().as_str())
        );
        assert_eq!(
            entry
                .attributes
                .get(attribute::INCIDENT_ID)
                .map(String::as_str),
            Some(incident_id.to_string().as_str())
        );
        assert!(!entry.attributes.contains_key(attribute::ALERT_ID));

        // Alert + rollback.
        let rollback = build_entry_with_attribution(
            &change,
            None,
            Some(account_row),
            Some(&CloudAiChangeMatch {
                job: Some(CloudAiChangeJob {
                    step: CloudAiChangeStep::Rollback,
                    incident_id: None,
                    alert_id: Some(alert_id),
                    ..fix_job.clone()
                }),
            }),
            None,
        );
        assert_eq!(
            rollback
                .attributes
                .get(attribute::AI_STEP)
                .map(String::as_str),
            Some("rollback")
        );
        assert_eq!(
            rollback
                .attributes
                .get(attribute::ALERT_ID)
                .map(String::as_str),
            Some(alert_id.to_string().as_str())
        );
        assert!(!rollback.attributes.contains_key(attribute::INCIDENT_ID));

        // AI match without a job sets made_by only.
        let no_job = build_entry_with_attribution(
            &change,
            None,
            Some(account_row),
            Some(&CloudAiChangeMatch { job: None }),
            None,
        );
        assert_eq!(
            no_job
                .attributes
                .get(attribute::MADE_BY)
                .map(String::as_str),
            Some(MADE_BY_ONEUPTIME_AI)
        );
        assert!(!no_job.attributes.contains_key(attribute::RUNNER_JOB_ID));
        assert!(!no_job.attributes.contains_key(attribute::AI_STEP));

        // Own AWS session sets oneuptime-cloud-connection.
        let own = build_entry_with_attribution(
            &change,
            None,
            Some(account_row),
            None,
            Some(&own_session),
        );
        assert_eq!(
            own.attributes.get(attribute::MADE_BY).map(String::as_str),
            Some(MADE_BY_CLOUD_CONNECTION)
        );

        // Health events never receive made_by even if passed.
        let health = CloudChange {
            kind: ChangeKind::Health,
            ..change
        };
        let health_entry = build_entry_with_attribution(
            &health,
            None,
            Some(account_row),
            Some(&CloudAiChangeMatch { job: Some(fix_job) }),
            Some(&own_session),
        );
        assert!(!health_entry.attributes.contains_key(attribute::MADE_BY));
        Ok(())
    }

    /// A change that somebody made at `time`, called `event_id`.
    fn change_at(time: DateTime<Utc>, event_id: &str) -> CloudChange {
        CloudChange {
            kind: ChangeKind::Change,
            provider: "aws".into(),
            account_id: "111111111111".into(),
            region: "us-east-1".into(),
            time,
            event_id: event_id.into(),
            operation: "ec2:AuthorizeSecurityGroupIngress".into(),
            actor: "alice".into(),
            actor_identity: None,
            actor_session: None,
            grants_access: None,
            changes_posture: None,
            removes_protection: None,
            resources: Vec::new(),
            failed: false,
            title: Some("Updated security group".into()),
            description: None,
        }
    }

    /// A read that stopped before it wrote a change leaves it to one that comes later, and a read
    /// that meets another at it hands the change back (#18860).
    #[tokio::test]
    async fn a_change_counts_as_recorded_once_it_is_written() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let Some((_ch, clickhouse)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?
        else {
            return Ok(());
        };
        let (project, now) = (Uuid::new_v4(), Utc::now());
        let change = change_at(now, "evt-1");
        let key = claim_key(project, &change);
        let changes = [change.clone(), change];
        let cache = ou_cache::LocalCacheBackend::new(32);
        let sink = ChangeSink {
            pool: &pool,
            claims: Some(&cache),
            cache: Some(&cache),
            clickhouse: Some(&clickhouse),
        };
        let is_claimed = async {
            while !matches!(cache.get(&key).await, Ok(Some(_))) {
                tokio::task::yield_now().await;
            }
        };
        tokio::select! {
            biased;
            outcome = record(&sink, project, "aws", &changes[..1], now) => {
                return Err(format!("it was not stopped: {outcome:?}").into());
            }
            () = is_claimed => {}
        }

        let meanwhile = record(&sink, project, "aws", &changes[..1], now).await;
        assert_eq!(meanwhile.being_written, ["evt-1"]);
        assert_eq!((meanwhile.recorded, meanwhile.already_recorded), (0, 0));

        // The claim lapses ten minutes after it was made.
        cache.delete(&key).await?;
        for (recorded, already_recorded) in [(1, 1), (0, 2)] {
            let outcome = record(&sink, project, "aws", &changes, now).await;
            assert_eq!(outcome.recorded, recorded, "{outcome:?}");
            assert_eq!(outcome.already_recorded, already_recorded, "{outcome:?}");
            assert!(outcome.unwritten.is_empty(), "{outcome:?}");
            assert!(outcome.being_written.is_empty(), "{outcome:?}");
        }
        let written: Vec<Value> = clickhouse
            .query_json_rows("SELECT title FROM ChangeEventV1")
            .await?;
        assert_eq!(written.len(), 1, "{written:?}");
        Ok(())
    }

    #[tokio::test]
    async fn record_changes_unconfigured_and_unreachable_clickhouse_releases_and_returns_unwritten(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let now = Utc::now();
        let change = change_at(now, "evt-fail-ch-1");
        let cache = ou_cache::LocalCacheBackend::new(32);

        // 1. Empty slice -> default outcome
        let no_ch_sink = ChangeSink {
            pool: &pool,
            claims: Some(&cache),
            cache: Some(&cache),
            clickhouse: None,
        };
        assert_eq!(
            record(&no_ch_sink, pid, "aws", &[], now)
                .await
                .unwritten
                .len(),
            0
        );

        // 2. ClickHouse None -> releases claim & returns unwritten
        let none_out = record(&no_ch_sink, pid, "aws", std::slice::from_ref(&change), now).await;
        assert_eq!(none_out.unwritten, vec!["evt-fail-ch-1".to_string()]);

        // 3. Unreachable ClickHouse -> fails insert, releases claim, returns unwritten (lines 784-794)
        let mut bad_cfg = ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1");
        bad_cfg.request_timeout = std::time::Duration::from_millis(200);
        let bad_ch = ou_db_ch::ClickHouseClient::new(bad_cfg)?;
        let bad_sink = ChangeSink {
            pool: &pool,
            claims: Some(&cache),
            cache: Some(&cache),
            clickhouse: Some(&bad_ch),
        };
        let bad_out = record(&bad_sink, pid, "aws", &[change], now).await;
        assert_eq!(bad_out.recorded, 0);
        assert_eq!(bad_out.unwritten, vec!["evt-fail-ch-1".to_string()]);
        Ok(())
    }
}
