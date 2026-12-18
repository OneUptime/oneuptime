//! Which registry runs the jobs `DataSecurityExecutor` runs (#15170).

use crate::support::{Harness, TestResult};
use ou_domain_platform::data_security::executor::JOBS;
use ou_workers::catalog::{find_job_spec, is_run_by_a_domain_crate, DomainExecutorRegistry};

/// The jobs `DataSecurityExecutor` runs are jobs a domain crate runs: a registry of
/// `ou-workers`' executors alone neither schedules nor takes them (its Data Security executor
/// refuses them as unknown since #15047 moved them here), and one with this crate's executors
/// runs each of them.
#[tokio::test]
async fn only_this_crate_runs_the_jobs_its_data_security_executor_runs() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let workers_only = DomainExecutorRegistry::all_ported(&h.deps);
    let mut composed = DomainExecutorRegistry::all_ported(&h.deps);
    ou_domain_platform::register_executors(&mut composed, &h.deps);
    for job in JOBS {
        let spec = find_job_spec(job, false).ok_or(job)?;
        assert!(is_run_by_a_domain_crate(job), "{job}");
        assert!(!workers_only.runs(spec), "{job}");
        assert!(composed.runs(spec), "{job}");
    }
    Ok(())
}
