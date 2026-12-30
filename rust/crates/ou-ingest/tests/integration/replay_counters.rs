//! What a replay chunk request is charged to its project's and application's
//! counters (Node's `SessionReplayRateLimiter`): by Node's own script on the
//! test Valkey, and by the same rules on a server without one.

use fred::prelude::KeysInterface;
use ou_cache::ValkeyCacheBackend;
use ou_ingest::replay_valkey::{InMemoryReplayValkey, ReplayCounter, ReplayValkey, ValkeyReplay};
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

/// A rate of ten chunks, a day of 100 bytes and a month of 150, all `run`'s.
fn counters(run: &str, chunks: i64, bytes: i64) -> Vec<ReplayCounter> {
    [
        ("rate", chunks, 10),
        ("day", bytes, 100),
        ("month", bytes, 150),
    ]
    .map(|(name, amount, most)| ReplayCounter {
        key: format!("{run}:{name}"),
        amount,
        seconds: 60,
        most,
        is_budget: name != "rate",
    })
    .to_vec()
}

async fn held(store: &dyn ReplayValkey, run: &str) -> Result<[Option<String>; 3], AnyError> {
    Ok([
        store.get(&format!("{run}:rate")).await?,
        store.get(&format!("{run}:day")).await?,
        store.get(&format!("{run}:month")).await?,
    ])
}

async fn budgets_are_kept_as_node_kept_them(store: &dyn ReplayValkey, run: &str) -> TestResult {
    let counts = |rate: &str, day: &str, month: &str| {
        [rate, day, month].map(|count| Some(count.to_string()))
    };
    assert_eq!(store.charge(&counters(run, 1, 60)).await?, None);
    assert_eq!(held(store, run).await?, counts("1", "60", "60"));
    // The request that crosses the day stays counted, so the day reads as
    // spent; one after it is given back. Neither is charged to the month.
    assert_eq!(store.charge(&counters(run, 1, 50)).await?, Some(1));
    assert_eq!(held(store, run).await?, counts("2", "110", "60"));
    assert_eq!(store.charge(&counters(run, 1, 50)).await?, Some(1));
    assert_eq!(held(store, run).await?, counts("3", "110", "60"));

    // The next day: what crosses the month is given back to the day.
    store.delete(&format!("{run}:day")).await?;
    assert_eq!(store.charge(&counters(run, 1, 95)).await?, Some(2));
    assert_eq!(held(store, run).await?, counts("4", "0", "155"));
    assert_eq!(store.charge(&counters(run, 1, 95)).await?, Some(2));
    assert_eq!(held(store, run).await?, counts("5", "0", "155"));

    // A request past the rate charges no budget, and keeps the rate full.
    assert_eq!(store.charge(&counters(run, 6, 1)).await?, Some(0));
    assert_eq!(store.charge(&counters(run, 1, 1)).await?, Some(0));
    assert_eq!(held(store, run).await?, counts("12", "0", "155"));
    Ok(())
}

#[tokio::test]
async fn a_server_without_a_valkey_keeps_the_same_rules() -> TestResult {
    budgets_are_kept_as_node_kept_them(&InMemoryReplayValkey::default(), "run").await
}

#[tokio::test]
async fn servers_that_take_chunks_at_once_count_them_all() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let run = format!("replay-counters-test:{}", Uuid::new_v4());
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let store = ValkeyReplay::new(valkey.client().clone());
    let outcome = async {
        budgets_are_kept_as_node_kept_them(&store, &run).await?;
        let expires: i64 = valkey.client().ttl(format!("{run}:rate")).await?;
        assert!((1..=60).contains(&expires), "{expires}");

        // Two servers, each with its own connection.
        let mut servers = tokio::task::JoinSet::new();
        for _ in 0..2 {
            let client = ValkeyCacheBackend::connect(&url).await?.client().clone();
            let server = Arc::new(ValkeyReplay::new(client));
            for _ in 0..50 {
                let server = Arc::clone(&server);
                let counter = ReplayCounter {
                    key: format!("{run}:at-once"),
                    amount: 7,
                    seconds: 60,
                    most: i64::MAX,
                    is_budget: true,
                };
                servers.spawn(async move { server.charge(&[counter]).await });
            }
        }
        while let Some(charged) = servers.join_next().await {
            assert_eq!(charged??, None);
        }
        let total = store.get(&format!("{run}:at-once")).await?;
        assert_eq!(total.as_deref(), Some("700"));
        TestResult::Ok(())
    }
    .await;
    let keys = ["rate", "day", "month", "at-once"].map(|name| format!("{run}:{name}"));
    let _: i64 = valkey.client().del(keys.to_vec()).await?;
    outcome
}

#[tokio::test]
async fn a_counter_that_cannot_be_charged_says_which() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let run = format!("replay-counters-test:{}", Uuid::new_v4());
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let store = ValkeyReplay::new(valkey.client().clone());
    let _: () = valkey
        .client()
        .set(format!("{run}:month"), "not a number", None, None, false)
        .await?;
    let failed = store.charge(&counters(&run, 1, 60)).await;
    let held = held(&store, &run).await?;
    let keys = ["rate", "day", "month"].map(|name| format!("{run}:{name}"));
    let _: i64 = valkey.client().del(keys.to_vec()).await?;
    let failed = failed.err().ok_or("the month holds no number")?;
    assert_eq!(failed.place, 2);
    assert!(failed.error.contains("not an integer"), "{failed}");
    // The day gets its bytes back.
    assert_eq!(held[1].as_deref(), Some("0"));
    Ok(())
}
