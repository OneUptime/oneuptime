//! How a request to a calling or SMS provider is tried again when the provider is busy, failing
//! or not reached (Node `Utils/ProviderHttpClient.ts`).

use std::time::Duration;

use chrono::Utc;
use http::{header, StatusCode};
use ou_http_kit::parse_retry_after;
use ou_runtime::job_places::WaitsOutside;
use reqwest::{RequestBuilder, Response};

pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const FIRST_WAIT: Duration = Duration::from_millis(500);
const MAX_TRIES: u32 = 1;
const MIN_ASKED_WAIT: Duration = Duration::from_millis(250);
const MAX_WAIT: Duration = Duration::from_secs(15);
/// The longest time added to a wait, so that requests that failed together are not sent
/// together again.
const MAX_JITTER: Duration = Duration::from_millis(250);

/// When a request is sent again.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tries {
    /// The wait before the second try, when the provider asks for none.
    pub(crate) first_wait: Duration,
    /// Whether a request that may have been taken is sent again: one that went out and got no
    /// answer. A person must not be called twice for it.
    pub(crate) repeats_unanswered: bool,
}

/// What a provider answered: the start of its body, and why the rest did not come.
pub(crate) struct ProviderAnswer {
    pub(crate) status: StatusCode,
    pub(crate) body: Vec<u8>,
    pub(crate) broken_off: Option<reqwest::Error>,
}

impl Tries {
    /// The answer to `request`, which is made and sent up to three times. At most `max_bytes` of
    /// the body are read. With `needs_whole_answer` a body that broke off is asked for again.
    pub(crate) async fn answer(
        self,
        request: impl Fn() -> RequestBuilder,
        max_bytes: usize,
        needs_whole_answer: bool,
    ) -> Result<ProviderAnswer, reqwest::Error> {
        let mut attempt = 1;
        loop {
            let last = attempt == MAX_TRIES;
            let backoff = self
                .first_wait
                .saturating_mul(2_u32.saturating_pow(attempt - 1))
                .min(MAX_WAIT);
            let wait = match request().send().outside().await {
                Ok(response) if !last && self.may_pass(response.status()) => asked_wait(&response)
                    .unwrap_or_else(|| {
                        (backoff + MAX_JITTER.mul_f64(rand::random::<f64>())).min(MAX_WAIT)
                    }),
                Ok(response) => {
                    let answer = read_answer(response, max_bytes).outside().await;
                    if last || !needs_whole_answer || answer.broken_off.is_none() {
                        return Ok(answer);
                    }
                    backoff
                }
                Err(error) if !last && self.may_reach(&error) => backoff,
                Err(error) => return Err(error),
            };
            tokio::time::sleep(wait).outside().await;
            attempt += 1;
        }
    }

    /// Whether the same request may be answered another time.
    fn may_pass(self, status: StatusCode) -> bool {
        // What stood between was given no answer in time: the provider may have taken it.
        if status == StatusCode::GATEWAY_TIMEOUT {
            return self.repeats_unanswered;
        }
        status == StatusCode::REQUEST_TIMEOUT
            || status == StatusCode::TOO_MANY_REQUESTS
            || status.is_server_error()
    }

    fn may_reach(self, error: &reqwest::Error) -> bool {
        !error.is_builder() && (error.is_connect() || self.repeats_unanswered)
    }
}

/// The wait the provider asks for before the next request.
fn asked_wait(response: &Response) -> Option<Duration> {
    let value = response.headers().get(header::RETRY_AFTER)?.to_str().ok()?;
    parse_retry_after(value, Utc::now(), MAX_WAIT).map(|wait| wait.max(MIN_ASKED_WAIT))
}

async fn read_answer(mut response: Response, max_bytes: usize) -> ProviderAnswer {
    let status = response.status();
    let mut body = Vec::new();
    let mut broken_off = None;
    while body.len() < max_bytes {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let kept = (max_bytes - body.len()).min(chunk.len());
                body.extend_from_slice(&chunk[..kept]);
            }
            Ok(None) => break,
            Err(error) => {
                broken_off = Some(error);
                break;
            }
        }
    }
    ProviderAnswer {
        status,
        body,
        broken_off,
    }
}
