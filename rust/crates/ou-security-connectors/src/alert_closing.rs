//! Closing the loop with the products a case's alerts came from (`SecurityAlertCloser.ts`,
//! `GoogleSecOpsAlertCloser.ts`, `SecurityAlertCloserRegistry.ts`).
//!
//! When a security case is closed in OneUptime, the alerts that opened it are closed in their own
//! product too, with the case's verdict and closing note, so a team working in both does the work
//! once. A product OneUptime can close alerts in has a closer here and the "Close alerts when
//! their case closes" option in its catalog entry; a connection closes alerts only with the option
//! on. Google SecOps is the one product today.

use crate::transport::ConnectorTransport;
use crate::{ConnectorError, ConnectorSettings, Provider};
use async_trait::async_trait;
use ou_security::log_parsers::js::{js_len, js_prefix};
use std::sync::Arc;
use std::time::Duration;

/// How many alerts of a case one job closes in a product, so that one case does not flood it
/// (`SOURCE_ALERTS_PER_CLOSE_LIMIT`). The next job goes on with the rest.
pub const SOURCE_ALERTS_PER_CLOSE_LIMIT: usize = 200;
/// The comment a product's alert is closed with, at most this long, in JavaScript's characters
/// (`SOURCE_ALERT_COMMENT_MAX_LENGTH`).
pub const SOURCE_ALERT_COMMENT_MAX_LENGTH: usize = 1000;

/// What the case says about its alerts as it closes (`SourceAlertClosing`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceAlertClosing {
    /// The case's verdict: "True Positive", "Benign Positive", "False Positive" or
    /// "Undetermined".
    pub verdict: String,
    /// Its closing note.
    pub closing_note: String,
    /// "CASE-42".
    pub case_label: String,
    /// Where it is in the Dashboard.
    pub case_url: String,
}

/// What a closing came to (`SourceAlertCloseResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceAlertCloseResult {
    /// Alerts the product closed.
    pub closed: usize,
    /// Alerts the product does not have, or that are not alerts there.
    pub not_found: usize,
    /// Alerts the product refused to close, one by one.
    pub refused: usize,
    /// Alerts not tried, because the closing stopped first.
    pub not_tried: usize,
    /// Why the closing stopped before the last alert; empty when it did not.
    pub failure: String,
    /// Whether trying again later can close the rest: rate limited, unreachable, a 5xx.
    pub retryable: bool,
}

impl SourceAlertCloseResult {
    /// How many alerts, from the first on, the product answered for before the closing stopped.
    pub fn dealt_with(&self) -> usize {
        self.closed + self.not_found + self.refused
    }
}

/// Waits between tries; a test's waits nothing and notes what it was asked.
#[async_trait]
pub trait Pause: Send + Sync {
    /// Waits `delay`.
    async fn pause(&self, delay: Duration);
}

/// The clock's own wait.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sleep;

#[async_trait]
impl Pause for Sleep {
    async fn pause(&self, delay: Duration) {
        tokio::time::sleep(delay).await;
    }
}

/// Whether OneUptime can close alerts in `provider`'s product (`SecurityAlertCloserRegistry.getCloser`).
pub fn closes_alerts_in(provider: Provider) -> bool {
    provider == Provider::GoogleSecOps
}

/// What the closed alert is told, the same for every product: where it was closed, the verdict,
/// the closing note and the link back to the case (`sourceAlertClosingComment`).
pub fn source_alert_closing_comment(closing: &SourceAlertClosing) -> String {
    let note = closing.closing_note.trim();
    let label = if closing.case_label.is_empty() {
        "its security case"
    } else {
        closing.case_label.as_str()
    };
    let head = format!("Closed in OneUptime with {label} as {}.", closing.verdict);
    let tail = if closing.case_url.is_empty() {
        String::new()
    } else {
        format!(" {}", closing.case_url)
    };
    let room = i64::try_from(SOURCE_ALERT_COMMENT_MAX_LENGTH).unwrap_or(i64::MAX)
        - i64::try_from(js_len(&head) + js_len(&tail)).unwrap_or(i64::MAX)
        - 1;
    let body = match usize::try_from(room) {
        Ok(room) if !note.is_empty() && room > 1 => {
            if js_len(note) > room {
                format!(" {}…", js_prefix(note, room - 1))
            } else {
                format!(" {note}")
            }
        }
        _ => String::new(),
    };
    format!("{head}{body}{tail}")
}

/// Closes the alerts `alert_ids` - the product's own ids, as their events carry them - in the
/// product of `settings`, with what the case says as it closes (`SecurityAlertCloser.closeAlerts`).
/// `None` for a product OneUptime cannot close alerts in.
///
/// # Errors
///
/// When the settings cannot make a client of the product.
pub async fn close_alerts(
    settings: &ConnectorSettings,
    alert_ids: &[String],
    closing: &SourceAlertClosing,
    transport: Arc<dyn ConnectorTransport>,
    pause: &dyn Pause,
) -> Result<Option<SourceAlertCloseResult>, ConnectorError> {
    if !closes_alerts_in(settings.provider) {
        return Ok(None);
    }
    let closed =
        crate::google_secops::closer::close(settings, alert_ids, closing, &transport, pause)
            .await?;
    Ok(Some(closed))
}
