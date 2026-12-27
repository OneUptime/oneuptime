//! The multi-replica backend against a real Valkey, from `OU_TEST_VALKEY_URL`
//! (e.g. `redis://127.0.0.1:6379`).
//!
//! Without it each test prints that it skipped and passes, unless
//! `OU_TEST_REQUIRE_SERVICES=1`, which makes it fail instead. CI runs suites
//! concurrently against one Valkey, so every test touches only keys and channels
//! under a prefix of its own (unique per run) and removes the keys it made; every
//! key also has a short TTL, so a test that fails half-way leaves nothing behind.

use fred::prelude::{Builder, ClientLike, Config, KeysInterface, PubsubInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, DistributedLock, LockLease, PubSubBackend,
    ValkeyCacheBackend, ValkeyTimeouts, ValkeyTls, INCREMENT_WITH_EXPIRY_LUA,
};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::time::timeout;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY_TTL: Duration = Duration::from_secs(30);

/// The Valkey to test against, or `None` (after saying so) when there is none to use.
fn valkey_url(test: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
    match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => Ok(Some(url)),
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") => Err(format!(
            "{test}: OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1"
        )
        .into()),
        _ => {
            println!("skipped {test}: set OU_TEST_VALKEY_URL to run it against a real Valkey");
            Ok(None)
        }
    }
}

/// A connected backend and the prefix this test's keys and channels live under.
struct Scratch {
    url: String,
    valkey: ValkeyCacheBackend,
    prefix: String,
}

impl Scratch {
    async fn connect(test: &str) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some(url) = valkey_url(test)? else {
            return Ok(None);
        };
        let valkey = ValkeyCacheBackend::connect(&url).await?;
        let prefix = format!("ou-cache-test:{}:{test}:", Uuid::new_v4());
        Ok(Some(Self {
            url,
            valkey,
            prefix,
        }))
    }

    fn name(&self, suffix: &str) -> String {
        format!("{}{suffix}", self.prefix)
    }

    /// Waits until a subscription made with `subscribe` is live on the server, by
    /// publishing probes on its channel until one comes back.
    async fn wait_until_subscribed(
        &self,
        channel: &str,
        rx: &mut tokio::sync::mpsc::Receiver<String>,
    ) -> TestResult {
        for _ in 0..50 {
            self.valkey.publish(channel, "probe".to_string()).await?;
            if let Ok(Some(_)) = timeout(Duration::from_millis(100), rx.recv()).await {
                // Drain any further probes still in flight.
                while let Ok(Some(_)) = timeout(Duration::from_millis(50), rx.recv()).await {}
                return Ok(());
            }
        }
        Err(format!("subscription to {channel} never became live").into())
    }
}

#[tokio::test]
async fn cache_returns_what_was_set_until_deleted() -> TestResult {
    let Some(scratch) = Scratch::connect("cache_returns_what_was_set_until_deleted").await? else {
        return Ok(());
    };
    let key = scratch.name("key");
    assert_eq!(scratch.valkey.get(&key).await?, None);
    scratch
        .valkey
        .set(&key, "hello".to_string(), KEY_TTL)
        .await?;
    assert_eq!(scratch.valkey.get(&key).await?.as_deref(), Some("hello"));
    scratch
        .valkey
        .set(&key, "again".to_string(), KEY_TTL)
        .await?;
    assert_eq!(scratch.valkey.get(&key).await?.as_deref(), Some("again"));
    scratch.valkey.delete(&key).await?;
    assert_eq!(scratch.valkey.get(&key).await?, None);
    // Deleting what is not there is not an error.
    scratch.valkey.delete(&key).await?;
    Ok(())
}

#[tokio::test]
async fn cached_value_is_gone_once_its_ttl_passes() -> TestResult {
    let Some(scratch) = Scratch::connect("cached_value_is_gone_once_its_ttl_passes").await? else {
        return Ok(());
    };
    let short = scratch.name("short");
    let instant = scratch.name("instant");
    scratch
        .valkey
        .set(&short, "bye".to_string(), Duration::from_millis(50))
        .await?;
    // A TTL under a millisecond still expires (PX 1), it never means "keep forever".
    scratch
        .valkey
        .set(&instant, "gone".to_string(), Duration::from_micros(10))
        .await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(scratch.valkey.get(&short).await?, None);
    assert_eq!(scratch.valkey.get(&instant).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_value_is_set_only_where_none_is_held() -> TestResult {
    let Some(scratch) = Scratch::connect("a_value_is_set_only_where_none_is_held").await? else {
        return Ok(());
    };
    let key = scratch.name("nx");
    let valkey = &scratch.valkey;
    assert!(
        valkey
            .set_if_absent(&key, "first".to_string(), KEY_TTL)
            .await?
    );
    assert!(
        !valkey
            .set_if_absent(&key, "second".to_string(), KEY_TTL)
            .await?
    );
    assert_eq!(valkey.get(&key).await?.as_deref(), Some("first"));
    let short = scratch.name("short");
    valkey
        .set(&short, "old".to_string(), Duration::from_millis(50))
        .await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        valkey
            .set_if_absent(&short, "new".to_string(), KEY_TTL)
            .await?
    );
    assert_eq!(valkey.get(&short).await?.as_deref(), Some("new"));
    valkey.delete(&key).await?;
    valkey.delete(&short).await?;
    Ok(())
}

#[tokio::test]
async fn a_take_hands_a_value_over_once() -> TestResult {
    let Some(scratch) = Scratch::connect("a_take_hands_a_value_over_once").await? else {
        return Ok(());
    };
    let key = scratch.name("one-use");
    let valkey = &scratch.valkey;
    valkey.set(&key, "v".to_string(), KEY_TTL).await?;
    assert_eq!(valkey.take(&key).await?.as_deref(), Some("v"));
    assert_eq!(valkey.take(&key).await?, None);
    assert_eq!(valkey.get(&key).await?, None);
    Ok(())
}

/// Of takes at once from two connections - two replicas - one gets the value.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_takes_at_once_one_gets_the_value() -> TestResult {
    let Some(scratch) = Scratch::connect("of_takes_at_once_one_gets_the_value").await? else {
        return Ok(());
    };
    let other = ValkeyCacheBackend::connect(&scratch.url).await?;
    for round in 0..50 {
        let key = scratch.name(&format!("race-{round}"));
        scratch.valkey.set(&key, "v".to_string(), KEY_TTL).await?;
        let (one, two) = timeout(Duration::from_secs(10), async {
            tokio::join!(scratch.valkey.take(&key), other.take(&key))
        })
        .await?;
        let taken = usize::from(one?.is_some()) + usize::from(two?.is_some());
        assert_eq!(taken, 1, "round {round}");
    }
    Ok(())
}

#[tokio::test]
async fn a_value_is_deleted_only_by_a_caller_naming_it() -> TestResult {
    let Some(scratch) = Scratch::connect("a_value_is_deleted_only_by_a_caller_naming_it").await?
    else {
        return Ok(());
    };
    let key = scratch.name("fence");
    let valkey = &scratch.valkey;
    valkey.set(&key, "ours".to_string(), KEY_TTL).await?;
    assert!(!valkey.delete_if_value(&key, "theirs").await?);
    assert_eq!(valkey.get(&key).await?.as_deref(), Some("ours"));
    assert!(valkey.delete_if_value(&key, "ours").await?);
    assert!(!valkey.delete_if_value(&key, "ours").await?);
    Ok(())
}

#[tokio::test]
async fn debug_output_names_the_backend() -> TestResult {
    let Some(scratch) = Scratch::connect("debug_output_names_the_backend").await? else {
        return Ok(());
    };
    let debug = format!("{:?}", scratch.valkey);
    assert!(debug.starts_with("ValkeyCacheBackend { id: "));
    Ok(())
}

#[tokio::test]
async fn lock_is_exclusive_until_its_holder_releases_it() -> TestResult {
    let Some(scratch) = Scratch::connect("lock_is_exclusive_until_its_holder_releases_it").await?
    else {
        return Ok(());
    };
    let key = scratch.name("lock");
    let lease = scratch
        .valkey
        .acquire(&key, KEY_TTL)
        .await?
        .ok_or("the first acquire gets the lock")?;
    assert_eq!(lease.key, key);
    assert!(scratch.valkey.acquire(&key, KEY_TTL).await?.is_none());

    assert!(scratch.valkey.release(&lease).await?);
    assert!(!scratch.valkey.release(&lease).await?);
    let again = scratch
        .valkey
        .acquire(&key, KEY_TTL)
        .await?
        .ok_or("a released lock can be taken again")?;
    assert!(scratch.valkey.release(&again).await?);
    assert_eq!(scratch.valkey.get(&key).await?, None);
    Ok(())
}

#[tokio::test]
async fn release_needs_the_holders_token() -> TestResult {
    let Some(scratch) = Scratch::connect("release_needs_the_holders_token").await? else {
        return Ok(());
    };
    let key = scratch.name("lock");
    let lease = scratch
        .valkey
        .acquire(&key, KEY_TTL)
        .await?
        .ok_or("the first acquire gets the lock")?;
    let impostor = LockLease {
        key: key.clone(),
        token: "wrong-token".to_string(),
    };
    assert!(!scratch.valkey.release(&impostor).await?);
    assert_eq!(
        scratch.valkey.get(&key).await?.as_deref(),
        Some(lease.token.as_str())
    );
    assert!(scratch.valkey.release(&lease).await?);
    assert_eq!(scratch.valkey.get(&key).await?, None);
    Ok(())
}

#[tokio::test]
async fn expired_lock_can_be_taken_and_the_old_lease_no_longer_releases_it() -> TestResult {
    let Some(scratch) =
        Scratch::connect("expired_lock_can_be_taken_and_the_old_lease_no_longer_releases_it")
            .await?
    else {
        return Ok(());
    };
    let key = scratch.name("lock");
    let stale = scratch
        .valkey
        .acquire(&key, Duration::from_millis(50))
        .await?
        .ok_or("the first acquire gets the lock")?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let fresh = scratch
        .valkey
        .acquire(&key, KEY_TTL)
        .await?
        .ok_or("an expired lock can be taken")?;
    assert!(!scratch.valkey.release(&stale).await?);
    assert!(scratch.valkey.release(&fresh).await?);
    assert_eq!(scratch.valkey.get(&key).await?, None);
    Ok(())
}

#[tokio::test]
async fn lock_extend_renews_for_owner_only() -> TestResult {
    let Some(scratch) = Scratch::connect("lock_extend_renews_for_owner_only").await? else {
        return Ok(());
    };
    let key = scratch.name("extend-lock");
    let lease = scratch
        .valkey
        .acquire(&key, Duration::from_millis(120))
        .await?
        .ok_or("first acquire gets the lock")?;
    let impostor = LockLease {
        key: key.clone(),
        token: "wrong-token".to_string(),
    };
    assert!(
        !scratch
            .valkey
            .extend(&impostor, Duration::from_secs(30))
            .await?
    );
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        scratch
            .valkey
            .extend(&lease, Duration::from_millis(250))
            .await?
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Past original 120ms TTL, still held because extend renewed it.
    assert!(scratch.valkey.acquire(&key, KEY_TTL).await?.is_none());
    assert!(scratch.valkey.release(&lease).await?);
    assert!(
        !scratch
            .valkey
            .extend(&lease, Duration::from_secs(30))
            .await?
    );
    Ok(())
}

#[tokio::test]
async fn subscriber_receives_its_channel_only() -> TestResult {
    let Some(scratch) = Scratch::connect("subscriber_receives_its_channel_only").await? else {
        return Ok(());
    };
    let channel = scratch.name("events");
    let other = scratch.name("other");
    let mut events = scratch.valkey.subscribe(&channel).await?;
    let mut others = scratch.valkey.subscribe(&other).await?;
    scratch.wait_until_subscribed(&channel, &mut events).await?;
    scratch.wait_until_subscribed(&other, &mut others).await?;

    scratch
        .valkey
        .publish(&other, "not-for-events".to_string())
        .await?;
    scratch
        .valkey
        .publish(&channel, "incident:1".to_string())
        .await?;
    let received = timeout(Duration::from_secs(2), events.recv()).await?;
    assert_eq!(received.as_deref(), Some("incident:1"));
    let received_other = timeout(Duration::from_secs(2), others.recv()).await?;
    assert_eq!(received_other.as_deref(), Some("not-for-events"));
    Ok(())
}

#[tokio::test]
async fn message_that_is_not_utf8_is_skipped() -> TestResult {
    let Some(scratch) = Scratch::connect("message_that_is_not_utf8_is_skipped").await? else {
        return Ok(());
    };
    let channel = scratch.name("events");
    let mut events = scratch.valkey.subscribe(&channel).await?;
    scratch.wait_until_subscribed(&channel, &mut events).await?;

    // Another client (not this crate, which only publishes text) sends raw bytes.
    let raw = Builder::from_config(Config::from_url(&scratch.url)?).build()?;
    raw.init().await?;
    let _: i64 = raw.publish(&channel, vec![0xff_u8, 0xfe, 0x00]).await?;
    let _: i64 = raw.publish(&channel, "text").await?;
    raw.quit().await?;

    let received = timeout(Duration::from_secs(2), events.recv()).await?;
    assert_eq!(received.as_deref(), Some("text"));
    Ok(())
}

#[tokio::test]
async fn publishing_after_the_subscriber_left_succeeds() -> TestResult {
    let Some(scratch) = Scratch::connect("publishing_after_the_subscriber_left_succeeds").await?
    else {
        return Ok(());
    };
    let channel = scratch.name("events");
    let mut events = scratch.valkey.subscribe(&channel).await?;
    scratch.wait_until_subscribed(&channel, &mut events).await?;
    drop(events);
    // The forwarder notices the subscriber left on the next message and stops.
    scratch
        .valkey
        .publish(&channel, "after-drop-1".to_string())
        .await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    scratch
        .valkey
        .publish(&channel, "after-drop-2".to_string())
        .await?;

    let mut again = scratch.valkey.subscribe(&channel).await?;
    scratch.wait_until_subscribed(&channel, &mut again).await?;
    scratch
        .valkey
        .publish(&channel, "fresh".to_string())
        .await?;
    let received = timeout(Duration::from_secs(2), again.recv()).await?;
    assert_eq!(received.as_deref(), Some("fresh"));
    Ok(())
}

#[tokio::test]
async fn subscription_survives_falling_behind_a_burst() -> TestResult {
    let Some(scratch) = Scratch::connect("subscription_survives_falling_behind_a_burst").await?
    else {
        return Ok(());
    };
    let channel = scratch.name("events");
    let mut events = scratch.valkey.subscribe(&channel).await?;
    scratch.wait_until_subscribed(&channel, &mut events).await?;

    // More than the client's buffers hold (fred's 32-message broadcast plus the
    // 256-message delivery channel) arrive before the subscriber reads one.
    for i in 0..400 {
        scratch
            .valkey
            .publish(&channel, format!("burst-{i}"))
            .await?;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut kept = 0_usize;
    while let Ok(Some(_)) = timeout(Duration::from_millis(200), events.recv()).await {
        kept += 1;
    }
    assert!(kept > 0 && kept < 400, "kept {kept} of 400");

    scratch
        .valkey
        .publish(&channel, "after-the-burst".to_string())
        .await?;
    let next = timeout(Duration::from_secs(2), events.recv()).await?;
    assert_eq!(next.as_deref(), Some("after-the-burst"));
    Ok(())
}

#[tokio::test]
async fn connect_reports_a_backend_error_for_a_bad_url_or_an_unreachable_server() -> TestResult {
    // Neither needs a Valkey: one is refused by the URL parser, the other by the OS.
    assert!(matches!(
        ValkeyCacheBackend::connect("not-a-redis-url").await,
        Err(CacheError::Backend(_))
    ));
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = closed.local_addr()?.port();
    drop(closed);
    let unreachable = timeout(
        Duration::from_secs(10),
        ValkeyCacheBackend::connect(&format!("redis://127.0.0.1:{port}")),
    )
    .await?;
    assert!(matches!(unreachable, Err(CacheError::Away(_))));
    Ok(())
}

/// The first byte `ValkeyCacheBackend::connect_with_tls` sends, given `tls`, to a server
/// at `redis://127.0.0.1:<port>`, and what it returned once that server hung up.
async fn first_byte_sent(
    tls: &ValkeyTls,
) -> Result<(u8, Result<ValkeyCacheBackend, CacheError>), Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("redis://127.0.0.1:{}", listener.local_addr()?.port());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await?;
        let mut first = [0_u8; 1];
        socket.read_exact(&mut first).await?;
        Ok::<u8, std::io::Error>(first[0])
    });
    let connected = timeout(
        Duration::from_secs(10),
        ValkeyCacheBackend::connect_with_tls(&url, tls),
    )
    .await?;
    Ok((server.await??, connected))
}

#[tokio::test]
async fn a_plaintext_url_opens_without_tls() -> TestResult {
    let (first, connected) = first_byte_sent(&ValkeyTls::default()).await?;
    // RESP: the client's first command is an array of bulk strings.
    assert_eq!(first, b'*');
    assert!(matches!(connected, Err(CacheError::Away(_))));
    Ok(())
}

#[tokio::test]
async fn a_plaintext_url_leaves_the_tls_settings_unused() -> TestResult {
    // Not even a CA that could never be used stops a connection that asks for no TLS.
    let tls = ValkeyTls {
        ca: Some("not a certificate".to_string()),
        cert: Some("not a certificate".to_string()),
        key: Some("not a key".to_string()),
    };
    let (first, connected) = first_byte_sent(&tls).await?;
    assert_eq!(first, b'*');
    let Err(CacheError::Away(error)) = connected else {
        return Err("the server hung up, so connect should have failed".into());
    };
    assert!(!error.contains("TLS"), "{error}");
    Ok(())
}

#[tokio::test]
async fn increment_with_expiry_sets_ttl_once_and_never_extends_window() -> TestResult {
    let Some(scratch) =
        Scratch::connect("increment_with_expiry_sets_ttl_once_and_never_extends_window").await?
    else {
        return Ok(());
    };
    let valkey = &scratch.valkey;
    let client = valkey.client();
    let key = scratch.name("reauth-attempts");

    assert_eq!(
        valkey
            .increment_with_expiry(&key, Duration::from_secs(60))
            .await?,
        1
    );
    assert_eq!(valkey.get(&key).await?.as_deref(), Some("1"));
    let pttl: i64 = client.pttl(&key).await?;
    assert!((55_000..=60_000).contains(&pttl), "{pttl}");

    // Shorten the TTL to simulate elapsed time; further increments must NOT slide it back to 60s.
    let _: i64 = client.pexpire(&key, 15_000, None).await?;
    assert_eq!(
        valkey
            .increment_with_expiry(&key, Duration::from_secs(60))
            .await?,
        2
    );
    assert_eq!(
        valkey
            .increment_by_with_expiry(&key, 3, Duration::from_secs(60))
            .await?,
        5
    );
    let pttl_after: i64 = client.pttl(&key).await?;
    assert!(pttl_after > 0 && pttl_after <= 15_000, "{pttl_after}");

    // Non-integer key is refused.
    let non_int = scratch.name("not-int");
    valkey.set(&non_int, "word".to_string(), KEY_TTL).await?;
    assert!(valkey
        .increment_with_expiry(&non_int, KEY_TTL)
        .await
        .is_err());

    valkey.delete(&key).await?;
    valkey.delete(&non_int).await?;
    Ok(())
}

/// Node's `GlobalCache.incrementIfBelow` script: counts to its limit, refuses past it
/// without adding, and sets the window once, on the first increment.
#[tokio::test]
async fn increment_if_below_stops_at_its_limit_and_a_refusal_adds_nothing() -> TestResult {
    let Some(scratch) =
        Scratch::connect("increment_if_below_stops_at_its_limit_and_a_refusal_adds_nothing")
            .await?
    else {
        return Ok(());
    };
    let valkey = &scratch.valkey;
    let client = valkey.client();
    let key = scratch.name("order-budget");
    let window = Duration::from_secs(1_800);

    assert_eq!(
        valkey.increment_if_below(&key, 1, 2, window).await?,
        Some(1)
    );
    let ttl: i64 = client.ttl(&key).await?;
    assert!((1_795..=1_800).contains(&ttl), "{ttl}");

    // A later increment leaves the window where the first one set it.
    let _: i64 = client.expire(&key, 600, None).await?;
    assert_eq!(
        valkey.increment_if_below(&key, 1, 2, window).await?,
        Some(2)
    );
    let ttl_after: i64 = client.ttl(&key).await?;
    assert!(ttl_after > 0 && ttl_after <= 600, "{ttl_after}");

    // At the limit: refused, nothing added.
    assert_eq!(valkey.increment_if_below(&key, 1, 2, window).await?, None);
    assert_eq!(valkey.get(&key).await?.as_deref(), Some("2"));
    // The same counter under a higher limit counts on.
    assert_eq!(
        valkey.increment_if_below(&key, 1, 3, window).await?,
        Some(3)
    );

    // Several at once are added together or not at all, and start the window as one does.
    let drill = scratch.name("drill");
    assert_eq!(
        valkey.increment_if_below(&drill, 3, 5, window).await?,
        Some(3)
    );
    let ttl: i64 = client.ttl(&drill).await?;
    assert!((1_795..=1_800).contains(&ttl), "{ttl}");
    assert_eq!(valkey.increment_if_below(&drill, 3, 5, window).await?, None);
    assert_eq!(
        valkey.increment_if_below(&drill, 2, 5, window).await?,
        Some(5)
    );
    valkey.delete(&drill).await?;

    // A value that is no count is refused.
    let non_int = scratch.name("not-a-count");
    valkey.set(&non_int, "word".to_string(), KEY_TTL).await?;
    assert!(valkey
        .increment_if_below(&non_int, 1, 5, window)
        .await
        .is_err());

    valkey.delete(&key).await?;
    valkey.delete(&non_int).await?;
    Ok(())
}

/// Verifies `ValkeyCacheBackend::increment_by_with_expiry` executes a single atomic
/// `EVAL` with `INCREMENT_WITH_EXPIRY_LUA`, without requiring an external Valkey.
#[tokio::test]
async fn increment_with_expiry_runs_in_one_atomic_eval() -> TestResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let recorded_evals: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = Arc::clone(&recorded_evals);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let recorded = Arc::clone(&recorded_clone);
            tokio::spawn(async move {
                let (read_half, mut write_half) = tokio::io::split(stream);
                let mut reader = BufReader::new(read_half);
                let mut counter: i64 = 0;
                loop {
                    let mut line = String::new();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let Some(count_str) = line.trim_end_matches(['\r', '\n']).strip_prefix('*')
                    else {
                        break;
                    };
                    let Ok(count) = count_str.parse::<usize>() else {
                        break;
                    };
                    let mut cmd = Vec::with_capacity(count);
                    for _ in 0..count {
                        let mut hdr = String::new();
                        if reader.read_line(&mut hdr).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let Ok(len) = hdr
                            .trim_end_matches(['\r', '\n'])
                            .trim_start_matches('$')
                            .parse::<usize>()
                        else {
                            return;
                        };
                        let mut buf = vec![0_u8; len + 2];
                        if reader.read_exact(&mut buf).await.is_err() {
                            return;
                        }
                        buf.truncate(len);
                        cmd.push(String::from_utf8_lossy(&buf).into_owned());
                    }
                    let verb = cmd
                        .first()
                        .map(|s| s.to_ascii_uppercase())
                        .unwrap_or_default();
                    let reply = match verb.as_str() {
                        "CLIENT" | "QUIT" => "+OK\r\n".to_string(),
                        "PING" => "+PONG\r\n".to_string(),
                        "INFO" => {
                            let body = "# Server\r\nredis_version:7.2.4\r\n";
                            format!("${}\r\n{body}\r\n", body.len())
                        }
                        "EVAL" => {
                            recorded.lock().push(cmd.clone());
                            let delta = cmd.get(4).and_then(|d| d.parse::<i64>().ok()).unwrap_or(1);
                            counter += delta;
                            format!(":{counter}\r\n")
                        }
                        _ => "-ERR unexpected command\r\n".to_string(),
                    };
                    if write_half.write_all(reply.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let backend = timeout(
        Duration::from_secs(10),
        ValkeyCacheBackend::connect(&format!("redis://127.0.0.1:{port}")),
    )
    .await??;

    assert_eq!(
        backend
            .increment_with_expiry("reauth:attempts:sess-1", Duration::from_secs(30))
            .await?,
        1
    );
    assert_eq!(
        backend
            .increment_by_with_expiry("reauth:attempts:sess-1", 4, Duration::from_secs(30))
            .await?,
        5
    );

    let evals = recorded_evals.lock();
    assert_eq!(evals.len(), 2);
    assert_eq!(
        evals[0],
        vec![
            "EVAL",
            INCREMENT_WITH_EXPIRY_LUA,
            "1",
            "reauth:attempts:sess-1",
            "1",
            "30000"
        ]
    );
    assert_eq!(
        evals[1],
        vec![
            "EVAL",
            INCREMENT_WITH_EXPIRY_LUA,
            "1",
            "reauth:attempts:sess-1",
            "4",
            "30000"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_hash_is_read_whole_and_the_server_says_its_release() -> TestResult {
    let Some(scratch) =
        Scratch::connect("a_hash_is_read_whole_and_the_server_says_its_release").await?
    else {
        return Ok(());
    };
    let valkey = &scratch.valkey;
    let client = valkey.client();
    let key = scratch.name("fleet-processes");

    assert!(valkey.hash_entries(&key).await?.is_empty());
    let _: i64 = client
        .custom(
            fred::types::CustomCommand::new_static(
                "HSET",
                fred::types::ClusterHash::FirstKey,
                false,
            ),
            vec![
                key.as_str(),
                r#"["app","app-7c9d"]"#,
                r#"{"role":"app"}"#,
                r#"["probe","probe-1"]"#,
                "",
            ],
        )
        .await?;
    let _: i64 = client.expire(&key, KEY_TTL.as_secs() as i64, None).await?;
    let entries = valkey.hash_entries(&key).await?;
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries.get(r#"["app","app-7c9d"]"#).map(String::as_str),
        Some(r#"{"role":"app"}"#)
    );
    assert_eq!(
        entries.get(r#"["probe","probe-1"]"#).map(String::as_str),
        Some("")
    );

    // A key of another kind is no hash.
    let text = scratch.name("text");
    valkey.set(&text, "word".to_string(), KEY_TTL).await?;
    assert!(valkey.hash_entries(&text).await.is_err());

    let info = valkey.server_info().await?;
    assert!(info.contains("redis_version:"), "{info}");

    valkey.delete(&key).await?;
    valkey.delete(&text).await?;
    Ok(())
}

#[tokio::test]
async fn a_hash_field_counts_up_with_the_hash_s_expiry() -> TestResult {
    let Some(scratch) = Scratch::connect("a_hash_field_counts_up_with_the_hash_s_expiry").await?
    else {
        return Ok(());
    };
    let valkey = &scratch.valkey;
    let key = scratch.name("notification-delivery-minutes");

    assert_eq!(
        valkey
            .hash_increment_with_expiry(&key, "a", 1, KEY_TTL)
            .await?,
        1
    );
    assert_eq!(
        valkey
            .hash_increment_with_expiry(&key, "a", 2, KEY_TTL)
            .await?,
        3
    );
    assert_eq!(
        valkey
            .hash_increment_with_expiry(&key, "b", 1, KEY_TTL)
            .await?,
        1
    );
    let entries = valkey.hash_entries(&key).await?;
    assert_eq!(entries.get("a").map(String::as_str), Some("3"));
    assert_eq!(entries.get("b").map(String::as_str), Some("1"));
    let ttl: i64 = valkey.client().ttl(&key).await?;
    assert!(ttl > 0 && ttl <= KEY_TTL.as_secs() as i64, "{ttl}");
    valkey.delete(&key).await?;
    Ok(())
}

#[tokio::test]
async fn a_list_keeps_its_newest_items_first_with_its_expiry() -> TestResult {
    let Some(scratch) =
        Scratch::connect("a_list_keeps_its_newest_items_first_with_its_expiry").await?
    else {
        return Ok(());
    };
    let valkey = &scratch.valkey;
    let key = scratch.name("process-registry-boots");

    assert!(valkey.list_range(&key, 0, -1).await?.is_empty());
    for item in ["1", "2", "3", "4"] {
        valkey.list_push_front_kept(&key, item, 3, KEY_TTL).await?;
    }
    // The newest first, at most three.
    assert_eq!(valkey.list_range(&key, 0, -1).await?, vec!["4", "3", "2"]);
    assert_eq!(valkey.list_range(&key, 0, 0).await?, vec!["4"]);
    let ttl: i64 = valkey.client().ttl(&key).await?;
    assert!(ttl > 0 && ttl <= KEY_TTL.as_secs() as i64, "{ttl}");

    // A key of another kind is no list.
    let text = scratch.name("text");
    valkey.set(&text, "word".to_string(), KEY_TTL).await?;
    assert!(valkey.list_range(&text, 0, -1).await.is_err());

    valkey.delete(&key).await?;
    valkey.delete(&text).await?;
    Ok(())
}

#[tokio::test]
async fn a_hash_field_is_set_with_the_hash_s_expiry_and_taken_out() -> TestResult {
    let Some(scratch) =
        Scratch::connect("a_hash_field_is_set_with_the_hash_s_expiry_and_taken_out").await?
    else {
        return Ok(());
    };
    let valkey = &scratch.valkey;
    let key = scratch.name("fleet-processes");

    valkey.hash_set_with_expiry(&key, "a", "1", KEY_TTL).await?;
    valkey.hash_set_with_expiry(&key, "b", "2", KEY_TTL).await?;
    valkey.hash_set_with_expiry(&key, "a", "3", KEY_TTL).await?;
    let entries = valkey.hash_entries(&key).await?;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries.get("a").map(String::as_str), Some("3"));
    let ttl: i64 = valkey.client().ttl(&key).await?;
    assert!(ttl > 0 && ttl <= KEY_TTL.as_secs() as i64, "{ttl}");

    assert_eq!(valkey.hash_delete(&key, &[]).await?, 0);
    assert_eq!(
        valkey
            .hash_delete(&key, &["a".to_string(), "missing".to_string()])
            .await?,
        1
    );
    let entries = valkey.hash_entries(&key).await?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries.get("b").map(String::as_str), Some("2"));

    // Less than a second is kept a second: never written without an expiry.
    valkey
        .hash_set_with_expiry(&key, "c", "4", Duration::from_millis(10))
        .await?;
    let ttl: i64 = valkey.client().ttl(&key).await?;
    assert!((0..=1).contains(&ttl), "{ttl}");
    valkey.delete(&key).await?;
    Ok(())
}

#[test]
fn valkey_timeouts_are_read_with_node_names_and_the_valkey_one_wins() {
    let read = |pairs: &[(&str, &str)]| {
        let mut warnings = Vec::new();
        let env = ou_config::EnvSource::from_pairs(pairs.iter().copied());
        (
            ValkeyTimeouts::from_env(&env, &mut warnings),
            warnings.len(),
        )
    };
    // Unset: fred's own 10 s to connect, and 5 s for a command, so that nobody waits for as
    // long as Valkey is away.
    assert_eq!(read(&[]), (ValkeyTimeouts::default(), 0));
    assert_eq!(ValkeyTimeouts::default().connect, Duration::from_secs(10));
    assert_eq!(
        ValkeyTimeouts::default().command,
        Some(Duration::from_secs(5))
    );
    let set = read(&[
        ("VALKEY_CONNECT_TIMEOUT_MS", "2500"),
        ("VALKEY_COMMAND_TIMEOUT_MS", "750"),
    ]);
    assert_eq!(
        set,
        (
            ValkeyTimeouts {
                connect: Duration::from_millis(2500),
                command: Some(Duration::from_millis(750)),
            },
            0
        )
    );
    // Node's REDIS_ names, while the VALKEY_ ones are unset.
    let redis = read(&[
        ("REDIS_CONNECT_TIMEOUT_MS", "1500"),
        ("REDIS_COMMAND_TIMEOUT_MS", "500"),
        ("VALKEY_COMMAND_TIMEOUT_MS", "900"),
    ])
    .0;
    assert_eq!(redis.connect, Duration::from_millis(1500));
    assert_eq!(redis.command, Some(Duration::from_millis(900)));
    // 0 is no limit on a command; a connect timeout must be 1 or more.
    let zero = read(&[
        ("VALKEY_CONNECT_TIMEOUT_MS", "0"),
        ("VALKEY_COMMAND_TIMEOUT_MS", "0"),
    ]);
    let unlimited = ValkeyTimeouts {
        command: None,
        ..ValkeyTimeouts::default()
    };
    assert_eq!(zero, (unlimited, 1));
}

#[tokio::test]
async fn a_command_that_outlasts_valkey_command_timeout_ms_fails() -> TestResult {
    let Some(url) = valkey_url("a_command_that_outlasts_valkey_command_timeout_ms_fails")? else {
        return Ok(());
    };
    let key = format!("ou-cache-test:{}:command-timeout", Uuid::new_v4());
    let timeouts = ValkeyTimeouts {
        command: Some(Duration::from_millis(300)),
        ..ValkeyTimeouts::default()
    };
    let limited = ValkeyCacheBackend::connect_with(&url, &ValkeyTls::default(), timeouts).await?;
    // BLPOP on a list nobody fills blocks for two seconds, or until the command times out.
    let started = std::time::Instant::now();
    let blpop = || CustomCommand::new_static("BLPOP", ClusterHash::FirstKey, true);
    let blocked: Result<Option<(String, String)>, _> = limited
        .client()
        .custom(blpop(), vec![key.clone(), "2".to_string()])
        .await;
    assert!(blocked.is_err(), "{blocked:?}");
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "{:?}",
        started.elapsed()
    );
    // Without one, the same command waits out the second it asks for.
    let no_limit = ValkeyTimeouts {
        command: None,
        ..ValkeyTimeouts::default()
    };
    let unlimited = ValkeyCacheBackend::connect_with(&url, &ValkeyTls::default(), no_limit).await?;
    let waited: Option<(String, String)> = unlimited
        .client()
        .custom(blpop(), vec![key.clone(), "1".to_string()])
        .await?;
    assert_eq!(waited, None);
    // The subscriber is never held to it: it keeps hearing what is published.
    let channel = format!("{key}:channel");
    let mut heard = limited.subscribe(&channel).await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    unlimited.publish(&channel, "after".to_string()).await?;
    let message = timeout(Duration::from_secs(5), heard.recv()).await?;
    assert_eq!(message.as_deref(), Some("after"));
    Ok(())
}

#[tokio::test]
async fn the_latest_moment_of_each_member_is_kept_and_when_that_began() -> TestResult {
    let Some(scratch) = Scratch::connect("latest").await? else {
        return Ok(());
    };
    let valkey = &scratch.valkey;
    let name = scratch.name("arrivals");
    let key = name.as_str();
    let [a, b, c] = ["a", "b", "c"].map(str::to_string);
    let all = [c.clone(), a.clone(), b.clone()];
    let note = |members: Vec<String>, at| async move {
        valkey.note_latest(key, &members, at, KEY_TTL).await
    };
    note(vec![a.clone(), b.clone()], 1_800_000_002_000).await?;
    // One that was gathered earlier and written later takes nothing back.
    note(vec![a.clone()], 1_800_000_001_000).await?;
    note(vec![b.clone()], 1_800_000_003_000).await?;
    // Nothing happened to `c` since the set began, which is the earliest moment noted.
    assert_eq!(
        valkey
            .latest_of(key, &all, 1_800_000_009_000, KEY_TTL)
            .await?,
        [1_800_000_001_000, 1_800_000_002_000, 1_800_000_003_000]
    );
    let ttl: i64 = valkey.client().ttl(key).await?;
    assert!((25..=30).contains(&ttl), "{ttl}");

    // Lost, the set begins anew: whatever happened before is not known.
    valkey.delete(key).await?;
    for later in [1_800_000_010_000, 1_800_000_020_000] {
        assert_eq!(
            valkey.latest_of(key, &all, later, KEY_TTL).await?,
            [1_800_000_010_000; 3]
        );
    }

    // More than one script goes through.
    let many: Vec<String> = (0..2_500).map(|number| format!("many-{number}")).collect();
    note(many[..2_400].to_vec(), 1_800_000_030_000).await?;
    let latest = valkey
        .latest_of(key, &many, 1_800_000_040_000, KEY_TTL)
        .await?;
    assert_eq!(latest[..2_400], [1_800_000_030_000; 2_400]);
    assert_eq!(latest[2_400..], [1_800_000_010_000; 100]);
    valkey.delete(key).await?;
    Ok(())
}
