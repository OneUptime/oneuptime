//! The register of the jobs this server does less of than Node did
//! (`ou_workers::not_ported`, #14403): every entry names a catalog job once,
//! in name order, with the issue that tracks it and what Node did; a job
//! whose work is not ported is neither scheduled nor run, is named in the
//! runtime's info with its issue, and a run of it someone queues fails
//! saying so instead of succeeding; a partly ported job runs, and the
//! runtime's info says what it leaves out.

use ou_config::EnvSource;
use ou_workers::catalog::{
    core_job_catalog, find_job_spec, register_catalog, DomainExecutorRegistry, JobSpec,
};
use ou_workers::cron::JobDictionary;
use ou_workers::not_ported::{is_not_run, jobs_of, not_ported_job, Gap, NOT_PORTED_JOBS};
use ou_workers::queues::read_worker_queues;
use ou_workers::{WorkerConfig, WorkerRuntime};
use std::collections::BTreeSet;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The Enterprise jobs' names: a register entry may name one of them too.
const ENTERPRISE_JOBS: &[&str] = &[
    "ActiveMonitoring:ReportUsage",
    "AuditLog:EndSessionsThatRanOut",
    "AuditLogExport:ExportAuditLogs",
    "Backup:RunBackups",
    "EnterpriseLicense:ReconcileInstanceUsage",
    "EnterpriseLicense:ReportUserCount",
    "EnterpriseLicense:SendCustomerLicenseEmails",
    "EnterpriseLicense:SendLicenseNotificationEmails",
    "EnterpriseMarketplace:ReportUsage",
    "InstanceHealth:EvaluatePostgresHealth",
    "InstanceHealth:EvaluateRedisHealth",
    "Marketplace:ReportUsage",
    "Marketplace:SyncPurchases",
    "Marketplace:VercelBilling",
    "MeteredPlan:ReportTelemetryMeteredPlan",
    "OnCallDutyPolicy:AddCustomChannelToEveryonesRules",
    "PaymentProvider:CheckSubscriptionStatus",
    "PaymentProvider:EndSubscriptions",
    "PaymentProvider:PopulatePlanNameInProject",
    "PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue",
    "PaymentProvider:SettleBalanceRecharges",
    "PaymentProvider:UpdateTeamMembersIfNull",
    "TeamMember:SyncSubscriptionSeats",
];

#[test]
fn every_entry_names_a_job_once_in_name_order_with_its_issue_and_what_node_did() {
    let mut seen = BTreeSet::new();
    for pair in NOT_PORTED_JOBS.windows(2) {
        if let [before, after] = pair {
            assert!(
                before.job < after.job,
                "the register is sorted by name, once each: {} then {}",
                before.job,
                after.job
            );
        }
    }
    for entry in NOT_PORTED_JOBS {
        assert!(seen.insert(entry.job), "{} is named twice", entry.job);
        assert!(
            find_job_spec(entry.job, true).is_some() || ENTERPRISE_JOBS.contains(&entry.job),
            "{} is no job of the catalog",
            entry.job
        );
        // Issues of the Node to Rust epic and later: a number, not a placeholder.
        assert!(
            entry.issue >= 14_394,
            "{}: #{} is no issue that tracks the port",
            entry.job,
            entry.issue
        );
        assert!(
            entry.missing.ends_with('.') && entry.missing.len() > 20,
            "{}: say in a sentence what Node did that is missing: {:?}",
            entry.job,
            entry.missing
        );
        assert_eq!(not_ported_job(entry.job), Some(entry));
        assert_eq!(is_not_run(entry.job), entry.gap == Gap::NotRun);
    }
    assert_eq!(not_ported_job("No:SuchJob"), None);
    assert!(!is_not_run("No:SuchJob"));
    assert_eq!(
        jobs_of(Gap::NotRun).count() + jobs_of(Gap::Partial).count(),
        NOT_PORTED_JOBS.len()
    );
}

/// A registry with an executor for every domain, as a server's has.
fn every_domain_registry() -> DomainExecutorRegistry {
    let (_ran, registry) = WorkerRuntime::default_in_memory_executors();
    registry
}

#[test]
fn a_job_whose_work_is_not_ported_does_not_run_whatever_is_registered_for_it() {
    let registry = every_domain_registry();
    for spec in core_job_catalog() {
        assert!(registry.has_executor(spec), "{}", spec.name);
        assert_eq!(registry.runs(spec), !is_not_run(spec.name), "{}", spec.name);
    }
}

#[tokio::test]
async fn not_ported_jobs_are_neither_scheduled_nor_taken_and_the_runtime_names_them_with_their_issue(
) -> TestResult {
    let dictionary = JobDictionary::new();
    let queues = read_worker_queues(None, None);
    let summary = register_catalog(
        &dictionary,
        Arc::new(every_domain_registry()),
        false,
        false,
        false,
        &queues,
        false,
    );
    let not_run: Vec<&JobSpec> = core_job_catalog()
        .iter()
        .filter(|spec| is_not_run(spec.name))
        .collect();
    assert_eq!(
        summary
            .unported
            .iter()
            .map(|job| job.job_name)
            .collect::<Vec<_>>(),
        not_run.iter().map(|spec| spec.name).collect::<Vec<_>>()
    );
    for job in &summary.unported {
        let entry = not_ported_job(job.job_name).ok_or("an unported job is in the register")?;
        assert_eq!(job.issue, Some(entry.issue));
        assert_eq!(job.missing, Some(entry.missing));
        assert!(
            !dictionary.has(job.job_name),
            "{} is registered",
            job.job_name
        );
        assert!(
            !dictionary.active_schedules().contains_key(job.job_name),
            "{} is scheduled",
            job.job_name
        );
    }
    let partly: Vec<&str> = summary.partly_ported.iter().map(|job| job.job).collect();
    let expected: Vec<&str> = core_job_catalog()
        .iter()
        .filter_map(|spec| not_ported_job(spec.name))
        .filter(|entry| entry.gap == Gap::Partial)
        .map(|entry| entry.job)
        .collect();
    assert_eq!(partly, expected);
    for job in &partly {
        assert!(dictionary.has(job), "a partly ported job runs: {job}");
    }

    // The runtime says the same in `/api/runtime-info`.
    let env = EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
        ("ONEUPTIME_EDITION", "community"),
    ]);
    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&env));
    let report = runtime.init_catalog(every_domain_registry()).await?;
    assert_eq!(runtime.unported_jobs(), report.catalog.unported);
    assert_eq!(runtime.partly_ported_jobs(), report.catalog.partly_ported);
    let info = runtime.runtime_info();
    let unported = info["unportedJobs"]
        .as_array()
        .ok_or("unportedJobs is a list")?;
    assert_eq!(unported.len(), not_run.len(), "{info}");
    for (job, spec) in unported.iter().zip(&not_run) {
        let entry = not_ported_job(spec.name).ok_or("in the register")?;
        assert_eq!(job["jobName"], spec.name, "{info}");
        assert_eq!(job["issue"], entry.issue, "{info}");
        assert_eq!(job["missing"], entry.missing, "{info}");
    }
    let partly_info = info["partlyPortedJobs"]
        .as_array()
        .ok_or("partlyPortedJobs is a list")?;
    assert_eq!(partly_info.len(), partly.len(), "{info}");
    for (job, name) in partly_info.iter().zip(&partly) {
        assert_eq!(job["job"], *name, "{info}");
        assert_eq!(job["gap"], "partial", "{info}");
        assert!(job["issue"].as_u64().is_some(), "{info}");
    }
    Ok(())
}
