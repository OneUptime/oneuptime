//! Asking OneUptime what to do with a call, and telling it of the calls it did not hear of.
//!
//! A restart takes OneUptime away for half a minute or more. It is asked again for that long, while
//! the caller holds the line, and what it missed is reported once it answers ([`Reports`]).

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use http::StatusCode;
use tokio::sync::Notify;
use tokio::time::{sleep, timeout, timeout_at, Instant};

use crate::callbacks::{
    is_valid_callback_url, post_signed, read_bounded_response_text, MAX_WEBHOOK_RESPONSE_BYTES,
};
use crate::calls::CallInProgress;
use crate::inbound::{parse_action_array, InboundCallAction};

/// How long a call waits for OneUptime, and what its caller hears meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patience {
    /// For how long OneUptime is asked what to do with a call.
    pub asks_for: Duration,
    /// The pause before it is asked again.
    pub pause: Duration,
    /// After how long without an answer the caller is asked to hold the line.
    pub quiet_for: Duration,
    /// After how long they are asked to once more.
    pub says_again_after: Duration,
    /// The pause between two attempts to tell OneUptime of a call it did not hear of.
    pub reports_every: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            asks_for: Duration::from_secs(30),
            pause: Duration::from_secs(1),
            quiet_for: Duration::from_secs(3),
            says_again_after: Duration::from_secs(10),
            reports_every: Duration::from_secs(10),
        }
    }
}

/// How long one request waits for its answer: OneUptime itself gives up after ten seconds.
const ONE_REQUEST: Duration = Duration::from_secs(12);

/// Why OneUptime did not say what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoAnswer {
    pub(crate) why: String,
    /// It refused, and would say the same the next time.
    pub(crate) is_refusal: bool,
}

impl NoAnswer {
    fn for_now(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            is_refusal: false,
        }
    }
}

/// How OneUptime words that it does not know the number or the call.
pub const NOT_KNOWN: [&str; 2] = ["Policy not found", "Call log not found"];

/// What an answer that is no success means.
async fn no_success(answer: reqwest::Response) -> NoAnswer {
    let status = answer.status();
    let is_refusal = match status {
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => false,
        // A proxy answers 404 too, while the OneUptime behind it is away.
        StatusCode::NOT_FOUND => read_bounded_response_text(answer, 1024)
            .await
            .is_ok_and(|words| NOT_KNOWN.contains(&words.trim())),
        _ => status.is_client_error() || status.is_redirection(),
    };
    let hint = match status {
        StatusCode::FORBIDDEN => {
            ": GATEWAY_SECRET has to be the gateway secret of the configuration in OneUptime that the number was set up with"
        }
        StatusCode::NOT_FOUND if is_refusal => {
            ": no Incoming Call Policy has the number that was called"
        }
        StatusCode::NOT_FOUND => ": check INCOMING_CALL_WEBHOOK_URL",
        _ if status.is_redirection() => ": the gateway follows no redirects",
        _ => "",
    };
    NoAnswer {
        why: format!("it answered {status}{hint}"),
        is_refusal,
    }
}

/// A signed POST about a call, which OneUptime answers with the steps to take.
#[derive(Clone)]
pub(crate) struct Question {
    pub(crate) url: String,
    pub(crate) raw_body: String,
    pub(crate) secret: Option<String>,
}

impl Question {
    /// Asks once.
    pub(crate) async fn ask_once(&self) -> Result<Vec<InboundCallAction>, NoAnswer> {
        if !is_valid_callback_url(&self.url) {
            return Err(NoAnswer {
                why: "the address to ask is no http or https URL".to_string(),
                is_refusal: true,
            });
        }
        let answer = post_signed(&self.url, self.raw_body.clone(), self.secret.as_deref())
            .await
            .map_err(NoAnswer::for_now)?;
        if !answer.status().is_success() {
            return Err(no_success(answer).await);
        }
        let text = read_bounded_response_text(answer, MAX_WEBHOOK_RESPONSE_BYTES)
            .await
            .map_err(NoAnswer::for_now)?;
        parse_action_array(&text).ok_or_else(|| NoAnswer::for_now("its answer is no list of steps"))
    }

    /// Asks until OneUptime says what to do, for up to `patience.asks_for`. `unanswered` is told
    /// when it does not at once.
    pub(crate) async fn ask(
        &self,
        patience: &Patience,
        unanswered: &Notify,
    ) -> Result<Vec<InboundCallAction>, NoAnswer> {
        let until = Instant::now() + patience.asks_for;
        loop {
            let answered_by = until.min(Instant::now() + ONE_REQUEST);
            let no_answer = match timeout_at(answered_by, self.ask_once()).await {
                Ok(Ok(steps)) => return Ok(steps),
                Ok(Err(no_answer)) => no_answer,
                Err(_) => NoAnswer::for_now("it did not answer in time"),
            };
            let is_over = until.saturating_duration_since(Instant::now()) <= patience.pause;
            if no_answer.is_refusal || is_over {
                return Err(no_answer);
            }
            unanswered.notify_one();
            sleep(patience.pause).await;
        }
    }
}

/// How many calls are kept to be reported: more are in the gateway's log alone.
const MOST_REPORTS: usize = 1_000;
/// For how long OneUptime is told of a call it does not take.
const REPORTED_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// How long one attempt may take.
const REPORT_TIMEOUT: Duration = Duration::from_secs(30);

/// A call OneUptime did not hear of.
pub(crate) struct Report {
    pub(crate) call_id: String,
    pub(crate) question: Question,
    pub(crate) since: Instant,
    /// Holds a stop of the gateway until OneUptime has heard of it.
    pub(crate) _call: CallInProgress,
}

/// The calls OneUptime has yet to hear of.
#[derive(Default)]
pub(crate) struct Reports {
    waiting: Mutex<VecDeque<Report>>,
    added: Notify,
}

impl Reports {
    fn waiting(&self) -> MutexGuard<'_, VecDeque<Report>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn add(&self, report: Report) {
        let mut waiting = self.waiting();
        if waiting.len() >= MOST_REPORTS {
            tracing::error!(
                "Inbound call {}: OneUptime is not told of it, because {MOST_REPORTS} calls are already waiting to be reported",
                report.call_id
            );
            return;
        }
        waiting.push_back(report);
        drop(waiting);
        self.added.notify_one();
    }

    /// Those that are left, which are not reported any more.
    pub(crate) fn give_up(&self) -> Vec<Report> {
        self.waiting().drain(..).collect()
    }

    /// Tells OneUptime of them, one after the other, for as long as it runs.
    pub(crate) async fn deliver(&self, pause: Duration) {
        loop {
            let next = self.waiting().front().map(|report| report.question.clone());
            let Some(question) = next else {
                self.added.notified().await;
                continue;
            };
            let told = match timeout(REPORT_TIMEOUT, question.ask_once()).await {
                Ok(told) => told.map(drop),
                Err(_) => Err(NoAnswer::for_now("it did not answer in time")),
            };
            // It stayed the first one: new ones are added at the end.
            let Some(report) = self.waiting().pop_front() else {
                continue;
            };
            let call_id = &report.call_id;
            match told {
                Ok(()) => tracing::info!("Inbound call {call_id}: OneUptime has been told of it"),
                Err(refused) if refused.is_refusal => tracing::error!(
                    "Inbound call {call_id}: OneUptime does not take the report of it: {}",
                    refused.why
                ),
                Err(no_answer) if report.since.elapsed() >= REPORTED_FOR => tracing::error!(
                    "Inbound call {call_id}: OneUptime is not told of it any more: {}",
                    no_answer.why
                ),
                Err(_) => {
                    // The others are not held up by one OneUptime cannot take.
                    self.waiting().push_back(report);
                    sleep(pause).await;
                }
            }
        }
    }
}
