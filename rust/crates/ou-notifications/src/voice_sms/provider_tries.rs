//! How a request to a provider of calls, SMS, pushes or messages is tried again when the provider
//! is busy, failing or not reached.

use std::time::{Duration, Instant};

use chrono::Utc;
use http::{header, StatusCode};
use ou_http_kit::parse_retry_after;
use ou_runtime::job_places::WaitsOutside;
use reqwest::{RequestBuilder, Response};

use crate::chat_tries::may_be_taken_later;

pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const FIRST_WAIT: Duration = Duration::from_millis(500);
const MAX_TRIES: u32 = 3;
const MIN_ASKED_WAIT: Duration = Duration::from_millis(250);
const MAX_WAIT: Duration = Duration::from_secs(15);
/// The longest time added to a wait, so that requests that failed together are not sent
/// together again.
const MAX_JITTER: Duration = Duration::from_millis(250);

/// When a request is sent again, twice at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tries {
    /// The wait before the second try, when the provider asks for none. The one before the third is
    /// twice as long.
    pub first_wait: Duration,
    /// How long after the first try another one may begin.
    pub begins_within: Duration,
    /// Whether a request that may have been taken is sent again: one that went out and got no
    /// answer. A person must not be called twice for it.
    pub repeats_unanswered: bool,
}

/// What a provider answered: the start of its body, and why the rest did not come.
pub(crate) struct ProviderAnswer {
    pub(crate) status: StatusCode,
    pub(crate) body: Vec<u8>,
    pub(crate) broken_off: Option<reqwest::Error>,
    /// How often it was asked.
    pub(crate) tries: u32,
}

/// A request that got no answer, the last time it was sent.
#[derive(Debug)]
pub(crate) struct NoAnswer {
    pub(crate) error: reqwest::Error,
    /// How often it was sent.
    pub(crate) tries: u32,
}

impl From<reqwest::Error> for NoAnswer {
    fn from(error: reqwest::Error) -> Self {
        Self { error, tries: 1 }
    }
}

impl Tries {
    /// Of a push: twice on the phone is better than not at all.
    pub(crate) const OF_A_PUSH: Self = Self {
        first_wait: Duration::from_secs(1),
        begins_within: Duration::from_secs(30),
        repeats_unanswered: true,
    };
    /// Of a message, or a call, that is not to come twice.
    pub(crate) const OF_A_MESSAGE: Self = Self {
        repeats_unanswered: false,
        ..Self::OF_A_PUSH
    };
    /// Of a question that is asked another time anyway.
    pub(crate) const ONE: Self = Self {
        begins_within: Duration::ZERO,
        ..Self::OF_A_MESSAGE
    };

    /// The answer to `request`, which is made and sent up to three times. At most `max_bytes` of
    /// the body are read. With `needs_whole_answer` a body that broke off is asked for again.
    pub(crate) async fn answer(
        self,
        request: impl Fn() -> RequestBuilder,
        max_bytes: usize,
        needs_whole_answer: bool,
    ) -> Result<ProviderAnswer, NoAnswer> {
        self.answer_unless_busy(|_| false, request, max_bytes, needs_whole_answer)
            .await
    }

    /// The same from a provider that may say in the body, whatever the status, that it takes
    /// nothing now: `is_busy` reads it there.
    pub(crate) async fn answer_unless_busy(
        self,
        is_busy: impl Fn(&[u8]) -> bool,
        request: impl Fn() -> RequestBuilder,
        max_bytes: usize,
        needs_whole_answer: bool,
    ) -> Result<ProviderAnswer, NoAnswer> {
        let began = Instant::now();
        let mut tries = 1;
        loop {
            let sent = request().send().outside().await;
            let wait = match self.wait_after(&sent, tries, began) {
                Some(wait) => {
                    drop(sent);
                    wait
                }
                None => {
                    let response = sent.map_err(|error| NoAnswer { error, tries })?;
                    let asked = asked_wait(&response);
                    let answer = read_answer(response, max_bytes, tries).outside().await;
                    let is_asked_again = is_busy(&answer.body)
                        || (needs_whole_answer && answer.broken_off.is_some());
                    match self.next_wait(asked, tries, began) {
                        Some(wait) if is_asked_again => wait,
                        _ => return Ok(answer),
                    }
                }
            };
            tokio::time::sleep(wait).outside().await;
            tries += 1;
        }
    }

    /// How long is waited before a request is sent again that was `sent` for the `tries`-th time,
    /// the first at `began`. `None` when it is not.
    pub(crate) fn wait_after(
        self,
        sent: &Result<Response, reqwest::Error>,
        tries: u32,
        began: Instant,
    ) -> Option<Duration> {
        let (may_be_taken, asked) = match sent {
            Ok(response) => (self.may_pass(response.status()), asked_wait(response)),
            Err(error) => (self.may_reach(error), None),
        };
        self.next_wait(asked, tries, began).filter(|_| may_be_taken)
    }

    /// The wait before the next try, if there is time for one: as long as the provider `asked` for,
    /// else longer each time.
    fn next_wait(self, asked: Option<Duration>, tries: u32, began: Instant) -> Option<Duration> {
        let wait = asked.unwrap_or_else(|| {
            let backoff = self.first_wait.saturating_mul(tries).min(MAX_WAIT);
            (backoff + MAX_JITTER.mul_f64(rand::random::<f64>())).min(MAX_WAIT)
        });
        (tries < MAX_TRIES && began.elapsed() + wait <= self.begins_within).then_some(wait)
    }

    /// Whether the same request may be answered another time.
    fn may_pass(self, status: StatusCode) -> bool {
        // What stood between was given no answer in time: the provider may have taken it.
        may_be_taken_later(status)
            && (self.repeats_unanswered || status != StatusCode::GATEWAY_TIMEOUT)
    }

    fn may_reach(self, error: &reqwest::Error) -> bool {
        !error.is_builder() && (error.is_connect() || self.repeats_unanswered)
    }
}

/// `words` about the last of so many `tries`, which say how many there were.
pub(crate) fn tried(words: &str, tries: u32) -> String {
    match words.strip_suffix('.') {
        _ if tries < 2 => words.to_owned(),
        Some(words) => format!("{words} (tried {tries} times)."),
        None => format!("{words} (tried {tries} times)"),
    }
}

/// The wait the provider asks for before the next request.
fn asked_wait(response: &Response) -> Option<Duration> {
    let value = response.headers().get(header::RETRY_AFTER)?.to_str().ok()?;
    parse_retry_after(value, Utc::now(), MAX_WAIT).map(|wait| wait.max(MIN_ASKED_WAIT))
}

async fn read_answer(mut response: Response, max_bytes: usize, tries: u32) -> ProviderAnswer {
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
        tries,
    }
}
