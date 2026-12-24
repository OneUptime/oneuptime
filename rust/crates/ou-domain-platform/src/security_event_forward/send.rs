//! Sending events to a SIEM in batches (`Destinations/BatchSender.ts`, `Types.ts`): as many as a
//! request may hold, tried again when the SIEM is busy, split when it refuses a batch for one of
//! its events - so one bad event never stops the rest - and stopped where the SIEM stopped taking
//! them, for the next run to go on from. Each event it refused is named with its reason.

use crate::live_data_source::resolve_and_validate_url;
use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_log_redaction::redact_log_string;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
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
    /// The events of it the SIEM refused, each with why.
    pub refused: BTreeMap<usize, String>,
    /// The first event of it refused for the key, its rights or the place it is sent to, and why:
    /// no event after it would be taken either.
    pub shut_at: Option<(usize, String)>,
    /// The events of it the SIEM asks for again.
    pub retry: BTreeSet<usize>,
    /// How many it took before the one it refused the batch for, when it says.
    pub accepted_before_refusal: Option<usize>,
}

/// An event a SIEM refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// Its place among the events sent.
    pub index: usize,
    /// Why, in the SIEM's words.
    pub reason: String,
}

/// What a send did (`SecurityEventSendResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendResult {
    /// The events the SIEM answered for, from the first: taken, or refused one by one.
    pub processed: usize,
    /// The events taken.
    pub sent: u64,
    /// The events refused, in their order.
    pub refused: Vec<Refusal>,
    /// Why the send stopped before the end; empty when it did not.
    pub failure: String,
}

impl SendResult {
    /// The next `count` events are answered for: taken, but for those `refused` names by their
    /// place among them.
    fn answered(&mut self, count: usize, refused: BTreeMap<usize, String>) {
        let first = self.processed;
        self.sent += count.saturating_sub(refused.len()) as u64;
        self.processed += count;
        self.refused
            .extend(refused.into_iter().map(|(index, reason)| Refusal {
                index: first + index,
                reason,
            }));
    }

    /// The next event is refused.
    fn refused_one(&mut self, reason: String) {
        self.answered(1, BTreeMap::from([(0, reason)]));
    }

    /// How many events there are up to the last one taken; none when none was.
    pub fn taken_through(&self) -> usize {
        self.refused
            .iter()
            .rev()
            .fold(self.processed, |through, refusal| {
                if refusal.index + 1 == through {
                    refusal.index
                } else {
                    through
                }
            })
    }

    /// How many events were refused one after the other, up to where the send got to.
    fn refused_in_a_row(&self) -> usize {
        self.processed - self.taken_through()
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
    /// A plainer form of an event refused alone, by its place among those sent: tried before the
    /// event counts as refused.
    fn plainer(&self, _index: usize) -> Option<OutgoingEvent> {
        None
    }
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
/// (`settleAccepted`). An error is why the send stops: at the first event that is asked for again
/// and again, or that no event after would do better than.
async fn settle_accepted(
    poster: &dyn BatchPoster,
    batch: &[OutgoingEvent],
    outcome: BatchOutcome,
    delays: &[Duration],
    result: &mut SendResult,
) -> Result<(), String> {
    let mut refused = outcome.refused;
    let mut waiting = outcome.retry;
    let mut stop = outcome.shut_at;
    for attempt in 0..SEND_ATTEMPTS - 1 {
        if let Some((at, _)) = &stop {
            waiting.retain(|index| index < at);
        }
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
        let in_batch = |index: usize| again.get(index).copied();
        refused.extend(
            second
                .refused
                .into_iter()
                .filter_map(|(index, reason)| Some((in_batch(index)?, reason))),
        );
        if let Some((at, reason)) = second.shut_at {
            stop = in_batch(at).map(|at| (at, reason)).or(stop);
        }
        waiting = second.retry.into_iter().filter_map(in_batch).collect();
    }
    let first_waiting = waiting
        .first()
        .copied()
        .filter(|at| stop.as_ref().is_none_or(|(stop, _)| at < stop));
    if let Some(at) = first_waiting {
        let busy = DestinationAnswer {
            status: 429,
            ..outcome.answer
        };
        stop = Some((at, poster.describe_failure(&busy)));
    }
    // The next run goes on from there, and a SIEM that keeps ids takes those after it that it has
    // already once.
    let answered_for = stop.as_ref().map_or(batch.len(), |(at, _)| *at);
    refused.retain(|index, _| *index < answered_for);
    result.answered(answered_for, refused);
    stop.map_or(Ok(()), |(_, reason)| Err(reason))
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

/// Sends one batch, and puts the parts of it that are still to be sent back at the front of
/// `left`. An error is why the send stops.
async fn send_batch<'a>(
    poster: &dyn BatchPoster,
    batch: &'a [OutgoingEvent],
    delays: &[Duration],
    left: &mut VecDeque<&'a [OutgoingEvent]>,
    result: &mut SendResult,
) -> Result<(), String> {
    let mut outcome = post_with_retries(poster, batch, delays).await?;
    if batch.len() == 1 && !outcome.answer.is_ok() && poster.is_splittable(&outcome) {
        if let Some(plainer) = poster.plainer(result.processed) {
            outcome = post_with_retries(poster, &[plainer], delays).await?;
        }
    }
    if outcome.answer.is_ok() {
        return settle_accepted(poster, batch, outcome, delays, result).await;
    }
    let reason = poster.describe_failure(&outcome.answer);
    if !poster.is_splittable(&outcome) {
        return Err(reason);
    }
    let accepted = outcome
        .accepted_before_refusal
        .filter(|accepted| *accepted < batch.len());
    if let Some(accepted) = accepted {
        result.answered(accepted, BTreeMap::new());
        result.refused_one(reason);
        if accepted + 1 < batch.len() {
            left.push_front(&batch[accepted + 1..]);
        }
    } else if batch.len() > 1 {
        let (first, second) = batch.split_at(batch.len().div_ceil(2));
        left.push_front(second);
        left.push_front(first);
    } else {
        result.refused_one(reason);
    }
    Ok(())
}

/// Sends `events` to a SIEM (`sendInBatches`), in order, until it has answered for all of them, it
/// stops taking them, or it refused `in_a_row` of them one after the other. `delays` are the waits
/// before a request is tried again.
pub async fn send_in_batches(
    poster: &dyn BatchPoster,
    events: &[OutgoingEvent],
    delays: &[Duration],
    in_a_row: usize,
) -> SendResult {
    let mut result = SendResult::default();
    let (max_items, max_bytes) = poster.limits();
    let mut left: VecDeque<&[OutgoingEvent]> = batches(events, max_items, max_bytes).into();
    while let Some(batch) = left.pop_front() {
        if let Err(failure) = send_batch(poster, batch, delays, &mut left, &mut result).await {
            result.failure = failure;
            break;
        }
        if result.refused_in_a_row() >= in_a_row {
            break;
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

    /// Answers each batch by the ids in it, and has a plainer form of the seventh event.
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
        fn plainer(&self, index: usize) -> Option<OutgoingEvent> {
            (index == 6).then(|| OutgoingEvent {
                id: "plain 6".to_string(),
                body: json!({}),
            })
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

    async fn send(siem: &dyn BatchPoster, count: usize) -> SendResult {
        send_in_batches(siem, &events(count), &NO_DELAYS, usize::MAX).await
    }

    fn refusal(index: usize, reason: &str) -> Refusal {
        Refusal {
            index,
            reason: reason.to_string(),
        }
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
        let result = send(&siem, 8).await;
        assert_eq!(
            result,
            SendResult {
                processed: 8,
                sent: 7,
                refused: vec![refusal(5, "HTTP 400")],
                failure: String::new(),
            }
        );
        assert_eq!(result.taken_through(), 8);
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
        let result = send(&siem, 4).await;
        assert_eq!((result.processed, result.sent), (4, 3));
        assert_eq!(result.refused, [refusal(1, "HTTP 400")]);
        assert_eq!(
            *siem.posted.lock(),
            [vec!["0", "1", "2", "3"], vec!["2", "3"]]
        );
    }

    /// The next run goes on after the last event that was taken, so where the row begins matters.
    #[tokio::test]
    async fn a_siem_that_refuses_every_event_is_asked_for_a_few_only() {
        let refuses_from = |first: usize| {
            siem(move |_, ids| {
                let refused = |id: &String| id.parse::<usize>().is_ok_and(|id| id >= first);
                Ok(status(if ids.iter().any(refused) { 400 } else { 200 }))
            })
        };
        let every = refuses_from(0);
        let result = send_in_batches(&every, &events(40), &NO_DELAYS, 3).await;
        assert_eq!((result.processed, result.sent), (3, 0));
        assert_eq!(result.refused, [0, 1, 2].map(|at| refusal(at, "HTTP 400")));
        assert_eq!((result.taken_through(), result.failure.as_str()), (0, ""));
        assert_eq!(every.posted.lock().len(), 6);

        let from_the_second = refuses_from(1);
        let result = send_in_batches(&from_the_second, &events(40), &NO_DELAYS, 2).await;
        assert_eq!((result.processed, result.sent), (3, 1));
        assert_eq!(result.taken_through(), 1);
    }

    #[tokio::test]
    async fn an_event_refused_alone_is_tried_in_its_plainer_form() {
        let siem = siem(|_, ids| {
            Ok(status(if ids.iter().any(|id| id == "6" || id == "7") {
                400
            } else {
                200
            }))
        });
        let result = send(&siem, 8).await;
        assert_eq!((result.processed, result.sent), (8, 7));
        assert_eq!(result.refused, [refusal(7, "HTTP 400")]);
        assert_eq!(
            siem.posted.lock()[1..],
            [
                vec!["4", "5", "6", "7"],
                vec!["4", "5"],
                vec!["6", "7"],
                vec!["6"],
                vec!["plain 6"],
                vec!["7"],
            ]
        );
    }

    #[tokio::test]
    async fn a_busy_siem_is_tried_again_and_then_the_send_stops_where_it_stopped() {
        let busy_twice = siem(|posted, _| Ok(status(if posted < 3 { 503 } else { 200 })));
        let result = send(&busy_twice, 2).await;
        assert_eq!((result.sent, result.failure.as_str()), (2, ""));

        let gone = siem(|posted, _| {
            if posted == 1 {
                Ok(status(200))
            } else {
                Err("connection refused".to_string())
            }
        });
        let result = send(&gone, 8).await;
        assert_eq!((result.processed, result.sent), (4, 4));
        assert_eq!(result.failure, "unreachable: connection refused");
        assert_eq!(gone.posted.lock().len(), 4);

        // Refused for who is asking: no part of it would be taken.
        let refused = siem(|_, _| Ok(status(401)));
        let result = send(&refused, 8).await;
        assert_eq!((result.processed, result.failure.as_str()), (0, "HTTP 401"));
        assert_eq!(refused.posted.lock().len(), 1);
    }

    #[tokio::test]
    async fn events_a_siem_asks_for_again_are_sent_again_alone() {
        let siem = siem(|posted, _| {
            Ok(match posted {
                1 => BatchOutcome {
                    refused: [(0, "mapping".to_string())].into(),
                    retry: [2, 3].into(),
                    ..status(200)
                },
                _ => status(200),
            })
        });
        let result = send(&siem, 4).await;
        assert_eq!((result.processed, result.sent), (4, 3));
        assert_eq!(result.refused, [refusal(0, "mapping")]);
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
        let result = send(&siem, 4).await;
        assert_eq!((result.processed, result.sent), (2, 2));
        assert_eq!(result.failure, "HTTP 429");
    }

    /// An answer that is about the key or the place events are sent to stops the send at the event
    /// it came for, and what the SIEM asked for again before that is still sent again.
    #[tokio::test]
    async fn an_answer_no_event_would_change_stops_the_send_where_it_came() {
        let siem = siem(|posted, _| {
            Ok(match posted {
                1 => BatchOutcome {
                    refused: [(0, "mapping".to_string())].into(),
                    retry: [1, 3].into(),
                    shut_at: Some((2, "closed".to_string())),
                    ..status(200)
                },
                _ => status(200),
            })
        });
        let result = send(&siem, 8).await;
        assert_eq!((result.processed, result.sent), (2, 1));
        assert_eq!(result.refused, [refusal(0, "mapping")]);
        assert_eq!(result.failure, "closed");
        assert_eq!(*siem.posted.lock(), [vec!["0", "1", "2", "3"], vec!["1"]]);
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
