//! `Monitor:SayWhichCriteriaAreNotJudged`: the owners of a monitor are told once when some of its
//! criteria could not be judged for an hour (#17765).
//!
//! A criteria may compare a check with earlier data that cannot be read, or have a JavaScript
//! expression that is stopped before its end. As long as that lasts it opens and resolves nothing,
//! so nobody would hear of an outage. The evaluation that finds a monitor like that for an hour
//! queues this job.
//!
//! It is queued too for a monitor that is not judged at all, because its queries ask for more
//! than a server can search, hold or wait for.

use super::owner_notices::{tell_owners, Notice, NoticeEmail, ToldMonitor};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;
use ou_jobs::EnqueueJob;
use ou_notifications::email_templates::SafeHtml;
use serde_json::{json, Value};
use uuid::Uuid;

/// The job's name.
pub const CRITERIA_NOT_JUDGED_JOB_NAME: &str = "Monitor:SayWhichCriteriaAreNotJudged";

/// The job for a monitor whose criteria of these names could not be judged for an hour.
pub fn criteria_not_judged_job(monitor_id: Uuid, criteria: &[String]) -> EnqueueJob {
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": CRITERIA_NOT_JUDGED_JOB_NAME,
            "data": { "monitorId": monitor_id, "criteria": criteria },
        }),
    );
    job.idempotency_key = Some(format!("criteria-not-judged:{monitor_id}"));
    job
}

/// The job for a monitor that was not judged for an hour, because it is over a limit. `why` says
/// which, and what to change.
pub fn monitor_over_limit_job(monitor_id: Uuid, why: &str) -> EnqueueJob {
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": CRITERIA_NOT_JUDGED_JOB_NAME,
            "data": { "monitorId": monitor_id, "why": why },
        }),
    );
    job.idempotency_key = Some(format!("monitor-over-limit:{monitor_id}"));
    job
}

/// Runs the job: how many monitors it told the owners of.
pub(super) async fn say_which_criteria_are_not_judged(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let monitor_id = data
        .get("monitorId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| HandlerError::Failed("The job names no monitor.".to_string()))?;
    let criteria: Vec<&str> = data
        .get("criteria")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let why = data.get("why").and_then(Value::as_str);
    tell_owners(deps, CRITERIA_NOT_JUDGED_JOB_NAME, monitor_id, |monitor| {
        why.map_or_else(
            || notice(monitor, &criteria),
            |why| over_limit_notice(monitor, why),
        )
    })
    .await?;
    Ok(1)
}

fn notice(monitor: &ToldMonitor, criteria: &[&str]) -> Notice {
    let ToldMonitor { name, link, .. } = monitor;
    let subject = format!("[Monitor Criteria Not Judged] {name}");
    let named: Vec<String> = criteria.iter().map(|name| format!("\"{name}\"")).collect();
    let sentence = format!(
        "For more than an hour OneUptime could not judge the criteria {} of the monitor {name}: it \
         could not read the earlier data that a condition compares with, or could not run a \
         condition's JavaScript expression to its end. Until it can, the criteria open no \
         incidents or alerts, and resolve none.",
        named.join(", ")
    );
    let message = SafeHtml::new()
        .text(&sentence)
        .lit(
            " <br/> <br/> The logs of the monitor say which condition it is. If this goes on, \
             narrow down what the condition looks at, have it look back over a shorter time, or \
             make its expression do less. <br/> <br/> ",
        )
        .link(link, link);
    Notice {
        email: NoticeEmail::Simple(message),
        push_tag: "monitor-criteria-not-judged",
        whatsapp: None,
        subject,
        sentence,
    }
}

fn over_limit_notice(monitor: &ToldMonitor, why: &str) -> Notice {
    let ToldMonitor { name, link, .. } = monitor;
    let subject = format!("[Monitor Not Judged] {name}");
    let sentence = format!(
        "For more than an hour OneUptime could not judge the monitor {name}. {why} Until that is \
         changed, the monitor opens no incidents or alerts, and resolves none."
    );
    let message = SafeHtml::new()
        .text(&sentence)
        .lit(" <br/> <br/> ")
        .link(link, link);
    Notice {
        email: NoticeEmail::Simple(message),
        push_tag: "monitor-criteria-not-judged",
        whatsapp: None,
        subject,
        sentence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor_destination::MonitorDestinationInfo;

    #[test]
    fn notice_escapes_monitor_name_criteria_and_link() -> Result<(), Box<dyn std::error::Error>> {
        let monitor = ToldMonitor {
            name: "API <prod>".to_string(),
            description: String::new(),
            monitor_type: "Website".to_string(),
            checks: MonitorDestinationInfo {
                monitor_destination: String::new(),
                request_type: String::new(),
                monitor_type: "Website".to_string(),
            },
            project_name: "Acme".to_string(),
            link: "https://example.com/monitors/1?a=1&b=\"x\"".to_string(),
            has_owners: false,
        };
        let built = notice(&monitor, &["Down <script>"]);
        let NoticeEmail::Simple(html) = built.email else {
            return Err("expected SimpleMessage".into());
        };
        assert!(html.contains("API &lt;prod&gt;"));
        assert!(html.contains("Down &lt;script&gt;"));
        assert!(
            html.contains("<a href=\"https://example.com/monitors/1?a=1&amp;b=&quot;x&quot;\">")
        );
        assert!(!html.contains("<script>"));
        Ok(())
    }
}
