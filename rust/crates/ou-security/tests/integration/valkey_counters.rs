//! The rate-limit store on a real Valkey, from `OU_TEST_VALKEY_URL` (e.g.
//! `redis://127.0.0.1:6379`): its keys are Node's, so Node's replicas and these count
//! under one key together. Each counter is an integer string (`ClientRateLimitCounter`'s
//! `INCR`), each set of different values a set (`DIFFERENT_VALUES_SCRIPT`), each claim
//! `SET NX EX` (`GlobalCache.setStringIfNotExists`); keys Node's commands wrote are read
//! and counted on as they are.
//!
//! Without a Valkey each test says it skipped and passes, unless
//! `OU_TEST_REQUIRE_SERVICES=1`, which makes it fail instead. Every key is under a prefix
//! of the test's own, unique per run, and has an expiry.

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::middleware::from_fn;
use axum::routing::post;
use axum::Router;
use fred::clients::Client;
use fred::prelude::{ClientLike, Expiration, KeysInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_security::{
    CacheRateLimitStore, Clock, DistinctRefusal, ManualClock, RateLimitStore, RateLimitStoreError,
    SlackAuthorization,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A store on Valkey, Valkey's client for a look at its keys, and the test's key prefix;
/// `None` (after saying so) when there is no Valkey to use.
async fn on_valkey(
    test: &str,
) -> Result<Option<(CacheRateLimitStore, Client, String)>, Box<dyn std::error::Error>> {
    let url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") => {
            return Err(format!(
                "{test}: OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1"
            )
            .into())
        }
        _ => {
            println!("skipped {test}: set OU_TEST_VALKEY_URL to run it against a real Valkey");
            return Ok(None);
        }
    };
    let backend = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let client = backend.client().clone();
    // Built from the backend as a cache alone, it counts on Valkey all the same.
    let cache: Arc<dyn CacheBackend> = backend.clone();
    assert!(format!("{:?}", CacheRateLimitStore::from_cache(cache)).contains("on_valkey: true"));
    let store = CacheRateLimitStore::new(backend);
    assert!(format!("{store:?}").contains("on_valkey: true"));
    Ok(Some((
        store,
        client,
        format!("ou-security-test:{}:{test}:", Uuid::new_v4()),
    )))
}

/// A command fred has no typed call for here.
async fn command<R: fred::types::FromValue>(
    valkey: &Client,
    name: &'static str,
    args: Vec<String>,
) -> Result<R, Box<dyn std::error::Error>> {
    Ok(valkey
        .custom(
            CustomCommand::new_static(name, ClusterHash::FirstKey, false),
            args,
        )
        .await?)
}

async fn type_of(valkey: &Client, key: &str) -> Result<String, Box<dyn std::error::Error>> {
    command(valkey, "TYPE", vec![key.to_string()]).await
}

async fn members(valkey: &Client, key: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut members: Vec<String> = command(valkey, "SMEMBERS", vec![key.to_string()]).await?;
    members.sort();
    Ok(members)
}

/// Whether `result` is the store's error with Node's `message`.
fn is_unavailable<T>(result: &Result<T, RateLimitStoreError>, message: &str) -> bool {
    matches!(result, Err(RateLimitStoreError::Unavailable(said)) if said == message)
}

#[tokio::test]
async fn a_counter_is_an_integer_that_expires_from_its_first_count() -> TestResult {
    let Some((store, valkey, prefix)) = on_valkey("counter").await? else {
        return Ok(());
    };
    let key = format!("{prefix}counter");
    assert_eq!(store.get_count(&key).await?, 0);
    assert_eq!(store.increment_by(&key, 1, 60).await?, 1);
    assert_eq!(type_of(&valkey, &key).await?, "string");
    let held: Option<String> = valkey.get(&key).await?;
    assert_eq!(held.as_deref(), Some("1"));
    let ttl: i64 = valkey.ttl(&key).await?;
    assert!((55..=60).contains(&ttl), "{ttl}");

    // Later counts leave the window's expiry where its first count put it.
    let _: i64 = valkey.pexpire(&key, 20_000, None).await?;
    assert_eq!(store.increment_by(&key, 1, 60).await?, 2);
    let ttl: i64 = valkey.ttl(&key).await?;
    assert!(ttl <= 20, "{ttl}");
    assert_eq!(store.increment_by(&key, 5, 60).await?, 7);

    // A count Node's INCR made is counted on.
    let _: i64 = valkey.incr(&key).await?;
    assert_eq!(store.get_count(&key).await?, 8);
    assert_eq!(store.decrement_by(&key, 1, 60).await?, 7);
    assert_eq!(store.decrement_by(&key, 3, 60).await?, 4);
    let ttl: i64 = valkey.ttl(&key).await?;
    assert!(ttl <= 20, "{ttl}");

    // Even if decremented all the way back to 0 and incremented to 1 again, the
    // existing fixed window's expiry must NOT slide forward.
    assert_eq!(store.decrement_by(&key, 4, 60).await?, 0);
    assert_eq!(store.increment_by(&key, 1, 60).await?, 1);
    let ttl: i64 = valkey.ttl(&key).await?;
    assert!(ttl <= 20, "{ttl}");

    // A first count of many expires from it too.
    let many = format!("{prefix}many");
    assert_eq!(store.increment_by(&many, 300, 120).await?, 300);
    let ttl: i64 = valkey.ttl(&many).await?;
    assert!((115..=120).contains(&ttl), "{ttl}");

    // A count given back after Valkey lost it goes below zero, and gets an expiry.
    let lost = format!("{prefix}lost");
    assert_eq!(store.decrement_by(&lost, 1, 60).await?, 0);
    let held: Option<String> = valkey.get(&lost).await?;
    assert_eq!(held.as_deref(), Some("-1"));
    let ttl: i64 = valkey.ttl(&lost).await?;
    assert!((55..=60).contains(&ttl), "{ttl}");
    assert_eq!(store.get_count(&lost).await?, 0);

    // What is no number is no count.
    let word = format!("{prefix}word");
    let _: () = valkey
        .set(&word, "many", Some(Expiration::EX(60)), None, false)
        .await?;
    assert!(is_unavailable(
        &store.get_count(&word).await,
        "Rate limit counter holds a non-numeric value"
    ));
    assert!(store.increment_by(&word, 1, 60).await.is_err());
    Ok(())
}

#[tokio::test]
async fn the_different_values_are_a_set_checked_and_added_in_one_step() -> TestResult {
    let Some((store, valkey, prefix)) = on_valkey("different").await? else {
        return Ok(());
    };
    let address = format!("{prefix}203.0.113.7:1");
    let distinct = |value: Option<&'static str>| {
        let (store, address) = (&store, address.clone());
        async move {
            store
                .check_and_add_distinct(&address, None, value, 2, 20, 60)
                .await
        }
    };
    assert_eq!(distinct(Some("a")).await?, DistinctRefusal::Allowed);
    assert_eq!(type_of(&valkey, &address).await?, "set");
    let ttl: i64 = valkey.ttl(&address).await?;
    assert!((55..=60).contains(&ttl), "{ttl}");
    let _: i64 = valkey.pexpire(&address, 20_000, None).await?;
    // A value presented before is not counted again.
    assert_eq!(distinct(Some("a")).await?, DistinctRefusal::Allowed);
    assert_eq!(distinct(Some("b")).await?, DistinctRefusal::Allowed);
    assert_eq!(
        distinct(Some("c")).await?,
        DistinctRefusal::Address {
            first_in_window: true
        }
    );
    // Over its limit: refused before anything is added, a value tried before too.
    assert_eq!(
        distinct(Some("d")).await?,
        DistinctRefusal::Address {
            first_in_window: false
        }
    );
    assert_eq!(
        distinct(None).await?,
        DistinctRefusal::Address {
            first_in_window: false
        }
    );
    assert_eq!(members(&valkey, &address).await?, ["a", "b", "c"]);
    let ttl: i64 = valkey.ttl(&address).await?;
    assert!(ttl <= 20, "{ttl}");

    // The addresses of one /64 together; an address over its own limit adds nothing to it.
    let network = format!("{prefix}2001:db8:0:1::/64:1");
    let from = |n: u32, value: &'static str| {
        let (store, address, network) = (
            &store,
            format!("{prefix}2001:db8:0:1::{n}:1"),
            network.clone(),
        );
        async move {
            store
                .check_and_add_distinct(&address, Some(&network), Some(value), 1, 2, 60)
                .await
        }
    };
    assert_eq!(from(1, "x").await?, DistinctRefusal::Allowed);
    assert_eq!(from(2, "y").await?, DistinctRefusal::Allowed);
    assert_eq!(
        from(3, "z").await?,
        DistinctRefusal::Ipv6Network {
            first_in_window: true
        }
    );
    assert_eq!(
        from(4, "w").await?,
        DistinctRefusal::Ipv6Network {
            first_in_window: false
        }
    );
    assert_eq!(members(&valkey, &network).await?, ["x", "y", "z"]);
    let fourth: i64 = valkey.exists(format!("{prefix}2001:db8:0:1::4:1")).await?;
    assert_eq!(fourth, 0);

    // A set Node's script made is counted on.
    let node_made = format!("{prefix}198.51.100.1:1");
    let _: i64 = command(
        &valkey,
        "SADD",
        vec![node_made.clone(), "p".into(), "q".into()],
    )
    .await?;
    let _: i64 = valkey.expire(&node_made, 60, None).await?;
    assert_eq!(
        store
            .check_and_add_distinct(&node_made, None, Some("r"), 2, 20, 60)
            .await?,
        DistinctRefusal::Address {
            first_in_window: true
        }
    );

    // An empty value is refused before Valkey is asked; a key that is no set fails.
    assert!(is_unavailable(
        &store
            .check_and_add_distinct(&node_made, None, Some(""), 2, 20, 60)
            .await,
        "An empty value cannot be counted as a different one"
    ));
    let word = format!("{prefix}word");
    let _: () = valkey
        .set(&word, "1", Some(Expiration::EX(60)), None, false)
        .await?;
    assert!(store
        .check_and_add_distinct(&word, None, Some("v"), 2, 20, 60)
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
async fn a_claim_holds_its_value_until_it_expires() -> TestResult {
    let Some((store, valkey, prefix)) = on_valkey("claim").await? else {
        return Ok(());
    };
    let key = format!("{prefix}claim");
    assert!(store.claim_once(&key, "1700000000", 300).await?);
    assert!(!store.claim_once(&key, "1700000001", 300).await?);
    let held: Option<String> = valkey.get(&key).await?;
    assert_eq!(held.as_deref(), Some("1700000000"));
    let ttl: i64 = valkey.ttl(&key).await?;
    assert!((295..=300).contains(&ttl), "{ttl}");
    Ok(())
}

/// Node's `SlackAuthorization` claims each delivery under its `GlobalCache` key,
/// `slack-request-replay-<the signature's hex digest>`, holding the request's timestamp,
/// until the timestamp can no longer pass the freshness check: a delivery one side took is
/// a replay to the other.
#[tokio::test]
async fn a_slack_delivery_is_claimed_under_nodes_key_holding_its_timestamp() -> TestResult {
    let Some((store, valkey, _prefix)) = on_valkey("slack").await? else {
        return Ok(());
    };
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(1_700_000_000_000));
    let slack = Arc::new(
        SlackAuthorization::new(Some("slack-secret".to_string()), Arc::new(store))
            .with_clock(clock),
    );
    let delivered = Arc::new(AtomicUsize::new(0));
    let hits = delivered.clone();
    let app = Router::new()
        .route(
            "/slack/events",
            post(move || {
                let hits = hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    "delivered"
                }
            }),
        )
        .layer(from_fn(move |req, next| {
            slack.clone().authorize_request(req, next)
        }));
    // A body of this run's own, so its digest is too.
    let body = format!(
        r#"{{"type":"event_callback","event_id":"{}"}}"#,
        Uuid::new_v4()
    );
    let signature = SlackAuthorization::sign_body("slack-secret", 1_700_000_000, body.as_bytes());
    let digest = signature.trim_start_matches("v0=");
    let key = format!("slack-request-replay-{digest}");
    for answer in ["delivered", ""] {
        let response = app
            .clone()
            .oneshot(
                Request::post("/slack/events")
                    .header("content-type", "application/json")
                    .header("x-slack-request-timestamp", "1700000000")
                    .header("x-slack-signature", &signature)
                    .body(Body::from(body.clone()))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            &to_bytes(response.into_body(), 1024).await?[..],
            answer.as_bytes()
        );
    }
    assert_eq!(delivered.load(Ordering::SeqCst), 1);
    let held: Option<String> = valkey.get(&key).await?;
    assert_eq!(held.as_deref(), Some("1700000000"));
    // The timestamp's age limit, five minutes, and a second.
    let ttl: i64 = valkey.ttl(&key).await?;
    assert!((296..=301).contains(&ttl), "{ttl}");
    let _: i64 = valkey.del(&key).await?;
    Ok(())
}
