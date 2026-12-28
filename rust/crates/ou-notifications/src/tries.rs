//! What is sent again at once when nobody took it: one rule, and one table of every way a message
//! leaves OneUptime ([`WayOut`]). What is sent again minutes later says `another_try`.
//!
//! A [`Failure`] says how sure it is that nobody took a request. Each way out is asked again up to
//! the failure after which a second request could do harm: a person who is called twice, a
//! channel that is made twice.

use std::future::Future;
use std::time::{Duration, Instant};

use chrono::Utc;
use ou_http_kit::parse_retry_after;
use ou_runtime::job_places::WaitsOutside;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{Method, RequestBuilder, Response, StatusCode};

use crate::messaging_push::certificate_refusal_of;
use crate::webhook_target::RefusedTarget;

/// How long one request waits for its answer.
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the answer of a service may take that did answer the last time.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

tokio::task_local! {
    /// Until when somebody waits for what comes of a task's requests: see [`answered_within`].
    static WAITED_FOR_UNTIL: Instant;
    /// Maximum inline retry wait allowed inside the current task before handing off to a
    /// delayed job (#21685).
    static MAX_INLINE_WAIT: Duration;
}

/// Runs `sending` while capping how long inline retries may sleep: any `Retry-After` or backoff
/// longer than `max_wait` returns the error immediately so the caller can defer the work to a
/// delayed job (`WorkspacePostsOwed`) instead of holding a worker slot (#21685).
pub(crate) async fn without_long_waits<F: Future>(max_wait: Duration, sending: F) -> F::Output {
    MAX_INLINE_WAIT.scope(max_wait, sending).await
}

/// What comes of `sending`, or `None` when that takes longer than `time`. What it sends is sent
/// again only while the answer to that can come in time, so that a service which wants to be left
/// alone for longer is given up on at once, for its own reason.
pub async fn answered_within<F: Future>(time: Duration, sending: F) -> Option<F::Output> {
    let sent = tokio::time::timeout(time, sending);
    let sent = match Instant::now().checked_add(time) {
        Some(end) => WAITED_FOR_UNTIL.scope(end, sent).await,
        None => sent.await,
    };
    sent.ok()
}

/// Whether somebody still waits for the answer to a request that failed with `failure` and is sent
/// again after `wait`.
fn is_waited_for(failure: Failure, wait: Duration) -> bool {
    // Where the last answer did not come, the next one may take as long.
    let answer = if failure < Failure::TimedOut {
        ANSWERS_WITHIN
    } else {
        REQUEST_TIMEOUT
    };
    let is_in_time = |end: &Instant| {
        wait.saturating_add(answer) <= end.saturating_duration_since(Instant::now())
    };
    WAITED_FOR_UNTIL.try_with(is_in_time).unwrap_or(true)
}

/// What a request failed with, by how sure it is that nobody took it: the surest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Failure {
    /// Nobody was reached, or somebody turned it away.
    NotTaken,
    /// The service failed itself, or gave whoever stands before it no right answer.
    Failed,
    /// The service gave whoever stands before it no answer in time.
    TimedOut,
    /// It went out, and nobody answered.
    Unanswered,
}

impl Failure {
    /// What an answer with this status says. `None` when the request was taken, or is refused for
    /// good.
    pub const fn of_status(status: u16) -> Option<Self> {
        match status {
            // With 412 Microsoft Teams turns away the second of two messages that come to a
            // conversation at the same time.
            408 | 412 | 425 | 429 | 503 => Some(Self::NotTaken),
            504 => Some(Self::TimedOut),
            500..=599 => Some(Self::Failed),
            _ => None,
        }
    }

    /// What it says that there is no answer. `None` when there would be none to the next request
    /// either: it could not be made, or the certificate of the service is refused.
    pub(crate) fn of_error(error: &reqwest::Error) -> Option<Self> {
        if error.is_builder() || certificate_refusal_of(error).is_some() {
            None
        } else if error.is_connect() {
            Some(Self::NotTaken)
        } else {
            Some(Self::Unanswered)
        }
    }

    fn of(sent: &Result<Response, reqwest::Error>) -> Option<Self> {
        match sent {
            Ok(response) => Self::of_status(response.status().as_u16()),
            Err(error) => Self::of_error(error),
        }
    }
}

/// The ends of the addresses of a company's own chat server where a second request changes nothing
/// more: whoever is in a channel is not added to it again, and two people have one direct message
/// channel.
const ENDS_THE_SAME_TWICE: [&str; 4] = ["/members", "/channels/direct", "/invite", "/leave"];

/// How a message leaves OneUptime, or a question that one needs first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WayOut {
    /// What Slack and Microsoft Teams are asked that ends the same when it is asked twice:
    /// whatever is read, changed, joined or deleted.
    ChatRequest,
    /// A new message or channel in Slack or Microsoft Teams, and a message to an incoming webhook.
    ChatPost,
    /// The same as a [`Self::ChatRequest`] of a company's own Mattermost or Matrix server, and each
    /// message to a Matrix room, which knows it by its id.
    OwnChatRequest,
    /// A new message or channel in Mattermost, and a new room in Matrix.
    OwnChatPost,
    /// A message in Telegram or WhatsApp, and an SMS or a call through Twilio, which has more
    /// tries after a 429 (`TwilioRetryPolicy`).
    Message,
    /// A push to the app, a browser or a UnifiedPush app.
    Push,
    /// An SMS through another provider, and what else is asked of one.
    Sms,
    /// A call through another provider.
    Call,
    /// The installation's own gateway for calls and SMS, and a custom channel over HTTP or MQTT.
    OwnService,
    /// The webhook of a person or a project.
    Webhook,
    /// An email through the API of a mail service.
    MailApi,
    /// An email through an SMTP server.
    Smtp,
    /// The connection to an SMPP or SNPP server.
    Pager,
}

impl WayOut {
    pub const ALL: [Self; 13] = [
        Self::ChatRequest,
        Self::ChatPost,
        Self::OwnChatRequest,
        Self::OwnChatPost,
        Self::Message,
        Self::Push,
        Self::Sms,
        Self::Call,
        Self::OwnService,
        Self::Webhook,
        Self::MailApi,
        Self::Smtp,
        Self::Pager,
    ];

    /// How a company's own Mattermost or Matrix server is asked for `path`. A message to a Matrix
    /// room goes out under an id of its own, with a PUT: the room has it once however often it is
    /// sent.
    pub fn to_own_chat(method: &Method, path: &str) -> Self {
        let ends_the_same =
            *method != Method::POST || ENDS_THE_SAME_TWICE.iter().any(|end| path.ends_with(end));
        if ends_the_same {
            Self::OwnChatRequest
        } else {
            Self::OwnChatPost
        }
    }

    /// The table: how often each is sent at most, the least wait before the second time (each next
    /// one is twice as long), the longest at once, and the last failure it is sent again after.
    pub const fn tries(self) -> Tries {
        use Failure::{Failed, NotTaken, TimedOut, Unanswered};
        match self {
            Self::ChatRequest => Tries::new(4, 1_000, 60, Unanswered),
            Self::ChatPost => Tries::new(4, 1_000, 60, TimedOut),
            Self::OwnChatRequest => Tries::new(4, 1_000, 30, Unanswered).within(60),
            Self::OwnChatPost => Tries::new(4, 1_000, 30, NotTaken).within(60),
            Self::Message => Tries::new(3, 1_000, 15, Failed).within(30),
            Self::Push => Tries::new(3, 1_000, 15, Unanswered).within(30),
            Self::Sms => Tries::new(3, 500, 15, Unanswered),
            Self::Call => Tries::new(3, 500, 15, Failed),
            Self::OwnService => Tries::new(3, 1_000, 5, Unanswered).growing(4),
            Self::Webhook => Tries::new(3, 1_000, 5, TimedOut),
            Self::MailApi => Tries::new(4, 1_000, 60, Unanswered),
            Self::Smtp => Tries::new(3, 1_000, 60, Unanswered),
            Self::Pager => Tries::new(3, 500, 5, NotTaken).within(10),
        }
    }
}

/// When a request is sent again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tries {
    /// How often it is sent at most.
    pub most: u32,
    /// The least that is waited before the second time, when the service does not say how long. Up
    /// to as long again is added to every wait, at random: what failed together is not all sent
    /// together again.
    pub first_wait: Duration,
    /// How many times as long each next wait is.
    pub grows: u32,
    /// The most that is waited at once, also when the service asks for more.
    pub longest_wait: Duration,
    /// How long after the first time it may be sent another time.
    pub begins_within: Duration,
    /// The least sure failure after which it is sent again.
    pub again_after: Failure,
}

/// Why something could not be done, and what is known for another try.
#[derive(Debug)]
pub struct NotDone<E> {
    pub error: E,
    /// `None` when it would fail again.
    pub failure: Option<Failure>,
    /// How long whoever answered wants to be left alone.
    pub asked_wait: Option<Duration>,
}

impl<E> NotDone<E> {
    /// It failed for `error`, and would again.
    pub fn for_good(error: E) -> Self {
        Self::after(None, error)
    }

    /// It failed for `error`, with this `failure`.
    pub fn after(failure: Option<Failure>, error: E) -> Self {
        Self {
            error,
            failure,
            asked_wait: None,
        }
    }

    /// The same with another error.
    pub fn map<T>(self, map: impl FnOnce(E) -> T) -> NotDone<T> {
        NotDone {
            error: map(self.error),
            failure: self.failure,
            asked_wait: self.asked_wait,
        }
    }
}

impl From<RefusedTarget> for NotDone<RefusedTarget> {
    /// A server in a container has no name while it is down.
    fn from(refused: RefusedTarget) -> Self {
        Self::after(refused.may_pass.then_some(Failure::NotTaken), refused)
    }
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
    /// Of a question that is asked another time anyway.
    pub(crate) const ONE: Self = Self::new(1, 0, 0, Failure::NotTaken);

    const fn new(
        most: u32,
        first_wait_ms: u64,
        longest_wait_secs: u64,
        again_after: Failure,
    ) -> Self {
        Self {
            most,
            first_wait: Duration::from_millis(first_wait_ms),
            grows: 2,
            longest_wait: Duration::from_secs(longest_wait_secs),
            begins_within: Duration::MAX,
            again_after,
        }
    }

    const fn growing(self, grows: u32) -> Self {
        Self { grows, ..self }
    }

    const fn within(self, seconds: u64) -> Self {
        Self {
            begins_within: Duration::from_secs(seconds),
            ..self
        }
    }

    /// The least that is waited after each time it is sent.
    pub(crate) const fn waits<const N: usize>(self) -> [Duration; N] {
        let mut waits = [self.first_wait; N];
        let mut index = 1;
        while index < N {
            waits[index] = waits[index - 1].saturating_mul(self.grows);
            index += 1;
        }
        waits
    }

    /// Whether a request that failed like this is sent again.
    pub(crate) fn is_made_after(self, failure: Failure) -> bool {
        failure <= self.again_after
    }

    /// The wait before a request is sent again that failed for the `tries`-th time, the first time
    /// at `began`: as long as the service `asked` for, else longer each time. `None` when it is
    /// not sent again, or nobody would wait for its answer ([`answered_within`]).
    pub fn next_wait(
        self,
        failure: Failure,
        asked: Option<Duration>,
        tries: u32,
        began: Instant,
    ) -> Option<Duration> {
        if !self.is_made_after(failure) || tries >= self.most {
            return None;
        }
        let wait = match asked {
            // None at all would spend every try at once.
            Some(asked) => asked.max(self.first_wait),
            None => {
                let grown = self.grows.saturating_pow(tries.saturating_sub(1));
                let least = self.first_wait.saturating_mul(grown);
                least.saturating_add(self.first_wait.mul_f64(rand::random()))
            }
        }
        .min(self.longest_wait);
        let is_in_time = began.elapsed().saturating_add(wait) <= self.begins_within;
        let within_inline_cap = MAX_INLINE_WAIT.try_with(|cap| wait <= *cap).unwrap_or(true);
        (is_in_time && is_waited_for(failure, wait) && within_inline_cap).then_some(wait)
    }

    /// The same for a request that was `sent` like this. `None` also when it was answered for good.
    pub(crate) fn wait_after(
        self,
        sent: &Result<Response, reqwest::Error>,
        tries: u32,
        began: Instant,
    ) -> Option<Duration> {
        self.next_wait(Failure::of(sent)?, asked_wait_of(sent), tries, began)
    }

    /// What comes of `attempt`, which is made again as long as this says: the last failure when
    /// none was good.
    pub async fn run<T, E, F>(self, attempt: impl Fn() -> F) -> Result<T, NotDone<E>>
    where
        F: Future<Output = Result<T, NotDone<E>>>,
    {
        let began = Instant::now();
        let mut tries = 1;
        loop {
            let not_done = match attempt().await {
                Ok(done) => return Ok(done),
                Err(not_done) => not_done,
            };
            let wait = not_done
                .failure
                .and_then(|failure| self.next_wait(failure, not_done.asked_wait, tries, began));
            let Some(wait) = wait else {
                return Err(not_done);
            };
            drop(not_done);
            tokio::time::sleep(wait).outside().await;
            tries += 1;
        }
    }

    /// The answer to `request`, which is made and sent as often as this says: the last one, whatever
    /// its status is.
    pub(crate) async fn response(
        self,
        request: impl Fn() -> RequestBuilder,
    ) -> Result<Response, reqwest::Error> {
        let send = || {
            let sent = request().send().outside();
            async move {
                let sent = sent.await;
                match Failure::of(&sent) {
                    None => Ok(sent),
                    failure => Err(NotDone {
                        failure,
                        asked_wait: asked_wait_of(&sent),
                        error: sent,
                    }),
                }
            }
        };
        self.run(send).await.unwrap_or_else(|last| last.error)
    }

    /// The same with the start of its body, of which at most `max_bytes` are read. With
    /// `needs_whole_answer` a body that broke off is asked for again.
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
                    let asked = asked_wait_of(&sent);
                    let response = sent.map_err(|error| NoAnswer { error, tries })?;
                    let answer = read_answer(response, max_bytes, tries).outside().await;
                    let failure = if is_busy(&answer.body) {
                        Some(Failure::NotTaken)
                    } else if needs_whole_answer && answer.broken_off.is_some() {
                        Some(Failure::Unanswered)
                    } else {
                        None
                    };
                    match failure.and_then(|it| self.next_wait(it, asked, tries, began)) {
                        Some(wait) => wait,
                        None => return Ok(answer),
                    }
                }
            };
            tokio::time::sleep(wait).outside().await;
            tries += 1;
        }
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

/// How long a service wants to be left alone, by the `Retry-After` of its answer.
pub fn asked_wait(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?;
    parse_retry_after(value, Utc::now(), Duration::MAX)
}

fn asked_wait_of(sent: &Result<Response, reqwest::Error>) -> Option<Duration> {
    asked_wait(sent.as_ref().ok()?.headers())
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

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    /// The waits after each failure of a request to a chat server, when the answer has this
    /// `Retry-After`.
    fn waits(asked: Option<&str>) -> Result<Vec<Duration>, reqwest::header::InvalidHeaderValue> {
        let mut headers = HeaderMap::new();
        if let Some(asked) = asked {
            headers.insert(RETRY_AFTER, HeaderValue::from_str(asked)?);
        }
        let tries = WayOut::ChatPost.tries();
        let next = |sent| {
            let asked = asked_wait(&headers);
            tries.next_wait(Failure::NotTaken, asked, sent, Instant::now())
        };
        Ok((1..=tries.most).filter_map(next).collect())
    }

    #[test]
    fn a_service_is_asked_again_when_it_wants_to_be_else_later_each_time(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for unsaid in [None, Some("soon")] {
            let waits = waits(unsaid)?;
            assert_eq!(waits.len(), 3, "{unsaid:?}");
            for (wait, least) in waits.into_iter().zip([1, 2, 4]) {
                let least = Duration::from_secs(least);
                let most = least + Duration::from_secs(1);
                assert!((least..=most).contains(&wait), "{unsaid:?}: {wait:?}");
            }
        }
        for (asked, seconds) in [("7", 7), ("0", 1), ("3600", 60)] {
            let wait = Duration::from_secs(seconds);
            assert_eq!(waits(Some(asked))?, [wait; 3], "{asked}");
        }
        let in_half_a_minute = Utc::now() + chrono::Duration::seconds(30);
        for wait in waits(Some(&in_half_a_minute.to_rfc2822()))? {
            assert!((25..=30).contains(&wait.as_secs()), "{wait:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_request_is_sent_again_only_while_somebody_waits_for_its_answer() {
        let next = |failure, asked| {
            let asked = Some(Duration::from_secs(asked));
            let tries = WayOut::ChatRequest.tries();
            tries.next_wait(failure, asked, 1, Instant::now())
        };
        let wait = |seconds| Some(Duration::from_secs(seconds));
        assert_eq!(next(Failure::NotTaken, 60), wait(60));
        for (time, failure, asked, expected) in [
            (70, Failure::NotTaken, 60, wait(60)),
            (62, Failure::NotTaken, 60, None),
            (62, Failure::NotTaken, 7, wait(7)),
            (30, Failure::Failed, 7, wait(7)),
            // It took its time once, and may do so again.
            (30, Failure::Unanswered, 7, None),
            (62, Failure::Unanswered, 7, wait(7)),
        ] {
            let sending = async { next(failure, asked) };
            let said = answered_within(Duration::from_secs(time), sending).await;
            assert_eq!(
                said,
                Some(expected),
                "{failure:?}, {asked} of {time} seconds"
            );
        }
        assert_eq!(answered_within(Duration::MAX, async { 1 }).await, Some(1));
        let never = std::future::pending::<()>();
        assert_eq!(answered_within(Duration::from_millis(1), never).await, None);
    }

    #[test]
    fn a_status_says_how_sure_it_is_that_nobody_took_a_request() {
        for (failure, statuses) in [
            (Some(Failure::NotTaken), &[408, 412, 425, 429, 503][..]),
            (Some(Failure::Failed), &[500, 502, 520]),
            (Some(Failure::TimedOut), &[504]),
            (None, &[200, 204, 302, 400, 401, 403, 404, 410, 413, 422]),
        ] {
            for &status in statuses {
                assert_eq!(Failure::of_status(status), failure, "{status}");
            }
        }
    }

    #[test]
    fn the_waits_of_an_own_service_are_those_its_documentation_names() {
        let seconds = |waits: [Duration; 2]| waits.map(|wait| wait.as_secs());
        assert_eq!(seconds(WayOut::OwnService.tries().waits()), [1, 4]);
        assert_eq!(seconds(WayOut::Webhook.tries().waits()), [1, 2]);
    }
}
