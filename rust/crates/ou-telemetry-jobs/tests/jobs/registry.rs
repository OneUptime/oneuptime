//! Every job of the crate's, as the server puts them on its executors.

use crate::common::{deps, TestResult};
use ou_telemetry_jobs::telemetry_usage::jobs::DELETE_OLD_TELEMETRY_USAGE;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};

#[tokio::test]
async fn every_job_has_an_executor_of_its_own_and_runs_on_a_server() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_telemetry_jobs::register_executors(&mut registry, &deps(&pool));
    assert_eq!(registry.job_overrides(), [DELETE_OLD_TELEMETRY_USAGE]);
    for name in registry.job_overrides() {
        let spec = find_job_spec(name, false).ok_or("the catalog has the job")?;
        assert!(registry.runs(spec), "{name}");
    }
    Ok(())
}
