//! The background jobs: started on Node's queues and schedules, stopped as
//! the server begins to shut down, and not started on a database that does
//! not answer.

use std::sync::Arc;
use std::time::Duration;

use ou_app::workers;
use ou_config::EnvSource;
use ou_runtime::StartupGate;
use ou_workers::{DriverSettings, WorkerConfig, WorkerError, WorkerRuntime};

use crate::support::{composition, logged, Services, TestResult, LIMIT};

#[tokio::test]
async fn the_background_jobs_work_node_s_queues_until_the_server_shuts_down() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    // A setting that is no switch is said in the log, and read as Node
    // reads it: on.
    let composition =
        composition(&services, &[("CACHE_GENERATIONS_PUBSUB_ENABLED", "maybe")]).await?;
    let valkey = composition
        .datastores
        .cache
        .clone()
        .ok_or("the test's Valkey")?;
    workers::ensure_queue(&composition.datastores.postgres).await?;
    // Made already: nothing to do.
    workers::ensure_queue(&composition.datastores.postgres).await?;
    let jobs = workers::start(&composition, valkey).await?;
    let info = jobs.runtime.runtime_info();
    assert!(
        info["queuesWorked"]
            .as_array()
            .is_some_and(|queues| !queues.is_empty()),
        "{info}"
    );
    assert!(info["unportedJobs"].is_array(), "{info}");
    // The on-call policy runs' jobs run here.
    let stuck_runs = ou_domain_incidents::policy_runs::stuck::TIMEOUT_STUCK_EXECUTIONS;
    assert!(
        !jobs
            .runtime
            .unported_jobs()
            .iter()
            .any(|job| job.job_name == stuck_runs),
        "{info}"
    );
    assert!(!jobs.driver.is_finished());

    composition.gate.begin_shutdown();
    let report = tokio::time::timeout(LIMIT, jobs.driver).await???;
    assert!(!report.queues.is_empty(), "{report:?}");
    Ok(())
}

#[tokio::test]
async fn the_background_jobs_do_not_start_on_a_database_that_does_not_answer() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    // Without the caches' announcements, as a setting can turn them off.
    let off = [("CACHE_GENERATIONS_PUBSUB_ENABLED", "false")];
    let composition = composition(&services, &off).await?;
    let valkey = composition
        .datastores
        .cache
        .clone()
        .ok_or("the test's Valkey")?;
    workers::ensure_queue(&composition.datastores.postgres).await?;
    composition.datastores.postgres.close().await;
    let Err(unmade) = workers::ensure_queue(&composition.datastores.postgres).await else {
        return Err("the job queue's tables were made on a closed pool".into());
    };
    assert!(
        unmade.starts_with("the job queue's tables cannot be made: "),
        "{unmade}"
    );
    match workers::start(&composition, valkey).await {
        Ok(jobs) => Err(format!("started: {jobs:?}").into()),
        Err(error) => {
            assert!(
                error.starts_with("the background jobs cannot start: "),
                "{error}"
            );
            Ok(())
        }
    }
}

#[tokio::test]
async fn a_driver_whose_runtime_did_not_boot_stops_at_once_and_says_why() -> TestResult {
    logged();
    let env = EnvSource::from_pairs(Vec::<(String, String)>::new());
    let runtime = Arc::new(WorkerRuntime::in_memory(WorkerConfig::from_env(&env)));
    let driver = workers::drive(runtime, DriverSettings::default(), std::future::pending());
    let outcome = tokio::time::timeout(LIMIT, driver).await??;
    assert!(
        matches!(outcome, Err(WorkerError::BootGateClosed)),
        "{outcome:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_jobs_see_the_server_begin_to_shut_down() -> TestResult {
    let gate = StartupGate::new("OneUptime", "the routes");
    gate.open();
    let watching = tokio::spawn(workers::shutting_down(gate.clone()));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!watching.is_finished());
    gate.begin_shutdown();
    tokio::time::timeout(LIMIT, watching).await??;
    Ok(())
}
