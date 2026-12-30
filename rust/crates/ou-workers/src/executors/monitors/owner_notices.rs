//! What the jobs share that tell the owners of a monitor about it: whom they tell, and how.

use crate::cron::HandlerError;
use crate::executors::owner_notifications::{render_safe_markdown, resolve_resource_owners};
use crate::executors::support::{failed, ExecutorDeps};
use crate::monitor_destination::{monitor_destination_info, MonitorDestinationInfo};
use crate::owner_words::{call, sms, OwnerPush};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, UserWhatsAppPayload,
};
use ou_notifications::email_templates::{EmailEnvelope, SafeHtml};
use ou_runtime::job_failures::one_failed;
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

/// The setting a monitor's owners turn these notices on and off with
/// (`SEND_MONITOR_NOTIFICATION_WHEN_NO_PROBES_ARE_MONITORING_THE_MONITOR`).
pub(super) const EVENT_NO_PROBE_MONITORS: &str =
    "Send monitor notification when no probes are monitoring the monitor";

/// The monitor a notice is about.
pub(super) struct ToldMonitor {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) monitor_type: String,
    /// What it checks.
    pub(super) checks: MonitorDestinationInfo,
    pub(super) project_name: String,
    /// Its page.
    pub(super) link: String,
    /// Whether it has owners of its own: they are told, or else its project's.
    pub(super) has_owners: bool,
}

/// The email part of a monitor owner notice.
pub(super) enum NoticeEmail {
    Simple(SafeHtml),
    Template {
        template: &'static str,
        vars: Map<String, Value>,
    },
}

/// What a notice says.
pub(super) struct Notice {
    pub(super) subject: String,
    /// What an SMS, a call and a push say.
    pub(super) sentence: String,
    pub(super) email: NoticeEmail,
    pub(super) push_tag: &'static str,
    /// Only what has a template that Meta approved goes to WhatsApp.
    pub(super) whatsapp: Option<UserWhatsAppPayload>,
}

/// What "MonitorProbesStatus.hbs" shows: `title`, and `probe_status` among the monitor's details.
pub(super) fn probes_status_email(
    monitor: &ToldMonitor,
    title: &str,
    probe_status: &str,
) -> Map<String, Value> {
    let description = render_safe_markdown(&monitor.description);
    let mut vars = Map::new();
    for (key, value) in [
        ("title", title),
        ("monitorName", &monitor.name),
        ("currentStatus", probe_status),
        ("projectName", &monitor.project_name),
        ("monitorDescription", &description),
        ("monitorViewLink", &monitor.link),
        ("monitorDestination", &monitor.checks.monitor_destination),
        ("requestType", &monitor.checks.request_type),
        ("monitorType", &monitor.checks.monitor_type),
    ] {
        vars.insert(key.to_string(), json!(value));
    }
    if monitor.has_owners {
        vars.insert("isOwner".to_string(), json!("true"));
    }
    vars
}

/// Tells the owners of the monitor what `notice` says of it, for `job_name`. When they cannot be
/// read the job fails, and is run again.
pub(super) async fn tell_owners(
    deps: &ExecutorDeps,
    job_name: &str,
    monitor_id: Uuid,
    notice: impl FnOnce(&ToldMonitor) -> Notice,
) -> Result<(), HandlerError> {
    let requests = requests(deps, monitor_id, notice).await.map_err(failed)?;
    send(deps, job_name, monitor_id, &requests).await;
    Ok(())
}

/// Sends the owners of the monitor their notices, for `job_name`. What fails is logged: the
/// monitor's own page says it too.
pub(super) async fn send(
    deps: &ExecutorDeps,
    job_name: &str,
    monitor_id: Uuid,
    requests: &[SendUserNotificationRequest],
) {
    let service = UserNotificationService::from_executor_deps(deps);
    for request in requests {
        if let Err(error) = service.start_user_notification(request).await {
            tracing::warn!(
                %monitor_id,
                user_id = %request.user_id,
                %error,
                "{job_name}: an owner could not be told"
            );
            one_failed("owners", &error);
        }
    }
}

/// What `notice` says of the monitor, for each of its owners.
pub(super) async fn requests(
    deps: &ExecutorDeps,
    monitor_id: Uuid,
    notice: impl FnOnce(&ToldMonitor) -> Notice,
) -> Result<Vec<SendUserNotificationRequest>, sqlx::Error> {
    let Some(monitor) = sqlx::query(
        r#"SELECT m."name", m."description", m."monitorType", m."monitorSteps", m."projectId",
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
    let monitor_type = text("monitorType")?;
    let steps: Option<Value> = monitor.try_get("monitorSteps")?;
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
    let monitor = ToldMonitor {
        name: text("name")?,
        description: text("description")?,
        checks: monitor_destination_info(Some(monitor_type.as_str()), steps.as_ref()),
        monitor_type,
        project_name: text("projectName")?,
        link: format!(
            "{}/dashboard/{project_id}/monitors/{monitor_id}",
            deps.public_base_url()
        ),
        has_owners: !are_project_owners,
    };

    let notice = notice(&monitor);
    let push = OwnerPush::generic(
        notice.subject.clone(),
        format!("{} Click to view details.", notice.sentence),
        Some(&monitor.link),
    )
    .with_tag(notice.push_tag);
    let mut email_envelope = match notice.email {
        NoticeEmail::Simple(message) => EmailEnvelope::simple_message(&notice.subject, &message),
        NoticeEmail::Template { template, vars } => EmailEnvelope {
            subject: notice.subject.clone(),
            is_subject_literal: true,
            template_type: Some(template.to_string()),
            vars,
            body: None,
            language: None,
        },
    };
    push.carry_data_in(&mut email_envelope.vars);

    Ok(owners
        .into_iter()
        .map(|user_id| SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_NO_PROBE_MONITORS.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: email_envelope.clone(),
            sms_message: sms(&notice.sentence),
            call_message: call(&notice.sentence),
            push_title: push.title.clone(),
            push_body: push.body.clone(),
            push_url: push.url.clone(),
            whatsapp: notice.whatsapp.clone(),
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
