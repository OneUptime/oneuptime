//! A Valkey that goes away and comes back, seen through a relay of the test's own, so that no
//! other test's connection is touched.

use fred::prelude::{ClientLike, KeysInterface, LuaInterface};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, DistributedLock, PubSubBackend, PubSubEvent,
    ValkeyCacheBackend, ValkeyTimeouts, ValkeyTls,
};
use std::future::Future;
use std::time::{Duration, Instant};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the relay does with what it is sent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Relay {
    /// Passes it on, both ways.
    Open,
    /// Closes the connection: Valkey is stopped.
    Closed,
    /// Leaves it: the machine is gone, or a firewall drops its packets.
    Silent,
}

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
        .and_then(|(scheme, rest)| {
            let rest = rest.split('/').next().unwrap_or(rest);
            let (user, address) = rest.rsplit_once('@').unwrap_or(("", rest));
            let user = if user.is_empty() {
                String::new()
            } else {
                format!("{user}@")
            };
            Some((format!("{scheme}://{user}"), address.to_string()))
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
    if *state.borrow() == Relay::Closed {
        return;
    }
    let Ok(mut far) = TcpStream::connect(address).await else {
        return;
    };
    loop {
        let now = *state.borrow_and_update();
        if now == Relay::Closed {
            return;
        }
        tokio::select! {
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            _ = copy_bidirectional(&mut near, &mut far), if now == Relay::Open => return,
        }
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

/// Waits until a command is refused at once on `valkey`, whose Valkey has gone away.
async fn until_refused_at_once(valkey: &ValkeyCacheBackend) -> TestResult {
    let own_limit = Duration::from_millis(100);
    until("the connection's loss being noticed", || {
        !valkey.client().is_connected()
            && valkey.client().perf_config().default_command_timeout < own_limit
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
    until("the connection coming back", || {
        valkey.client().perf_config().default_command_timeout == Duration::from_secs(5)
    })
    .await?;
    valkey.set(&key, text(), ttl).await?;
    assert_eq!(valkey.get(&key).await?, Some(text()));
    valkey.delete(&key).await?;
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
    other.publish(&channel, "after".to_string()).await?;
    let event = tokio::time::timeout(wait, heard.recv()).await?;
    assert_eq!(event, Some(PubSubEvent::Message("after".to_string())));
    Ok(())
}

/// A machine that is gone closes no connection.
#[tokio::test]
async fn a_valkey_that_does_not_answer_is_given_up() -> TestResult {
    let Some((_, through, relay)) = relay().await? else {
        return Ok(());
    };
    let timeouts = ValkeyTimeouts {
        command: Some(Duration::from_millis(400)),
        ..ValkeyTimeouts::default()
    };
    let valkey =
        ValkeyCacheBackend::connect_with(&through, &ValkeyTls::default(), timeouts).await?;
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
    until("the connection coming back", || {
        valkey.client().perf_config().default_command_timeout == Duration::from_millis(400)
    })
    .await?;
    assert_eq!(valkey.get(&key).await?, None);
    Ok(())
}
