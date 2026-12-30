//! What the owners of a monitor hear of its probes (#17107).
//!
//! `Monitor:TellOwnersWhetherItsProbesCheckIt`: the last probe that was on for it was switched
//! off, taken off it or deleted, or one is on again; those that are on do not answer, or one does
//! again (`MonitorService.notifyOwnersWhenNoProbeIsEnabled` and `notifyOwnersProbesDisconnected`).
//!
//! `Probe:TellOwnersOfTheMonitorsItWasGiven`: the monitors that OneUptime gave to a probe.
//!
//! Where a probe itself connects or disconnects, `Probe:TellOwnersItConnectedOrDisconnected`
//! tells of all its monitors.

use super::affected_monitors::{
    monitors_that_say_so, start_telling_owners_of_monitors, EVENT_PROBE_STATUS_OF_MONITORS_CHANGED,
};
use super::connection_news::{all_told, change_id_of};
use super::owner_notices::{probes_status_email, requests, send, Notice, NoticeEmail, ToldMonitor};
use super::probe_status::ProbeFlipCandidate;
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::owner_notifications::build_whatsapp_payload;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::UserNotificationService;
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
    let probe = ProbeFlipCandidate::read(&deps.pool, probe_id).await;
    let Some(probe) = probe.map_err(failed)? else {
        return Ok(0);
    };
    let affected = monitors_that_say_so(&deps.pool, &probe, &given)
        .await
        .map_err(failed)?;
    let service = UserNotificationService::from_executor_deps(deps);
    let change = change_id_of(data);
    let being_told =
        start_telling_owners_of_monitors(deps, &service, &probe, change, &affected).await;
    all_told(&probe, being_told).await?;
    Ok(u64::try_from(affected.len()).unwrap_or(u64::MAX))
}

pub(super) fn id_in(data: &Value, key: &str) -> Result<Uuid, HandlerError> {
    data.get(key)
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| HandlerError::Failed(format!("The job has no {key}.")))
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
        email: NoticeEmail::Template {
            template: "MonitorProbesStatus.hbs",
            vars: probes_status_email(monitor, title, status),
        },
        push_tag: "monitor-probe-status",
        whatsapp: Some(whatsapp),
        sentence,
    }
}
