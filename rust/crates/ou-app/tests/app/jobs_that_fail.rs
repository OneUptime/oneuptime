//! A scheduled job whose work failed ends as failed (#12930, #21029). How it ended is all that
//! OneUptime Health and the master admins hear of it: a job that keeps its failure for the log
//! stands there as one that went well, for as long as it does nothing.

use std::sync::Arc;
use std::time::Duration;

use ou_app::workers;
use ou_workers::execution::{
    execute_scheduled_job, CronLockConfig, InMemoryCronLeaseStore, InMemoryRunRecorder,
    ScheduledExecutionParams, ScheduledJobOutcome,
};
use serde_json::json;

use crate::support::{closed_port, composition, logged, Services, TestResult, LIMIT};

/// The jobs that may end well while no store answers, each with why its feature is off in this
/// configuration and touches no datastore.
const MAY_END_WELL: &[(&str, &str)] = &[
    (
        "CoreSSL:EnsurePrimaryHostCertificate",
        "primary host certificate provisioning is off",
    ),
    (
        "DashboardCerts:CheckOrderStatus",
        "DASHBOARD_CNAME_RECORD is not set",
    ),
    (
        "DashboardCerts:CheckSslProvisioningStatus",
        "DASHBOARD_CNAME_RECORD is not set",
    ),
    (
        "DashboardCerts:OrderSSL",
        "DASHBOARD_CNAME_RECORD is not set",
    ),
    (
        "DashboardCerts:RenewCerts",
        "DASHBOARD_CNAME_RECORD is not set",
    ),
    (
        "DashboardCerts:VerifyCnameWhoseCnameisNotVerified",
        "DASHBOARD_CNAME_RECORD is not set",
    ),
    ("DataObservability:CountWatchedTables", "billing is off"),
    (
        "FormCerts:CheckOrderStatus",
        "neither FORM_CNAME_RECORD nor STATUS_PAGE_CNAME_RECORD is set",
    ),
    (
        "FormCerts:CheckSslProvisioningStatus",
        "neither FORM_CNAME_RECORD nor STATUS_PAGE_CNAME_RECORD is set",
    ),
    (
        "FormCerts:OrderSSL",
        "neither FORM_CNAME_RECORD nor STATUS_PAGE_CNAME_RECORD is set",
    ),
    (
        "FormCerts:RenewCerts",
        "neither FORM_CNAME_RECORD nor STATUS_PAGE_CNAME_RECORD is set",
    ),
    (
        "FormCerts:VerifyCnameWhoseCnameisNotVerified",
        "neither FORM_CNAME_RECORD nor STATUS_PAGE_CNAME_RECORD is set",
    ),
    (
        "InstanceCheckIn:CheckIn",
        "DISABLE_INSTANCE_CHECK_IN is set in tests",
    ),
    (
        "InstanceUpdate:CheckForNewVersion",
        "test build has no release version to compare against",
    ),
    (
        "MicrosoftTeams:CheckApp",
        "Microsoft Teams app is not configured",
    ),
    (
        "MicrosoftTeams:SyncReactionNotes",
        "Microsoft Teams app is not configured",
    ),
    ("OnCallDuty:DeleteOldTimeLogs", "billing is off"),
    ("ProjectSsoConsents:CarryOver", "billing is off"),
    ("SelfHeartbeat:Send", "SELF_HEARTBEAT_URL is not set"),
];

/// Longer than any job needs to see that nobody answers, and above `AIInsight:ScanForInsights`'s
/// two-minute start reserve so it queries PostgreSQL rather than returning out of time.
const A_RUN: Duration = Duration::from_secs(180);

#[tokio::test]
async fn every_scheduled_job_fails_while_its_stores_do_not_answer() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let nowhere = closed_port()?.to_string();
    let away = [
        ("CLICKHOUSE_HOST", "127.0.0.1"),
        ("CLICKHOUSE_PORT", nowhere.as_str()),
        // Its locks are its own. On the Valkey that all tests share, another test's server may hold
        // the lock of a job, which leaves its run out then and ends well (#22123).
        ("VALKEY_HOST", ""),
        ("DISABLE_INSTANCE_CHECK_IN", "true"),
    ];
    let composition = composition(&services, &away).await?;
    let database = &composition.datastores.postgres;
    workers::ensure_queue(database).await?;
    let jobs = workers::start(&composition).await?;
    // Stop the background driver without setting `composition.gate` to shutting down, so executors
    // that check `deps.is_stopping()` (such as status-page subscriber jobs) still run and hit the
    // closed pool.
    jobs.driver.abort();
    let _ = jobs.driver.await;
    database.close().await;

    let dictionary = jobs.runtime.dictionary();
    let recorder = Arc::new(InMemoryRunRecorder::new());
    let scheduled = dictionary.scheduled_jobs();
    assert!(scheduled.len() > 250, "{}", scheduled.len());
    let mut ended_well = Vec::new();
    let mut hung = Vec::new();
    for job in scheduled {
        let handler = dictionary
            .get_handler(&job.job_name)
            .ok_or_else(|| format!("{} has nothing that runs it", job.job_name))?;
        let _ = execute_scheduled_job(
            ScheduledExecutionParams {
                job_name: job.job_name.clone(),
                queue: job.queue_name,
                payload: json!({}),
                attempt: 1,
                max_attempts: 1,
                timeout: A_RUN,
                allow_overlap: false,
                owner_id: format!("{}:run", job.job_name),
                lock_config: CronLockConfig {
                    lease_duration: LIMIT,
                    renew_interval: LIMIT,
                    grace_duration: Duration::ZERO,
                },
                waits_for_its_turn: None,
            },
            handler,
            Arc::new(InMemoryCronLeaseStore::new()),
            Some(Arc::clone(&recorder) as _),
        )
        .await;
        for run in recorder.records_for(&job.job_name) {
            match run.outcome {
                ScheduledJobOutcome::Failed => {}
                ScheduledJobOutcome::TimedOut => hung.push(run.job_name),
                _ => {
                    let said = run.done.map(|done| done.summary).unwrap_or_default();
                    ended_well.push((run.job_name, said));
                }
            }
        }
    }
    composition.gate.begin_shutdown();
    assert_eq!(hung, Vec::<String>::new());
    let mut unexplained = ended_well.clone();
    unexplained.retain(|(name, _)| !MAY_END_WELL.iter().any(|(job, _)| job == name));
    assert_eq!(unexplained, Vec::new(), "these say that they went well");
    for (job, why) in MAY_END_WELL {
        assert!(
            ended_well.iter().any(|(name, _)| name == job),
            "{job} is said to end well ({why}), and does not: take it off the list"
        );
    }
    Ok(())
}
