//! The ingest endpoint knows the key of an Incoming Request monitor as soon as the monitor is
//! saved, so that it decides on the very first request: a request without the secret that the
//! project requires is answered with `401`, not taken and then dropped by the worker. It forgets a
//! key that is no monitor's any more, and a cache that does not answer keeps nobody from saving.

use ou_cache::testing::ValkeyAway;
use ou_cache::CacheBackend;
use ou_db_pg::{find_table, InteractionProps};
use ou_model_hooks::incoming_request_keys::{
    kept_monitor_key, key_digest, known_key, MONITOR_SECRET_KEY_TTL,
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

use super::support::{TestResult, World};

const TABLE: &str = "Monitor";
const KEY: &str = "incomingRequestSecretKey";

fn a_monitor() -> Value {
    json!({"name": "Orders", "monitorType": "Incoming Request"})
}

/// The key of `monitor`, as whoever may read it does.
async fn key_of(world: &World, monitor: Uuid) -> TestResult<String> {
    let table = find_table(TABLE).ok_or("no monitors")?;
    let root = InteractionProps::root();
    let row = world
        .svc
        .find_one_by_id(table, monitor, None, &root)
        .await?;
    let row = row.ok_or("the monitor is gone")?;
    let key = row.get(KEY).and_then(Value::as_str);
    Ok(key.ok_or("the monitor has no key")?.to_string())
}

/// Whether the endpoint knows `key`, and whether it keeps a monitor for it.
async fn at_the_endpoint(world: &World, key: &str) -> TestResult<(bool, bool)> {
    let digest = key_digest(key).ok_or("an empty key")?;
    let known = world.cache.get(&known_key(&digest)).await?;
    let monitor = world.cache.get(&kept_monitor_key(&digest)).await?;
    Ok((known.is_some(), monitor.is_some()))
}

/// Has the endpoint keep a monitor for `key`, as it does with the first request.
async fn keep_monitor(world: &World, key: &str) -> TestResult {
    let digest = key_digest(key).ok_or("an empty key")?;
    let monitor = format!("{}:{}", Uuid::new_v4(), world.project);
    let kept = kept_monitor_key(&digest);
    world
        .cache
        .set(&kept, monitor, MONITOR_SECRET_KEY_TTL)
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_endpoint_knows_the_key_of_a_monitor_from_its_save_on() -> TestResult {
    let world = ou_testkit::or_skip!(World::with_monitors().await?);
    let owner = world.as_owner();
    let monitor = world.create(TABLE, a_monitor(), &owner).await?;
    let first = key_of(&world, monitor).await?;
    assert_eq!(at_the_endpoint(&world, &first).await?, (true, false));

    // A change of anything else leaves the key alone, and so does the same key saved again.
    keep_monitor(&world, &first).await?;
    for change in [json!({"name": "Refunds"}), json!({KEY: first})] {
        world.update(TABLE, &[monitor], change, &owner).await?;
        assert_eq!(at_the_endpoint(&world, &first).await?, (true, true));
    }

    // Reset by a member of the project, and by OneUptime itself.
    let mut earlier = first;
    for whose in [&owner, &InteractionProps::root()] {
        let next = Uuid::new_v4().to_string();
        keep_monitor(&world, &earlier).await?;
        let change = json!({ KEY: next });
        world.update(TABLE, &[monitor], change, whose).await?;
        assert_eq!(key_of(&world, monitor).await?, next);
        assert_eq!(at_the_endpoint(&world, &earlier).await?, (false, false));
        assert_eq!(at_the_endpoint(&world, &next).await?, (true, false));
        earlier = next;
    }

    // Another monitor's key stays as this one is deleted.
    let other = world.create(TABLE, a_monitor(), &owner).await?;
    let other = key_of(&world, other).await?;
    keep_monitor(&world, &earlier).await?;
    world.delete(TABLE, &[monitor], &owner).await?;
    assert_eq!(at_the_endpoint(&world, &earlier).await?, (false, false));
    assert_eq!(at_the_endpoint(&world, &other).await?, (true, false));
    Ok(())
}

/// The job that writes the entry of an edit is stored with what the edit changed, as it was before.
/// It says the monitor's earlier name, and not the key that the same edit replaced.
#[tokio::test]
async fn the_job_of_an_edits_entry_holds_no_key() -> TestResult {
    let world = ou_testkit::or_skip!(World::with_monitors().await?);
    let owner = world.as_owner();
    let monitor = world.create(TABLE, a_monitor(), &owner).await?;
    let first = key_of(&world, monitor).await?;

    // While the entry cannot be written, its job stays.
    sqlx::query(r#"ALTER TABLE "MonitorFeed" RENAME TO "MonitorFeedAway""#)
        .execute(&world.pool)
        .await?;
    let next = Uuid::new_v4().to_string();
    let change = json!({"name": "Refunds", KEY: next});
    world.update(TABLE, &[monitor], change, &owner).await?;
    let told: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "payload"->'data'->'says'->'edited' FROM "ou_jobs"
           WHERE "payload"->'data'->'says'->'edited' IS NOT NULL"#,
    )
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["before"], json!({"name": "Orders"}));
    for key in [&first, &next] {
        assert!(!told[0].to_string().contains(key.as_str()), "{}", told[0]);
    }

    assert_eq!(at_the_endpoint(&world, &first).await?, (false, false));
    assert_eq!(at_the_endpoint(&world, &next).await?, (true, false));
    Ok(())
}

#[tokio::test]
async fn a_monitor_is_saved_while_the_cache_does_not_answer() -> TestResult {
    let away = World::with(|deps| deps.with_cache(Arc::new(ValkeyAway)));
    let world = ou_testkit::or_skip!(away.await?);
    let status = json!({
        "name": "Operational", "slug": "operational", "color": "#2ab57d", "priority": 1,
        "isOperationalState": true,
    });
    world.insert("MonitorStatus", status).await?;

    let owner = world.as_owner();
    let monitor = world.create(TABLE, a_monitor(), &owner).await?;
    let next = Uuid::new_v4().to_string();
    let change = json!({ KEY: next });
    assert_eq!(world.update(TABLE, &[monitor], change, &owner).await?, 1);
    assert_eq!(key_of(&world, monitor).await?, next);
    assert_eq!(world.delete(TABLE, &[monitor], &owner).await?, 1);
    Ok(())
}
