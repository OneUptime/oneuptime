//! The posts of a mail service's events that are refused, as the server's log says them: which
//! service, the HTTP status and why, for whoever sets its webhook up. A line is written at most
//! once a minute for each service, with how many posts it stands for.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::Response;
use ou_delivery_ledger::DeliveryProvider;
use parking_lot::Mutex;

use super::json_error;
use crate::email_events::service_name;

/// How long a line about a mail service stands for the posts refused after it.
const A_LINE_STANDS_FOR: Duration = Duration::from_secs(60);

/// The last line about each mail service, and how many posts were refused since.
#[derive(Debug, Default)]
struct Refusals(Mutex<HashMap<DeliveryProvider, (Instant, u64)>>);

impl Refusals {
    /// The line for a post refused `now`; none while the last one still stands.
    fn line(
        &self,
        service: DeliveryProvider,
        status: StatusCode,
        why: &str,
        now: Instant,
    ) -> Option<String> {
        let mut said = self.0.lock();
        let unsaid = match said.get_mut(&service) {
            Some((last, since)) if now.saturating_duration_since(*last) < A_LINE_STANDS_FOR => {
                *since += 1;
                return None;
            }
            Some((last, since)) => {
                *last = now;
                std::mem::take(since)
            }
            None => {
                said.insert(service, (now, 0));
                0
            }
        };
        let more = if unsaid == 0 {
            String::new()
        } else {
            format!(" Refused since the last line about it: {unsaid} more.")
        };
        Some(format!(
            "Refused a post of {}'s email events (HTTP {}): {}.{more}",
            service_name(service),
            status.as_u16(),
            why.trim_end_matches('.')
        ))
    }
}

/// Answers a post that is not taken, and says so in the log.
pub(super) fn refuse(service: DeliveryProvider, status: StatusCode, why: &str) -> Response {
    log(service, status, why);
    json_error(status, why)
}

/// Asks for a post once more, as `what` it takes to check it could not be read now. The log says
/// `why`, and the answer does not.
pub(super) fn ask_again(service: DeliveryProvider, what: &str, why: &str) -> Response {
    let status = StatusCode::SERVICE_UNAVAILABLE;
    log(service, status, &format!("{what} could not be read: {why}"));
    json_error(status, format!("{what} could not be read: send it again"))
}

fn log(service: DeliveryProvider, status: StatusCode, why: &str) {
    static REFUSALS: OnceLock<Refusals> = OnceLock::new();
    let refusals = REFUSALS.get_or_init(Refusals::default);
    if let Some(line) = refusals.line(service, status, why, Instant::now()) {
        tracing::warn!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_a_minute_stands_for_the_refused_posts_of_a_mail_service() {
        let refusals = Refusals::default();
        let start = Instant::now();
        let refused = |service, seconds| {
            let now = start + Duration::from_secs(seconds);
            refusals.line(service, StatusCode::UNAUTHORIZED, "Not signed.", now)
        };
        let (postmark, sendgrid) = (DeliveryProvider::Postmark, DeliveryProvider::SendGrid);
        assert_eq!(
            refused(postmark, 0).as_deref(),
            Some("Refused a post of Postmark's email events (HTTP 401): Not signed.")
        );
        assert_eq!(refused(postmark, 1), None);
        assert_eq!(refused(postmark, 59), None);
        // The lines about one service hold no other's back.
        assert_eq!(
            refused(sendgrid, 59).as_deref(),
            Some("Refused a post of SendGrid's email events (HTTP 401): Not signed.")
        );
        assert_eq!(
            refused(postmark, 60).as_deref(),
            Some("Refused a post of Postmark's email events (HTTP 401): Not signed. Refused since the last line about it: 2 more.")
        );
        assert_eq!(refused(postmark, 61), None);
        assert_eq!(
            refused(postmark, 200).as_deref(),
            Some("Refused a post of Postmark's email events (HTTP 401): Not signed. Refused since the last line about it: 1 more.")
        );
    }
}
