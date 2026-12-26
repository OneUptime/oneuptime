//! Closing Google SecOps' alerts when their OneUptime case closes (`GoogleSecOpsAlertCloser.ts`).
//!
//! They are closed through the Chronicle API's `legacyUpdateAlert`: status
//! CLOSED, the reason and verdict the case's verdict reads as, and a comment with the closing note
//! and a link back to the case. Each answer is read for what to do next:
//!
//! - 200: closed;
//! - 404: Google SecOps has no such alert - a rule detection that never raised one - so there is
//!   nothing to close;
//! - 400: refused for that one alert. Once, before giving up on it, the alert is sent again
//!   without a verdict, the one value whose spelling a Google update could change;
//! - 403: the key cannot update alerts: nothing more can be closed, and the case says what role
//!   to grant;
//! - 429, 5xx, no answer: tried twice more after a pause, then the closing stops and is tried
//!   again later (retryable).

use super::client::{AlertUpdate, SecOpsClient};
use super::Settings;
use crate::alert_closing::{
    source_alert_closing_comment, Pause, SourceAlertCloseResult, SourceAlertClosing,
};
use crate::transport::ConnectorTransport;
use crate::{ConnectorError, ConnectorSettings};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// How often one alert's update is tried (`GOOGLE_SECOPS_CLOSE_ATTEMPTS`).
pub const GOOGLE_SECOPS_CLOSE_ATTEMPTS: usize = 3;
/// The pauses between them (`GOOGLE_SECOPS_CLOSE_RETRY_DELAYS_IN_MS`).
pub const GOOGLE_SECOPS_CLOSE_RETRY_DELAYS: [Duration; 2] =
    [Duration::from_secs(1), Duration::from_secs(4)];
/// How long one closing goes on; the alerts that are left are for the next one. With the tries of
/// one more alert that gets no answer it ends within the five minutes its job may take, so that
/// what it closed is known.
pub const GOOGLE_SECOPS_CLOSES_FOR: Duration = Duration::from_secs(90);
/// How long one request to Chronicle may take (`REQUEST_TIMEOUT_IN_SECONDS`).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The feedback a closed case gives its Google SecOps alerts (`googleSecOpsClosingFeedback`).
/// Reasons are Google's Reason enum; verdicts its alert feedback's TRUE_POSITIVE and
/// FALSE_POSITIVE. A benign positive is a real detection of harmless activity: not malicious,
/// with no verdict either way.
pub fn google_secops_closing_feedback(closing: &SourceAlertClosing, with_verdict: bool) -> Value {
    let mut feedback = Map::new();
    feedback.insert("status".into(), json!("CLOSED"));
    feedback.insert(
        "comment".into(),
        json!(source_alert_closing_comment(closing)),
    );
    let (reason, verdict) = match closing.verdict.as_str() {
        "True Positive" => (Some("REASON_MALICIOUS"), Some("TRUE_POSITIVE")),
        "False Positive" => (Some("REASON_NOT_MALICIOUS"), Some("FALSE_POSITIVE")),
        "Benign Positive" => (Some("REASON_NOT_MALICIOUS"), None),
        _ => (None, None),
    };
    if let Some(reason) = reason {
        feedback.insert("reason".into(), json!(reason));
    }
    if let Some(verdict) = verdict.filter(|_| with_verdict) {
        feedback.insert("verdict".into(), json!(verdict));
    }
    Value::Object(feedback)
}

/// What a person must fix when Google SecOps refuses to close every alert
/// (`describeGoogleSecOpsCloseFailure`).
pub fn describe_google_secops_close_failure(status: u16, error_text: &str) -> String {
    let detail = if error_text.is_empty() {
        String::new()
    } else {
        format!(" {error_text}")
    };
    match status {
        401 => format!("Google SecOps refused the service account's token (HTTP 401). The key may be revoked, or this server's clock may be wrong.{detail}"),
        403 => format!("The service account cannot update alerts in this Google SecOps instance (HTTP 403). Grant it chronicle.legacies.legacyUpdateAlert, for example with the Chronicle API Editor role.{detail}"),
        429 => format!("Google SecOps is rate limiting this service account (HTTP 429).{detail}"),
        _ => format!("Google SecOps did not close the alert (HTTP {status}).{detail}"),
    }
}

fn is_retryable_status(status: u16) -> bool {
    status == 429 || status == 408 || status >= 500
}

/// Closes the alerts `alert_ids` in the instance `settings` name, signed in with their key
/// (`createClient`, `closeAlerts`).
///
/// # Errors
///
/// When the settings are not an instance and a key Google can be signed in with.
pub(crate) async fn close(
    settings: &ConnectorSettings,
    alert_ids: &[String],
    closing: &SourceAlertClosing,
    transport: &Arc<dyn ConnectorTransport>,
    pause: &dyn Pause,
) -> Result<SourceAlertCloseResult, ConnectorError> {
    let client = Settings::read(settings)?.client(transport, REQUEST_TIMEOUT)?;
    Ok(close_google_secops_alerts(&client, alert_ids, closing, pause).await)
}

/// Closes Google SecOps alerts through `client` (`GoogleSecOpsAlertCloser.closeAlerts`): each once,
/// trimmed, in their order, for as long as [`GOOGLE_SECOPS_CLOSES_FOR`].
async fn close_google_secops_alerts(
    client: &SecOpsClient,
    alert_ids: &[String],
    closing: &SourceAlertClosing,
    pause: &dyn Pause,
) -> SourceAlertCloseResult {
    let mut result = SourceAlertCloseResult::default();
    let mut ids: Vec<&str> = Vec::new();
    for id in alert_ids.iter().map(|id| id.trim()) {
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return result;
    }
    let feedback = google_secops_closing_feedback(closing, true);
    let has_verdict = feedback.get("verdict").is_some();
    let started = Instant::now();
    for (index, id) in ids.iter().enumerate() {
        if index > 0 && started.elapsed() >= GOOGLE_SECOPS_CLOSES_FOR {
            result.not_tried = ids.len() - index;
            return result;
        }
        let mut answer = update_with_retries(client, id, &feedback, pause).await;
        // Once without the verdict: the one value Google could spell differently.
        if has_verdict
            && answer
                .as_ref()
                .is_some_and(|said| said.status == 400 && !said.ok)
        {
            let without = google_secops_closing_feedback(closing, false);
            answer = update_with_retries(client, id, &without, pause).await;
        }
        let Some(answer) = answer else {
            result.not_tried = ids.len() - index;
            result.failure = "Could not reach Google SecOps.".to_string();
            result.retryable = true;
            return result;
        };
        if answer.ok {
            result.closed += 1;
            continue;
        }
        match answer.status {
            404 => result.not_found += 1,
            400 => result.refused += 1,
            status => {
                result.not_tried = ids.len() - index;
                result.failure = describe_google_secops_close_failure(status, &answer.error_text);
                result.retryable = is_retryable_status(status);
                return result;
            }
        }
    }
    result
}

/// One alert's update, tried again after a pause when the answer says to; `None` when nothing
/// answered (a timeout, a refused connection, a bad token exchange).
async fn update_with_retries(
    client: &SecOpsClient,
    alert_id: &str,
    feedback: &Value,
    pause: &dyn Pause,
) -> Option<AlertUpdate> {
    let mut last: Option<AlertUpdate> = None;
    for attempt in 1..=GOOGLE_SECOPS_CLOSE_ATTEMPTS {
        match client.update_alert_feedback(alert_id, feedback).await {
            Ok(answer) if answer.ok || !is_retryable_status(answer.status) => {
                return Some(answer);
            }
            Ok(answer) => last = Some(answer),
            Err(_) => last = None,
        }
        if attempt < GOOGLE_SECOPS_CLOSE_ATTEMPTS {
            let delay = GOOGLE_SECOPS_CLOSE_RETRY_DELAYS
                .get(attempt - 1)
                .or(GOOGLE_SECOPS_CLOSE_RETRY_DELAYS.last())
                .copied()
                .unwrap_or_default();
            pause.pause(delay).await;
        }
    }
    last
}
