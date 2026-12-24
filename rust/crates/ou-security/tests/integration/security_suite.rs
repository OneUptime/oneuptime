use async_trait::async_trait;
use axum::body::{to_bytes, Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::middleware::from_fn;
use axum::response::IntoResponse;
use axum::routing::{get, options, post};
use axum::{Extension, Router};
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::{BodyExt as _, Full, Limited};
use ou_cache::{CacheBackend, CacheError, DistributedLock as _, LocalCacheBackend};
use ou_config::EnvSource;
use ou_http_kit::CLUSTER_KEY_HEADER;
use ou_security::log_parsers::helpers::parse_event_time;
use ou_security::log_parsers::json::JsValue;
use ou_security::*;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt as _;

#[derive(Debug)]
struct FailingRateLimitStore;

#[async_trait]
impl RateLimitStore for FailingRateLimitStore {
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

#[derive(Debug)]
struct FailingCacheBackend;

#[async_trait]
impl CacheBackend for FailingCacheBackend {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("cache down".to_string()))
    }
    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("cache down".to_string()))
    }
    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("cache down".to_string()))
    }
}

fn gzip_compress(input: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(input)?;
    enc.finish()
}

// ============================================================================
// 1. ClientIp & IPv6 /64 Rate-Limit Keying Tests
// ============================================================================

#[test]
fn client_ip_normalization_and_right_to_left_resolution() -> Result<(), Box<dyn std::error::Error>>
{
    // Normalization edge cases
    assert_eq!(normalize_ip_candidate(None), None);
    assert_eq!(normalize_ip_candidate(Some("")), None);
    assert_eq!(normalize_ip_candidate(Some("   ")), None);
    assert_eq!(normalize_ip_candidate(Some(&"1".repeat(65))), None);
    assert_eq!(
        normalize_ip_candidate(Some("\"203.0.113.7\"")),
        Some("203.0.113.7".to_string())
    );
    assert_eq!(
        normalize_ip_candidate(Some("203.0.113.7:54321")),
        Some("203.0.113.7".to_string())
    );
    assert_eq!(
        normalize_ip_candidate(Some("[2001:db8::1]")),
        Some("2001:db8::1".to_string())
    );
    assert_eq!(
        normalize_ip_candidate(Some("[2001:db8::1]:443")),
        Some("2001:db8::1".to_string())
    );
    assert_eq!(normalize_ip_candidate(Some("[2001:db8::1]:abc")), None);
    assert_eq!(normalize_ip_candidate(Some("[2001:db8::1]:")), None);
    assert_eq!(normalize_ip_candidate(Some("[2001:db8::1]extra")), None);
    assert_eq!(
        normalize_ip_candidate(Some("::ffff:203.0.113.7")),
        Some("203.0.113.7".to_string())
    );
    assert_eq!(
        normalize_ip_candidate(Some("::FFFF:198.51.100.5")),
        Some("198.51.100.5".to_string())
    );
    assert_eq!(normalize_ip_candidate(Some("unknown")), None);
    assert_eq!(normalize_ip_candidate(Some("_hidden")), None);
    assert_eq!(normalize_ip_candidate(Some("999.0.0.1")), None);

    // Right-to-left X-Forwarded-For spoofing resistance
    let mut headers = HeaderMap::new();
    headers.append("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
    headers.append(
        "x-forwarded-for",
        HeaderValue::from_static("10.0.0.1, 198.51.100.5"),
    );
    let peer = Some(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 99)));
    assert_eq!(
        resolve_client_ip(&headers, peer, 1),
        Some("198.51.100.5".to_string())
    );
    assert_eq!(
        resolve_client_ip(&headers, peer, 2),
        Some("10.0.0.1".to_string())
    );
    // Hops == 0 ignores XFF completely and uses peer
    assert_eq!(
        resolve_client_ip(&headers, peer, 0),
        Some("10.0.0.99".to_string())
    );
    // Fewer entries than hops falls back to peer
    assert_eq!(
        resolve_client_ip(&headers, peer, 5),
        Some("10.0.0.99".to_string())
    );

    // Unparseable entry at trusted index fails closed (never walks left!)
    let mut junk = HeaderMap::new();
    junk.insert(
        "x-forwarded-for",
        HeaderValue::from_static("203.0.113.7, unknown"),
    );
    assert_eq!(resolve_client_ip(&junk, peer, 1), None);

    let mut trailing_comma = HeaderMap::new();
    trailing_comma.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7, "));
    assert_eq!(resolve_client_ip(&trailing_comma, peer, 1), None);

    // Non-UTF-8 XFF header fails closed at its slot
    let mut non_utf8 = HeaderMap::new();
    non_utf8.append("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
    non_utf8.append("x-forwarded-for", HeaderValue::from_bytes(&[0xff, 0xfe])?);
    assert_eq!(resolve_client_ip(&non_utf8, peer, 1), None);

    // Blank XFF falls back to peer (including IPv4-mapped IPv6 peer)
    let mut blank = HeaderMap::new();
    blank.insert("x-forwarded-for", HeaderValue::from_static("   "));
    let mapped_peer = Some(IpAddr::V6("::ffff:198.51.100.9".parse()?));
    assert_eq!(
        resolve_client_ip(&blank, mapped_peer, 1),
        Some("198.51.100.9".to_string())
    );

    // ClientIpResolver from_env & resolve_from_request
    let def_resolver = ClientIpResolver::default();
    assert_eq!(def_resolver.trusted_proxy_hops, 1);
    let env_resolver =
        ClientIpResolver::from_env(&EnvSource::from_pairs([("TRUSTED_PROXY_HOPS", "2")]));
    assert_eq!(env_resolver.trusted_proxy_hops, 2);

    let mut req = Request::builder().uri("/").body(Body::empty())?;
    req.extensions_mut().insert(ConnectInfo(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(198, 51, 100, 42)),
        1234,
    )));
    assert_eq!(
        ClientIpResolver::new(0).resolve_from_request(&req),
        Some("198.51.100.42".to_string())
    );
    assert_eq!(ClientIp(None).as_rate_limit_key(), "unknown");
    assert_eq!(
        ClientIp(Some("1.2.3.4".to_string())).as_rate_limit_key(),
        "1.2.3.4"
    );

    Ok(())
}

#[test]
fn rate_limit_client_embedded_ipv4_ipv6_canonicalization_and_private_ranges() {
    // Plain IPv4
    assert_eq!(
        RateLimitClient::from_client_ip("203.0.113.7"),
        RateLimitClient {
            address: "203.0.113.7".to_string(),
            ipv6_network_64: None,
        }
    );
    // IPv4-mapped ::ffff:0:0/96
    assert_eq!(
        RateLimitClient::from_client_ip("::ffff:203.0.113.7"),
        RateLimitClient {
            address: "203.0.113.7".to_string(),
            ipv6_network_64: None,
        }
    );
    assert_eq!(
        RateLimitClient::from_client_ip("::FFFF:cb00:7107"),
        RateLimitClient {
            address: "203.0.113.7".to_string(),
            ipv6_network_64: None,
        }
    );
    assert_eq!(get_ipv6_network_64("::ffff:203.0.113.7"), None);
    // NAT64 64:ff9b::/96
    assert_eq!(
        RateLimitClient::from_client_ip("64:ff9b::203.0.113.7"),
        RateLimitClient {
            address: "203.0.113.7".to_string(),
            ipv6_network_64: None,
        }
    );
    // 6to4 2002::/16 (203.0.113.7 = cb00:7107)
    assert_eq!(
        RateLimitClient::from_client_ip("2002:cb00:7107:abcd::1"),
        RateLimitClient {
            address: "203.0.113.7".to_string(),
            ipv6_network_64: None,
        }
    );
    // Teredo 2001:0000::/32 (~203.0.113.7 = ~cb00:7107 = 34ff:8ef8)
    assert_eq!(
        RateLimitClient::from_client_ip("2001:0000:4136:e378:8000:63bf:34ff:8ef8"),
        RateLimitClient {
            address: "203.0.113.7".to_string(),
            ipv6_network_64: None,
        }
    );
    // Native IPv6 RFC 5952 canonicalization + /64 prefix
    assert_eq!(
        RateLimitClient::from_client_ip("2001:0DB8:0000:0001:0000:0000:0000:0001"),
        RateLimitClient {
            address: "2001:db8:0:1::1".to_string(),
            ipv6_network_64: Some("2001:db8:0:1::/64".to_string()),
        }
    );
    assert_eq!(
        canonicalize_ip("2001:db8:1:2:3:4:5:6"),
        "2001:db8:1:2:3:4:5:6"
    );
    assert_eq!(canonicalize_ip("unknown"), "unknown");
    assert_eq!(get_ipv6_network_rate_limit(15), 150);

    // Private network ranges
    for priv_ip in [
        "10.0.0.1",
        "172.16.0.1",
        "172.31.255.254",
        "192.168.1.5",
        "127.0.0.1",
        "169.254.169.254",
        "::ffff:10.0.0.5",
        "::1",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1%eth0",
    ] {
        assert!(is_private_network_address(priv_ip), "{priv_ip}");
    }
    for pub_ip in [
        "8.8.8.8",
        "172.32.0.1",
        "203.0.113.7",
        "2001:db8::1",
        "2002:0a00:0001::1",
        "unknown",
        "",
    ] {
        assert!(!is_private_network_address(pub_ip), "{pub_ip}");
    }
}

// ============================================================================
// 2. Dual-Backend Rate Limiter, Dual-Tier IPv6 /64, All 8 Limiters + WrongClusterKey
// ============================================================================

#[tokio::test]
async fn in_memory_and_cache_stores_enforce_non_sliding_ttl_and_ipv6_dual_tier(
) -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let mem = Arc::new(InMemoryRateLimitStore::with_clock(clock.clone()));
    let _ = format!("{:?}", InMemoryRateLimitStore::default());

    // Fixed-window non-sliding TTL: TTL is set ONLY on count == 1
    assert_eq!(mem.get_count("k").await?, 0);
    assert_eq!(mem.increment_by("k", 1, 60).await?, 1);
    let exp1 = mem.counter_expires_at_ms("k");
    clock.advance_ms(10_000);
    assert_eq!(mem.increment_by("k", 1, 60).await?, 2);
    assert_eq!(mem.counter_expires_at_ms("k"), exp1);
    assert_eq!(mem.decrement_by("k", 1, 60).await?, 1);
    clock.advance_ms(60_000);
    assert_eq!(mem.get_count("k").await?, 0);
    assert_eq!(mem.decrement_by("missing-k", 5, 60).await?, 0);

    // claim_once semantics
    assert!(mem.claim_once("replay-1", "1", 10).await?);
    assert!(!mem.claim_once("replay-1", "1", 10).await?);
    clock.advance_ms(11_000);
    assert!(mem.claim_once("replay-1", "1", 10).await?);

    // Empty distinct value rejected
    assert!(mem
        .check_and_add_distinct("a", None, Some(""), 10, 100, 60)
        .await
        .is_err());

    // CacheRateLimitStore backed by ou-cache LocalCacheBackend (with lock and cache-only)
    let local_cache = Arc::new(LocalCacheBackend::new(1000));
    let cache_store =
        Arc::new(CacheRateLimitStore::new(local_cache.clone()).with_clock(clock.clone()));
    let _ = format!("{cache_store:?}");
    assert_eq!(cache_store.get_count("ck").await?, 0);
    assert_eq!(cache_store.increment_by("ck", 1, 60).await?, 1);
    assert_eq!(cache_store.increment_by("ck", 2, 60).await?, 3);
    assert_eq!(cache_store.get_count("ck").await?, 3);
    assert_eq!(cache_store.decrement_by("ck", 1, 60).await?, 2);
    assert!(cache_store.claim_once("c-replay", "1", 60).await?);
    assert!(!cache_store.claim_once("c-replay", "1", 60).await?);
    assert_eq!(
        cache_store
            .check_and_add_distinct("ca", Some("cn"), Some("v1"), 1, 2, 60)
            .await?,
        DistinctRefusal::Allowed
    );
    assert_eq!(
        cache_store
            .check_and_add_distinct("ca", Some("cn"), Some("v2"), 1, 2, 60)
            .await?,
        DistinctRefusal::Address {
            first_in_window: true
        }
    );
    assert_eq!(
        cache_store
            .check_and_add_distinct("ca", Some("cn"), None, 1, 2, 60)
            .await?,
        DistinctRefusal::Address {
            first_in_window: false
        }
    );
    assert!(cache_store
        .check_and_add_distinct("ca2", None, Some(""), 1, 2, 60)
        .await
        .is_err());

    // CacheRateLimitStore::from_cache (without DistributedLock)
    let cache_only = CacheRateLimitStore::from_cache(Arc::new(LocalCacheBackend::new(100)));
    assert!(cache_only.claim_once("co-replay", "1", 60).await?);
    assert!(!cache_only.claim_once("co-replay", "1", 60).await?);
    assert_eq!(cache_only.decrement_by("co-missing", 1, 60).await?, 0);

    // Cache failure propagates cleanly as RateLimitStoreError::Unavailable
    let failing_cache = CacheRateLimitStore::from_cache(Arc::new(FailingCacheBackend));
    assert!(failing_cache.get_count("x").await.is_err());

    // Dual-tier IPv6 /64 accounting:
    // 1. Over-limit address does NOT increment /64.
    let v6_store = Arc::new(InMemoryRateLimitStore::with_clock(clock.clone()));
    let spec = [ClientCounterSpec {
        scope: "ip",
        limit: 2,
        ipv6_network_limit: Some(4),
        key_prefix: "test:rl:".to_string(),
        window_index: 1,
    }];
    assert_eq!(
        count_client_request(v6_store.as_ref(), "2001:db8:0:1::1", 120, &[], &spec).await?,
        None
    );
    assert_eq!(
        count_client_request(v6_store.as_ref(), "2001:db8:0:1::1", 120, &[], &spec).await?,
        None
    );
    // 3rd request from ::1 exceeds per-address limit 2; /64 counter MUST stay at 2!
    let addr_ref =
        count_client_request(v6_store.as_ref(), "2001:db8:0:1::1", 120, &[], &spec).await?;
    assert_eq!(
        addr_ref,
        Some(CounterRefusal {
            scope: "ip",
            ipv6_network_64: None,
            is_first_refusal_in_window: true,
        })
    );
    assert_eq!(v6_store.get_count("test:rl:2001:db8:0:1::/64:1").await?, 2);

    // 2. Different addresses in same /64 spend /64 up to limit 4, then 5th crosses /64.
    assert_eq!(
        count_client_request(v6_store.as_ref(), "2001:db8:0:1::2", 120, &[], &spec).await?,
        None
    );
    assert_eq!(
        count_client_request(v6_store.as_ref(), "2001:db8:0:1::3", 120, &[], &spec).await?,
        None
    );
    let net_ref =
        count_client_request(v6_store.as_ref(), "2001:db8:0:1::4", 120, &[], &spec).await?;
    assert_eq!(
        net_ref,
        Some(CounterRefusal {
            scope: "ip",
            ipv6_network_64: Some("2001:db8:0:1::/64".to_string()),
            is_first_refusal_in_window: true,
        })
    );
    // 3. Subsequent request from a fresh address ::5 in over-limit /64 is rejected BEFORE
    // incrementing ::5's own counter!
    let pre_ref =
        count_client_request(v6_store.as_ref(), "2001:db8:0:1::5", 120, &[], &spec).await?;
    assert_eq!(
        pre_ref,
        Some(CounterRefusal {
            scope: "ip",
            ipv6_network_64: Some("2001:db8:0:1::/64".to_string()),
            is_first_refusal_in_window: false,
        })
    );
    assert_eq!(v6_store.get_count("test:rl:2001:db8:0:1::5:1").await?, 0);

    Ok(())
}

#[tokio::test]
async fn all_eight_rate_limiters_and_wrong_cluster_key_limit(
) -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let store: Arc<dyn RateLimitStore> =
        Arc::new(InMemoryRateLimitStore::with_clock(clock.clone()));
    let failing: Arc<dyn RateLimitStore> = Arc::new(FailingRateLimitStore);

    // 1. IdentityRateLimit (all 14 buckets, env overrides, fail-closed 503)
    let id_env = EnvSource::from_pairs([("IDENTITY_LOGIN_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW", "2")]);
    let id_cfg = IdentityRateLimitConfig::from_env(&id_env);
    let id_default = IdentityRateLimitConfig::default();
    assert_eq!(
        id_default
            .bucket(IdentityRateLimitBucket::Login)
            .per_account_limit,
        10
    );
    assert_eq!(
        id_default
            .bucket(IdentityRateLimitBucket::Passkey)
            .per_ip_limit,
        300
    );
    assert_eq!(
        id_default
            .bucket(IdentityRateLimitBucket::MagicLink)
            .per_ip_limit,
        150
    );
    assert_eq!(
        id_default
            .bucket(IdentityRateLimitBucket::VerificationEmailResend)
            .per_ip_limit,
        20
    );

    for bucket in [
        IdentityRateLimitBucket::Login,
        IdentityRateLimitBucket::StatusPageLogin,
        IdentityRateLimitBucket::DashboardPrivateUserLogin,
        IdentityRateLimitBucket::FormPrivateUserLogin,
        IdentityRateLimitBucket::TwoFactor,
        IdentityRateLimitBucket::BackupCode,
        IdentityRateLimitBucket::SignUp,
        IdentityRateLimitBucket::Reauthentication,
        IdentityRateLimitBucket::Passkey,
        IdentityRateLimitBucket::MobileSsoExchange,
        IdentityRateLimitBucket::RefreshToken,
        IdentityRateLimitBucket::MagicLink,
        IdentityRateLimitBucket::SignUpInvitation,
        IdentityRateLimitBucket::VerificationEmailResend,
    ] {
        assert!(!bucket.as_str().is_empty());
        let (m429, m503) = bucket.refusal_messages();
        assert!(!m429.is_empty() && !m503.is_empty());
    }

    assert_eq!(
        IdentityRateLimit::resolve_account_key(
            &serde_json::json!({"data":{"email":{"_type":"Email","value":" Bob@Example.COM "}}})
        ),
        "bob@example.com"
    );
    assert_eq!(
        IdentityRateLimit::resolve_account_key(&serde_json::json!({"email":"alice@example.com"})),
        "alice@example.com"
    );
    assert_eq!(
        IdentityRateLimit::resolve_account_key(&serde_json::json!({"email":[1,2]})),
        "none"
    );

    let id_rl = IdentityRateLimit::new(store.clone(), id_cfg);
    assert_eq!(
        id_rl
            .bucket_config(IdentityRateLimitBucket::Login)
            .per_account_limit,
        2
    );
    assert!(id_rl
        .enforce(IdentityRateLimitBucket::Login, "u@e.co", "203.0.113.1")
        .await
        .is_none());
    assert!(id_rl
        .enforce(IdentityRateLimitBucket::Login, "u@e.co", "203.0.113.1")
        .await
        .is_none());
    let resp429 = id_rl
        .enforce(IdentityRateLimitBucket::Login, "u@e.co", "203.0.113.1")
        .await
        .ok_or("expected 429")?;
    assert_eq!(resp429.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(resp429.headers().contains_key(header::RETRY_AFTER));

    let id_fail = IdentityRateLimit::new(failing.clone(), IdentityRateLimitConfig::default());
    let resp503 = id_fail
        .enforce(IdentityRateLimitBucket::Login, "u@e.co", "203.0.113.1")
        .await
        .ok_or("expected 503")?;
    assert_eq!(resp503.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 2. FormRateLimit (read fail-open, submit fail-closed, post-validation, file bytes, fallback env)
    let form_env = EnvSource::from_pairs([
        ("INCIDENT_FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW", "1"),
        ("FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW", "1"),
        ("FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW", "2"),
        (
            "FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW",
            "1",
        ),
    ]);
    let form_rl = FormRateLimit::new(store.clone(), FormRateLimitConfig::from_env(&form_env));
    assert_eq!(form_rl.config().read_per_form_and_ip, 1);
    let _ = FormRateLimitConfig::default();
    let share_uuid = "11111111-2222-3333-4444-555555555555";
    assert_eq!(
        FormRateLimit::resolve_form_key(Some(share_uuid)),
        format!("k:{share_uuid}")
    );
    assert_eq!(FormRateLimit::resolve_form_key(None), "none");
    assert_eq!(FormRateLimit::resolve_form_key(Some("not-uuid")), "invalid");
    assert_eq!(
        FormRateLimit::resolve_custom_domain_key(Some("Forms.Example.COM")),
        "d:forms.example.com"
    );
    assert_eq!(FormRateLimit::resolve_custom_domain_key(None), "invalid");

    assert!(form_rl
        .enforce(FormRateLimitBucket::Read, "k:a", "203.0.113.2")
        .await
        .is_none());
    let f_read_429 = form_rl
        .enforce(FormRateLimitBucket::Read, "k:a", "203.0.113.2")
        .await
        .ok_or("429")?;
    assert_eq!(f_read_429.status(), StatusCode::TOO_MANY_REQUESTS);

    assert!(form_rl
        .enforce(FormRateLimitBucket::Submit, "k:a", "203.0.113.2")
        .await
        .is_none());
    let f_sub_429 = form_rl
        .enforce(FormRateLimitBucket::Submit, "k:a", "203.0.113.2")
        .await
        .ok_or("429")?;
    assert_eq!(f_sub_429.status(), StatusCode::TOO_MANY_REQUESTS);

    // Post-validation per-form ceiling
    assert_eq!(
        form_rl.reserve_form_submission(Some(share_uuid)).await,
        RateLimitDecision::Allowed
    );
    assert_eq!(
        form_rl.reserve_form_submission(Some(share_uuid)).await,
        RateLimitDecision::Allowed
    );
    assert!(matches!(
        form_rl.reserve_form_submission(Some(share_uuid)).await,
        RateLimitDecision::RateLimited {
            scope: FormRateLimitScope::Form,
            ..
        }
    ));

    // File byte allowance (1 MiB configured): 0 bytes allowed, 600 KiB ok, 600 KiB rejected + rolled back, 400 KiB ok
    assert_eq!(
        form_rl.reserve_form_file_bytes(Some(share_uuid), 0).await,
        RateLimitDecision::Allowed
    );
    assert_eq!(
        form_rl
            .reserve_form_file_bytes(Some(share_uuid), 600 * 1024)
            .await,
        RateLimitDecision::Allowed
    );
    assert!(matches!(
        form_rl
            .reserve_form_file_bytes(Some(share_uuid), 600 * 1024)
            .await,
        RateLimitDecision::RateLimited { .. }
    ));
    assert_eq!(
        form_rl
            .reserve_form_file_bytes(Some(share_uuid), 400 * 1024)
            .await,
        RateLimitDecision::Allowed
    );

    // Form fail-open on Read vs fail-closed 503 on Submit / reserve
    let form_fail = FormRateLimit::new(failing.clone(), FormRateLimitConfig::default());
    assert!(form_fail
        .enforce(FormRateLimitBucket::Read, "k:a", "203.0.113.2")
        .await
        .is_none());
    assert_eq!(
        form_fail
            .enforce(FormRateLimitBucket::Submit, "k:a", "203.0.113.2")
            .await
            .ok_or("503")?
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        form_fail.reserve_form_submission(Some(share_uuid)).await,
        RateLimitDecision::CounterUnavailable
    );
    assert_eq!(
        form_fail
            .reserve_form_file_bytes(Some(share_uuid), 100)
            .await,
        RateLimitDecision::CounterUnavailable
    );

    // 3. McpOAuthRateLimit (all 6 buckets, Register fail-closed, credential SHA-256 keying + Axum middleware)
    let mcp_env = EnvSource::from_pairs([
        ("MCP_REQUEST_RATE_LIMIT_PER_IP_PER_WINDOW", "10"),
        ("MCP_REQUEST_RATE_LIMIT_PER_KEY_PER_WINDOW", "2"),
    ]);
    let mcp_rl = Arc::new(McpOAuthRateLimit::new(
        store.clone(),
        McpOAuthRateLimitConfig::from_env(&mcp_env),
    ));
    let _ = McpOAuthRateLimitConfig::default();
    for b in [
        McpOAuthRateLimitBucket::Authorize,
        McpOAuthRateLimitBucket::Token,
        McpOAuthRateLimitBucket::Register,
        McpOAuthRateLimitBucket::Revoke,
        McpOAuthRateLimitBucket::Consent,
        McpOAuthRateLimitBucket::McpRequest,
    ] {
        assert!(!b.as_str().is_empty());
        let (w, lim, _) = mcp_rl.bucket_limits(b);
        assert!(w > 0 && lim > 0);
    }
    let mut h_api = HeaderMap::new();
    h_api.insert("x-api-key", HeaderValue::from_static("secret-key"));
    let k1 = McpOAuthRateLimit::resolve_credential_key(&h_api).ok_or("cred key")?;
    assert_eq!(k1.len(), 32);
    let mut h_bearer = HeaderMap::new();
    h_bearer.insert(
        "authorization",
        HeaderValue::from_static("Bearer secret-key"),
    );
    assert_eq!(
        McpOAuthRateLimit::resolve_credential_key(&h_bearer),
        Some(k1.clone())
    );
    let mut h_raw_auth = HeaderMap::new();
    h_raw_auth.insert("authorization", HeaderValue::from_static("raw-token"));
    assert!(McpOAuthRateLimit::resolve_credential_key(&h_raw_auth).is_some());
    assert_eq!(
        McpOAuthRateLimit::resolve_credential_key(&HeaderMap::new()),
        None
    );

    // Axum middleware test for McpRequest per-key limit (limit 2)
    let mcp_clone = mcp_rl.clone();
    let app = Router::new()
        .route("/mcp", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            mcp_oauth_rate_limit_middleware(
                mcp_clone.clone(),
                McpOAuthRateLimitBucket::McpRequest,
                ClientIpResolver::default(),
                req,
                next,
            )
        }));
    for expected in [
        StatusCode::OK,
        StatusCode::OK,
        StatusCode::TOO_MANY_REQUESTS,
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("x-forwarded-for", "203.0.113.9")
            .header("apikey", "mcp-key-1")
            .body(Body::empty())?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), expected);
    }
    let mcp_fail = McpOAuthRateLimit::new(failing.clone(), McpOAuthRateLimitConfig::default());
    assert!(mcp_fail
        .enforce(McpOAuthRateLimitBucket::Authorize, "203.0.113.1", None)
        .await
        .is_none());
    // Only registration fails closed, and refuses as the OAuth back-channel does.
    let unavailable = mcp_fail
        .enforce(McpOAuthRateLimitBucket::Register, "203.0.113.1", None)
        .await
        .ok_or("503")?;
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(unavailable.headers().get("retry-after").is_none());
    assert_eq!(
        unavailable.headers().get("cache-control"),
        Some(&HeaderValue::from_static("no-store"))
    );
    let body = axum::body::to_bytes(unavailable.into_body(), 1 << 16).await?;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body)?,
        serde_json::json!({
            "error": "temporarily_unavailable",
            "error_description": "The authorization server is temporarily unavailable. Please try again later.",
        })
    );

    // 4. OnCallCalendarFeedRateLimit
    let valid_token = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef0123456789_"; // 43 chars
    assert_eq!(valid_token.len(), 43);
    assert!(OnCallCalendarFeedRateLimit::resolve_token_key(Some(valid_token)).starts_with("t:"));
    assert_eq!(OnCallCalendarFeedRateLimit::resolve_token_key(None), "none");
    assert_eq!(
        OnCallCalendarFeedRateLimit::resolve_token_key(Some("short")),
        "invalid"
    );
    let cal_cfg = OnCallCalendarFeedRateLimitConfig::from_env(&EnvSource::from_pairs([(
        "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
        "1",
    )]));
    let _ = OnCallCalendarFeedRateLimitConfig::default();
    let cal_rl = OnCallCalendarFeedRateLimit::new(store.clone(), cal_cfg);
    let tok_key = OnCallCalendarFeedRateLimit::resolve_token_key(Some(valid_token));
    assert!(cal_rl.enforce(&tok_key, "203.0.113.5").await.is_none());
    assert_eq!(
        cal_rl
            .enforce(&tok_key, "203.0.113.5")
            .await
            .ok_or("429")?
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let cal_fail = OnCallCalendarFeedRateLimit::new(
        failing.clone(),
        OnCallCalendarFeedRateLimitConfig::default(),
    );
    assert!(cal_fail.enforce(&tok_key, "203.0.113.5").await.is_none());

    // 5. PublicDashboardRateLimit
    let pd_env = EnvSource::from_pairs([
        ("PUBLIC_DASHBOARD_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW", "1"),
        (
            "PUBLIC_DASHBOARD_PROMQL_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW",
            "1",
        ),
        (
            "PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW",
            "1",
        ),
        (
            "STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_PER_STATUS_PAGE_PER_WINDOW",
            "1",
        ),
    ]);
    let pd_rl = PublicDashboardRateLimit::new(
        store.clone(),
        PublicDashboardRateLimitConfig::from_env(&pd_env),
    );
    let _ = PublicDashboardRateLimitConfig::default();
    assert_eq!(
        PublicDashboardRateLimit::resolve_dashboard_key(Some(share_uuid)),
        format!("id:{share_uuid}")
    );
    assert_eq!(
        PublicDashboardRateLimit::resolve_dashboard_key(Some("Status.Example.COM")),
        "dom:status.example.com"
    );
    assert_eq!(
        PublicDashboardRateLimit::resolve_dashboard_key(None),
        "none"
    );
    assert_eq!(
        PublicDashboardRateLimit::resolve_dashboard_key(Some("bad host!")),
        "invalid"
    );
    assert_eq!(
        PublicDashboardRateLimit::resolve_status_page_key(Some(share_uuid)),
        format!("id:{share_uuid}")
    );
    assert_eq!(
        PublicDashboardRateLimit::resolve_status_page_key(None),
        "none"
    );
    assert_eq!(
        PublicDashboardRateLimit::resolve_status_page_key(Some("bad")),
        "invalid"
    );

    for bucket in [
        PublicDashboardRateLimitBucket::Read,
        PublicDashboardRateLimitBucket::PromQl,
        PublicDashboardRateLimitBucket::MasterPassword,
        PublicDashboardRateLimitBucket::StatusPageMasterPassword,
    ] {
        assert!(pd_rl.enforce(bucket, "id:x", "203.0.113.6").await.is_none());
        assert_eq!(
            pd_rl
                .enforce(bucket, "id:x", "203.0.113.6")
                .await
                .ok_or("429")?
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }
    let pd_fail =
        PublicDashboardRateLimit::new(failing.clone(), PublicDashboardRateLimitConfig::default());
    assert!(pd_fail
        .enforce(PublicDashboardRateLimitBucket::Read, "id:x", "203.0.113.6")
        .await
        .is_none());
    assert_eq!(
        pd_fail
            .enforce(
                PublicDashboardRateLimitBucket::MasterPassword,
                "id:x",
                "203.0.113.6"
            )
            .await
            .ok_or("503")?
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        pd_fail
            .enforce(
                PublicDashboardRateLimitBucket::StatusPageMasterPassword,
                "id:x",
                "203.0.113.6"
            )
            .await
            .ok_or("503")?
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    // 6. SubscriberNotificationPreviewRateLimit (60/10m, fail-open)
    let mut preview_rl = SubscriberNotificationPreviewRateLimit::new(store.clone());
    assert_eq!(preview_rl.per_user_limit, 60);
    assert_eq!(preview_rl.window_seconds, 600);
    preview_rl.per_user_limit = 1;
    assert_eq!(resolve_subscriber_notification_user_key(None), "anonymous");
    assert_eq!(
        resolve_subscriber_notification_user_key(Some("bad")),
        "invalid"
    );
    assert!(preview_rl.enforce(Some(share_uuid)).await.is_none());
    assert_eq!(
        preview_rl
            .enforce(Some(share_uuid))
            .await
            .ok_or("429")?
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert!(SubscriberNotificationPreviewRateLimit::new(failing.clone())
        .enforce(Some(share_uuid))
        .await
        .is_none());

    // 7. SubscriberNotificationTestSendRateLimit (10/15m, fail-closed 503)
    let mut test_rl = SubscriberNotificationTestSendRateLimit::new(store.clone());
    assert_eq!(test_rl.per_user_limit, 10);
    assert_eq!(test_rl.window_seconds, 900);
    test_rl.per_user_limit = 1;
    assert!(test_rl.enforce(Some(share_uuid)).await.is_none());
    assert_eq!(
        test_rl
            .enforce(Some(share_uuid))
            .await
            .ok_or("429")?
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        SubscriberNotificationTestSendRateLimit::new(failing.clone())
            .enforce(Some(share_uuid))
            .await
            .ok_or("503")?
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    // 8. VerificationCodeRateLimit (Verify, Resend, Add, fail-open)
    let vc_env = EnvSource::from_pairs([
        (
            "NOTIFICATION_VERIFICATION_RATE_LIMIT_PER_ITEM_PER_WINDOW",
            "1",
        ),
        (
            "NOTIFICATION_VERIFICATION_RESEND_RATE_LIMIT_PER_ITEM_PER_WINDOW",
            "1",
        ),
        (
            "NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_PER_CHANNEL_PER_WINDOW",
            "1",
        ),
    ]);
    let vc_rl = VerificationCodeRateLimit::new(
        store.clone(),
        VerificationCodeRateLimitConfig::from_env(&vc_env),
    );
    let _ = VerificationCodeRateLimitConfig::default();
    assert_eq!(
        VerificationCodeRateLimit::resolve_user_key(None),
        "anonymous"
    );
    assert_eq!(
        VerificationCodeRateLimit::resolve_user_key(Some("u1")),
        "u1"
    );
    assert_eq!(
        VerificationCodeRateLimit::resolve_item_key(Some(share_uuid)),
        share_uuid
    );
    assert_eq!(VerificationCodeRateLimit::resolve_item_key(None), "none");
    assert_eq!(
        VerificationCodeRateLimit::resolve_item_key(Some("bad")),
        "invalid"
    );
    assert_eq!(
        VerificationCodeRateLimit::resolve_channel_key("/user-sms", Some("P1")),
        "add_user-sms:p1"
    );
    assert_eq!(
        VerificationCodeRateLimit::resolve_channel_key("/user-sms", None),
        "add_user-sms:none"
    );

    for b in [
        VerificationCodeRateLimitBucket::Verify,
        VerificationCodeRateLimitBucket::Resend,
        VerificationCodeRateLimitBucket::Add,
    ] {
        assert!(vc_rl.enforce(b, "i1", "u1", "203.0.113.7").await.is_none());
        assert_eq!(
            vc_rl
                .enforce(b, "i1", "u1", "203.0.113.7")
                .await
                .ok_or("429")?
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }
    assert!(VerificationCodeRateLimit::new(
        failing.clone(),
        VerificationCodeRateLimitConfig::default()
    )
    .enforce(
        VerificationCodeRateLimitBucket::Verify,
        "i1",
        "u1",
        "203.0.113.7"
    )
    .await
    .is_none());

    // 9. WrongClusterKeyLimit (10 distinct/IP, 100/IPv6 /64, private IPs exempt, fail-open)
    let wkl = WrongClusterKeyLimit::new(store.clone());
    // Private IP exempt even after 20 distinct wrong keys
    for i in 0..20 {
        assert_eq!(wkl.check("10.0.0.5", Some(&format!("k{i}"))).await, None);
    }
    // Same wrong key repeated 30 times never exceeds limit
    for _ in 0..30 {
        assert_eq!(wkl.check("203.0.113.88", Some("same-old-key")).await, None);
    }
    // 9 more distinct keys = 10 total allowed; 11th triggers 429
    for i in 0..9 {
        assert_eq!(
            wkl.check("203.0.113.88", Some(&format!("d{i}"))).await,
            None
        );
    }
    let ref1 = wkl
        .check("203.0.113.88", Some("d-eleventh"))
        .await
        .ok_or("expected refusal")?;
    assert!(ref1.is_first_refusal_in_window && ref1.retry_after_seconds >= 1);
    // Once over limit, even right key (`None`) is refused
    let ref2 = wkl
        .check("203.0.113.88", None)
        .await
        .ok_or("expected refusal on right key")?;
    assert!(!ref2.is_first_refusal_in_window);

    // IPv6 /64 aggregate (100 distinct across different addresses in same /64)
    for host in 0..10 {
        for k in 0..10 {
            let ip = format!("2001:db8:abcd:1::{:x}", host + 1);
            assert_eq!(wkl.check(&ip, Some(&format!("h{host}-k{k}"))).await, None);
        }
    }
    let net_ref = wkl
        .check("2001:db8:abcd:1::ff", Some("101st-distinct"))
        .await
        .ok_or("expected /64 refusal")?;
    assert_eq!(
        net_ref.ipv6_network_64.as_deref(),
        Some("2001:db8:abcd:1::/64")
    );
    assert!(net_ref.is_first_refusal_in_window);
    let net_ref2 = wkl
        .check("2001:db8:abcd:1::fe", None)
        .await
        .ok_or("expected /64 follow-up refusal")?;
    assert!(!net_ref2.is_first_refusal_in_window);

    // Store outage fails open
    assert_eq!(
        WrongClusterKeyLimit::new(failing)
            .check("203.0.113.99", Some("k"))
            .await,
        None
    );

    Ok(())
}

// ============================================================================
// 3. Auth & Webhook Middleware Tests
// ============================================================================

#[tokio::test]
async fn cluster_key_authorization_middleware_enforces_all_invariants(
) -> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(InMemoryRateLimitStore::new());
    let wkl = Arc::new(WrongClusterKeyLimit::new(store));

    // Fallback HMAC derivation when configured secret is a shipped placeholder
    let auth = Arc::new(ClusterKeyAuthorization::new(
        Some("please-change-this-to-random-value".to_string()),
        "install-signing-key-xyz",
        wkl.clone(),
        ClientIpResolver::default(),
    ));
    let expected = auth.expected_wire_key();
    assert_eq!(expected.len(), 64);

    // Non-shipped explicit secret with special characters gets URI-encoded
    let explicit = ClusterKeyAuthorization::new(
        Some("my+secret/key=1".to_string()),
        "unused",
        wkl.clone(),
        ClientIpResolver::default(),
    );
    assert_eq!(explicit.expected_wire_key(), "my%2Bsecret%2Fkey%3D1");
    assert!(explicit.is_accepted_key("my%2Bsecret%2Fkey%3D1"));
    assert!(!explicit.is_accepted_key(""));
    assert!(!explicit.is_accepted_key("secret"));
    assert!(!explicit.is_accepted_key("please-change-this%2Dto-random-value"));
    assert_eq!(explicit.wrong_key_digest(None), "not-text");

    let mut hdrs = HeaderMap::new();
    hdrs.insert(CLUSTER_KEY_HEADER, HeaderValue::from_static("val"));
    hdrs.insert("x-clusterkey", HeaderValue::from_static("val"));
    hdrs.insert("x-keep", HeaderValue::from_static("yes"));
    let stripped = ClusterKeyAuthorization::without_cluster_key_headers(&hdrs);
    assert!(!stripped.contains_key(CLUSTER_KEY_HEADER));
    assert!(!stripped.contains_key("x-clusterkey"));
    assert_eq!(
        stripped.get("x-keep").and_then(|v| v.to_str().ok()),
        Some("yes")
    );

    let auth_c = auth.clone();
    let app = Router::new()
        .route("/internal", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            auth_c.clone().authorize_request(req, next)
        }));

    // 1. Valid key in `clusterkey` and `x-clusterkey`
    for hdr_name in [CLUSTER_KEY_HEADER, "x-clusterkey"] {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/internal")
            .header(hdr_name, &expected)
            .body(Body::empty())?;
        assert_eq!(app.clone().oneshot(req).await?.status(), StatusCode::OK);
    }

    // 2. Query param carrying clusterkey or x-cluster-key rejected with 400
    for q in ["clusterkey=abc", "X-Cluster-Key=abc", "xclusterkey=abc"] {
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/internal?{q}"))
            .header(CLUSTER_KEY_HEADER, &expected)
            .body(Body::empty())?;
        assert_eq!(
            app.clone().oneshot(req).await?.status(),
            StatusCode::BAD_REQUEST
        );
    }

    // 3. Missing header -> 400; shipped placeholder -> 400; repeated header -> 400
    let missing = Request::builder()
        .method(Method::POST)
        .uri("/internal")
        .body(Body::empty())?;
    assert_eq!(
        app.clone().oneshot(missing).await?.status(),
        StatusCode::BAD_REQUEST
    );

    let shipped = Request::builder()
        .method(Method::POST)
        .uri("/internal")
        .header(CLUSTER_KEY_HEADER, "secret")
        .body(Body::empty())?;
    assert_eq!(
        app.clone().oneshot(shipped).await?.status(),
        StatusCode::BAD_REQUEST
    );

    let repeated = Request::builder()
        .method(Method::POST)
        .uri("/internal")
        .header("x-forwarded-for", "10.0.0.1")
        .header(CLUSTER_KEY_HEADER, "wrong-a")
        .header(CLUSTER_KEY_HEADER, "wrong-b")
        .body(Body::empty())?;
    assert_eq!(
        app.clone().oneshot(repeated).await?.status(),
        StatusCode::BAD_REQUEST
    );

    // 4. 10 distinct wrong keys -> 400; 11th -> 429 + Retry-After; 12th with RIGHT key -> still 429!
    for i in 0..10 {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/internal")
            .header("x-forwarded-for", "203.0.113.55")
            .header(CLUSTER_KEY_HEADER, format!("wrong-key-{i}"))
            .body(Body::empty())?;
        assert_eq!(
            app.clone().oneshot(req).await?.status(),
            StatusCode::BAD_REQUEST
        );
    }
    let blocked = Request::builder()
        .method(Method::POST)
        .uri("/internal")
        .header("x-forwarded-for", "203.0.113.55")
        .header(CLUSTER_KEY_HEADER, "wrong-key-11")
        .body(Body::empty())?;
    let resp429 = app.clone().oneshot(blocked).await?;
    assert_eq!(resp429.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(resp429.headers().contains_key(header::RETRY_AFTER));

    let blocked_even_right = Request::builder()
        .method(Method::POST)
        .uri("/internal")
        .header("x-forwarded-for", "203.0.113.55")
        .header(CLUSTER_KEY_HEADER, &expected)
        .body(Body::empty())?;
    assert_eq!(
        app.clone().oneshot(blocked_even_right).await?.status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    Ok(())
}

#[derive(Debug)]
struct CustomMcpPolicy {
    user_blocked: bool,
    project_blocked: bool,
    is_member: bool,
}

#[async_trait]
impl McpDelegationPolicyCheck for CustomMcpPolicy {
    async fn is_user_blocked(&self, _user_id: &str) -> bool {
        self.user_blocked
    }
    async fn is_project_blocked(&self, _project_id: &str) -> bool {
        self.project_blocked
    }
    async fn is_project_member(&self, _user_id: &str, _project_id: &str) -> bool {
        self.is_member
    }
}

#[tokio::test]
async fn mcp_delegation_slack_whatsapp_and_telemetry_disabled_middleware(
) -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let signing_key = "mcp-test-signing-key";
    let claims = McpDelegationClaims {
        user_id: "11111111-1111-1111-1111-111111111111".to_string(),
        user_email: "dev@example.com".to_string(),
        user_name: "Dev User".to_string(),
        project_id: "22222222-2222-2222-2222-222222222222".to_string(),
        grant_id: "33333333-3333-3333-3333-333333333333".to_string(),
        client_id: "claude-desktop".to_string(),
        client_name: "Claude Desktop".to_string(),
        can_write: false,
    };

    let token = sign_mcp_delegation_token(
        &claims,
        signing_key,
        1_700_000_000_000,
        MCP_DELEGATION_TTL_SECONDS,
    )
    .ok_or("sign token")?;
    assert_eq!(
        verify_mcp_delegation_token(&token, signing_key, 1_700_000_030_000),
        Some(claims.clone())
    );
    // Expired at 60s
    assert_eq!(
        verify_mcp_delegation_token(&token, signing_key, 1_700_000_060_000),
        None
    );
    // Issued > 5 min in the future fails clock skew check
    assert_eq!(
        verify_mcp_delegation_token(&token, signing_key, 1_700_000_000_000 - 301_000),
        None
    );
    // Wrong key / tampered / malformed / too long / bad claims
    assert_eq!(
        verify_mcp_delegation_token(&token, "wrong-key", 1_700_000_000_000),
        None
    );
    assert_eq!(
        verify_mcp_delegation_token("v2.abc.def", signing_key, 1_700_000_000_000),
        None
    );
    assert_eq!(
        verify_mcp_delegation_token(&"a".repeat(5000), signing_key, 1_700_000_000_000),
        None
    );
    let mut bad_claims = claims.clone();
    bad_claims.user_email = "not-an-email".to_string();
    assert_eq!(
        sign_mcp_delegation_token(&bad_claims, signing_key, 1_700_000_000_000, 60),
        None
    );

    // Middleware happy path: pins tenant_id, forces is_master_admin=false, is_read_only=true, strips is-multi-tenant-query
    let mcp_auth = Arc::new(
        McpDelegationAuthorization::new(true, signing_key, Arc::new(AllowAllMcpPolicyCheck))
            .with_clock(clock.clone()),
    );
    let mcp_auth_c = mcp_auth.clone();
    let mcp_app = Router::new()
        .route(
            "/api/incident",
            get(
                |headers: HeaderMap, Extension(ctx): Extension<McpDelegationContext>| async move {
                    assert!(!headers.contains_key("is-multi-tenant-query"));
                    assert_eq!(ctx.tenant_id, "22222222-2222-2222-2222-222222222222");
                    assert!(!ctx.is_master_admin);
                    assert!(ctx.is_read_only);
                    StatusCode::OK
                },
            ),
        )
        .layer(from_fn(move |req, next| {
            mcp_auth_c.clone().authorize_request(req, next)
        }));

    let ok_req = Request::builder()
        .uri("/api/incident")
        .header(MCP_DELEGATION_HEADER, &token)
        .header("is-multi-tenant-query", "true")
        .body(Body::empty())?;
    assert!(McpDelegationAuthorization::has_delegation_token(
        ok_req.headers()
    ));
    assert_eq!(
        mcp_app.clone().oneshot(ok_req).await?.status(),
        StatusCode::OK
    );

    // Combining apikey + delegation -> 400
    let dual_req = Request::builder()
        .uri("/api/incident")
        .header(MCP_DELEGATION_HEADER, &token)
        .header("apikey", "k")
        .body(Body::empty())?;
    assert_eq!(
        mcp_app.clone().oneshot(dual_req).await?.status(),
        StatusCode::BAD_REQUEST
    );

    // Missing / repeated / invalid token -> 401
    let no_tok = Request::builder()
        .uri("/api/incident")
        .body(Body::empty())?;
    assert_eq!(
        mcp_app.clone().oneshot(no_tok).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let bad_tok = Request::builder()
        .uri("/api/incident")
        .header(MCP_DELEGATION_HEADER, "v1.bad.sig")
        .body(Body::empty())?;
    assert_eq!(
        mcp_app.clone().oneshot(bad_tok).await?.status(),
        StatusCode::UNAUTHORIZED
    );

    // Disabled -> 401; blocked user -> 401; blocked project -> 403; non-member -> 401
    for (enabled, policy, expected_status) in [
        (
            false,
            CustomMcpPolicy {
                user_blocked: false,
                project_blocked: false,
                is_member: true,
            },
            StatusCode::UNAUTHORIZED,
        ),
        (
            true,
            CustomMcpPolicy {
                user_blocked: true,
                project_blocked: false,
                is_member: true,
            },
            StatusCode::UNAUTHORIZED,
        ),
        (
            true,
            CustomMcpPolicy {
                user_blocked: false,
                project_blocked: true,
                is_member: true,
            },
            StatusCode::FORBIDDEN,
        ),
        (
            true,
            CustomMcpPolicy {
                user_blocked: false,
                project_blocked: false,
                is_member: false,
            },
            StatusCode::UNAUTHORIZED,
        ),
    ] {
        let gate = Arc::new(
            McpDelegationAuthorization::new(enabled, signing_key, Arc::new(policy))
                .with_clock(clock.clone()),
        );
        let app = Router::new()
            .route("/x", get(|| async { StatusCode::OK }))
            .layer(from_fn(move |req, next| {
                gate.clone().authorize_request(req, next)
            }));
        let req = Request::builder()
            .uri("/x")
            .header(MCP_DELEGATION_HEADER, &token)
            .body(Body::empty())?;
        assert_eq!(app.oneshot(req).await?.status(), expected_status);
    }

    // SlackAuthorization
    let replay_store = Arc::new(InMemoryRateLimitStore::with_clock(clock.clone()));
    let slack_hits = Arc::new(AtomicUsize::new(0));
    let slack_hits_c = slack_hits.clone();
    let slack_auth = Arc::new(
        SlackAuthorization::new(Some("slack-secret".to_string()), replay_store)
            .with_clock(clock.clone()),
    );
    let slack_c = slack_auth.clone();
    let slack_app = Router::new()
        .route(
            "/slack/events",
            post({
                let h = slack_hits_c.clone();
                move || async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "processed")
                }
            }),
        )
        .route(
            "/slack/options-load",
            post({
                let h = slack_hits_c;
                move || async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "options")
                }
            }),
        )
        .layer(from_fn(move |req, next| {
            slack_c.clone().authorize_request(req, next)
        }));

    let ts = 1_700_000_000i64;
    let body = br#"{"type":"event_callback","event":{"text":"hi"}}"#;
    let sig = SlackAuthorization::sign_body("slack-secret", ts, body);

    // 1st delivery succeeds and invokes handler; 2nd identical delivery is replay -> 200 empty, handler skipped!
    let r1 = slack_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/slack/events")
                .header("x-slack-request-timestamp", ts.to_string())
                .header("x-slack-signature", &sig)
                .body(Body::from(body.as_slice()))?,
        )
        .await?;
    assert_eq!(r1.status(), StatusCode::OK);
    assert_eq!(to_bytes(r1.into_body(), 1024).await?.as_ref(), b"processed");
    assert_eq!(slack_hits.load(Ordering::SeqCst), 1);

    let r2 = slack_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/slack/events")
                .header("x-slack-request-timestamp", ts.to_string())
                .header("x-slack-signature", &sig)
                .body(Body::from(body.as_slice()))?,
        )
        .await?;
    assert_eq!(r2.status(), StatusCode::OK);
    assert!(to_bytes(r2.into_body(), 1024).await?.is_empty());
    assert_eq!(slack_hits.load(Ordering::SeqCst), 1);

    // /slack/options-load and url_verification skip replay guard
    let opt_sig = SlackAuthorization::sign_body("slack-secret", ts, b"payload=1");
    for _ in 0..2 {
        let r = slack_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/slack/options-load")
                    .header("x-slack-request-timestamp", ts.to_string())
                    .header("x-slack-signature", &opt_sig)
                    .body(Body::from("payload=1"))?,
            )
            .await?;
        assert_eq!(r.status(), StatusCode::OK);
    }
    assert_eq!(slack_hits.load(Ordering::SeqCst), 3);

    let uv_body = br#"{"type":"url_verification","challenge":"abc"}"#;
    let uv_sig = SlackAuthorization::sign_body("slack-secret", ts, uv_body);
    for _ in 0..2 {
        let r = slack_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/slack/events")
                    .header("x-slack-request-timestamp", ts.to_string())
                    .header("x-slack-signature", &uv_sig)
                    .header("content-type", "application/json")
                    .body(Body::from(uv_body.as_slice()))?,
            )
            .await?;
        assert_eq!(r.status(), StatusCode::OK);
    }
    assert_eq!(slack_hits.load(Ordering::SeqCst), 5);

    // Bad timestamp / stale / bad signature / missing secret / failing replay store (503)
    for (ts_hdr, sig_hdr) in [
        ("not-digits", sig.as_str()),
        ("1699999000", sig.as_str()),
        ("1700000000", "bad-prefix"),
        ("1700000000", "v0=short"),
        ("1700000000", &format!("v0={}", "0".repeat(64))),
    ] {
        let r = slack_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/slack/events")
                    .header("x-slack-request-timestamp", ts_hdr)
                    .header("x-slack-signature", sig_hdr)
                    .body(Body::from(body.as_slice()))?,
            )
            .await?;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }

    let slack_no_secret = Arc::new(SlackAuthorization::new(
        None,
        Arc::new(InMemoryRateLimitStore::new()),
    ));
    let app_no_sec = Router::new()
        .route("/s", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            slack_no_secret.clone().authorize_request(req, next)
        }));
    assert_eq!(
        app_no_sec
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/s")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    let slack_fail_store = Arc::new(
        SlackAuthorization::new(
            Some("slack-secret".to_string()),
            Arc::new(FailingRateLimitStore),
        )
        .with_clock(clock.clone()),
    );
    let app_fail_store = Router::new()
        .route("/s", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            slack_fail_store.clone().authorize_request(req, next)
        }));
    assert_eq!(
        app_fail_store
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/s")
                    .header("x-slack-request-timestamp", ts.to_string())
                    .header("x-slack-signature", &sig)
                    .body(Body::from(body.as_slice()))?,
            )
            .await?
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    // WhatsAppAuthorization
    let wa = Arc::new(WhatsAppAuthorization::new(Some("wa-secret".to_string())));
    let wa_c = wa.clone();
    let wa_app = Router::new()
        .route("/wa", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            wa_c.clone().authorize_request(req, next)
        }));
    let wa_sig = WhatsAppAuthorization::sign_body("wa-secret", b"hello-wa");
    assert_eq!(
        wa_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/wa")
                    .header("x-hub-signature-256", &wa_sig)
                    .body(Body::from("hello-wa"))?,
            )
            .await?
            .status(),
        StatusCode::OK
    );
    for bad_hdr in [
        None,
        Some("md5=123"),
        Some("sha256=short"),
        Some(&format!("sha256={}", "a".repeat(64))),
    ] {
        let mut b = Request::builder().method(Method::POST).uri("/wa");
        if let Some(h) = bad_hdr {
            b = b.header("x-hub-signature-256", h);
        }
        assert_eq!(
            wa_app
                .clone()
                .oneshot(b.body(Body::from("hello-wa"))?)
                .await?
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    let wa_missing_sec = Arc::new(WhatsAppAuthorization::new(None));
    let wa_missing_app = Router::new()
        .route("/wa", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            wa_missing_sec.clone().authorize_request(req, next)
        }));
    assert_eq!(
        wa_missing_app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/wa")
                    .header("x-hub-signature-256", &wa_sig)
                    .body(Body::from("hello-wa"))?,
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    // TelemetryIngestionDisabled
    let disabled_hits = Arc::new(AtomicUsize::new(0));
    let dh = disabled_hits.clone();
    let gate_on = TelemetryIngestionDisabled::from_env(&EnvSource::from_pairs([(
        "DISABLE_TELEMETRY_INGESTION",
        "true",
    )]));
    assert!(gate_on.disabled);
    let app_dis = Router::new()
        .route(
            "/otlp",
            post(move || {
                let c = dh.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    StatusCode::ACCEPTED
                }
            }),
        )
        .layer(from_fn(move |req, next| gate_on.handle(req, next)));
    let r = app_dis
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp")
                .body(Body::from("data"))?,
        )
        .await?;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(disabled_hits.load(Ordering::SeqCst), 0);

    let gate_off = TelemetryIngestionDisabled::new(false);
    let app_en = Router::new()
        .route("/otlp", post(|| async { StatusCode::ACCEPTED }))
        .layer(from_fn(move |req, next| gate_off.handle(req, next)));
    assert_eq!(
        app_en
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/otlp")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::ACCEPTED
    );

    Ok(())
}

// ============================================================================
// 4. HTTP Guards Tests (Gzip, JsonTally, Multipart, Captcha, SameOrigin, CORS, CSP, Redirect)
// ============================================================================

#[tokio::test]
async fn gzip_request_body_and_json_element_tally() -> Result<(), Box<dyn std::error::Error>> {
    // Incremental JsonElementTally across arbitrary 1-byte chunks with escaped quotes & backslashes
    let sample = br#"{"key":"escaped \" \\\" quote","nums":[1,2,true,false,null]}"#;
    let mut whole = JsonElementTally::new(RequestBodyLimit::ordinary());
    assert!(whole.add(sample));
    let mut byte_by_byte = JsonElementTally::new(RequestBodyLimit::ordinary());
    for chunk in sample.chunks(1) {
        assert!(byte_by_byte.add(chunk));
    }
    assert_eq!(whole.count(), byte_by_byte.count());
    assert_eq!(whole.count().passed, None);

    // Objects/arrays/strings cap vs total values cap
    let mut obj_cap = JsonElementTally::new(RequestBodyLimit {
        bytes: 1024,
        values: 100,
        objects_arrays_and_strings: 2,
    });
    assert!(!obj_cap.add(br#"[[],[]]"#));
    assert_eq!(
        obj_cap.count().passed,
        Some(JsonElementLimit::ObjectsArraysAndStrings)
    );
    assert!(!obj_cap.add(b"1"));

    assert!(is_json_body_content_type(Some(
        "application/json; charset=utf-8"
    )));
    assert!(is_json_body_content_type(Some(
        "application/cloudevents+json"
    )));
    assert!(!is_json_body_content_type(Some("text/plain")));
    assert!(!is_json_body_content_type(None));

    let tight = GzipRequestBody::new(RequestBodyLimit {
        bytes: 512,
        values: 10,
        objects_arrays_and_strings: 10,
    });
    let _ = GzipRequestBody::default();
    assert_eq!(RequestBodyLimit::large().bytes, LARGE_REQUEST_BODY_BYTES);
    assert_eq!(
        RequestBodyLimit::large().values,
        LARGE_REQUEST_BODY_JSON_VALUES
    );

    // Direct inflate_bytes checks
    assert_eq!(tight.inflate_bytes(&[], true)?, Vec::<u8>::new());
    let valid_gz = gzip_compress(br#"{"ok":1}"#)?;
    assert_eq!(tight.inflate_bytes(&valid_gz, true)?, br#"{"ok":1}"#);
    assert_eq!(
        tight.inflate_bytes(&vec![0u8; 600], false),
        Err(GzipBodyError::TooLarge { limit: 512 })
    );
    assert_eq!(
        tight.inflate_bytes(b"not-gzip", false),
        Err(GzipBodyError::CorruptGzip)
    );

    // Decompression bomb (small gzip inflating to 4096 bytes > 512)
    let bomb_gz = gzip_compress(&vec![b'A'; 4096])?;
    assert!(bomb_gz.len() < 100);
    assert_eq!(
        tight.inflate_bytes(&bomb_gz, false),
        Err(GzipBodyError::TooLarge { limit: 512 })
    );

    // JSON value bomb (small gzip of 30 empty arrays > 10 values)
    let json_bomb_gz = gzip_compress(format!("[{}]", vec!["[]"; 30].join(",")).as_bytes())?;
    assert_eq!(
        tight.inflate_bytes(&json_bomb_gz, true),
        Err(GzipBodyError::TooManyJsonValues {
            passed: JsonElementLimit::Values,
            limit: 10
        })
    );

    // Axum middleware end-to-end
    let app = Router::new()
        .route(
            "/ingest",
            post(|headers: HeaderMap, body: axum::body::Bytes| async move {
                assert!(!headers.contains_key(header::CONTENT_ENCODING));
                (StatusCode::OK, body)
            }),
        )
        .layer(from_fn(move |req, next| tight.handle(req, next)));

    // Plain body passes untouched
    let plain_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/ingest")
                .body(Body::from("raw"))?,
        )
        .await?;
    assert_eq!(plain_resp.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(plain_resp.into_body(), 1024).await?.as_ref(),
        b"raw"
    );

    // Empty gzip body -> empty body 200
    let empty_gz_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/ingest")
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(empty_gz_resp.status(), StatusCode::OK);

    // Valid gzip JSON -> decompressed 200
    let ok_gz_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/ingest")
                .header(header::CONTENT_ENCODING, "gzip")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(valid_gz))?,
        )
        .await?;
    assert_eq!(ok_gz_resp.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(ok_gz_resp.into_body(), 1024).await?.as_ref(),
        br#"{"ok":1}"#
    );

    // Declared Content-Length > limit -> 413 + Connection: close
    let cl_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/ingest")
                .header(header::CONTENT_ENCODING, "gzip")
                .header(header::CONTENT_LENGTH, "999999")
                .body(Body::from("x"))?,
        )
        .await?;
    assert_eq!(cl_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        cl_resp
            .headers()
            .get(header::CONNECTION)
            .and_then(|v| v.to_str().ok()),
        Some("close")
    );

    // Bomb -> 413 + Connection: close; JSON bomb -> 413 + Connection: close; Corrupt -> 400 + Connection: close
    for (ct, payload, expected) in [
        ("text/plain", bomb_gz, StatusCode::PAYLOAD_TOO_LARGE),
        (
            "application/json",
            json_bomb_gz,
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            "text/plain",
            b"corrupt-bytes".to_vec(),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/ingest")
                    .header(header::CONTENT_ENCODING, "gzip")
                    .header(header::CONTENT_TYPE, ct)
                    .body(Body::from(payload))?,
            )
            .await?;
        assert_eq!(r.status(), expected);
        assert_eq!(
            r.headers()
                .get(header::CONNECTION)
                .and_then(|v| v.to_str().ok()),
            Some("close")
        );
    }

    Ok(())
}

#[tokio::test]
async fn multipart_form_data_enforces_limits_nesting_and_malformed_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    // Downward clamping only
    let def = MultipartLimits::default();
    assert_eq!(def.max_files, 50);
    assert_eq!(def.max_parts, 250);
    assert_eq!(def.with_max_files(999).max_files, 50);
    assert_eq!(def.with_max_files(0).max_files, 1);
    assert_eq!(def.with_max_files(3).max_parts, 203);

    let limits = MultipartLimits {
        max_file_size: 10,
        max_field_size: 10,
        max_files: 1,
        max_fields: 1,
        max_parts: 2,
        max_field_nesting_depth: 0,
        max_body_bytes: 2048,
    };
    let parser = MultipartFormData::new(limits);

    let ct = "multipart/form-data; boundary=\"----B\"";
    let valid_body = concat!(
        "------B\r\n",
        "Content-Disposition: form-data; name=\"title\"\r\n\r\n",
        "hello\r\n",
        "------B\r\n",
        "Content-Disposition: form-data; name=\"upload\"; filename=\"a.txt\"\r\n",
        "Content-Type: text/plain\r\n\r\n",
        "0123456789\r\n",
        "------B--\r\n"
    );

    let app = Router::new()
        .route(
            "/upload",
            post(|ext: Option<Extension<ParsedMultipart>>| async move {
                match ext {
                    Some(Extension(mp)) => (
                        StatusCode::OK,
                        format!("fields={} files={}", mp.fields.len(), mp.files.len()),
                    ),
                    None => (StatusCode::OK, "non-multipart".to_string()),
                }
            }),
        )
        .layer(from_fn(move |req, next| parser.handle(req, next)));

    // Non-multipart passes through
    let non_mp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/upload")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(
        to_bytes(non_mp.into_body(), 1024).await?.as_ref(),
        b"non-multipart"
    );

    // Valid multipart (inclusive 10-byte file accepted)
    let ok_mp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/upload")
                .header(header::CONTENT_TYPE, ct)
                .body(Body::from(valid_body))?,
        )
        .await?;
    assert_eq!(ok_mp.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(ok_mp.into_body(), 1024).await?.as_ref(),
        b"fields=1 files=1"
    );

    // Limit breaches -> 413
    let oversize_file = "------B\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a.txt\"\r\n\r\n0123456789X\r\n------B--\r\n";
    let oversize_field =
        "------B\r\nContent-Disposition: form-data; name=\"t\"\r\n\r\n0123456789X\r\n------B--\r\n";
    let nested_field =
        "------B\r\nContent-Disposition: form-data; name=\"user[name]\"\r\n\r\nx\r\n------B--\r\n";
    let too_many_files = concat!(
        "------B\r\nContent-Disposition: form-data; name=\"f1\"; filename=\"1.txt\"\r\n\r\na\r\n",
        "------B\r\nContent-Disposition: form-data; name=\"f2\"; filename=\"2.txt\"\r\n\r\nb\r\n------B--\r\n"
    );
    let too_many_fields = concat!(
        "------B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\r\n",
        "------B\r\nContent-Disposition: form-data; name=\"b\"\r\n\r\n2\r\n------B--\r\n"
    );
    let too_many_parts = concat!(
        "------B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\r\n",
        "------B\r\nContent-Disposition: form-data; name=\"f1\"; filename=\"1.txt\"\r\n\r\nx\r\n",
        "------B\r\nContent-Disposition: form-data; name=\"b\"\r\n\r\n2\r\n------B--\r\n"
    );

    for body in [
        oversize_file,
        oversize_field,
        nested_field,
        too_many_files,
        too_many_fields,
        too_many_parts,
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/upload")
                    .header(header::CONTENT_TYPE, ct)
                    .body(Body::from(body))?,
            )
            .await?;
        assert_eq!(r.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    // Body exceeding max_body_bytes -> 413
    let huge = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/upload")
                .header(header::CONTENT_TYPE, ct)
                .body(Body::from(vec![b'x'; 3000]))?,
        )
        .await?;
    assert_eq!(huge.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // Malformed multipart -> 400
    assert!(matches!(
        parser.parse(None, b""),
        Err(MultipartError::Malformed(_))
    ));
    assert!(matches!(
        parser.parse(Some("multipart/mixed; boundary=b"), b""),
        Err(MultipartError::Malformed(_))
    ));
    assert!(matches!(
        parser.parse(Some("multipart/form-data"), b""),
        Err(MultipartError::Malformed(_))
    ));
    for bad_body in [
        "no-boundary-here",
        "------B\r\nBadHeaderNoColon\r\n\r\nx\r\n------B--\r\n",
        "------B\r\nContent-Disposition: form-data\r\n\r\nx\r\n------B--\r\n",
        "------B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nunclosed",
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/upload")
                    .header(header::CONTENT_TYPE, ct)
                    .body(Body::from(bad_body))?,
            )
            .await?;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }

    Ok(())
}

#[tokio::test]
async fn captcha_same_origin_cors_csp_and_redirect_guards() -> Result<(), Box<dyn std::error::Error>>
{
    // 1. CaptchaVerifier against mock Axum hCaptcha endpoint
    let mock_hcaptcha = Router::new().route(
        "/siteverify",
        post(|body: String| async move {
            if body.contains("secret=sec-key")
                && body.contains("response=good-tok")
                && body.contains("remoteip=1.2.3.4")
            {
                (StatusCode::OK, r#"{"success":true}"#)
            } else {
                (StatusCode::OK, r#"{"success":false}"#)
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_hcaptcha).await;
    });

    let disabled = CaptchaVerifier::from_env(&EnvSource::new());
    assert!(!disabled.is_enabled());
    disabled.verify(None, None).await?;

    let no_secret = CaptchaVerifier::new(true, None);
    assert_eq!(
        no_secret.verify(Some("t"), None).await,
        Err(CaptchaError::VerificationFailed)
    );
    assert_eq!(
        CaptchaError::MissingToken.into_response().status(),
        StatusCode::BAD_REQUEST
    );

    let enabled = CaptchaVerifier::from_env(&EnvSource::from_pairs([
        ("CAPTCHA_ENABLED", "true"),
        ("CAPTCHA_SECRET_KEY", "sec-key"),
    ]))
    .with_verify_url(format!("http://{addr}/siteverify"))
    .with_timeout(Duration::from_secs(2));
    assert!(enabled.is_enabled());
    assert_eq!(
        enabled.verify(Some("   "), None).await,
        Err(CaptchaError::MissingToken)
    );
    enabled.verify(Some("good-tok"), Some("1.2.3.4")).await?;
    assert_eq!(
        enabled.verify(Some("bad-tok"), Some("1.2.3.4")).await,
        Err(CaptchaError::VerificationFailed)
    );
    srv.abort();

    // 2. SameOriginRequest
    assert_eq!(
        SameOriginRequest::instance_origin("https://", "app.oneuptime.com:443"),
        Some("https://app.oneuptime.com".to_string())
    );
    assert_eq!(
        SameOriginRequest::instance_origin("http", "localhost:3000"),
        Some("http://localhost:3000".to_string())
    );
    assert_eq!(SameOriginRequest::instance_origin("https", ""), None);
    assert_eq!(
        SameOriginRequest::instance_origin("ftp", "example.com"),
        None
    );

    let mut same_h = HeaderMap::new();
    same_h.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    same_h.insert(
        "origin",
        HeaderValue::from_static("https://app.oneuptime.com"),
    );
    same_h.insert("x-page-script", HeaderValue::from_static("1"));
    same_h.insert(
        "content-type",
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    assert!(!SameOriginRequest::is_foreign_page_request(
        &same_h,
        Some("https://app.oneuptime.com")
    ));
    assert!(SameOriginRequest::is_foreign_page_request(
        &same_h,
        Some("https://other.example")
    ));
    assert!(SameOriginRequest::is_foreign_page_request(&same_h, None));
    assert!(!SameOriginRequest::is_foreign_page_request_to_host(
        &same_h,
        Some("app.oneuptime.com")
    ));
    assert!(SameOriginRequest::is_foreign_page_request_to_host(
        &same_h,
        Some("status.example.com")
    ));
    assert!(SameOriginRequest::is_foreign_page_request_to_host(
        &same_h, None
    ));
    assert!(SameOriginRequest::has_page_script_header(
        &same_h,
        "x-page-script",
        "1"
    ));
    assert!(!SameOriginRequest::has_page_script_header(
        &same_h,
        "x-page-script",
        ""
    ));
    assert!(SameOriginRequest::is_json_content_type(&same_h));

    let mut cross_h = HeaderMap::new();
    cross_h.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
    assert!(SameOriginRequest::is_foreign_page_request(
        &cross_h,
        Some("https://app.oneuptime.com")
    ));
    assert!(SameOriginRequest::is_foreign_page_request_to_host(
        &cross_h,
        Some("app.oneuptime.com")
    ));

    let mut null_orig = HeaderMap::new();
    null_orig.insert("origin", HeaderValue::from_static("null"));
    assert!(SameOriginRequest::is_foreign_page_request(
        &null_orig,
        Some("https://app.oneuptime.com")
    ));
    assert!(SameOriginRequest::is_foreign_page_request_to_host(
        &null_orig,
        Some("app.oneuptime.com")
    ));
    assert!(!SameOriginRequest::is_foreign_page_request(
        &HeaderMap::new(),
        Some("https://app.oneuptime.com")
    ));
    assert!(!SameOriginRequest::is_foreign_page_request_to_host(
        &HeaderMap::new(),
        Some("app.oneuptime.com")
    ));

    // 3. CorsConfig + CloudEvents OPTIONS bypass
    let cors_cfg = CorsConfig::default();
    let cors_app = Router::new()
        .route("/api/test", get(|| async { StatusCode::OK }))
        .route(
            "/mcp",
            get(|| async { [(header::ACCESS_CONTROL_EXPOSE_HEADERS, "WWW-Authenticate")] }),
        )
        .route(
            "/webhook",
            options(|headers: HeaderMap| async move {
                CorsConfig::cloud_events_validation_response(&headers)
                    .unwrap_or_else(|| StatusCode::BAD_REQUEST.into_response())
            }),
        )
        .layer(from_fn(move |req, next| cors_cfg.clone().handle(req, next)));

    // Browser preflight OPTIONS -> 204 reflecting Access-Control-Request-Headers + max-age 86400 + exposed headers
    let preflight = cors_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/api/test")
                .header("access-control-request-method", "POST")
                .header(
                    "access-control-request-headers",
                    "X-Custom-One, Authorization",
                )
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
            .and_then(|v| v.to_str().ok()),
        Some("X-Custom-One, Authorization")
    );
    assert_eq!(
        preflight
            .headers()
            .get(header::ACCESS_CONTROL_MAX_AGE)
            .and_then(|v| v.to_str().ok()),
        Some("86400")
    );
    assert_eq!(
        preflight.headers().get(header::ACCESS_CONTROL_EXPOSE_HEADERS).and_then(|v| v.to_str().ok()),
        Some("x-oneuptime-replay-directive, x-oneuptime-replay-config-epoch, x-oneuptime-replay-reason, Retry-After, x-oneuptime-fields-left-out, x-oneuptime-write-warning, x-request-id")
    );

    // A route that says itself what it exposes is not written over
    let own = cors_app
        .clone()
        .oneshot(Request::builder().uri("/mcp").body(Body::empty())?)
        .await?;
    let exposed: Vec<_> = own
        .headers()
        .get_all(header::ACCESS_CONTROL_EXPOSE_HEADERS)
        .iter()
        .collect();
    assert_eq!(exposed, ["WWW-Authenticate"]);

    // Normal GET carries exposed headers
    let normal = cors_app
        .clone()
        .oneshot(Request::builder().uri("/api/test").body(Body::empty())?)
        .await?;
    assert_eq!(normal.status(), StatusCode::OK);
    assert!(normal
        .headers()
        .contains_key(header::ACCESS_CONTROL_EXPOSE_HEADERS));

    // CloudEvents OPTIONS validation bypasses CORS and echoes WebHook-Allowed-Origin
    let ce = cors_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/webhook")
                .header("webhook-request-origin", "eventgrid.azure.net")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(ce.status(), StatusCode::OK);
    assert_eq!(
        ce.headers()
            .get(CLOUD_EVENTS_ALLOWED_ORIGIN_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("eventgrid.azure.net")
    );
    assert_eq!(
        ce.headers()
            .get(CLOUD_EVENTS_ALLOWED_RATE_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("*")
    );

    // Invalid CloudEvents hostname rejected
    let bad_ce = cors_app
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/webhook")
                .header("webhook-request-origin", "bad host/evil")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bad_ce.status(), StatusCode::BAD_REQUEST);

    // 4. StatusPageContentSecurityPolicy, on the index documents status pages render
    let document = || async {
        let mut rendered = StatusCode::OK.into_response();
        rendered.extensions_mut().insert(StatusPageIndexDocument);
        rendered
    };
    let csp_app = Router::new()
        .route("/status-page", get(document))
        .route("/status-page/", get(document))
        .route("/status-page/{slug}", get(document))
        .route("/status-pages", get(document))
        .route("/dashboard", get(document))
        .layer(from_fn(StatusPageContentSecurityPolicy::handle));

    for path in ["/status-page", "/status-page/", "/status-page/my-org"] {
        let r = csp_app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty())?)
            .await?;
        assert_eq!(
            r.headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some(STATUS_PAGE_FALLBACK_CSP),
            "{path}"
        );
    }
    for path in ["/status-pages", "/dashboard"] {
        let r = csp_app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty())?)
            .await?;
        assert!(
            !r.headers().contains_key(header::CONTENT_SECURITY_POLICY),
            "{path}"
        );
    }

    // 5. RedirectTarget
    assert_eq!(
        RedirectTarget::validate_same_origin("/docs/intro"),
        Ok("/docs/intro".to_string())
    );
    for bad in [
        "",
        "//evil.com",
        "https://evil.com",
        "javascript:alert(1)",
        "/\\evil.com",
        "/ok\r\nX-Injected: 1",
        "/ok\x7f",
        "relative",
    ] {
        assert!(RedirectTarget::validate_same_origin(bad).is_err(), "{bad}");
    }
    assert_eq!(
        RedirectTarget::with_query_of("/old?utm_source=x&a=1%202", "/new"),
        "/new?utm_source=x&a=1%202"
    );
    assert_eq!(
        RedirectTarget::with_query_of("/old?b=2", "/new?a=1"),
        "/new?a=1&b=2"
    );
    assert_eq!(RedirectTarget::with_query_of("/old", "/new"), "/new");
    assert_eq!(RedirectTarget::with_query_of("/old?", "/new"), "/new");

    Ok(())
}

#[tokio::test]
async fn security_edge_cases_boost_coverage() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Long >64-byte secrets exercise RFC 2104 key hashing branch in auth_middleware
    let long_secret = "s".repeat(80);
    let wa_long_sig = WhatsAppAuthorization::sign_body(&long_secret, b"payload");
    let wa_long = Arc::new(WhatsAppAuthorization::new(Some(long_secret.clone())));
    let wa_app = Router::new()
        .route("/wa", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            wa_long.clone().authorize_request(req, next)
        }));
    assert_eq!(
        wa_app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/wa")
                    .header("x-hub-signature-256", wa_long_sig)
                    .body(Body::from("payload"))?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    // Non-UTF-8 MCP delegation header & bad envelope fields
    let mcp = Arc::new(McpDelegationAuthorization::new(
        true,
        "sig-key",
        Arc::new(AllowAllMcpPolicyCheck),
    ));
    let mcp_c = mcp.clone();
    let mcp_app = Router::new()
        .route("/m", get(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            mcp_c.clone().authorize_request(req, next)
        }));
    let bad_utf8_req = Request::builder()
        .uri("/m")
        .header(MCP_DELEGATION_HEADER, HeaderValue::from_bytes(&[0xff])?)
        .body(Body::empty())?;
    assert_eq!(
        mcp_app.oneshot(bad_utf8_req).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        verify_mcp_delegation_token(
            "v1.bad!chars.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "k",
            0
        ),
        None
    );

    // 2. Clock & CacheRateLimitStore expired counters, malformed JSON, IPv6 /64 distinct refusal
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    clock.set_ms(1_700_000_005_000);
    assert_eq!(clock.now_ms(), 1_700_000_005_000);
    assert!(SystemClock.now_ms() > 0);

    let local = Arc::new(LocalCacheBackend::new(100));
    let cstore = CacheRateLimitStore::new(local.clone()).with_clock(clock.clone());
    assert_eq!(cstore.now_ms(), 1_700_000_005_000);
    assert_eq!(cstore.increment_by("exp-k", 1, 5).await?, 1);
    clock.advance_ms(6_000);
    assert_eq!(cstore.get_count("exp-k").await?, 0);
    assert_eq!(cstore.increment_by("exp-k", 1, 5).await?, 1);

    // Distinct IPv6 /64 refusal on CacheRateLimitStore + value=None allowed
    assert_eq!(
        cstore
            .check_and_add_distinct("a1", Some("n1"), None, 1, 1, 60)
            .await?,
        DistinctRefusal::Allowed
    );
    assert_eq!(
        cstore
            .check_and_add_distinct("a1", Some("n1"), Some("v1"), 2, 1, 60)
            .await?,
        DistinctRefusal::Allowed
    );
    assert_eq!(
        cstore
            .check_and_add_distinct("a2", Some("n1"), Some("v2"), 2, 1, 60)
            .await?,
        DistinctRefusal::Ipv6Network {
            first_in_window: true
        }
    );
    assert_eq!(
        cstore
            .check_and_add_distinct("a3", Some("n1"), Some("v3"), 2, 1, 60)
            .await?,
        DistinctRefusal::Ipv6Network {
            first_in_window: false
        }
    );
    // Advance past distinct TTL so read_distinct_set observes expiry
    clock.advance_ms(61_000);
    assert_eq!(
        cstore
            .check_and_add_distinct("a1", Some("n1"), None, 2, 1, 60)
            .await?,
        DistinctRefusal::Allowed
    );
    // Corrupt cached JSON yields RateLimitStoreError::Unavailable
    local
        .set(
            "corrupt-counter",
            "not-json".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    assert!(cstore.get_count("corrupt-counter").await.is_err());
    assert!(cstore.increment_by("corrupt-counter", 1, 60).await.is_err());
    assert!(cstore.decrement_by("corrupt-counter", 1, 60).await.is_err());
    assert!(cstore
        .check_and_add_distinct("corrupt-counter", None, None, 1, 1, 60)
        .await
        .is_err());

    // 3. GzipRequestBody: compressed stream > limit (without Content-Length), truncated gzip,
    // JsonElementTally total Values cap vs ObjectsArraysAndStrings cap
    let tight = GzipRequestBody::new(RequestBodyLimit {
        bytes: 64,
        values: 4,
        objects_arrays_and_strings: 100,
    });
    let num_bomb_gz = gzip_compress(b"[1,2,3,4,5,6]")?;
    assert_eq!(
        tight.inflate_bytes(&num_bomb_gz, true),
        Err(GzipBodyError::TooManyJsonValues {
            passed: JsonElementLimit::Values,
            limit: 4
        })
    );
    let truncated_gz = &gzip_compress(b"hello world")?[..8];
    assert_eq!(
        tight.inflate_bytes(truncated_gz, false),
        Err(GzipBodyError::CorruptGzip)
    );

    // Compressed stream exceeding 64 bytes without Content-Length header
    let big_compressed = vec![0x1fu8; 100];
    let gz_app = Router::new()
        .route("/g", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| tight.handle(req, next)));
    let r_big = gz_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/g")
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Body::from(big_compressed))?,
        )
        .await?;
    assert_eq!(r_big.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let r_trunc = gz_app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/g")
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Body::from(truncated_gz.to_vec()))?,
        )
        .await?;
    assert_eq!(r_trunc.status(), StatusCode::BAD_REQUEST);

    // 4. MultipartFormData edge errors: invalid UTF-8 field, missing Content-Disposition,
    // body > max_body_bytes via parse(), bad delimiter tail
    let mp = MultipartFormData::new(MultipartLimits {
        max_body_bytes: 200,
        ..MultipartLimits::default()
    });
    let ct = Some("multipart/form-data; boundary=B");
    assert_eq!(
        mp.parse(ct, &vec![b'x'; 250]),
        Err(MultipartError::TooLarge { limit: 200 })
    );
    assert!(matches!(
        mp.parse(
            ct,
            b"--B\r\nContent-Type: text/plain\r\n\r\nhi\r\n--B--\r\n"
        ),
        Err(MultipartError::Malformed(_))
    ));
    assert!(matches!(
        mp.parse(ct, b"--Bbad"),
        Err(MultipartError::Malformed(_))
    ));
    let mut bad_utf8_mp = b"--B\r\nContent-Disposition: form-data; name=\"f\"\r\n\r\n".to_vec();
    bad_utf8_mp.extend_from_slice(&[0xff, 0xfe]);
    bad_utf8_mp.extend_from_slice(b"\r\n--B--\r\n");
    // busboy reads a field that is not UTF-8 with U+FFFD in place of what it cannot read.
    assert_eq!(
        mp.parse(ct, &bad_utf8_mp)?.fields,
        vec![MultipartField {
            name: "f".to_string(),
            value: "\u{FFFD}\u{FFFD}".to_string(),
        }]
    );

    // 5. CaptchaVerifier network error & non-JSON response
    let bad_hcaptcha = Router::new().route("/bad", post(|| async { (StatusCode::OK, "not-json") }));
    let l = TcpListener::bind("127.0.0.1:0").await?;
    let p = l.local_addr()?.port();
    let h = tokio::spawn(async move {
        let _ = axum::serve(l, bad_hcaptcha).await;
    });
    let bad_v = CaptchaVerifier::new(true, Some("s".to_string()))
        .with_verify_url(format!("http://127.0.0.1:{p}/bad"));
    assert_eq!(
        bad_v.verify(Some("tok"), None).await,
        Err(CaptchaError::VerificationFailed)
    );
    h.abort();
    let dead_v = CaptchaVerifier::new(true, Some("s".to_string()))
        .with_verify_url("http://127.0.0.1:1/unreachable")
        .with_timeout(Duration::from_millis(200));
    assert_eq!(
        dead_v.verify(Some("tok"), None).await,
        Err(CaptchaError::VerificationFailed)
    );

    // 6. SameOriginRequest & CorsConfig malformed headers
    let mut bad_origin = HeaderMap::new();
    bad_origin.insert("origin", HeaderValue::from_static("not-a-valid-url"));
    assert!(SameOriginRequest::is_foreign_page_request(
        &bad_origin,
        Some("https://app.oneuptime.com")
    ));
    assert!(SameOriginRequest::is_foreign_page_request_to_host(
        &bad_origin,
        Some("app.oneuptime.com")
    ));
    let mut repeated_origin = HeaderMap::new();
    repeated_origin.append("webhook-request-origin", HeaderValue::from_static("a.com"));
    repeated_origin.append("webhook-request-origin", HeaderValue::from_static("b.com"));
    // Node joins a repeated header into one string: still a handshake, but its
    // "a.com, b.com" is no host name, so it is not answered.
    assert!(CorsConfig::is_cloud_events_validation(
        &Method::OPTIONS,
        &repeated_origin
    ));
    assert!(CorsConfig::cloud_events_validation_response(&repeated_origin).is_none());

    let mut bad_host = HeaderMap::new();
    bad_host.insert(
        "webhook-request-origin",
        HeaderValue::from_static("-bad.example.com"),
    );
    assert!(CorsConfig::cloud_events_validation_response(&bad_host).is_none());

    // 7. ClientIp non-IP & IPv4-mapped canonicalization + sanitize_key_segment
    assert_eq!(get_embedded_ipv4("1.2.3.4"), None);
    assert_eq!(get_embedded_ipv4("2001:db8::1"), None);
    assert_eq!(get_ipv6_network_64("1.2.3.4"), None);
    assert_eq!(canonicalize_ip("1.2.3.4"), "1.2.3.4");
    assert_eq!(sanitize_key_segment("a b/c@d", false), "a_b_c_d");
    assert_eq!(sanitize_key_segment("a b/c@d", true), "a_b_c@d");

    // 8. Additional coverage: JsonElementTally chunked escapes & nested string/object caps,
    // GzipRequestBody empty/flush/stream bomb, CacheRateLimitStore::from_cache & lock timeout,
    // SameOriginRequest repeated headers / ftp origin, ClusterKeyAuthorization with None secret.
    let mut tally = JsonElementTally::new(RequestBodyLimit {
        bytes: 1024,
        values: 100,
        objects_arrays_and_strings: 2,
    });
    assert!(tally.add(br#"["a\"#));
    assert!(tally.add(br#""b","#));
    assert!(!tally.add(br#""c"]"#));
    assert_eq!(
        tally.count().passed,
        Some(JsonElementLimit::ObjectsArraysAndStrings)
    );

    // GzipRequestBody empty body & multi-chunk decompression bomb in inflate_body
    let tiny_gz = GzipRequestBody::new(RequestBodyLimit {
        bytes: 128,
        values: 10,
        objects_arrays_and_strings: 1,
    });
    let empty_inflated = tiny_gz.inflate_body(Body::empty(), None, false).await?;
    assert!(empty_inflated.is_empty());
    let obj_bomb_gz = gzip_compress(br#"{"a":"x","b":"y"}"#)?;
    assert_eq!(
        tiny_gz
            .inflate_body(Body::from(obj_bomb_gz.clone()), None, true)
            .await,
        Err(GzipBodyError::TooManyJsonValues {
            passed: JsonElementLimit::ObjectsArraysAndStrings,
            limit: 1
        })
    );
    // Multi-chunk gzip (>16 KiB compressed) hitting decompressed cap during write_all loop
    let medium_gz = GzipRequestBody::new(RequestBodyLimit {
        bytes: 64 * 1024,
        values: 100_000,
        objects_arrays_and_strings: 100_000,
    });
    let mut big_in = Vec::with_capacity(200_000);
    for i in 0..200_000u32 {
        big_in.push((i.wrapping_mul(31) ^ (i >> 3)) as u8);
    }
    let big_gz = gzip_compress(&big_in)?;
    if big_gz.len() <= 64 * 1024 {
        assert_eq!(
            medium_gz.inflate_bytes(&big_gz, false),
            Err(GzipBodyError::TooLarge { limit: 64 * 1024 })
        );
    }

    // CacheRateLimitStore::from_cache (lockless mode) + distinct value dedup & expiration
    let local2 = Arc::new(LocalCacheBackend::new(1_000));
    let cstore_nolock = CacheRateLimitStore::from_cache(local2.clone()).with_clock(clock.clone());
    assert_eq!(cstore_nolock.increment_by("nl-k", 1, 60).await?, 1);
    assert_eq!(
        cstore_nolock
            .check_and_add_distinct("nl-d", None, Some("same"), 2, 10, 60)
            .await?,
        DistinctRefusal::Allowed
    );
    assert_eq!(
        cstore_nolock
            .check_and_add_distinct("nl-d", None, Some("same"), 2, 10, 60)
            .await?,
        DistinctRefusal::Allowed
    );
    // Test InMemoryRateLimitStore distinct expiry branch
    let mem_clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let mem_s = InMemoryRateLimitStore::with_clock(mem_clock.clone());
    assert_eq!(
        mem_s
            .check_and_add_distinct("md", None, Some("x"), 1, 10, 10)
            .await?,
        DistinctRefusal::Allowed
    );
    mem_clock.advance_ms(11_000);
    assert_eq!(
        mem_s
            .check_and_add_distinct("md", None, Some("y"), 1, 10, 10)
            .await?,
        DistinctRefusal::Allowed
    );

    // SameOriginRequest repeated headers (comma-joined) and non-http origin
    let mut h_rep = HeaderMap::new();
    h_rep.append("sec-fetch-site", HeaderValue::from_static("same-origin"));
    h_rep.append("sec-fetch-site", HeaderValue::from_static("same-origin"));
    assert!(SameOriginRequest::is_foreign_page_request(
        &h_rep,
        Some("https://app.oneuptime.com")
    ));
    let mut h_ftp = HeaderMap::new();
    h_ftp.insert(
        "origin",
        HeaderValue::from_static("ftp://app.oneuptime.com"),
    );
    assert!(SameOriginRequest::is_foreign_page_request(
        &h_ftp,
        Some("https://app.oneuptime.com")
    ));
    assert!(CorsConfig::cloud_events_validation_response(&{
        let mut h = HeaderMap::new();
        h.insert(
            "webhook-request-origin",
            HeaderValue::from_str(&"a".repeat(260))?,
        );
        h
    })
    .is_none());

    // ClusterKeyAuthorization with configured_secret = None & URL-encoded shipped placeholder
    let ck_none = ClusterKeyAuthorization::new(
        None,
        "signing-secret-for-none-test",
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::new(1),
    );
    assert_eq!(ck_none.installation_cluster_key().len(), 64);
    assert!(ClusterKeyAuthorization::is_shipped_presented_key("secret"));
    assert!(ClusterKeyAuthorization::is_shipped_presented_key(
        "%73ecret"
    ));
    assert!(!ClusterKeyAuthorization::is_shipped_presented_key(
        "strong-random-key-123"
    ));

    // MultipartFormData missing \r\n\r\n header terminator & invalid UTF-8 header
    let mp2 = MultipartFormData::default();
    assert!(matches!(
        mp2.parse(
            Some("multipart/form-data; boundary=B"),
            b"--B\r\nNoHeaderEnd"
        ),
        Err(MultipartError::Malformed(_))
    ));
    let mut non_utf8_hdr = b"--B\r\n".to_vec();
    non_utf8_hdr.extend_from_slice(&[0xff, 0xfe]);
    non_utf8_hdr.extend_from_slice(b"\r\n\r\nbody\r\n--B--\r\n");
    assert!(matches!(
        mp2.parse(Some("multipart/form-data; boundary=B"), &non_utf8_hdr),
        Err(MultipartError::Malformed(_))
    ));

    // 9. CacheRateLimitStore distributed lock contention timeout + Slack/WhatsApp oversize & timestamp overflow
    let locked_backend = Arc::new(LocalCacheBackend::new(1_000));
    let held_lease = locked_backend
        .acquire("rl-lock:contended-key", Duration::from_secs(10))
        .await?
        .ok_or("expected initial lock")?;
    let cstore_locked = CacheRateLimitStore::new(locked_backend.clone());
    assert!(cstore_locked
        .increment_by("contended-key", 1, 60)
        .await
        .is_err());
    locked_backend.release(&held_lease).await?;

    // Slack timestamp i64 overflow -> 400; oversize Slack & WhatsApp body -> 413
    let slack_mw = Arc::new(SlackAuthorization::new(
        Some("sec".to_string()),
        Arc::new(InMemoryRateLimitStore::new()),
    ));
    let slack_app = Router::new()
        .route("/s", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            let mw = slack_mw.clone();
            async move { mw.authorize_request(req, next).await }
        }));
    let r_overflow = slack_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/s")
                .header("x-slack-request-timestamp", "999999999999999999999999999")
                .header("x-slack-signature", format!("v0={}", "a".repeat(64)))
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(r_overflow.status(), StatusCode::BAD_REQUEST);

    let now_s = SystemClock.now_ms() / 1000;
    let r_slack_big = slack_app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/s")
                .header("x-slack-request-timestamp", now_s.to_string())
                .header("x-slack-signature", format!("v0={}", "a".repeat(64)))
                .body(Body::from(vec![b'a'; 50 * 1024 * 1024 + 16]))?,
        )
        .await?;
    assert_eq!(r_slack_big.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let wa_mw = Arc::new(WhatsAppAuthorization::new(Some("wa-sec".to_string())));
    let wa_app = Router::new()
        .route("/w", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            let mw = wa_mw.clone();
            async move { mw.authorize_request(req, next).await }
        }));
    let r_wa_big = wa_app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/w")
                .header("x-hub-signature-256", format!("sha256={}", "b".repeat(64)))
                .body(Body::from(vec![b'b'; 50 * 1024 * 1024 + 16]))?,
        )
        .await?;
    assert_eq!(r_wa_big.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // CorsConfig preflight without Access-Control-Request-Headers
    let cors = CorsConfig::default();
    let cors_app = Router::new()
        .route("/c", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            let c = cors.clone();
            async move { c.handle(req, next).await }
        }));
    let opt_no_req_hdrs = cors_app
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/c")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(opt_no_req_hdrs.status(), StatusCode::NO_CONTENT);
    assert!(opt_no_req_hdrs
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
        .is_none());

    // GzipRequestBody corrupt >16 KiB payload in inflate_bytes
    assert_eq!(
        GzipRequestBody::default().inflate_bytes(&vec![0x00u8; 20_000], false),
        Err(GzipBodyError::CorruptGzip)
    );

    Ok(())
}

// ============================================================================
// Edges of the gzip body and CORS middlewares, kept in this binary: their async
// bodies are compiled into each test binary, and coverage counts one copy.
// ============================================================================

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Splunk's collector answers `OPTIONS` with `200`, and a sender such as Docker's logging driver
/// starts only on that (#18640). A browser's preflight, and any other path, is answered `204`.
#[tokio::test]
async fn a_sender_that_asks_for_splunks_collector_is_answered_200() -> TestResult {
    let app = Router::new()
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(from_fn(|req, next| CorsConfig::default().handle(req, next)));
    let ask = |path: &str, headers: &[(&str, &str)]| {
        let mut request = Request::builder().method(Method::OPTIONS).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        request.body(Body::empty())
    };
    let nothing: [(&str, &str); 0] = [];
    let key = [(
        "authorization",
        "Splunk 0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d",
    )];
    let preflight = [
        ("origin", "https://shop.example.com"),
        ("access-control-request-method", "POST"),
    ];

    for path in [
        "/services/collector",
        "/services/collector/event",
        "/services/collector/event/1.0",
        "/services/collector/raw",
        "/telemetry/services/collector",
        "/telemetry/services/collector/event/",
        "/telemetry/services/collector/event/1.0",
        "/telemetry/services/collector/raw",
    ] {
        for headers in [&nothing[..], &key[..]] {
            let answer = app.clone().oneshot(ask(path, headers)?).await?;
            assert_eq!(answer.status(), StatusCode::OK, "{path} {headers:?}");
            let allowed = answer.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN);
            assert_eq!(allowed.map(HeaderValue::as_bytes), Some(&b"*"[..]));
        }
        let answer = app.clone().oneshot(ask(path, &preflight)?).await?;
        assert_eq!(answer.status(), StatusCode::NO_CONTENT, "{path}");
    }
    for path in [
        "/",
        "/api/monitor",
        "/otlp/v1/logs",
        "/services/collectors",
        "/telemetry/loki/api/v1/push",
    ] {
        let answer = app.clone().oneshot(ask(path, &nothing)?).await?;
        assert_eq!(answer.status(), StatusCode::NO_CONTENT, "{path}");
    }
    Ok(())
}

/// How many files a form takes, and in how long, is set by two settings, which are read by the names
/// they had before as well (#17080).
#[test]
fn the_files_a_form_takes_in_a_while_are_set_by_name_and_by_older_name() {
    let limit = |settings: &[(String, &str)]| {
        let settings = settings.iter().map(|(name, value)| (name.as_str(), *value));
        let config = FormRateLimitConfig::from_env(&EnvSource::from_pairs(settings));
        (config.file_limit_bytes, config.file_window_seconds)
    };
    let amount =
        |form: &str| format!("{form}_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW");
    let window = |form: &str| format!("{form}_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS");

    assert_eq!(limit(&[]), (200 << 20, 3600));
    for form in ["FORM", "INCIDENT_FORM"] {
        assert_eq!(limit(&[(amount(form), "50")]), (50 << 20, 3600), "{form}");
        assert_eq!(limit(&[(window(form), "600")]), (200 << 20, 600), "{form}");
    }
    let both = [(amount("INCIDENT_FORM"), "70"), (amount("FORM"), "50")];
    assert_eq!(limit(&both), (50 << 20, 3600));
}

fn gzip_limit(bytes: usize) -> RequestBodyLimit {
    RequestBodyLimit {
        bytes,
        ..RequestBodyLimit::ordinary()
    }
}

#[tokio::test]
async fn streamed_gzip_bodies_are_held_to_their_limits() -> TestResult {
    let json = br#"{"a":[1,2,3]}"#;
    let compressed = gzip_compress(json)?;
    let guard = GzipRequestBody::new(gzip_limit(1024));

    // A declared length within the limit is read.
    let inflated = guard
        .inflate_body(Body::from(compressed.clone()), Some(compressed.len()), true)
        .await?;
    assert_eq!(inflated, json);

    // Trailers after the data hold nothing to inflate.
    let with_trailers = Full::new(Bytes::from(compressed.clone())).with_trailers(async {
        let mut trailers = HeaderMap::new();
        trailers.insert("x-checksum", HeaderValue::from_static("1"));
        Some(Ok(trailers))
    });
    let inflated = guard
        .inflate_body(Body::new(with_trailers), None, false)
        .await?;
    assert_eq!(inflated, json);

    // A body that fails part way is not gzip that can be read.
    let failing = Limited::new(Full::new(Bytes::from(compressed.clone())), 4);
    assert_eq!(
        guard.inflate_body(Body::new(failing), None, false).await,
        Err(GzipBodyError::CorruptGzip)
    );

    // Inflating past the limit stops as the data streams in.
    let bomb = gzip_compress(&vec![b'a'; 64 * 1024])?;
    assert!(bomb.len() < 1024);
    assert_eq!(
        guard
            .inflate_body(Body::from(bomb.clone()), None, false)
            .await,
        Err(GzipBodyError::TooLarge { limit: 1024 })
    );
    assert_eq!(
        guard.inflate_bytes(&bomb, false),
        Err(GzipBodyError::TooLarge { limit: 1024 })
    );

    // Bytes that are not gzip, streamed or whole.
    assert_eq!(
        guard
            .inflate_body(Body::from(&b"not gzip at all"[..]), None, false)
            .await,
        Err(GzipBodyError::CorruptGzip)
    );
    let truncated = &compressed[..compressed.len() - 4];
    assert_eq!(
        guard.inflate_bytes(truncated, false),
        Err(GzipBodyError::CorruptGzip)
    );
    Ok(())
}

#[tokio::test]
async fn an_expose_headers_list_that_is_no_header_value_is_left_out() -> TestResult {
    let cors = CorsConfig {
        exposed_headers: "x-one\nx-two".to_string(),
        ..CorsConfig::default()
    };
    let app = Router::new()
        .route("/api", get(|| async { "ok" }))
        .layer(from_fn(move |req, next| cors.clone().handle(req, next)));
    let preflight = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/api")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        preflight.headers().get(header::ACCESS_CONTROL_MAX_AGE),
        Some(&HeaderValue::from(CORS_PREFLIGHT_MAX_AGE_SECONDS))
    );
    assert!(!preflight
        .headers()
        .contains_key(header::ACCESS_CONTROL_EXPOSE_HEADERS));

    let answer = app
        .oneshot(Request::get("/api").body(Body::empty())?)
        .await?;
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(
        answer.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
        Some(&HeaderValue::from_static("*"))
    );
    assert!(!answer
        .headers()
        .contains_key(header::ACCESS_CONTROL_EXPOSE_HEADERS));
    Ok(())
}

/// `PublicDashboardRateLimit` refuses a master password it cannot count with
/// `ServiceUnavailableException("Unable to verify the password right now. Please
/// try again shortly.")`, sent by `sendErrorResponse`.
#[tokio::test]
async fn an_uncounted_master_password_is_refused_in_nodes_words() -> TestResult {
    let limiter = PublicDashboardRateLimit::new(
        Arc::new(FailingRateLimitStore),
        PublicDashboardRateLimitConfig::default(),
    );
    for bucket in [
        PublicDashboardRateLimitBucket::MasterPassword,
        PublicDashboardRateLimitBucket::StatusPageMasterPassword,
    ] {
        let refused = limiter
            .enforce(bucket, "id:x", "203.0.113.6")
            .await
            .ok_or("an uncounted master password was let through")?;
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(refused.into_body(), 1024).await?)?;
        assert_eq!(
            body,
            serde_json::json!({
                "message": "Unable to verify the password right now. Please try again shortly."
            })
        );
    }
    Ok(())
}

/// An event's time is somebody else's text: one with other letters in it is no time.
#[test]
fn an_events_time_with_other_letters_in_it_is_no_time() {
    for text in [
        "2026-06-10T1é:00:00Z",
        "2026-06-10T12:0é:00Z",
        "2026-06-10T12:00:0é",
        "2026-06-10T12:00:00é",
        "é026-06-10T12:00:00Z",
        "2026-06-10 привет, мир",
        "２０２６-06-10T12:00:00Z",
    ] {
        assert_eq!(
            parse_event_time(Some(&JsValue::String(text.to_string()))),
            None,
            "{text}"
        );
    }
    let offset = JsValue::String("2026-06-10T12:00:00.250+01:30".to_string());
    assert_eq!(
        parse_event_time(Some(&offset)).map(|time| time.timestamp_millis()),
        Some(1_781_087_400_250)
    );
}

/// Each Slack request whose signature was checked is told to the outcome hook
/// (#14707, `WorkspaceAppOutcomes.slackRequest`): accepted, or refused for its
/// signature with its `Content-Type` and body, from which the Slack
/// workspaces it names are read. A request with no fresh timestamp or no
/// well-formed signature, which says nothing of the signing secret, is told
/// nothing; a replay is told as accepted, as Node told it before its claim.
#[tokio::test]
async fn slack_authorization_tells_each_request_whose_signature_it_checked(
) -> Result<(), Box<dyn std::error::Error>> {
    type Told = Vec<(bool, Option<String>, Vec<u8>)>;
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let told: Arc<parking_lot::Mutex<Told>> = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let told_c = told.clone();
    let hook: SlackRequestOutcomeHook = Arc::new(move |is_accepted, content_type, body| {
        told_c
            .lock()
            .push((is_accepted, content_type.map(str::to_string), body.to_vec()));
    });
    let slack_auth = Arc::new(
        SlackAuthorization::new(
            Some("slack-secret".to_string()),
            Arc::new(InMemoryRateLimitStore::with_clock(clock.clone())),
        )
        .with_clock(clock.clone())
        .with_outcome_hook(hook),
    );
    let app = Router::new()
        .route("/slack/command", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            slack_auth.clone().authorize_request(req, next)
        }));
    let ts = 1_700_000_000i64;
    let body = b"command=%2Foneuptime&team_id=T0123";
    let send = |timestamp: String, signature: String| {
        Request::builder()
            .method(Method::POST)
            .uri("/slack/command")
            .header("x-slack-request-timestamp", timestamp)
            .header("x-slack-signature", signature)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body.as_slice()))
    };

    // Signed with another secret: refused, and told with its body.
    let forged = SlackAuthorization::sign_body("another-secret", ts, body);
    let refused = app.clone().oneshot(send(ts.to_string(), forged)?).await?;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        told.lock().clone(),
        vec![(
            false,
            Some("application/x-www-form-urlencoded".to_string()),
            body.to_vec()
        )]
    );

    // Stale, or no signature of the right shape: told nothing.
    let signed = SlackAuthorization::sign_body("slack-secret", ts, body);
    for (timestamp, signature) in [
        ((ts - 600).to_string(), signed.clone()),
        (ts.to_string(), "v0=short".to_string()),
    ] {
        let answer = app.clone().oneshot(send(timestamp, signature)?).await?;
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST);
    }
    assert_eq!(told.lock().len(), 1);

    // Signed with the signing secret: accepted, and told so.
    let accepted = app.clone().oneshot(send(ts.to_string(), signed)?).await?;
    assert_eq!(accepted.status(), StatusCode::OK);
    let last = told.lock().last().cloned().ok_or("told")?;
    assert!(last.0);
    assert_eq!(told.lock().len(), 2);
    Ok(())
}
