use super::generations::{
    connect_pubsub_subscriber, register_listener, set_pubsub_subscribed, GenerationBumpListener,
    CACHE_GENERATIONS_CHANNEL,
};
use super::local_backend::*;
use super::valkey_backend::*;
use super::*;
use async_trait::async_trait;
use fred::prelude::*;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A certificate made for one test, and its key, as PEM.
fn certificate(name: &str) -> Result<(String, String), rcgen::Error> {
    let made = rcgen::generate_simple_self_signed(vec![name.to_string()])?;
    Ok((made.cert.pem(), made.signing_key.serialize_pem()))
}

#[test]
fn a_ca_replaces_the_web_pki_roots_rather_than_adding_to_them() -> TestResult {
    assert_eq!(
        trusted_roots(None)?.len(),
        webpki_roots::TLS_SERVER_ROOTS.len()
    );
    let (first, _) = certificate("first.ca.test")?;
    let (second, _) = certificate("second.ca.test")?;
    assert_eq!(trusted_roots(Some(&format!("{first}{second}")))?.len(), 2);
    Ok(())
}

#[test]
fn a_client_certificate_is_presented_with_its_key_whether_or_not_a_ca_is_set() -> TestResult {
    let (ca, _) = certificate("ca.test")?;
    let (cert, key) = certificate("client.test")?;
    let presents = |tls: ValkeyTls| -> Result<bool, fred::error::Error> {
        Ok(tls_client_config(&tls)?
            .client_auth_cert_resolver
            .has_certs())
    };
    assert!(presents(ValkeyTls {
        ca: None,
        cert: Some(cert.clone()),
        key: Some(key.clone()),
    })?);
    assert!(presents(ValkeyTls {
        ca: Some(ca),
        cert: Some(cert.clone()),
        key: Some(key.clone()),
    })?);
    // Half a pair presents nothing: OpenSSL presents no certificate without its key.
    assert!(!presents(ValkeyTls {
        cert: Some(cert),
        ..ValkeyTls::default()
    })?);
    assert!(!presents(ValkeyTls {
        key: Some(key),
        ..ValkeyTls::default()
    })?);
    Ok(())
}

#[test]
fn tls_servers_given_as_ipv6_literals_are_named_by_their_address() -> TestResult {
    let names = |url: &str| -> Result<Vec<Option<String>>, CacheError> {
        Ok(valkey_config(url, &ValkeyTls::default())?
            .server
            .hosts()
            .iter()
            .map(|server| server.tls_server_name.as_deref().map(str::to_string))
            .collect())
    };
    for url in [
        "rediss://[fd00::5]:6380",
        "rediss-cluster://[fd00::5]:6380",
        "valkeys-sentinel://[fd00::5]:26379?sentinelServiceName=primary",
    ] {
        assert_eq!(names(url)?, [Some("fd00::5".to_string())], "{url}");
    }
    // A DNS name or an IPv4 address already is a TLS server name, and a connection
    // without TLS needs none.
    assert_eq!(names("rediss://cache.example.com:6380")?, [None]);
    assert_eq!(names("rediss://10.0.0.5:6380")?, [None]);
    assert_eq!(names("redis://[fd00::5]:6380")?, [None]);
    // Multi-node IPv6 Sentinel URLs strip brackets for every Sentinel host's TLS server name.
    assert_eq!(
        names(
            "rediss-sentinel://[fd00::1]:26379?sentinelServiceName=mymaster&node=[fd00::2]:26380&node=[fd00::3]:26381"
        )?,
        [
            Some("fd00::1".to_string()),
            Some("fd00::2".to_string()),
            Some("fd00::3".to_string()),
        ]
    );
    Ok(())
}

#[test]
fn parse_valkey_sentinels_matches_node_rules() {
    assert_eq!(
        parse_valkey_sentinels("sentinel-0.valkey:26379, sentinel-1.valkey:26380, sentinel-2"),
        vec![
            SentinelEndpoint {
                host: "sentinel-0.valkey".to_string(),
                port: 26379,
            },
            SentinelEndpoint {
                host: "sentinel-1.valkey".to_string(),
                port: 26380,
            },
            SentinelEndpoint {
                host: "sentinel-2".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
        ]
    );
    // IPv6 literals, blank/trailing commas, invalid ports, and unclosed brackets.
    assert_eq!(
        parse_valkey_sentinels(
            " , [::1]:26380, [fd00::5], [fd00::6]:bad, [unclosed:26379, :26379, fd00::7, host:0, host:70000, "
        ),
        vec![
            SentinelEndpoint {
                host: "::1".to_string(),
                port: 26380,
            },
            SentinelEndpoint {
                host: "fd00::5".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
            SentinelEndpoint {
                host: "fd00::6".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
            SentinelEndpoint {
                host: "fd00::7".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
            SentinelEndpoint {
                host: "host".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
            SentinelEndpoint {
                host: "host".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
        ]
    );
}

#[test]
fn sentinel_config_preserves_order_ipv6_nodes_and_separate_auth() -> TestResult {
    let config = valkey_config(
        "redis-sentinel://appuser:app%40pass@[fd00::1]:26379/4?sentinelServiceName=my%20master&node=[fd00::2]:26380&node=sentinel-3.local:26381&sentinelUsername=suser&sentinelPassword=s%3Apass",
        &ValkeyTls::default(),
    )?;
    assert_eq!(config.username.as_deref(), Some("appuser"));
    assert_eq!(config.password.as_deref(), Some("app@pass"));
    assert_eq!(config.database, Some(4));
    match config.server {
        ServerConfig::Sentinel {
            hosts,
            service_name,
            username,
            password,
        } => {
            let pairs: Vec<(&str, u16)> = hosts.iter().map(|s| (&*s.host, s.port)).collect();
            assert_eq!(
                pairs,
                vec![
                    ("[fd00::1]", 26379),
                    ("[fd00::2]", 26380),
                    ("sentinel-3.local", 26381),
                ]
            );
            assert_eq!(service_name, "my master");
            assert_eq!(username.as_deref(), Some("suser"));
            assert_eq!(password.as_deref(), Some("s:pass"));
        }
        other => return Err(format!("expected Sentinel server config, got {other:?}").into()),
    }
    // Malformed node query parameter fails cleanly.
    for bad in [
        "redis-sentinel://s0:26379?sentinelServiceName=m&node=no-port",
        "redis-sentinel://s0:26379?sentinelServiceName=m&node=s1:0",
        "redis-sentinel://s0:26379?sentinelServiceName=m&node=[::1",
        "redis-sentinel://s0:26379?sentinelServiceName=m&node=[::1]",
        "redis-sentinel://s0:26379?sentinelServiceName=m&node=:26379",
    ] {
        assert!(
            matches!(
                valkey_config(bad, &ValkeyTls::default()),
                Err(CacheError::Backend(_))
            ),
            "expected error for {bad}"
        );
    }
    Ok(())
}

/// The id Valkey knows `client`'s connection by (`CLIENT ID`).
async fn connection_id(client: &impl ClientLike) -> Result<i64, fred::error::Error> {
    client
        .custom(
            fred::types::CustomCommand::new_static(
                "CLIENT",
                fred::types::ClusterHash::Random,
                false,
            ),
            vec!["ID".to_string()],
        )
        .await
}

/// Closes the connection Valkey knows by `id` (`CLIENT KILL ID`), from `other`: no other
/// client of a shared Valkey is touched.
async fn close_connection(other: &Client, id: i64) -> Result<(), fred::error::Error> {
    let _: i64 = other
        .custom(
            fred::types::CustomCommand::new_static(
                "CLIENT",
                fred::types::ClusterHash::Random,
                false,
            ),
            vec!["KILL".to_string(), "ID".to_string(), id.to_string()],
        )
        .await?;
    Ok(())
}

/// Both clients reconnect after their connection is closed, and the subscriber subscribes
/// its channels again (#15571): commands go through, and what is published still arrives.
#[tokio::test]
async fn both_clients_reconnect_and_the_subscriber_subscribes_again() -> TestResult {
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        return Ok(());
    };
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let other = ValkeyCacheBackend::connect(&url).await?;
    let channel = format!("test-resubscribe-{}", Uuid::new_v4().simple());
    // Asked before it subscribes: a subscribed connection answers nothing else.
    let subscriber_id = connection_id(&valkey.subscriber).await?;
    let mut messages = valkey.subscribe(&channel).await?;

    close_connection(other.client(), connection_id(&valkey.client).await?).await?;
    close_connection(other.client(), subscriber_id).await?;

    // The command client answers again.
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut answered = false;
    while !answered && Instant::now() < deadline {
        answered = valkey.get(&channel).await.is_ok();
        if !answered {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    assert!(answered, "the command client did not reconnect");

    // And the subscriber hears the channel again.
    let mut heard = None;
    while heard.is_none() && Instant::now() < deadline {
        valkey.publish(&channel, "after".to_string()).await?;
        heard = tokio::time::timeout(Duration::from_millis(200), messages.recv())
            .await
            .ok()
            .flatten();
    }
    assert_eq!(heard.as_deref(), Some("after"));
    Ok(())
}

#[tokio::test]
async fn increment_if_exists_and_set_if_changed_work_on_local_and_live_valkey() -> TestResult {
    async fn exercise<C: CacheBackend + AtomicCacheBackend>(cache: &C, prefix: &str) -> TestResult {
        let counter = format!("{prefix}:counter");
        assert_eq!(cache.increment_if_exists(&counter).await?, None);
        assert!(
            cache
                .set_if_absent(&counter, "5".to_string(), Duration::from_secs(30))
                .await?
        );
        assert_eq!(cache.increment_if_exists(&counter).await?, Some(6));
        assert_eq!(cache.increment_if_exists(&counter).await?, Some(7));
        // Subsequent NX seed must not clobber incremented counter.
        assert!(
            !cache
                .set_if_absent(&counter, "5".to_string(), Duration::from_secs(30))
                .await?
        );
        assert_eq!(cache.get(&counter).await?.as_deref(), Some("7"));

        let fence = format!("{prefix}:fence");
        assert!(
            cache
                .set_if_changed(&fence, "fp-a".to_string(), Duration::from_millis(80))
                .await?
        );
        assert!(
            !cache
                .set_if_changed(&fence, "fp-a".to_string(), Duration::from_millis(80))
                .await?
        );
        assert!(
            cache
                .set_if_changed(&fence, "fp-b".to_string(), Duration::from_millis(80))
                .await?
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            cache
                .set_if_changed(&fence, "fp-b".to_string(), Duration::from_millis(80))
                .await?
        );
        cache.delete(&counter).await?;
        cache.delete(&fence).await?;
        Ok(())
    }

    let local = LocalCacheBackend::new(64);
    exercise(&local, &format!("local-{}", Uuid::new_v4().simple())).await?;

    if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
        let valkey = ValkeyCacheBackend::connect(&url).await?;
        exercise(&valkey, &format!("valkey-{}", Uuid::new_v4().simple())).await?;
    }
    Ok(())
}

struct CountingGenerationListener {
    ns: String,
    bumps: Mutex<Vec<(String, String)>>,
    clears: AtomicU64,
}

impl GenerationBumpListener for CountingGenerationListener {
    fn namespace(&self) -> &str {
        &self.ns
    }

    fn apply_remote_bump(&self, key: &str, token: &str) {
        self.bumps.lock().push((key.to_string(), token.to_string()));
    }

    fn clear_shared(&self) {
        self.clears.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn valkey_cache_generations_clears_caches_on_subscriber_reconnect() -> TestResult {
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let other = ValkeyCacheBackend::connect(&url).await?;
    let ns = format!("reconnect-ns-{}", Uuid::new_v4().simple());
    let listener = Arc::new(CountingGenerationListener {
        ns: ns.clone(),
        bumps: Mutex::new(Vec::new()),
        clears: AtomicU64::new(0),
    });
    register_listener(Arc::downgrade(&listener) as Weak<dyn GenerationBumpListener>);

    // Capture the subscriber connection ID before subscribing so we kill only this test's socket.
    let subscriber_id = connection_id(&valkey.subscriber).await?;
    let handle = connect_pubsub_subscriber(Arc::clone(&valkey) as Arc<dyn PubSubBackend>)
        .await?
        .ok_or("pubsub subscriber disabled")?;
    let clears_before_kill = listener.clears.load(Ordering::SeqCst);
    assert!(clears_before_kill >= 1);

    // Sever only this subscriber connection; fred reconnects and emits ResyncRequired.
    close_connection(other.client(), subscriber_id).await?;

    let deadline = Instant::now() + Duration::from_secs(15);
    while listener.clears.load(Ordering::SeqCst) <= clears_before_kill && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        listener.clears.load(Ordering::SeqCst) > clears_before_kill,
        "CacheGenerations did not clear shared caches after Valkey subscriber reconnect"
    );

    // Subsequent bump messages continue to arrive on the resubscribed channel.
    let payload = format!(r#"["{ns}","proj-reconnect","tok-after"]"#);
    while listener.bumps.lock().is_empty() && Instant::now() < deadline {
        valkey
            .publish(CACHE_GENERATIONS_CHANNEL, payload.clone())
            .await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(listener
        .bumps
        .lock()
        .iter()
        .any(|(k, t)| k == "proj-reconnect" && t == "tok-after"));

    handle.abort();
    set_pubsub_subscribed(false);
    Ok(())
}

#[tokio::test]
async fn valkey_and_local_subscribe_events_emit_resync_required_on_lagged_burst() -> TestResult {
    // 1. LocalCacheBackend: publish more than 256 broadcast + 256 mpsc messages without draining.
    let local = LocalCacheBackend::new(64);
    let mut local_events = local.subscribe_events("lag-local").await?;
    for i in 0..700 {
        local.publish("lag-local", format!("msg-{i}")).await?;
    }
    let mut saw_local_resync = false;
    while let Ok(Some(event)) =
        tokio::time::timeout(Duration::from_millis(100), local_events.recv()).await
    {
        if event == PubSubEvent::ResyncRequired {
            saw_local_resync = true;
            break;
        }
    }
    assert!(
        saw_local_resync,
        "LocalCacheBackend::subscribe_events must emit ResyncRequired on broadcast lag"
    );

    // 2. ValkeyCacheBackend (when live Valkey is available).
    if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
        let valkey = ValkeyCacheBackend::connect(&url).await?;
        let channel = format!("test-lag-{}", Uuid::new_v4().simple());
        let mut events = valkey.subscribe_events(&channel).await?;
        // Wait until subscription is active on Valkey.
        let ready_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < ready_deadline {
            valkey.publish(&channel, "ready".to_string()).await?;
            if let Ok(Some(PubSubEvent::Message(m))) =
                tokio::time::timeout(Duration::from_millis(100), events.recv()).await
            {
                if m == "ready" {
                    break;
                }
            }
        }
        for i in 0..450 {
            valkey.publish(&channel, format!("burst-{i}")).await?;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut saw_valkey_resync = false;
        while let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_millis(150), events.recv()).await
        {
            if event == PubSubEvent::ResyncRequired {
                saw_valkey_resync = true;
                break;
            }
        }
        assert!(
            saw_valkey_resync,
            "ValkeyCacheBackend::subscribe_events must emit ResyncRequired on broadcast lag"
        );
    }
    Ok(())
}

#[tokio::test]
async fn local_cache_get_set_ttl_boundary_has_no_spurious_eviction() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(1024));
    for round in 0..150_u32 {
        let key = format!("toctou-key-{round}");
        // Seed an immediately-expiring entry so readers enter the TTL eviction path.
        cache
            .set(&key, "stale".to_string(), Duration::from_nanos(1))
            .await?;
        tokio::time::sleep(Duration::from_micros(50)).await;

        let barrier = Arc::new(tokio::sync::Barrier::new(9));
        let mut readers = Vec::with_capacity(8);
        for _ in 0..8 {
            let cache = Arc::clone(&cache);
            let barrier = Arc::clone(&barrier);
            let key = key.clone();
            readers.push(tokio::spawn(async move {
                barrier.wait().await;
                cache.get(&key).await
            }));
        }

        let writer_cache = Arc::clone(&cache);
        let writer_barrier = Arc::clone(&barrier);
        let writer_key = key.clone();
        let writer = tokio::spawn(async move {
            writer_barrier.wait().await;
            writer_cache
                .set(&writer_key, "fresh".to_string(), Duration::from_secs(30))
                .await
        });

        writer.await??;
        for reader in readers {
            let _ = reader.await??;
        }

        // After all racing expired readers and the writer have settled, the fresh 30s value
        // MUST still be present (never spuriously invalidated by a racing expired reader!).
        assert_eq!(
            cache.get(&key).await?.as_deref(),
            Some("fresh"),
            "fresh write was spuriously evicted on round {round}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn local_cache_prunes_expired_locks_and_ephemeral_channels() -> TestResult {
    let cache = LocalCacheBackend::new(256);

    // 1. Acquire 10,000 ephemeral short-TTL locks and let them expire without calling release().
    for i in 0..10_000_u32 {
        let key = format!("ephemeral-lock-{i}");
        let lease = cache.acquire(&key, Duration::from_nanos(1)).await?;
        assert!(lease.is_some());
        if i % 500 == 0 {
            tokio::time::sleep(Duration::from_micros(100)).await;
        }
    }
    tokio::time::sleep(Duration::from_millis(2)).await;
    // Trigger one more lock check so any tail batch prunes as well.
    let _ = cache
        .acquire("ephemeral-lock-final", Duration::from_secs(1))
        .await?;
    let lock_count = cache.locks.lock().entries.len();
    assert!(
        lock_count < 256,
        "expired local locks leaked: {lock_count} entries remained"
    );

    // 2. Publish to 10,000 ephemeral channels with no subscribers -> zero channel map growth.
    for i in 0..10_000_u32 {
        let reached = cache
            .publish_counted(&format!("ephemeral-pub-{i}"), "hello".to_string())
            .await?;
        assert_eq!(reached, Some(0));
    }
    assert!(
        cache.channels.lock().is_empty(),
        "publish to unsubscribed channels leaked entries"
    );

    // 3. Subscribe and immediately drop 200 ephemeral channels -> forwarders exit and prune all.
    for i in 0..200_u32 {
        let rx = cache.subscribe(&format!("ephemeral-sub-{i}")).await?;
        drop(rx);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cache.channels.lock().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        cache.channels.lock().is_empty(),
        "dropped subscribers leaked channel entries: {} remaining",
        cache.channels.lock().len()
    );
    Ok(())
}

#[tokio::test]
async fn valkey_hash_and_stream_helpers_operate_atomically() -> TestResult {
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        return Ok(());
    };
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let prefix = format!("ou-cache-da23-{}", Uuid::new_v4().simple());
    let hash_key = format!("{prefix}:hash");
    let stream_key = format!("{prefix}:stream");

    let len1 = valkey
        .hash_set_with_expiry_and_len(&hash_key, "r1", "v1", Duration::from_secs(60))
        .await?;
    assert_eq!(len1, 1);
    let len2 = valkey
        .hash_set_with_expiry_and_len(&hash_key, "r2", "v2", Duration::from_secs(60))
        .await?;
    assert_eq!(len2, 2);

    assert_eq!(valkey.hash_get(&hash_key, "r1").await?, Some("v1".into()));
    assert_eq!(valkey.hash_get(&hash_key, "missing").await?, None);
    let entries = valkey.hash_entries(&hash_key).await?;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries.get("r2").map(String::as_str), Some("v2"));

    let removed = valkey
        .hash_delete(&hash_key, &["r1".to_string(), "missing".to_string()])
        .await?;
    assert_eq!(removed, 1);
    assert_eq!(valkey.hash_get(&hash_key, "r1").await?, None);

    let added = valkey
        .stream_add_capped_with_expiry(
            &stream_key,
            "line",
            &["first".to_string(), "second".to_string()],
            100,
            Duration::from_secs(60),
        )
        .await?;
    assert_eq!(added, 2);
    let stream_rows = valkey.xrevrange(&stream_key, "+", "-", 10).await?;
    assert_eq!(stream_rows.len(), 2);
    assert_eq!(
        stream_rows[0].1,
        vec![("line".to_string(), "second".to_string())]
    );

    valkey.delete(&hash_key).await?;
    valkey.delete(&stream_key).await?;
    Ok(())
}

#[tokio::test]
async fn valkey_set_mget_info_config_slowlog_time_and_pubsub_events_work_live() -> TestResult {
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        return Ok(());
    };
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    assert!(valkey.as_valkey().is_some());

    let prefix = format!("ou-cache-da22-{}", Uuid::new_v4().simple());
    let set_key = format!("{prefix}:set");
    let first_key = format!("{prefix}:first");
    let k1 = format!("{prefix}:k1");
    let k2 = format!("{prefix}:k2");

    // Set operations (including empty remove no-op) + keep_first_with_expiry.
    valkey
        .set_add_with_expiry(&set_key, "m1", Duration::from_secs(60))
        .await?;
    valkey
        .set_add_with_expiry(&set_key, "m2", Duration::from_secs(60))
        .await?;
    let mut members = valkey.set_members(&set_key).await?;
    members.sort();
    assert_eq!(members, vec!["m1".to_string(), "m2".to_string()]);
    valkey.set_remove(&set_key, &[]).await?;
    valkey.set_remove(&set_key, &["m1".to_string()]).await?;
    assert_eq!(valkey.set_members(&set_key).await?, vec!["m2".to_string()]);

    valkey
        .keep_first_with_expiry(&first_key, "initial", Duration::from_secs(60))
        .await?;
    valkey
        .keep_first_with_expiry(&first_key, "later", Duration::from_secs(60))
        .await?;
    assert_eq!(valkey.get(&first_key).await?.as_deref(), Some("initial"));

    // get_many empty & mixed existing/missing.
    assert!(valkey.get_many(&[]).await?.is_empty());
    valkey
        .set(&k1, "v1".to_string(), Duration::from_secs(60))
        .await?;
    assert_eq!(
        valkey.get_many(&[k1.clone(), k2.clone()]).await?,
        vec![Some("v1".to_string()), None]
    );

    // Server metadata commands: INFO, CONFIG GET, SLOWLOG GET, TIME.
    assert!(!valkey.info().await?.is_empty());
    assert!(!valkey.server_info().await?.is_empty());
    let _maxmemory = valkey.config_get("maxmemory").await?;
    let _slowlog = valkey.slowlog_get(10).await?;
    assert!(valkey.server_time_ms().await? > 1_600_000_000_000);

    // publish_counted & subscribe_events (plus channel filter + drop).
    let ch = format!("{prefix}:ch");
    let other_ch = format!("{prefix}:other");
    let mut ev_rx = valkey.subscribe_events(&ch).await?;
    let _other_rx = valkey.subscribe(&other_ch).await?;
    // Subscribed as soon as it is sent, which Valkey may read after what is published.
    let deadline = Instant::now() + Duration::from_secs(5);
    while valkey.publish_counted(&ch, "hello".to_string()).await? != Some(1) {
        assert!(Instant::now() < deadline, "the subscription is not heard");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    valkey.publish(&other_ch, "ignore-me".to_string()).await?;
    let received = tokio::time::timeout(Duration::from_secs(5), ev_rx.recv()).await?;
    assert_eq!(received, Some(PubSubEvent::Message("hello".to_string())));
    drop(ev_rx);

    valkey.delete(&set_key).await?;
    valkey.delete(&first_key).await?;
    valkey.delete(&k1).await?;
    assert!(valkey
        .increment_by_with_expiry(
            &format!("{prefix}:overflow"),
            (i64::MAX as u64) + 1,
            Duration::from_secs(10),
        )
        .await
        .is_err());
    Ok(())
}

#[test]
fn valkey_reply_parsers_and_sentinel_node_param_cover_edge_cases() -> TestResult {
    assert_eq!(
        valkey_reply_to_string(&fred::types::Value::String("ok".into())).as_deref(),
        Some("ok")
    );
    assert_eq!(
        valkey_reply_to_string(&fred::types::Value::Bytes(b"raw".as_slice().into())).as_deref(),
        Some("raw")
    );
    assert_eq!(
        valkey_reply_to_string(&fred::types::Value::Integer(42)).as_deref(),
        Some("42")
    );
    assert_eq!(
        valkey_reply_to_string(&fred::types::Value::Double(3.5)).as_deref(),
        Some("3.5")
    );
    assert_eq!(
        valkey_reply_to_string(&fred::types::Value::Boolean(true)).as_deref(),
        Some("true")
    );
    assert_eq!(valkey_reply_to_string(&fred::types::Value::Null), None);

    assert_eq!(
        valkey_reply_to_i64(&fred::types::Value::Integer(7)),
        Some(7)
    );
    assert_eq!(
        valkey_reply_to_i64(&fred::types::Value::String(" 99 ".into())),
        Some(99)
    );
    assert_eq!(
        valkey_reply_to_i64(&fred::types::Value::Bytes(b"-5".as_slice().into())),
        Some(-5)
    );
    assert_eq!(valkey_reply_to_i64(&fred::types::Value::Null), None);

    let valid_entry = fred::types::Value::Array(vec![
        fred::types::Value::Integer(1),
        fred::types::Value::Integer(1_700_000_000),
        fred::types::Value::Integer(12_500),
        fred::types::Value::Array(vec![
            fred::types::Value::String("GET".into()),
            fred::types::Value::String("k".into()),
        ]),
        fred::types::Value::String("127.0.0.1:5000".into()),
    ]);
    let parsed = parse_slowlog_entry(valid_entry).ok_or("valid slowlog entry")?;
    assert_eq!(parsed.id, 1);
    assert_eq!(parsed.duration_us, 12_500);
    assert_eq!(parsed.args, vec!["GET".to_string(), "k".to_string()]);
    assert_eq!(parsed.client.as_deref(), Some("127.0.0.1:5000"));
    assert!(parse_slowlog_entry(fred::types::Value::Null).is_none());

    // Sentinel URL & node parameter edge cases.
    let no_tls = ValkeyTls::default();
    assert!(valkey_config("redis-sentinel://s1:26379", &no_tls).is_err());
    assert!(valkey_config("valkey-sentinel://s1:26379?&node=s2:26379", &no_tls).is_err());
    let valid_sentinel = valkey_config(
        "valkey-sentinel://s1:26379?sentinelServiceName=mymaster&&node=s2:26379",
        &no_tls,
    )?;
    if let ServerConfig::Sentinel { hosts, .. } = valid_sentinel.server {
        assert_eq!(hosts.len(), 2);
    } else {
        return Err("expected Sentinel config".into());
    }
    for bad in [
        "[::1",
        "[::1]26379",
        "[::1]:bad",
        "[::1]:0",
        "[]:26379",
        "no-port",
        ":26379",
        "a:b:26379",
        "host:bad",
        "host:0",
    ] {
        assert!(
            parse_sentinel_node_param(bad).is_err(),
            "expected error for sentinel node {bad}"
        );
    }
    Ok(())
}

struct MinimalBackend;

#[async_trait]
impl CacheBackend for MinimalBackend {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Ok(None)
    }
    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Ok(())
    }
    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Ok(())
    }
}

#[async_trait]
impl DistributedLock for MinimalBackend {
    async fn acquire(&self, key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        Ok(Some(LockLease {
            key: key.to_string(),
            token: "tok".to_string(),
        }))
    }
    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Ok(true)
    }
}

#[async_trait]
impl AtomicCacheBackend for MinimalBackend {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: Duration,
    ) -> Result<bool, CacheError> {
        Ok(true)
    }
    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Ok(None)
    }
    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Ok(false)
    }
}

#[async_trait]
impl PubSubBackend for MinimalBackend {
    async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
        Ok(())
    }
    async fn subscribe(
        &self,
        _channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let _ = tx.send("one".to_string()).await;
        drop(tx);
        Ok(rx)
    }
}

#[tokio::test]
async fn trait_default_methods_and_local_backend_error_and_lag_paths() -> TestResult {
    let minimal = MinimalBackend;
    assert!(minimal.as_valkey().is_none());
    assert!(!minimal.supports_extend());
    let lease = LockLease {
        key: "k".to_string(),
        token: "t".to_string(),
    };
    assert!(!minimal.extend(&lease, Duration::from_secs(1)).await?);
    assert!(minimal
        .increment_with_expiry("k", Duration::from_secs(1))
        .await
        .is_err());
    assert!(minimal
        .increment_if_below("k", 5, Duration::from_secs(1))
        .await
        .is_err());
    assert!(minimal.increment_if_exists("k").await.is_err());
    assert!(minimal
        .set_if_changed("k", "v".to_string(), Duration::from_secs(1))
        .await
        .is_err());
    assert!(minimal
        .start_paced_attempt(
            "k",
            0,
            &AttemptPace {
                before_waiting: 3,
                first_wait: Duration::from_secs(1),
                longest_wait: Duration::from_secs(60),
                forgotten_after: Duration::from_secs(60),
            }
        )
        .await
        .is_err());
    assert!(minimal
        .count_failed_sign_in(
            "k",
            0,
            &FailedSignInBound {
                window: Duration::from_secs(60),
                recorded_per_window: 5,
                kept_for: Duration::from_secs(60),
            }
        )
        .await
        .is_err());
    assert_eq!(minimal.publish_counted("ch", "p".to_string()).await?, None);
    let mut default_ev = minimal.subscribe_events("ch").await?;
    assert_eq!(
        default_ev.recv().await,
        Some(PubSubEvent::Message("one".to_string()))
    );
    assert_eq!(default_ev.recv().await, None);

    // LocalCacheBackend integer overflow & non-integer errors + subscribe_events lag -> ResyncRequired.
    let local = LocalCacheBackend::new(1024);
    local
        .set("nan", "not-a-num".to_string(), Duration::from_secs(60))
        .await?;
    assert!(local
        .increment_by_with_expiry("nan", 1, Duration::from_secs(60))
        .await
        .is_err());
    assert!(local
        .increment_if_below("nan", 10, Duration::from_secs(60))
        .await
        .is_err());
    assert!(local.increment_if_exists("nan").await.is_err());

    local
        .set("max", i64::MAX.to_string(), Duration::from_secs(60))
        .await?;
    assert!(local
        .increment_by_with_expiry("max", 1, Duration::from_secs(60))
        .await
        .is_err());
    assert!(local.increment_if_exists("max").await.is_err());
    local
        .set(
            "bad-int",
            "not-a-number".to_string(),
            Duration::from_secs(10),
        )
        .await?;
    assert!(local
        .increment_with_expiry("bad-int", Duration::from_secs(10))
        .await
        .is_err());
    assert!(local
        .increment_by_with_expiry("bad-int", 1, Duration::from_secs(10))
        .await
        .is_err());
    assert!(local.increment_if_exists("bad-int").await.is_err());

    let mut ev_rx = local.subscribe_events("lag-ch").await?;
    for i in 0..300 {
        local.publish("lag-ch", format!("m-{i}")).await?;
    }
    let mut saw_resync = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(50), ev_rx.recv()).await {
        if ev == PubSubEvent::ResyncRequired {
            saw_resync = true;
            break;
        }
    }
    assert!(saw_resync, "expected ResyncRequired after broadcast lag");
    drop(ev_rx);
    tokio::time::sleep(Duration::from_millis(20)).await;
    Ok(())
}

struct FlakyExtendLock {
    calls: AtomicU64,
}

#[async_trait]
impl DistributedLock for FlakyExtendLock {
    async fn acquire(&self, key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        Ok(Some(LockLease {
            key: key.to_string(),
            token: "tok".to_string(),
        }))
    }
    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Ok(true)
    }
    async fn extend(&self, _lease: &LockLease, _ttl: Duration) -> Result<bool, CacheError> {
        match self.calls.fetch_add(1, Ordering::SeqCst) {
            0 => Err(CacheError::Backend("transient timeout".to_string())),
            _ => Ok(false),
        }
    }
    fn supports_extend(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn renewable_lock_debug_start_transient_error_and_default_loss_log() -> TestResult {
    let lock = Arc::new(FlakyExtendLock {
        calls: AtomicU64::new(0),
    });
    let opts = RenewableLockOptions {
        refresh_interval: Some(Duration::from_millis(15)),
        on_lock_lost: None,
    };
    assert!(format!("{opts:?}").contains("has_on_lock_lost: false"));

    let lease = LockLease {
        key: "flaky-key".to_string(),
        token: "tok".to_string(),
    };
    let guard = RenewableLockGuard::start_with_options(
        Arc::clone(&lock) as Arc<dyn DistributedLock>,
        lease.clone(),
        Duration::from_millis(50),
        opts,
    );
    assert!(format!("{guard:?}").contains("flaky-key"));

    for _ in 0..50 {
        if guard.is_lost() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(guard.is_lost());
    assert!(!guard.is_held());
    assert!(lock.calls.load(Ordering::SeqCst) >= 2);

    // RenewableLockGuard::start uses default 80% refresh interval and releases cleanly.
    let local = Arc::new(LocalCacheBackend::new(1024));
    let lease2 = local
        .acquire("start-key", Duration::from_secs(5))
        .await?
        .ok_or("acquire")?;
    let started = RenewableLockGuard::start(
        Arc::clone(&local) as Arc<dyn DistributedLock>,
        lease2,
        Duration::from_secs(5),
    );
    assert!(started.is_held());
    assert!(started.release().await?);
    Ok(())
}
