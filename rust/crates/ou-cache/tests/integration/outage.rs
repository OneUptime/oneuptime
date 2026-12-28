//! A Valkey that goes away and comes back, seen through a relay of the test's own, so that no
//! other test's connection is touched.

use fred::prelude::{ClientLike, KeysInterface, LuaInterface};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, CacheStructures, DistributedLock, PubSubBackend,
    PubSubEvent, ValkeyCacheBackend, ValkeyTimeouts, ValkeyTls,
};
use std::future::Future;
use std::time::{Duration, Instant};
use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::Receiver;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the relay does with what it is sent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Relay {
    /// Passes it on, both ways.
    Open,
    /// Passes it on, and each answer [`SLOWNESS`] late.
    Slow,
    /// Closes the connection: Valkey is stopped.
    Closed,
    /// Leaves it, and takes new ones: Valkey hangs. When it is open again, it passes on what
    /// came on the older connections [`LATENESS`] after what comes on the new ones.
    Silent,
    /// Leaves the connections it has for good, and passes on what comes on new ones: another
    /// Valkey has taken the place of one that hangs.
    Replaced,
}

const SLOWNESS: Duration = Duration::from_millis(500);
const LATENESS: Duration = Duration::from_millis(700);

/// A relay to the Valkey of `OU_TEST_VALKEY_URL`: its own URL and what it does; `None` where
/// no Valkey is given, which only a developer's machine may.
async fn relay(
) -> Result<Option<(String, String, watch::Sender<Relay>)>, Box<dyn std::error::Error>> {
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
            return Err("OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1".into());
        }
        println!("skipped: set OU_TEST_VALKEY_URL to run it against a real Valkey");
        return Ok(None);
    };
    let (before, address) = url
        .split_once("://")
        .map(|(scheme, rest)| {
            let rest = rest.split('/').next().unwrap_or(rest);
            let (user, address) = rest.rsplit_once('@').unwrap_or(("", rest));
            let user = if user.is_empty() {
                String::new()
            } else {
                format!("{user}@")
            };
            (format!("{scheme}://{user}"), address.to_string())
        })
        .ok_or("OU_TEST_VALKEY_URL names no server")?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let through = format!("{before}{}", listener.local_addr()?);
    let (set, state) = watch::channel(Relay::Open);
    tokio::spawn(async move {
        while let Ok((near, _)) = listener.accept().await {
            tokio::spawn(pass(near, address.clone(), state.clone()));
        }
    });
    Ok(Some((url, through, set)))
}

async fn pass(mut near: TcpStream, address: String, mut state: watch::Receiver<Relay>) {
    let made_while = *state.borrow_and_update();
    if made_while == Relay::Closed {
        return;
    }
    let Ok(mut far) = TcpStream::connect(address).await else {
        return;
    };
    let mut is_late = false;
    loop {
        let now = *state.borrow_and_update();
        let passes = match now {
            Relay::Closed => return,
            Relay::Silent => {
                is_late = made_while != Relay::Silent;
                false
            }
            Relay::Replaced => made_while == Relay::Replaced,
            Relay::Open | Relay::Slow => true,
        };
        if passes && std::mem::take(&mut is_late) {
            tokio::time::sleep(LATENESS).await;
        }
        tokio::select! {
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            () = copy(&mut near, &mut far, now), if passes => return,
        }
    }
}

/// Passes on what comes both ways; while it is slow, what `far` answers [`SLOWNESS`] late.
async fn copy(near: &mut TcpStream, far: &mut TcpStream, now: Relay) {
    if now != Relay::Slow {
        let _ = copy_bidirectional(near, far).await;
        return;
    }
    let (mut asked, mut to_near) = near.split();
    let (mut answered, mut to_far) = far.split();
    let answers = async {
        let mut some = vec![0; 65_536];
        while let Ok(length @ 1..) = answered.read(&mut some).await {
            tokio::time::sleep(SLOWNESS).await;
            if to_near.write_all(&some[..length]).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        _ = tokio::io::copy(&mut asked, &mut to_far) => {}
        () = answers => {}
    }
}

/// Waits until `done`, for fifteen seconds at most.
async fn until(what: &str, mut done: impl FnMut() -> bool) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        if Instant::now() > deadline {
            return Err(format!("{what} did not happen").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

/// Publishes on `channel` until `heard` has it: a subscription may reach Valkey after what is
/// published at the same time.
async fn until_heard(
    other: &ValkeyCacheBackend,
    channel: &str,
    heard: &mut Receiver<PubSubEvent>,
) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        other.publish(channel, "after".to_string()).await?;
        if let Ok(event) = tokio::time::timeout(Duration::from_millis(200), heard.recv()).await {
            assert_eq!(event, Some(PubSubEvent::Message("after".to_string())));
            return Ok(());
        }
    }
    Err("what is published is not heard".into())
}

/// Waits until the commands of `valkey` have their own `limit` again.
async fn until_back(valkey: &ValkeyCacheBackend, limit: Duration) -> TestResult {
    until("the connection coming back", || {
        !valkey.is_away() && valkey.client().perf_config().default_command_timeout == limit
    })
    .await
}

/// Connected through the relay, each command taking at most `command`.
async fn connected_with(
    through: &str,
    command: Duration,
) -> Result<ValkeyCacheBackend, CacheError> {
    let timeouts = ValkeyTimeouts {
        command: Some(command),
        ..ValkeyTimeouts::default()
    };
    ValkeyCacheBackend::connect_with(through, &ValkeyTls::default(), timeouts).await
}

/// Asks `valkey` twenty times a second for as long as it is not aborted, whatever comes of it:
/// a server at work.
fn at_work(valkey: &ValkeyCacheBackend) -> JoinHandle<()> {
    let valkey = valkey.clone();
    tokio::spawn(async move {
        loop {
            let asks = valkey.clone();
            tokio::spawn(async move { asks.get("ou-cache-test:at-work").await.is_ok() });
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
}

/// Waits until a command is refused at once on `valkey`, whose Valkey has gone away. Its client
/// may be connected already, to one that is not trusted yet.
async fn until_refused_at_once(valkey: &ValkeyCacheBackend) -> TestResult {
    let own_limit = Duration::from_millis(100);
    until("the connection's loss being noticed", || {
        valkey.client().perf_config().default_command_timeout < own_limit
    })
    .await
}

/// `asked` must fail, and at once.
async fn refused_at_once<T: std::fmt::Debug, E: std::fmt::Display>(
    what: &str,
    asked: impl Future<Output = Result<T, E>>,
) -> Result<E, Box<dyn std::error::Error>> {
    let started = Instant::now();
    let answer = tokio::time::timeout(Duration::from_secs(20), asked)
        .await
        .map_err(|_| format!("{what} is waited for"))?;
    let took = started.elapsed();
    assert!(took < Duration::from_secs(1), "{what} took {took:?}");
    match answer {
        Ok(answer) => Err(format!("{what} was answered {answer:?}").into()),
        Err(error) => Ok(error),
    }
}

/// Pages, API calls and paging once waited for as long as Valkey was away.
#[tokio::test]
async fn what_is_asked_while_valkey_is_away_is_refused_at_once() -> TestResult {
    let Some((_, through, relay)) = relay().await? else {
        return Ok(());
    };
    let valkey = ValkeyCacheBackend::connect(&through).await?;
    let key = format!("ou-cache-test:{}:away", Uuid::new_v4());
    let ttl = Duration::from_secs(60);
    let lease = valkey.acquire(&key, ttl).await?.ok_or("the lock is free")?;

    relay.send(Relay::Closed)?;
    until_refused_at_once(&valkey).await?;
    let text = || "value".to_string();
    let errors: Vec<CacheError> = vec![
        refused_at_once("get", valkey.get(&key)).await?,
        refused_at_once("set", valkey.set(&key, text(), ttl)).await?,
        refused_at_once("delete", valkey.delete(&key)).await?,
        refused_at_once("set_if_absent", valkey.set_if_absent(&key, text(), ttl)).await?,
        refused_at_once("take", valkey.take(&key)).await?,
        refused_at_once("increment", valkey.increment_with_expiry(&key, ttl)).await?,
        refused_at_once("acquire", valkey.acquire(&key, ttl)).await?,
        refused_at_once("extend", valkey.extend(&lease, ttl)).await?,
        refused_at_once("release", valkey.release(&lease)).await?,
        refused_at_once("publish", valkey.publish(&key, text())).await?,
        refused_at_once("hash_entries", valkey.hash_entries(&key)).await?,
    ];
    for error in &errors {
        assert!(error.is_away(), "{error}");
        assert!(error.to_string().starts_with("Valkey is away: "), "{error}");
    }
    let locks = Semaphore::from_backend(Some(&valkey));
    refused_at_once(
        "a lock",
        locks.lock(LockRequest::new("ou-cache-test", key.as_str())),
    )
    .await?;
    // Whoever keeps keys of its own with the client is not held up either.
    let own = valkey.client().clone();
    refused_at_once("a command", own.get::<Option<String>, _>(&key)).await?;
    let script = own.eval::<i64, _, _, _>("return 1", vec![key.as_str()], vec!["x"]);
    refused_at_once("a script", script).await?;

    relay.send(Relay::Open)?;
    until_back(&valkey, Duration::from_secs(5)).await?;
    valkey.set(&key, text(), ttl).await?;
    assert_eq!(valkey.get(&key).await?, Some(text()));
    valkey.delete(&key).await?;
    Ok(())
}

/// A server that starts while Valkey is away goes on, and uses it from the moment it is there:
/// what is kept in it, and the channels it was asked to listen on meanwhile (#17777).
#[tokio::test]
async fn a_server_that_starts_does_not_wait_for_a_valkey_that_is_away() -> TestResult {
    let Some((direct, through, relay)) = relay().await? else {
        return Ok(());
    };
    let other = ValkeyCacheBackend::connect(&direct).await?;
    let (tls, timeouts) = (ValkeyTls::default(), ValkeyTimeouts::default());
    let at_most = Duration::from_millis(400);
    for away in [Relay::Closed, Relay::Silent] {
        relay.send(away)?;
        let started = Instant::now();
        let valkey =
            ValkeyCacheBackend::connect_or_go_on(&through, &tls, timeouts, at_most).await?;
        let took = started.elapsed();
        assert!(took < Duration::from_secs(2), "it took {took:?}");
        assert!(valkey.is_away());
        let key = format!("ou-cache-test:{}:started-without", Uuid::new_v4());
        let error = refused_at_once("get", valkey.get(&key)).await?;
        assert!(error.is_away(), "{error}");
        let mut heard = valkey.subscribe_events(&key).await?;

        relay.send(Relay::Open)?;
        until_back(&valkey, Duration::from_secs(5)).await?;
        assert!(!valkey.is_away());
        let ttl = Duration::from_secs(60);
        valkey.set(&key, "value".to_string(), ttl).await?;
        assert_eq!(other.get(&key).await?.as_deref(), Some("value"));
        valkey.delete(&key).await?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            other.publish(&key, "after".to_string()).await?;
            match tokio::time::timeout(Duration::from_millis(200), heard.recv()).await {
                Ok(Some(PubSubEvent::Message(said))) => {
                    assert_eq!(said, "after");
                    break;
                }
                // It is told to read again what it could not hear.
                Ok(Some(PubSubEvent::ResyncRequired)) | Err(_) => {}
                Ok(None) => return Err("nobody listens any more".into()),
            }
            assert!(Instant::now() < deadline, "what is published is not heard");
        }
    }

    // One that is there is used at once, and one whose settings are wrong ends the start.
    let started = Instant::now();
    let minute = Duration::from_secs(60);
    let valkey = ValkeyCacheBackend::connect_or_go_on(&through, &tls, timeouts, minute).await?;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(!valkey.is_away());
    let nonsense = ValkeyCacheBackend::connect_or_go_on("nonsense", &tls, timeouts, minute).await;
    assert!(nonsense.is_err());
    Ok(())
}

/// The permissions of somebody who left a project while Valkey was away do not come back with
/// it: what could not be replaced or deleted there is gone when it is read again.
#[tokio::test]
async fn what_could_not_be_changed_is_out_of_date_and_deleted_when_valkey_is_back() -> TestResult {
    let Some((direct, through, relay)) = relay().await? else {
        return Ok(());
    };
    let other = ValkeyCacheBackend::connect(&direct).await?;
    let valkey = ValkeyCacheBackend::connect(&through).await?;
    let ttl = Duration::from_secs(60);
    let key = |name: &str| format!("ou-cache-test:out-of-date:{name}");
    let run = Uuid::new_v4().to_string();
    let named = |name: &str| format!("{}:{run}", key(name));
    for name in ["kept", "replaced", "deleted"] {
        other.set(&named(name), "old".to_string(), ttl).await?;
    }
    let held = valkey
        .acquire(&named("lock"), ttl)
        .await?
        .ok_or("the lock is free")?;
    // One that ran out, and that another server has taken since.
    let lost = valkey
        .acquire(&named("lost"), Duration::from_millis(50))
        .await?
        .ok_or("the lock is free")?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let taken = other
        .acquire(&named("lost"), ttl)
        .await?
        .ok_or("the lock ran out")?;

    relay.send(Relay::Closed)?;
    until_refused_at_once(&valkey).await?;
    let new = || "new".to_string();
    refused_at_once("set", valkey.set(&named("replaced"), new(), ttl)).await?;
    refused_at_once("delete", valkey.delete(&named("deleted"))).await?;
    refused_at_once("release", valkey.release(&held)).await?;
    refused_at_once("release", valkey.release(&lost)).await?;

    relay.send(Relay::Open)?;
    // The first answer after the outage is right already.
    let deadline = Instant::now() + Duration::from_secs(15);
    let replaced = loop {
        match valkey.get(&named("replaced")).await {
            Ok(found) => break found,
            Err(error) if Instant::now() > deadline => return Err(error.into()),
            Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
        }
    };
    assert_eq!(replaced, None);
    assert_eq!(valkey.get(&named("deleted")).await?, None);
    assert_eq!(valkey.get(&named("kept")).await?.as_deref(), Some("old"));
    let again = valkey.acquire(&named("lock"), ttl).await?;
    assert!(again.is_some(), "the lock is still held by nobody");
    assert_eq!(
        other.get(&named("lost")).await?.as_deref(),
        Some(taken.token.as_str())
    );
    for name in ["kept", "lock", "lost"] {
        other.delete(&named(name)).await?;
    }
    Ok(())
}

/// What another server publishes is heard again once Valkey is back, and the caches are told
/// that they may have missed something.
#[tokio::test]
async fn a_subscriber_hears_again_when_valkey_is_back() -> TestResult {
    let Some((direct, through, relay)) = relay().await? else {
        return Ok(());
    };
    let other = ValkeyCacheBackend::connect(&direct).await?;
    let valkey = ValkeyCacheBackend::connect(&through).await?;
    let channel = format!("ou-cache-test:{}:channel", Uuid::new_v4());
    let mut heard = valkey.subscribe_events(&channel).await?;
    let wait = Duration::from_secs(15);

    relay.send(Relay::Closed)?;
    until_refused_at_once(&valkey).await?;
    relay.send(Relay::Open)?;
    let event = tokio::time::timeout(wait, heard.recv()).await?;
    assert_eq!(event, Some(PubSubEvent::ResyncRequired));
    until_heard(&other, &channel, &mut heard).await
}

/// A machine that is gone closes no connection, and a server left alone notices it too.
#[tokio::test]
async fn a_valkey_that_does_not_answer_is_given_up() -> TestResult {
    let Some((_, through, relay)) = relay().await? else {
        return Ok(());
    };
    let limit = Duration::from_millis(400);
    let valkey = connected_with(&through, limit).await?;
    let key = format!("ou-cache-test:{}:silent", Uuid::new_v4());
    assert_eq!(valkey.get(&key).await?, None);

    relay.send(Relay::Silent)?;
    let started = Instant::now();
    let error = valkey.get(&key).await.err().ok_or("nobody answered")?;
    assert!(error.is_away(), "{error}");
    assert!(started.elapsed() < Duration::from_secs(3));
    until_refused_at_once(&valkey).await?;
    refused_at_once("get", valkey.get(&key)).await?;

    relay.send(Relay::Open)?;
    until_back(&valkey, limit).await?;
    assert_eq!(valkey.get(&key).await?, None);
    Ok(())
}

/// A server at work once never noticed that Valkey hung: it wrote all the time, and only a
/// connection nothing was written on was given up. Each command took its whole limit for as
/// long as Valkey hung, and nobody was paged.
#[tokio::test]
async fn a_server_at_work_goes_on_while_valkey_hangs() -> TestResult {
    let Some((direct, through, relay)) = relay().await? else {
        return Ok(());
    };
    let limit = Duration::from_millis(400);
    let other = ValkeyCacheBackend::connect(&direct).await?;
    let valkey = connected_with(&through, limit).await?;
    let key = format!("ou-cache-test:{}:hung", Uuid::new_v4());
    let ttl = Duration::from_secs(60);
    let work = at_work(&valkey);
    other.set(&key, "old".to_string(), ttl).await?;
    assert_eq!(valkey.get(&key).await?.as_deref(), Some("old"));

    relay.send(Relay::Silent)?;
    let started = Instant::now();
    // Valkey has it, and carries it out when it goes on.
    let error = valkey.set(&key, "late".to_string(), ttl).await.err();
    assert!(error.is_some_and(|error| error.is_away()));
    until_refused_at_once(&valkey).await?;
    let noticed = started.elapsed();
    assert!(noticed < limit + Duration::from_secs(2), "{noticed:?}");
    // It takes new connections, and is not back for that.
    while started.elapsed() < Duration::from_secs(5) {
        assert!(valkey.client().perf_config().default_command_timeout < limit);
        let error = refused_at_once("get", valkey.get(&key)).await?;
        assert!(error.is_away(), "{error}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    relay.send(Relay::Open)?;
    until_back(&valkey, limit).await?;
    // What could not be changed is gone, also when Valkey changed it after all, and late.
    assert_eq!(valkey.get(&key).await?, None);
    tokio::time::sleep(LATENESS).await;
    assert_eq!(other.get(&key).await?, None);
    work.abort();
    Ok(())
}

/// The Valkey that takes the place of one that hangs is found, and listened to, though the
/// connections to the old one are up, and one is so full that no more can be written on it.
/// Only Linux gives up a connection like that by itself: elsewhere the test only compiles.
#[tokio::test]
async fn another_valkey_is_found_while_the_old_one_hangs() -> TestResult {
    if !cfg!(target_os = "linux") {
        println!("skipped: only Linux gives up a connection on which nothing more can be written");
        return Ok(());
    }
    let Some((direct, through, relay)) = relay().await? else {
        return Ok(());
    };
    let limit = Duration::from_millis(400);
    let other = ValkeyCacheBackend::connect(&direct).await?;
    let valkey = connected_with(&through, limit).await?;
    let key = |name: &str| format!("ou-cache-test:{}:replaced:{name}", std::process::id());
    let channel = key("channel");
    let mut heard = valkey.subscribe_events(&channel).await?;
    let wait = Duration::from_secs(15);

    relay.send(Relay::Replaced)?;
    let large = "x".repeat(8_000_000);
    let names = ["a", "b", "c", "d"].map(key);
    let written = names
        .iter()
        .map(|name| valkey.set(name, large.clone(), Duration::from_secs(60)));
    for answer in tokio::time::timeout(wait, futures::future::join_all(written)).await? {
        assert!(answer.is_err_and(|error| error.is_away()));
    }
    until_refused_at_once(&valkey).await?;
    until_back(&valkey, limit).await?;
    for name in &names {
        assert_eq!(valkey.get(name).await?, None);
    }
    let event = tokio::time::timeout(wait, heard.recv()).await?;
    assert_eq!(event, Some(PubSubEvent::ResyncRequired));
    until_heard(&other, &channel, &mut heard).await
}

/// One that takes its time, but answers each command within its limit, is there.
#[tokio::test]
async fn a_slow_valkey_is_not_given_up() -> TestResult {
    let Some((_, through, relay)) = relay().await? else {
        return Ok(());
    };
    let limit = Duration::from_secs(4);
    let valkey = connected_with(&through, limit).await?;
    let work = at_work(&valkey);
    relay.send(Relay::Slow)?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        assert_eq!(valkey.get("ou-cache-test:slow").await?, None);
        assert_eq!(valkey.client().perf_config().default_command_timeout, limit);
    }
    work.abort();
    Ok(())
}
