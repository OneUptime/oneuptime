//! Monitors that need a probe, have none switched on, and do not say so: nothing checks them, and
//! nobody was told. The hourly look finds them and marks them, and the people they belong to are
//! told once, in one message for each person and project.

use super::affected_monitors::{
    count_label, names_for_whatsapp, owners_of_monitors, read_projects, recipients_in,
    start_telling_each, NotedAs, Recipient, MOST_MONITORS_LISTED,
};
use super::connection_news::{change_id_of, TRIED_AGAIN_AFTER_MS};
use super::owner_notices::EVENT_NO_PROBE_MONITORS;
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::owner_notifications::{
    build_whatsapp_payload, owners_told, render_safe_markdown,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::executors::unfinished_monitors::unfinished_monitors;
use crate::owner_words::{call, sms};
use crate::queues::QueueName;
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use crate::JOB_BACKOFF_DELAY_FIELD;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_markdown::escape_markdown_inline;
use ou_model_hooks::monitor_probe::PROBED_MONITOR_TYPES;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

/// Tells a project's people which of their monitors have no probe switched on.
pub(super) const TELL_OF_MONITORS_WITHOUT_PROBE_JOB_NAME: &str =
    "Monitor:TellOwnersOfMonitorsWithoutProbe";

/// What the owners' `OwnerNotificationDelivery` rows call the message.
const MONITORS_WITHOUT_PROBE: &str = "MonitorsWithoutProbe";

/// Marks the monitors that need a probe, have none switched on, and do not say so, and has the
/// people they belong to told: how many. One whose create is still to be finished gets its probes
/// by that, and is left alone until then.
pub(super) async fn mark_monitors_without_probe(deps: &ExecutorDeps) -> Result<usize, sqlx::Error> {
    let mut found = monitors_without_probe(&deps.pool).await?;
    if found.is_empty() {
        return Ok(0);
    }
    let unfinished = unfinished_monitors(deps).await?;
    let unfinished: HashSet<Uuid> = unfinished.into_iter().map(|(_, monitor)| monitor).collect();
    found.retain(|monitor| !unfinished.contains(monitor));

    let mut transaction = deps.pool.begin().await?;
    // Asked again: somebody may have given one a probe meanwhile.
    let marked: Vec<Vec<Uuid>> = sqlx::query_scalar(
        r#"WITH marked AS (
               UPDATE "Monitor" m
               SET "isNoProbeEnabledOnThisMonitor" = TRUE,
                   "isAllProbesDisconnectedFromThisMonitor" = FALSE,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE m."_id" = ANY($1)
                 AND m."isNoProbeEnabledOnThisMonitor" IS NOT TRUE
                 AND NOT EXISTS (
                     SELECT 1 FROM "MonitorProbe" mp
                     WHERE mp."monitorId" = m."_id" AND mp."deletedAt" IS NULL AND mp."isEnabled"
                 )
               RETURNING m."projectId", m."_id"
           )
           SELECT ARRAY_AGG("_id" ORDER BY "_id") FROM marked GROUP BY "projectId""#,
    )
    .bind(&found)
    .fetch_all(&mut *transaction)
    .await?;
    for monitors in &marked {
        tells_owners_of(monitors).queue_on(&mut transaction).await?;
    }
    transaction.commit().await?;
    Ok(marked.iter().map(Vec::len).sum())
}

/// The monitors that a probe would check now, that have none switched on, and that do not say so.
/// One made in the last ten minutes may still be given its probes.
async fn monitors_without_probe(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT m."_id"
           FROM "Monitor" m
           INNER JOIN "Project" p ON p."_id" = m."projectId"
           WHERE m."monitorType" = ANY($1)
             AND m."isNoProbeEnabledOnThisMonitor" IS NOT TRUE
             AND m."createdAt" < NOW() - INTERVAL '10 minutes'
             AND m."deletedAt" IS NULL
             AND m."isArchived" = FALSE
             AND m."disableActiveMonitoring" = FALSE
             AND m."disableActiveMonitoringBecauseOfManualIncident" = FALSE
             AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = FALSE
             AND p."deletedAt" IS NULL
             AND p."isBlocked" = FALSE
             AND COALESCE(p."paymentProviderSubscriptionStatus", 'active')
                 IN ('active', 'trialing', 'past_due')
             AND COALESCE(p."paymentProviderMeteredSubscriptionStatus", 'active')
                 IN ('active', 'trialing', 'past_due')
             AND NOT EXISTS (
                 SELECT 1 FROM "MonitorProbe" mp
                 WHERE mp."monitorId" = m."_id" AND mp."deletedAt" IS NULL AND mp."isEnabled"
             )"#,
    )
    .bind(PROBED_MONITOR_TYPES)
    .fetch_all(pool)
    .await
}

/// The job that tells people of `monitors`, which are of one project.
fn tells_owners_of(monitors: &[Uuid]) -> JobWithRecord {
    // Who was told is noted under this id, so that a job that is tried again tells nobody twice.
    let change_id = Uuid::new_v4();
    let mut payload = json!({
        "jobName": TELL_OF_MONITORS_WITHOUT_PROBE_JOB_NAME,
        "data": { "changeId": change_id, "monitorIds": monitors },
    });
    payload[JOB_BACKOFF_DELAY_FIELD] = json!(TRIED_AGAIN_AFTER_MS);
    JobWithRecord {
        queue: QueueName::Worker.as_str(),
        idempotency_key: format!("monitors-without-probe:{change_id}"),
        payload,
        held_for: Duration::ZERO,
    }
}

/// Tells people of those of the job's monitors that still say that no probe is switched on for
/// them: how many people.
pub(super) async fn tell_of_monitors_without_probe(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let named = data.get("monitorIds").and_then(Value::as_array);
    let named: Vec<Uuid> = named
        .into_iter()
        .flatten()
        .filter_map(|id| Uuid::parse_str(id.as_str()?).ok())
        .collect();
    let monitors: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Monitor"
           WHERE "_id" = ANY($1) AND "isNoProbeEnabledOnThisMonitor" AND "deletedAt" IS NULL"#,
    )
    .bind(&named)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let owners = owners_of_monitors(&deps.pool, &monitors).await;
    let owners = owners.map_err(failed)?;
    let service = UserNotificationService::from_executor_deps(deps);
    let mut being_told = Vec::new();
    for (project_id, project) in read_projects(deps, &monitors).await.map_err(failed)? {
        let recipients = recipients_in(&deps.pool, project_id, &project, &owners).await;
        let messages = recipients.map_err(failed)?.into_iter().map(|recipient| {
            let is_project_owner = recipient.ownership == "ProjectOwner";
            let message = message(deps, project_id, &project.name, &recipient);
            (message, is_project_owner)
        });
        let noted_as = NotedAs {
            kind: MONITORS_WITHOUT_PROBE,
            resource_id: project_id,
            change_id: change_id_of(data),
        };
        being_told.extend(start_telling_each(deps, &service, noted_as, messages.collect()).await);
    }
    let (told, not_told) = owners_told(being_told).await;
    if not_told.is_empty() {
        return Ok(told);
    }
    Err(HandlerError::Failed(format!(
        "{} of the notices of monitors without a probe could not be given: {}",
        not_told.len(),
        not_told.join("; ")
    )))
}

fn message(
    deps: &ExecutorDeps,
    project_id: Uuid,
    project_name: &str,
    recipient: &Recipient,
) -> SendUserNotificationRequest {
    let monitors = &recipient.monitors;
    let list_link = format!(
        "{}/dashboard/{project_id}/monitors/probe-disabled",
        deps.public_base_url()
    );
    // Where there is room for one link only, a single monitor's own page says more.
    let only = match monitors.as_slice() {
        [only] => Some(only),
        _ => None,
    };
    let link = only.map_or(list_link.as_str(), |monitor| monitor.link.as_str());
    let counted = count_label(monitors.len());
    let (what, summary) = match only {
        Some(monitor) => (
            format!("{} is not being monitored", monitor.name),
            format!(
                "No enabled probe checks monitor {} in project {project_name}, so it is not being monitored.",
                monitor.name
            ),
        ),
        None => (
            format!("{counted} are not being monitored"),
            format!("No enabled probe checks {counted} in project {project_name}, so they are not being monitored."),
        ),
    };
    let subject = format!("[No Probe Enabled] {what}");
    let email = render_safe_markdown(&email_text(project_name, recipient, &list_link));

    SendUserNotificationRequest {
        project_id,
        user_id: recipient.user_id,
        event_type: EVENT_NO_PROBE_MONITORS.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars: Map::from_iter([
                ("subject".to_string(), json!(subject)),
                ("message".to_string(), json!(email)),
            ]),
            body: None,
            language: None,
        },
        sms_message: sms(&summary),
        call_message: call(&summary),
        push_title: "No Probe Enabled".to_string(),
        push_body: summary,
        push_url: Some(link.to_string()),
        whatsapp: Some(build_whatsapp_payload(
            WhatsAppTemplateId::MonitorNoProbesMonitoringNotification,
            &[
                ("monitor_name", names_for_whatsapp(monitors)),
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

/// The email, in Markdown: the monitors, what to do about them, and why the person is told.
fn email_text(project_name: &str, recipient: &Recipient, list_link: &str) -> String {
    let monitors = &recipient.monitors;
    let (these, they_are) = match monitors.len() {
        1 => ("this monitor", "it is"),
        _ => ("these monitors", "they are"),
    };
    let mut listed: Vec<String> = monitors
        .iter()
        .take(MOST_MONITORS_LISTED)
        .map(|monitor| {
            let name = escape_markdown_inline(&monitor.name);
            format!("- [{name}]({})", monitor.link)
        })
        .collect();
    let remaining = monitors.len().saturating_sub(listed.len());
    if remaining > 0 {
        listed.push(format!("- and {remaining} more"));
    }
    let why = match recipient.ownership {
        "MonitorOwner" => format!("you are an owner of {these}"),
        "ProjectOwner" => {
            format!("no owners have been added to {these} and you are an owner of the project")
        }
        _ => "you are an owner of some of these monitors, and the others have no owners and you are an owner of the project".to_string(),
    };
    let project_name = escape_markdown_inline(project_name);
    let listed = listed.join("\n");
    format!(
        "No enabled probe checks {these} in project **{project_name}**, so {they_are} not being monitored:\n\n\
         {listed}\n\n\
         Enable or add a probe on a monitor's Probes & Interval page to start its checks. \
         [View all monitors with no probe enabled]({list_link})\n\n\
         You are receiving this email because {why}. You can choose which notifications you \
         receive under User Settings > Notification Settings."
    )
}
