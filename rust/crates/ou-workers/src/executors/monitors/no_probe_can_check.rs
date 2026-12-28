//! `Monitor:SayWhetherAProbeCanCheck`: a monitor that none of its probes can check says so on its
//! page (`Monitor.noProbeCanCheckReason`), and its owners are told once when that starts and once
//! when it ends (#16934). What they are owed is written down with what the page says, and has a job
//! of its own ([`crate::owed_notices`]), as long as it is still so.
//!
//! A probe whose browser runner is missing, or does not answer, asks for no synthetic monitor, so
//! its monitors keep the status they last had. The server that hears such a probe check in, or
//! hands a monitor out again, queues this job with the monitors it is about. A probe that cannot
//! ping, and hears nothing of a host otherwise, reports that: what judges its checks queues it.

use super::owner_notices::{probes_status_email, requests, Notice, NoticeEmail, ToldMonitor};
use crate::catalog::JobDomain;
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::owner_notifications::build_whatsapp_payload;
use crate::executors::support::{failed, ExecutorDeps};
use crate::owed_notices::{Notice as NoticeToTell, Telling};
use crate::queues::QueueName;
use crate::user_notifications::UserNotificationService;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::{InteractionProps, UpdateBy};
use ou_jobs::EnqueueJob;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The job's name.
pub const NO_PROBE_CAN_CHECK_JOB_NAME: &str = "Monitor:SayWhetherAProbeCanCheck";

/// The job that tells a monitor's owners what they are owed about it.
pub const NO_PROBE_NOTICE_JOB_NAME: &str = "Monitor:TellOwnersWhetherAProbeCanCheck";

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
        let has_changed = match reason {
            Some(reason) => start_saying(deps, monitor_id, reason, as_of).await?,
            None => {
                let owed = MonitorCheckNotice::owed_for(monitor_id, true);
                write_reason(deps, monitor_id, "NotNull", None, Some(owed)).await?
            }
        };
        changed += u64::from(has_changed);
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
    let owed = MonitorCheckNotice::owed_for(monitor_id, false);
    if write_reason(deps, monitor_id, "IsNull", Some(reason), Some(owed)).await? {
        return Ok(true);
    }
    // It says one already: this is the reason now, and nobody is told twice.
    write_reason(deps, monitor_id, "NotNull", Some(reason), None).await?;
    Ok(false)
}

/// Writes the monitor's reason with what is `owed` for it, as its own update, so that its open
/// pages and its workflows hear of it, if what it says now is as `said` ("IsNull" or "NotNull").
/// False when it is not.
async fn write_reason(
    deps: &ExecutorDeps,
    monitor_id: Uuid,
    said: &str,
    reason: Option<&str>,
    owed: Option<OwedNotice>,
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
    let mut update = UpdateBy::new(query, data, InteractionProps::root());
    update.limit = 1;
    if let Some(owed) = owed {
        update.writes.push(Arc::new(owed));
    }
    let written = deps.service.update_by(monitors, update).await;
    Ok(written.map_err(failed)? > 0)
}

/// What a monitor's owners are owed: that no probe can check it, or that one checks it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MonitorCheckNotice {
    monitor_id: Uuid,
    is_checked_again: bool,
}

impl MonitorCheckNotice {
    /// What is owed now. While one waits, another of the monitor that says the same is not written.
    fn owed_for(monitor_id: Uuid, is_checked_again: bool) -> OwedNotice {
        let what = if is_checked_again {
            "monitor-checked-again"
        } else {
            "monitor-not-checked"
        };
        let key = format!("{what}:{monitor_id}");
        let name = format!("{key}:{}", Utc::now().timestamp_millis());
        let notice = Self {
            monitor_id,
            is_checked_again,
        };
        notice.owed(name).unless_owed(key)
    }
}

#[async_trait]
impl NoticeToTell for MonitorCheckNotice {
    const JOB: &'static str = NO_PROBE_NOTICE_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::Monitor;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let says: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "noProbeCanCheckReason" FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.monitor_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;
        let Some(reason) = says.filter(|reason| reason.is_none() == self.is_checked_again) else {
            return Ok(());
        };
        let requests = requests(deps, self.monitor_id, |monitor| {
            notice(monitor, reason.as_deref())
        });
        let requests = requests.await.map_err(failed)?;
        let service = UserNotificationService::from_executor_deps(deps);
        telling.tell_people(&service, requests, false).await;
        Ok(())
    }
}

/// Says that no probe can check the monitor, for `reason`, or that one checks it again.
fn notice(monitor: &ToldMonitor, reason: Option<&str>) -> Notice {
    let words = Words::of(monitor, reason);
    let vars = probes_status_email(monitor, &words.sentence, &words.probe_status);
    Notice {
        subject: words.subject,
        sentence: words.sentence,
        email: NoticeEmail::Template {
            template: "MonitorProbesStatus.hbs",
            vars,
        },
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
