//! Every job of the crate's, as the server puts them on its executors.

use crate::common::{deps, TestResult};
use ou_telemetry_jobs::entity_jobs::{
    COMPUTE_SERVICE_DEPENDENCIES_JOB, PRUNE_STALE_ENTITIES_JOB, SYNC_INVENTORY_ENTITIES_JOB,
};
use ou_telemetry_jobs::liveness_sweeps::{
    CLOUD_CLEANUP_JOB, DATABASE_SERVER_CLEANUP_JOB, DISCOVER_CONTAINER_DATABASES_JOB,
    MESSAGE_QUEUE_CLEANUP_JOB, RUM_CLEANUP_JOB,
};
use ou_telemetry_jobs::measurement_backfill::MEASUREMENT_BACKFILL_JOB;
use ou_telemetry_jobs::telemetry_usage::jobs::DELETE_OLD_TELEMETRY_USAGE;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use std::collections::BTreeSet;

#[tokio::test]
async fn every_job_has_an_executor_of_its_own_and_runs_on_a_server() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_telemetry_jobs::register_executors(&mut registry, &deps(&pool));
    let actual: BTreeSet<&str> = registry.job_overrides().into_iter().collect();
    let expected: BTreeSet<&str> = [
        CLOUD_CLEANUP_JOB,
        COMPUTE_SERVICE_DEPENDENCIES_JOB,
        DATABASE_SERVER_CLEANUP_JOB,
        DELETE_OLD_TELEMETRY_USAGE,
        DISCOVER_CONTAINER_DATABASES_JOB,
        MEASUREMENT_BACKFILL_JOB,
        MESSAGE_QUEUE_CLEANUP_JOB,
        PRUNE_STALE_ENTITIES_JOB,
        RUM_CLEANUP_JOB,
        SYNC_INVENTORY_ENTITIES_JOB,
    ]
    .into_iter()
    .collect();
    assert_eq!(actual, expected);
    for name in registry.job_overrides() {
        let spec = find_job_spec(name, false).ok_or("the catalog has the job")?;
        // A job the register lists as not ported (#14403) is neither scheduled nor reported
        // done, whatever is registered for it; every other one runs on its executor.
        assert_eq!(
            registry.runs(spec),
            !ou_workers::not_ported::is_not_run(name),
            "{name}"
        );
    }
    Ok(())
}
