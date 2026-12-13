//! The multi-replica backend against a real Valkey, from `OU_TEST_VALKEY_URL`
//! (e.g. `redis://127.0.0.1:6379`).
//!
//! Without it each test prints that it skipped and passes, unless
//! `OU_TEST_REQUIRE_SERVICES=1`, which makes it fail instead. CI runs suites
//! concurrently against one Valkey, so every test touches only keys and channels
//! under a prefix of its own (unique per run) and removes the keys it made; every
//! key also has a short TTL, so a test that fails half-way leaves nothing behind.

use fred::prelude::{Builder, ClientLike, Config, PubsubInterface};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, DistributedLock, LockLease, PubSubBackend,
    ValkeyCacheBackend, ValkeyTls,
};
use std::time::Duration;
use tokio::io::AsyncReadExt;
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
    assert!(matches!(unreachable, Err(CacheError::Backend(_))));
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
    assert!(matches!(connected, Err(CacheError::Backend(_))));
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
    let Err(CacheError::Backend(error)) = connected else {
        return Err("the server hung up, so connect should have failed".into());
    };
    assert!(!error.contains("TLS"), "{error}");
    Ok(())
}
