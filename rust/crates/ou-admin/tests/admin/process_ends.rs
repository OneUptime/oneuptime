//! A server process that ends on an error says how, with the error's first
//! line, redacted as a log line is (#14998, Node's
//! `ProcessRegistry.recordFailedStart` and `recordCrash`, #12763): a boot
//! that failed before it connected to Valkey through a connection of its
//! own, or where there is none through PostgreSQL, and a running one through
//! its registry, which then writes no "stopped".
//! Health > Processes reads each as a run that failed to start or crashed,
//! and why, under keys of the test's own.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_admin::process_registry::{
    process_config, read_fleet, record_fatal_end_under, FatalEnd, ProcessIdentity, ProcessRegistry,
    ProcessRegistryKeys,
};
use ou_cache::{CacheBackend, CacheStructures, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::copied_values::PgCopiedValues;
use ou_db_pg::testing::fresh_pool;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Keys of the test's own.
fn keys_of_its_own() -> ProcessRegistryKeys {
    let prefix = format!("ou-admin-test:{}", Uuid::new_v4());
    ProcessRegistryKeys {
        views: format!("{prefix}:process-registry:views"),
        boots: format!("{prefix}:process-registry:boots"),
    }
}

/// The PostgreSQL of a server that asks it for nothing here: it has a Valkey, or its registry.
fn no_postgres() -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new().connect_lazy("postgres://nobody@127.0.0.1:1/nothing")
}

/// The test's Valkey and keys of its own, or `None` to skip.
async fn valkey(
) -> Result<Option<(Arc<ValkeyCacheBackend>, ProcessRegistryKeys, Url)>, Box<dyn std::error::Error>>
{
    let url = std::env::var("OU_TEST_VALKEY_URL").unwrap_or_default();
    if url.is_empty() {
        return Ok(None);
    }
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    Ok(Some((valkey, keys_of_its_own(), Url::parse(&url)?)))
}

/// The boots kept under `keys`, newest first, as JSON.
async fn boots(
    valkey: &ValkeyCacheBackend,
    keys: &ProcessRegistryKeys,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    Ok(valkey
        .list_range(&keys.boots, 0, -1)
        .await?
        .iter()
        .filter_map(|text| serde_json::from_str(text).ok())
        .collect())
}

/// A boot that fails before it connected to Valkey records "failed to start"
/// through a connection of its own, made from its settings, with its error's
/// first line, a credential in it redacted; the page lists that run as one
/// that failed to start, and why.
#[tokio::test]
async fn a_boot_that_failed_says_why_through_a_connection_of_its_own() -> TestResult {
    let Some((valkey, keys, url)) = valkey().await? else {
        return Ok(());
    };
    let env = EnvSource::from_pairs([
        (
            "VALKEY_HOST",
            url.host_str().unwrap_or("127.0.0.1").to_string(),
        ),
        ("VALKEY_PORT", url.port().unwrap_or(6379).to_string()),
        ("POD_NAME", "oneuptime-app-1".to_string()),
    ]);
    let started = Utc::now() - Duration::seconds(30);
    let identity = ProcessIdentity::new("app", "18.8.0", &env, started);
    record_fatal_end_under(
        &env,
        &no_postgres()?,
        &keys,
        None,
        identity.clone(),
        FatalEnd::FailedToStart,
        "\n  PostgreSQL at postgres:5432 could not be reached: password=hunter2 refused\n    at boot",
    )
    .await;
    let kept = boots(&valkey, &keys).await?;
    let fleet = read_fleet(&valkey, &keys, None, Utc::now(), "docker-compose").await;
    valkey.delete(&keys.boots).await?;
    valkey.delete(&keys.views).await?;

    assert_eq!(kept.len(), 1, "{kept:?}");
    let record = &kept[0];
    assert_eq!(record["event"], "failed-to-start");
    assert_eq!(record["bootId"], json!(identity.boot_id));
    assert_eq!(record["hostname"], "oneuptime-app-1");
    assert_eq!(record["role"], "app");
    let error = record["error"].as_str().unwrap_or_default();
    assert!(
        error.starts_with("PostgreSQL at postgres:5432 could not be reached"),
        "{error}"
    );
    assert!(!error.contains("hunter2"), "{error}");
    assert!(!error.contains("at boot"), "{error}");

    let fleet = serde_json::to_value(fleet?)?;
    let ended = fleet["ended"]
        .as_array()
        .and_then(|runs| {
            runs.iter()
                .find(|run| run["bootId"] == json!(identity.boot_id))
        })
        .ok_or_else(|| format!("no ended run: {fleet}"))?;
    assert_eq!(ended["end"], "failed-to-start", "{ended}");
    assert_eq!(ended["error"], json!(error));
    Ok(())
}

/// Without a Valkey, a boot that fails says so in PostgreSQL, one after the
/// other: the server that starts at last knows why those before it did not
/// (#17579).
#[tokio::test]
async fn boots_that_failed_without_valkey_are_known_to_the_server_that_starts_at_last() -> TestResult
{
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let env = EnvSource::from_pairs([("VALKEY_HOST", ""), ("POD_NAME", "oneuptime")]);
    let keys = keys_of_its_own();
    for (minutes, error) in [(2, "The port 3002 is taken"), (1, "ClickHouse is away")] {
        let started = Utc::now() - Duration::minutes(minutes);
        record_fatal_end_under(
            &env,
            &pool,
            &keys,
            None,
            ProcessIdentity::new("app", "18.8.0", &env, started),
            FatalEnd::FailedToStart,
            error,
        )
        .await;
    }

    let next = LocalCacheBackend::new(10);
    next.take_back(PgCopiedValues::new(pool).read().await?);
    let fleet = read_fleet(&next, &keys, None, Utc::now(), "docker-compose").await?;
    let fleet = serde_json::to_value(fleet)?;
    let ended: Vec<(&str, &str)> = fleet["ended"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|run| Some((run["end"].as_str()?, run["error"].as_str()?)))
        .collect();
    assert_eq!(
        ended,
        [
            ("failed-to-start", "ClickHouse is away"),
            ("failed-to-start", "The port 3002 is taken"),
        ],
        "{fleet}"
    );
    Ok(())
}

/// A running server that ends on an error records "crashed" through its
/// registry, with the error's first line, and takes its view away; the stop
/// that follows writes no "stopped", so the run is never read as a stop.
#[tokio::test]
async fn a_server_that_ends_on_an_error_is_said_to_have_crashed_never_stopped() -> TestResult {
    let Some((valkey, keys, _)) = valkey().await? else {
        return Ok(());
    };
    let env = EnvSource::from_pairs([("POD_NAME", "oneuptime-worker-1")]);
    let started = Utc::now() - Duration::minutes(5);
    let registry = Arc::new(ProcessRegistry::new(
        ProcessIdentity::new("worker", "18.8.0", &env, started),
        process_config(&env),
        Arc::clone(&valkey),
        keys.clone(),
    ));
    registry.announce_start(started).await?;
    registry.report(Utc::now()).await?;
    record_fatal_end_under(
        &env,
        &no_postgres()?,
        &keys,
        Some(Arc::clone(&registry)),
        registry.identity().clone(),
        FatalEnd::Crashed,
        "ClickHouse refused every insert for 10 minutes",
    )
    .await;
    registry.record_stopped().await;
    let kept = boots(&valkey, &keys).await?;
    let views = valkey.hash_entries(&keys.views).await?;
    valkey.delete(&keys.boots).await?;
    valkey.delete(&keys.views).await?;

    let events: Vec<&str> = kept
        .iter()
        .filter_map(|record| record["event"].as_str())
        .collect();
    assert_eq!(events, ["crashed", "started"], "{kept:?}");
    assert_eq!(
        kept[0]["error"],
        "ClickHouse refused every insert for 10 minutes"
    );
    assert!(views.is_empty(), "{views:?}");
    Ok(())
}
