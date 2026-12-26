//! `Monitor:SayWhetherAProbeCanCheck`: a monitor that none of its probes can check says so on its
//! page (`Monitor.noProbeCanCheckReason`), and its owners are told once when that starts and once
//! when it ends (#16934).
//!
//! A probe whose browser runner is missing, or does not answer, asks for no synthetic monitor, so
//! its monitors keep the status they last had. The server that hears such a probe check in, or
//! hands a monitor out again, queues this job with the monitors it is about. A probe that cannot
//! ping, and hears nothing of a host otherwise, reports that: what judges its checks queues it.

use super::owner_notices::{requests, send, Notice, ToldMonitor};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::owner_notifications::{build_whatsapp_payload, render_safe_markdown};
use crate::executors::support::{failed, ExecutorDeps};
use crate::queues::QueueName;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::InteractionProps;
use ou_jobs::EnqueueJob;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The job's name.
pub const NO_PROBE_CAN_CHECK_JOB_NAME: &str = "Monitor:SayWhetherAProbeCanCheck";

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

/// The job for a monitor that is checked with a ping, when none of its probes can send one, or
/// say otherwise whether its host is up, for `reason`.
pub fn no_probe_can_ping_job(monitor_id: Uuid, reason: &str) -> EnqueueJob {
    job(json!({ "monitorIds": [monitor_id], "reason": reason }))
}

/// The job for monitors that said no probe can check them and that a probe checks again.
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
        // The same goes for one whose owners cannot be read now: once it has said its reason, no
        // check-in names it again.
        let notices = requests(deps, monitor_id, |monitor| notice(monitor, reason))
            .await
            .map_err(failed)?;
        let has_changed = match reason {
            Some(reason) => start_saying(deps, monitor_id, reason, as_of).await?,
            None => write_reason(deps, monitor_id, "NotNull", None).await?,
        };
        if has_changed {
            changed += 1;
            send(deps, NO_PROBE_CAN_CHECK_JOB_NAME, monitor_id, &notices).await;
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

/// Says that no probe can check the monitor, for `reason`, or that one checks it again.
fn notice(monitor: &ToldMonitor, reason: Option<&str>) -> Notice {
    let words = Words::of(monitor, reason);
    let description = render_safe_markdown(&monitor.description);
    let mut vars = Map::new();
    for (key, value) in [
        ("title", words.sentence.as_str()),
        ("monitorName", &monitor.name),
        ("currentStatus", &words.probe_status),
        ("projectName", &monitor.project_name),
        ("monitorDescription", &description),
        ("monitorViewLink", &monitor.link),
        ("monitorDestination", ""),
        ("requestType", ""),
        ("monitorType", &monitor.monitor_type),
    ] {
        vars.insert(key.to_string(), json!(value));
    }
    if monitor.has_owners {
        vars.insert("isOwner".to_string(), json!("true"));
    }
    Notice {
        subject: words.subject,
        sentence: words.sentence,
        email_template: "MonitorProbesStatus.hbs",
        email_vars: vars,
        push_tag: "monitor-probe-status",
        whatsapp: Some(build_whatsapp_payload(
            words.whatsapp,
            &words.whatsapp_values,
        )),
    }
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
    fn of(told: &ToldMonitor, reason: Option<&str>) -> Self {
        let name = &told.name;
        let monitor = ("monitor_name", name.clone());
        let link = ("monitor_link", told.link.clone());
        let obstacle = match told.monitor_type.as_str() {
            "Ping" | "IP" | "Network Device" => "Its probes cannot send pings.",
            _ => "No browser to check it in.",
        };
        match reason {
            Some(reason) => Self {
                subject: format!("[Monitor Not Checked] {name}"),
                sentence: format!(
                    "No probe can check the monitor {name}, so its status is the last one recorded."
                ),
                probe_status: format!("{obstacle} {reason}"),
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
