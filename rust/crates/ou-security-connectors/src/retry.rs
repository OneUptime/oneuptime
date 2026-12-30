//! Asking again what a service turned away for now (`DataSource/HttpRetry.ts`): a throttle, or a
//! failure its own documentation calls passing. At most three times, within a minute of waiting
//! for one client, and not at all once the service looks down. An answer that never came is not
//! asked for again: the request may have been too much for the service.

use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse, TransportError};
use chrono::Utc;
use ou_http_kit::parse_retry_after;
use parking_lot::Mutex;
use std::time::Duration;

const MAX_ATTEMPTS: u32 = 3;
/// A longer wait than this is the next poll's.
const MAX_WAIT: Duration = Duration::from_secs(30);
const WAIT_BUDGET: Duration = Duration::from_secs(60);
const FIRST_BACKOFF: Duration = Duration::from_secs(2);
/// Requests in a row that failed every try before the service counts as down.
const OUTAGE_AFTER: u32 = 2;
const LONGEST_RETRY_AFTER: Duration = Duration::from_secs(60 * 60);

/// Why an answer may pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Passing {
    /// Turned away before anything was done, to ask again after the wait it names, if any.
    Throttled(Option<Duration>),
    /// Failed for now.
    Unavailable,
}

/// How long an answer's `Retry-After` asks to wait.
pub(crate) fn retry_after(response: &HttpResponse) -> Option<Duration> {
    let header = response.header("retry-after")?;
    parse_retry_after(header, Utc::now(), LONGEST_RETRY_AFTER)
        .map(|wait| wait.max(Duration::from_secs(1)))
}

#[derive(Debug, Default)]
struct Spent {
    waited: Duration,
    failed_in_a_row: u32,
}

/// What one client has waited, and how it fares: it lives as long as the client.
#[derive(Debug, Default)]
pub(crate) struct Retry {
    spent: Mutex<Spent>,
}

impl Retry {
    /// Sends `request`, again while `passing` says its answer may pass, and hands back the last
    /// answer with how many times it was asked. `asking` is told of each request.
    pub(crate) async fn send(
        &self,
        transport: &dyn ConnectorTransport,
        request: &HttpRequest,
        passing: fn(&HttpResponse) -> Option<Passing>,
        asking: impl Fn() + Send + Sync,
    ) -> Result<(HttpResponse, u32), TransportError> {
        let mut attempts = 1;
        loop {
            asking();
            let response = transport.send(request.clone()).await?;
            let why = passing(&response);
            let Some(wait) = why.and_then(|why| self.wait_after(why, &response, attempts)) else {
                let mut spent = self.spent.lock();
                match why {
                    None => spent.failed_in_a_row = 0,
                    Some(Passing::Unavailable) => spent.failed_in_a_row += 1,
                    Some(Passing::Throttled(_)) => {}
                }
                return Ok((response, attempts));
            };
            tracing::debug!(
                status = response.status,
                ?wait,
                attempts,
                "a connected product turned a request away for now; asking again"
            );
            tokio::time::sleep(wait).await;
            attempts += 1;
        }
    }

    /// How long to wait before asking again, taken from what may be waited; `None` when it is not
    /// asked again.
    fn wait_after(&self, why: Passing, response: &HttpResponse, attempts: u32) -> Option<Duration> {
        let mut spent = self.spent.lock();
        let is_down = why == Passing::Unavailable && spent.failed_in_a_row >= OUTAGE_AFTER;
        if attempts >= MAX_ATTEMPTS || is_down {
            return None;
        }
        let backoff = FIRST_BACKOFF * 2_u32.pow(attempts - 1);
        let named = match why {
            Passing::Throttled(named) => named.unwrap_or_default(),
            Passing::Unavailable => Duration::ZERO,
        };
        let wait = retry_after(response).unwrap_or_else(|| named.max(backoff));
        if wait > MAX_WAIT || spent.waited + wait > WAIT_BUDGET {
            return None;
        }
        spent.waited += wait;
        Some(wait)
    }
}

/// `said`, with how many times it was tried when that is more than once (`withAttempts`).
pub(crate) fn with_attempts(said: String, attempts: u32) -> String {
    if attempts > 1 {
        format!("{said} Tried {attempts} times.")
    } else {
        said
    }
}
