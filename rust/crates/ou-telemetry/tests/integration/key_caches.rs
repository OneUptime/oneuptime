//! What the ingest remembers of its keys, and how it learns that one changed:
//! Node's `InMemoryTTLCache` and `CacheGenerations`, with the time a test's
//! own and Valkey stood in for by caches that fail, or wait, when told to.

use async_trait::async_trait;
use ou_cache::generations::{
    clear_explicit_shared_read_ttl, connect_pubsub_subscriber, is_pubsub_subscribed,
    set_shared_read_ttl, shared_read_ttl, shared_read_ttl_from_env, DEFAULT_PUBSUB_SHARED_READ_TTL,
};
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_telemetry::cache_generations::{
    is_shared_generation, new_generation_token, CacheGenerations, CACHE_GENERATIONS_CHANNEL,
    DEFAULT_GENERATION, SHARED_READ_TTL, UNREACHABLE_GENERATION,
};
use ou_telemetry::ttl_cache::{CacheClock, ManualClock, SystemClock, TtlCache};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NAMESPACE: &str = "telemetry-ingestion-key-generation";
const TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Valkey, as a test needs it: up or down, a write it refuses once, a read
/// that, once it has read, waits to be let go when asked to, and a write
/// that waits to be let go before it is made, so that a change can be made
/// while a read or a write is under way.
struct TestValkey {
    kept: LocalCacheBackend,
    is_down: AtomicBool,
    refuse_next_write: AtomicBool,
    hold_next_read: AtomicBool,
    read_held: Notify,
    let_read_go: Notify,
    hold_next_write: AtomicBool,
    write_held: Notify,
    let_write_go: Notify,
}

impl TestValkey {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            kept: LocalCacheBackend::new(1_000),
            is_down: AtomicBool::new(false),
            refuse_next_write: AtomicBool::new(false),
            hold_next_read: AtomicBool::new(false),
            read_held: Notify::new(),
            let_read_go: Notify::new(),
            hold_next_write: AtomicBool::new(false),
            write_held: Notify::new(),
            let_write_go: Notify::new(),
        })
    }

    fn down(&self, is_down: bool) {
        self.is_down.store(is_down, Ordering::SeqCst);
    }

    fn answer(&self) -> Result<(), CacheError> {
        if self.is_down.load(Ordering::SeqCst) {
            return Err(CacheError::Backend("Valkey is down".into()));
        }
        Ok(())
    }
}

#[async_trait]
impl CacheBackend for TestValkey {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let read = match self.answer() {
            Ok(()) => self.kept.get(key).await,
            Err(err) => Err(err),
        };
        if self.hold_next_read.swap(false, Ordering::SeqCst) {
            self.read_held.notify_one();
            self.let_read_go.notified().await;
        }
        read
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        if self.hold_next_write.swap(false, Ordering::SeqCst) {
            self.write_held.notify_one();
            self.let_write_go.notified().await;
        }
        self.answer()?;
        if self.refuse_next_write.swap(false, Ordering::SeqCst) {
            return Err(CacheError::Backend("Valkey refused the write".into()));
        }
        self.kept.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.answer()?;
        self.kept.delete(key).await
    }
}

/// Pub/Sub that takes no announcement.
struct NoPubSub;

#[async_trait]
impl PubSubBackend for NoPubSub {
    async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
        Err(CacheError::Backend("no Pub/Sub".into()))
    }

    async fn subscribe(
        &self,
        _channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
        Err(CacheError::Backend("no Pub/Sub".into()))
    }
}

fn generations(
    valkey: Option<Arc<TestValkey>>,
    pubsub: Option<Arc<dyn PubSubBackend>>,
    clock: &Arc<ManualClock>,
) -> CacheGenerations {
    CacheGenerations::new(
        NAMESPACE,
        "telemetry ingestion keys",
        TTL,
        valkey.map(|valkey| valkey as Arc<dyn CacheBackend>),
        pubsub,
        clock.clone(),
    )
}

#[test]
fn entries_are_kept_until_their_time_is_up_and_the_oldest_written_goes_first() {
    let clock = ManualClock::new();
    let start = clock.now();
    let mut cache: TtlCache<u32> = TtlCache::new(2);
    assert!(cache.is_empty());

    cache.set("a", 1, Duration::from_secs(10), start);
    cache.set("b", 2, Duration::from_secs(10), start);
    // Kept up to and at the time it is up (Node's `now > expiresAt`).
    assert_eq!(cache.get("a", start + Duration::from_secs(10)), Some(1));
    // Rewriting an entry makes it the newest, and does not evict another.
    cache.set("a", 3, Duration::from_secs(10), start);
    assert_eq!(cache.len(), 2);
    // A third entry evicts the one written longest ago: "b".
    cache.set("c", 4, Duration::from_secs(10), start);
    assert_eq!(cache.get("b", start), None);
    assert_eq!(cache.get("a", start), Some(3));
    assert_eq!(cache.get("c", start), Some(4));

    // Past its time an entry is gone, and cannot be changed.
    let later = start + Duration::from_millis(10_001);
    assert_eq!(cache.get_mut("a", later), None);
    assert_eq!(cache.get("a", later), None);
    assert_eq!(cache.len(), 1);
    // Changed in place, it keeps its time.
    if let Some(value) = cache.get_mut("c", start) {
        *value = 5;
    }
    assert_eq!(cache.get("c", start + Duration::from_secs(10)), Some(5));
    assert_eq!(cache.get_mut("missing", start), None);

    cache.delete("c");
    cache.delete("missing");
    assert!(cache.is_empty());
    cache.set("d", 7, Duration::from_secs(1), start);
    cache.clear();
    assert_eq!(cache.get("d", start), None);

    // A cache holds at least one entry.
    let mut one: TtlCache<u32> = TtlCache::new(0);
    one.set("x", 1, Duration::from_secs(1), start);
    one.set("y", 2, Duration::from_secs(1), start);
    assert_eq!(one.get("x", start), None);
    assert_eq!(one.get("y", start), Some(2));
}

#[test]
fn a_manual_clock_moves_only_when_told_to_and_the_system_clock_always() {
    let clock = ManualClock::new();
    let start = clock.now();
    assert_eq!(clock.now(), start);
    clock.advance(Duration::from_millis(1_500));
    assert_eq!(clock.now() - start, Duration::from_millis(1_500));
    let before = Instant::now();
    assert!(SystemClock.now() >= before);
    assert!(format!("{clock:?}").contains("ManualClock"));
}

#[tokio::test]
async fn a_change_is_shared_on_valkey_under_nodes_key_and_announced() -> TestResult {
    let clock = ManualClock::new();
    let valkey = TestValkey::new();
    let announcements = Arc::new(LocalCacheBackend::new(10));
    let mut heard = announcements.subscribe(CACHE_GENERATIONS_CHANNEL).await?;
    let generations = generations(
        Some(valkey.clone()),
        Some(announcements.clone() as Arc<dyn PubSubBackend>),
        &clock,
    );
    assert_eq!(generations.shared_key("k"), format!("{NAMESPACE}-k"));
    assert!(format!("{generations:?}").contains(NAMESPACE));

    // Before any change, both parts are Node's "0".
    assert_eq!(generations.get("k").await, "0.0");

    // A change (each key once) is written to Valkey and announced as Node announces it.
    generations.bump(&["k".into(), "k".into()]).await;
    let token = valkey
        .kept
        .get(&format!("{NAMESPACE}-k"))
        .await?
        .ok_or("the change is on Valkey")?;
    assert_eq!(generations.get("k").await, format!("{token}.0"));
    let announced = tokio::time::timeout(Duration::from_secs(5), heard.recv())
        .await?
        .ok_or("the change is announced")?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&announced)?,
        serde_json::json!([NAMESPACE, "k", token])
    );
    assert!(!generations.has_unsent_change("k"));

    // A change another process made is read once the shared read is a second old.
    valkey
        .kept
        .set(&format!("{NAMESPACE}-k"), "from-node".into(), TTL)
        .await?;
    assert_eq!(generations.get("k").await, format!("{token}.0"));
    clock.advance(SHARED_READ_TTL + Duration::from_millis(1));
    assert_eq!(generations.get("k").await, "from-node.0");

    // An empty value is read as Node reads it: as "0".
    valkey
        .kept
        .set(&format!("{NAMESPACE}-e"), String::new(), TTL)
        .await?;
    assert_eq!(generations.get("e").await, "0.0");
    Ok(())
}

#[tokio::test]
async fn a_shared_part_is_gone_by_as_long_as_cache_generations_shared_read_ttl_ms_says(
) -> TestResult {
    let clock = ManualClock::new();
    let valkey = TestValkey::new();
    let env = ou_config::EnvSource::from_pairs([("CACHE_GENERATIONS_SHARED_READ_TTL_MS", "5000")]);
    let ttl = shared_read_ttl_from_env(&env, &mut Vec::new());
    assert_eq!(ttl, Duration::from_secs(5));
    // Unset, a second (`SHARED_READ_TTL`), as every other test here goes by.
    assert_eq!(shared_read_ttl(), SHARED_READ_TTL);
    set_shared_read_ttl(ttl);
    let patient = generations(Some(valkey.clone()), None, &clock);
    let key = format!("{NAMESPACE}-k");
    valkey.kept.set(&key, "first".into(), TTL).await?;
    assert_eq!(patient.get("k").await, "first.0");

    // Another process's change is not read within the five seconds...
    valkey.kept.set(&key, "second".into(), TTL).await?;
    clock.advance(SHARED_READ_TTL + Duration::from_millis(1));
    assert_eq!(patient.get("k").await, "first.0");
    // ...and is once they are up.
    clock.advance(Duration::from_secs(4));
    assert_eq!(patient.get("k").await, "second.0");

    // Shorter than a second, it is read again that much sooner.
    set_shared_read_ttl(Duration::from_millis(200));
    let quick = generations(Some(valkey.clone()), None, &clock);
    valkey.kept.set(&key, "third".into(), TTL).await?;
    assert_eq!(quick.get("k").await, "third.0");
    valkey.kept.set(&key, "fourth".into(), TTL).await?;
    clock.advance(Duration::from_millis(201));
    assert_eq!(quick.get("k").await, "fourth.0");
    clear_explicit_shared_read_ttl();
    Ok(())
}

#[tokio::test]
async fn while_valkey_is_down_a_change_counts_here_and_is_written_when_it_answers() -> TestResult {
    let clock = ManualClock::new();
    let valkey = TestValkey::new();
    let generations = generations(
        Some(valkey.clone()),
        Some(Arc::new(NoPubSub) as Arc<dyn PubSubBackend>),
        &clock,
    );
    assert_eq!(generations.get("k").await, "0.0");

    valkey.down(true);
    clock.advance(SHARED_READ_TTL + Duration::from_millis(1));
    // What Valkey last held is named in the marker, so nothing kept before is served.
    assert_eq!(generations.get("k").await, "unreachable:0.0");
    assert_eq!(
        generations.get("never-seen").await,
        format!("{UNREACHABLE_GENERATION}.{DEFAULT_GENERATION}")
    );
    assert!(!is_shared_generation("unreachable:0.0"));
    assert!(!is_shared_generation("unreachable.0"));
    assert!(is_shared_generation("0.0"));

    // A change Valkey does not take counts in this process.
    generations.bump(&["k".into()]).await;
    assert!(generations.has_unsent_change("k"));
    let own = generations.get("k").await;
    assert!(own.starts_with("unreachable:0."));
    assert_ne!(own, "unreachable:0.0");

    // Valkey answers again, a second after the change failed: the change
    // is written there, and is every process's.
    valkey.down(false);
    clock.advance(SHARED_READ_TTL + Duration::from_millis(1));
    let resent = generations.get("k").await;
    let shared = valkey
        .kept
        .get(&format!("{NAMESPACE}-k"))
        .await?
        .ok_or("the change is on Valkey")?;
    assert_eq!(resent, format!("{shared}.0"));
    assert!(!generations.has_unsent_change("k"));

    // A change Valkey does not take, retried too soon, is not written.
    valkey.down(true);
    generations.bump(&["r".into()]).await;
    valkey.down(false);
    let too_soon = generations.get("r").await;
    assert!(too_soon.starts_with("0."));
    assert!(generations.has_unsent_change("r"));
    Ok(())
}

#[tokio::test]
async fn a_resent_change_valkey_does_not_take_is_tried_again_later() -> TestResult {
    let clock = ManualClock::new();
    let valkey = TestValkey::new();
    let generations = generations(Some(valkey.clone()), None, &clock);
    valkey.down(true);
    generations.bump(&["k".into()]).await;
    clock.advance(SHARED_READ_TTL + Duration::from_millis(1));
    // Valkey answers the read, then refuses the write again: the change
    // still counts here, and is tried again a second later.
    valkey.down(false);
    valkey.refuse_next_write.store(true, Ordering::SeqCst);
    let generation = generations.get("k").await;
    assert!(generations.has_unsent_change("k"));
    assert!(generation.starts_with("0."));
    assert_ne!(generation, "0.0");
    clock.advance(SHARED_READ_TTL + Duration::from_millis(1));
    let written = generations.get("k").await;
    assert!(!generations.has_unsent_change("k"));
    let shared = valkey
        .kept
        .get(&format!("{NAMESPACE}-k"))
        .await?
        .ok_or("the change is on Valkey")?;
    assert_eq!(written, format!("{shared}.0"));
    Ok(())
}

/// Regression for #21812: on a single-node install without Valkey (`cache: None`),
/// generations count locally with no `unreachable` marker, no unsent retry state, and
/// no warning.
#[tokio::test]
async fn without_valkey_changes_count_locally_without_retry_or_warning() {
    let clock = ManualClock::new();
    let generations = generations(None, None, &clock);
    assert_eq!(generations.get("k").await, "0.0");
    assert!(is_shared_generation(&generations.get("k").await));
    generations.bump(&["k".into()]).await;
    assert!(!generations.has_unsent_change("k"));
    let first = generations.get("k").await;
    assert!(is_shared_generation(&first), "got {first}");
    assert_ne!(first, "0.0");
    assert!(first.ends_with(".0"), "got {first}");

    // Even after SHARED_READ_TTL passes, the local bump stays intact without retrying.
    clock.advance(SHARED_READ_TTL + Duration::from_secs(5));
    assert_eq!(generations.get("k").await, first);
    assert!(!generations.has_unsent_change("k"));

    // A second bump advances the generation again cleanly.
    generations.bump(&["k".into()]).await;
    let second = generations.get("k").await;
    assert_ne!(second, first);
    assert!(is_shared_generation(&second), "got {second}");
    assert!(!generations.has_unsent_change("k"));
}

#[tokio::test]
async fn a_read_under_way_when_a_change_is_made_does_not_decide_after_it() -> TestResult {
    let clock = ManualClock::new();
    let valkey = TestValkey::new();
    let generations = generations(Some(valkey.clone()), None, &clock);

    // A change to the same key, which Valkey takes: what the change wrote is
    // read, not what the read found before it.
    valkey.hold_next_read.store(true, Ordering::SeqCst);
    let (read, ()) = tokio::join!(generations.get("same"), async {
        valkey.read_held.notified().await;
        generations.bump(&["same".into()]).await;
        valkey.let_read_go.notify_one();
    });
    let written = valkey
        .kept
        .get(&format!("{NAMESPACE}-same"))
        .await?
        .ok_or("the change is on Valkey")?;
    assert_eq!(read, format!("{written}.0"));

    // A change to the same key that Valkey does not take: it counts here.
    clock.advance(SHARED_READ_TTL + Duration::from_millis(1));
    valkey.hold_next_read.store(true, Ordering::SeqCst);
    let (read, ()) = tokio::join!(generations.get("same"), async {
        valkey.read_held.notified().await;
        valkey.down(true);
        generations.bump(&["same".into()]).await;
        valkey.down(false);
        valkey.let_read_go.notify_one();
    });
    assert!(read.starts_with(&format!("{written}.")));
    assert_ne!(read, format!("{written}.0"));

    // A change to another key: the read is made again.
    valkey.hold_next_read.store(true, Ordering::SeqCst);
    let (read, ()) = tokio::join!(generations.get("other"), async {
        valkey.read_held.notified().await;
        generations.bump(&["third".into()]).await;
        valkey.let_read_go.notify_one();
    });
    assert_eq!(read, "0.0");

    // A read that fails while a change is made is not remembered either.
    valkey.down(true);
    valkey.hold_next_read.store(true, Ordering::SeqCst);
    let (read, ()) = tokio::join!(generations.get("failing"), async {
        valkey.read_held.notified().await;
        generations.bump(&["fourth".into()]).await;
        valkey.let_read_go.notify_one();
    });
    assert_eq!(read, "unreachable.0");
    Ok(())
}

#[tokio::test]
async fn an_older_change_landing_late_leaves_a_newer_one_counting_here() -> TestResult {
    let clock = ManualClock::new();
    let valkey = TestValkey::new();
    let generations = generations(Some(valkey.clone()), None, &clock);

    // The older change's write is under way when a newer one is made, which
    // Valkey does not take; then the older one lands.
    let keys = vec!["k".to_string()];
    valkey.hold_next_write.store(true, Ordering::SeqCst);
    let ((), ()) = tokio::join!(generations.bump(&keys), async {
        valkey.write_held.notified().await;
        valkey.down(true);
        generations.bump(&keys).await;
        valkey.down(false);
        valkey.let_write_go.notify_one();
    });
    let older = valkey
        .kept
        .get(&format!("{NAMESPACE}-k"))
        .await?
        .ok_or("the older change is on Valkey")?;
    // The newer change still counts here, beside the older one...
    assert!(generations.has_unsent_change("k"));
    let generation = generations.get("k").await;
    assert!(generation.starts_with(&format!("{older}.")));
    assert_ne!(generation, format!("{older}.0"));
    // ...and is written once its second is up.
    clock.advance(SHARED_READ_TTL + Duration::from_millis(1));
    let written = generations.get("k").await;
    assert!(!generations.has_unsent_change("k"));
    let newer = valkey
        .kept
        .get(&format!("{NAMESPACE}-k"))
        .await?
        .ok_or("the newer change is on Valkey")?;
    assert_ne!(newer, older);
    assert_eq!(written, format!("{newer}.0"));
    Ok(())
}

#[tokio::test]
async fn an_older_change_failing_late_does_not_put_off_a_newer_ones_retry() -> TestResult {
    let clock = ManualClock::new();
    let valkey = TestValkey::new();
    let generations = generations(Some(valkey.clone()), None, &clock);

    // Both changes fail; the older one a second after the newer one.
    let keys = vec!["k".to_string()];
    valkey.hold_next_write.store(true, Ordering::SeqCst);
    let ((), ()) = tokio::join!(generations.bump(&keys), async {
        valkey.write_held.notified().await;
        valkey.down(true);
        generations.bump(&keys).await;
        clock.advance(SHARED_READ_TTL + Duration::from_millis(1));
        valkey.let_write_go.notify_one();
    });
    assert!(generations.has_unsent_change("k"));
    // The newer change is retried on its own second, not the older one's.
    valkey.down(false);
    let written = generations.get("k").await;
    assert!(!generations.has_unsent_change("k"));
    let shared = valkey
        .kept
        .get(&format!("{NAMESPACE}-k"))
        .await?
        .ok_or("the newer change is on Valkey")?;
    assert_eq!(written, format!("{shared}.0"));
    Ok(())
}

#[test]
fn a_token_is_made_as_nodes_new_token_makes_one() {
    let token = new_generation_token();
    let (time, random) = token.split_once('-').unwrap_or_default();
    assert!(!time.is_empty());
    assert!(time
        .bytes()
        .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()));
    assert_eq!(random.len(), 12);
    assert!(random.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(token, new_generation_token());
}

/// Controllable Pub/Sub channel whose sender a test can send announcements on and drop to
/// simulate a broken Valkey Pub/Sub connection.
struct ControlledPubSub {
    sender: Mutex<Option<mpsc::Sender<String>>>,
}

impl ControlledPubSub {
    fn new() -> Self {
        Self {
            sender: Mutex::new(None),
        }
    }

    async fn send(&self, payload: String) -> Result<(), String> {
        let tx = self.sender.lock().clone().ok_or("no active subscriber")?;
        tx.send(payload).await.map_err(|err| err.to_string())
    }

    fn disconnect(&self) {
        self.sender.lock().take();
    }
}

#[async_trait]
impl PubSubBackend for ControlledPubSub {
    async fn publish(&self, _channel: &str, payload: String) -> Result<(), CacheError> {
        let tx = self.sender.lock().clone();
        if let Some(tx) = tx {
            let _ = tx.send(payload).await;
        }
        Ok(())
    }

    async fn subscribe(&self, _channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        let (tx, rx) = mpsc::channel(32);
        *self.sender.lock() = Some(tx);
        Ok(rx)
    }
}

#[tokio::test]
async fn while_subscribed_shared_generations_live_30s_hear_bumps_at_once_and_fall_back_on_disconnect(
) -> TestResult {
    let clock = ManualClock::new();
    let valkey = TestValkey::new();
    let pubsub = Arc::new(ControlledPubSub::new());
    let gens = generations(Some(valkey.clone()), None, &clock);
    let key = format!("{NAMESPACE}-k");
    valkey.kept.set(&key, "before".into(), TTL).await?;

    // Before subscribing, polling TTL is 1 s.
    assert!(!is_pubsub_subscribed());
    assert_eq!(shared_read_ttl(), SHARED_READ_TTL);
    assert_eq!(gens.get("k").await, "before.0");

    // Change Valkey before subscribing; connecting Pub/Sub clears cached shared reads (`heardAgain`)
    // so stale reads from before subscription are never stretched to 30 s.
    valkey.kept.set(&key, "v1".into(), TTL).await?;
    let listener = connect_pubsub_subscriber(pubsub.clone())
        .await?
        .ok_or("Pub/Sub is off")?;
    assert!(is_pubsub_subscribed());
    assert_eq!(shared_read_ttl(), DEFAULT_PUBSUB_SHARED_READ_TTL);
    assert_eq!(gens.get("k").await, "v1.0");

    // While subscribed, an unannounced Valkey mutation is not re-read for 29 s (30 s TTL)...
    valkey.kept.set(&key, "silent-v2".into(), TTL).await?;
    clock.advance(Duration::from_secs(29));
    assert_eq!(gens.get("k").await, "v1.0");

    // ...but an announced cross-pod bump updates the tracked key immediately!
    pubsub
        .send(serde_json::json!([NAMESPACE, "k", "pushed-v3"]).to_string())
        .await?;
    // Untracked key announcement is ignored (no cache pollution).
    pubsub
        .send(serde_json::json!([NAMESPACE, "never-tracked", "ignored-token"]).to_string())
        .await?;
    tokio::time::timeout(Duration::from_secs(2), async {
        while gens.get("k").await != "pushed-v3.0" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(gens.get("k").await, "pushed-v3.0");
    assert_eq!(gens.get("never-tracked").await, "0.0");

    // After 30 s + 1 ms, the pushed value expires and Valkey is re-read.
    clock.advance(DEFAULT_PUBSUB_SHARED_READ_TTL + Duration::from_millis(1));
    assert_eq!(gens.get("k").await, "silent-v2.0");

    // Dropping the Pub/Sub stream clears shared cache (`onDown`) and falls back to 1 s polling.
    valkey.kept.set(&key, "after-drop".into(), TTL).await?;
    pubsub.disconnect();
    tokio::time::timeout(Duration::from_secs(5), async {
        while is_pubsub_subscribed() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(shared_read_ttl(), SHARED_READ_TTL);
    assert_eq!(gens.get("k").await, "after-drop.0");

    // And subsequent reads use 1 s polling again.
    valkey.kept.set(&key, "after-1s".into(), TTL).await?;
    clock.advance(SHARED_READ_TTL + Duration::from_millis(1));
    assert_eq!(gens.get("k").await, "after-1s.0");
    listener.abort();
    Ok(())
}

#[tokio::test]
async fn live_valkey_cross_pod_bump_reaches_subscribed_reader_within_30s_window() -> TestResult {
    let url = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?);
    let writer_valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let reader_valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let ns = format!("test-gen-pubsub-{}", Uuid::new_v4().simple());
    let key = "project-alpha";
    let shared_key = format!("{ns}-{key}");

    let writer_clock = ManualClock::new();
    let reader_clock = ManualClock::new();

    let writer = CacheGenerations::new(
        ns.clone(),
        "test writer",
        Duration::from_secs(60),
        Some(writer_valkey.clone() as Arc<dyn CacheBackend>),
        Some(writer_valkey.clone() as Arc<dyn PubSubBackend>),
        writer_clock,
    );
    let reader = CacheGenerations::new(
        ns.clone(),
        "test reader",
        Duration::from_secs(60),
        Some(reader_valkey.clone() as Arc<dyn CacheBackend>),
        None,
        reader_clock.clone(),
    );

    let listener = connect_pubsub_subscriber(reader_valkey)
        .await?
        .ok_or("Pub/Sub is off")?;
    assert!(is_pubsub_subscribed());

    // Prime reader cache with initial generation "0.0".
    assert_eq!(reader.get(key).await, "0.0");

    // Advance 15 s (still well inside the 30 s Pub/Sub TTL) and bump from another pod.
    reader_clock.advance(Duration::from_secs(15));
    writer.bump(&[key.to_string()]).await;
    let expected_token = writer_valkey
        .get(&shared_key)
        .await?
        .ok_or("writer should store generation token in Valkey")?;
    let expected = format!("{expected_token}.0");

    // Reader must learn the new token immediately via Valkey Pub/Sub without waiting 30 s.
    tokio::time::timeout(Duration::from_secs(5), async {
        while reader.get(key).await != expected {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(reader.get(key).await, expected);

    listener.abort();
    let _ = writer_valkey.delete(&shared_key).await;
    Ok(())
}
