//! What the owners of a monitor hear of its probes (#17107).
//!
//! `Monitor:TellOwnersWhetherItsProbesCheckIt`: the last probe that was on for it was switched
//! off, taken off it or deleted, or one is on again; those that are on do not answer, or one does
//! again (`MonitorService.notifyOwnersWhenNoProbeIsEnabled` and `notifyOwnersProbesDisconnected`).
//!
//! `Probe:TellOwnersOfTheMonitorsItWasGiven`: the monitors that OneUptime gave to a probe.
//!
//! Where a probe itself connects or disconnects, `Probe:UpdateConnectionStatus` tells of all its
//! monitors.

use super::affected_monitors::{tell_owners_of_monitors, EVENT_PROBE_STATUS_OF_MONITORS_CHANGED};
use super::owner_notices::{probes_status_email, requests, send, Notice, ToldMonitor};
use super::probe_status::ProbeFlipCandidate;
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::owner_notifications::build_whatsapp_payload;
use crate::executors::support::{failed, ExecutorDeps};
use ou_model_hooks::probe_flags::{ProbesNews, TELL_OWNERS_OF_PROBES_JOB};
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::Value;
use uuid::Uuid;

/// Runs `Monitor:TellOwnersWhetherItsProbesCheckIt`: how many monitors it told the owners of.
pub(super) async fn tell_whether_its_probes_check_it(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let monitor_id = id_in(data, "monitorId")?;
    let news = data
        .get("news")
        .and_then(Value::as_str)
        .and_then(ProbesNews::from_name)
        .ok_or_else(|| HandlerError::Failed("The job does not say what changed.".to_string()))?;
    let mut requests = requests(deps, monitor_id, |monitor| notice(monitor, news))
        .await
        .map_err(failed)?;
    if matches!(news, ProbesNews::NoneAnswers | ProbesNews::OneAnswers) {
        // People turn the messages of probes that do not answer on and off by themselves.
        for request in &mut requests {
            request.event_type = EVENT_PROBE_STATUS_OF_MONITORS_CHANGED.to_string();
        }
    }
    send(deps, TELL_OWNERS_OF_PROBES_JOB, monitor_id, &requests).await;
    Ok(1)
}

/// Runs `Probe:TellOwnersOfTheMonitorsItWasGiven`: how many monitors it told the owners of.
pub(super) async fn tell_owners_of_given_monitors(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let probe_id = id_in(data, "probeId")?;
    let given: Vec<Uuid> = data
        .get("monitorIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|id| Uuid::parse_str(id.as_str()?).ok())
        .collect();
    let Some(probe) = read_probe(deps, probe_id).await.map_err(failed)? else {
        return Ok(0);
    };
    // Only what is so by now: a monitor may have been changed since it was given to the probe.
    let affected: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Monitor"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
             AND NOT COALESCE("isNoProbeEnabledOnThisMonitor", false)
             AND COALESCE("isAllProbesDisconnectedFromThisMonitor", false) = $2"#,
    )
    .bind(&given)
    .bind(probe.is_disconnected())
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    tell_owners_of_monitors(deps, &probe, &affected)
        .await
        .map_err(failed)?;
    Ok(u64::try_from(affected.len()).unwrap_or(u64::MAX))
}

fn id_in(data: &Value, key: &str) -> Result<Uuid, HandlerError> {
    data.get(key)
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| HandlerError::Failed(format!("The job has no {key}.")))
}

/// The probe as it is now; none when it was deleted, or was never heard from.
async fn read_probe(
    deps: &ExecutorDeps,
    probe_id: Uuid,
) -> Result<Option<ProbeFlipCandidate>, sqlx::Error> {
    let probe: Option<(Option<Uuid>, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "projectId", "name", "connectionStatus" FROM "Probe"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(probe_id)
    .fetch_optional(&deps.pool)
    .await?;
    let Some((project_id, name, status)) = probe else {
        return Ok(None);
    };
    let new_status = match status.as_deref() {
        Some("connected") => "connected",
        Some("disconnected") => "disconnected",
        _ => return Ok(None),
    };
    Ok(Some(ProbeFlipCandidate {
        id: probe_id,
        project_id,
        name: name.unwrap_or_default(),
        description: String::new(),
        previous_status: None,
        last_alive: None,
        is_global_probe: true,
        new_status,
    }))
}

fn notice(monitor: &ToldMonitor, news: ProbesNews) -> Notice {
    let name = &monitor.name;
    let status = match news {
        ProbesNews::NoneOn => "Disabled",
        ProbesNews::OneOn => "Enabled",
        ProbesNews::NoneAnswers => "Disconnected",
        ProbesNews::OneAnswers => "Connected",
    };
    let sentence = format!("Probes for monitor {name} are {status}.");
    let title: &str = match news {
        ProbesNews::NoneOn => "No Probes Enabled. This monitor is not being monitored.",
        ProbesNews::OneOn => "Probes Enabled. This monitor is now being monitored.",
        ProbesNews::NoneAnswers | ProbesNews::OneAnswers => &sentence,
    };
    let monitor_name = ("monitor_name", name.clone());
    let link = ("monitor_link", monitor.link.clone());
    // One of the two templates says only that no probe is on.
    let whatsapp = if news == ProbesNews::NoneOn {
        build_whatsapp_payload(
            WhatsAppTemplateId::MonitorNoProbesMonitoringNotification,
            &[monitor_name, link],
        )
    } else {
        build_whatsapp_payload(
            WhatsAppTemplateId::MonitorProbeStatusChangedNotification,
            &[monitor_name, ("probe_status", status.to_string()), link],
        )
    };
    Notice {
        subject: format!("[{status} Monitor Probes] {name}"),
        email_template: "MonitorProbesStatus.hbs",
        email_vars: probes_status_email(monitor, title, status),
        push_tag: "monitor-probe-status",
        whatsapp: Some(whatsapp),
        sentence,
    }
}
