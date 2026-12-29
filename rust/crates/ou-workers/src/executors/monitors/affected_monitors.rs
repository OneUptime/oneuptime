//! What people are told of their monitors when a probe stops answering, and when it answers again:
//! which ones nothing checks any more, or which are checked again. One message for each person and
//! project, which names the probe and lists the monitors, however many there are (Node's
//! `ProbeMonitorsNotification`). A monitor's owners are told of it, or the project's owners when
//! it has none.

use super::connection_news::BeingTold;
use super::probe_status::ProbeFlipCandidate;
use crate::executors::owner_notifications::{
    build_whatsapp_payload, resolve_project_owner_user_ids, start_telling_owner, DeliveryRowParams,
    OWNERS_TOLD_AT_ONCE,
};
use crate::executors::support::ExecutorDeps;
use crate::owner_words::PUSH_TAG_VAR;
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use chrono::Utc;
use futures::{stream, StreamExt};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// The setting people turn these messages on and off with
/// (`NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_PORBE_STATUS_CHANGES`).
pub(super) const EVENT_PROBE_STATUS_OF_MONITORS_CHANGED: &str =
    "Send monitor notification when probe status changes";

/// What the owners' `OwnerNotificationDelivery` rows call the message.
const MONITORS_OF_PROBE_CHANGED: &str = "ProbeMonitorsConnectionChanged";

/// How many monitors the email lists before it says how many more there are.
pub(super) const MOST_MONITORS_LISTED: usize = 25;

/// A monitor the probe took down, or brought back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AffectedMonitor {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) link: String,
}

/// A project's monitors that the probe took down, or brought back.
#[derive(Debug, Clone, Default)]
pub(super) struct ProjectMonitors {
    pub(super) name: String,
    /// Sorted by name.
    monitors: Vec<AffectedMonitor>,
}

/// Somebody who is told, and of which monitors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Recipient {
    pub(super) user_id: Uuid,
    pub(super) monitors: Vec<AffectedMonitor>,
    /// Why they are told, in the email template's words: `MonitorOwner`, `ProjectOwner`, or
    /// `Mixed`.
    pub(super) ownership: &'static str,
}

/// What a message about several monitors is noted under for each person it goes to, so that nobody
/// gets it twice.
#[derive(Debug, Clone, Copy)]
pub(super) struct NotedAs {
    /// What the owners' `OwnerNotificationDelivery` rows call the message.
    pub(super) kind: &'static str,
    /// The record it is about.
    pub(super) resource_id: Uuid,
    /// What happened, which each person is told of once in each project.
    pub(super) change_id: Uuid,
}

/// Those of `monitor_ids` of which it is so by now that nothing checks them, where `probe` is
/// disconnected, or that something does, where it is connected: a monitor may have been changed
/// since. Monitors that are archived, turned off or paused are left out: no probe would check them
/// either way (#20900).
pub(super) async fn monitors_that_say_so(
    pool: &PgPool,
    probe: &ProbeFlipCandidate,
    monitor_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "Monitor"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
             AND NOT COALESCE("isArchived", false)
             AND NOT COALESCE("disableActiveMonitoring", false)
             AND NOT COALESCE("disableActiveMonitoringBecauseOfManualIncident", false)
             AND NOT COALESCE("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", false)
             AND NOT COALESCE("isNoProbeEnabledOnThisMonitor", false)
             AND COALESCE("isAllProbesDisconnectedFromThisMonitor", false) = $2"#,
    )
    .bind(monitor_ids)
    .bind(probe.is_disconnected())
    .fetch_all(pool)
    .await
}

/// Starts to tell people of their monitors among `affected` that nothing checks them while
/// `probe` is disconnected, or that they are checked again where it is connected: each person
/// once in each project for the change `change_id`. A project that cannot be read holds up no
/// other.
pub(super) async fn start_telling_owners_of_monitors(
    deps: &ExecutorDeps,
    service: &UserNotificationService,
    probe: &ProbeFlipCandidate,
    change_id: Uuid,
    affected: &[Uuid],
) -> Vec<BeingTold> {
    if affected.is_empty() {
        return Vec::new();
    }
    let read = async {
        let owners = owners_of_monitors(&deps.pool, affected).await?;
        Ok::<_, sqlx::Error>((owners, read_projects(deps, affected).await?))
    };
    let (owners, projects) = match read.await {
        Ok(read) => read,
        Err(error) => return vec![Err(error)],
    };
    let noted_as = NotedAs {
        kind: MONITORS_OF_PROBE_CHANGED,
        resource_id: probe.id,
        change_id,
    };
    let mut being_told = Vec::new();
    for (project_id, project) in projects {
        match messages_for_project(deps, probe, project_id, &project, &owners).await {
            Ok(messages) => {
                being_told.extend(start_telling_each(deps, service, noted_as, messages).await);
            }
            Err(error) => being_told.push(Err(error)),
        }
    }
    being_told
}

/// Starts to send each person their message, unless they had it. Beside a message stands whether
/// they are told as an owner of the project alone.
pub(super) async fn start_telling_each(
    deps: &ExecutorDeps,
    service: &UserNotificationService,
    noted_as: NotedAs,
    messages: Vec<(SendUserNotificationRequest, bool)>,
) -> Vec<BeingTold> {
    stream::iter(messages)
        .map(|message| start_telling_of_monitors(deps, service, noted_as, message))
        .buffer_unordered(OWNERS_TOLD_AT_ONCE)
        .collect()
        .await
}

async fn start_telling_of_monitors(
    deps: &ExecutorDeps,
    service: &UserNotificationService,
    noted_as: NotedAs,
    (message, is_project_owner): (SendUserNotificationRequest, bool),
) -> BeingTold {
    let row = DeliveryRowParams {
        project_id: message.project_id,
        kind: noted_as.kind,
        resource_id: noted_as.resource_id,
        event_id: project_change_id(noted_as.change_id, message.project_id),
        occurrence: 1,
        user_id: message.user_id,
        is_project_owner,
        writes_feed: false,
        now: Utc::now(),
    };
    Ok(start_telling_owner(&deps.pool, service, &row, &message).await)
}

/// The delivery event id for one `(change_id, project_id)` pair: `OwnerNotificationDelivery`
/// keeps `(kind, eventId, occurrence, userId)` unique across projects, so a global probe or
/// hourly sweep telling one person about monitors in more than one project needs one event id per
/// project that stays the same on retry.
fn project_change_id(change_id: Uuid, project_id: Uuid) -> Uuid {
    let mut digest = Sha256::new();
    digest.update(change_id.as_bytes());
    digest.update(project_id.as_bytes());
    let hash = digest.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

/// The projects of `monitor_ids`, each with those of them that are its own.
pub(super) async fn read_projects(
    deps: &ExecutorDeps,
    monitor_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, ProjectMonitors>, sqlx::Error> {
    let rows: Vec<(Uuid, Option<String>, Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT m."_id", m."name", m."projectId", p."name"
           FROM "Monitor" m
           LEFT JOIN "Project" p ON p."_id" = m."projectId"
           WHERE m."_id" = ANY($1) AND m."projectId" IS NOT NULL AND m."deletedAt" IS NULL"#,
    )
    .bind(monitor_ids)
    .fetch_all(&deps.pool)
    .await?;
    let base_url = deps.public_base_url();
    let mut projects: BTreeMap<Uuid, ProjectMonitors> = BTreeMap::new();
    for (id, name, project_id, project_name) in rows {
        let project = projects.entry(project_id).or_default();
        project.name = name_or(project_name, "Project");
        project.monitors.push(AffectedMonitor {
            id,
            name: name_or(name, "Monitor"),
            link: format!("{base_url}/dashboard/{project_id}/monitors/{id}"),
        });
    }
    for project in projects.values_mut() {
        project
            .monitors
            .sort_by_cached_key(|monitor| (monitor.name.to_lowercase(), monitor.id));
    }
    Ok(projects)
}

fn name_or(name: Option<String>, fallback: &str) -> String {
    name.filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// The owners of each of `monitor_ids` that has some: its owner users and the members of its
/// owner teams, as long as they are in the project.
pub(super) async fn owners_of_monitors(
    pool: &PgPool,
    monitor_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, sqlx::Error> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT o."monitorId", o."userId"
           FROM (
               SELECT ou."projectId", ou."monitorId", ou."userId"
               FROM "MonitorOwnerUser" ou
               WHERE ou."monitorId" = ANY($1) AND ou."deletedAt" IS NULL
               UNION
               SELECT ot."projectId", ot."monitorId", tm."userId"
               FROM "MonitorOwnerTeam" ot
               INNER JOIN "TeamMember" tm
                 ON tm."teamId" = ot."teamId" AND tm."deletedAt" IS NULL
                AND tm."hasAcceptedInvitation" = TRUE
               WHERE ot."monitorId" = ANY($1) AND ot."deletedAt" IS NULL
           ) o
           WHERE o."userId" IS NOT NULL
             AND EXISTS (
                 SELECT 1 FROM "TeamMember" member
                 WHERE member."projectId" = o."projectId"
                   AND member."userId" = o."userId"
                   AND member."hasAcceptedInvitation" = TRUE
                   AND member."deletedAt" IS NULL
             )"#,
    )
    .bind(monitor_ids)
    .fetch_all(pool)
    .await?;
    let mut owners: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (monitor_id, user_id) in rows {
        owners.entry(monitor_id).or_default().push(user_id);
    }
    Ok(owners)
}

/// Who is told of which of `monitors`: the owners of each, or the project's owners when it has
/// none. Everybody is named once.
fn recipients(
    monitors: &[AffectedMonitor],
    owners: &HashMap<Uuid, Vec<Uuid>>,
    project_owners: &[Uuid],
) -> Vec<Recipient> {
    let mut recipients: Vec<Recipient> = Vec::new();
    let mut place_of: HashMap<Uuid, usize> = HashMap::new();
    for monitor in monitors {
        let (people, reason) = match owners.get(&monitor.id) {
            Some(own) => (own.as_slice(), "MonitorOwner"),
            None => (project_owners, "ProjectOwner"),
        };
        for &user_id in people {
            let place = *place_of.entry(user_id).or_insert(recipients.len());
            match recipients.get_mut(place) {
                Some(recipient) => {
                    recipient.monitors.push(monitor.clone());
                    if recipient.ownership != reason {
                        recipient.ownership = "Mixed";
                    }
                }
                None => recipients.push(Recipient {
                    user_id,
                    monitors: vec![monitor.clone()],
                    ownership: reason,
                }),
            }
        }
    }
    recipients
}

/// Who is told of which of a project's monitors, given the `owners` of those that have some.
pub(super) async fn recipients_in(
    pool: &PgPool,
    project_id: Uuid,
    project: &ProjectMonitors,
    owners: &HashMap<Uuid, Vec<Uuid>>,
) -> Result<Vec<Recipient>, sqlx::Error> {
    let is_one_without_owners = project
        .monitors
        .iter()
        .any(|monitor| !owners.contains_key(&monitor.id));
    let project_owners = if is_one_without_owners {
        resolve_project_owner_user_ids(pool, project_id).await?
    } else {
        Vec::new()
    };
    Ok(recipients(&project.monitors, owners, &project_owners))
}

/// What the people of a project are told, and whether each is told as an owner of the project
/// alone.
async fn messages_for_project(
    deps: &ExecutorDeps,
    probe: &ProbeFlipCandidate,
    project_id: Uuid,
    project: &ProjectMonitors,
    owners: &HashMap<Uuid, Vec<Uuid>>,
) -> Result<Vec<(SendUserNotificationRequest, bool)>, sqlx::Error> {
    let recipients = recipients_in(&deps.pool, project_id, project, owners).await?;
    let base_url = deps.public_base_url();
    // Every monitor there, whatever filters its reader left on the list (`RememberedFilters.ts`).
    // The pages ignore `probeId`: it keeps the links of two probes apart where the emails'
    // rollup folds those of one link into one row.
    let list_link = format!(
        "{base_url}/dashboard/{project_id}/{}?filters=none&probeId={}",
        if probe.is_disconnected() {
            "monitors/probe-disconnected"
        } else {
            "monitors"
        },
        probe.id,
    );
    let messages = recipients.into_iter().map(|recipient| {
        let is_project_owner = recipient.ownership == "ProjectOwner";
        let message = message(probe, project_id, &project.name, &list_link, recipient);
        (message, is_project_owner)
    });
    Ok(messages.collect())
}

pub(super) fn count_label(count: usize) -> String {
    if count == 1 {
        "1 monitor".to_string()
    } else {
        format!("{count} monitors")
    }
}

/// The monitors in the place of WhatsApp's one name: "Checkout API and 19 other monitors".
pub(super) fn names_for_whatsapp(monitors: &[AffectedMonitor]) -> String {
    match monitors {
        [] => String::new(),
        [only] => only.name.clone(),
        [first, _] => format!("{} and 1 other monitor", first.name),
        [first, others @ ..] => format!("{} and {} other monitors", first.name, others.len()),
    }
}

fn message(
    probe: &ProbeFlipCandidate,
    project_id: Uuid,
    project_name: &str,
    list_link: &str,
    recipient: Recipient,
) -> SendUserNotificationRequest {
    let is_disconnected = probe.is_disconnected();
    let probe_name = probe.shown_name();
    let status = probe.status_label();
    let monitors = &recipient.monitors;
    let count = monitors.len();
    let counted = count_label(count);
    let verb = if count == 1 { "is" } else { "are" };
    let (happened, subject, summary) = if is_disconnected {
        (
            format!("{counted} not being monitored"),
            format!("[Probe Disconnected] {probe_name}: {counted} not being monitored"),
            format!("Probe {probe_name} is disconnected. {counted} in project {project_name} {verb} not being monitored."),
        )
    } else {
        (
            format!("{counted} being monitored again"),
            format!("[Probe Connected] {probe_name}: {counted} being monitored again"),
            format!("Probe {probe_name} is connected again. {counted} in project {project_name} {verb} being monitored again."),
        )
    };
    // Where there is room for one link only, a single monitor's own page says more.
    let only = (count == 1).then(|| monitors.first()).flatten();
    let link = only.map_or(list_link, |monitor| monitor.link.as_str());
    let listed: Vec<Value> = monitors
        .iter()
        .take(MOST_MONITORS_LISTED)
        .map(|monitor| json!({ "monitorName": monitor.name, "monitorViewLink": monitor.link }))
        .collect();
    let remaining = count.saturating_sub(listed.len());

    let mut vars = Map::new();
    let mut set = |key: &str, value: Value| {
        vars.insert(key.to_string(), value);
    };
    set("title", json!(happened));
    set("probeName", json!(probe_name));
    set("projectName", json!(project_name));
    set("probeStatus", json!(status));
    set("isProbeDisconnected", json!(is_disconnected.to_string()));
    set("monitorCount", json!(count.to_string()));
    set("monitors", Value::Array(listed));
    set("hasMore", json!((remaining > 0).to_string()));
    set("remainingCount", json!(remaining.to_string()));
    set("viewMonitorsLink", json!(list_link));
    set("ownership", json!(recipient.ownership));
    // In a browser, that the probe is back takes the place of its being gone, whichever page the
    // two open. OneUptime's own probes check monitors in more than one project of a person's.
    let tag = format!("monitors-probe-status-{project_id}-{}", probe.id);
    set(PUSH_TAG_VAR, json!(tag));
    if recipient.ownership == "MonitorOwner" {
        set("isOwner", json!("true"));
    }

    SendUserNotificationRequest {
        project_id,
        user_id: recipient.user_id,
        event_type: EVENT_PROBE_STATUS_OF_MONITORS_CHANGED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("MonitorsAffectedByProbeStatus.hbs".to_string()),
            vars,
            body: None,
            language: None,
        },
        sms_message: build_notification_sms(&summary),
        call_message: format!(
            "This is a message from OneUptime. {summary} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        ),
        push_title: format!("Probe {status}: {probe_name}"),
        push_body: summary,
        push_url: Some(link.to_string()),
        whatsapp: Some(build_whatsapp_payload(
            WhatsAppTemplateId::MonitorProbeStatusChangedNotification,
            &[
                ("monitor_name", names_for_whatsapp(monitors)),
                ("probe_status", status.to_string()),
                ("monitor_link", link.to_string()),
            ],
        )),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(recipient.user_id),
            // The logs point at one monitor only.
            monitor_id: only.map(|monitor| monitor.id),
            ..NotificationAbout::default()
        },
    }
}
