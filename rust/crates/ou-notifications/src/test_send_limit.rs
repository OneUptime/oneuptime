//! How many tests one person may send in an hour.
//!
//! A test makes a phone ring and costs what a real message costs, and whoever sends one picks the
//! phone. So the tests that one person sends are counted together, wherever they send them from:
//! test pages, fire drills (one for each policy that is tested), and the test SMS messages and
//! calls of a project's or of the server's settings. The limit is always on. A real page is no
//! test, and nobody asks here about one.

use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheError};
use std::time::Duration;

/// The most tests one person may send in an hour: as many as a project may send test pages, so that
/// whoever may start a fire drill of so many policies still can.
pub const MOST_TESTS_AN_HOUR: u64 = 20;

/// What a test SMS or call is refused with while nobody can say how many went out before it: a test
/// is never worth a phone that does not stop ringing.
pub const TESTS_CANNOT_BE_COUNTED: &str =
    "Tests can't be sent right now, because OneUptime can't check how often they are sent. Try again in a minute.";

const NAMESPACE: &str = "test-sends-of-person";
const HOUR_IN_SECONDS: i64 = 3_600;

/// Counts `tests` more that `person` is about to send, on all the servers that share `cache`. Where
/// they would be more than one person may send, none of them is counted, and the answer is what to
/// refuse them with.
pub async fn count_tests(
    cache: &dyn AtomicCacheBackend,
    person: &str,
    tests: u64,
    now: DateTime<Utc>,
) -> Result<Option<String>, CacheError> {
    let now = now.timestamp();
    let hour = now.div_euclid(HOUR_IN_SECONDS);
    let counted = cache
        .increment_if_below(
            &format!("{NAMESPACE}-{}:{hour}", person.to_lowercase()),
            tests,
            MOST_TESTS_AN_HOUR,
            Duration::from_secs(HOUR_IN_SECONDS.unsigned_abs()),
        )
        .await?;
    let left = HOUR_IN_SECONDS - now.rem_euclid(HOUR_IN_SECONDS);
    Ok(counted.is_none().then(|| too_many_tests(left)))
}

/// As if `person` had sent `tests` this hour, and in the next one in case it begins while a test
/// runs.
#[cfg(any(test, feature = "testkit"))]
pub async fn count_tests_sent_before(
    cache: &dyn AtomicCacheBackend,
    person: &str,
    tests: u64,
) -> Result<(), CacheError> {
    let now = Utc::now();
    for at in [now, now + chrono::Duration::hours(1)] {
        count_tests(cache, person, tests, at).await?;
    }
    Ok(())
}

/// What a test is refused with, `seconds` before the next one may be sent.
fn too_many_tests(seconds: i64) -> String {
    let minutes = seconds.unsigned_abs().div_ceil(60);
    let minutes = match minutes {
        1 => "1 minute".to_owned(),
        more => format!("{more} minutes"),
    };
    format!("One person may send up to {MOST_TESTS_AN_HOUR} tests an hour: test pages, fire drills, test SMS messages and test calls. Try again in {minutes}.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const ADA: &str = "0B0D3BB2-6C8C-4F3B-9A0E-5A8F0C6F8A01";
    const BOB: &str = "0b0d3bb2-6c8c-4f3b-9a0e-5a8f0c6f8a02";

    fn at(time: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(time)?.to_utc())
    }

    /// Twenty go out, of one person, however they are spread and however their id is written. The
    /// next is told when to come back, another person's are their own, and the next hour begins anew.
    #[tokio::test]
    async fn a_person_sends_twenty_tests_an_hour() -> TestResult {
        let cache = LocalCacheBackend::new(16);
        let now = at("2026-12-29T14:47:30Z")?;
        assert_eq!(count_tests(&cache, ADA, 15, now).await?, None);
        for _ in 0..5 {
            assert_eq!(
                count_tests(&cache, &ADA.to_lowercase(), 1, now).await?,
                None
            );
        }
        assert_eq!(
            count_tests(&cache, ADA, 1, now).await?.as_deref(),
            Some("One person may send up to 20 tests an hour: test pages, fire drills, test SMS messages and test calls. Try again in 13 minutes.")
        );
        assert_eq!(count_tests(&cache, BOB, 1, now).await?, None);
        assert_eq!(
            count_tests(&cache, ADA, 1, at("2026-12-29T15:00:00Z")?).await?,
            None
        );
        Ok(())
    }

    /// A fire drill of more policies than are left is refused whole, and what is left can still be
    /// sent.
    #[tokio::test]
    async fn tests_that_are_refused_are_not_counted() -> TestResult {
        let cache = LocalCacheBackend::new(16);
        let now = at("2026-12-29T14:59:20Z")?;
        assert_eq!(count_tests(&cache, ADA, 18, now).await?, None);
        let refused = count_tests(&cache, ADA, 3, now).await?;
        assert!(refused.is_some_and(|why| why.ends_with("Try again in 1 minute.")));
        assert_eq!(count_tests(&cache, ADA, 2, now).await?, None);
        assert!(count_tests(&cache, ADA, 1, now).await?.is_some());
        Ok(())
    }

    /// Servers that cannot count say so, and never that a test may go out.
    #[tokio::test]
    async fn tests_that_cannot_be_counted_are_an_error() -> TestResult {
        let cache = ou_cache::testing::ValkeyAway;
        let now = at("2026-12-29T14:00:00Z")?;
        assert!(count_tests(&cache, ADA, 1, now).await.is_err());
        Ok(())
    }
}
