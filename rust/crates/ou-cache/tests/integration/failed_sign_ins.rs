//! An account's failed sign-ins are counted the same way on one server and on many: the first
//! of a window are recorded one by one, and the rest wait for the account's next entry.

use ou_cache::{
    AtomicCacheBackend, CacheBackend, FailedSignInBound, FailedSignInCount, LocalCacheBackend,
    ValkeyCacheBackend,
};
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const BOUND: FailedSignInBound = FailedSignInBound {
    window: Duration::from_secs(3_600),
    recorded_per_window: 10,
    kept_for: Duration::from_secs(30 * 86_400),
};

/// When the scenes begin, in milliseconds.
const START: i64 = 1_800_000_000_000;

fn count(is_recorded: bool, attempts: u64, first_attempt_at_ms: i64) -> FailedSignInCount {
    FailedSignInCount {
        is_recorded,
        attempts,
        first_attempt_at_ms,
    }
}

async fn failed_sign_ins_are_bounded<C: CacheBackend + AtomicCacheBackend>(
    cache: &C,
) -> TestResult {
    // As Node keys an account's count: under the hash tag of its id.
    let key = format!("audit-log:failed-sign-ins:{{{}}}", Uuid::new_v4());
    for attempt in 0..10 {
        let at = START + attempt * 1_000;
        let counted = cache.count_failed_sign_in(&key, at, &BOUND).await?;
        assert_eq!(counted, count(true, 1, at), "attempt {attempt}");
    }
    // Past the bound: counted for the next entry, from the first of them.
    let eleventh = START + 20_000;
    assert_eq!(
        cache.count_failed_sign_in(&key, eleventh, &BOUND).await?,
        count(false, 1, eleventh)
    );
    assert_eq!(
        cache
            .count_failed_sign_in(&key, START + 30_000, &BOUND)
            .await?,
        count(false, 2, eleventh)
    );
    // The next window: its first entry stands for those and itself.
    let next_window = START + 3_600_000;
    assert_eq!(
        cache
            .count_failed_sign_in(&key, next_window, &BOUND)
            .await?,
        count(true, 3, eleventh)
    );
    assert_eq!(
        cache
            .count_failed_sign_in(&key, next_window + 1, &BOUND)
            .await?,
        count(true, 1, next_window + 1)
    );
    // Forgotten as any key is.
    cache.delete(&key).await?;
    assert_eq!(
        cache.count_failed_sign_in(&key, eleventh, &BOUND).await?,
        count(true, 1, eleventh)
    );
    Ok(())
}

#[tokio::test]
async fn failed_sign_ins_are_bounded_on_one_server() -> TestResult {
    failed_sign_ins_are_bounded(&LocalCacheBackend::new(100)).await
}

#[tokio::test]
async fn a_value_of_another_kind_is_no_count_on_one_server() -> TestResult {
    let cache = LocalCacheBackend::new(100);
    cache
        .set(
            "audit-log:failed-sign-ins:{x}",
            "1 2".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    let counted = cache
        .count_failed_sign_in("audit-log:failed-sign-ins:{x}", START, &BOUND)
        .await;
    assert!(counted.is_err());
    Ok(())
}

#[tokio::test]
async fn failed_sign_ins_are_bounded_on_many_servers() -> TestResult {
    let url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") => {
            return Err("OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1".into());
        }
        _ => {
            println!("skipped: set OU_TEST_VALKEY_URL to run it against a real Valkey");
            return Ok(());
        }
    };
    failed_sign_ins_are_bounded(&ValkeyCacheBackend::connect(&url).await?).await
}
