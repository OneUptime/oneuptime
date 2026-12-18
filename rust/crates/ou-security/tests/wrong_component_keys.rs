//! The wrong-key limit of probes, Runners, AI agents and the probe registration key, as Node's
//! `WrongComponentKeyLimit.ts` keeps it: 10 different wrong keys per 15 minutes per address,
//! 100 per IPv6 `/64`, counted for the one component the key is for, never for the right key,
//! never from a private network address, and failing open.

use async_trait::async_trait;
use ou_security::{
    ComponentKeyKind, DistinctRefusal, InMemoryRateLimitStore, RateLimitStore, RateLimitStoreError,
    WrongComponentKeyLimit, WRONG_AGENT_KEYS_MESSAGE, WRONG_COMPONENT_KEYS_PER_ADDRESS,
    WRONG_PROBE_KEYS_MESSAGE, WRONG_PROBE_REGISTRATION_KEYS_MESSAGE,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROBE: &str = "0b9f3c1e-6a2d-4c8b-9e7f-1a2b3c4d5e6f";
const OTHER_PROBE: &str = "1c8e2d0f-7b3e-4d9c-8f6e-2b3c4d5e6f70";
const CLIENT: &str = "203.0.113.50";

fn limit() -> WrongComponentKeyLimit {
    WrongComponentKeyLimit::new(Arc::new(InMemoryRateLimitStore::new()), "test-signing-key")
}

/// One request for `component`: the count before the lookup, then the count of `key`, which is
/// right when `is_right`, for a component that exists when `exists`. `true` when refused.
async fn refused(
    limit: &WrongComponentKeyLimit,
    kind: ComponentKeyKind,
    client: &str,
    component: &str,
    key: &str,
    is_right: bool,
    exists: bool,
) -> bool {
    let check = match limit.check_before_lookup(kind, client, component).await {
        Ok(check) => check,
        Err(_) => return true,
    };
    limit
        .check_component_key(&check, Some(key), is_right, || async move { exists })
        .await
        .is_some()
}

#[tokio::test]
async fn the_eleventh_different_wrong_key_for_a_probe_is_refused_and_so_is_its_right_key(
) -> TestResult {
    let limit = limit();
    let kind = ComponentKeyKind::Probe;
    for n in 0..WRONG_COMPONENT_KEYS_PER_ADDRESS {
        let key = format!("guess-{n}");
        assert!(!refused(&limit, kind, CLIENT, PROBE, &key, false, true).await);
    }
    // The 11th different wrong key went over: refused, first in its window.
    let check = limit
        .check_before_lookup(kind, CLIENT, PROBE)
        .await
        .map_err(|_| "refused before the 11th key was looked up")?;
    let refusal = limit
        .check_component_key(&check, Some("guess-10"), false, || async { true })
        .await
        .ok_or("the 11th different wrong key was not refused")?;
    assert!(refusal.is_first_refusal_in_window);
    assert!((1..=15 * 60).contains(&refusal.retry_after_seconds));

    // From then on the client is refused before its key is looked up, the right key too.
    let refusal = limit
        .check_before_lookup(kind, CLIENT, PROBE)
        .await
        .err()
        .ok_or("the right key was let through")?;
    assert!(!refusal.is_first_refusal_in_window);

    // Another probe from the same client, and the same probe from another client, are not.
    assert!(!refused(&limit, kind, CLIENT, OTHER_PROBE, "right", true, true).await);
    assert!(!refused(&limit, kind, "198.51.100.9", PROBE, "right", true, true).await);
    // A probe's count is not a Runner's.
    assert!(
        !refused(
            &limit,
            ComponentKeyKind::Agent,
            CLIENT,
            PROBE,
            "x",
            false,
            true
        )
        .await
    );

    // The refusal says what to do, after the time in Retry-After.
    let answer = WrongComponentKeyLimit::refusal_response(kind, &refusal);
    assert_eq!(answer.status(), 429);
    assert!(answer.headers().contains_key("retry-after"));
    assert_eq!(kind.refusal_message(), WRONG_PROBE_KEYS_MESSAGE);
    assert_eq!(
        ComponentKeyKind::Agent.refusal_message(),
        WRONG_AGENT_KEYS_MESSAGE
    );
    Ok(())
}

#[tokio::test]
async fn an_old_key_sent_again_and_again_and_the_right_key_are_never_refused() {
    let limit = limit();
    let kind = ComponentKeyKind::Agent;
    // A Runner that still holds the key from before a reset sends that one key.
    for _ in 0..50 {
        assert!(!refused(&limit, kind, CLIENT, PROBE, "the-old-key", false, true).await);
    }
    // Nine more different wrong keys, and the right key any number of times: still let in.
    for n in 0..9 {
        let key = format!("guess-{n}");
        assert!(!refused(&limit, kind, CLIENT, PROBE, &key, false, true).await);
    }
    for _ in 0..50 {
        assert!(!refused(&limit, kind, CLIENT, PROBE, "the-right-key", true, true).await);
    }
}

#[tokio::test]
async fn nothing_is_counted_for_a_component_there_is_not_a_shipped_key_or_a_private_address(
) -> TestResult {
    let limit = limit();
    let kind = ComponentKeyKind::Probe;
    let asked = Arc::new(AtomicUsize::new(0));

    // An id nothing has: never let in, so nothing is kept for it.
    for n in 0..30 {
        let check = limit
            .check_before_lookup(kind, CLIENT, PROBE)
            .await
            .map_err(|_| "refused for keys of a probe there is not")?;
        let asked = Arc::clone(&asked);
        let key = format!("guess-{n}");
        let refusal = limit
            .check_component_key(&check, Some(&key), false, || async move {
                asked.fetch_add(1, Ordering::SeqCst);
                false
            })
            .await;
        assert!(refusal.is_none());
    }
    assert_eq!(asked.load(Ordering::SeqCst), 30);

    // A key the repository ships, or one that is not text, is refused before it is compared:
    // never counted, and whether the probe exists is not asked.
    for key in [
        Some("secret"),
        Some("please-change-this-to-random-value"),
        None,
    ] {
        for _ in 0..20 {
            let check = limit
                .check_before_lookup(kind, CLIENT, OTHER_PROBE)
                .await
                .map_err(|_| "refused for shipped keys")?;
            let asked = Arc::clone(&asked);
            let refusal = limit
                .check_component_key(&check, key, false, || async move {
                    asked.fetch_add(1, Ordering::SeqCst);
                    true
                })
                .await;
            assert!(refusal.is_none());
        }
    }
    assert_eq!(asked.load(Ordering::SeqCst), 30);

    // A private network address is compared as it always was: never counted or refused.
    for client in [
        "10.0.0.7",
        "172.20.1.2",
        "192.168.1.9",
        "127.0.0.1",
        "fd00::1",
    ] {
        for n in 0..30 {
            let key = format!("guess-{n}");
            assert!(!refused(&limit, kind, client, PROBE, &key, false, true).await);
        }
        let check = limit
            .check_before_lookup(kind, client, PROBE)
            .await
            .map_err(|_| "a private address was refused")?;
        assert!(!check.is_counted());
    }

    // Text that is no id can let nothing in.
    let check = limit
        .check_before_lookup(kind, CLIENT, "probe-7")
        .await
        .map_err(|_| "refused for an id that is none")?;
    assert!(!check.is_counted());
    Ok(())
}

#[tokio::test]
async fn every_spelling_of_one_id_is_one_component() -> TestResult {
    let limit = limit();
    let kind = ComponentKeyKind::Agent;
    let spellings = [
        PROBE.to_string(),
        PROBE.to_uppercase(),
        format!("{{{PROBE}}}"),
        PROBE.replace('-', ""),
        format!("  {}  ", PROBE.to_uppercase()),
    ];
    for (n, spelling) in spellings.iter().cycle().take(10).enumerate() {
        let key = format!("guess-{n}");
        assert!(!refused(&limit, kind, CLIENT, spelling, &key, false, true).await);
    }
    assert!(
        refused(
            &limit,
            kind,
            CLIENT,
            &PROBE.to_uppercase(),
            "guess-10",
            false,
            true
        )
        .await
    );
    assert_eq!(
        WrongComponentKeyLimit::canonical_id("{0B9F3C1E6A2D4C8B9E7F1A2B3C4D5E6F}").as_deref(),
        Some(PROBE)
    );
    let too_long = "a".repeat(65);
    for not_an_id in [
        "",
        "probe",
        "0b9f3c1e-6a2d-4c8b-9e7f-1a2b3c4d5e6",
        too_long.as_str(),
    ] {
        assert_eq!(WrongComponentKeyLimit::canonical_id(not_an_id), None);
    }
    Ok(())
}

#[tokio::test]
async fn the_addresses_of_one_ipv6_network_share_a_hundred_wrong_keys() -> TestResult {
    let limit = limit();
    let kind = ComponentKeyKind::Probe;
    for host in 1..=10 {
        let client = format!("2001:db8:abcd:1::{host:x}");
        for n in 0..10 {
            let key = format!("h{host}-k{n}");
            assert!(!refused(&limit, kind, &client, PROBE, &key, false, true).await);
        }
    }
    let check = limit
        .check_before_lookup(kind, "2001:db8:abcd:1::ff", PROBE)
        .await
        .map_err(|_| "refused before the 101st key")?;
    let refusal = limit
        .check_component_key(&check, Some("the-101st"), false, || async { true })
        .await
        .ok_or("the network's 101st different wrong key was not refused")?;
    assert_eq!(
        refusal.ipv6_network_64.as_deref(),
        Some("2001:db8:abcd:1::/64")
    );
    // Another address of that network is refused too; another network is not.
    assert!(limit
        .check_before_lookup(kind, "2001:db8:abcd:1::fe", PROBE)
        .await
        .is_err());
    assert!(
        !refused(
            &limit,
            kind,
            "2001:db8:abcd:2::1",
            PROBE,
            "right",
            true,
            true
        )
        .await
    );
    Ok(())
}

#[tokio::test]
async fn the_registration_key_is_counted_for_the_client_alone() -> TestResult {
    let limit = limit();
    for n in 0..WRONG_COMPONENT_KEYS_PER_ADDRESS {
        let key = format!("guess-{n}");
        assert!(limit
            .check_registration_key(CLIENT, Some(&key), false)
            .await
            .is_none());
    }
    let refusal = limit
        .check_registration_key(CLIENT, Some("guess-10"), false)
        .await
        .ok_or("the 11th different wrong registration key was not refused")?;
    assert!(refusal.is_first_refusal_in_window);
    // The right key is refused now too, until the window ends.
    assert!(limit
        .check_registration_key(CLIENT, Some("the-right-key"), true)
        .await
        .is_some());
    // Others are not, nor a private network address, nor a shipped key.
    assert!(limit
        .check_registration_key("198.51.100.9", Some("the-right-key"), true)
        .await
        .is_none());
    for n in 0..20 {
        let key = format!("guess-{n}");
        assert!(limit
            .check_registration_key("10.1.2.3", Some(&key), false)
            .await
            .is_none());
    }
    let other = "198.51.100.10";
    for _ in 0..20 {
        assert!(limit
            .check_registration_key(other, Some("secret"), false)
            .await
            .is_none());
    }
    assert_eq!(
        ComponentKeyKind::ProbeRegistration.refusal_message(),
        WRONG_PROBE_REGISTRATION_KEYS_MESSAGE
    );
    Ok(())
}

/// What the counter keeps of a wrong key is Node's digest of it: an HMAC-SHA256 of
/// `<kind>\n<component>\n<key>` under `HMAC-SHA256(token signing key, label)`, so Node's
/// servers and these count one wrong key as one.
#[test]
fn a_wrong_key_is_kept_as_nodes_digest_of_it() {
    let limit = limit();
    assert_eq!(
        limit.digest_of(ComponentKeyKind::Probe, PROBE, "wrong-key"),
        "f4224a023566a247a58d58aa6086d4bf2826747da9fd42ff62a5ad86990a12a5"
    );
    assert_eq!(
        limit.digest_of(ComponentKeyKind::Agent, PROBE, "wrong-key"),
        "75d6a1adbcddeea5ec2f3ae186b0422633b158ca66bcd9cf11f98cba0db311ac"
    );
    assert_eq!(
        limit.digest_of(ComponentKeyKind::ProbeRegistration, "", "wrong-key"),
        "07b10e47e9a69dad18611f0e6ec69755239b05d28b6179dbe1c1469240c8f8c8"
    );
}

/// A store that never answers, or that fails.
#[derive(Debug)]
struct BrokenStore {
    silent: bool,
}

#[async_trait]
impl RateLimitStore for BrokenStore {
    fn now_ms(&self) -> u64 {
        1_700_000_000_000
    }
    async fn get_count(&self, _: &str) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".into()))
    }
    async fn increment_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".into()))
    }
    async fn decrement_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".into()))
    }
    async fn check_and_add_distinct(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: u64,
        _: u64,
        _: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        if self.silent {
            std::future::pending::<()>().await;
        }
        Err(RateLimitStoreError::Unavailable("down".into()))
    }
    async fn claim_once(&self, _: &str, _: &str, _: u64) -> Result<bool, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".into()))
    }
}

/// With the counter away, every key is compared as it always was: nothing is refused, and
/// nothing is read to count a wrong key.
#[tokio::test]
async fn with_the_counter_away_keys_are_compared_as_always() -> TestResult {
    for silent in [false, true] {
        let limit = WrongComponentKeyLimit::new(Arc::new(BrokenStore { silent }), "k")
            .with_count_timeout(Duration::from_millis(20));
        let asked = Arc::new(AtomicUsize::new(0));
        for n in 0..15 {
            let check = limit
                .check_before_lookup(ComponentKeyKind::Agent, CLIENT, PROBE)
                .await
                .map_err(|_| "refused with the counter away")?;
            assert!(!check.is_counted());
            let asked = Arc::clone(&asked);
            let key = format!("guess-{n}");
            let refusal = limit
                .check_component_key(&check, Some(&key), false, || async move {
                    asked.fetch_add(1, Ordering::SeqCst);
                    true
                })
                .await;
            assert!(refusal.is_none());
            assert!(limit
                .check_registration_key(CLIENT, Some(&key), false)
                .await
                .is_none());
        }
        assert_eq!(asked.load(Ordering::SeqCst), 0);
    }
    Ok(())
}
