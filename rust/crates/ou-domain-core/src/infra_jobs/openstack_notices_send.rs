//! `OpenStack:SendProjectNotices` (Node's `Workers/Jobs/OpenStack/SendProjectNotices.ts`, which
//! runs `OpenStackProjectNoticeSender`, and `OpenStackProjectPages`, at `9d77202ce4e`).
//!
//! Once a minute, what is over gets its second notice written, and what is waiting goes out.
//! Everything is asked again just before it goes, because a minute is long enough for an operator
//! to have turned a notice off or a project to have gone, and what was true when the part failed
//! doesn't decide what is true now.
//!
//! A notice goes out at most once. A row is taken by one worker before anything is sent, and one
//! left mid-send by a crash stays unsent and says so, rather than risk telling someone twice. Only
//! an answer that says nothing was accepted is tried again.
//!
//! What a notice says is [`ou_openstack::notice_text`], from the facts its delivery keeps and
//! nothing else; who it tells was written down when the incident opened or the maintenance was
//! planned (`crate::openstack_notice_writer`).

use crate::openstack_notice_writer::{existing_projects, recipient_of};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::StreamExt;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow};
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, is_private_hostname, pinned_client, trusting_process_roots,
    AddressTier, SsrfError, SsrfPolicy, WEBHOOK_PRIVATE_NETWORK_HINT,
};
use ou_markdown::email::render_email_markdown;
use ou_model_hooks::openstack_notice_deliveries::{record_if_new, DeliveryToRecord};
use ou_model_hooks::state_order::{
    reached_built_in, StateListDefinition, StateListRow, INCIDENT_STATE,
    SCHEDULED_MAINTENANCE_STATE,
};
use ou_notifications::blocked_projects::not_sent_reason;
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::webhook_address::mask_webhook_address_in;
use ou_openstack::js::iso;
use ou_openstack::notice_text::{write_notice, NoticeMessage};
use ou_openstack::project_notice::is_notice_armed;
use ou_runtime::job_failures::one_failed;
use ou_schema_ir::PgTableDescriptor;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;
use url::{Host, Url};
use uuid::Uuid;

/// The job's name, as Node's `RunCron` knows it.
pub const OPENSTACK_SEND_NOTICES_JOB: &str = "OpenStack:SendProjectNotices";

/// What a run takes, so a host with five hundred projects on it goes out over a few minutes
/// (`OPENSTACK_NOTICES_PER_RUN`).
pub const NOTICES_PER_RUN: i64 = 200;
/// How many times a send is tried (`OPENSTACK_NOTICE_ATTEMPTS`).
pub const NOTICE_ATTEMPTS: i32 = 3;
const RETRY_AFTER_MINUTES: i64 = 5;
/// Longer than a send can take: a row older than this lost its worker.
const SENDING_FOR_TOO_LONG_MINUTES: i64 = 15;
/// Recipients at once. One notice's rows go in order, so a repeat sees what went before it.
const NOTICES_AT_ONCE: usize = 10;
const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(10);
const EMAIL_TIMEOUT: Duration = Duration::from_secs(30);
/// The most of a webhook's answer read (`WEBHOOK_MAX_RESPONSE_BYTES`).
const WEBHOOK_MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// What a refused webhook address is called (`SafeWebhookRequest`'s default label).
const WEBHOOK_LABEL: &str = "Webhook URL";
/// What a webhook is sent as.
const USER_AGENT: &str = "OneUptime-Webhook/1.0";
/// As long as an announcement's title column holds (`ANNOUNCEMENT_TITLE_LENGTH`).
const ANNOUNCEMENT_TITLE_LENGTH: usize = 95;
/// How long a status message may be.
const STATUS_MESSAGE_LENGTH: usize = 490;
/// The open deliveries a page's row is weighed against.
const OPEN_ON_A_PAGE_READ: i64 = 1_000;

const OPENING_EVENTS: [&str; 2] = ["Incident Opened", "Maintenance Planned"];

/// What a lost send says (`giveUpOnLostSends`).
const LOST_SEND: &str = "The worker stopped while sending this, so it may or may not have gone out. It is not sent again, so that nobody is told twice.";

/// What a status page row's monitor is turned with (`OPENSTACK_PROJECT_USES_INCIDENT`,
/// `OPENSTACK_PROJECT_USES_BACK`).
const USES_AN_INCIDENT: &str = "Something this project uses has an incident.";
const USES_ARE_BACK: &str = "What this project uses is back.";

/// The services a project's own status page has rows for (`OpenStackStatusPageService`).
const PAGE_SERVICES: [&str; 6] = [
    "Compute",
    "Networking",
    "Block Storage",
    "Images",
    "Identity",
    "Load Balancing",
];

/// `closingEventOf`.
fn closing_event_of(event: &str) -> &'static str {
    if event == "Maintenance Planned" {
        "Maintenance Ended"
    } else {
        "Incident Resolved"
    }
}

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendRun {
    /// Deliveries closed, what they told of being over.
    pub closed: u64,
    /// Deliveries given up on, their worker lost mid-send.
    pub lost: u64,
    /// Deliveries sent.
    pub sent: u64,
    /// Deliveries skipped, or that failed or wait to be tried again.
    pub not_sent: u64,
}

impl SendRun {
    /// The run's summary.
    pub fn summary(&self) -> String {
        format!(
            "Sent {} OpenStack project notice(s), {} not sent; closed {}, gave up on {} lost mid-send.",
            self.sent, self.not_sent, self.closed, self.lost
        )
    }
}

/// One delivery, as a run reads it.
#[derive(Debug, Clone)]
struct Delivery {
    id: Uuid,
    project_id: Uuid,
    cloud_id: Uuid,
    notice_id: Uuid,
    open_stack_project_id: String,
    event: String,
    dedupe_key: String,
    part_key: String,
    incident_id: Option<Uuid>,
    scheduled_maintenance_id: Option<Uuid>,
    facts: Value,
    attempts: i32,
    closed_at: Option<DateTime<Utc>>,
}

const DELIVERY_COLUMNS: &str = r#""_id", "projectId", "openStackCloudId",
    "openStackProjectNoticeId", "openStackProjectId", "event", "dedupeKey", "partKey",
    "incidentId", "scheduledMaintenanceId", "facts", COALESCE("attempts", 0) AS "attempts",
    "closedAt""#;

fn delivery_of(row: &sqlx::postgres::PgRow) -> Result<Delivery, sqlx::Error> {
    // A row without one reads as naming nothing, and is told nothing.
    let id_of = |column: &str| -> Result<Uuid, sqlx::Error> {
        Ok(row
            .try_get::<Option<Uuid>, _>(column)?
            .unwrap_or_else(Uuid::nil))
    };
    Ok(Delivery {
        id: row.try_get("_id")?,
        project_id: id_of("projectId")?,
        cloud_id: id_of("openStackCloudId")?,
        notice_id: id_of("openStackProjectNoticeId")?,
        open_stack_project_id: row
            .try_get::<Option<String>, _>("openStackProjectId")?
            .unwrap_or_default(),
        event: row
            .try_get::<Option<String>, _>("event")?
            .unwrap_or_default(),
        dedupe_key: row
            .try_get::<Option<String>, _>("dedupeKey")?
            .unwrap_or_default(),
        part_key: row
            .try_get::<Option<String>, _>("partKey")?
            .unwrap_or_default(),
        incident_id: row.try_get("incidentId")?,
        scheduled_maintenance_id: row.try_get("scheduledMaintenanceId")?,
        facts: row
            .try_get::<Option<Value>, _>("facts")?
            .unwrap_or_else(|| json!({})),
        attempts: row.try_get("attempts")?,
        closed_at: row.try_get("closedAt")?,
    })
}

/// `run`: what is over, then what was lost mid-send, then what is due. `now` is asked where
/// Node asked the time.
pub async fn run_send_project_notices(
    deps: &ExecutorDeps,
    now: fn() -> DateTime<Utc>,
) -> Result<SendRun, sqlx::Error> {
    let closed = close_what_is_over(&deps.pool, now).await?;
    let lost = give_up_on_lost_sends(&deps.pool, now).await?;
    let (sent, not_sent) = send_what_is_due(deps, now).await?;
    Ok(SendRun {
        closed,
        lost,
        sent,
        not_sent,
    })
}

// ------------------------------------------------------------------------------------------
// What is over
// ------------------------------------------------------------------------------------------

/// A project's states of one list, as Node's `toStateListRow` reads them.
async fn project_states(
    pool: &PgPool,
    definition: &StateListDefinition,
    project_id: Uuid,
) -> Result<Vec<StateListRow>, sqlx::Error> {
    let flags: Vec<&'static str> = definition
        .built_ins
        .iter()
        .map(|built_in| built_in.flag)
        .collect();
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "name", "{order}"::float8 AS "order",
                  (EXTRACT(EPOCH FROM "createdAt") * 1000)::float8 AS "createdAt", {flags}
           FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        order = definition.order_column,
        table = definition.table,
        flags = flags
            .iter()
            .map(|flag| format!(r#"COALESCE("{flag}", FALSE) AS "{flag}""#))
            .collect::<Vec<_>>()
            .join(", "),
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let mut set = Vec::new();
            for flag in &flags {
                if row.try_get::<bool, _>(*flag)? {
                    set.push(*flag);
                }
            }
            Ok(StateListRow {
                id: row.try_get::<Uuid, _>("_id")?.to_string(),
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                order: row.try_get("order")?,
                created_at: row
                    .try_get::<Option<f64>, _>("createdAt")?
                    .map(|at| at.round() as i64),
                flags: set,
            })
        })
        .collect()
}

/// `ResolvedStateUtil.getResolvedStateIds`: the states an incident is resolved in, a project's
/// own after Resolved among them.
fn resolved_states(rows: &[StateListRow]) -> HashSet<String> {
    rows.iter()
        .filter(|row| {
            row.has("isResolvedState")
                || reached_built_in(&INCIDENT_STATE, rows, row) == Some("isResolvedState")
        })
        .map(|row| row.id.clone())
        .collect()
}

/// `getOverScheduledMaintenanceStateIds`: the states an event is over in
/// (`ScheduledMaintenanceStartUtil.hasEnded`: started, and no longer in progress).
fn over_states(rows: &[StateListRow]) -> HashSet<String> {
    let reached = |row: &StateListRow| reached_built_in(&SCHEDULED_MAINTENANCE_STATE, rows, row);
    let has_started = |row: &StateListRow| {
        if row.has("isOngoingState") || row.has("isEndedState") || row.has("isResolvedState") {
            return true;
        }
        if row.has("isScheduledState") {
            return false;
        }
        matches!(
            reached(row),
            Some("isOngoingState" | "isEndedState" | "isResolvedState")
        )
    };
    let is_in_progress = |row: &StateListRow| {
        if row.has("isOngoingState") {
            return true;
        }
        if row.has("isScheduledState") || row.has("isEndedState") || row.has("isResolvedState") {
            return false;
        }
        reached(row) == Some("isOngoingState")
    };
    rows.iter()
        .filter(|row| has_started(row) && !is_in_progress(row))
        .map(|row| row.id.clone())
        .collect()
}

/// What one kind of subject is over in: its table, the column holding its state, its project's
/// list of states, and which of them it is over in.
struct OverIn {
    table: &'static str,
    state_column: &'static str,
    definition: &'static StateListDefinition,
    states_over: fn(&[StateListRow]) -> HashSet<String>,
}

const INCIDENTS_OVER: OverIn = OverIn {
    table: "Incident",
    state_column: "currentIncidentStateId",
    definition: &INCIDENT_STATE,
    states_over: resolved_states,
};

const EVENTS_OVER: OverIn = OverIn {
    table: "ScheduledMaintenance",
    state_column: "currentScheduledMaintenanceStateId",
    definition: &SCHEDULED_MAINTENANCE_STATE,
    states_over: over_states,
};

/// Which of `ids` are found and not over: each in a state its project's list says it is not
/// over in. The states are read once a project.
async fn not_over(pool: &PgPool, ids: &[Uuid], kind: &OverIn) -> Result<Vec<Uuid>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "projectId", "{}" AS "state" FROM "{}"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        kind.state_column, kind.table
    )))
    .bind(ids)
    .fetch_all(pool)
    .await?;
    let mut over_in: HashMap<Uuid, HashSet<String>> = HashMap::new();
    let mut not_over = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let project_id: Option<Uuid> = row.try_get("projectId")?;
        let state: Option<Uuid> = row.try_get("state")?;
        let states = match over_in.entry(project_id.unwrap_or_else(Uuid::nil)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(match project_id {
                Some(project_id) => {
                    (kind.states_over)(&project_states(pool, kind.definition, project_id).await?)
                }
                None => HashSet::new(),
            }),
        };
        if !state.is_some_and(|state| states.contains(&state.to_string())) {
            not_over.push(id);
        }
    }
    Ok(not_over)
}

/// `readSubjectsThatAreOver`: the incidents resolved and the maintenance events over, of those
/// `named` in pairs, each by its project's own list of states; one not found was deleted, and is
/// over too.
async fn subjects_that_are_over(
    pool: &PgPool,
    named: &[(Option<Uuid>, Option<Uuid>)],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    let incidents: Vec<Uuid> = named.iter().filter_map(|(incident, _)| *incident).collect();
    let events: Vec<Uuid> = named.iter().filter_map(|(_, event)| *event).collect();
    let mut over: HashSet<Uuid> = incidents.iter().chain(&events).copied().collect();
    for id in not_over(pool, &incidents, &INCIDENTS_OVER).await? {
        over.remove(&id);
    }
    for id in not_over(pool, &events, &EVENTS_OVER).await? {
        over.remove(&id);
    }
    Ok(over)
}

/// `closeWhatIsOver`: an incident resolved or a maintenance event over: when nothing else still
/// holds the part, whoever was told it opened is told it is over, and what was opened is closed.
/// Nobody is told something ended who was never told it began.
///
/// It is closed last: nothing looks at a closed opening again, so a run that stops before it told
/// of the end leaves that to the next one.
async fn close_what_is_over(pool: &PgPool, now: fn() -> DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let opening = OPENING_EVENTS.map(str::to_string).to_vec();
    let named: Vec<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT DISTINCT "incidentId", "scheduledMaintenanceId"
           FROM "OpenStackProjectNoticeDelivery"
           WHERE "closedAt" IS NULL AND "event" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(&opening)
    .fetch_all(pool)
    .await?;
    let over = Vec::from_iter(subjects_that_are_over(pool, &named).await?);
    if over.is_empty() {
        return Ok(0);
    }
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {DELIVERY_COLUMNS}, EXISTS (
               SELECT 1 FROM "OpenStackProjectNoticeDelivery" other
               WHERE other."openStackProjectNoticeId" = opened."openStackProjectNoticeId"
                 AND other."partKey" = opened."partKey"
                 AND other."closedAt" IS NULL AND other."event" = ANY($1)
                 AND other."deletedAt" IS NULL
                 AND (COALESCE(other."incidentId", other."scheduledMaintenanceId") = ANY($2))
                     IS NOT TRUE
           ) AS "isStillHeld"
           FROM "OpenStackProjectNoticeDelivery" opened
           WHERE "closedAt" IS NULL AND "event" = ANY($1) AND "deletedAt" IS NULL
             AND COALESCE("incidentId", "scheduledMaintenanceId") = ANY($2)
           ORDER BY "createdAt" DESC, "_id" ASC"#
    )))
    .bind(&opening)
    .bind(&over)
    .fetch_all(pool)
    .await?;
    let now = now();
    let mut ended = Vec::with_capacity(rows.len());
    let mut handled: HashSet<(Uuid, String)> = HashSet::new();
    for row in &rows {
        let opened = delivery_of(row)?;
        let is_still_held: bool = row.try_get("isStillHeld")?;
        if handled.insert((opened.notice_id, opened.part_key.clone())) && !is_still_held {
            tell_it_is_over(pool, &opened, now).await?;
        }
        ended.push(opened.id);
    }
    let mut closed = 0;
    for id in ended {
        let update = DeliveryUpdate {
            closed_at: Some(now),
            ..DeliveryUpdate::default()
        };
        closed += update_delivery(pool, id, update).await?;
    }
    Ok(closed)
}

/// `tellItIsOver`: the closing notice of the last opening this recipient was sent of the part,
/// unless one was written since.
async fn tell_it_is_over(
    pool: &PgPool,
    row: &Delivery,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let closing = closing_event_of(&row.event);
    let last_told = sqlx::query(
        r#"SELECT "createdAt", "dedupeKey", "facts" FROM "OpenStackProjectNoticeDelivery"
           WHERE "openStackProjectNoticeId" = $1 AND "partKey" = $2 AND "event" = $3
             AND "status" = 'Sent' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC
           LIMIT 1"#,
    )
    .bind(row.notice_id)
    .bind(&row.part_key)
    .bind(&row.event)
    .fetch_optional(pool)
    .await?;
    let Some(last_told) = last_told else {
        return Ok(());
    };
    let Some(told_at) = last_told.try_get::<Option<DateTime<Utc>>, _>("createdAt")? else {
        return Ok(());
    };
    let last_closing: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
        r#"SELECT "createdAt" FROM "OpenStackProjectNoticeDelivery"
           WHERE "openStackProjectNoticeId" = $1 AND "partKey" = $2 AND "event" = $3
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC
           LIMIT 1"#,
    )
    .bind(row.notice_id)
    .bind(&row.part_key)
    .bind(closing)
    .fetch_optional(pool)
    .await?;
    if last_closing
        .flatten()
        .is_some_and(|closed_at| closed_at.timestamp_millis() >= told_at.timestamp_millis())
    {
        return Ok(());
    }
    let dedupe_key = last_told
        .try_get::<Option<String>, _>("dedupeKey")?
        .unwrap_or_default();
    let mut facts = match last_told.try_get::<Option<Value>, _>("facts")? {
        Some(Value::Object(facts)) => facts,
        _ => Map::new(),
    };
    facts.insert("event".to_string(), json!(closing));
    facts.insert("occurredAt".to_string(), json!(iso(now)));
    record_if_new(
        pool,
        &[DeliveryToRecord {
            project_id: row.project_id,
            open_stack_cloud_id: row.cloud_id,
            open_stack_project_notice_id: row.notice_id.to_string(),
            open_stack_project_id: row.open_stack_project_id.clone(),
            event: closing.to_string(),
            dedupe_key: format!("{dedupe_key}:closed"),
            part_key: row.part_key.clone(),
            incident_id: row.incident_id,
            scheduled_maintenance_id: row.scheduled_maintenance_id,
            facts: Value::Object(facts),
        }],
    )
    .await
    .map(|_| ())
}

// ------------------------------------------------------------------------------------------
// What was lost, and what is due
// ------------------------------------------------------------------------------------------

/// What a write of a delivery sets; what it leaves unset stays as it is.
#[derive(Debug, Clone, Default)]
struct DeliveryUpdate {
    status: Option<&'static str>,
    status_message: Option<String>,
    sent_at: Option<DateTime<Utc>>,
    next_attempt_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    status_page_announcement_id: Option<Uuid>,
}

impl DeliveryUpdate {
    fn status(status: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            status_message: Some(message.into()),
            ..Self::default()
        }
    }
}

/// A delivery written, as the service writes it: its version and `updatedAt` too.
async fn update_delivery(
    pool: &PgPool,
    id: Uuid,
    update: DeliveryUpdate,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        r#"UPDATE "OpenStackProjectNoticeDelivery" SET
               "status" = COALESCE($2, "status"),
               "statusMessage" = CASE WHEN $3 THEN $4 ELSE "statusMessage" END,
               "sentAt" = COALESCE($5, "sentAt"),
               "nextAttemptAt" = COALESCE($6, "nextAttemptAt"),
               "closedAt" = COALESCE($7, "closedAt"),
               "statusPageAnnouncementId" = COALESCE($8, "statusPageAnnouncementId"),
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(update.status)
    .bind(update.status_message.is_some())
    .bind(update.status_message)
    .bind(update.sent_at)
    .bind(update.next_attempt_at)
    .bind(update.closed_at)
    .bind(update.status_page_announcement_id)
    .execute(pool)
    .await?
    .rows_affected())
}

/// `giveUpOnLostSends`: a row taken longer ago than a send can take lost its worker.
async fn give_up_on_lost_sends(
    pool: &PgPool,
    now: fn() -> DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let lost: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OpenStackProjectNoticeDelivery"
           WHERE "status" = 'Sending' AND "updatedAt" < $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(now() - ChronoDuration::minutes(SENDING_FOR_TOO_LONG_MINUTES))
    .bind(NOTICES_PER_RUN)
    .fetch_all(pool)
    .await?;
    let mut given_up = 0;
    for id in lost {
        given_up += update_delivery(pool, id, DeliveryUpdate::status("Failed", LOST_SEND)).await?;
    }
    Ok(given_up)
}

/// `sendWhatIsDue`: the oldest waiting first, ten recipients at once, each recipient's in order.
/// What it sent, and what it did not.
async fn send_what_is_due(
    deps: &ExecutorDeps,
    now: fn() -> DateTime<Utc>,
) -> Result<(u64, u64), sqlx::Error> {
    let waiting: Vec<Delivery> = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {DELIVERY_COLUMNS} FROM "OpenStackProjectNoticeDelivery"
           WHERE "status" = 'Pending' AND "deletedAt" IS NULL
             AND ("nextAttemptAt" IS NULL OR "nextAttemptAt" <= $2)
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $1"#
    )))
    .bind(NOTICES_PER_RUN)
    .bind(now())
    .fetch_all(&deps.pool)
    .await?
    .iter()
    .map(delivery_of)
    .collect::<Result<_, _>>()?;
    let mut lanes: Vec<(Uuid, Vec<Delivery>)> = Vec::new();
    for row in waiting {
        match lanes
            .iter_mut()
            .find(|(notice, _)| *notice == row.notice_id)
        {
            Some((_, lane)) => lane.push(row),
            None => lanes.push((row.notice_id, vec![row])),
        }
    }
    let outcomes: Vec<Vec<bool>> = futures::stream::iter(lanes)
        .map(|(_, lane)| async move {
            let mut sent = Vec::new();
            for row in lane {
                match send_one(deps, &row, now).await {
                    Ok(Some(was_sent)) => sent.push(was_sent),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::error!("Could not send an OpenStack project notice: {error}");
                        one_failed("OpenStack notices", &error);
                    }
                }
            }
            sent
        })
        .buffer_unordered(NOTICES_AT_ONCE)
        .collect()
        .await;
    let sent = outcomes.iter().flatten().filter(|sent| **sent).count() as u64;
    let not_sent = outcomes.iter().flatten().filter(|sent| !**sent).count() as u64;
    Ok((sent, not_sent))
}

fn table(name: &'static str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::NotFound(name.to_string()))
}

/// The notice a delivery is of, as the service reads it: its webhook's address decrypted.
async fn read_notice(deps: &ExecutorDeps, id: Uuid) -> Result<Option<PgRow>, DbError> {
    let select: Map<String, Value> = [
        "_id",
        "openStackProjectId",
        "email",
        "webhookUrl",
        "statusPageId",
        "statusPageRows",
        "isEnabled",
        "previewedRecipient",
        "previewSeenAt",
    ]
    .iter()
    .map(|column| ((*column).to_string(), json!(true)))
    .collect();
    deps.service
        .find_one_by_id(
            table("OpenStackProjectNotice")?,
            id,
            Some(&select),
            &InteractionProps::root(),
        )
        .await
}

/// `getWhyNotToSend`: why this must not go out now, or none. Asked after the row is taken, right
/// before it is sent.
async fn why_not_to_send(
    pool: &PgPool,
    row: &Delivery,
    notice: Option<&PgRow>,
) -> Result<Option<&'static str>, sqlx::Error> {
    let Some(notice) = notice else {
        return Ok(Some("The notice was deleted before this went out."));
    };
    if !is_notice_armed(&recipient_of(notice)) {
        return Ok(Some(
            "The notice was turned off or its recipient changed before this went out.",
        ));
    }
    let existing = existing_projects(
        pool,
        row.project_id,
        row.cloud_id,
        std::slice::from_ref(&row.open_stack_project_id),
    )
    .await?;
    if !existing.contains(&row.open_stack_project_id) {
        return Ok(Some("The project is no longer in this cloud."));
    }
    if !OPENING_EVENTS.contains(&row.event.as_str()) {
        return Ok(None);
    }
    if row.closed_at.is_some() {
        return Ok(Some("It was over before this went out."));
    }
    let earlier: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OpenStackProjectNoticeDelivery"
           WHERE "openStackProjectNoticeId" = $1 AND "partKey" = $2 AND "event" = $3
             AND "closedAt" IS NULL AND "status" = ANY($4) AND "_id" <> $5
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(row.notice_id)
    .bind(&row.part_key)
    .bind(&row.event)
    .bind(vec!["Sending".to_string(), "Sent".to_string()])
    .bind(row.id)
    .fetch_optional(pool)
    .await?;
    Ok(earlier
        .map(|_| "This recipient has already been told about this part, and that is not over yet."))
}

/// What a send came to (`OpenStackNoticeSendOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Outcome {
    is_sent: bool,
    /// Why not, for whoever reads the delivery.
    message: Option<String>,
    /// Whether nothing was accepted, so that trying again can't tell anyone twice.
    can_try_again: bool,
}

impl Outcome {
    const fn sent() -> Self {
        Self {
            is_sent: true,
            message: None,
            can_try_again: false,
        }
    }

    fn not_sent(message: impl Into<String>, can_try_again: bool) -> Self {
        Self {
            is_sent: false,
            message: Some(message.into()),
            can_try_again,
        }
    }
}

/// `substring(0, n)`, in UTF-16 units as JavaScript counts them.
fn cut_to(text: &str, units: usize) -> Option<String> {
    let all: Vec<u16> = text.encode_utf16().collect();
    (all.len() > units).then(|| String::from_utf16_lossy(&all[..units]))
}

/// `sendOne`: one delivery taken, asked again, sent, and what came of it kept. `None` when
/// another worker had it; else whether it was sent.
async fn send_one(
    deps: &ExecutorDeps,
    row: &Delivery,
    now: fn() -> DateTime<Utc>,
) -> Result<Option<bool>, String> {
    let pool = &deps.pool;
    let say = |error: &dyn std::fmt::Display| error.to_string();
    // `claimForSending`: taken by one worker alone.
    let claimed: Option<Uuid> = sqlx::query_scalar(
        r#"UPDATE "OpenStackProjectNoticeDelivery"
           SET "status" = 'Sending', "attempts" = "attempts" + 1, "updatedAt" = now()
           WHERE "_id" = $1 AND "status" = 'Pending'
           RETURNING "_id""#,
    )
    .bind(row.id)
    .fetch_optional(pool)
    .await
    .map_err(|error| say(&error))?;
    if claimed.is_none() {
        return Ok(None);
    }
    let notice = read_notice(deps, row.notice_id)
        .await
        .map_err(|error| say(&error))?;
    if let Some(why_not) = why_not_to_send(pool, row, notice.as_ref())
        .await
        .map_err(|error| say(&error))?
    {
        update_delivery(pool, row.id, DeliveryUpdate::status("Skipped", why_not))
            .await
            .map_err(|error| say(&error))?;
        return Ok(Some(false));
    }
    let Some(notice) = notice else {
        return Ok(Some(false));
    };
    let message = write_notice(&row.facts);
    let outcome = deliver(deps, row, &notice, &message, now).await;
    if outcome.is_sent {
        let update = DeliveryUpdate {
            status: Some("Sent"),
            sent_at: Some(now()),
            ..DeliveryUpdate::default()
        };
        update_delivery(pool, row.id, update)
            .await
            .map_err(|error| say(&error))?;
        return Ok(Some(true));
    }
    let attempts = row.attempts + 1;
    let will_try_again = outcome.can_try_again && attempts < NOTICE_ATTEMPTS;
    let said = outcome
        .message
        .unwrap_or_else(|| "It could not be sent.".to_string());
    let said = cut_to(&said, STATUS_MESSAGE_LENGTH).unwrap_or(said);
    let update = DeliveryUpdate {
        next_attempt_at: will_try_again
            .then(|| now() + ChronoDuration::minutes(RETRY_AFTER_MINUTES)),
        ..DeliveryUpdate::status(if will_try_again { "Pending" } else { "Failed" }, said)
    };
    update_delivery(pool, row.id, update)
        .await
        .map_err(|error| say(&error))?;
    Ok(Some(false))
}

fn text_of<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// `deliver`: to a project's status page, an email address or a webhook.
async fn deliver(
    deps: &ExecutorDeps,
    row: &Delivery,
    notice: &PgRow,
    message: &NoticeMessage,
    now: fn() -> DateTime<Utc>,
) -> Outcome {
    if let Some(status_page_id) = text_of(notice, "statusPageId") {
        return match tell_status_page(deps, row, notice, status_page_id, message, now).await {
            Ok(()) => Outcome::sent(),
            // Part of it may be on the page, and nothing is said twice.
            Err(error) => Outcome::not_sent(error, false),
        };
    }
    match text_of(notice, "email") {
        Some(email) => send_email(deps, row, email, message).await,
        None => {
            send_webhook(
                deps,
                row,
                text_of(notice, "webhookUrl").unwrap_or(""),
                message,
            )
            .await
        }
    }
}

/// `sendEmail`: the notice as a simple message, its subject exactly as it is: what a name holds
/// is not template syntax.
async fn send_email(
    deps: &ExecutorDeps,
    row: &Delivery,
    email: &str,
    message: &NoticeMessage,
) -> Outcome {
    send_email_with_timeout(deps, row, email, message, EMAIL_TIMEOUT).await
}

async fn send_email_with_timeout(
    deps: &ExecutorDeps,
    row: &Delivery,
    email: &str,
    message: &NoticeMessage,
    timeout: Duration,
) -> Outcome {
    let mut vars = Map::new();
    vars.insert("subject".to_string(), json!(message.subject));
    vars.insert(
        "message".to_string(),
        json!(render_email_markdown(&message.markdown)),
    );
    let outgoing = OutgoingEmail {
        to_email: email.to_string(),
        envelope: EmailEnvelope {
            subject: message.subject.clone(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            ..EmailEnvelope::default()
        },
        ..OutgoingEmail::default()
    };
    let mut options = EmailSendOptions {
        project_id: Some(row.project_id.to_string()),
        timeout: Some(timeout),
        ..EmailSendOptions::default()
    };
    options.about.incident_id = row.incident_id.map(|id| id.to_string());
    options.about.scheduled_maintenance_id = row.scheduled_maintenance_id.map(|id| id.to_string());
    let mail = deps.effective_mail_service();
    // The send goes on past the wait, as a request's goes on on the server.
    let sending = tokio::spawn(async move {
        mail.send(&outgoing, &options).await.map_err(|error| {
            error
                .exception_code()
                .map_or(500, ou_wire::ExceptionCode::http_status)
        })
    });
    match tokio::time::timeout(timeout, sending).await {
        Ok(Ok(Ok(()))) => Outcome::sent(),
        // The mail service answered that it did not take it: nothing went, so it is tried again.
        Ok(Ok(Err(status))) => Outcome::not_sent(
            format!("The mail service would not take it: {status}."),
            true,
        ),
        // Whether the mail service took it isn't known, so it isn't sent again.
        Ok(Err(error)) => Outcome::not_sent(error.to_string(), false),
        Err(_) => Outcome::not_sent(
            format!(
                "Request failed to /api/notification/email/send: timeout of {}ms exceeded.",
                timeout.as_millis()
            ),
            false,
        ),
    }
}

/// Whether a master admin blocked the project's notifications (`BlockedProjectNotifications.isBlocked`):
/// false when it cannot be told.
async fn is_project_blocked(pool: &PgPool, project_id: Uuid) -> bool {
    match sqlx::query_scalar::<_, Option<bool>>(
        r#"SELECT "isBlocked" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(blocked) => blocked.flatten() == Some(true),
        Err(_) => {
            tracing::error!(
                "Could not tell whether project {project_id} is blocked; its notifications are sent as usual."
            );
            false
        }
    }
}

/// `SafeWebhookRequest.resolveTarget`: the address checked, and the addresses it may be dialed
/// at; or why it may not be. An operator wrote this webhook, as a project's own webhook is, so
/// their own network is theirs to name where the instance allows it.
async fn resolve_target(policy: &SsrfPolicy, raw_url: &str) -> Result<(Url, Vec<IpAddr>), String> {
    let invalid = || {
        format!("{WEBHOOK_LABEL} is not a valid URL. Use the full address, such as https://example.com.")
    };
    let parsed = Url::parse(raw_url.trim()).map_err(|_| invalid())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("{WEBHOOK_LABEL} must use http or https protocol."));
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let (literal_tier, ips) = match parsed.host() {
        None => return Err(format!("{WEBHOOK_LABEL} must include a host.")),
        Some(Host::Ipv4(ip)) => (Some(classify_ip(IpAddr::V4(ip))), vec![IpAddr::V4(ip)]),
        Some(Host::Ipv6(ip)) => (Some(classify_ip(IpAddr::V6(ip))), vec![IpAddr::V6(ip)]),
        Some(Host::Domain(domain)) if is_forbidden_hostname(domain) => {
            (Some(AddressTier::Forbidden), Vec::new())
        }
        Some(Host::Domain(domain))
            if !policy.allow_private_networks
                && !policy
                    .allowlist
                    .iter()
                    .any(|entry| entry.matches_host(domain))
                && is_private_hostname(domain) =>
        {
            (Some(AddressTier::Private), Vec::new())
        }
        Some(Host::Domain(domain)) => {
            let mut ips: Vec<IpAddr> = Vec::new();
            if let Ok(addresses) = tokio::net::lookup_host((domain, port)).await {
                for address in addresses {
                    if !ips.contains(&address.ip()) {
                        ips.push(address.ip());
                    }
                }
            }
            (None, ips)
        }
    };
    match policy.validate_url_and_ips(parsed.as_str(), &ips) {
        Ok(url) => Ok((url, ips)),
        Err(SsrfError::InvalidUrl(_)) => Err(invalid()),
        Err(SsrfError::DisallowedProtocol(_)) => {
            Err(format!("{WEBHOOK_LABEL} must use http or https protocol."))
        }
        // An address typed as it is says what it is; one a name resolved to says nothing of
        // what DNS answered.
        Err(SsrfError::Blocked(_)) if literal_tier == Some(AddressTier::Private) => Err(format!(
            "{WEBHOOK_LABEL} points to a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}"
        )),
        Err(SsrfError::Blocked(_)) if literal_tier.is_some() => Err(format!(
            "{WEBHOOK_LABEL} points to a private, loopback, or link-local address and is not allowed."
        )),
        Err(_) => Err(format!("{WEBHOOK_LABEL} could not be reached.")),
    }
}

/// What a request that failed says, in axios's words where it has them.
fn request_error(error: &reqwest::Error, timeout: Duration) -> String {
    if error.is_timeout() {
        return format!("timeout of {}ms exceeded", timeout.as_millis());
    }
    let mut source: Option<&dyn std::error::Error> = std::error::Error::source(error);
    let mut deepest = None;
    while let Some(error) = source {
        deepest = Some(error.to_string());
        source = error.source();
    }
    deepest.unwrap_or_else(|| error.to_string())
}

/// `sendWebhook`: posted once, to the address checked and no other, with an id a receiver can
/// act once by.
async fn send_webhook(
    deps: &ExecutorDeps,
    row: &Delivery,
    url: &str,
    message: &NoticeMessage,
) -> Outcome {
    if is_project_blocked(&deps.pool, row.project_id).await {
        return Outcome::not_sent(not_sent_reason("Webhook"), false);
    }
    let policy = webhook_ssrf_policy(&deps.env);
    let (target, ips) = match resolve_target(&policy, url).await {
        Ok(target) => target,
        Err(said) => return Outcome::not_sent(said, false),
    };
    // A public host could otherwise send this server on to an internal address: no redirect is
    // followed.
    let builder = trusting_process_roots(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WEBHOOK_TIMEOUT);
    let client = match pinned_client(builder, &target, ips).build() {
        Ok(client) => client,
        Err(error) => {
            return Outcome::not_sent(
                mask_webhook_address_in(&request_error(&error, WEBHOOK_TIMEOUT), url),
                false,
            )
        }
    };
    let delivery_id = row.id.to_string();
    let mut body = match &message.webhook {
        Value::Object(body) => body.clone(),
        _ => Map::new(),
    };
    body.insert("id".to_string(), json!(delivery_id));
    let response = client
        .post(target)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header("Idempotency-Key", &delivery_id)
        .json(&Value::Object(body))
        .send()
        .await;
    let mut response = match response {
        Ok(response) => response,
        // A timeout may have been read at the other end, so it isn't sent again; and an
        // address is its credential.
        Err(error) => {
            return Outcome::not_sent(
                mask_webhook_address_in(&request_error(&error, WEBHOOK_TIMEOUT), url),
                false,
            )
        }
    };
    let status = response.status().as_u16();
    if !response.status().is_success() {
        return Outcome::not_sent(
            format!("The webhook answered {status}."),
            // Only an answer saying it wasn't taken: 429 and the 500s.
            status == 429 || status >= 500,
        );
    }
    // Only the status is read: an endless answer is a failure, unread.
    let mut read = 0;
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                read += chunk.len();
                if read > WEBHOOK_MAX_RESPONSE_BYTES {
                    return Outcome::not_sent(
                        format!("maxContentLength size of {WEBHOOK_MAX_RESPONSE_BYTES} exceeded"),
                        false,
                    );
                }
            }
            Ok(None) => return Outcome::sent(),
            Err(error) => {
                return Outcome::not_sent(
                    mask_webhook_address_in(&request_error(&error, WEBHOOK_TIMEOUT), url),
                    false,
                )
            }
        }
    }
}

// ------------------------------------------------------------------------------------------
// A project's own status page
// ------------------------------------------------------------------------------------------

/// `OpenStackProjectPages.tell`: an opening announced on the project's own page, a closing
/// ending what was announced, and the page's row for the part's service and region turned.
async fn tell_status_page(
    deps: &ExecutorDeps,
    row: &Delivery,
    notice: &PgRow,
    status_page_id: &str,
    message: &NoticeMessage,
    now: fn() -> DateTime<Utc>,
) -> Result<(), String> {
    if matches!(
        row.event.as_str(),
        "Incident Resolved" | "Maintenance Ended"
    ) {
        end_what_was_announced(deps, row, now).await?;
    } else {
        announce(deps, row, status_page_id, message, now).await?;
    }
    refresh_row(deps, row, notice).await
}

/// `cut`: as long as an announcement's title holds.
fn cut(text: &str) -> String {
    cut_to(text, ANNOUNCEMENT_TITLE_LENGTH)
        .map_or_else(|| text.to_string(), |cut| format!("{cut}..."))
}

/// `announce`: on this page alone, for whoever reads it and asked to hear of it.
async fn announce(
    deps: &ExecutorDeps,
    row: &Delivery,
    status_page_id: &str,
    message: &NoticeMessage,
    now: fn() -> DateTime<Utc>,
) -> Result<(), String> {
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(row.project_id.to_string()));
    data.insert("title".to_string(), json!(cut(&message.subject)));
    data.insert("description".to_string(), json!(message.markdown));
    data.insert("showAnnouncementAt".to_string(), json!(iso(now())));
    data.insert(
        "statusPages".to_string(),
        json!([{ "_id": status_page_id }]),
    );
    data.insert(
        "shouldStatusPageSubscribersBeNotified".to_string(),
        json!(true),
    );
    let created = deps
        .service
        .create_with(
            table("StatusPageAnnouncement").map_err(|error| error.to_string())?,
            CreateBy::new(data, InteractionProps::root()),
        )
        .await
        .map_err(|error| error.to_string())?;
    if let Some(id) = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        let update = DeliveryUpdate {
            status_page_announcement_id: Some(id),
            ..DeliveryUpdate::default()
        };
        update_delivery(&deps.pool, row.id, update)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// `endWhatWasAnnounced`: what told it began holds the announcement, and its key is this one's
/// without what says this one is the closing.
async fn end_what_was_announced(
    deps: &ExecutorDeps,
    row: &Delivery,
    now: fn() -> DateTime<Utc>,
) -> Result<(), String> {
    let opening_key = row
        .dedupe_key
        .strip_suffix(":closed")
        .unwrap_or(&row.dedupe_key);
    let announcement: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "statusPageAnnouncementId" FROM "OpenStackProjectNoticeDelivery"
           WHERE "openStackProjectNoticeId" = $1 AND "dedupeKey" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC
           LIMIT 1"#,
    )
    .bind(row.notice_id)
    .bind(opening_key)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(announcement) = announcement.flatten() else {
        return Ok(());
    };
    let mut data = Map::new();
    data.insert("endAnnouncementAt".to_string(), json!(iso(now())));
    deps.service
        .update_one_by_id(
            table("StatusPageAnnouncement").map_err(|error| error.to_string())?,
            announcement,
            data,
            None,
            &InteractionProps::root(),
        )
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// `readOpenStackProjectPageRows`: a notice's page rows, each a monitor of one service in one
/// region: `(monitorId, service, regionName)`.
fn page_rows(value: Option<&Value>) -> Vec<(String, String, Option<String>)> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let monitor = row.get("monitorId")?.as_str()?;
            let service = row
                .get("service")?
                .as_str()
                .filter(|service| PAGE_SERVICES.contains(service))?;
            let region = row
                .get("regionName")
                .and_then(Value::as_str)
                .map(str::to_string);
            Some((monitor.to_string(), service.to_string(), region))
        })
        .collect()
}

/// A fact as text, or none for none or empty (`value || null`).
fn fact<'a>(facts: &'a Value, name: &str) -> Option<&'a str> {
    facts
        .get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// `refreshRow`: a row reads red for as long as an incident still open reaches its service and
/// region. Planned maintenance is announced, and leaves the row as it is: nothing has failed.
async fn refresh_row(deps: &ExecutorDeps, row: &Delivery, notice: &PgRow) -> Result<(), String> {
    if !matches!(row.event.as_str(), "Incident Opened" | "Incident Resolved") {
        return Ok(());
    }
    let service = row.facts.get("service").and_then(Value::as_str);
    let region = fact(&row.facts, "regionName");
    let Some((monitor, row_service, row_region)) = page_rows(notice.get("statusPageRows"))
        .into_iter()
        .find(|(_, row_service, row_region)| {
            Some(row_service.as_str()) == service
                && row_region.as_deref().filter(|region| !region.is_empty()) == region
        })
    else {
        // Nothing on the page for this: it was told, and has no row to turn.
        return Ok(());
    };
    let is_red = row.event == "Incident Opened"
        || is_still_reached(deps, notice, &row_service, row_region.as_deref()).await?;
    set_row(deps, row.project_id, &monitor, is_red).await
}

/// `isStillReached`: whether an incident still open that this page was told of reaches the
/// row's service and region.
async fn is_still_reached(
    deps: &ExecutorDeps,
    notice: &PgRow,
    service: &str,
    region: Option<&str>,
) -> Result<bool, String> {
    let Some(notice_id) = text_of(notice, "_id").and_then(|id| Uuid::parse_str(id).ok()) else {
        return Ok(false);
    };
    let open: Vec<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "facts" FROM "OpenStackProjectNoticeDelivery"
           WHERE "openStackProjectNoticeId" = $1 AND "event" = 'Incident Opened'
             AND "closedAt" IS NULL AND "status" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(notice_id)
    .bind(vec!["Sending".to_string(), "Sent".to_string()])
    .bind(OPEN_ON_A_PAGE_READ)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let region = region.filter(|region| !region.is_empty());
    Ok(open.iter().flatten().any(|facts| {
        facts.get("service").and_then(Value::as_str) == Some(service)
            && fact(facts, "regionName") == region
    }))
}

/// `setRow`: the row's monitor in the project's offline status, or back in its operational one.
async fn set_row(
    deps: &ExecutorDeps,
    project_id: Uuid,
    monitor: &str,
    is_red: bool,
) -> Result<(), String> {
    let Ok(monitor_id) = Uuid::parse_str(monitor) else {
        return Ok(());
    };
    let current: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    // Someone took this row off their page: nothing to turn.
    let Some(current) = current else {
        return Ok(());
    };
    let status: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "MonitorStatus"
           WHERE "projectId" = $1 AND "{}" = TRUE AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC
           LIMIT 1"#,
        if is_red {
            "isOfflineState"
        } else {
            "isOperationalState"
        }
    )))
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(status) = status.filter(|status| Some(*status) != current) else {
        return Ok(());
    };
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("monitorId".to_string(), json!(monitor_id.to_string()));
    data.insert("monitorStatusId".to_string(), json!(status.to_string()));
    // The words both on the Status Timeline's View Cause (`StatusChangeNotes`).
    data.insert(
        "rootCause".to_string(),
        json!(if is_red {
            USES_AN_INCIDENT
        } else {
            USES_ARE_BACK
        }),
    );
    deps.service
        .create_with(
            table("MonitorStatusTimeline").map_err(|error| error.to_string())?,
            CreateBy::new(data, InteractionProps::root()),
        )
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
    use std::sync::Arc;

    #[test]
    fn a_title_is_cut_where_its_column_ends() {
        assert_eq!(cut("short"), "short");
        assert_eq!(cut(&"x".repeat(95)), "x".repeat(95));
        assert_eq!(cut(&"x".repeat(96)), format!("{}...", "x".repeat(95)));
    }

    #[test]
    fn a_page_row_names_a_monitor_and_a_service_it_knows() {
        let rows = page_rows(Some(&json!([
            { "monitorId": "m1", "service": "Compute", "regionName": "RegionOne" },
            { "monitorId": "m2", "service": "Nothing" },
            { "service": "Compute" },
            { "monitorId": "m3", "service": "Images", "regionName": 7 },
        ])));
        assert_eq!(
            rows,
            vec![
                (
                    "m1".to_string(),
                    "Compute".to_string(),
                    Some("RegionOne".to_string())
                ),
                ("m3".to_string(), "Images".to_string(), None),
            ]
        );
    }

    #[test]
    fn a_closing_answers_its_opening() {
        assert_eq!(closing_event_of("Incident Opened"), "Incident Resolved");
        assert_eq!(closing_event_of("Maintenance Planned"), "Maintenance Ended");
    }

    #[tokio::test]
    async fn openstack_notices_send_states_and_ssrf_target_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. over_states & resolved_states with built-in and custom intermediate/trailing states
        let sm_rows = vec![
            StateListRow {
                id: "s-sched".into(),
                name: "Scheduled".into(),
                order: Some(1.0),
                created_at: None,
                flags: vec!["isScheduledState"],
            },
            StateListRow {
                id: "s-pre".into(),
                name: "Prep".into(),
                order: Some(2.0),
                created_at: None,
                flags: Vec::new(),
            },
            StateListRow {
                id: "s-on".into(),
                name: "Ongoing".into(),
                order: Some(3.0),
                created_at: None,
                flags: vec!["isOngoingState"],
            },
            StateListRow {
                id: "s-custom-on".into(),
                name: "InWork".into(),
                order: Some(4.0),
                created_at: None,
                flags: Vec::new(),
            },
            StateListRow {
                id: "s-end".into(),
                name: "Ended".into(),
                order: Some(5.0),
                created_at: None,
                flags: vec!["isEndedState"],
            },
            StateListRow {
                id: "s-post".into(),
                name: "Archived".into(),
                order: Some(6.0),
                created_at: None,
                flags: Vec::new(),
            },
        ];
        let over = over_states(&sm_rows);
        assert!(over.contains("s-end"));
        assert!(over.contains("s-post"));
        assert!(!over.contains("s-sched"));
        assert!(!over.contains("s-on"));
        assert!(!over.contains("s-custom-on"));

        let inc_rows = vec![
            StateListRow {
                id: "i-open".into(),
                name: "Open".into(),
                order: Some(1.0),
                created_at: None,
                flags: vec!["isCreatedState"],
            },
            StateListRow {
                id: "i-res".into(),
                name: "Resolved".into(),
                order: Some(2.0),
                created_at: None,
                flags: vec!["isResolvedState"],
            },
            StateListRow {
                id: "i-closed".into(),
                name: "Closed".into(),
                order: Some(3.0),
                created_at: None,
                flags: Vec::new(),
            },
        ];
        let resolved = resolved_states(&inc_rows);
        assert!(resolved.contains("i-res"));
        assert!(resolved.contains("i-closed"));
        assert!(!resolved.contains("i-open"));

        // 2. resolve_target across URL errors, schemes, private/forbidden/loopback/public IPs, domains
        let strict = SsrfPolicy::default();
        assert!(resolve_target(&strict, "not-a-url").await.is_err());
        assert!(resolve_target(&strict, "ftp://example.com/hook")
            .await
            .is_err());
        assert!(resolve_target(&strict, "https://10.0.0.1/hook")
            .await
            .is_err());
        assert!(resolve_target(&strict, "https://127.0.0.1/hook")
            .await
            .is_err());
        assert!(resolve_target(&strict, "https://[::1]/hook").await.is_err());
        assert!(
            resolve_target(&strict, "https://metadata.google.internal/hook")
                .await
                .is_err()
        );
        assert!(resolve_target(&strict, "https://svc.local/hook")
            .await
            .is_err());
        assert!(resolve_target(&strict, "https://nonexistent.invalid/hook")
            .await
            .is_err());
        assert!(resolve_target(&strict, "https://93.184.216.34/hook")
            .await
            .is_ok());

        // 3. is_project_blocked on closed pool returns false safely, and request_error formats transport errors
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        assert!(!is_project_blocked(&closed, Uuid::new_v4()).await);

        let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .timeout(Duration::from_millis(200))
            .build()?;
        if let Err(err) = client.get("http://127.0.0.1:1/hook").send().await {
            assert!(!request_error(&err, Duration::from_secs(5)).is_empty());
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_notice_s_webhook_goes_through_a_proxy_named_by_its_host_name(
    ) -> Result<(), TestError> {
        if is_behind_a_proxy() {
            let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none")?;
            pool.close().await;
            let service = Arc::new(ou_db_pg::PgService::new(
                Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
                ou_db_pg::PgServiceConfig::default(),
            ));
            let cache = Arc::new(ou_cache::LocalCacheBackend::new(10));
            let mut deps = ExecutorDeps::new(pool, service, cache);
            deps.env = Arc::new(ou_config::EnvSource::from_pairs([(
                "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
                "ip6-localhost",
            )]));
            let delivery = Delivery {
                id: Uuid::new_v4(),
                project_id: Uuid::new_v4(),
                cloud_id: Uuid::new_v4(),
                notice_id: Uuid::new_v4(),
                open_stack_project_id: "tenant-1".to_string(),
                event: "Incident Opened".to_string(),
                dedupe_key: String::new(),
                part_key: String::new(),
                incident_id: None,
                scheduled_maintenance_id: None,
                facts: json!({}),
                attempts: 0,
                closed_at: None,
            };
            let notice = NoticeMessage {
                subject: "Checkout is down".to_string(),
                markdown: "Checkout is down".to_string(),
                webhook: json!({ "event": "Incident Opened" }),
            };
            send_webhook(&deps, &delivery, "http://ip6-localhost:8096/hook", &notice).await;
            return Ok(());
        }
        // Another name of this machine than `localhost`, to which no notice may be sent. A
        // machine without IPv6 may have none.
        if tokio::net::lookup_host("ip6-localhost:8096").await.is_err() {
            return Ok(());
        }
        let asked = run_behind_a_proxy(
            "infra_jobs::openstack_notices_send::tests::a_notice_s_webhook_goes_through_a_proxy_named_by_its_host_name",
            "",
        )
        .await?;
        assert_eq!(asked, ["POST http://ip6-localhost:8096/hook"]);
        Ok(())
    }

    #[tokio::test]
    async fn openstack_notices_send_pg_end_to_end_closes_retries_status_page_and_webhooks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mut cfg = ou_db_pg::PgServiceConfig::default();
        ou_model_hooks::register_model_hooks(
            &mut cfg.hooks,
            &ou_model_hooks::ModelHookDeps::default().with_postgres(pool.clone()),
        )?;
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            cfg,
        ));

        // Local webhook server with 200, 429 retryable, 400 permanent fail, and >16KB oversized response
        let app = axum::Router::new()
            .route(
                "/ok",
                axum::routing::post(|| async { (axum::http::StatusCode::OK, "accepted") }),
            )
            .route(
                "/retry",
                axum::routing::post(|| async {
                    (axum::http::StatusCode::TOO_MANY_REQUESTS, "slow down")
                }),
            )
            .route(
                "/fail",
                axum::routing::post(|| async { (axum::http::StatusCode::BAD_REQUEST, "bad") }),
            )
            .route(
                "/huge",
                axum::routing::post(|| async {
                    (
                        axum::http::StatusCode::OK,
                        "x".repeat(WEBHOOK_MAX_RESPONSE_BYTES + 64),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let env = ou_config::EnvSource::from_pairs([
            ("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"),
            ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
            ("ENCRYPTION_SECRET", ""),
        ]);
        let mut deps = ExecutorDeps::new(
            pool.clone(),
            service,
            Arc::new(ou_cache::LocalCacheBackend::new(1000)),
        );
        deps.env = Arc::new(env);

        // Seed Project, OpenStackCloud, OpenStackProject, MonitorStatus, Monitor, StatusPage, IncidentState, Incident
        let pid = Uuid::new_v4();
        let cloud_id = Uuid::new_v4();
        let os_proj_id = "os-proj-1";
        let mon_id = Uuid::new_v4();
        let ms_op = Uuid::new_v4();
        let ms_off = Uuid::new_v4();
        let sp_id = Uuid::new_v4();
        let is_open = Uuid::new_v4();
        let is_res = Uuid::new_v4();
        let sev_id = Uuid::new_v4();
        let inc_resolved = Uuid::new_v4();
        let inc_open = Uuid::new_v4();
        let sm_ended_state = Uuid::new_v4();
        let sm_ended = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'OS Notice Proj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("os-n-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "authUrl", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Cloud 1', 'cloud-1', 'https://keystone.example/v3', NOW(), NOW(), 1)"#,
        )
        .bind(cloud_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackResource" ("_id", "projectId", "openStackCloudId", "kind", "externalId", "name", "lastSeenAt", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, 'Project', $4, 'Tenant A', NOW(), NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(cloud_id)
        .bind(os_proj_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority", "createdAt", "updatedAt", "version")
               VALUES ($1, $3, 'Operational', 'op', '#00aa00', TRUE, FALSE, 1, NOW(), NOW(), 1),
                      ($2, $3, 'Offline', 'off', '#cc0000', FALSE, TRUE, 2, NOW(), NOW(), 1)"#,
        )
        .bind(ms_op)
        .bind(ms_off)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Compute Row', 'compute-row', 'Manual', $3, NOW(), NOW(), 1)"#,
        )
        .bind(mon_id)
        .bind(pid)
        .bind(ms_op)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Tenant Status', 'tenant-status', NOW(), NOW(), 1)"#,
        )
        .bind(sp_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Critical', 'critical', '#ff0000', 1, NOW(), NOW(), 1)"#,
        )
        .bind(sev_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState", "createdAt", "updatedAt", "version")
               VALUES ($1, $3, 'Investigating', 'inv', '#ff0000', 1, TRUE, FALSE, NOW(), NOW(), 1),
                      ($2, $3, 'Resolved', 'res', '#00aa00', 2, FALSE, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(is_open)
        .bind(is_res)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt", "createdAt", "updatedAt", "version")
               VALUES ($1, $3, 'Resolved Inc', 'res-inc', $4, $6, NOW(), NOW(), NOW(), 1),
                      ($2, $3, 'Open Inc', 'open-inc', $5, $6, NOW(), NOW(), NOW(), 1)"#,
        )
        .bind(inc_resolved)
        .bind(inc_open)
        .bind(pid)
        .bind(is_res)
        .bind(is_open)
        .bind(sev_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug", "color", "order", "isEndedState", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Ended', 'ended', '#00aa00', 2, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(sm_ended_state)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Ended Maint', 'ended-m', $3, NOW() - INTERVAL '2 hours', NOW() - INTERVAL '1 hour', NOW(), NOW(), 1)"#,
        )
        .bind(sm_ended)
        .bind(pid)
        .bind(sm_ended_state)
        .execute(&pool)
        .await?;

        // Notices: status page, webhook ok/retry/fail/huge, email, and disarmed notice
        let n_sp = Uuid::new_v4();
        let n_wh_ok = Uuid::new_v4();
        let n_wh_retry = Uuid::new_v4();
        let n_wh_fail = Uuid::new_v4();
        let n_wh_huge = Uuid::new_v4();
        let n_email = Uuid::new_v4();
        let n_off = Uuid::new_v4();

        let sp_rows = json!([{ "monitorId": mon_id.to_string(), "service": "Compute", "regionName": "RegionOne" }]);
        let wh_ok_url = format!("{base}/ok");
        let wh_retry_url = format!("{base}/retry");
        let wh_fail_url = format!("{base}/fail");
        let wh_huge_url = format!("{base}/huge");

        for (nid, email, wh, sp, rows, enabled, preview_rec) in [
            (
                n_sp,
                None,
                None,
                Some(sp_id),
                Some(sp_rows.clone()),
                true,
                format!("statusPage:{sp_id}"),
            ),
            (
                n_wh_ok,
                None,
                Some(wh_ok_url.as_str()),
                None,
                None,
                true,
                format!("webhook:{wh_ok_url}"),
            ),
            (
                n_wh_retry,
                None,
                Some(wh_retry_url.as_str()),
                None,
                None,
                true,
                format!("webhook:{wh_retry_url}"),
            ),
            (
                n_wh_fail,
                None,
                Some(wh_fail_url.as_str()),
                None,
                None,
                true,
                format!("webhook:{wh_fail_url}"),
            ),
            (
                n_wh_huge,
                None,
                Some(wh_huge_url.as_str()),
                None,
                None,
                true,
                format!("webhook:{wh_huge_url}"),
            ),
            (
                n_email,
                Some("tenant@example.com"),
                None,
                None,
                None,
                true,
                "email:tenant@example.com".to_string(),
            ),
            (
                n_off,
                Some("off@example.com"),
                None,
                None,
                None,
                false,
                "email:off@example.com".to_string(),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "OpenStackProjectNotice" (
                       "_id", "projectId", "openStackCloudId", "openStackProjectId",
                       "email", "webhookUrl", "statusPageId", "statusPageRows",
                       "isEnabled", "previewedRecipient", "previewSeenAt",
                       "createdAt", "updatedAt", "version"
                   ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, NOW(), NOW(), NOW(), 1)"#,
            )
            .bind(nid)
            .bind(pid)
            .bind(cloud_id)
            .bind(os_proj_id)
            .bind(email)
            .bind(wh)
            .bind(sp)
            .bind(rows)
            .bind(enabled)
            .bind(preview_rec)
            .execute(&pool)
            .await?;
        }

        let facts_open = json!({
            "event": "Incident Opened",
            "cloudName": "Cloud 1",
            "projectName": "Tenant A",
            "service": "Compute",
            "regionName": "RegionOne",
            "title": "Hypervisor down",
            "occurredAt": "2026-12-18T10:00:00.000Z"
        });
        let facts_maint = json!({
            "event": "Maintenance Planned",
            "cloudName": "Cloud 1",
            "projectName": "Tenant A",
            "service": "Compute",
            "regionName": "RegionOne",
            "title": "Kernel upgrade",
            "occurredAt": "2026-12-18T08:00:00.000Z"
        });

        // Seed deliveries:
        // 1) Sent opening for resolved incident (triggers close_what_is_over + tell_it_is_over -> Incident Resolved!)
        // 2) Sent opening for ended maintenance (triggers Maintenance Ended!)
        // 3) Stale Sending delivery (triggers give_up_on_lost_sends!)
        // 4) Pending deliveries for status page, webhook ok/retry/fail/huge, email, disarmed, missing os project, already closed
        let insert_delivery = |id: Uuid,
                               notice_id: Uuid,
                               os_p: &str,
                               event: &str,
                               status: &str,
                               dedupe: &str,
                               part: &str,
                               inc: Option<Uuid>,
                               sm: Option<Uuid>,
                               facts: Value| {
            sqlx::query(
                r#"INSERT INTO "OpenStackProjectNoticeDelivery" (
                       "_id", "projectId", "openStackCloudId", "openStackProjectNoticeId",
                       "openStackProjectId", "event", "status", "dedupeKey", "partKey",
                       "incidentId", "scheduledMaintenanceId", "facts", "attempts",
                       "createdAt", "updatedAt", "version"
                   ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 0, NOW() - INTERVAL '5 minutes', NOW() - INTERVAL '5 minutes', 1)"#,
            )
            .bind(id)
            .bind(pid)
            .bind(cloud_id)
            .bind(notice_id)
            .bind(os_p)
            .bind(event)
            .bind(status)
            .bind(dedupe)
            .bind(part)
            .bind(inc)
            .bind(sm)
            .bind(facts)
        };

        // Already-sent openings whose subjects are now over -> close_what_is_over creates closing notices
        insert_delivery(
            Uuid::new_v4(),
            n_sp,
            os_proj_id,
            "Incident Opened",
            "Sent",
            "dk-sp-open",
            "part-sp",
            Some(inc_resolved),
            None,
            facts_open.clone(),
        )
        .execute(&pool)
        .await?;
        insert_delivery(
            Uuid::new_v4(),
            n_wh_ok,
            os_proj_id,
            "Maintenance Planned",
            "Sent",
            "dk-m-open",
            "part-m",
            None,
            Some(sm_ended),
            facts_maint.clone(),
        )
        .execute(&pool)
        .await?;
        // Stale Sending delivery -> give_up_on_lost_sends
        let lost_id = Uuid::new_v4();
        insert_delivery(
            lost_id,
            n_wh_ok,
            os_proj_id,
            "Incident Opened",
            "Sending",
            "dk-lost",
            "part-lost",
            Some(inc_open),
            None,
            facts_open.clone(),
        )
        .execute(&pool)
        .await?;
        sqlx::query(r#"UPDATE "OpenStackProjectNoticeDelivery" SET "updatedAt" = NOW() - INTERVAL '30 minutes' WHERE "_id" = $1"#)
            .bind(lost_id)
            .execute(&pool)
            .await?;
        // Pending deliveries to send now
        insert_delivery(
            Uuid::new_v4(),
            n_sp,
            os_proj_id,
            "Incident Opened",
            "Pending",
            "dk-sp-new",
            "part-sp-2",
            Some(inc_open),
            None,
            facts_open.clone(),
        )
        .execute(&pool)
        .await?;
        insert_delivery(
            Uuid::new_v4(),
            n_wh_ok,
            os_proj_id,
            "Incident Opened",
            "Pending",
            "dk-wh-ok",
            "part-wh-1",
            Some(inc_open),
            None,
            facts_open.clone(),
        )
        .execute(&pool)
        .await?;
        insert_delivery(
            Uuid::new_v4(),
            n_wh_retry,
            os_proj_id,
            "Incident Opened",
            "Pending",
            "dk-wh-retry",
            "part-wh-2",
            Some(inc_open),
            None,
            facts_open.clone(),
        )
        .execute(&pool)
        .await?;
        insert_delivery(
            Uuid::new_v4(),
            n_wh_fail,
            os_proj_id,
            "Incident Opened",
            "Pending",
            "dk-wh-fail",
            "part-wh-3",
            Some(inc_open),
            None,
            facts_open.clone(),
        )
        .execute(&pool)
        .await?;
        insert_delivery(
            Uuid::new_v4(),
            n_wh_huge,
            os_proj_id,
            "Incident Opened",
            "Pending",
            "dk-wh-huge",
            "part-wh-4",
            Some(inc_open),
            None,
            facts_open.clone(),
        )
        .execute(&pool)
        .await?;
        insert_delivery(
            Uuid::new_v4(),
            n_email,
            os_proj_id,
            "Incident Opened",
            "Pending",
            "dk-email",
            "part-email",
            Some(inc_open),
            None,
            facts_open.clone(),
        )
        .execute(&pool)
        .await?;
        // Skipped cases (why_not_to_send): disarmed notice, missing OpenStack project
        insert_delivery(
            Uuid::new_v4(),
            n_off,
            os_proj_id,
            "Incident Opened",
            "Pending",
            "dk-off",
            "part-off",
            Some(inc_open),
            None,
            facts_open.clone(),
        )
        .execute(&pool)
        .await?;
        insert_delivery(
            Uuid::new_v4(),
            n_wh_ok,
            "os-proj-gone",
            "Incident Opened",
            "Pending",
            "dk-gone",
            "part-gone",
            Some(inc_open),
            None,
            facts_open.clone(),
        )
        .execute(&pool)
        .await?;

        let summary = run_send_project_notices(&deps, Utc::now).await?;
        assert!(summary.closed >= 2);
        assert_eq!(summary.lost, 1);
        assert!(summary.sent >= 1);
        assert!(summary.not_sent >= 4);
        assert!(summary.summary().contains("OpenStack project notice"));

        // Direct checks of resolve_target error branches (invalid URL, scheme, private, loopback)
        let strict = webhook_ssrf_policy(&ou_config::EnvSource::new());
        assert!(resolve_target(&strict, "not a url").await.is_err());
        assert!(resolve_target(&strict, "ftp://example.com/hook")
            .await
            .is_err());
        assert!(resolve_target(&strict, "http://10.0.0.1/hook")
            .await
            .is_err());
        assert!(resolve_target(&strict, "http://127.0.0.1/hook")
            .await
            .is_err());
        assert!(resolve_target(&strict, "http://localhost/hook")
            .await
            .is_err());

        // send_email_with_timeout covers both immediate delivery and timeout outcomes
        #[derive(Debug)]
        struct StubTransport {
            delay: Duration,
        }

        #[async_trait::async_trait]
        impl ou_notifications::email::MailTransport for StubTransport {
            fn provider_name(&self) -> &'static str {
                "Stub"
            }

            async fn send_mail(
                &self,
                _message: &ou_notifications::email::EmailMessage,
            ) -> Result<Option<String>, ou_notifications::email::EmailError> {
                if !self.delay.is_zero() {
                    tokio::time::sleep(self.delay).await;
                }
                Ok(Some("stub-msg-id".to_string()))
            }
        }

        #[derive(Debug)]
        struct StubTransports {
            delay: Duration,
        }

        #[async_trait::async_trait]
        impl ou_notifications::email_service::MailTransports for StubTransports {
            async fn transport(
                &self,
                _server: &ou_notifications::email_settings::EmailServer,
                _timeout: Option<Duration>,
            ) -> Result<
                Box<dyn ou_notifications::email::MailTransport>,
                ou_notifications::email_service::EmailSendError,
            > {
                Ok(Box::new(StubTransport { delay: self.delay }))
            }

            fn server_sendgrid(
                &self,
                _config: &ou_notifications::email_settings::SendGridConfig,
            ) -> Box<dyn ou_notifications::email::MailTransport> {
                Box::new(StubTransport { delay: self.delay })
            }
        }

        let make_mail_deps = |delay: Duration| {
            let mail = Arc::new(ou_notifications::email_service::MailService::new(
                Arc::new(ou_notifications::email_store::PgEmailStore::new(
                    Arc::clone(&deps.service),
                )),
                Arc::new(StubTransports { delay }),
                ou_notifications::email_settings::ServerEmailEnvironmentReading {
                    is_set: true,
                    server_type: Some(ou_notifications::email_settings::EmailServerType::Sendgrid),
                    settings: Some(ou_notifications::email_settings::ServerEmailSettings {
                        email_server_type: Some("Sendgrid".to_string()),
                        sendgrid_api_key: Some("SG.notice-test".to_string()),
                        sendgrid_from_email: Some("notices@oneuptime.test".to_string()),
                        sendgrid_from_name: Some("OneUptime".to_string()),
                        ..ou_notifications::email_settings::ServerEmailSettings::default()
                    }),
                    ..ou_notifications::email_settings::ServerEmailEnvironmentReading::default()
                },
                ou_notifications::email_templates::EmailRenderSettings::default(),
                "https://oneuptime.test/admin".to_string(),
            ));
            deps.clone().with_mail_service(mail)
        };
        let sample_delivery = Delivery {
            id: Uuid::new_v4(),
            project_id: pid,
            cloud_id,
            notice_id: n_email,
            open_stack_project_id: os_proj_id.to_string(),
            event: "Incident Opened".to_string(),
            dedupe_key: "dk-email-unit".to_string(),
            part_key: "part-email-unit".to_string(),
            incident_id: Some(inc_open),
            scheduled_maintenance_id: None,
            facts: facts_open,
            attempts: 0,
            closed_at: None,
        };
        let sample_msg = NoticeMessage {
            subject: "Compute notice".to_string(),
            markdown: "Hypervisor down".to_string(),
            webhook: json!({}),
        };
        let ok_outcome = send_email_with_timeout(
            &make_mail_deps(Duration::ZERO),
            &sample_delivery,
            "tenant@example.com",
            &sample_msg,
            Duration::from_secs(5),
        )
        .await;
        assert!(ok_outcome.is_sent);
        let timed_out = send_email_with_timeout(
            &make_mail_deps(Duration::from_millis(120)),
            &sample_delivery,
            "tenant@example.com",
            &sample_msg,
            Duration::from_millis(15),
        )
        .await;
        assert!(!timed_out.is_sent);
        assert!(!timed_out.can_try_again);
        assert!(timed_out
            .message
            .as_deref()
            .is_some_and(|e| e.contains("timeout of 15ms exceeded")));

        srv.abort();
        Ok(())
    }
}
