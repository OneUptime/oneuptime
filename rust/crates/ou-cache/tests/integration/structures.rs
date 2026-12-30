//! Hashes, sets, sorted sets, lists, streams and scripts: a server without Valkey keeps them as
//! Valkey does. Each test runs on both.

use ou_cache::testing::each_server_cache;
use ou_cache::{CacheBackend, CacheScript, CacheStructures, ScriptAnswer, ServerCache};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MINUTE: Duration = Duration::from_secs(60);

fn a_key() -> String {
    format!("ou-cache-test:{}", Uuid::new_v4())
}

fn texts<const N: usize>(texts: [&str; N]) -> Vec<String> {
    texts.map(str::to_string).to_vec()
}

#[tokio::test]
async fn a_hash_is_set_counted_on_and_expires_whole() -> TestResult {
    for cache in each_server_cache().await? {
        let key = a_key();
        assert!(cache.hash_entries(&key).await?.is_empty());
        assert_eq!(cache.hash_get(&key, "a").await?, None);
        assert_eq!(cache.hash_delete(&key, &texts(["a"])).await?, 0);

        let fields = cache.hash_set_with_expiry_and_len(&key, "a", "1", MINUTE);
        assert_eq!(fields.await?, 1);
        for (field, by, count) in [("a", 4, 5), ("b", -2, -2), ("b", 3, 1)] {
            let counted = cache.hash_increment_with_expiry(&key, field, by, MINUTE);
            assert_eq!(counted.await?, count, "{field}");
        }
        cache.hash_set_with_expiry(&key, "c", "é\n", MINUTE).await?;
        let counted = cache.hash_increment_with_expiry(&key, "c", 1, MINUTE);
        assert!(counted.await.is_err(), "a word is not counted on");
        cache.hash_set_with_expiry(&key, "e", "", MINUTE).await?;
        let mut entries: Vec<_> = cache.hash_entries(&key).await?.into_iter().collect();
        entries.sort();
        let of = |field: &str, value: &str| (field.to_string(), value.to_string());
        assert_eq!(
            entries,
            [of("a", "5"), of("b", "1"), of("c", "é\n"), of("e", "")]
        );
        assert_eq!(cache.hash_get(&key, "c").await?.as_deref(), Some("é\n"));

        // Its last field takes the hash with it, so something else can be kept there.
        assert_eq!(cache.hash_delete(&key, &texts(["a", "b", "d"])).await?, 2);
        assert_eq!(cache.hash_delete(&key, &[]).await?, 0);
        assert_eq!(cache.hash_delete(&key, &texts(["c", "e"])).await?, 2);
        assert_eq!(cache.get(&key).await?, None);

        // Less than a second is kept a second.
        let short = Duration::from_millis(5);
        cache.hash_set_with_expiry(&key, "a", "1", MINUTE).await?;
        cache.hash_set_with_expiry(&key, "b", "1", short).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(cache.hash_entries(&key).await?.len(), 2);
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(cache.hash_entries(&key).await?.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn a_set_holds_each_member_once() -> TestResult {
    for cache in each_server_cache().await? {
        let key = a_key();
        assert!(cache.set_members(&key).await?.is_empty());
        for member in ["a", "b", "a"] {
            cache.set_add_with_expiry(&key, member, MINUTE).await?;
        }
        let more = texts(["c", "b", "c"]);
        cache.set_add_all_with_expiry(&key, &more, MINUTE).await?;
        cache.set_add_all_with_expiry(&key, &[], MINUTE).await?;
        let mut members = cache.set_members(&key).await?;
        members.sort();
        assert_eq!(members, ["a", "b", "c"]);
        cache.set_remove(&key, &texts(["a", "c", "d"])).await?;
        cache.set_remove(&key, &[]).await?;
        assert_eq!(cache.set_members(&key).await?, ["b"]);
        assert!(cache.set_contains(&key, "b").await?);
        assert!(!cache.set_contains(&key, "a").await?);
        assert!(!cache.set_contains(&a_key(), "b").await?);
        cache.delete(&key).await?;
        assert!(cache.set_members(&key).await?.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn a_list_keeps_its_first_items() -> TestResult {
    for cache in each_server_cache().await? {
        let key = a_key();
        assert!(cache.list_range(&key, 0, -1).await?.is_empty());
        for item in ["1", "2", "3", "4"] {
            cache.list_push_front_kept(&key, item, 3, MINUTE).await?;
        }
        for (start, stop, items) in [
            (0, -1, &["4", "3", "2"][..]),
            (0, 0, &["4"]),
            (1, 9, &["3", "2"]),
            (-2, -1, &["3", "2"]),
            (2, 1, &[]),
            (5, 9, &[]),
        ] {
            let range = cache.list_range(&key, start, stop).await?;
            assert_eq!(range, items, "{start} to {stop}");
        }
        cache.delete(&key).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_stream_is_read_from_its_newest_entry_back() -> TestResult {
    for cache in each_server_cache().await? {
        let key = a_key();
        assert!(cache.xrevrange(&key, "+", "-", 10).await?.is_empty());
        let lines = texts(["one", "two", "three"]);
        let added = cache.stream_add_capped_with_expiry(&key, "line", &lines, 1000, MINUTE);
        assert_eq!(added.await?, 3);
        let added = cache.stream_add_capped_with_expiry(&key, "line", &[], 1000, MINUTE);
        assert_eq!(added.await?, 0);

        let entries = cache.xrevrange(&key, "+", "-", 10).await?;
        let read = |entries: &[ou_cache::StreamEntry]| {
            let line = |(_, fields): &ou_cache::StreamEntry| fields.first().cloned();
            let lines = entries.iter().filter_map(line);
            lines
                .map(|(field, line)| format!("{field}={line}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(read(&entries), ["line=three", "line=two", "line=one"]);
        // The next page starts behind the last entry of this one.
        let page = cache.xrevrange(&key, "+", "-", 2).await?;
        assert_eq!(page, entries[..2]);
        let behind = format!("({}", page[1].0);
        assert_eq!(cache.xrevrange(&key, &behind, "-", 2).await?, entries[2..]);
        let from_the_second = cache.xrevrange(&key, "+", &entries[1].0, 9).await?;
        assert_eq!(from_the_second, entries[..2]);
        cache.delete(&key).await?;
    }
    Ok(())
}

#[tokio::test]
async fn what_came_first_stays_while_it_goes_on() -> TestResult {
    for cache in each_server_cache().await? {
        let key = a_key();
        cache
            .keep_first_with_expiry(&key, "since 1", MINUTE)
            .await?;
        cache
            .keep_first_with_expiry(&key, "since 2", MINUTE)
            .await?;
        assert_eq!(cache.get(&key).await?.as_deref(), Some("since 1"));
        let missing = a_key();
        let kept = cache.get_many(&[missing, key.clone()]).await?;
        assert_eq!(kept, [None, Some("since 1".to_string())]);
        assert!(cache.get_many(&[]).await?.is_empty());
        cache.delete(&key).await?;
    }
    Ok(())
}

/// Nothing of any kind stays for longer than it was to be kept.
#[tokio::test]
async fn what_nobody_adds_to_any_more_expires() -> TestResult {
    let second = Duration::from_secs(1);
    for cache in each_server_cache().await? {
        let [hash, set, list, stream, first] = std::array::from_fn(|_| a_key());
        cache
            .hash_increment_with_expiry(&hash, "a", 1, second)
            .await?;
        cache.set_add_with_expiry(&set, "a", second).await?;
        cache.list_push_front_kept(&list, "a", 3, second).await?;
        cache
            .stream_add_capped_with_expiry(&stream, "line", &texts(["a"]), 3, second)
            .await?;
        cache.keep_first_with_expiry(&first, "a", second).await?;
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        assert!(cache.hash_entries(&hash).await?.is_empty());
        assert!(cache.set_members(&set).await?.is_empty());
        assert!(cache.list_range(&list, 0, -1).await?.is_empty());
        assert!(cache.xrevrange(&stream, "+", "-", 9).await?.is_empty());
        assert_eq!(cache.get(&first).await?, None);
    }
    Ok(())
}

/// A command for one kind of value on another is refused, and changes nothing.
#[tokio::test]
async fn a_key_holds_one_kind_of_value() -> TestResult {
    for cache in each_server_cache().await? {
        let [text, hash] = [a_key(), a_key()];
        cache.set(&text, "word".to_string(), MINUTE).await?;
        cache.hash_set_with_expiry(&hash, "a", "1", MINUTE).await?;
        assert!(cache.hash_entries(&text).await.is_err());
        assert!(cache.list_range(&text, 0, -1).await.is_err());
        assert!(cache.set_add_with_expiry(&text, "a", MINUTE).await.is_err());
        assert!(cache.get(&hash).await.is_err());
        assert!(cache.take(&hash).await.is_err());
        assert!(cache.increment_with_expiry(&hash, MINUTE).await.is_err());
        assert_eq!(cache.get(&text).await?.as_deref(), Some("word"));
        assert_eq!(cache.hash_get(&hash, "a").await?.as_deref(), Some("1"));

        // A text takes the place of whatever was there.
        cache.set(&hash, "word".to_string(), MINUTE).await?;
        assert_eq!(cache.get(&hash).await?.as_deref(), Some("word"));
        for key in [text, hash] {
            cache.delete(&key).await?;
        }
    }
    Ok(())
}

/// `INCRBY KEYS[1] ARGV[1]`.
static COUNT_ON: CacheScript = CacheScript::new(
    "return redis.call('INCRBY', KEYS[1], ARGV[1])",
    |own, input| {
        let count = own.incrby(input.key(1), input.number(1))?;
        Ok(ScriptAnswer::Integer(count))
    },
);

/// A script counts on from what a counter is at, for as long as it was kept already, and not
/// from a word.
#[tokio::test]
async fn a_script_counts_on_a_counter() -> TestResult {
    for cache in each_server_cache().await? {
        let key = a_key();
        let count_on = |by: i64| {
            let by = vec![by.to_string()];
            cache.run_script(&COUNT_ON, vec![key.clone()], by)
        };
        assert_eq!(count_on(2).await?.as_i64(), Some(2));
        assert_eq!(count_on(3).await?.as_i64(), Some(5));
        assert_eq!(cache.get(&key).await?.as_deref(), Some("5"));

        let second = Duration::from_secs(1);
        cache.set(&key, "4".to_string(), second).await?;
        assert_eq!(count_on(-7).await?.as_i64(), Some(-3));
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert_eq!(cache.get(&key).await?, None);

        cache.set(&key, "a word".to_string(), MINUTE).await?;
        assert!(count_on(1).await.is_err());
        assert_eq!(cache.get(&key).await?.as_deref(), Some("a word"));
        cache.delete(&key).await?;
    }
    Ok(())
}

/// Counts `KEYS[1]` on by `ARGV[1]`, notes in the sorted set `KEYS[2]` at `ARGV[2]` that it did,
/// and forgets what was noted before `ARGV[3]`: the count, and how many notes there are from
/// `ARGV[2]` on.
static COUNT_AND_NOTE: CacheScript = CacheScript::new(
    "local count = tonumber(redis.call('GET', KEYS[1]) or '0') + tonumber(ARGV[1])
redis.call('SET', KEYS[1], count, 'EX', 60)
redis.call('ZADD', KEYS[2], ARGV[2], 'note ' .. count)
redis.call('EXPIRE', KEYS[2], 60)
redis.call('ZREMRANGEBYSCORE', KEYS[2], '-inf', '(' .. ARGV[3])
return {count, redis.call('ZCOUNT', KEYS[2], ARGV[2], '+inf')}",
    |own, input| {
        let held = own.get(input.key(1))?;
        let count = held.and_then(|held| held.parse().ok()).unwrap_or(0) + input.number(1);
        own.set(input.key(1), count.to_string(), MINUTE);
        own.zadd(input.key(2), input.score(2), &format!("note {count}"))?;
        own.expire(input.key(2), MINUTE);
        own.zrem_below(input.key(2), input.score(3))?;
        let notes = own.zcount_from(input.key(2), input.score(2))?;
        let notes = i64::try_from(notes).unwrap_or(i64::MAX);
        Ok(ScriptAnswer::Array(vec![count.into(), notes.into()]))
    },
);

async fn count_and_note(
    cache: &Arc<dyn ServerCache>,
    keys: &[String; 2],
    args: [i64; 3],
) -> Result<(i64, i64), ou_cache::CacheError> {
    let args = args.map(|arg| arg.to_string()).to_vec();
    let answer = cache.run_script(&COUNT_AND_NOTE, keys.to_vec(), args);
    Ok(answer.await?.convert()?)
}

/// The same script gives the same answers in Lua and in Rust, and nothing else comes between
/// what it reads and what it writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_script_is_one_step() -> TestResult {
    for cache in each_server_cache().await? {
        let keys = [a_key(), a_key()];
        assert_eq!(count_and_note(&cache, &keys, [2, 10, 0]).await?, (2, 1));
        assert_eq!(count_and_note(&cache, &keys, [3, 20, 0]).await?, (5, 1));
        assert_eq!(count_and_note(&cache, &keys, [1, 10, 0]).await?, (6, 3));
        assert_eq!(count_and_note(&cache, &keys, [1, 20, 20]).await?, (7, 2));

        let mut counting = tokio::task::JoinSet::new();
        for _ in 0..200 {
            let (cache, keys) = (Arc::clone(&cache), keys.clone());
            counting.spawn(async move { count_and_note(&cache, &keys, [1, 30, 0]).await });
        }
        while let Some(counted) = counting.join_next().await {
            counted??;
        }
        assert_eq!(cache.get(&keys[0]).await?.as_deref(), Some("207"));

        // One that fails half way keeps what it did before, as Valkey does.
        cache.set(&keys[1], "no set".to_string(), MINUTE).await?;
        assert!(count_and_note(&cache, &keys, [1, 1, 0]).await.is_err());
        assert_eq!(cache.get(&keys[0]).await?.as_deref(), Some("208"));
        for key in &keys {
            cache.delete(key).await?;
        }
    }
    Ok(())
}

/// Sorted sets add scored members, trim old and excess ones, and hand out due members in order on
/// both local and Valkey caches (#21369).
#[tokio::test]
async fn a_sorted_set_keeps_the_newest_and_hands_out_what_is_due() -> TestResult {
    for cache in each_server_cache().await? {
        let key = a_key();
        // Reading or adding nothing to a missing key creates nothing.
        assert!(cache.sorted_take(&key, 100, 10).await?.is_empty());
        cache.sorted_add_kept(&key, &[], 0, 10, MINUTE).await?;
        assert_eq!(cache.get(&key).await?, None);

        // Trim scores strictly below `from` and keep the `keep` highest (ties by member order).
        let members = vec![
            (5, "too-old".to_string()),
            (10, "at-from".to_string()),
            (20, "b-tie".to_string()),
            (20, "a-tie".to_string()),
            (30, "newest".to_string()),
        ];
        cache.sorted_add_kept(&key, &members, 10, 3, MINUTE).await?;
        // `too-old` (<10) dropped; of the 4 remaining, lowest (`at-from`) dropped to keep 3.
        assert!(cache.sorted_take(&key, 19, 10).await?.is_empty());
        assert!(cache.sorted_take(&key, 100, 0).await?.is_empty());
        assert_eq!(cache.sorted_take(&key, 20, 1).await?, ["a-tie"]);
        assert_eq!(cache.sorted_take(&key, 30, 10).await?, ["b-tie", "newest"]);
        // Taking the last member deletes the key so another type can live there.
        assert_eq!(cache.get(&key).await?, None);

        // All entries trimmed away (below `from` or `keep == 0`) leaves no key behind.
        cache
            .sorted_add_kept(&key, &[(5, "old".to_string())], 10, 5, MINUTE)
            .await?;
        assert_eq!(cache.get(&key).await?, None);
        cache
            .sorted_add_kept(&key, &[(15, "dropped".to_string())], 10, 0, MINUTE)
            .await?;
        assert_eq!(cache.get(&key).await?, None);

        // Wrong type is refused even with empty members or `most == 0`, without altering the key.
        cache.set(&key, "a text".to_string(), MINUTE).await?;
        assert!(cache.sorted_take(&key, 100, 0).await.is_err());
        assert!(cache
            .sorted_add_kept(&key, &[], 0, 10, MINUTE)
            .await
            .is_err());
        assert_eq!(cache.get(&key).await?.as_deref(), Some("a text"));

        // Expires when nobody adds to it any more.
        let second = Duration::from_secs(1);
        cache.delete(&key).await?;
        cache
            .sorted_add_kept(&key, &[(10, "ephemeral".to_string())], 0, 10, second)
            .await?;
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        assert!(cache.sorted_take(&key, 100, 10).await?.is_empty());
    }
    Ok(())
}
