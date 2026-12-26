//! Verification that `DomainExecutorRegistry::all_ported(&deps)` and
//! `register_executors` cover every core job but those `ou-domain-incidents`
//! owns and those a domain crate runs (`RUN_BY_A_DOMAIN_CRATE`), run each but
//! those the not-ported register says are not run (`ou_workers::not_ported`),
//! and activate `OwnerNotifications:Dispatch`.

use crate::fixtures::{deps, TestResult};
use ou_config::EnvSource;
use ou_workers::catalog::{
    core_job_catalog, find_job_spec, is_run_by_a_domain_crate, DomainExecutorRegistry, JobKind,
    CORE_JOB_COUNT, RUN_BY_A_DOMAIN_CRATE,
};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::on_call::REPLACED_BY_DOMAIN_INCIDENTS;
use ou_workers::not_ported::{is_not_run, not_ported_job, Gap};
use ou_workers::owner_dispatch::OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME;
use ou_workers::{register_executors, WorkerConfig, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt as _;
use tokio::net::TcpListener;
use uuid::Uuid;

/// `register_executors` keeps the dedicated per-job overrides and registers
/// domain executors covering every core job (`DomainExecutorRegistry::all_ported`);
/// of them, those the not-ported register says are not run are neither
/// scheduled nor taken.
#[tokio::test]
async fn all_ported_covers_every_core_job_and_runs_all_but_those_not_ported() -> TestResult {
    ou_testkit::trace_everything();
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let (deps, _cache) = deps(&pool, Vec::new());

    // Dedicated per-job overrides remain intact while domain crates own replaced on-call jobs (#14397 Finding 7).
    let (_stub, mut with_default) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut with_default, &deps);
    // The jobs that are queued as they are needed are none of the catalog's.
    let extra = with_default.extra_jobs();
    let mut real = with_default.job_overrides();
    real.retain(|name| extra.iter().all(|spec| spec.name != *name));
    assert_eq!(
        real,
        [
            "OnCallDuty:DeleteOldTimeLogs",
            "OnCallDutySchedule:DeleteOldShiftReminderLogs",
            "ScheduledMaintenance:ChangeStateToEnded",
            "ScheduledMaintenance:ChangeStateToOngoing",
            "UserOnCallLog:TimeoutStuckExecutions",
        ]
    );
    for name in real {
        assert!(
            find_job_spec(name, false).is_some(),
            "{name} is in the catalog"
        );
    }
    assert!(format!("{deps:?}").contains("has_pubsub: true"));

    // `DomainExecutorRegistry::all_ported(&deps)` covers every `ou-workers`-owned core job
    // and intentionally refuses the 12 `ou-domain-incidents`-owned on-call jobs with
    // `NoRustExecutor` so a server missing `ou-domain-incidents` never silently marks
    // pages done without sending notifications (`#14397` Finding 7). It runs none of the
    // jobs the not-ported register says are not run, whatever executes them.
    let all_ported = DomainExecutorRegistry::all_ported(&deps);
    let core = core_job_catalog();
    assert_eq!(core.len(), CORE_JOB_COUNT);
    for spec in core {
        let is_domain_crates = REPLACED_BY_DOMAIN_INCIDENTS.contains(&spec.name)
            || is_run_by_a_domain_crate(spec.name);
        assert_eq!(
            all_ported.has_executor(spec),
            !is_domain_crates,
            "unexpected executor registration state for core job {} (domain {})",
            spec.name,
            spec.domain
        );
        assert_eq!(
            all_ported.runs(spec),
            !is_domain_crates && !is_not_run(spec.name),
            "core job {} runs unless it is not ported",
            spec.name
        );
    }

    // Initializing a WorkerRuntime catalog with `all_ported` registers the jobs it runs,
    // reports the 12 `ou-domain-incidents`-owned jobs and those not ported as unported, and
    // activates `OwnerNotifications:Dispatch`!
    let env = EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
        ("ONEUPTIME_EDITION", "community"),
    ]);
    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&env));
    let jobs_outside_the_catalog = all_ported.extra_jobs().len();
    let report = runtime.init_catalog(all_ported).await?;

    let unported: Vec<&str> = core
        .iter()
        .map(|spec| spec.name)
        .filter(|name| {
            REPLACED_BY_DOMAIN_INCIDENTS.contains(name)
                || is_run_by_a_domain_crate(name)
                || is_not_run(name)
        })
        .collect();
    assert!(unported.len() > REPLACED_BY_DOMAIN_INCIDENTS.len());
    assert_eq!(
        report.catalog.catalog_jobs_registered,
        CORE_JOB_COUNT - unported.len() + jobs_outside_the_catalog
    );
    let unported_names: Vec<&str> = report.catalog.unported.iter().map(|u| u.job_name).collect();
    assert_eq!(unported_names, unported);
    assert_eq!(runtime.unported_jobs().len(), unported.len());
    let owner_jobs_not_ported = core
        .iter()
        .filter(|spec| {
            spec.kind == JobKind::OwnerDispatched
                && (is_not_run(spec.name) || is_run_by_a_domain_crate(spec.name))
        })
        .count();
    assert_eq!(
        report.catalog.dispatched_owner_jobs,
        65 - owner_jobs_not_ported
    );
    assert!(
        runtime
            .dictionary()
            .get_handler(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME)
            .is_some(),
        "OwnerNotifications:Dispatch must be registered"
    );
    assert!(
        runtime
            .dictionary()
            .active_schedules()
            .contains_key(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME),
        "OwnerNotifications:Dispatch must be scheduled"
    );
    Ok(())
}

/// How long a `run_on_startup` job may take on an empty database: what a
/// loaded machine needs for a few queries, and short of nextest's limit, so
/// that a job that never ends is named.
const STARTUP_JOB_LIMIT: Duration = Duration::from_secs(30);

/// The internet as the jobs of this process reach it: an HTTP proxy that
/// every client is sent to (reqwest reads `HTTPS_PROXY`, `HTTP_PROXY` and
/// `ALL_PROXY` whenever a client is built), which notes the first line of
/// each request (`CONNECT api.github.com:443 HTTP/1.1`) and closes it.
#[derive(Debug)]
struct Internet {
    asked: Arc<Mutex<Vec<String>>>,
}

impl Internet {
    /// Each test runs in a process of its own, so the environment set here
    /// is this test's alone.
    async fn stand_in() -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let proxy = format!("http://{}", listener.local_addr()?);
        for name in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
            std::env::set_var(name, &proxy);
        }
        // What stays on this machine is no internet call.
        std::env::set_var("NO_PROXY", "localhost,127.0.0.1,::1");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let noted = Arc::clone(&asked);
        tokio::spawn(async move {
            while let Ok((mut connection, _)) = listener.accept().await {
                let noted = Arc::clone(&noted);
                // Noted before it is closed, so before its client hears.
                tokio::spawn(async move {
                    let mut head = vec![0_u8; 1024];
                    let read = connection.read(&mut head).await.unwrap_or_default();
                    let request = String::from_utf8_lossy(&head[..read]);
                    noted
                        .lock()
                        .push(request.lines().next().unwrap_or_default().to_string());
                });
            }
        });
        Ok(Self { asked })
    }

    /// What was asked of it, in order.
    fn asked(&self) -> Vec<String> {
        self.asked.lock().clone()
    }
}

/// Every `run_on_startup` core job completes cleanly on an empty baseline
/// PostgreSQL database, within [`STARTUP_JOB_LIMIT`], with ZERO outbound
/// internet calls (every client of this process is sent to a stand-in for
/// the internet, which notes what each asks), and all core jobs execute
/// against the live baseline schema without SQL errors or `NoRustExecutor`
/// fallbacks, but those not run that refuse, naming their issue. The update
/// check, which asks GitHub on startup as Node's did, is switched off here
/// (`DISABLE_UPDATE_CHECK`); `update_check.rs` runs it against a stand-in.
#[tokio::test]
async fn all_354_core_jobs_and_startup_jobs_execute_cleanly_on_baseline_postgres() -> TestResult {
    // Before anything here makes a client.
    let internet = Internet::stand_in().await?;
    ou_testkit::trace_everything();
    // A client made as the jobs make theirs asks the stand-in, not the internet.
    let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .timeout(STARTUP_JOB_LIMIT)
        .build()?;
    assert!(client.get("https://api.github.com/").send().await.is_err());
    let asked = internet.asked();
    assert!(
        asked.len() == 1 && asked[0].starts_with("CONNECT api.github.com:443 "),
        "{asked:?}"
    );
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_env(ou_config::EnvSource::from_pairs([(
        "DISABLE_UPDATE_CHECK",
        "true",
    )]));
    let registry = DomainExecutorRegistry::all_ported(&deps);

    let mut startup_count = 0usize;
    let mut executed = 0usize;

    for spec in core_job_catalog() {
        if REPLACED_BY_DOMAIN_INCIDENTS.contains(&spec.name) || is_run_by_a_domain_crate(spec.name)
        {
            assert!(
                !registry.runs(spec),
                "a domain crate's job {} must not have a fallback executor in ou-workers",
                spec.name
            );
            continue;
        }
        let is_startup = matches!(
            spec.kind,
            JobKind::ScheduledCron {
                run_on_startup: true,
                ..
            }
        );
        // A job a project's request asks for is told the project, and begins nothing without it.
        let told = match spec.name {
            "MonitorTemplate:RunTemplateChanges" => json!({ "projectId": Uuid::new_v4() }),
            _ => json!({}),
        };
        let ctx = WorkerJobContext::new(spec.name, spec.queue, told, JobDeadline::none());
        let asked_before = internet.asked().len();
        let executor = registry.resolve(spec);
        let run = executor.execute(spec, &ctx);
        let res = if is_startup {
            tokio::time::timeout(STARTUP_JOB_LIMIT, run)
                .await
                .map_err(|_| {
                    format!(
                        "run_on_startup job {} did not finish within {STARTUP_JOB_LIMIT:?}",
                        spec.name
                    )
                })?
        } else {
            run.await
        };

        // A job the not-ported register says is not run is neither scheduled nor taken; one
        // whose stand-in would write what is not true refuses instead, naming its issue.
        if let (Err(err), Some(entry)) = (&res, not_ported_job(spec.name)) {
            if entry.gap == Gap::NotRun {
                assert!(
                    err.to_string().contains(&format!("#{}", entry.issue)),
                    "job {} refused without naming #{}: {err}",
                    spec.name,
                    entry.issue
                );
                assert!(!is_startup, "a start-up job {} refused", spec.name);
                executed += 1;
                continue;
            }
        }
        let ok = res.map_err(|err| format!("job {} ({}) failed: {err}", spec.name, spec.domain))?;
        assert!(
            !ok.summary.is_empty(),
            "job {} returned empty summary",
            spec.name
        );
        if is_startup {
            startup_count += 1;
            let mut asked = internet.asked();
            let asked = asked.split_off(asked_before.min(asked.len()));
            assert!(
                asked.is_empty(),
                "run_on_startup job {} called out to the internet: {asked:?}",
                spec.name
            );
        }
        executed += 1;
    }

    assert_eq!(
        executed,
        CORE_JOB_COUNT - REPLACED_BY_DOMAIN_INCIDENTS.len() - RUN_BY_A_DOMAIN_CRATE.len()
    );
    // The catalog's other two start-up jobs are domain crates' (`RUN_BY_A_DOMAIN_CRATE`):
    // `CoreSSL:EnsurePrimaryHostCertificate` orders `HOST`'s certificate and is
    // `ou_domain_core`'s, and `TelemetryException:MergeBackExceptionsSplitByFailedLookups`
    // merges back what a failed lookup split and is `ou_telemetry_jobs`'.
    assert_eq!(startup_count, 6);
    Ok(())
}
