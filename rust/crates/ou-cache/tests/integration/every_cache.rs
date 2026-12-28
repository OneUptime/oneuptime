//! What each cache a server can have does alike, with Valkey and without.

use ou_cache::testing::each_server_cache;
use ou_cache::{CacheBackend, CacheStructures, LocalCacheBackend, ServerCache, ValkeyCacheBackend};
use ou_testkit::{service_url, VALKEY_URL_VAR};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestError = Box<dyn std::error::Error>;
type TestResult = Result<(), TestError>;

const MINUTE: Duration = Duration::from_secs(60);

#[tokio::test]
async fn the_keys_that_start_alike_are_found() -> TestResult {
    for cache in each_server_cache().await? {
        // Every sign that means something else in a pattern of Valkey's.
        let prefix = format!("ou-cache-test:{}:a*[b]?\\", Uuid::new_v4());
        assert!(cache.keys_starting_with(&prefix).await?.is_empty());
        // More than one page of them.
        let mut keys: Vec<String> = (0..1200).map(|n| format!("{prefix}{n:04}")).collect();
        for key in &keys {
            cache.set(key, "1".to_string(), MINUTE).await?;
        }
        let other = prefix.replace("a*[b]?\\", "aXbY\\");
        cache.set(&other, "1".to_string(), MINUTE).await?;
        let mut found = cache.keys_starting_with(&prefix).await?;
        found.sort();
        assert!(found == keys, "{} of {}", found.len(), keys.len());

        keys.push(other);
        for key in &keys {
            cache.delete(key).await?;
        }
        assert!(cache.keys_starting_with(&prefix).await?.is_empty());
    }
    Ok(())
}

/// The cache of a server with a Valkey or without, that keeps `namespaces` in `store`; `None`
/// where there is no Valkey to test with.
async fn server(
    has_valkey: bool,
    store: &Arc<LocalCacheBackend>,
    namespaces: &'static [&'static str],
) -> Result<Option<Arc<dyn ServerCache>>, TestError> {
    let store = Arc::clone(store);
    if !has_valkey {
        let own = LocalCacheBackend::new(100).keeping_in(store, namespaces);
        return Ok(Some(Arc::new(own)));
    }
    let Some(url) = service_url(VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    Ok(Some(Arc::new(valkey.keeping_in(store, namespaces))))
}

/// What must outlast the cache is in the store this one was told to keep it in, however it is
/// written, and not in the cache: neither the end of the process nor a Valkey that is emptied
/// takes it along.
#[tokio::test]
async fn the_values_of_some_namespaces_outlive_the_cache() -> TestResult {
    for has_valkey in [false, true] {
        let own = format!("ou-cache-test:{}", Uuid::new_v4());
        let levels: &'static str = format!("{own}:levels").leak();
        let moves: &'static str = format!("{own}:moves").leak();
        let namespaces: &'static [&'static str] = vec![levels, moves].leak();
        let outside = Arc::new(LocalCacheBackend::new(100));
        let (Some(cache), Some(next)) = (
            server(has_valkey, &outside, namespaces).await?,
            server(has_valkey, &outside, namespaces).await?,
        ) else {
            continue;
        };
        let [one, two, three] = ["1", "2", "3"].map(|name| format!("{levels}-{name}"));
        // The namespace itself, a longer one, and one that ends as it does.
        let others = [
            levels.to_string(),
            format!("{levels}ets-1"),
            format!("{own}:my-levels-1"),
        ];
        for key in [&one, &two, &three].into_iter().chain(&others) {
            cache.set(key, "alice".to_string(), MINUTE).await?;
            assert_eq!(cache.get(key).await?.as_deref(), Some("alice"), "{key}");
        }
        for key in &others {
            assert_eq!(outside.get(key).await?, None, "{key}");
        }
        let (taken, counted) = (format!("{moves}-1"), format!("{moves}-2"));
        for (who, is_first) in [("bob", true), ("carol", false)] {
            let claimed = cache.set_if_absent(&taken, who.to_string(), MINUTE).await?;
            assert_eq!(claimed, is_first, "{who}");
        }
        assert_eq!(cache.increment_with_expiry(&counted, MINUTE).await?, 1);
        for (key, kept) in [(&one, "alice"), (&taken, "bob"), (&counted, "1")] {
            assert_eq!(next.get(key).await?.as_deref(), Some(kept), "{key}");
            assert_eq!(outside.get(key).await?.as_deref(), Some(kept), "{key}");
        }
        let mixed = [one.clone(), others[1].clone(), format!("{levels}-9"), taken];
        let found = cache.get_many(&mixed).await?;
        let found: Vec<Option<&str>> = found.iter().map(Option::as_deref).collect();
        assert_eq!(found, [Some("alice"), Some("alice"), None, Some("bob")]);

        next.delete(&one).await?;
        assert_eq!(cache.get(&one).await?, None);
        assert_eq!(next.take(&two).await?.as_deref(), Some("alice"));
        assert_eq!(cache.get(&two).await?, None);
        assert!(!next.delete_if_value(&three, "bob").await?);
        assert!(next.delete_if_value(&three, "alice").await?);
        assert_eq!(cache.get(&three).await?, None);

        // Its sets too, and the keys that have a colon after the namespace.
        let erased = format!("{levels}:erased");
        let sessions = ["session-1", "session-2"].map(str::to_string);
        cache
            .set_add_all_with_expiry(&erased, &sessions, MINUTE)
            .await?;
        cache.set_remove(&erased, &sessions[1..]).await?;
        assert!(next.set_contains(&erased, "session-1").await?);
        assert!(!next.set_contains(&erased, "session-2").await?);
        assert_eq!(next.set_members(&erased).await?, ["session-1"]);
        assert_eq!(outside.set_members(&erased).await?, ["session-1"]);
        // A script changes what is in the cache, so it says that this is not.
        let script = cache.hash_increment_with_expiry(&erased, "sms", 1, MINUTE);
        let refusal = script.await.err().ok_or("a script ran on it")?.to_string();
        assert!(refusal.contains("is kept outside the cache"), "{refusal}");

        if has_valkey {
            let url = service_url(VALKEY_URL_VAR)?.ok_or("the Valkey of before")?;
            let mut there = ValkeyCacheBackend::connect(&url)
                .await?
                .keys_starting_with(&own)
                .await?;
            there.sort();
            let mut others = others.clone();
            others.sort();
            assert_eq!(there, others);
        }
        for key in &others {
            cache.delete(key).await?;
        }
    }
    Ok(())
}
