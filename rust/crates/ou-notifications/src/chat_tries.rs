//! How often Slack and Microsoft Teams are asked again what they could not take for the moment,
//! and how long that is waited for.

use chrono::Utc;
use ou_http_kit::client::{backoff_delay, parse_retry_after};
use ou_runtime::job_places::WaitsOutside;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::StatusCode;
use std::time::Duration;

/// How many times a request is sent again: a service that restarts is back by the last.
pub(crate) const RETRIES: usize = 3;

/// The least that is waited before the first of them, twice as much before each next one, when
/// the service does not say how long.
pub(crate) const FIRST_WAIT: Duration = Duration::from_secs(1);

/// The most that is waited at once, also when the service asks for more: Slack counts what a
/// workspace is asked for by the minute.
pub(crate) const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// The least a `Retry-After` is waited, as "0" would spend every retry at once.
const LEAST_ASKED_WAIT: Duration = Duration::from_secs(1);

/// Whether the same request may be taken in a moment.
pub(crate) fn may_be_taken_later(status: StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 425 | 429 | 500..=599)
}

/// How often a client asks again, and the least and the most it waits before that.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tries {
    pub(crate) retries: usize,
    pub(crate) first_wait: Duration,
    pub(crate) longest_wait: Duration,
}

impl Tries {
    /// Whether a request that was not taken is sent again, once that was waited for. `answer` is
    /// what the headers of the answer were, where there was one.
    pub(crate) async fn waits_for_next(
        self,
        attempt: &mut usize,
        answer: Option<&HeaderMap>,
    ) -> bool {
        if *attempt >= self.retries {
            return false;
        }
        let wait = self.wait_before_next(*attempt, answer);
        *attempt += 1;
        if !wait.is_zero() {
            tokio::time::sleep(wait).outside().await;
        }
        true
    }

    /// As long as the service asks, else longer each time.
    fn wait_before_next(self, attempt: usize, answer: Option<&HeaderMap>) -> Duration {
        let asked = answer
            .and_then(|headers| headers.get(RETRY_AFTER))
            .and_then(|value| value.to_str().ok())
            .and_then(|value| parse_retry_after(value, Utc::now(), self.longest_wait));
        if let Some(asked) = asked {
            return asked.max(LEAST_ASKED_WAIT).min(self.longest_wait);
        }
        let least = backoff_delay(self.first_wait, self.longest_wait, attempt as u32);
        // Up to twice as long, at random: what failed together is not all sent again together.
        (least + least.mul_f64(rand::random())).min(self.longest_wait)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    /// The waits before the three retries, when the answer to each try before has this
    /// `Retry-After`.
    fn waits(asked: Option<&str>) -> Result<Vec<Duration>, reqwest::header::InvalidHeaderValue> {
        let tries = Tries {
            retries: RETRIES,
            first_wait: FIRST_WAIT,
            longest_wait: LONGEST_WAIT,
        };
        let mut headers = HeaderMap::new();
        if let Some(asked) = asked {
            headers.insert(RETRY_AFTER, HeaderValue::from_str(asked)?);
        }
        let wait = |attempt| tries.wait_before_next(attempt, Some(&headers));
        Ok((0..RETRIES).map(wait).collect())
    }

    #[test]
    fn a_service_is_asked_again_when_it_wants_to_be_else_later_each_time(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for unsaid in [None, Some("soon")] {
            for (wait, least) in waits(unsaid)?.into_iter().zip([1, 2, 4]) {
                let least = Duration::from_secs(least);
                assert!((least..=least * 2).contains(&wait), "{unsaid:?}: {wait:?}");
            }
        }
        for (asked, seconds) in [("7", 7), ("0", 1), ("3600", 60)] {
            let wait = Duration::from_secs(seconds);
            assert_eq!(waits(Some(asked))?, [wait; RETRIES], "{asked}");
        }
        let in_half_a_minute = Utc::now() + chrono::Duration::seconds(30);
        for wait in waits(Some(&in_half_a_minute.to_rfc2822()))? {
            assert!((25..=30).contains(&wait.as_secs()), "{wait:?}");
        }
        Ok(())
    }
}
