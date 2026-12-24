//! Where an OpenStack event goes once its log is stored (`OpenStackEventRecorder.ts` and
//! `OpenStackEventEntries.ts`):
//!
//! - a change event, for what is worth a marker: the part's charts and Feed tab, and a
//!   suspect for OneUptime AI;
//! - a line on the cloud's feed, bounded ([`FEED_LINES_PER_HOUR`]);
//! - `OpenStackResource.stateChangedAt`, with when it really happened rather than when the
//!   next scrape noticed. A part the scrape has not seen yet is remembered for a little
//!   while and written when it does ([`apply_pending_state_changes`]).
//!
//! Best effort, as every inventory write on the log path is: the logs are already stored,
//! and nothing here ever fails the batch. A batch sent again writes its feed lines once.
//!
//! What OneUptime AI changed on a cloud is recorded the same way ([`fixes`]).

pub(crate) mod fixes;

use super::kind;
use super::notifications::{
    attribute, Importance, OpenStackEvent, Outcome, EVENT_HOST_ATTRIBUTE, EVENT_SERVICE_ATTRIBUTE,
    PROBE_ACTION_MESSAGE_PREFIX,
};
use super::short_host_name;
use crate::inventory::heartbeat;
use crate::otlp_codec::TABLE_CHANGE_EVENT_V1;
use crate::wal_writer::WalBatchWriter;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use fred::prelude::LuaInterface;
use ou_cache::{AtomicCacheBackend, CacheBackend, ValkeyCacheBackend};
use ou_db_ch::change_events::{
    build_change_event_db_row, ParsedChangeEventEntry, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable, RED_500};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::types::Uuid;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

/// The most lines one batch puts on a cloud's feed.
pub const FEED_LINES_PER_BATCH: usize = 25;
/// The most lines one hour puts on a cloud's feed.
pub const FEED_LINES_PER_HOUR: u64 = 300;

const FEED_NAMESPACE: &str = "openstack-event-feed";
const FEED_RETRY_MEMORY: Duration = Duration::from_secs(24 * 60 * 60);
const FEED_HOUR: Duration = Duration::from_secs(60 * 60);

const PENDING_NAMESPACE: &str = "openstack-event-pending-state";
/// Long enough for the scrape of the slowest service to come round twice.
const PENDING_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_PENDING_STATE_CHANGES: usize = 500;

/// A cloud that sends Nova's notifications says what its instances did itself, and a
/// probe's reading of the same thing would say it twice.
const NOTIFIED_NAMESPACE: &str = "openstack-event-nova-notifying";
const NOTIFIED_MEMORY: Duration = Duration::from_secs(60 * 60);
const PROBE_ACTION_NAMESPACE: &str = "openstack-event-probe-action";
const PROBE_ACTION_MEMORY: Duration = Duration::from_secs(24 * 60 * 60);

/// Nova with `notification_format = both` says each thing in two forms. A cloud heard
/// using the newer is read by that alone.
const VERSIONED_NAMESPACE: &str = "openstack-event-nova-versioned";
const UNVERSIONED_EVENT_PREFIX: &str = "compute.instance.";

/// A date from a clock that is ahead would hold every later change back.
const MAX_STATE_CHANGE_CLOCK_SKEW: ChronoDuration = ChronoDuration::minutes(10);

/// `OpenStackCloudFeed`.
const CLOUD_FEED: FeedTable = FeedTable {
    table: "OpenStackCloudFeed",
    record_column: "openStackCloudId",
    event_type_column: "openStackCloudFeedEventType",
};
/// `OpenStackCloudFeedEventType.LifecycleEvent`.
const LIFECYCLE_EVENT: &str = "LifecycleEvent";

/// The series label a part's chart is filtered by.
pub const CHART_ID_ATTRIBUTE: &str = "id";
/// The series label a host's chart is filtered by.
pub const CHART_HOST_ATTRIBUTE: &str = "hostname";
/// `cloud.provider` of an OpenStack cloud's changes.
pub const CLOUD_PROVIDER: &str = "openstack";
/// `OPENSTACK_CLOUD_LOG_ATTRIBUTE`: the cloud a log record is of.
pub const CLOUD_LOG_ATTRIBUTE: &str = "resource.openstack.cloud.name";

/// `ChangeEventAttribute`: what a change event says of itself.
mod change_attribute {
    pub(super) const SOURCE: &str = "oneuptime.change.source";
    pub(super) const STATUS: &str = "oneuptime.change.status";
    pub(super) const RESOURCE_TYPE: &str = "oneuptime.resource.type";
    pub(super) const RESOURCE_ID: &str = "oneuptime.resource.id";
    pub(super) const CLOUD_PROVIDER: &str = "cloud.provider";
    pub(super) const CLOUD_REGION: &str = "cloud.region";
    pub(super) const CLOUD_RESOURCE_ID: &str = "cloud.resource_id";
    pub(super) const CLOUD_RESOURCE_NAME: &str = "oneuptime.cloud.resource_name";
    pub(super) const CLOUD_OPERATION: &str = "oneuptime.cloud.operation";
    pub(super) const CLOUD_ACTOR: &str = "oneuptime.cloud.actor";
    pub(super) const CLOUD_EVENT_ID: &str = "oneuptime.cloud.event_id";
}

/// `ChangeEventType.OpenStackEvent`.
pub const CHANGE_EVENT_TYPE: &str = "openstack-event";
/// `ChangeEventSource.OpenStack`.
const CHANGE_EVENT_SOURCE: &str = "openstack";
/// `ServiceType.OpenStackCloud`.
const RESOURCE_TYPE: &str = "OpenStackCloud";

/// `OpenStackRecordedEvent`: one event, with what its record said beside it.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedEvent {
    /// What the notification says happened.
    pub event: OpenStackEvent,
    /// When it happened: the notification's time, else the record's.
    pub time: DateTime<Utc>,
    /// The region its record is of.
    pub region: String,
    /// The service its record says it came from.
    pub service: String,
    /// The machine its record says it came from.
    pub host: String,
}

/// `OpenStackEventBufferEntry`: one cloud's events of one batch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BufferEntry {
    /// The cloud's name, as its records say it.
    pub cloud_name: String,
    /// Its events, in the order they arrived.
    pub events: Vec<RecordedEvent>,
}

/// The events of one batch, by the id of the cloud they are of.
#[derive(Debug, Clone, Default)]
pub struct EventBuffer {
    clouds: BTreeMap<String, BufferEntry>,
}

impl EventBuffer {
    /// An empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// `bufferOpenStackEvent`: remembers what one notification of the cloud `cloud_id`
    /// says, with the time it says it happened, else the record's `at`. Only for a record
    /// the drop filters kept.
    pub fn push(
        &mut self,
        cloud_id: &str,
        attributes: &BTreeMap<String, String>,
        event: OpenStackEvent,
        at: DateTime<Utc>,
    ) {
        let text = |key: &str| attributes.get(key).cloned().unwrap_or_default();
        let entry = self
            .clouds
            .entry(cloud_id.to_string())
            .or_insert_with(|| BufferEntry {
                cloud_name: text(CLOUD_LOG_ATTRIBUTE),
                events: Vec::new(),
            });
        entry.events.push(RecordedEvent {
            time: event.time.unwrap_or(at),
            event,
            region: text("resource.openstack.region.name"),
            service: text(EVENT_SERVICE_ATTRIBUTE),
            host: text(EVENT_HOST_ATTRIBUTE),
        });
    }

    /// Whether no cloud has an event.
    pub fn is_empty(&self) -> bool {
        self.clouds.is_empty()
    }

    /// Each cloud's id and its events.
    pub fn into_entries(self) -> impl Iterator<Item = (String, BufferEntry)> {
        self.clouds.into_iter()
    }
}

/// Whether a probe read this of Nova, rather than Nova saying it.
pub fn is_probe_action(recorded: &RecordedEvent) -> bool {
    recorded
        .event
        .message_id
        .starts_with(PROBE_ACTION_MESSAGE_PREFIX)
}

/// Whether this is Nova itself speaking about an instance.
pub fn is_nova_instance_notification(recorded: &RecordedEvent) -> bool {
    !is_probe_action(recorded)
        && recorded
            .event
            .part
            .as_ref()
            .is_some_and(|part| part.kind == kind::INSTANCE)
}

fn is_unversioned_notification(recorded: &RecordedEvent) -> bool {
    recorded
        .event
        .event_type
        .starts_with(UNVERSIONED_EVENT_PREFIX)
}

fn is_versioned_notification(recorded: &RecordedEvent) -> bool {
    is_nova_instance_notification(recorded) && !is_unversioned_notification(recorded)
}

fn read_event_key(recorded: &RecordedEvent) -> String {
    let event = &recorded.event;
    if !event.message_id.is_empty() {
        return event.message_id.clone();
    }
    format!(
        "{}/{}/{}",
        event.event_type,
        event.part.as_ref().map_or("", |part| part.id.as_str()),
        recorded.time.timestamp_millis()
    )
}

fn hash_of(values: &[String]) -> String {
    let digest = Sha256::digest(values.join("\n").as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `ChangeEventStatus` of an event's outcome.
fn status_of(event: &OpenStackEvent) -> &'static str {
    match event.outcome {
        Outcome::Failed => "failed",
        Outcome::Succeeded | Outcome::Changed => "succeeded",
        Outcome::Started => "",
    }
}

/// `buildOpenStackChangeEntry`: one event, as the change event it is recorded as. It says
/// what it is about three ways: the cloud (`oneuptime.resource.*`), for an incident linked
/// to it; the part (`cloud.resource_id` and its series' labels), for its charts' markers;
/// and `cloud.provider`, so a busy cloud does not crowd a deploy out of an investigation.
pub fn change_entry(
    recorded: &RecordedEvent,
    cloud_id: &str,
    cloud_name: &str,
) -> ParsedChangeEventEntry {
    let event = &recorded.event;
    let mut attributes: BTreeMap<String, String> = BTreeMap::new();
    for (key, value) in [
        (change_attribute::SOURCE, CHANGE_EVENT_SOURCE),
        (change_attribute::RESOURCE_TYPE, RESOURCE_TYPE),
        (change_attribute::RESOURCE_ID, cloud_id),
        (change_attribute::CLOUD_PROVIDER, CLOUD_PROVIDER),
        (change_attribute::CLOUD_OPERATION, event.event_type.as_str()),
        // As a chart of the cloud is filtered, whichever spelling it uses.
        ("openstack.cloud.name", cloud_name),
        (CLOUD_LOG_ATTRIBUTE, cloud_name),
        (attribute::TYPE, event.event_type.as_str()),
        (attribute::OUTCOME, event.outcome.as_str()),
    ] {
        attributes.insert(key.to_string(), value.to_string());
    }
    let mut set = |key: &str, value: &str| {
        if !value.is_empty() {
            attributes.insert(key.to_string(), value.to_string());
        }
    };
    set(change_attribute::STATUS, status_of(event));
    set(change_attribute::CLOUD_REGION, &recorded.region);
    set(change_attribute::CLOUD_ACTOR, &event.user_id);
    set(change_attribute::CLOUD_EVENT_ID, &event.message_id);
    set(attribute::REASON, &event.reason);
    set(attribute::EXCEPTION, &event.exception);
    set("openstack.request_id", &event.request_id);
    set("openstack.project_id", &event.project_id);
    set("openstack.instance_id", &event.instance_id);
    // The binary that wrote it, which its own service's page goes by.
    let service = [
        event.part.as_ref().map_or("", |part| part.binary.as_str()),
        recorded.service.as_str(),
        event.publisher_service.as_str(),
    ]
    .into_iter()
    .find(|value| !value.is_empty())
    .unwrap_or("");
    set(EVENT_SERVICE_ATTRIBUTE, service);
    let host = if event.host.is_empty() {
        recorded.host.as_str()
    } else {
        event.host.as_str()
    };
    set(EVENT_HOST_ATTRIBUTE, short_host_name(host));
    // A hypervisor's charts are filtered by Nova's name for it, a service's by the short one.
    set(
        CHART_HOST_ATTRIBUTE,
        if event.hypervisor.is_empty() {
            host
        } else {
            event.hypervisor.as_str()
        },
    );
    if let Some(part) = event.part.as_ref() {
        set(attribute::PART_KIND, part.kind);
        set(attribute::PART_ID, &part.id);
        set(attribute::PART_NAME, &part.name);
        set(change_attribute::CLOUD_RESOURCE_ID, &part.id);
        set(change_attribute::CLOUD_RESOURCE_NAME, &part.name);
        set(CHART_ID_ATTRIBUTE, &part.id);
    }
    ParsedChangeEventEntry {
        time: Some(recorded.time),
        event_type: CHANGE_EVENT_TYPE.to_string(),
        title: event.title.clone(),
        description: event.reason.clone(),
        attributes,
    }
}

/// `buildOpenStackFeedLine`: one event, as its line on the cloud's feed.
pub fn feed_line(recorded: &RecordedEvent) -> MarkdownText {
    let event = &recorded.event;
    let mark = if event.outcome == Outcome::Failed {
        "❌"
    } else {
        "🔔"
    };
    let who = if event.user_id.is_empty() {
        FeedMarkdown::as_markdown("")
    } else {
        let code = FeedMarkdown::code(&event.user_id);
        FeedMarkdown::template(&[" by ", ""], &[MarkdownArg::Markdown(&code)])
    };
    let mark = FeedMarkdown::as_markdown(mark);
    let event_type = FeedMarkdown::code(&event.event_type);
    FeedMarkdown::template(
        &["", " ", "", " (", ")"],
        &[
            MarkdownArg::Markdown(&mark),
            MarkdownArg::Text(&event.title),
            MarkdownArg::Markdown(&who),
            MarkdownArg::Markdown(&event_type),
        ],
    )
}

/// `buildOpenStackFeedSummaryLine`: when more happened in one batch than a feed should say
/// line by line.
pub fn feed_summary_line(count: usize) -> MarkdownText {
    FeedMarkdown::template(
        &[
            "🔔 ",
            " more OpenStack events in the same moment. The cloud's Logs page has every one.",
        ],
        &[MarkdownArg::Text(&count.to_string())],
    )
}

/// `chooseOpenStackFeedEvents`: the most of them a feed shows, the failures first, in the
/// order they happened, and how many that leaves out.
pub fn choose_feed_events(events: &[RecordedEvent], limit: usize) -> (Vec<&RecordedEvent>, usize) {
    let failed = events
        .iter()
        .filter(|recorded| recorded.event.outcome == Outcome::Failed);
    let others = events
        .iter()
        .filter(|recorded| recorded.event.outcome != Outcome::Failed);
    let mut chosen: Vec<&RecordedEvent> = failed.chain(others).take(limit).collect();
    chosen.sort_by_key(|recorded| recorded.time);
    let left_out = events.len().saturating_sub(chosen.len());
    (chosen, left_out)
}

/// `OpenStackStateChange`: when a part changed state, by what names it: its own id, or for
/// a worker, its binary and host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateChange {
    /// The part's kind.
    pub kind: String,
    /// Its id; empty for a worker.
    pub external_id: String,
    /// A worker's binary.
    pub binary: String,
    /// A worker's host.
    pub host: String,
    /// When it changed.
    pub at: DateTime<Utc>,
}

impl StateChange {
    fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "externalId": self.external_id,
            "binary": self.binary,
            "host": self.host,
            "at": self.at.to_rfc3339_opts(SecondsFormat::Millis, true),
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let kind = value.get("kind")?.as_str()?.to_string();
        let at = value
            .get("at")
            .and_then(Value::as_str)
            .and_then(crate::inventory::js::parse_js_date)?;
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        Some(Self {
            kind,
            external_id: text("externalId"),
            binary: text("binary"),
            host: text("host"),
            at,
        })
    }
}

/// `toOpenStackStateChanges`: the newest change of each part, as the update wants it.
pub fn to_state_changes(events: &[RecordedEvent]) -> Vec<StateChange> {
    let mut newest: Vec<StateChange> = Vec::new();
    let mut at_index: HashMap<String, usize> = HashMap::new();
    for recorded in events {
        let event = &recorded.event;
        let Some(part) = event.part.as_ref().filter(|_| event.moves_state) else {
            continue;
        };
        let is_service = part.kind == kind::SERVICE;
        let change = StateChange {
            kind: part.kind.to_string(),
            external_id: if is_service {
                String::new()
            } else {
                part.id.clone()
            },
            binary: if is_service {
                part.binary.clone()
            } else {
                String::new()
            },
            host: if is_service {
                event.host.clone()
            } else {
                String::new()
            },
            at: recorded.time,
        };
        let key = format!(
            "{}/{}/{}/{}",
            change.kind, change.external_id, change.binary, change.host
        );
        match at_index.get(&key) {
            Some(&index) => {
                if newest[index].at < change.at {
                    newest[index] = change;
                }
            }
            None => {
                at_index.insert(key, newest.len());
                newest.push(change);
            }
        }
    }
    newest
}

fn parse_uuid(id: &str) -> Result<Uuid, sqlx::Error> {
    Uuid::parse_str(id).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

/// `OpenStackResourceService.recordStateChanges`: when parts really changed state, from what
/// the cloud's notifications say. An event only ever moves a date forward, except over a
/// date a scrape set in the same round, which is the scrape's and never the real one.
/// Returns the changes that matched no row: a part the scrape has not reported yet.
pub async fn record_state_changes(
    pool: &PgPool,
    project_id: &str,
    cloud_id: &str,
    changes: &[StateChange],
    now: DateTime<Utc>,
) -> Result<Vec<StateChange>, sqlx::Error> {
    let project = parse_uuid(project_id)?;
    let cloud = parse_uuid(cloud_id)?;
    let usable: Vec<&StateChange> = changes
        .iter()
        .filter(|change| change.at <= now + MAX_STATE_CHANGE_CLOCK_SKEW)
        .collect();
    let by_id: Vec<&StateChange> = usable
        .iter()
        .copied()
        .filter(|change| !change.external_id.is_empty())
        .collect();
    let services: Vec<&StateChange> = usable
        .iter()
        .copied()
        .filter(|change| {
            change.external_id.is_empty() && !change.binary.is_empty() && !change.host.is_empty()
        })
        .collect();
    let mut unmatched = Vec::new();

    if !by_id.is_empty() {
        let kinds: Vec<String> = by_id.iter().map(|change| change.kind.clone()).collect();
        let ids: Vec<String> = by_id
            .iter()
            .map(|change| change.external_id.clone())
            .collect();
        let ats: Vec<DateTime<Utc>> = by_id.iter().map(|change| change.at).collect();
        let found: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT DISTINCT ON (part."kind", part."externalId") part."kind", part."externalId"
               FROM "OpenStackResource" AS part
               JOIN unnest($3::text[], $4::text[]) AS change("kind", "externalId")
                 ON part."kind" = change."kind" AND part."externalId" = change."externalId"
               WHERE part."projectId" = $1 AND part."openStackCloudId" = $2"#,
        )
        .bind(project)
        .bind(cloud)
        .bind(&kinds)
        .bind(&ids)
        .fetch_all(pool)
        .await?;
        sqlx::query(
            r#"UPDATE "OpenStackResource" AS part
               SET "stateChangedAt" = change."at", "updatedAt" = now()
               FROM unnest($3::text[], $4::text[], $5::timestamptz[])
                 AS change("kind", "externalId", "at")
               WHERE part."projectId" = $1 AND part."openStackCloudId" = $2
                 AND part."kind" = change."kind" AND part."externalId" = change."externalId"
                 AND (
                   part."stateChangedAt" IS NULL
                   OR part."stateChangedAt" < change."at"
                   OR (
                     part."stateChangedAt" = part."lastSeenAt"
                     AND change."at" > part."stateChangedAt" - interval '10 minutes'
                   )
                 )"#,
        )
        .bind(project)
        .bind(cloud)
        .bind(&kinds)
        .bind(&ids)
        .bind(&ats)
        .execute(pool)
        .await?;
        for change in by_id {
            let is_found = found
                .iter()
                .any(|(kind, id)| *kind == change.kind && *id == change.external_id);
            if !is_found {
                unmatched.push(change.clone());
            }
        }
    }

    if !services.is_empty() {
        // A worker's id holds its region, which a notification does not say, so it is
        // found by its binary and host, which Nova's service list and its notifications
        // both write the same way.
        let binaries: Vec<String> = services
            .iter()
            .map(|change| change.binary.clone())
            .collect();
        let hosts: Vec<String> = services.iter().map(|change| change.host.clone()).collect();
        let ats: Vec<DateTime<Utc>> = services.iter().map(|change| change.at).collect();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "OpenStackResource" AS part
               SET "stateChangedAt" = change."at", "updatedAt" = now()
               FROM unnest($3::text[], $4::text[], $5::timestamptz[])
                 AS change("binary", "host", "at")
               WHERE part."projectId" = $1 AND part."openStackCloudId" = $2
                 AND part."kind" = '{service}'
                 AND part."name" = change."binary"
                 AND part."facts"->>'host' = change."host"
                 AND (
                   part."stateChangedAt" IS NULL
                   OR part."stateChangedAt" < change."at"
                   OR (
                     part."stateChangedAt" = part."lastSeenAt"
                     AND change."at" > part."stateChangedAt" - interval '10 minutes'
                   )
                 )"#,
            service = kind::SERVICE
        )))
        .bind(project)
        .bind(cloud)
        .bind(&binaries)
        .bind(&hosts)
        .bind(&ats)
        .execute(pool)
        .await?;
    }

    Ok(unmatched)
}

fn cache_key(namespace: &str, key: &str) -> String {
    format!("{namespace}-{key}")
}

/// `GlobalCache.incrementIfBelow`: the count after adding one, or `None` when it has
/// reached `limit`. Its first increment starts its expiry.
async fn increment_if_below(
    valkey: &ValkeyCacheBackend,
    key: &str,
    limit: u64,
    ttl: Duration,
) -> Result<Option<u64>, String> {
    const SCRIPT: &str = "local current = tonumber(redis.call('GET', KEYS[1]) or '0') \
        if current >= tonumber(ARGV[1]) then return -1 end \
        local count = redis.call('INCR', KEYS[1]) \
        if count == 1 then redis.call('EXPIRE', KEYS[1], ARGV[2]) end \
        return count";
    let count: i64 = valkey
        .client()
        .eval(
            SCRIPT,
            vec![key.to_string()],
            vec![limit.to_string(), ttl.as_secs().to_string()],
        )
        .await
        .map_err(|error| error.to_string())?;
    Ok(u64::try_from(count).ok())
}

/// `OpenStackEventRecorder`: what one batch's events of one cloud become.
#[derive(Debug, Clone)]
pub struct EventRecorder<'a> {
    pool: &'a PgPool,
    wal_writer: &'a WalBatchWriter,
    valkey: Option<Arc<ValkeyCacheBackend>>,
}

impl<'a> EventRecorder<'a> {
    /// A recorder writing to `pool` and, through `wal_writer`, to ClickHouse, with the
    /// process's Valkey.
    pub fn new(pool: &'a PgPool, wal_writer: &'a WalBatchWriter) -> Self {
        Self {
            pool,
            wal_writer,
            valkey: heartbeat::valkey(),
        }
    }

    /// `record`: one batch's events of the cloud `cloud_id`. Never fails.
    pub async fn record(
        &self,
        project_id: &str,
        cloud_id: &str,
        entry: BufferEntry,
        now: DateTime<Utc>,
    ) {
        let events = self.without_older_form(cloud_id, entry.events).await;
        let events = self.without_probe_repeats(cloud_id, events).await;
        let changes: Vec<RecordedEvent> = events
            .iter()
            .filter(|recorded| recorded.event.importance == Importance::Change)
            .cloned()
            .collect();

        if let Err(error) = self
            .write_change_events(project_id, cloud_id, &entry.cloud_name, &changes, now)
            .await
        {
            tracing::warn!(
                "OpenStack change events could not be recorded for cloud {cloud_id}: {error}"
            );
        }
        if let Err(error) = self.write_feed_lines(project_id, cloud_id, &changes).await {
            tracing::warn!(
                "OpenStack feed lines could not be recorded for cloud {cloud_id}: {error}"
            );
        }
        if let Err(error) = self
            .write_state_changes(project_id, cloud_id, &events, now)
            .await
        {
            tracing::warn!(
                "OpenStack state changes could not be recorded for cloud {cloud_id}: {error}"
            );
        }
    }

    /// The batch without Nova's older form of what the cloud also says in its newer one.
    /// If the cache cannot answer, a repeat on a feed is better than an event left off it.
    async fn without_older_form(
        &self,
        cloud_id: &str,
        events: Vec<RecordedEvent>,
    ) -> Vec<RecordedEvent> {
        let Some(valkey) = self.valkey.as_deref() else {
            return events;
        };
        let key = cache_key(VERSIONED_NAMESPACE, cloud_id);
        let holds_versioned = events.iter().any(is_versioned_notification);
        if holds_versioned {
            if let Err(error) = valkey.set(&key, "1".to_string(), NOTIFIED_MEMORY).await {
                tracing::warn!("Nova's older notifications could not be checked for repeats on cloud {cloud_id}: {error}");
                return events;
            }
        }
        if !events.iter().any(is_unversioned_notification) {
            return events;
        }
        if !holds_versioned {
            match valkey.get(&key).await {
                Ok(Some(_)) => {}
                Ok(None) => return events,
                Err(error) => {
                    tracing::warn!("Nova's older notifications could not be checked for repeats on cloud {cloud_id}: {error}");
                    return events;
                }
            }
        }
        events
            .into_iter()
            .filter(|recorded| !is_unversioned_notification(recorded))
            .collect()
    }

    /// The batch without what a probe says that has been said already. If the cache cannot
    /// answer, a repeat on a feed is better than a failure left off it.
    async fn without_probe_repeats(
        &self,
        cloud_id: &str,
        events: Vec<RecordedEvent>,
    ) -> Vec<RecordedEvent> {
        let Some(valkey) = self.valkey.as_deref() else {
            return events;
        };
        let notified_key = cache_key(NOTIFIED_NAMESPACE, cloud_id);
        if events.iter().any(is_nova_instance_notification) {
            if let Err(error) = valkey
                .set(&notified_key, "1".to_string(), NOTIFIED_MEMORY)
                .await
            {
                tracing::warn!("OpenStack probe actions could not be checked for repeats on cloud {cloud_id}: {error}");
                return events;
            }
        }
        if !events.iter().any(is_probe_action) {
            return events;
        }
        let is_notified = match valkey.get(&notified_key).await {
            Ok(value) => value.is_some(),
            Err(error) => {
                tracing::warn!("OpenStack probe actions could not be checked for repeats on cloud {cloud_id}: {error}");
                return events;
            }
        };
        let mut kept = Vec::with_capacity(events.len());
        for recorded in &events {
            if !is_probe_action(recorded) {
                kept.push(recorded.clone());
                continue;
            }
            if is_notified {
                continue;
            }
            let key = cache_key(
                PROBE_ACTION_NAMESPACE,
                &format!(
                    "{cloud_id}:{}",
                    hash_of(std::slice::from_ref(&recorded.event.message_id))
                ),
            );
            match valkey
                .set_if_absent(&key, "1".to_string(), PROBE_ACTION_MEMORY)
                .await
            {
                Ok(true) => kept.push(recorded.clone()),
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!("OpenStack probe actions could not be checked for repeats on cloud {cloud_id}: {error}");
                    return events;
                }
            }
        }
        kept
    }

    async fn write_change_events(
        &self,
        project_id: &str,
        cloud_id: &str,
        cloud_name: &str,
        events: &[RecordedEvent],
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        if events.is_empty() {
            return Ok(());
        }
        let mut ndjson = Vec::new();
        for recorded in events {
            // Project-wide, as a cloud account's are.
            let row = build_change_event_db_row(
                &change_entry(recorded, cloud_id, cloud_name),
                project_id,
                None,
                DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
                None,
                now,
            );
            serde_json::to_writer(&mut ndjson, &row).map_err(|error| error.to_string())?;
            ndjson.push(b'\n');
        }
        self.wal_writer
            .commit_request_batches_for_project(
                project_id,
                vec![(TABLE_CHANGE_EVENT_V1.to_string(), ndjson, events.len())],
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn write_feed_lines(
        &self,
        project_id: &str,
        cloud_id: &str,
        events: &[RecordedEvent],
    ) -> Result<(), String> {
        if events.is_empty() {
            return Ok(());
        }
        let valkey = self.valkey.as_deref();
        // A batch sent again holds the same notifications, and a feed has no token that
        // would drop its second line.
        if let Some(valkey) = valkey {
            let keys: Vec<String> = events.iter().map(read_event_key).collect();
            let key = cache_key(FEED_NAMESPACE, &format!("{cloud_id}:{}", hash_of(&keys)));
            let is_first_time = valkey
                .set_if_absent(&key, "1".to_string(), FEED_RETRY_MEMORY)
                .await
                .map_err(|error| error.to_string())?;
            if !is_first_time {
                return Ok(());
            }
        }
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        let (chosen, left_out) = choose_feed_events(events, FEED_LINES_PER_BATCH);
        let hour_key = cache_key(FEED_NAMESPACE, &format!("hour:{cloud_id}"));
        for recorded in chosen {
            if let Some(valkey) = valkey {
                let allowed =
                    increment_if_below(valkey, &hour_key, FEED_LINES_PER_HOUR, FEED_HOUR).await?;
                if allowed.is_none() {
                    return Ok(());
                }
            }
            create_feed_item(
                &service,
                CLOUD_FEED,
                FeedItem {
                    record_id: cloud_id.to_string(),
                    project_id: project_id.to_string(),
                    event_type: LIFECYCLE_EVENT.to_string(),
                    feed_info_in_markdown: feed_line(recorded).into_string(),
                    display_color: (recorded.event.outcome == Outcome::Failed)
                        .then(|| RED_500.to_string()),
                    posted_at: Some(recorded.time.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    ..FeedItem::default()
                },
            )
            .await;
        }
        if left_out > 0 {
            create_feed_item(
                &service,
                CLOUD_FEED,
                FeedItem {
                    record_id: cloud_id.to_string(),
                    project_id: project_id.to_string(),
                    event_type: LIFECYCLE_EVENT.to_string(),
                    feed_info_in_markdown: feed_summary_line(left_out).into_string(),
                    ..FeedItem::default()
                },
            )
            .await;
        }
        Ok(())
    }

    async fn write_state_changes(
        &self,
        project_id: &str,
        cloud_id: &str,
        events: &[RecordedEvent],
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let changes = to_state_changes(events);
        if changes.is_empty() {
            return Ok(());
        }
        let unmatched = record_state_changes(self.pool, project_id, cloud_id, &changes, now)
            .await
            .map_err(|error| error.to_string())?;
        if unmatched.is_empty() {
            return Ok(());
        }
        let Some(valkey) = self.valkey.as_deref() else {
            return Ok(());
        };
        // Parts the scrape has not told the inventory about yet, kept from one writer to the
        // next by last-one-wins: losing one costs a date a scrape's length late.
        let key = cache_key(PENDING_NAMESPACE, cloud_id);
        let mut known = read_pending(valkey, &key).await?;
        known.extend(unmatched.iter().map(StateChange::to_json));
        let start = known.len().saturating_sub(MAX_PENDING_STATE_CHANGES);
        let kept: Vec<Value> = known.split_off(start);
        valkey
            .set(&key, json!({ "changes": kept }).to_string(), PENDING_TTL)
            .await
            .map_err(|error| error.to_string())
    }
}

async fn read_pending(valkey: &ValkeyCacheBackend, key: &str) -> Result<Vec<Value>, String> {
    let stored = valkey.get(key).await.map_err(|error| error.to_string())?;
    Ok(stored
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|pending| pending.get("changes").and_then(Value::as_array).cloned())
        .unwrap_or_default())
}

/// `applyPendingStateChanges`: after a scrape wrote the inventory, the state changes of the
/// parts it has just told it about. What still matches nothing is left for the next one,
/// until it ages out. Never fails: this runs on the metrics path.
pub async fn apply_pending_state_changes(
    pool: &PgPool,
    project_id: &str,
    cloud_id: &str,
    now: DateTime<Utc>,
) {
    let Some(valkey) = heartbeat::valkey() else {
        return;
    };
    let key = cache_key(PENDING_NAMESPACE, cloud_id);
    let applied: Result<(), String> = async {
        let stored = read_pending(&valkey, &key).await?;
        if stored.is_empty() {
            return Ok(());
        }
        let changes: Vec<StateChange> = stored.iter().filter_map(StateChange::from_json).collect();
        let unmatched = record_state_changes(pool, project_id, cloud_id, &changes, now)
            .await
            .map_err(|error| error.to_string())?;
        if unmatched.is_empty() {
            return valkey.delete(&key).await.map_err(|error| error.to_string());
        }
        let left: Vec<Value> = unmatched
            .iter()
            .filter(|change| {
                now - change.at < ChronoDuration::seconds(PENDING_TTL.as_secs() as i64)
            })
            .map(StateChange::to_json)
            .collect();
        valkey
            .set(&key, json!({ "changes": left }).to_string(), PENDING_TTL)
            .await
            .map_err(|error| error.to_string())
    }
    .await;
    if let Err(error) = applied {
        tracing::warn!(
            "OpenStack pending state changes could not be recorded for cloud {cloud_id}: {error}"
        );
    }
}

#[cfg(test)]
mod tests;
