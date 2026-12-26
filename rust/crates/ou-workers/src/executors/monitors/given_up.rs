//! `Monitor:SayWhatWasNotOpened`: the owners of a monitor are told that an incident or an alert
//! could not be opened, or that what was sent to the monitor could not be judged, however often
//! OneUptime tried (#17754): nobody was paged for it.

use super::owner_notices::{tell_owners, Notice, ToldMonitor};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::support::{failed, ExecutorDeps};
use crate::queues::QueueName;
use ou_config::escape::escape_html;
use ou_crypto::sha256_hex;
use ou_jobs::EnqueueJob;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::time::Duration;
use uuid::Uuid;

/// The job's name.
pub const NOT_OPENED_JOB_NAME: &str = "Monitor:SayWhatWasNotOpened";

/// For how long nobody is told again of the same one: a monitor that is checked every minute
/// finds every minute that it is to be opened.
const TOLD_AGAIN_AFTER: Duration = Duration::from_secs(60 * 60);

/// Where what was told is remembered.
const TOLD_NAMESPACE: &str = "monitor-not-opened-told";

/// What was not opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NotOpened {
    /// An incident, by its title.
    Incident(String),
    /// An alert, by its title.
    Alert(String),
    /// Whatever something that was sent to the monitor would have opened: it was not judged.
    Unknown,
}

/// The job for something that `monitor_id` could not open. `source` says what opens it - which
/// criteria, from which template, for which series: the owners are told once an hour for each.
pub fn not_opened_job(monitor_id: Uuid, what: &NotOpened, source: &str) -> EnqueueJob {
    let data = json!({ "monitorId": monitor_id, "what": what, "source": source });
    EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({ "jobName": NOT_OPENED_JOB_NAME, "data": data }),
    )
}

/// The job for something that was sent to `monitor_id` and could not be judged.
pub fn not_judged_job(monitor_id: Uuid) -> EnqueueJob {
    not_opened_job(monitor_id, &NotOpened::Unknown, "what was sent")
}

/// Runs the job: how many monitors it told the owners of.
pub(super) async fn say_what_was_not_opened(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let text = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or_default();
    let monitor_id = Uuid::parse_str(text("monitorId")).map_err(failed)?;
    let what = data.get("what").cloned().unwrap_or_default();
    let what: NotOpened = serde_json::from_value(what).map_err(failed)?;

    let source = sha256_hex(text("source").as_bytes());
    let told = format!("{TOLD_NAMESPACE}:{monitor_id}:{source}");
    // Told twice is better than not at all, so without the cache they are told each time.
    if matches!(deps.cache.get(&told).await, Ok(Some(_))) {
        return Ok(0);
    }
    tell_owners(deps, NOT_OPENED_JOB_NAME, monitor_id, |monitor| {
        notice(monitor, &what)
    })
    .await?;
    let remembered = deps.cache.set(&told, "1".to_string(), TOLD_AGAIN_AFTER);
    if let Err(error) = remembered.await {
        tracing::debug!(%monitor_id, %error, "{NOT_OPENED_JOB_NAME}: could not remember what was told");
    }
    Ok(1)
}

fn notice(monitor: &ToldMonitor, what: &NotOpened) -> Notice {
    let ToldMonitor { name, link, .. } = monitor;
    let not_opened = |noun: &str, title: &str| {
        format!("The {noun} \"{title}\" of the monitor {name} could not be opened, so nobody was paged for it.")
    };
    let (subject, sentence) = match what {
        NotOpened::Incident(title) => (
            format!("[Incident Not Opened] {title}"),
            not_opened("incident", title),
        ),
        NotOpened::Alert(title) => (
            format!("[Alert Not Opened] {title}"),
            not_opened("alert", title),
        ),
        NotOpened::Unknown => (
            format!("[Not Evaluated] {name}"),
            format!("Something that was sent to the monitor {name} could not be evaluated, so it opened no incident or alert and nobody was paged for it."),
        ),
    };
    let link = format!("{link}/logs");
    let message = format!(
        "{} <br/> <br/> OneUptime tried several times. The logs of the monitor say what went \
         wrong. <br/> <br/> <a href=\"{link}\">{link}</a>",
        escape_html(&sentence)
    );
    Notice {
        email_template: "SimpleMessage.hbs",
        email_vars: Map::from_iter([
            ("subject".to_string(), json!(subject)),
            ("message".to_string(), json!(message)),
        ]),
        push_tag: "monitor-not-opened",
        whatsapp: None,
        subject,
        sentence,
    }
}
