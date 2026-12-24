//! What makes SIP hold over UDP, which loses a message now and then (RFC 3261, 17): each is sent
//! again until the other side has answered it. Over TCP and TLS nothing is sent twice.

use std::time::Duration;

use tokio::time::{sleep_until, Instant};

/// How long the gateway waits for a telephone system (RFC 3261, 17.1.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SipTimers {
    /// The pause before a message is sent again (T1). Each further one is twice as long.
    pub sends_again_after: Duration,
    /// The longest pause (T2). That of an INVITE has no limit.
    pub longest_pause: Duration,
    /// For how long an answer is waited for (64 times T1).
    pub waits_for: Duration,
}

impl Default for SipTimers {
    fn default() -> Self {
        Self {
            sends_again_after: Duration::from_millis(500),
            longest_pause: Duration::from_secs(4),
            waits_for: Duration::from_secs(32),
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
}
