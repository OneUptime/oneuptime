//! What makes SIP hold over UDP, which loses a message now and then (RFC 3261, 17): each is sent
//! again until the other side has answered it, and a request that comes again gets the answer it
//! had. Over TCP and TLS nothing is sent twice.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::{sleep_until, Instant};

use crate::sip_message::SipMessage;

/// How long the gateway waits for a telephone system (RFC 3261, 17.1.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SipTimers {
    /// The pause before a message is sent again (T1). Each further one is twice as long.
    pub sends_again_after: Duration,
    /// The longest pause (T2). That of an INVITE has no limit.
    pub longest_pause: Duration,
    /// For how long an answer is waited for (64 times T1).
    pub waits_for: Duration,
    /// How often something is sent over the connection of a call, which others may take for unused
    /// and close (RFC 5626, 3.5.1).
    pub keeps_open_every: Duration,
    /// For how long nobody may be heard in a conversation.
    pub silent_for: Duration,
}

impl Default for SipTimers {
    fn default() -> Self {
        Self {
            sends_again_after: Duration::from_millis(500),
            longest_pause: Duration::from_secs(4),
            waits_for: Duration::from_secs(32),
            keeps_open_every: Duration::from_secs(30),
            silent_for: Duration::from_secs(5 * 60),
        }
    }
}

/// When a message that was sent just now is sent again.
#[derive(Debug)]
pub(crate) struct Repeats {
    pause: Duration,
    longest_pause: Duration,
    next: Option<Instant>,
    /// When nobody waits for the answer any more.
    ends_at: Instant,
}

impl Repeats {
    /// Those of an INVITE.
    pub(crate) fn of_invite(timers: &SipTimers, is_udp: bool) -> Self {
        Self::new(timers, is_udp, Duration::MAX)
    }

    /// Those of any other message.
    pub(crate) fn of_message(timers: &SipTimers, is_udp: bool) -> Self {
        Self::new(timers, is_udp, timers.longest_pause)
    }

    fn new(timers: &SipTimers, is_udp: bool, longest_pause: Duration) -> Self {
        let (now, pause) = (Instant::now(), timers.sends_again_after);
        Self {
            pause,
            longest_pause,
            next: is_udp.then(|| now + pause),
            ends_at: now + timers.waits_for,
        }
    }

    /// The other side has answered: the message is not sent again.
    pub(crate) fn stop(&mut self) {
        self.next = None;
    }

    /// Waits until the message is to be sent again, for ever when it is not.
    pub(crate) async fn due(&mut self) {
        let Some(at) = self.next else {
            return std::future::pending().await;
        };
        sleep_until(at).await;
        self.pause = self.pause.saturating_mul(2).min(self.longest_pause);
        self.next = at
            .checked_add(self.pause)
            .filter(|next| *next < self.ends_at);
    }
}

/// What tells one request from another: a repeated one has it too (RFC 3261, 17.2.3).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct RequestId(Arc<str>);

impl RequestId {
    pub(crate) fn of(request: &SipMessage) -> Self {
        let part = |name: &str| request.header(name).unwrap_or_default();
        // Without what was noted in it on its arrival: it may come from another port again.
        let is_noted = |part: &&str| {
            let name = part.trim().split('=').next().unwrap_or_default();
            name.eq_ignore_ascii_case("received") || name.eq_ignore_ascii_case("rport")
        };
        let via: Vec<&str> = part("via").split(';').filter(|it| !is_noted(it)).collect();
        let id = [&via.join(";"), part("call-id"), part("cseq")].join("\n");
        Self(id.into())
    }
}

/// How many answers are kept at most, and how many bytes they have with what tells their requests
/// apart. Each may be as long as a message.
const MOST_ANSWERS: usize = 10_000;
const MOST_BYTES: usize = 32 * 1024 * 1024;

/// The answers given lately, for the requests that come again.
#[derive(Debug)]
pub(crate) struct AnswersGiven {
    keeps_for: Duration,
    kept: Mutex<Kept>,
}

#[derive(Debug, Default)]
struct Kept {
    answers: HashMap<RequestId, Arc<[u8]>>,
    since: VecDeque<(Instant, RequestId)>,
    bytes: usize,
}

impl Kept {
    fn remove(&mut self, request: &RequestId) {
        if let Some(answer) = self.answers.remove(request) {
            self.bytes -= request.0.len() + answer.len();
        }
    }
}

impl AnswersGiven {
    pub(crate) fn new(timers: &SipTimers) -> Self {
        Self {
            keeps_for: timers.waits_for,
            kept: Mutex::default(),
        }
    }

    /// Those that are not too old.
    fn kept(&self) -> MutexGuard<'_, Kept> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        while let Some((since, request)) = kept.since.front().cloned() {
            let has_room = kept.since.len() <= MOST_ANSWERS && kept.bytes <= MOST_BYTES;
            if since.elapsed() < self.keeps_for && has_room {
                break;
            }
            kept.since.pop_front();
            kept.remove(&request);
        }
        kept
    }

    /// The answer `request` has had.
    pub(crate) fn to(&self, request: &RequestId) -> Option<Arc<[u8]>> {
        self.kept().answers.get(request).cloned()
    }

    pub(crate) fn keep(&self, request: &RequestId, answer: &[u8]) {
        let mut kept = self.kept();
        if !kept.answers.contains_key(request) {
            kept.since.push_back((Instant::now(), request.clone()));
        }
        kept.remove(request);
        kept.bytes += request.0.len() + answer.len();
        kept.answers.insert(request.clone(), Arc::from(answer));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::sleep;

    /// When a message is sent again within two minutes, in milliseconds.
    async fn times(mut repeats: Repeats) -> Vec<u128> {
        let start = Instant::now();
        let mut times = Vec::new();
        let give_up = sleep(Duration::from_secs(120));
        tokio::pin!(give_up);
        loop {
            tokio::select! {
                () = &mut give_up => return times,
                () = repeats.due() => times.push(start.elapsed().as_millis()),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_pause_doubles_and_that_of_an_invite_without_a_limit() {
        let timers = SipTimers::default();
        assert_eq!(
            times(Repeats::of_invite(&timers, true)).await,
            [500, 1500, 3500, 7500, 15_500, 31_500]
        );
        assert_eq!(
            times(Repeats::of_message(&timers, true)).await,
            [500, 1500, 3500, 7500, 11_500, 15_500, 19_500, 23_500, 27_500, 31_500]
        );
        // Over TCP and TLS, and once it is answered.
        assert_eq!(times(Repeats::of_invite(&timers, false)).await, [0; 0]);
        let mut answered = Repeats::of_message(&timers, true);
        answered.stop();
        assert_eq!(times(answered).await, [0; 0]);
    }

    fn request(number: usize) -> RequestId {
        RequestId(format!("{number} BYE").into())
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_has_the_answer_it_had_for_as_long_as_it_may_come_again() {
        let given = AnswersGiven::new(&SipTimers::default());
        given.keep(&request(1), b"200 OK");
        sleep(Duration::from_secs(31)).await;
        assert_eq!(given.to(&request(1)).as_deref(), Some(&b"200 OK"[..]));
        assert_eq!(given.to(&request(2)), None);
        sleep(Duration::from_secs(1)).await;
        assert_eq!(given.to(&request(1)), None);
    }

    #[tokio::test(start_paused = true)]
    async fn long_answers_give_way_sooner() {
        let given = AnswersGiven::new(&SipTimers::default());
        let long = vec![b' '; 1024 * 1024];
        for number in 0..100 {
            given.keep(&request(number), &long);
        }
        let kept = (0..100).filter(|number| given.to(&request(*number)).is_some());
        assert!(kept.count() <= 32);
        assert!(given.to(&request(99)).is_some());

        // Short ones have their place again.
        for number in 100..100 + 1_000 {
            given.keep(&request(number), b"200 OK");
        }
        sleep(Duration::from_secs(31)).await;
        assert!((100..100 + 1_000).all(|number| given.to(&request(number)).is_some()));
    }

    #[tokio::test(start_paused = true)]
    async fn the_oldest_answers_give_way_to_new_ones() {
        let given = AnswersGiven::new(&SipTimers::default());
        for number in 0..=MOST_ANSWERS {
            given.keep(&request(number), b"200 OK");
        }
        assert_eq!(given.to(&request(0)), None);
        assert!(given.to(&request(1)).is_some());
        assert!(given.to(&request(MOST_ANSWERS)).is_some());
    }
}
