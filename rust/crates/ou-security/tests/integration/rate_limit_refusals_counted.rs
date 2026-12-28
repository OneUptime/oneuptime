//! Each request a client's rate limit refuses is counted in `oneuptime.rate_limit.rejected.count`
//! as Node's `ClientRateLimitCounter` counted it: by the limit's scope, in Node's words, and the
//! count that refused it (the client's address, its IPv6 `/64`, or a fixed count); and a store
//! that does not answer in `oneuptime.rate_limit.unavailable.count`. The counters are this
//! process's, and nextest runs each test in a process of its own.

use async_trait::async_trait;
use ou_runtime::app_metrics::access::{RATE_LIMIT_REJECTED_COUNT, RATE_LIMIT_UNAVAILABLE_COUNT};
use ou_security::{
    count_client_request, ClientCounterSpec, DistinctRefusal, FixedCounterSpec,
    IdentityRateLimitScope, InMemoryRateLimitStore, RateLimitStore, RateLimitStoreError,
    WrongKeyLimit, WrongKeyLimitSpec,
};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn refused(scope: &str, granularity: &str) -> f64 {
    RATE_LIMIT_REJECTED_COUNT.sum_of(&[
        ("rate_limit.scope", scope),
        ("rate_limit.granularity", granularity),
    ])
}

fn per_client(limit: u64, network_limit: Option<u64>) -> ClientCounterSpec<IdentityRateLimitScope> {
    ClientCounterSpec {
        scope: IdentityRateLimitScope::Ip,
        limit,
        ipv6_network_limit: network_limit,
        key_prefix: "test:rl:".to_string(),
        window_index: 1,
    }
}

#[derive(Debug)]
struct Down;

#[async_trait]
impl RateLimitStore for Down {
    fn now_ms(&self) -> u64 {
        1_700_000_000_000
    }
    async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".to_string()))
    }
    async fn increment_by(
        &self,
        _key: &str,
        _delta: u64,
        _ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".to_string()))
    }
    async fn decrement_by(
        &self,
        _key: &str,
        _delta: u64,
        _ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".to_string()))
    }
    async fn check_and_add_distinct(
        &self,
        _address_key: &str,
        _network_key: Option<&str>,
        _value: Option<&str>,
        _address_limit: u64,
        _network_limit: u64,
        _ttl_seconds: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".to_string()))
    }
    async fn claim_once(
        &self,
        _key: &str,
        _value: &str,
        _ttl_seconds: u64,
    ) -> Result<bool, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".to_string()))
    }
}

#[tokio::test]
async fn each_refusal_is_counted_by_its_scope_and_the_count_that_refused_it() -> TestResult {
    let store = InMemoryRateLimitStore::new();

    // The client's address over its limit.
    let address = [per_client(1, None)];
    assert!(
        count_client_request(&store, "198.51.100.7", 60, &[], &address)
            .await?
            .is_none()
    );
    assert!(
        count_client_request(&store, "198.51.100.7", 60, &[], &address)
            .await?
            .is_some()
    );
    assert_eq!(refused("ip", "address"), 1.0);

    // Two addresses of one IPv6 /64, the network over its limit.
    let network = [per_client(100, Some(1))];
    assert!(
        count_client_request(&store, "2001:db8::1", 60, &[], &network)
            .await?
            .is_none()
    );
    assert!(
        count_client_request(&store, "2001:db8::2", 60, &[], &network)
            .await?
            .is_some()
    );
    assert_eq!(refused("ip", "ipv6_network"), 1.0);

    // A fixed count, named as the limiter names it.
    let fixed = [FixedCounterSpec {
        scope: "custom-domain-allowed",
        key: "test:rl:fixed:1".to_string(),
        limit: 1,
    }];
    assert!(count_client_request(&store, "", 60, &fixed, &[])
        .await?
        .is_none());
    assert!(count_client_request(&store, "", 60, &fixed, &[])
        .await?
        .is_some());
    assert_eq!(refused("custom-domain-allowed", "fixed"), 1.0);

    // Nothing refused is counted as unavailable.
    assert_eq!(RATE_LIMIT_UNAVAILABLE_COUNT.sum_of(&[]), 0.0);
    Ok(())
}

#[tokio::test]
async fn a_store_that_does_not_answer_is_counted_as_unavailable() -> TestResult {
    let refusal =
        count_client_request(&Down, "198.51.100.7", 60, &[], &[per_client(1, None)]).await;
    assert!(refusal.is_err());
    assert_eq!(RATE_LIMIT_UNAVAILABLE_COUNT.sum_of(&[]), 1.0);
    assert_eq!(refused("ip", "address"), 0.0);
    Ok(())
}

fn wrong_keys(store: Arc<dyn RateLimitStore>) -> WrongKeyLimit {
    WrongKeyLimit::new(
        WrongKeyLimitSpec {
            scope: "wrong cluster key",
            log_source: "ClusterKeyAuthorization",
            counted_keys: "different wrong cluster keys",
            key_prefix: "test:wrong-keys:",
            per_address: 1,
            window_seconds: 60,
            count_failed_message: "the wrong cluster keys could not be counted",
        },
        store,
    )
}

#[tokio::test]
async fn each_client_sending_too_many_wrong_keys_is_counted_by_the_limits_words() -> TestResult {
    let limit = wrong_keys(Arc::new(InMemoryRateLimitStore::new()));
    assert!(limit
        .check("198.51.100.7", Some("first"), None)
        .await
        .is_none());
    assert!(limit
        .check("198.51.100.7", Some("second"), None)
        .await
        .is_some());
    assert_eq!(refused("wrong cluster key", "address"), 1.0);

    // A counter that does not answer lets the key be compared, and is counted.
    let down = wrong_keys(Arc::new(Down));
    assert!(down
        .check("198.51.100.7", Some("third"), None)
        .await
        .is_none());
    assert_eq!(RATE_LIMIT_UNAVAILABLE_COUNT.sum_of(&[]), 1.0);
    Ok(())
}
