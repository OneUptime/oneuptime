//! Every job of the crate's, as the server puts them on its executors.

use crate::common::{deps, TestResult};
use ou_telemetry_jobs::deleted_projects::DELETE_TELEMETRY_OF_DELETED_PROJECTS;
use ou_telemetry_jobs::entity_jobs::{COMPUTE_SERVICE_DEPENDENCIES_JOB, PRUNE_STALE_ENTITIES_JOB};
use ou_telemetry_jobs::liveness_sweeps::{
    CLOUD_CLEANUP_JOB, DATABASE_SERVER_CLEANUP_JOB, DISCOVER_CONTAINER_DATABASES_JOB,
    MESSAGE_QUEUE_CLEANUP_JOB, RUM_CLEANUP_JOB,
};
use ou_telemetry_jobs::measurement_backfill::MEASUREMENT_BACKFILL_JOB;
use ou_telemetry_jobs::merge_back_splits::MERGE_BACK_SPLITS_JOB_NAME;
use ou_telemetry_jobs::rum::erasure::PROCESS_SESSION_ERASURE_REQUESTS;
use ou_telemetry_jobs::rum::replay_budget_metrics::PUBLISH_SESSION_REPLAY_BUDGET_METRICS;
use ou_telemetry_jobs::telemetry_usage::jobs::DELETE_OLD_TELEMETRY_USAGE;
use ou_telemetry_jobs::telemetry_usage::meter::METER_TELEMETRY_USAGE;
use ou_telemetry_jobs::telemetry_usage::usage_metrics::PUBLISH_TELEMETRY_USAGE_METRICS;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::not_ported::is_not_run;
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
        DELETE_TELEMETRY_OF_DELETED_PROJECTS,
        DISCOVER_CONTAINER_DATABASES_JOB,
        MEASUREMENT_BACKFILL_JOB,
        MERGE_BACK_SPLITS_JOB_NAME,
        MESSAGE_QUEUE_CLEANUP_JOB,
        METER_TELEMETRY_USAGE,
        PROCESS_SESSION_ERASURE_REQUESTS,
        PRUNE_STALE_ENTITIES_JOB,
        PUBLISH_SESSION_REPLAY_BUDGET_METRICS,
        PUBLISH_TELEMETRY_USAGE_METRICS,
        RUM_CLEANUP_JOB,
    ]
    .into_iter()
    .collect();
    assert_eq!(actual, expected);
    // Each runs unless the not-ported register says it is not run (#14546):
    // then it is neither scheduled nor taken.
    for name in registry.job_overrides() {
        let spec = find_job_spec(name, false).ok_or("the catalog has the job")?;
        assert!(registry.has_executor(spec), "{name}");
        assert_eq!(registry.runs(spec), !is_not_run(name), "{name}");
    }
    Ok(())
}
