//! An ingestion key's requests-per-minute ceiling, counted in the server's
//! cache (each test on Valkey and on a server without one), and the gate's
//! step that holds a key to it, against what Node's own code
//! sent, decided and said (`fixtures/node_key_rate_limit.json`, made with
//! ts-node: Node's `TelemetryIngestionKeyRateLimiter` at set times, with a
//! client that recorded each call and answered set totals; Node's
//! `TelemetryIngest` middleware, with the key lookup and the limiter's
//! decisions stubbed; and `getEffectiveRequestsPerMinuteLimit` for every key
//! type, ceiling and surface).
use crate::logged::Logged;
use async_trait::async_trait;
use fred::prelude::KeysInterface;
use ou_cache::testing::{each_server_cache, ValkeyAway};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_telemetry::auth::{
    effective_requests_per_minute_limit, InMemoryRpmLimiter, RpmDecision, RpmRateLimiter,
    TelemetryIngestSurface, TelemetryIngestionKeyType,
};
use ou_telemetry::key_rate_limit::{
    check_key_rate, key_rate_counter, key_rate_retry_after_seconds, ValkeyRpmLimiter,
    KEY_RATE_SCRIPT, KEY_RATE_TTL_SECONDS, RETRY_AFTER_JITTER_MAX_SECONDS,
};
use ou_telemetry::wall_clock::{ManualWallClock, SystemWallClock, WallClock};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture() -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(include_str!(
        "../fixtures/node_key_rate_limit.json"
    ))?)
}

/// The cases of `section`.
fn cases<'a>(fixture: &'a Value, section: &str) -> Result<&'a Vec<Value>, String> {
    fixture[section]
        .as_array()
        .ok_or_else(|| format!("the fixture has no {section}"))
}

/// The messages logged at warn by the key rate limit, in order.
fn warnings(logged: &Logged) -> Vec<String> {
    logged
        .lines()
        .iter()
        .filter(|line| line.contains("WARN"))
        .filter_map(|line| line.split_once("ou_telemetry::key_rate_limit: "))
        .map(|(_, message)| message.to_string())
        .collect()
}

const COUNTED_FOR: Duration = Duration::from_secs(KEY_RATE_TTL_SECONDS);

#[test]
fn the_counter_its_script_and_the_wait_are_nodes() -> TestResult {
    let fixture = fixture()?;
    assert_eq!(
        fixture["retryAfterJitterMaxSeconds"],
        RETRY_AFTER_JITTER_MAX_SECONDS
    );
    for case in cases(&fixture, "limiter")? {
        let now_ms = case["nowMs"].as_u64().ok_or("nowMs")?;
        let key_id = case["keyId"].as_str().ok_or("keyId")?;
        if let Some(call) = case["calls"].get(0) {
            assert_eq!(call[0], KEY_RATE_SCRIPT);
            assert_eq!(call[1], 1);
            assert_eq!(call[2], key_rate_counter(key_id, now_ms).as_str(), "{case}");
            assert_eq!(call[3], "1");
            assert_eq!(call[4], KEY_RATE_TTL_SECONDS.to_string().as_str());
        }
        if let Some(wait) = case["decision"]["retryAfterSeconds"].as_u64() {
            let random = case["random"].as_f64().ok_or("random")?;
            let told = key_rate_retry_after_seconds(now_ms, RETRY_AFTER_JITTER_MAX_SECONDS, random);
            assert_eq!(told, wait, "{case}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_keys_requests_are_counted_as_node_counts_them() -> TestResult {
    for cache in each_server_cache().await? {
        count_as_node(cache).await?;
    }
    Ok(())
}

async fn count_as_node(cache: Arc<dyn CacheBackend>) -> TestResult {
    let fixture = fixture()?;
    let mut counted = 0;
    for case in cases(&fixture, "limiter")? {
        let (Some(total), true) = (case["total"].as_i64(), case["connected"] == true) else {
            continue;
        };
        let now_ms = case["nowMs"].as_u64().ok_or("nowMs")?;
        let limit = case["limit"].as_u64().ok_or("limit")?;
        // A key of the test's own, counted from where Node's client said it stood.
        let key_id = Uuid::new_v4().to_string();
        let counter = key_rate_counter(&key_id, now_ms);
        if total > 1 {
            let before = (total - 1).to_string();
            cache.set(&counter, before, COUNTED_FOR).await?;
        }
        let clock = Arc::new(ManualWallClock::at(now_ms));
        let limiter = ValkeyRpmLimiter::with_clock(Arc::clone(&cache), clock);
        let decision = limiter.consume(&key_id, limit).await;
        let node = &case["decision"];
        match node["outcome"].as_str() {
            Some("allowed") => assert_eq!(decision, RpmDecision::Allowed, "{case}"),
            Some("rate-limited") => {
                let RpmDecision::RateLimited {
                    retry_after_seconds,
                    first_in_window,
                } = decision
                else {
                    return Err(format!("{case} was not refused: {decision:?}").into());
                };
                assert_eq!(node["isFirstRejectionInWindow"], first_in_window, "{case}");
                let soonest = key_rate_retry_after_seconds(now_ms, 0, 0.0);
                assert!(
                    (soonest..=soonest + RETRY_AFTER_JITTER_MAX_SECONDS)
                        .contains(&retry_after_seconds),
                    "{case}: {retry_after_seconds}"
                );
            }
            other => return Err(format!("{case}: Node decided {other:?}").into()),
        }
        if case["calls"].as_array().is_some_and(Vec::is_empty) {
            // No ceiling: Node does not count the request.
            assert_eq!(cache.get(&counter).await?, None, "{case}");
            continue;
        }
        let stands = cache.get(&counter).await?;
        assert_eq!(stands, Some(total.to_string()), "{case}");
        if let Some(valkey) = cache.as_valkey() {
            let ttl: i64 = valkey.client().ttl(&counter).await?;
            assert!(
                (1..=KEY_RATE_TTL_SECONDS as i64).contains(&ttl),
                "{case}: {ttl}"
            );
        }
        cache.delete(&counter).await?;
        counted += 1;
    }
    assert_eq!(counted, 6);
    Ok(())
}

#[tokio::test]
async fn a_counter_that_fails_or_a_cache_that_is_away_admits_the_request_as_node_does() -> TestResult
{
    admit_uncounted(Arc::new(LocalCacheBackend::new(10))).await
}

/// The same on a Valkey, in a test of its own: that a counter failed is said once a minute.
#[tokio::test]
async fn a_counter_that_fails_on_valkey_admits_the_request_as_node_does() -> TestResult {
    let caches = each_server_cache().await?.into_iter();
    for valkey in caches.filter(|cache| cache.as_valkey().is_some()) {
        admit_uncounted(valkey).await?;
    }
    Ok(())
}

async fn admit_uncounted(cache: Arc<dyn CacheBackend>) -> TestResult {
    let fixture = fixture()?;
    let node: Vec<&Value> = cases(&fixture, "limiter")?
        .iter()
        .filter(|case| case["decision"]["outcome"] == "counter-unavailable")
        .collect();
    assert_eq!(node.len(), 2);
    let (logged, _guard) = Logged::start();

    // A counter that cannot be raised: Node's script fails on it.
    let key_id = Uuid::new_v4().to_string();
    let clock = Arc::new(ManualWallClock::at(1_765_620_000_000));
    let counter = key_rate_counter(&key_id, clock.now_ms());
    let word = "not a number".to_string();
    cache.set(&counter, word, COUNTED_FOR).await?;
    let limiter = ValkeyRpmLimiter::with_clock(Arc::clone(&cache), clock);
    assert_eq!(
        limiter.consume(&key_id, 5).await,
        RpmDecision::CounterUnavailable
    );
    let said = warnings(&logged);
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!(
        said[0],
        format!("TelemetryIngestionKeyRateLimiter: counter failed for ingestion key {key_id}, admitting request unthrottled")
    );
    assert!(said[1].contains("not an integer"), "{said:?}");
    // Said once a minute, however many fail meanwhile.
    assert_eq!(
        limiter.consume(&key_id, 5).await,
        RpmDecision::CounterUnavailable
    );
    assert_eq!(logged.with("counter failed").len(), 1);
    assert_eq!(warnings(&logged).len(), 2);
    cache.delete(&counter).await?;

    // Of a cache that is away it says nothing.
    let away = ValkeyRpmLimiter::new(Arc::new(ValkeyAway));
    assert_eq!(format!("{away:?}"), "ValkeyRpmLimiter { .. }");
    assert_eq!(
        away.consume(&key_id, 5).await,
        RpmDecision::CounterUnavailable
    );
    assert_eq!(warnings(&logged).len(), 2);
    Ok(())
}

#[tokio::test]
async fn no_ceiling_counts_nothing_and_the_system_clock_counts_this_minute() -> TestResult {
    for cache in each_server_cache().await? {
        count_this_minute(cache).await?;
    }
    Ok(())
}

async fn count_this_minute(cache: Arc<dyn CacheBackend>) -> TestResult {
    let key_id = Uuid::new_v4().to_string();
    let limiter = ValkeyRpmLimiter::new(Arc::clone(&cache));
    assert_eq!(limiter.consume(&key_id, 0).await, RpmDecision::Allowed);

    let before = SystemWallClock.now_ms();
    assert_eq!(limiter.consume(&key_id, 1).await, RpmDecision::Allowed);
    let after = SystemWallClock.now_ms();
    let mut found = 0;
    for counter in [
        key_rate_counter(&key_id, before),
        key_rate_counter(&key_id, after),
    ] {
        if cache.get(&counter).await?.as_deref() == Some("1") {
            found += 1;
            cache.delete(&counter).await?;
        }
    }
    assert_eq!(found, 1);
    Ok(())
}

/// A limiter that answers Node's decisions in turn and records what it was
/// asked to count.
#[derive(Debug, Default)]
struct NodesDecisions {
    decisions: Mutex<VecDeque<RpmDecision>>,
    consumed: Mutex<Vec<(String, u64)>>,
}

#[async_trait]
impl RpmRateLimiter for NodesDecisions {
    async fn consume(&self, ingestion_key_id: &str, limit_per_minute: u64) -> RpmDecision {
        self.consumed
            .lock()
            .push((ingestion_key_id.to_string(), limit_per_minute));
        self.decisions
            .lock()
            .pop_front()
            .unwrap_or(RpmDecision::Allowed)
    }
}

/// Node's decision as the limiter answers it.
fn decision_of(node: &Value) -> Result<RpmDecision, String> {
    match node["outcome"].as_str() {
        Some("allowed") => Ok(RpmDecision::Allowed),
        Some("rate-limited") => Ok(RpmDecision::RateLimited {
            retry_after_seconds: node["retryAfterSeconds"]
                .as_u64()
                .ok_or("retryAfterSeconds")?,
            first_in_window: node["isFirstRejectionInWindow"] == true,
        }),
        Some("counter-unavailable") => Ok(RpmDecision::CounterUnavailable),
        other => Err(format!("an outcome Node has not: {other:?}")),
    }
}

fn key_type_of(name: &Value) -> Result<TelemetryIngestionKeyType, String> {
    match name.as_str() {
        Some("Server") => Ok(TelemetryIngestionKeyType::Server),
        Some("Browser") => Ok(TelemetryIngestionKeyType::Browser),
        Some("Mobile") => Ok(TelemetryIngestionKeyType::Mobile),
        other => Err(format!("a key type Node has not: {other:?}")),
    }
}

/// The surface Node names `slug`; `None` for none.
fn surface_of(slug: &Value) -> Result<Option<TelemetryIngestSurface>, String> {
    let Some(slug) = slug.as_str() else {
        return Ok(None);
    };
    TelemetryIngestSurface::ALL
        .into_iter()
        .find(|surface| surface.as_slug() == slug)
        .map(Some)
        .ok_or_else(|| format!("a surface Rust has not: {slug}"))
}

#[tokio::test(flavor = "current_thread")]
async fn the_gate_refuses_admits_and_says_as_nodes_middleware_does() -> TestResult {
    let fixture = fixture()?;
    // The key every request of the cases is sent with.
    let key_id = fixture["gateKeyId"].as_str().ok_or("gateKeyId")?;
    let mut checked = 0;
    for case in cases(&fixture, "gate")? {
        let (logged, guard) = Logged::start();
        let limiter = NodesDecisions::default();
        for node in case["decisions"].as_array().ok_or("decisions")? {
            limiter.decisions.lock().push_back(decision_of(node)?);
        }
        let limit = effective_requests_per_minute_limit(
            case["requestsPerMinuteLimit"].as_u64(),
            key_type_of(&case["keyType"])?,
            surface_of(&case["surface"])?,
        );
        for answer in case["answers"].as_array().ok_or("answers")? {
            let refused = match limit {
                Some(limit) => check_key_rate(&limiter, key_id, limit).await,
                None => None,
            };
            match refused {
                Some(seconds) => {
                    assert_eq!(answer["status"], 429, "{case}");
                    assert_eq!(
                        answer["headers"]["Retry-After"],
                        seconds.to_string().as_str()
                    );
                }
                None => assert_eq!(answer["next"], true, "{case}"),
            }
        }
        let consumed: Vec<Value> = limiter
            .consumed
            .lock()
            .iter()
            .map(|(id, limit)| serde_json::json!({ "ingestionKeyId": id, "limitPerMinute": limit }))
            .collect();
        assert_eq!(Value::Array(consumed), case["consumed"], "{case}");
        let node_said: Vec<String> = case["warned"]
            .as_array()
            .ok_or("warned")?
            .iter()
            .filter_map(|line| line.as_str().map(str::to_string))
            .collect();
        assert_eq!(warnings(&logged), node_said, "{case}");
        drop(guard);
        checked += 1;
    }
    assert_eq!(checked, 6);
    Ok(())
}

#[test]
fn each_key_type_and_surface_gets_the_ceiling_node_gives_it() -> TestResult {
    let fixture = fixture()?;
    let mut checked = 0;
    for case in cases(&fixture, "effective")? {
        let effective = effective_requests_per_minute_limit(
            case["limit"].as_u64(),
            key_type_of(&case["keyType"])?,
            surface_of(&case["surface"])?,
        );
        assert_eq!(case["effective"].as_u64(), effective, "{case}");
        checked += 1;
    }
    // Every key type, ceiling and surface Node has, and no surface.
    assert_eq!(checked, 3 * 5 * (TelemetryIngestSurface::ALL.len() + 1));
    Ok(())
}

#[tokio::test]
async fn the_in_memory_limiter_says_which_refusal_crossed_the_line() -> TestResult {
    let limiter = InMemoryRpmLimiter::new();
    assert_eq!(limiter.consume("k", 1).await, RpmDecision::Allowed);
    let RpmDecision::RateLimited {
        first_in_window: true,
        ..
    } = limiter.consume("k", 1).await
    else {
        return Err("the second request was not the first refused".into());
    };
    let RpmDecision::RateLimited {
        first_in_window: false,
        ..
    } = limiter.consume("k", 1).await
    else {
        return Err("the third request was the first refused".into());
    };
    Ok(())
}

#[test]
fn the_manual_clock_says_what_it_is_set_to() {
    let clock = ManualWallClock::at(5);
    clock.set(7);
    assert_eq!(clock.now_ms(), 7);
}
