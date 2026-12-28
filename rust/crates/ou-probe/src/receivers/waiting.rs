//! How a receiver passes on what it took: in batches, in the order it came, each until OneUptime
//! has it.
//!
//! A device sends a trap or a syslog message once. So what OneUptime cannot take now, because it
//! restarts, its database does, or the line to it is down, waits in the probe's memory and goes
//! when it can: [`Waiting`] holds what came in, within its bounds, and [`Forwarder`] sends it and
//! keeps the batch that did not get through.

use super::{ran_out_of_time, ForwardFailure};
use crate::client::ProbeClientError;
use crate::registration::describe_wait;
use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;
use tokio::time::Instant;

/// The memory that what waits may take, as its receiver measures it.
const MOST_BYTES: usize = 32 * 1024 * 1024;

/// How often the log says how many were dropped for want of room.
const DROPS_SAID_EVERY: Duration = Duration::from_secs(60);

/// How often OneUptime may fail on a batch while it takes other things of this probe. Then the
/// batch is lost, so that it does not hold up the ones behind it for good.
const MOST_FAILURES: u32 = 3;

/// What was taken and is not sent yet, the oldest first. Past its bounds the oldest are dropped.
pub(super) struct Waiting<T> {
    items: VecDeque<T>,
    most: usize,
    bytes: usize,
    bytes_of: fn(&T) -> usize,
    /// Dropped since the log last said how many.
    dropped: usize,
    said_at: Option<Instant>,
}

impl<T> Waiting<T> {
    /// Holds at most `most` items, and at most [`MOST_BYTES`] of them as `bytes_of` measures one.
    pub(super) fn new(most: usize, bytes_of: fn(&T) -> usize) -> Self {
        Self {
            items: VecDeque::new(),
            most,
            bytes: 0,
            bytes_of,
            dropped: 0,
            said_at: None,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    pub(super) fn most(&self) -> usize {
        self.most
    }

    /// Adds the newest item. The oldest make room for it.
    pub(super) fn push(&mut self, item: T) {
        self.bytes += (self.bytes_of)(&item);
        self.items.push_back(item);
        while self.items.len() > self.most.max(1)
            || (self.bytes > MOST_BYTES && self.items.len() > 1)
        {
            self.dropped += self.take(1).len();
        }
    }

    /// Counts `more` that were dropped before they came here.
    pub(super) fn count_dropped(&mut self, more: usize) {
        self.dropped += more;
    }

    /// Takes up to `most` items out, the oldest first.
    pub(super) fn take(&mut self, most: usize) -> Vec<T> {
        let taken: Vec<T> = self.items.drain(..most.min(self.items.len())).collect();
        let bytes: usize = taken.iter().map(self.bytes_of).sum();
        self.bytes = self.bytes.saturating_sub(bytes);
        taken
    }

    /// How many were dropped, for the log to say: at once for the first, then once a minute.
    /// `what` names them: "traps".
    pub(super) fn drops_to_say(&mut self, what: &str) -> Option<String> {
        let now = Instant::now();
        let is_due = self
            .said_at
            .is_none_or(|said_at| now.duration_since(said_at) >= DROPS_SAID_EVERY);
        if self.dropped == 0 || !is_due {
            return None;
        }
        self.said_at = Some(now);
        let dropped = std::mem::take(&mut self.dropped);
        Some(format!(
            "too many {what} waited for OneUptime, so the oldest {dropped} were dropped. This probe holds {} at most, fewer when they are large.",
            self.most
        ))
    }
}

/// How many wait, not what they say.
impl<T> fmt::Debug for Waiting<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Waiting")
            .field("len", &self.items.len())
            .field("bytes", &self.bytes)
            .finish_non_exhaustive()
    }
}

/// What a [`Forwarder`] asks of its receiver.
pub(super) trait Forwards {
    /// What it takes: a trap, a syslog message, a flow record.
    type Item;

    /// The batch that goes next, empty when nothing waits.
    fn next_batch(&self) -> Vec<Self::Item>;

    /// Sends a batch to OneUptime.
    async fn send(&self, batch: &[Self::Item]) -> Result<Sent, ForwardFailure>;

    /// What the log says of a batch that is lost.
    fn lost(&self, batch: &[Self::Item], failure: &ForwardFailure) -> String;

    /// When OneUptime last took a request of this probe, whichever it was.
    fn last_taken_at(&self) -> Option<Instant>;
}

/// How OneUptime took a batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sent {
    /// It has all of it.
    Whole,
    /// It has none of it: it is older than batches, and takes one at a time.
    OneAtATime,
}

/// What a failed forward says of the batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// OneUptime cannot take it now.
    NotNow,
    /// OneUptime did not answer in time, and may have it.
    MayHaveIt,
    /// OneUptime failed on it, or something in its place did.
    Failed,
    /// OneUptime does not want it.
    Refused,
}

impl ForwardFailure {
    fn verdict(&self) -> Verdict {
        let error = match self {
            Self::TimedOut => return Verdict::MayHaveIt,
            Self::Refused(error) if ran_out_of_time(error) => return Verdict::MayHaveIt,
            Self::Refused(error) => error,
        };
        match error {
            ProbeClientError::NotDelivered(_) | ProbeClientError::Config(_) => Verdict::NotNow,
            ProbeClientError::Transport(_) => Verdict::Failed,
            ProbeClientError::HttpStatus { status, .. } => match status.as_u16() {
                // Every OneUptime has the route, so a 404 comes from a proxy that has none to it.
                404 | 405 | 500 | 501 | 520 => Verdict::Failed,
                408 | 425 | 429 | 502.. => Verdict::NotNow,
                _ => Verdict::Refused,
            },
            ProbeClientError::Json(_) | ProbeClientError::Panicked(_) => Verdict::Refused,
        }
    }
}

/// A batch on its way.
struct Batch<T> {
    items: Vec<T>,
    /// How often OneUptime failed on it while it took other things.
    failures: u32,
    failed_at: Option<Instant>,
}

impl<T> Batch<T> {
    fn of(items: Vec<T>) -> Option<Self> {
        (!items.is_empty()).then_some(Self {
            items,
            failures: 0,
            failed_at: None,
        })
    }
}

/// Passes on what a receiver took, one forward at a time.
pub(super) struct Forwarder<T> {
    /// What it passes on, as the log names it: "SNMP traps".
    what: &'static str,
    /// Whether a batch goes again that OneUptime may have. A trap told twice does little harm, a
    /// flow counted twice makes the traffic wrong.
    may_send_twice: bool,
    state: tokio::sync::Mutex<State<T>>,
}

/// What it passes on, not what that says.
impl<T> fmt::Debug for Forwarder<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Forwarder")
            .field("what", &self.what)
            .finish_non_exhaustive()
    }
}

struct State<T> {
    /// The batches that go before all others.
    kept: VecDeque<Batch<T>>,
    /// Since when OneUptime takes nothing.
    away_since: Option<Instant>,
    /// When it last did not answer in time. Until it takes something of this probe again nothing
    /// is sent, for nobody would know whether it arrived.
    silent_since: Option<Instant>,
}

impl<T> Forwarder<T> {
    pub(super) fn new(what: &'static str, may_send_twice: bool) -> Self {
        Self {
            what,
            may_send_twice,
            state: tokio::sync::Mutex::new(State {
                kept: VecDeque::new(),
                away_since: None,
                silent_since: None,
            }),
        }
    }

    /// Whether OneUptime takes nothing now. While a forward runs it is not known yet.
    pub(super) fn is_away(&self) -> bool {
        let state = self.state.try_lock();
        state.is_ok_and(|state| state.away_since.is_some())
    }

    /// How many are kept to be sent again. None while a forward runs.
    pub(super) fn kept_count(&self) -> usize {
        let state = self.state.try_lock();
        state.map_or(0, |state| {
            state.kept.iter().map(|batch| batch.items.len()).sum()
        })
    }

    /// Sends what waits, batch by batch, and answers how many went. It stops at a batch that
    /// OneUptime cannot take now: that one goes first the next time, and what is behind it waits
    /// too. A batch that is lost is logged, and the next one gets its own tries. The error says
    /// what went wrong last. A forward asked for while one runs has nothing to add.
    pub(super) async fn forward(
        &self,
        receiver: &impl Forwards<Item = T>,
    ) -> Result<usize, String> {
        let Ok(mut state) = self.state.try_lock() else {
            return Ok(0);
        };
        if let Some(since) = state.silent_since {
            if receiver.last_taken_at().is_none_or(|at| at <= since) {
                return Err(format!(
                    "OneUptime still does not answer: {} wait.",
                    self.what
                ));
            }
            state.silent_since = None;
        }
        let mut sent = 0;
        let mut problem = None;
        loop {
            let kept = state.kept.pop_front();
            let Some(mut batch) = kept.or_else(|| Batch::of(receiver.next_batch())) else {
                break;
            };
            let failure = match receiver.send(&batch.items).await {
                Ok(Sent::Whole) => {
                    sent += batch.items.len();
                    self.say_back(&mut state);
                    continue;
                }
                Ok(Sent::OneAtATime) => {
                    let alone = batch.items.into_iter().rev();
                    let alone = alone.filter_map(|item| Batch::of(vec![item]));
                    alone.for_each(|batch| state.kept.push_front(batch));
                    continue;
                }
                Err(failure) => failure,
            };
            let verdict = failure.verdict();
            let is_kept = self.is_kept(&mut batch, verdict, receiver.last_taken_at());
            if is_kept {
                state.kept.push_front(batch);
            } else {
                let line = receiver.lost(&batch.items, &failure);
                tracing::error!("{line}");
                problem = Some(line);
            }
            let is_silent = verdict == Verdict::MayHaveIt;
            if is_silent {
                state.silent_since = Some(Instant::now());
            }
            if is_kept || is_silent {
                let away = self.say_away(&mut state, &failure);
                return Err(problem.unwrap_or(away));
            }
        }
        problem.map_or(Ok(sent), Err)
    }

    /// Whether a batch that came to `verdict` is sent again.
    fn is_kept(
        &self,
        batch: &mut Batch<T>,
        verdict: Verdict,
        last_taken_at: Option<Instant>,
    ) -> bool {
        match verdict {
            Verdict::NotNow => return true,
            Verdict::Refused => return false,
            Verdict::MayHaveIt if !self.may_send_twice => return false,
            Verdict::MayHaveIt | Verdict::Failed => {}
        }
        // While OneUptime takes nothing else either, it is not for this batch that it fails.
        let failed_before = batch.failed_at.replace(Instant::now());
        let took_others =
            |before| last_taken_at.is_some_and(|last_taken_at| last_taken_at > before);
        if failed_before.is_none_or(took_others) {
            batch.failures += 1;
        }
        batch.failures < MOST_FAILURES
    }

    /// Says once that OneUptime takes nothing.
    fn say_away(&self, state: &mut State<T>, failure: &ForwardFailure) -> String {
        let line = format!(
            "OneUptime does not take {} now: {failure}. This probe keeps them until it does.",
            self.what
        );
        if state.away_since.is_none() {
            state.away_since = Some(Instant::now());
            tracing::warn!("{line}");
        }
        line
    }

    /// Says once that it takes them again.
    fn say_back(&self, state: &mut State<T>) {
        let Some(since) = state.away_since.take() else {
            return;
        };
        let away = since.elapsed().as_secs();
        // Whole minutes, once there are two.
        let away = if away < 120 { away } else { away - away % 60 };
        tracing::info!(
            "OneUptime takes {} again, after {}. What this probe kept is sent now, the oldest first.",
            self.what,
            describe_wait(Duration::from_secs(away))
        );
    }

    /// Says how many are lost when the probe stops while OneUptime takes nothing: they are
    /// nowhere else.
    pub(super) fn say_lost_at_the_end(&self, receiver: &impl Forwards<Item = T>) {
        let Ok(mut state) = self.state.try_lock() else {
            return;
        };
        if state.away_since.is_none() {
            return;
        }
        let kept = state.kept.drain(..).map(|batch| batch.items);
        let waiting = std::iter::from_fn(|| Some(receiver.next_batch()));
        let waiting = waiting.take_while(|batch| !batch.is_empty());
        let lost: usize = kept.chain(waiting).map(|batch| batch.len()).sum();
        if lost > 0 {
            tracing::warn!(
                "This probe stops while OneUptime does not take {}: {lost} of them are lost.",
                self.what
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::capture_logs;
    use axum::http::StatusCode;
    use parking_lot::Mutex;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    type OneUptime = fn(&[u32]) -> Result<Sent, ForwardFailure>;

    /// A receiver of numbers, forwarded two at a time to a OneUptime that a function stands for.
    struct Numbers {
        waiting: Mutex<Waiting<u32>>,
        oneuptime: Mutex<OneUptime>,
        /// Every batch that was sent, taken or not.
        sent: Mutex<Vec<Vec<u32>>>,
        last_taken_at: Mutex<Option<Instant>>,
    }

    impl Numbers {
        fn new(numbers: impl IntoIterator<Item = u32>, oneuptime: OneUptime) -> Self {
            let mut waiting = Waiting::new(100, |_| 4);
            numbers.into_iter().for_each(|number| waiting.push(number));
            Self {
                waiting: Mutex::new(waiting),
                oneuptime: Mutex::new(oneuptime),
                sent: Mutex::default(),
                last_taken_at: Mutex::default(),
            }
        }

        /// The batches sent since the last time.
        fn sent(&self) -> Vec<Vec<u32>> {
            std::mem::take(&mut *self.sent.lock())
        }

        /// Another request of the probe is taken.
        async fn another_is_taken(&self) {
            tokio::time::sleep(Duration::from_secs(1)).await;
            *self.last_taken_at.lock() = Some(Instant::now());
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    impl Forwards for Numbers {
        type Item = u32;

        fn next_batch(&self) -> Vec<u32> {
            self.waiting.lock().take(2)
        }

        async fn send(&self, batch: &[u32]) -> Result<Sent, ForwardFailure> {
            self.sent.lock().push(batch.to_vec());
            let oneuptime = *self.oneuptime.lock();
            oneuptime(batch)
        }

        fn lost(&self, batch: &[u32], failure: &ForwardFailure) -> String {
            format!("{batch:?} is lost: {failure}.")
        }

        fn last_taken_at(&self) -> Option<Instant> {
            *self.last_taken_at.lock()
        }
    }

    fn takes_all(_: &[u32]) -> Result<Sent, ForwardFailure> {
        Ok(Sent::Whole)
    }

    fn is_unreachable(_: &[u32]) -> Result<Sent, ForwardFailure> {
        let refused = "tcp connect error: Connection refused".to_string();
        Err(ForwardFailure::Refused(ProbeClientError::NotDelivered(
            refused,
        )))
    }

    fn is_silent(_: &[u32]) -> Result<Sent, ForwardFailure> {
        Err(ForwardFailure::TimedOut)
    }

    fn answers(status: StatusCode) -> ForwardFailure {
        ForwardFailure::Refused(ProbeClientError::HttpStatus {
            status,
            message: String::new(),
            retry_after: None,
            stated: String::new(),
            retry_after_value: None,
        })
    }

    /// It has trouble with the batch that 1 is in, and takes the others.
    fn fails_on_one(batch: &[u32]) -> Result<Sent, ForwardFailure> {
        if batch.contains(&1) {
            return Err(answers(StatusCode::INTERNAL_SERVER_ERROR));
        }
        Ok(Sent::Whole)
    }

    #[tokio::test(start_paused = true)]
    async fn what_oneuptime_cannot_take_waits_and_goes_in_the_order_it_came() {
        let (logs, _guard) = capture_logs();
        let numbers = Numbers::new(1..=3, is_unreachable);
        let forwarder = Forwarder::new("numbers", false);
        // An hour, asked for every five minutes: only the oldest batch is tried.
        for _ in 0..12 {
            let problem = forwarder.forward(&numbers).await.err();
            assert_eq!(
                problem.as_deref(),
                Some("OneUptime does not take numbers now: control-plane transport error: tcp connect error: Connection refused. This probe keeps them until it does.")
            );
            assert_eq!(numbers.sent(), [[1, 2]]);
            assert!(forwarder.is_away());
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
        assert_eq!(forwarder.kept_count(), 2);
        numbers.waiting.lock().push(4);
        numbers.waiting.lock().push(5);

        *numbers.oneuptime.lock() = takes_all;
        assert_eq!(forwarder.forward(&numbers).await, Ok(5));
        assert_eq!(numbers.sent(), [vec![1, 2], vec![3, 4], vec![5]]);
        assert!(!forwarder.is_away());
        assert_eq!(forwarder.kept_count(), 0);
        // Said when it began and when it ended.
        assert_eq!(
            logs.count("WARN message=OneUptime does not take numbers now"),
            1
        );
        assert_eq!(
            logs.count("INFO message=OneUptime takes numbers again, after 60 minutes."),
            1
        );
    }

    /// What each answer means for the batch: whether it is kept, by a receiver that may send
    /// twice and by one that may not.
    #[tokio::test(start_paused = true)]
    async fn an_answer_says_whether_a_batch_is_sent_again() -> TestResult {
        let silence = |text: &str| ProbeClientError::Transport(text.to_string());
        let failures: [(ForwardFailure, (bool, bool)); 6] = [
            (ForwardFailure::TimedOut, (true, false)),
            (
                ForwardFailure::Refused(silence("error sending request: operation timed out")),
                (true, false),
            ),
            // A connection that breaks before the answer, as one through a load balancer does
            // while OneUptime is away.
            (
                ForwardFailure::Refused(silence("connection closed before message completed")),
                (true, true),
            ),
            (
                ForwardFailure::Refused(ProbeClientError::NotDelivered("refused".to_string())),
                (true, true),
            ),
            (
                ForwardFailure::Refused(ProbeClientError::Config("not registered".to_string())),
                (true, true),
            ),
            (
                ForwardFailure::Refused(ProbeClientError::Json("not JSON".to_string())),
                (false, false),
            ),
        ];
        let statuses = [
            (
                vec![404, 405, 408, 425, 429, 500, 501, 502, 503],
                true,
                true,
            ),
            (vec![520, 521, 522, 523, 525, 530], true, true),
            // A proxy did not hear from OneUptime in time.
            (vec![504, 524], true, false),
            (
                vec![400, 401, 402, 403, 409, 410, 413, 415, 422, 431],
                false,
                false,
            ),
        ];
        let mut cases = Vec::from(failures);
        for (statuses, twice, once) in statuses {
            for status in statuses {
                cases.push((answers(StatusCode::from_u16(status)?), (twice, once)));
            }
        }
        for (failure, expected) in cases {
            let is_kept = |may_send_twice| {
                let forwarder = Forwarder::new("numbers", may_send_twice);
                let batch = Batch::of(vec![1]);
                batch.map(|mut batch| forwarder.is_kept(&mut batch, failure.verdict(), None))
            };
            assert_eq!(
                (is_kept(true), is_kept(false)),
                (Some(expected.0), Some(expected.1)),
                "{failure}"
            );
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_batch_that_oneuptime_fails_on_gives_way_to_the_others() {
        let (logs, _guard) = capture_logs();
        let numbers = Numbers::new(1..=4, fails_on_one);
        let forwarder = Forwarder::new("numbers", true);
        // While OneUptime takes nothing else either, nobody knows that it is this batch.
        for _ in 0..50 {
            assert!(forwarder.forward(&numbers).await.is_err());
            assert_eq!(numbers.sent(), [[1, 2]]);
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        // It takes other things: two more tries, then the next batch goes.
        numbers.another_is_taken().await;
        assert!(forwarder.forward(&numbers).await.is_err());
        assert!(forwarder.forward(&numbers).await.is_err());
        assert_eq!(numbers.sent(), [[1, 2], [1, 2]]);
        numbers.another_is_taken().await;
        let lost = forwarder.forward(&numbers).await;
        assert_eq!(
            lost,
            Err("[1, 2] is lost: OneUptime answered HTTP 500.".to_string())
        );
        assert_eq!(numbers.sent(), [[1, 2], [3, 4]]);
        assert_eq!(logs.count("ERROR message=[1, 2] is lost"), 1);
        assert!(!forwarder.is_away());
        assert_eq!(forwarder.forward(&numbers).await, Ok(0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_batch_that_oneuptime_refuses_holds_up_none() {
        let numbers = Numbers::new(1..=4, |batch| {
            if batch.contains(&1) {
                return Err(answers(StatusCode::BAD_REQUEST));
            }
            Ok(Sent::Whole)
        });
        let forwarder = Forwarder::new("numbers", true);
        let lost = forwarder.forward(&numbers).await;
        assert_eq!(
            lost,
            Err("[1, 2] is lost: OneUptime answered HTTP 400.".to_string())
        );
        assert_eq!(numbers.sent(), [[1, 2], [3, 4]]);
        assert!(!forwarder.is_away());
    }

    /// OneUptime may have what it did not answer for in time. So nothing is sent until it takes
    /// something again, and one batch at most three times.
    #[tokio::test(start_paused = true)]
    async fn while_oneuptime_is_silent_nothing_is_sent() {
        let numbers = Numbers::new(1..=4, is_silent);
        let forwarder = Forwarder::new("numbers", true);
        for tries in 1..=3 {
            assert!(forwarder.forward(&numbers).await.is_err());
            assert_eq!(numbers.sent(), [[1, 2]], "try {tries}");
            for _ in 0..50 {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let still = forwarder.forward(&numbers).await;
                assert_eq!(
                    still,
                    Err("OneUptime still does not answer: numbers wait.".to_string())
                );
            }
            assert!(numbers.sent().is_empty());
            assert!(forwarder.is_away());
            numbers.another_is_taken().await;
        }
        // The third time it was given up. The next one goes, and is not held to account for it.
        assert_eq!(forwarder.kept_count(), 0);
        *numbers.oneuptime.lock() = takes_all;
        assert_eq!(forwarder.forward(&numbers).await, Ok(2));
        assert_eq!(numbers.sent(), [[3, 4]]);
    }

    /// Flows that OneUptime may have are not sent again: they would count twice.
    #[tokio::test(start_paused = true)]
    async fn what_must_not_arrive_twice_is_sent_once() {
        let (logs, _guard) = capture_logs();
        let numbers = Numbers::new(1..=4, is_silent);
        let forwarder = Forwarder::new("numbers", false);
        let lost = "[1, 2] is lost: OneUptime did not answer within 30 seconds.";
        assert_eq!(forwarder.forward(&numbers).await, Err(lost.to_string()));
        assert_eq!(logs.count(lost), 1);
        assert!(forwarder.is_away());
        // The next ones wait for OneUptime to be there again.
        assert!(forwarder.forward(&numbers).await.is_err());
        assert_eq!(numbers.sent(), [[1, 2]]);
        numbers.another_is_taken().await;
        *numbers.oneuptime.lock() = takes_all;
        assert_eq!(forwarder.forward(&numbers).await, Ok(2));
        assert_eq!(numbers.sent(), [[3, 4]]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_oneuptime_that_takes_no_batches_gets_one_after_the_other() {
        let numbers = Numbers::new(1..=4, |batch| match batch {
            [_, _] => Ok(Sent::OneAtATime),
            [2] => Err(answers(StatusCode::SERVICE_UNAVAILABLE)),
            _ => Ok(Sent::Whole),
        });
        let forwarder = Forwarder::new("numbers", true);
        assert!(forwarder.forward(&numbers).await.is_err());
        assert_eq!(numbers.sent(), [vec![1, 2], vec![1], vec![2]]);
        assert_eq!(forwarder.kept_count(), 1);
        *numbers.oneuptime.lock() = takes_all;
        assert_eq!(forwarder.forward(&numbers).await, Ok(3));
        assert_eq!(numbers.sent(), [vec![2], vec![3, 4]]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_oldest_make_room_for_the_newest_and_the_log_says_so_once_a_minute() {
        let mut waiting = Waiting::new(3, |_| 1);
        let mut said = Vec::new();
        for number in 0..10 {
            waiting.push(number);
            said.extend(waiting.drops_to_say("numbers"));
        }
        let line = |dropped: usize| {
            format!("too many numbers waited for OneUptime, so the oldest {dropped} were dropped. This probe holds 3 at most, fewer when they are large.")
        };
        assert_eq!(said, [line(1)]);
        tokio::time::sleep(DROPS_SAID_EVERY).await;
        waiting.push(10);
        assert_eq!(waiting.drops_to_say("numbers"), Some(line(7)));
        assert_eq!(waiting.drops_to_say("numbers"), None);
        assert_eq!(waiting.take(2), [8, 9]);
        assert_eq!(waiting.take(2), [10]);
        assert_eq!(waiting.len(), 0);
    }

    #[test]
    fn what_waits_takes_no_more_memory_than_it_may() {
        let mut waiting = Waiting::new(1000, |megabytes: &usize| megabytes * 1024 * 1024);
        waiting.push(20);
        waiting.push(10);
        assert_eq!(waiting.len(), 2);
        waiting.push(3);
        assert_eq!(waiting.take(9), [10, 3]);
        // What was taken out makes room, and one item is held whatever its size.
        waiting.push(32);
        assert_eq!(waiting.len(), 1);
        waiting.push(40);
        assert_eq!(waiting.take(9), [40]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_probe_that_stops_says_what_is_lost_with_it() {
        let (logs, _guard) = capture_logs();
        let numbers = Numbers::new(1..=5, takes_all);
        let forwarder = Forwarder::new("numbers", true);
        assert_eq!(forwarder.forward(&numbers).await, Ok(5));
        numbers.waiting.lock().push(6);
        forwarder.say_lost_at_the_end(&numbers);
        // OneUptime is there: this one goes with the last forward of another port.
        assert_eq!(numbers.waiting.lock().len(), 1);

        *numbers.oneuptime.lock() = is_unreachable;
        (7..=11).for_each(|number| numbers.waiting.lock().push(number));
        assert!(forwarder.forward(&numbers).await.is_err());
        forwarder.say_lost_at_the_end(&numbers);
        // Two ports that share a receiver say it once.
        forwarder.say_lost_at_the_end(&numbers);
        let lost = "This probe stops while OneUptime does not take numbers: ";
        assert_eq!(logs.count(lost), 1);
        assert_eq!(logs.count(&format!("{lost}6 of them are lost.")), 1);
    }
}
