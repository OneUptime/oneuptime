//! A grouping rule that pages for its episode instead of each alert (`suppressAlertNotifications`,
//! #16916), over a real PostgreSQL: an alert is created through the service every write runs
//! through, and its follow-up job is taken from the queue as the worker takes it. The alert's own
//! on-call policy never runs and its feed says which rule skipped it; without the setting it runs
//! exactly once.

use super::cut_creates_pg::service_on;
use super::failed_starts_pg::looking_away_first;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::policy_runs::run_starter::RunStarterRelay;
use ou_domain_incidents::record_on_call::FollowUpPaging;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_testkit::TestPgDatabase;
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, NoopBootMigrationHooks,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{
    register_queue_consumers, ExecutorDeps, JobProcessOutcome, PgQueueBackend, WorkerConfig,
    WorkerRuntime,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::future::Future;
use std::sync::Arc;
use uuid::Uuid;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// What a server worker's thread has: a create runs hooks that create more inside them.
pub(super) const DEEP_HOOKS_STACK_BYTES: usize = 2 * 1024 * 1024;

const RULE_NAME: &str = "Checkout *storm*";

pub(super) fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_HOOKS_STACK_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(test())
        })?
        .join();
    joined.map_err(|_| "the test's thread panicked")?
}

/// A project whose rule groups every alert into one episode, an on-call policy the alerts of it
/// name themselves and another that the rule gives to its episode, and the worker that takes the
/// follow-up jobs.
struct Grouped {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    worker: WorkerRuntime,
    project: Uuid,
    severity: Uuid,
    alert_policy: Uuid,
    episode_policy: Uuid,
}

impl Grouped {
    async fn new(is_quiet: bool) -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let queue = Arc::new(PgQueueBackend::new(pool.clone()));
        queue.ensure_schema().await?;
        let [project, severity, rule, alert_policy, episode_policy] =
            std::array::from_fn(|_| Uuid::new_v4());
        for (sql, ids) in [
            (
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ($1, 1, 'Acme', 'acme')"#,
                vec![project],
            ),
            (
                r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
                   VALUES ($1, 1, $2, 'Created', '#ff0000', 1, TRUE)"#,
                vec![Uuid::new_v4(), project],
            ),
            (
                r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
                vec![severity, project],
            ),
            (
                r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
                   VALUES ($1, 1, $2, 'Checkout team', 'checkout-team')"#,
                vec![alert_policy, project],
            ),
            (
                r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
                   VALUES ($1, 1, $2, 'Storm team', 'storm-team')"#,
                vec![episode_policy, project],
            ),
        ] {
            let mut query = sqlx::query(sql);
            for id in ids {
                query = query.bind(id);
            }
            query.execute(&pool).await?;
        }
        sqlx::query(
            r#"INSERT INTO "AlertGroupingRule" ("_id", "version", "projectId", "name", "priority",
                   "isEnabled", "enableTimeWindow", "timeWindowMinutes", "suppressAlertNotifications")
               VALUES ($1, 1, $2, $3, 1, TRUE, TRUE, 30, $4)"#,
        )
        .bind(rule)
        .bind(project)
        .bind(RULE_NAME)
        .bind(is_quiet)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertGroupingRuleOnCallDutyPolicy" ("alertGroupingRuleId", "onCallDutyPolicyId")
               VALUES ($1, $2)"#,
        )
        .bind(rule)
        .bind(episode_policy)
        .execute(&pool)
        .await?;

        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(pool.clone()),
        )?;
        register_model_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
        )?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        let worker = worker(&pool, &service, queue, RunStarterRelay::default()).await?;
        Ok(Some(Self {
            _db: db,
            pool,
            service,
            worker,
            project,
            severity,
            alert_policy,
            episode_policy,
        }))
    }

    /// Creates an alert with its own on-call policy, as the Dashboard and the API do.
    async fn alert(&self) -> TestResult<Uuid> {
        self.alert_through(&self.service).await
    }

    async fn alert_through(&self, service: &PgService) -> TestResult<Uuid> {
        let data = json!({
            "projectId": self.project,
            "title": "Checkout is slow",
            "alertSeverityId": self.severity,
            "onCallDutyPolicies": [{ "_id": self.alert_policy }],
        });
        let created = service
            .create(
                find_table("Alert").ok_or("no table")?,
                data.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("no id")?)?)
    }

    /// Runs every follow-up job that is due, and those that wait for what a rule adds to an episode
    /// next, each to a good end: their names.
    async fn follow_up(&self) -> TestResult<Vec<String>> {
        let mut ran = Vec::new();
        loop {
            sqlx::raw_sql(
                r#"UPDATE "ou_jobs" SET "available_at" = NOW()
                   WHERE "status" = 'queued' AND "payload"->>'jobName' = 'EpisodeMembersAddedPost'"#,
            )
            .execute(&self.pool)
            .await?;
            let outcome = self
                .worker
                .process_next_job(QueueName::RecordCreatedFollowUp)
                .await
                .map_err(|err| err.to_string())?;
            match outcome {
                None => break,
                Some(JobProcessOutcome::OneOff {
                    job_name,
                    succeeded: true,
                    ..
                }) => ran.push(job_name),
                Some(outcome) => return Err(format!("{outcome:?}").into()),
            }
        }
        ran.sort();
        Ok(ran)
    }

    /// Queues the follow-up job of an alert whose create ended before it said it was done.
    async fn queue_unfinished(&self, alert: Uuid) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status")
               VALUES ('RecordCreatedFollowUp', $1, 'queued')"#,
        )
        .bind(json!({
            "jobName": "RecordCreatedFollowUp",
            "data": { "recordType": "Alert", "recordId": alert },
        }))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The on-call policies that ran for the alert, and those that ran for its episode.
    async fn paged(&self, alert: Uuid) -> TestResult<(Vec<Uuid>, Vec<Uuid>)> {
        let of_alert = sqlx::query_scalar(
            r#"SELECT "onCallDutyPolicyId" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByAlertId" = $1"#,
        )
        .bind(alert)
        .fetch_all(&self.pool)
        .await?;
        let of_episode = sqlx::query_scalar(
            r#"SELECT run."onCallDutyPolicyId" FROM "OnCallDutyPolicyExecutionLog" run
               JOIN "AlertEpisodeMember" member ON member."alertEpisodeId" = run."triggeredByAlertEpisodeId"
               WHERE member."alertId" = $1"#,
        )
        .bind(alert)
        .fetch_all(&self.pool)
        .await?;
        Ok((of_alert, of_episode))
    }

    /// What the alert's feed says of the pages that were skipped.
    async fn skipped(&self, alert: Uuid) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "AlertFeed"
               WHERE "alertId" = $1 AND "feedInfoInMarkdown" LIKE '%suppressed%'"#,
        )
        .bind(alert)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn has_started(&self, alert: Uuid) -> TestResult<bool> {
        Ok(sqlx::query_scalar(
            r#"SELECT "onCallPoliciesStartedAt" IS NOT NULL FROM "Alert" WHERE "_id" = $1"#,
        )
        .bind(alert)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// The worker that takes the follow-up jobs of `pool`, as the server runs it. `run_starter` pages
/// the runs that a change of a record starts.
pub(super) async fn worker(
    pool: &PgPool,
    service: &Arc<PgService>,
    queue: Arc<PgQueueBackend>,
    run_starter: RunStarterRelay,
) -> TestResult<WorkerRuntime> {
    worker_with(pool, service, queue, run_starter, |deps| deps).await
}

/// [`worker`], whose jobs are given what `adjust` makes of what the others have.
pub(super) async fn worker_with(
    pool: &PgPool,
    service: &Arc<PgService>,
    queue: Arc<PgQueueBackend>,
    run_starter: RunStarterRelay,
    adjust: impl FnOnce(ExecutorDeps) -> ExecutorDeps,
) -> TestResult<WorkerRuntime> {
    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let worker = WorkerRuntime::new(
        WorkerConfig::from_env(&env),
        queue,
        Arc::new(InMemoryCronLeaseStore::new()),
        cache.clone(),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    );
    worker
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await
        .map_err(|err| err.to_string())?;
    let run_feed = OnCallRunFeedRelay::default();
    run_feed.fill(Arc::new(PagingFeed::new(
        pool.clone(),
        Arc::clone(service),
        DashboardUrl::default(),
    )));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(service), cache)
        .with_env(env)
        .with_on_call_policy_starter(Arc::new(
            FollowUpPaging::new(
                pool.clone(),
                Arc::clone(service),
                RecordFeeds::default(),
                run_feed,
            )
            .with_run_starter(run_starter),
        ));
    register_queue_consumers(&worker, &adjust(deps));
    Ok(worker)
}

/// What follows an alert that a rule groups: the entry that it joined its episode, and what is
/// left to do for the two new records.
const GROUPED_JOBS: [&str; 3] = [
    "EpisodeMembersAddedPost",
    "RecordCreatedFollowUp",
    "RecordCreatedFollowUp",
];

const SKIPPED: &str = "🔕 **Alert notifications suppressed:** On-call paging and individual alert \
                       notifications were skipped because grouping rule **Checkout \\*storm\\*** \
                       grouped this alert into an episode.";

#[test]
fn an_alert_its_rule_keeps_quiet_pages_only_for_its_episode() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(grouped) = Grouped::new(true).await? else {
            return Ok(());
        };
        let alert = grouped.alert().await?;
        assert_eq!(grouped.follow_up().await?, GROUPED_JOBS);

        let (of_alert, of_episode) = grouped.paged(alert).await?;
        assert_eq!(of_alert, Vec::<Uuid>::new());
        assert_eq!(of_episode, [grouped.episode_policy]);
        assert_eq!(grouped.skipped(alert).await?, [SKIPPED]);
        // Nothing starts its policies later: a monitor pages for a record of its own that has
        // none started.
        assert!(grouped.has_started(alert).await?);
        Ok(())
    })
}

#[test]
fn an_alert_grouped_without_the_setting_pages_once_for_itself() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(grouped) = Grouped::new(false).await? else {
            return Ok(());
        };
        let alert = grouped.alert().await?;
        assert_eq!(grouped.follow_up().await?, GROUPED_JOBS);
        grouped.queue_unfinished(alert).await?;
        assert_eq!(grouped.follow_up().await?, ["RecordCreatedFollowUp"]);

        let (of_alert, of_episode) = grouped.paged(alert).await?;
        assert_eq!(of_alert, [grouped.alert_policy]);
        assert_eq!(of_episode, [grouped.episode_policy]);
        assert_eq!(grouped.skipped(alert).await?, Vec::<String>::new());
        Ok(())
    })
}

/// The rules could not be read when it was created, so its own policy ran: grouped a moment later,
/// its feed does not say that nobody was paged for it.
#[test]
fn an_alert_that_paged_before_its_rule_was_read_is_not_said_to_be_quiet() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(grouped) = Grouped::new(true).await? else {
            return Ok(());
        };
        sqlx::raw_sql(r#"CREATE SCHEMA away; CREATE TABLE away."AlertGroupingRule" ()"#)
            .execute(&grouped.pool)
            .await?;
        let failing = service_on(&looking_away_first(&grouped.pool))?;
        let alert = grouped.alert_through(&failing).await?;
        let (of_alert, _) = grouped.paged(alert).await?;
        assert_eq!(of_alert, [grouped.alert_policy]);

        sqlx::raw_sql(
            r#"DROP TABLE away."AlertGroupingRule";
               UPDATE "ou_jobs" SET "available_at" = NOW()"#,
        )
        .execute(&grouped.pool)
        .await?;
        assert_eq!(grouped.follow_up().await?, GROUPED_JOBS);
        let (of_alert, of_episode) = grouped.paged(alert).await?;
        assert_eq!(of_alert, [grouped.alert_policy]);
        assert_eq!(of_episode, [grouped.episode_policy]);
        assert_eq!(grouped.skipped(alert).await?, Vec::<String>::new());
        Ok(())
    })
}

#[test]
fn a_job_that_takes_over_an_alert_reads_that_its_rule_keeps_it_quiet() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(grouped) = Grouped::new(true).await? else {
            return Ok(());
        };
        let alert = grouped.alert().await?;
        grouped.follow_up().await?;
        // The create ended once the alert was in its episode, before it came to the pages.
        sqlx::query(r#"DELETE FROM "AlertFeed" WHERE "alertId" = $1"#)
            .bind(alert)
            .execute(&grouped.pool)
            .await?;
        sqlx::query(r#"UPDATE "Alert" SET "onCallPoliciesStartedAt" = NULL WHERE "_id" = $1"#)
            .bind(alert)
            .execute(&grouped.pool)
            .await?;
        for _ in 0..2 {
            grouped.queue_unfinished(alert).await?;
            assert_eq!(grouped.follow_up().await?, ["RecordCreatedFollowUp"]);

            let (of_alert, _) = grouped.paged(alert).await?;
            assert_eq!(of_alert, Vec::<Uuid>::new());
            assert_eq!(grouped.skipped(alert).await?, [SKIPPED]);
            assert!(grouped.has_started(alert).await?);
        }

        // Started, and ended before it wrote why nobody was paged: the next run writes it.
        sqlx::query(r#"DELETE FROM "AlertFeed" WHERE "alertId" = $1"#)
            .bind(alert)
            .execute(&grouped.pool)
            .await?;
        grouped.queue_unfinished(alert).await?;
        assert_eq!(grouped.follow_up().await?, ["RecordCreatedFollowUp"]);
        assert_eq!(grouped.skipped(alert).await?, [SKIPPED]);
        Ok(())
    })
}
