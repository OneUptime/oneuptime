//! `Monitor:SayWhetherAProbeCanCheck`: a synthetic monitor that none of its probes can check says
//! so on its page (`Monitor.noProbeCanCheckReason`), and its owners are told once when that starts
//! and once when it ends (#16934).
//!
//! A probe whose browser runner is missing, or does not answer, asks for no synthetic monitor, so
//! its monitors keep the status they last had. The server that hears such a probe check in, or
//! hands a monitor out again, queues this job with the monitors it is about.

use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::owner_notifications::{
    build_whatsapp_payload, render_safe_markdown, resolve_resource_owners,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::owner_words::{call, sms, OwnerPush};
use crate::queues::QueueName;
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::InteractionProps;
use ou_jobs::EnqueueJob;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

/// The job's name.
pub const NO_PROBE_CAN_CHECK_JOB_NAME: &str = "Monitor:SayWhetherAProbeCanCheck";

/// The setting a monitor's owners turn these notices on and off with
/// (`SEND_MONITOR_NOTIFICATION_WHEN_NO_PROBES_ARE_MONITORING_THE_MONITOR`).
const EVENT_NO_PROBE_MONITORS: &str =
    "Send monitor notification when no probes are monitoring the monitor";

/// The column that says why.
const REASON_COLUMN: &str = "noProbeCanCheckReason";

/// The job for monitors that, at `now`, none of their probes can check, for `reason`.
pub fn no_probe_can_check_job(
    monitor_ids: &[Uuid],
    reason: &str,
    now: DateTime<Utc>,
) -> EnqueueJob {
    job(json!({
        "monitorIds": monitor_ids,
        "reason": reason,
        "asOf": now.to_rfc3339_opts(SecondsFormat::Millis, true),
    }))
}

/// The job for monitors that said no probe can check them and that a probe was just handed.
pub fn checked_again_job(monitor_ids: &[Uuid]) -> EnqueueJob {
    job(json!({ "monitorIds": monitor_ids }))
}

fn job(data: Value) -> EnqueueJob {
    EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({ "jobName": NO_PROBE_CAN_CHECK_JOB_NAME, "data": data }),
    )
}

/// Runs the job: how many monitors began or stopped to say that no probe can check them.
pub(super) async fn say_whether_a_probe_can_check(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let monitor_ids: Vec<Uuid> = data
        .get("monitorIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|id| Uuid::parse_str(id.as_str()?).ok())
        .collect();
    let reason = data
        .get("reason")
        .and_then(Value::as_str)
        .filter(|reason| !reason.is_empty());
    let as_of = data
        .get("asOf")
        .and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc));

    let mut changed = 0;
    for monitor_id in monitor_ids {
        // Those it does not get to say nothing yet, so the probe's next check-in names them again.
        if ctx.deadline.has_passed() {
            break;
        }
        let has_changed = match reason {
            Some(reason) => start_saying(deps, monitor_id, reason, as_of).await?,
            None => write_reason(deps, monitor_id, "NotNull", None).await?,
        };
        if has_changed {
            changed += 1;
            tell_owners(deps, monitor_id, reason).await;
        }
    }
    Ok(changed)
}

/// Has the monitor say `reason`, unless a probe was handed it since `as_of`. True when it said
/// nothing before.
async fn start_saying(
    deps: &ExecutorDeps,
    monitor_id: Uuid,
    reason: &str,
    as_of: Option<DateTime<Utc>>,
) -> Result<bool, HandlerError> {
    let is_checked: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
             SELECT 1 FROM "MonitorProbe"
             WHERE "monitorId" = $1 AND "deletedAt" IS NULL AND "lastPingAt" >= $2
           )"#,
    )
    .bind(monitor_id)
    .bind(as_of)
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    if is_checked {
        return Ok(false);
    }
    if write_reason(deps, monitor_id, "IsNull", Some(reason)).await? {
        return Ok(true);
    }
    // It says one already: this is the reason now, and nobody is told twice.
    write_reason(deps, monitor_id, "NotNull", Some(reason)).await?;
    Ok(false)
}

/// Writes the monitor's reason, as its own update, so that its open pages and its workflows hear
/// of it, if what it says now is as `said` ("IsNull" or "NotNull"). False when it is not.
async fn write_reason(
    deps: &ExecutorDeps,
    monitor_id: Uuid,
    said: &str,
    reason: Option<&str>,
) -> Result<bool, HandlerError> {
    let Some(monitors) = find_table("Monitor") else {
        return Err(HandlerError::Failed(
            "The Monitor table is not known to the record service.".to_string(),
        ));
    };
    let query = Map::from_iter([
        ("_id".to_string(), json!(monitor_id)),
        (REASON_COLUMN.to_string(), json!({ "_type": said })),
    ]);
    let data = Map::from_iter([(REASON_COLUMN.to_string(), json!(reason))]);
    let written = deps
        .service
        .update_one_by(monitors, query, data, &InteractionProps::root())
        .await
        .map_err(|error| HandlerError::Failed(error.to_string()))?;
    Ok(written > 0)
}

/// Tells the monitor's owners, or its project's when it has none, that no probe can check it, for
/// `reason`, or that one checks it again. What fails is logged: the monitor's page says it too.
async fn tell_owners(deps: &ExecutorDeps, monitor_id: Uuid, reason: Option<&str>) {
    let notices = match notices(deps, monitor_id, reason).await {
        Ok(notices) => notices,
        Err(error) => {
            tracing::error!(
                monitor_id = %monitor_id,
                error = %error,
                "{NO_PROBE_CAN_CHECK_JOB_NAME}: could not read whom to tell"
            );
            return;
        }
    };
    let service = UserNotificationService::from_executor_deps(deps);
    for notice in &notices {
        if let Err(error) = service.send_user_notification(notice).await {
            tracing::warn!(
                monitor_id = %monitor_id,
                user_id = %notice.user_id,
                error = %error,
                "{NO_PROBE_CAN_CHECK_JOB_NAME}: an owner could not be told"
            );
        }
    }
}

/// The notice of each of the monitor's owners.
async fn notices(
    deps: &ExecutorDeps,
    monitor_id: Uuid,
    reason: Option<&str>,
) -> Result<Vec<SendUserNotificationRequest>, sqlx::Error> {
    let Some(monitor) = sqlx::query(
        r#"SELECT m."name", m."description", m."monitorType", m."projectId",
                  p."name" AS "projectName"
           FROM "Monitor" m
           INNER JOIN "Project" p ON p."_id" = m."projectId" AND p."deletedAt" IS NULL
           WHERE m."_id" = $1 AND m."deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .fetch_optional(&deps.pool)
    .await?
    else {
        return Ok(Vec::new());
    };
    let text = |column: &str| -> Result<String, sqlx::Error> {
        Ok(monitor
            .try_get::<Option<String>, _>(column)?
            .unwrap_or_default())
    };
    let project_id: Uuid = monitor.try_get("projectId")?;
    let (owners, are_project_owners) = resolve_resource_owners(
        &deps.pool,
        project_id,
        "MonitorOwnerUser",
        "MonitorOwnerTeam",
        "monitorId",
        monitor_id,
        true,
    )
    .await?;

    let name = text("name")?;
    let link = format!(
        "{}/dashboard/{project_id}/monitors/{monitor_id}",
        deps.public_base_url()
    );
    let words = Words::of(&name, reason, &link);
    let mut vars = Map::new();
    for (key, value) in [
        ("title", words.sentence.clone()),
        ("monitorName", name),
        ("currentStatus", words.probe_status),
        ("projectName", text("projectName")?),
        (
            "monitorDescription",
            render_safe_markdown(&text("description")?),
        ),
        ("monitorViewLink", link.clone()),
        ("monitorDestination", String::new()),
        ("requestType", String::new()),
        ("monitorType", text("monitorType")?),
    ] {
        vars.insert(key.to_string(), Value::String(value));
    }
    if !are_project_owners {
        vars.insert("isOwner".to_string(), json!("true"));
    }
    let push = OwnerPush::generic(
        words.subject.clone(),
        format!("{} Click to view details.", words.sentence),
        Some(&link),
    )
    .with_tag("monitor-probe-status");
    push.carry_data_in(&mut vars);

    Ok(owners
        .into_iter()
        .map(|user_id| SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_NO_PROBE_MONITORS.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: words.subject.clone(),
                is_subject_literal: true,
                template_type: Some("MonitorProbesStatus.hbs".to_string()),
                vars: vars.clone(),
                body: None,
                language: None,
            },
            sms_message: sms(&words.sentence),
            call_message: call(&words.sentence),
            push_title: push.title.clone(),
            push_body: push.body.clone(),
            push_url: push.url.clone(),
            whatsapp: Some(build_whatsapp_payload(
                words.whatsapp,
                &words.whatsapp_values,
            )),
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                monitor_id: Some(monitor_id),
                ..NotificationAbout::default()
            },
        })
        .collect())
}

/// What a notice says of one monitor.
struct Words {
    subject: String,
    sentence: String,
    probe_status: String,
    whatsapp: WhatsAppTemplateId,
    whatsapp_values: Vec<(&'static str, String)>,
}

impl Words {
    fn of(name: &str, reason: Option<&str>, link: &str) -> Self {
        let monitor = ("monitor_name", name.to_string());
        let link = ("monitor_link", link.to_string());
        match reason {
            Some(reason) => Self {
                subject: format!("[Monitor Not Checked] {name}"),
                sentence: format!(
                    "No probe can check the monitor {name}, so its status is the last one recorded."
                ),
                probe_status: format!("No browser to check it in. {reason}"),
                whatsapp: WhatsAppTemplateId::MonitorNoProbesMonitoringNotification,
                whatsapp_values: vec![monitor, link],
            },
            None => Self {
                subject: format!("[Monitor Checked Again] {name}"),
                sentence: format!("A probe checks the monitor {name} again."),
                probe_status: "Checking".to_string(),
                whatsapp: WhatsAppTemplateId::MonitorProbeStatusChangedNotification,
                whatsapp_values: vec![
                    monitor,
                    ("probe_status", "checking it again".to_string()),
                    link,
                ],
            },
        }
    }
}
