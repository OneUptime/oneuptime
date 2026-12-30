//! What a server without Valkey counted outlives its process through a copy kept outside (#17579):
//! the next process holds each key as this one left it, for as long as it had left.

use std::collections::HashMap;
use std::time::Duration;

use fred::prelude::KeysInterface;
use ou_cache::testing::each_server_cache;
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheScript, CacheStructures, CopiedKey, CopiedValue,
    DistributedLock, LocalCacheBackend, LockLease, ScriptAnswer, WholeValue, FOR_GOOD,
};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HOUR: Duration = Duration::from_secs(3600);

/// A server's own cache, of whose keys that start with `counts:` a copy is kept.
fn server() -> LocalCacheBackend {
    LocalCacheBackend::new(100).with_a_copy_of(["counts:"])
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

    let copies = first.changed();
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
    assert!(first.changed().is_empty(), "each change is told once");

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
    first.changed();
    first.delete("counts:gone").await?;
    let gone = CopiedKey {
        key: "counts:gone".to_string(),
        value: None,
    };
    assert_eq!(first.changed(), std::slice::from_ref(&gone));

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
    let not_written = server.changed();
    server.not_copied(not_written);
    server.set("counts:1", "2".to_string(), HOUR).await?;
    let told: Vec<Option<String>> = server
        .changed()
        .into_iter()
        .map(|copy| copy.value.map(|value| value.text))
        .collect();
    assert_eq!(told, [Some(r#"{"text":"2"}"#.to_string())]);

    let without_a_copy = LocalCacheBackend::new(10);
    without_a_copy
        .set("counts:1", "1".to_string(), HOUR)
        .await?;
    assert!(without_a_copy.changed().is_empty());
    Ok(())
}

/// What was taken in once is remembered by a lock that nobody gives back. The next process takes
/// it in no second time.
#[tokio::test]
async fn a_lock_that_is_a_memory_outlives_the_process() -> TestResult {
    let first = server();
    let seen = first.acquire("counts:seen", HOUR).await?;
    let seen = seen.ok_or("nobody has seen it")?;
    assert!(first.acquire("counts:seen", HOUR).await?.is_none());
    assert!(first.acquire("a-job", HOUR).await?.is_some());
    let copies = first.changed();
    assert_eq!(keys(&copies), ["counts:seen"]);

    let next = server();
    next.take_back(copies);
    assert!(next.acquire("counts:seen", HOUR).await?.is_none());
    assert!(next.acquire("a-job", HOUR).await?.is_some(), "it ended");

    // It is a lock all the same: extended and given back by who holds it.
    assert!(next.extend(&seen, HOUR).await?);
    let somebody_else = LockLease {
        token: "another".to_string(),
        ..seen.clone()
    };
    assert!(!next.extend(&somebody_else, HOUR).await?);
    assert!(!next.release(&somebody_else).await?);
    assert!(next.release(&seen).await?);
    assert!(!next.extend(&seen, HOUR).await?);
    assert!(next.acquire("counts:seen", HOUR).await?.is_some());
    Ok(())
}

/// As the server stops, what no copy is kept of is written down too, but for what is over soon:
/// first what lasts longest, in case there is no time for all of it.
#[tokio::test]
async fn the_rest_is_written_down_at_the_end() -> TestResult {
    let first = server();
    for (key, ttl) in [
        ("counts:1", HOUR),
        ("session:1", HOUR),
        ("session:2", HOUR * 24),
        ("a-code", HOUR / 120),
    ] {
        first.set(key, key.to_string(), ttl).await?;
    }
    let rest = first.without_a_copy(HOUR / 60);
    assert_eq!(rest, ["session:2", "session:1"]);

    let next = server();
    assert_eq!(next.take_back(first.written(rest)), 2);
    assert_eq!(next.get("session:1").await?.as_deref(), Some("session:1"));
    let left = next.written(vec!["session:1".to_string(), "session:3".to_string()]);
    let left: Vec<Option<Duration>> = left
        .into_iter()
        .map(|key| key.value.map(|value| value.left))
        .collect();
    assert!(
        matches!(left[..], [Some(left), None] if left <= HOUR && left > HOUR - HOUR / 60),
        "{left:?}"
    );
    Ok(())
}

/// Adds `ARGV[2]` to the sorted set `KEYS[1]` with the score `ARGV[1]`.
static SCORE: CacheScript = CacheScript::new(
    "return redis.call('ZADD', KEYS[1], ARGV[1], ARGV[2])",
    |own, input| {
        own.zadd(input.key(1), input.score(1), input.arg(2))?;
        Ok(ScriptAnswer::Integer(1))
    },
);

/// How many members of the sorted set `KEYS[1]` score `ARGV[1]` or more.
static SCORED: CacheScript = CacheScript::new(
    "return redis.call('ZCOUNT', KEYS[1], ARGV[1], '+inf')",
    |own, input| {
        let count = own.zcount_from(input.key(1), input.score(1))?;
        Ok(ScriptAnswer::Integer(i64::try_from(count).unwrap_or(0)))
    },
);

/// A server that is given a Valkey goes on there with what it held itself: each kind of value,
/// for as long as it had left. What Valkey has already is older.
#[tokio::test]
async fn a_valkey_takes_over_what_a_server_held_itself() -> TestResult {
    let cache = each_server_cache().await?.pop().ok_or("no cache")?;
    let Some(valkey) = cache.as_valkey() else {
        return Ok(());
    };
    let server = server();
    let start = format!("counts:{}", Uuid::new_v4());
    let key = |name: &str| format!("{start}:{name}");
    server.set(&key("text"), "é\n\"".to_string(), HOUR).await?;
    server.set(&key("known"), "since".to_string(), HOUR).await?;
    server.increment_with_expiry(&key("number"), HOUR).await?;
    for field in 0..2_500 {
        server
            .hash_increment_with_expiry(&key("hash"), &field.to_string(), field, HOUR)
            .await?;
    }
    server.set_add_with_expiry(&key("set"), "a", HOUR).await?;
    for item in ["one", "two", "three"] {
        server
            .list_push_front_kept(&key("list"), item, 10, HOUR)
            .await?;
    }
    let entries = ["first".to_string(), "second".to_string()];
    server
        .stream_add_capped_with_expiry(&key("stream"), "say", &entries, 10, HOUR)
        .await?;
    for (score, member) in [("1.5", "low"), ("1798131234567", "high")] {
        let args = vec![score.to_string(), member.to_string()];
        server.run_script(&SCORE, vec![key("scores")], args).await?;
    }
    valkey
        .set_add_with_expiry(&key("known"), "before", HOUR)
        .await?;

    assert_eq!(valkey.take_over(server.changed()).await?, 8);
    // A copy made there says the same as one made of the server's own cache.
    for name in ["text", "number", "hash", "set", "list", "stream", "scores"] {
        let own = server.written(vec![key(name)]).pop();
        let own = own.and_then(|copy| copy.value).ok_or(name)?;
        let copies = valkey.copied(vec![key("gone"), key(name)]).await?;
        let [copy] = <[CopiedKey; 1]>::try_from(copies).map_err(|_| name)?;
        assert_eq!(copy.key, key(name));
        let value = copy.value.ok_or(name)?;
        assert_eq!(value.text, own.text, "{name}");
        // Nothing ends the scores.
        let most = if name == "scores" { FOR_GOOD } else { HOUR };
        assert!(value.left <= most, "{name}: {:?}", value.left);
    }
    let text = valkey.get(&key("text")).await?;
    assert_eq!(text.as_deref(), Some("é\n\""));
    assert_eq!(valkey.get(&key("known")).await?.as_deref(), Some("since"));
    let number = valkey.increment_with_expiry(&key("number"), HOUR).await?;
    assert_eq!(number, 2);
    assert_eq!(
        valkey.hash_entries(&key("hash")).await?,
        server.hash_entries(&key("hash")).await?
    );
    assert!(cache.set_contains(&key("set"), "a").await?);
    assert_eq!(
        valkey.list_range(&key("list"), 0, -1).await?,
        ["three", "two", "one"]
    );
    assert_eq!(
        cache.xrevrange(&key("stream"), "+", "-", 10).await?,
        server.xrevrange(&key("stream"), "+", "-", 10).await?
    );
    for (from, count) in [("1.6", 1), ("1.5", 2)] {
        let scored = cache.run_script(&SCORED, vec![key("scores")], vec![from.to_string()]);
        assert_eq!(scored.await?.convert::<i64>()?, count, "{from}");
    }
    let left: i64 = valkey.client().pttl(key("hash")).await?;
    let hour = i64::try_from(HOUR.as_millis())?;
    assert!(left > hour - 60_000 && left <= hour, "{left}");

    // One that does not expire is read as such.
    let for_ever = key("for ever");
    let _: () = valkey
        .client()
        .set(&for_ever, "a mark", None, None, false)
        .await?;
    let mark = WholeValue::Text("a mark".to_string());
    assert_eq!(valkey.read_whole(&for_ever).await?, Some((mark, None)));
    assert_eq!(valkey.read_whole(&key("never set")).await?, None);

    for name in cache.keys_starting_with(&start).await? {
        cache.delete(&name).await?;
    }
    Ok(())
}

/// Sorted sets written through `CacheStructures` round-trip in both directions between
/// `LocalCacheBackend` and `ValkeyCacheBackend`, and an idle `sorted_take` creates no copy
/// (#21369).
#[tokio::test]
async fn sorted_sets_hand_over_both_ways_between_local_and_valkey() -> TestResult {
    let cache = each_server_cache().await?.pop().ok_or("no cache")?;
    let Some(valkey) = cache.as_valkey() else {
        return Ok(());
    };
    let key = format!("counts:sorted-handoff:{}", Uuid::new_v4());

    // Idle sorted_take on an empty local cache produces no change to copy.
    let local = server();
    assert!(local.sorted_take(&key, 1_000, 10).await?.is_empty());
    assert!(local.changed().is_empty());

    // Local -> Valkey handoff keeps members and scores intact as a sorted set.
    local
        .sorted_add_kept(
            &key,
            &[(100, "first".to_string()), (200, "second".to_string())],
            0,
            10,
            HOUR,
        )
        .await?;
    assert_eq!(valkey.take_over(local.changed()).await?, 1);
    assert_eq!(valkey.sorted_take(&key, 150, 10).await?, ["first"]);

    // Valkey -> Local handoff keeps the remaining sorted-set member readable.
    valkey
        .sorted_add_kept(&key, &[(300, "third".to_string())], 0, 10, HOUR)
        .await?;
    let from_valkey = valkey.copied(vec![key.clone()]).await?;
    let next_local = server();
    assert_eq!(next_local.take_back(from_valkey), 1);
    assert_eq!(
        next_local.sorted_take(&key, 500, 10).await?,
        ["second", "third"]
    );
    assert!(next_local.sorted_take(&key, 500, 10).await?.is_empty());

    valkey.delete(&key).await?;
    Ok(())
}
