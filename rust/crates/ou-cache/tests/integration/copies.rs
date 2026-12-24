//! What a server without Valkey counted outlives its process through a copy kept outside (#17579):
//! the next process holds each key as this one left it, for as long as it had left.

use std::collections::HashMap;
use std::time::Duration;

use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheStructures, CopiedKey, CopiedValue, LocalCacheBackend,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HOUR: Duration = Duration::from_secs(3600);

/// A server's own cache, of whose keys that start with `counts:` a copy is kept.
fn server() -> LocalCacheBackend {
    LocalCacheBackend::new(100).with_a_copy_of(["counts:"])
}

/// All of it that changed.
fn changed(cache: &LocalCacheBackend) -> Vec<CopiedKey> {
    cache.changed(|_| true)
}

fn keys(copies: &[CopiedKey]) -> Vec<&str> {
    let mut keys: Vec<&str> = copies.iter().map(|copy| copy.key.as_str()).collect();
    keys.sort_unstable();
    keys
}

#[tokio::test]
async fn the_next_process_holds_what_this_one_left() -> TestResult {
    let first = server();
    first.set("counts:text", "a page".to_string(), HOUR).await?;
    first.increment_with_expiry("counts:number", HOUR).await?;
    first
        .hash_increment_with_expiry("counts:hash", "sms|failed", 2, HOUR)
        .await?;
    first
        .list_push_front_kept("counts:list", "started", 10, HOUR)
        .await?;
    first
        .list_push_front_kept("counts:list", "stopped", 10, HOUR)
        .await?;
    first
        .set_add_with_expiry("counts:set", "worker-1", HOUR)
        .await?;
    first.set("session:1", "a secret".to_string(), HOUR).await?;

    let copies = changed(&first);
    assert_eq!(
        keys(&copies),
        [
            "counts:hash",
            "counts:list",
            "counts:number",
            "counts:set",
            "counts:text"
        ]
    );
    assert!(changed(&first).is_empty(), "each change is told once");

    let next = server();
    assert_eq!(next.take_back(copies), 5);
    assert_eq!(next.get("counts:text").await?.as_deref(), Some("a page"));
    assert_eq!(next.increment_with_expiry("counts:number", HOUR).await?, 2);
    let hash = HashMap::from([("sms|failed".to_string(), "2".to_string())]);
    assert_eq!(next.hash_entries("counts:hash").await?, hash);
    assert_eq!(
        next.list_range("counts:list", 0, -1).await?,
        ["stopped", "started"]
    );
    assert_eq!(next.set_members("counts:set").await?, ["worker-1"]);
    assert_eq!(next.get("session:1").await?, None);
    Ok(())
}

/// A key that is gone is gone from the copy too, and one that has no time left is not taken back.
#[tokio::test]
async fn a_key_that_is_gone_does_not_come_back() -> TestResult {
    let first = server();
    first.set("counts:gone", "1".to_string(), HOUR).await?;
    changed(&first);
    first.delete("counts:gone").await?;
    let gone = CopiedKey {
        key: "counts:gone".to_string(),
        value: None,
    };
    assert_eq!(changed(&first), std::slice::from_ref(&gone));

    let expired = CopiedKey {
        key: "counts:expired".to_string(),
        value: Some(CopiedValue {
            text: r#"{"text":"1"}"#.to_string(),
            left: Duration::ZERO,
        }),
    };
    let next = server();
    assert_eq!(next.take_back(vec![gone, expired]), 0);
    assert_eq!(next.get("counts:expired").await?, None);
    Ok(())
}

/// A value nobody can read any more is left out, and what this process counted already stays.
#[tokio::test]
async fn what_cannot_be_read_and_what_is_older_is_left_out() -> TestResult {
    let copy = |key: &str, text: &str| CopiedKey {
        key: key.to_string(),
        value: Some(CopiedValue {
            text: text.to_string(),
            left: HOUR,
        }),
    };
    let next = server();
    next.set("counts:known", "new".to_string(), HOUR).await?;
    let taken = next.take_back(vec![
        copy("counts:unreadable", r#"{"somethingNew":[1]}"#),
        copy("counts:known", r#"{"text":"old"}"#),
        copy("counts:kept", r#"{"text":"kept"}"#),
    ]);
    assert_eq!(taken, 1);
    assert_eq!(next.get("counts:unreadable").await?, None);
    assert_eq!(next.get("counts:known").await?.as_deref(), Some("new"));
    assert_eq!(next.get("counts:kept").await?.as_deref(), Some("kept"));
    Ok(())
}

/// What could not be written is told again, as it is then.
#[tokio::test]
async fn a_copy_that_failed_is_made_the_next_time() -> TestResult {
    let server = server();
    server.set("counts:1", "1".to_string(), HOUR).await?;
    let not_written = changed(&server);
    server.not_copied(not_written);
    server.set("counts:1", "2".to_string(), HOUR).await?;
    let told: Vec<Option<String>> = changed(&server)
        .into_iter()
        .map(|copy| copy.value.map(|value| value.text))
        .collect();
    assert_eq!(told, [Some(r#"{"text":"2"}"#.to_string())]);

    let without_a_copy = LocalCacheBackend::new(10);
    without_a_copy
        .set("counts:1", "1".to_string(), HOUR)
        .await?;
    assert!(changed(&without_a_copy).is_empty());
    Ok(())
}

/// What nobody asked for yet is told whoever asks for it.
#[tokio::test]
async fn a_change_waits_until_it_is_asked_for() -> TestResult {
    let server = server();
    for key in ["counts:hour", "counts:day"] {
        server.set(key, "1".to_string(), HOUR).await?;
    }
    let hour = server.changed(|key| key == "counts:hour");
    assert_eq!(keys(&hour), ["counts:hour"]);
    assert_eq!(keys(&changed(&server)), ["counts:day"]);
    assert!(changed(&server).is_empty());
    Ok(())
}
