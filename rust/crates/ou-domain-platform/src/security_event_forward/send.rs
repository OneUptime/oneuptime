//! Sending events to a SIEM in batches (`Destinations/BatchSender.ts`, `Types.ts`): as many as a
//! request may hold, tried again when the SIEM is busy, split when it refuses a batch for one of
//! its events - so one bad event never stops the rest - and stopped where the SIEM stopped taking
//! them, for the next run to go on from.

use crate::live_data_source::resolve_and_validate_url;
use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_log_redaction::redact_log_string;
use serde_json::Value;
use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::time::Duration;

/// How often one request is tried.
const SEND_ATTEMPTS: usize = 3;
/// How long to wait before it is tried again.
pub const RETRY_DELAYS: [Duration; SEND_ATTEMPTS - 1] =
    [Duration::from_secs(1), Duration::from_secs(4)];
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// `DATA_SOURCE_MAX_RESPONSE_SIZE_IN_BYTES`.
const MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
const MAX_ERROR_TEXT_LENGTH: usize = 300;

/// A request to a SIEM. Its headers and body hold the destination's credentials: it is never
/// written to a log.
#[derive(Clone, PartialEq, Eq)]
pub struct DestinationRequest {
    /// Where to.
    pub url: String,
    /// Its headers.
    pub headers: Vec<(&'static str, String)>,
    /// Its body, posted.
    pub body: String,
}

impl fmt::Debug for DestinationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DestinationRequest")
            .field("url", &self.url)
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// What a SIEM answered, whatever the status (`DestinationAnswer`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DestinationAnswer {
    /// The HTTP status.
    pub status: u16,
    /// The body.
    pub body: String,
}

impl DestinationAnswer {
    /// Whether the SIEM took the request.
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body as JSON.
    pub fn json(&self) -> Option<Value> {
        serde_json::from_str(&self.body).ok()
    }

    /// The body as an error names it, without secrets (`describeAnswerBody`).
    pub fn describe(&self) -> String {
        describe_text(&self.body)
    }
}

/// A SIEM's own words as an error names them: without secrets, at most three hundred characters.
pub fn describe_text(text: &str) -> String {
    let text = redact_log_string(text);
    let text = text.trim();
    if text.chars().count() > MAX_ERROR_TEXT_LENGTH {
        let cut: String = text.chars().take(MAX_ERROR_TEXT_LENGTH).collect();
        format!("{cut}…")
    } else {
        text.to_string()
    }
}

/// Posts one request, and answers whatever the SIEM does.
#[async_trait]
pub trait DestinationTransport: fmt::Debug + Send + Sync {
    /// The answer, or why there was none.
    async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String>;
}

/// Posts to the address the SSRF checks approved, through the outbound proxy when there is one,
/// following no redirect.
#[derive(Debug, Clone)]
pub struct LiveDestinationTransport {
    /// Which addresses may be asked.
    pub policy: SsrfPolicy,
}

#[async_trait]
impl DestinationTransport for LiveDestinationTransport {
    async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
        let (_, ips) = resolve_and_validate_url(&request.url, &self.policy)
            .await
            .map_err(|e| e.to_string())?;
        let mut headers = HeaderMap::new();
        for (name, value) in &request.headers {
            let value = HeaderValue::from_str(value).map_err(|_| {
                format!("the {name} header holds a character no header may, such as a line break")
            })?;
            headers.insert(HeaderName::from_static(name), value);
        }
        let response = send_pinned_request(
            &self.policy,
            &RetryConfig {
                max_attempts: 1,
                request_timeout: REQUEST_TIMEOUT,
                max_response_bytes: MAX_RESPONSE_BYTES,
                ..RetryConfig::default()
            },
            Method::POST,
            &request.url,
            ips,
            headers,
            Some(Bytes::from(request.body)),
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(DestinationAnswer {
            status: response.status.as_u16(),
            body: String::from_utf8_lossy(&response.body).into_owned(),
        })
    }
}

/// An event as a SIEM takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct OutgoingEvent {
    /// The event's row, which a SIEM that keeps ids stores it once by.
    pub id: String,
    /// The event.
    pub body: Value,
}

/// What a batch came to, beside the answer (`BatchOutcome`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BatchOutcome {
    /// What the SIEM answered.
    pub answer: DestinationAnswer,
    /// The events of it the SIEM refused for good.
    pub rejected: BTreeSet<usize>,
    /// Why the first of them.
    pub rejection_reason: String,
    /// The events of it the SIEM asks for again.
    pub retry: BTreeSet<usize>,
    /// How many it took before the one it refused the batch for, when it says.
    pub accepted_before_refusal: Option<usize>,
}

/// What a send did (`SecurityEventSendResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendResult {
    /// The events dealt with, from the first: taken, or refused for good.
    pub processed: usize,
    /// The events taken.
    pub sent: u64,
    /// The events refused for good.
    pub rejected: u64,
    /// Why the first of them.
    pub rejection_reason: String,
    /// Why the send stopped before the end; empty when it did not.
    pub failure: String,
}

impl SendResult {
    fn reject(&mut self, count: usize, reason: &str) {
        self.rejected += count as u64;
        self.processed += count;
        if self.rejection_reason.is_empty() {
            self.rejection_reason = reason.to_string();
        }
    }

    fn accept(&mut self, count: usize) {
        self.sent += count as u64;
        self.processed += count;
    }
}

/// How one SIEM takes a batch.
#[async_trait]
pub trait BatchPoster: Send + Sync {
    /// The most events of one request, and the most bytes.
    fn limits(&self) -> (usize, usize);
    /// Posts a batch; an error is why there was no answer.
    async fn post(&self, batch: &[OutgoingEvent]) -> Result<BatchOutcome, String>;
    /// Whether a refusal is for what the batch holds, so a part of it may be taken.
    fn is_splittable(&self, outcome: &BatchOutcome) -> bool;
    /// A refusal, in words.
    fn describe_failure(&self, answer: &DestinationAnswer) -> String;
    /// No answer, in words.
    fn describe_unreachable(&self, error: &str) -> String;
}

fn is_retryable(status: u16) -> bool {
    status == 408 || status == 429 || status >= 500
}

fn delay(delays: &[Duration], attempt: usize) -> Duration {
    delays
        .get(attempt)
        .or(delays.last())
        .copied()
        .unwrap_or_default()
}

/// Posts a batch, again while the SIEM is busy or cannot be reached (`postWithRetries`).
async fn post_with_retries(
    poster: &dyn BatchPoster,
    batch: &[OutgoingEvent],
    delays: &[Duration],
) -> Result<BatchOutcome, String> {
    let mut failure = String::new();
    for attempt in 0..SEND_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(delay(delays, attempt - 1)).await;
        }
        failure = match poster.post(batch).await {
            Ok(outcome) if is_retryable(outcome.answer.status) => {
                poster.describe_failure(&outcome.answer)
            }
            Ok(outcome) => return Ok(outcome),
            Err(error) => poster.describe_unreachable(&error),
        };
    }
    Err(failure)
}

/// Settles a batch the SIEM took, with those of its events it refused or asks for again
/// (`settleAccepted`).
async fn settle_accepted(
    poster: &dyn BatchPoster,
    batch: &[OutgoingEvent],
    outcome: BatchOutcome,
    delays: &[Duration],
    result: &mut SendResult,
) -> Result<(), String> {
    let mut rejected = outcome.rejected;
    let mut reason = outcome.rejection_reason;
    let mut waiting: BTreeSet<usize> = outcome.retry.difference(&rejected).copied().collect();
    for attempt in 0..SEND_ATTEMPTS - 1 {
        if waiting.is_empty() {
            break;
        }
        tokio::time::sleep(delay(delays, attempt)).await;
        let again: Vec<usize> = waiting.iter().copied().collect();
        let events: Vec<OutgoingEvent> = again
            .iter()
            .filter_map(|index| batch.get(*index).cloned())
            .collect();
        let second = post_with_retries(poster, &events, delays).await?;
        if !second.answer.is_ok() {
            return Err(poster.describe_failure(&second.answer));
        }
        let in_batch = |indexes: &BTreeSet<usize>| -> BTreeSet<usize> {
            indexes
                .iter()
                .filter_map(|index| again.get(*index).copied())
                .collect()
        };
        rejected.extend(in_batch(&second.rejected));
        if reason.is_empty() {
            reason = second.rejection_reason;
        }
        waiting = in_batch(&second.retry)
            .difference(&rejected)
            .copied()
            .collect();
    }
    let Some(first_waiting) = waiting.first().copied() else {
        result.accept(batch.len() - rejected.len());
        if !rejected.is_empty() {
            result.reject(rejected.len(), &reason);
        }
        return Ok(());
    };
    // The events before the first one still waiting are dealt with: the next run goes on from
    // it, and a SIEM that keeps ids takes those after it that it has already once.
    let refused_before = rejected.range(..first_waiting).count();
    result.accept(first_waiting - refused_before);
    if refused_before > 0 {
        result.reject(refused_before, &reason);
    }
    Err(poster.describe_failure(&DestinationAnswer {
        status: 429,
        ..outcome.answer
    }))
}

/// The events in requests of at most `max_items` and `max_bytes` (`toBatches`).
fn batches(events: &[OutgoingEvent], max_items: usize, max_bytes: usize) -> Vec<&[OutgoingEvent]> {
    let mut batches = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (index, event) in events.iter().enumerate() {
        // What the event takes, and the line or the action that goes with it.
        let size = event.body.to_string().len() + 120;
        if index > start && (index - start >= max_items || bytes + size > max_bytes) {
            batches.push(&events[start..index]);
            (start, bytes) = (index, 0);
        }
        bytes += size;
    }
    if start < events.len() {
        batches.push(&events[start..]);
    }
    batches
}

/// Sends `events` to a SIEM (`sendInBatches`), in order, until they are all dealt with or the SIEM
/// stops taking them. `delays` are the waits before a request is tried again.
pub async fn send_in_batches(
    poster: &dyn BatchPoster,
    events: &[OutgoingEvent],
    delays: &[Duration],
) -> SendResult {
    let mut result = SendResult::default();
    let (max_items, max_bytes) = poster.limits();
    let mut left: VecDeque<&[OutgoingEvent]> = batches(events, max_items, max_bytes).into();
    while let Some(batch) = left.pop_front() {
        let sent = async {
            let outcome = post_with_retries(poster, batch, delays).await?;
            if outcome.answer.is_ok() {
                settle_accepted(poster, batch, outcome, delays, &mut result).await?;
                return Ok(());
            }
            let reason = poster.describe_failure(&outcome.answer);
            if !poster.is_splittable(&outcome) {
                return Err(reason);
            }
            if let Some(accepted) = outcome
                .accepted_before_refusal
                .filter(|accepted| *accepted < batch.len())
            {
                result.accept(accepted);
                result.reject(1, &reason);
                left.push_front(&batch[accepted + 1..]);
            } else if batch.len() > 1 {
                let (first, second) = batch.split_at(batch.len().div_ceil(2));
                left.push_front(second);
                left.push_front(first);
            } else {
                result.reject(1, &reason);
            }
            Ok(())
        }
        .await;
        if let Err(failure) = sent {
            result.failure = failure;
            return result;
        }
        if left.front().is_some_and(|batch| batch.is_empty()) {
            left.pop_front();
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use serde_json::json;

    const NO_DELAYS: [Duration; 1] = [Duration::ZERO];

    /// Answers each batch by the ids in it.
    struct Siem<F> {
        answer: F,
        posted: Mutex<Vec<Vec<String>>>,
    }

    #[async_trait]
    impl<F> BatchPoster for Siem<F>
    where
        F: Fn(usize, &[String]) -> Result<BatchOutcome, String> + Send + Sync,
    {
        fn limits(&self) -> (usize, usize) {
            (4, 1024 * 1024)
        }
        async fn post(&self, batch: &[OutgoingEvent]) -> Result<BatchOutcome, String> {
            let ids: Vec<String> = batch.iter().map(|event| event.id.clone()).collect();
            let posted = {
                let mut posted = self.posted.lock();
                posted.push(ids.clone());
                posted.len()
            };
            (self.answer)(posted, &ids)
        }
        fn is_splittable(&self, outcome: &BatchOutcome) -> bool {
            outcome.answer.status == 400
        }
        fn describe_failure(&self, answer: &DestinationAnswer) -> String {
            format!("HTTP {}", answer.status)
        }
        fn describe_unreachable(&self, error: &str) -> String {
            format!("unreachable: {error}")
        }
    }

    fn siem<F>(answer: F) -> Siem<F>
    where
        F: Fn(usize, &[String]) -> Result<BatchOutcome, String> + Send + Sync,
    {
        Siem {
            answer,
            posted: Mutex::new(Vec::new()),
        }
    }

    fn status(status: u16) -> BatchOutcome {
        BatchOutcome {
            answer: DestinationAnswer {
                status,
                body: String::new(),
            },
            ..BatchOutcome::default()
        }
    }

    fn events(count: usize) -> Vec<OutgoingEvent> {
        (0..count)
            .map(|index| OutgoingEvent {
                id: index.to_string(),
                body: json!({ "index": index }),
            })
            .collect()
    }

    #[tokio::test]
    async fn one_event_a_siem_refuses_never_stops_the_rest() {
        let siem = siem(|_, ids| {
            Ok(status(if ids.contains(&"5".to_string()) {
                400
            } else {
                200
            }))
        });
        let result = send_in_batches(&siem, &events(8), &NO_DELAYS).await;
        assert_eq!(
            result,
            SendResult {
                processed: 8,
                sent: 7,
                rejected: 1,
                rejection_reason: "HTTP 400".to_string(),
                failure: String::new(),
            }
        );
        assert_eq!(
            *siem.posted.lock(),
            [
                vec!["0", "1", "2", "3"],
                vec!["4", "5", "6", "7"],
                vec!["4", "5"],
                vec!["4"],
                vec!["5"],
                vec!["6", "7"],
            ]
        );
    }

    #[tokio::test]
    async fn a_siem_that_says_which_event_it_refused_is_sent_the_rest_once() {
        let siem = siem(|posted, _| {
            Ok(match posted {
                1 => BatchOutcome {
                    accepted_before_refusal: Some(1),
                    ..status(400)
                },
                _ => status(200),
            })
        });
        let result = send_in_batches(&siem, &events(4), &NO_DELAYS).await;
        assert_eq!((result.processed, result.sent, result.rejected), (4, 3, 1));
        assert_eq!(
            *siem.posted.lock(),
            [vec!["0", "1", "2", "3"], vec!["2", "3"]]
        );
    }

    #[tokio::test]
    async fn a_busy_siem_is_tried_again_and_then_the_send_stops_where_it_stopped() {
        let busy_twice = siem(|posted, _| Ok(status(if posted < 3 { 503 } else { 200 })));
        let result = send_in_batches(&busy_twice, &events(2), &NO_DELAYS).await;
        assert_eq!((result.sent, result.failure.as_str()), (2, ""));

        let gone = siem(|posted, _| {
            if posted == 1 {
                Ok(status(200))
            } else {
                Err("connection refused".to_string())
            }
        });
        let result = send_in_batches(&gone, &events(8), &NO_DELAYS).await;
        assert_eq!((result.processed, result.sent), (4, 4));
        assert_eq!(result.failure, "unreachable: connection refused");
        assert_eq!(gone.posted.lock().len(), 4);

        // Refused for who is asking: no part of it would be taken.
        let refused = siem(|_, _| Ok(status(401)));
        let result = send_in_batches(&refused, &events(8), &NO_DELAYS).await;
        assert_eq!((result.processed, result.failure.as_str()), (0, "HTTP 401"));
        assert_eq!(refused.posted.lock().len(), 1);
    }

    #[tokio::test]
    async fn events_a_siem_asks_for_again_are_sent_again_alone() {
        let siem = siem(|posted, _| {
            Ok(match posted {
                1 => BatchOutcome {
                    rejected: [0].into(),
                    rejection_reason: "mapping".to_string(),
                    retry: [2, 3].into(),
                    ..status(200)
                },
                _ => status(200),
            })
        });
        let result = send_in_batches(&siem, &events(4), &NO_DELAYS).await;
        assert_eq!((result.processed, result.sent, result.rejected), (4, 3, 1));
        assert_eq!(result.rejection_reason, "mapping");
        assert_eq!(
            *siem.posted.lock(),
            [vec!["0", "1", "2", "3"], vec!["2", "3"]]
        );
    }

    #[tokio::test]
    async fn a_send_whose_events_keep_waiting_stops_at_the_first_of_them() {
        let siem = siem(|_, ids| {
            Ok(BatchOutcome {
                retry: ids.iter().position(|id| id == "2").into_iter().collect(),
                ..status(200)
            })
        });
        let result = send_in_batches(&siem, &events(4), &NO_DELAYS).await;
        assert_eq!((result.processed, result.sent), (2, 2));
        assert_eq!(result.failure, "HTTP 429");
    }

    #[test]
    fn a_request_holds_no_more_than_the_siem_takes() {
        let large = OutgoingEvent {
            id: "large".to_string(),
            body: json!("x".repeat(600)),
        };
        let all = vec![large.clone(), large.clone(), large];
        assert_eq!(
            batches(&all, 10, 1000)
                .iter()
                .map(|b| b.len())
                .collect::<Vec<_>>(),
            [1, 1, 1]
        );
        assert_eq!(
            batches(&all, 2, 10_000)
                .iter()
                .map(|b| b.len())
                .collect::<Vec<_>>(),
            [2, 1]
        );
        assert!(batches(&[], 2, 1000).is_empty());
    }

    #[test]
    fn a_request_is_never_written_with_its_credentials() {
        let request = DestinationRequest {
            url: "https://splunk.example.com:8088/services/collector/event".to_string(),
            headers: vec![("authorization", "Splunk 0000-secret".to_string())],
            body: "client_secret=hush".to_string(),
        };
        let written = format!("{request:?}");
        assert!(
            !written.contains("secret") && !written.contains("hush"),
            "{written}"
        );
    }
}
