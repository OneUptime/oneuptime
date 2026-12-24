//! What each cache a server can have does alike, with Valkey and without.

use ou_cache::testing::each_server_cache;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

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
