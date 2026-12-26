//! What people are told of their monitors when a probe stops answering, and when it answers again:
//! which ones nothing checks any more, or which are checked again. One message for each person and
//! project, which names the probe and lists the monitors, however many there are (Node's
//! `ProbeMonitorsNotification`). A monitor's owners are told of it, or the project's owners when
//! it has none.

use super::probe_status::ProbeFlipCandidate;
use crate::executors::owner_notifications::{
    build_whatsapp_payload, resolve_project_owner_user_ids,
};
use crate::executors::support::ExecutorDeps;
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use ou_model_hooks::probe_flags::ChangedMonitor;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// The setting people turn these messages on and off with
/// (`NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_PORBE_STATUS_CHANGES`).
pub(super) const EVENT_PROBE_STATUS_OF_MONITORS_CHANGED: &str =
    "Send monitor notification when probe status changes";

/// How many monitors the email lists before it says how many more there are.
const MOST_MONITORS_LISTED: usize = 25;

/// A monitor the probe took down, or brought back.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AffectedMonitor {
    id: Uuid,
    name: String,
    link: String,
}

/// A project's monitors that the probe took down, or brought back.
#[derive(Debug, Clone, Default)]
struct ProjectMonitors {
    name: String,
    /// Sorted by name.
    monitors: Vec<AffectedMonitor>,
}

/// Somebody who is told, and of which monitors.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Recipient {
    user_id: Uuid,
    monitors: Vec<AffectedMonitor>,
    /// Why they are told, in the email template's words: `MonitorOwner`, `ProjectOwner`, or
    /// `Mixed`.
    ownership: &'static str,
}

/// Tells people of their monitors among `changed` that nothing checks any more since `probe`
/// disconnected, or that are checked again since it connected. A monitor whose mark moved for
/// another reason than this probe is not named.
pub(super) async fn tell_owners_of_affected_monitors(
    deps: &ExecutorDeps,
    probe: &ProbeFlipCandidate,
    changed: &[ChangedMonitor],
) -> Result<(), sqlx::Error> {
    let affected: Vec<Uuid> = changed
        .iter()
        .filter(|monitor| {
            monitor.uses_probe && monitor.all_probes_disconnected == Some(probe.is_disconnected())
        })
        .map(|monitor| monitor.id)
        .collect();
    tell_owners_of_monitors(deps, probe, &affected).await
}

/// Tells people of their monitors among `affected` that nothing checks them while `probe` is
/// disconnected, or that they are checked again where it is connected.
pub(super) async fn tell_owners_of_monitors(
    deps: &ExecutorDeps,
    probe: &ProbeFlipCandidate,
    affected: &[Uuid],
) -> Result<(), sqlx::Error> {
    if affected.is_empty() {
        return Ok(());
    }
    let owners = owners_of_monitors(&deps.pool, affected).await?;
    for (project_id, project) in read_projects(deps, affected).await? {
        if let Err(err) = tell_project(deps, probe, project_id, &project, &owners).await {
            tracing::error!(
                probe_id = %probe.id,
                project_id = %project_id,
                error = %err,
                "Probe:UpdateConnectionStatus: could not tell a project's people of the monitors of the probe"
            );
        }
    }
    Ok(())
}

async fn read_projects(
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
async fn owners_of_monitors(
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

async fn tell_project(
    deps: &ExecutorDeps,
    probe: &ProbeFlipCandidate,
    project_id: Uuid,
    project: &ProjectMonitors,
    owners: &HashMap<Uuid, Vec<Uuid>>,
) -> Result<(), sqlx::Error> {
    let is_one_without_owners = project
        .monitors
        .iter()
        .any(|monitor| !owners.contains_key(&monitor.id));
    let project_owners = if is_one_without_owners {
        resolve_project_owner_user_ids(&deps.pool, project_id).await?
    } else {
        Vec::new()
    };
    let base_url = deps.public_base_url();
    // The pages ignore `probeId`: it keeps the links of two probes apart where the emails'
    // rollup folds those of one link into one row.
    let list_link = format!(
        "{base_url}/dashboard/{project_id}/{}?probeId={}",
        if probe.is_disconnected() {
            "monitors/probe-disconnected"
        } else {
            "monitors"
        },
        probe.id,
    );
    let service = UserNotificationService::from_executor_deps(deps);
    for recipient in recipients(&project.monitors, owners, &project_owners) {
        let user_id = recipient.user_id;
        let request = message(probe, project_id, &project.name, &list_link, recipient);
        if let Err(err) = service.start_user_notification(&request).await {
            tracing::error!(
                probe_id = %probe.id,
                user_id = %user_id,
                error = %err,
                "Probe:UpdateConnectionStatus: could not tell somebody of their monitors of the probe"
            );
        }
    }
    Ok(())
}

fn count_label(count: usize) -> String {
    if count == 1 {
        "1 monitor".to_string()
    } else {
        format!("{count} monitors")
    }
}

/// The monitors in the place of WhatsApp's one name: "Checkout API and 19 other monitors".
fn names_for_whatsapp(monitors: &[AffectedMonitor]) -> String {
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
