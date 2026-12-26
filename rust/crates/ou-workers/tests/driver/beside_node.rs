//! A server of this release that starts beside those of a Node release, as in a rolling upgrade:
//! it leaves the scheduled jobs to them until they have stopped (#17073). And what it leaves in
//! Valkey for one that comes back (#17074).

use crate::support::{
    backend_on, booted, config, drive, eventually, queue_db, quick, runtime, schedule, Driving,
    Fallible, Probe, TestResult, WITHIN,
};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use chrono::{DateTime, Timelike, Utc};
use fred::clients::Client;
use fred::interfaces::{ClientLike, KeysInterface};
use fred::prelude::{Builder, Config, Expiration};
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::ValkeyCacheBackend;
use ou_jobs::EnqueueJob;
use ou_workers::bullmq_cutover::NodeWorkers;
use ou_workers::catalog::DomainExecutorRegistry;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

const EVERY_SECOND: &str = "* * * * * *";

/// A Node worker of the queue Worker, as Valkey sees one: a connection with its name.
async fn node_worker(valkey: &str) -> Fallible<Client> {
    let worker = Builder::from_config(Config::from_url(valkey)?).build()?;
    worker.init().await?;
    let name = format!("bull:{}:w:18.7.6", BASE64.encode("Worker"));
    let client = CustomCommand::new_static("CLIENT", ClusterHash::Random, false);
    let _: () = worker
        .custom(client, vec!["SETNAME".to_owned(), name])
        .await?;
    Ok(worker)
}

/// A driver on `pool` beside the Node workers of `valkey`, for which it waits `at_most`, with
/// `probe` on `schedules`.
async fn beside_node(
    pool: &PgPool,
    valkey: &str,
    at_most: Duration,
    schedules: &[(&str, &str)],
    probe: &Arc<Probe>,
) -> Fallible<Driving> {
    let node = NodeWorkers::on(ValkeyCacheBackend::connect(valkey).await?)
        .waited_for(Duration::from_millis(50), at_most);
    let runtime = runtime(pool, config("worker-a", &[])).after(Some(node));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    for (job_name, expression) in schedules {
        schedule(&runtime, job_name, expression, Arc::clone(probe));
    }
    Ok(drive(&Arc::new(runtime), quick()))
}

/// Jobs queued one by one run at once. Of the schedules, the one that runs all the time runs as
/// soon as Node's server has stopped, for the time that fell due first; one with a run a day,
/// which that server may have had, waits for its next.
#[tokio::test]
async fn scheduled_jobs_are_left_to_a_node_server_until_it_has_stopped() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let valkey = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
    let valkey = format!("{valkey}/9");
    let node = node_worker(&valkey).await?;
    let probe = Probe::new();
    let soon = Utc::now() + chrono::Duration::seconds(2);
    let daily = format!("{} {} {} * * *", soon.second(), soon.minute(), soon.hour());
    let schedules = [("Test:Always", EVERY_SECOND), ("Test:Daily", &daily)];
    let driving = beside_node(&pool, &valkey, WITHIN, &schedules, &probe).await?;

    let once = json!({ "jobName": "Test:Always", "data": {} });
    backend_on(&pool)
        .enqueue(&EnqueueJob::new("Worker", once))
        .await?;
    eventually("run the job queued alone", WITHIN, || async {
        Ok(probe.runs() == 1)
    })
    .await?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(probe.runs(), 1, "{:?}", probe.payloads());

    let stopped_at = Utc::now();
    node.quit().await?;
    eventually("run the scheduled job", WITHIN, || async {
        Ok(probe.runs() > 1)
    })
    .await?;
    driving.stop(WITHIN).await?;
    let runs = probe.payloads();
    assert_eq!(runs[1]["isLate"], true, "{runs:?}");
    let due_at = runs[1]["dueAt"].as_str().ok_or("its time")?;
    assert!(DateTime::parse_from_rfc3339(due_at)? < stopped_at - chrono::Duration::seconds(1));
    assert!(
        runs.iter().all(|run| run["jobName"] != "Test:Daily"),
        "{runs:?}"
    );
    Ok(())
}

/// A Node server that hangs, or that nobody stops, does not keep the scheduled jobs for ever.
#[tokio::test]
async fn a_node_server_that_does_not_stop_keeps_the_scheduled_jobs_only_so_long() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let valkey = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
    let valkey = format!("{valkey}/10");
    let node = node_worker(&valkey).await?;
    let probe = Probe::new();
    let schedules = [("Test:Always", EVERY_SECOND)];
    let at_most = Duration::from_millis(500);
    let driving = beside_node(&pool, &valkey, at_most, &schedules, &probe).await?;
    eventually("run the scheduled job", WITHIN, || async {
        Ok(probe.runs() > 0)
    })
    .await?;
    driving.stop(WITHIN).await?;
    assert!(probe.payloads()[0].get("isLate").is_none());

    // Whoever asks is told of it for as long as it is there.
    let workers = NodeWorkers::on(ValkeyCacheBackend::connect(&valkey).await?);
    assert!(workers.any_server_runs().await?);
    node.quit().await?;
    eventually("see that it has stopped", WITHIN, || async {
        Ok(!workers.any_server_runs().await?)
    })
    .await
}

/// After a rollback within the hour, a Node server reads the workflows' schedules again.
#[tokio::test]
async fn a_node_server_that_comes_back_does_not_take_its_old_schedules_for_the_current_ones(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let valkey = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
    let valkey = format!("{valkey}/11");
    let client = Builder::from_config(Config::from_url(&valkey)?).build()?;
    client.init().await?;
    let mark = "queue:schedules-reconciled:Workflow:18.7.6";
    for key in ["bull:Workflow:meta", mark] {
        let an_hour = Some(Expiration::PX(60 * 60 * 1000));
        let _: () = client.set(key, "of Node", an_hour, None, false).await?;
    }

    let driving = beside_node(&pool, &valkey, WITHIN, &[], &Probe::new()).await?;
    eventually("forget Node's mark", WITHIN, || async {
        Ok(client.exists::<i64, _>(mark).await? == 0)
    })
    .await?;
    driving.stop(WITHIN).await?;
    assert_eq!(client.del::<i64, _>("bull:Workflow:meta").await?, 1);
    client.quit().await?;
    Ok(())
}

/// What only a Node server's own queue knows of is looked for when that server is gone, however
/// long it runs (#18853).
#[tokio::test]
async fn whoever_waits_for_a_node_server_hears_when_it_is_gone() -> TestResult {
    let valkey = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
    let valkey = format!("{valkey}/12");
    let beside = NodeWorkers::on(ValkeyCacheBackend::connect(&valkey).await?)
        .waited_for(Duration::from_millis(50), Duration::ZERO);
    assert!(!beside.gone().await);

    let node = node_worker(&valkey).await?;
    let waits = tokio::spawn(async move { beside.gone().await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!waits.is_finished());
    node.quit().await?;
    assert!(tokio::time::timeout(WITHIN, waits).await??);
    Ok(())
}
