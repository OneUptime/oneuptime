//! A workflow's owners are told when it starts failing and when it works again (#14848): once each
//! time, by the runs that say how it does.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::test_mail::TestMail;
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::executors::workflow_failing::{
    WORKFLOW_FAILING_NOTICE_JOB_NAME, WORKS_AGAIN_AFTER,
};
use ou_workers::testing::{run_owed_notices, seed, seed_project};
use ou_workers::{register_executors, ExecutorDeps};
use ou_workflow::types::ExecuteWorkflowRequest;
use ou_workflow::{
    InMemoryWorkflowQueue, PgWorkflowStore, RecordingIntegrationBackend, TimeoutJobsSweeper,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::workflow_store::{built_step, engine_of, start_of, SECRET};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A project that Ada and Ben own, its workflow Nightly export, which starts by itself, and the
/// mail server its owners' emails go through.
struct Site {
    _database: TestPgDatabase,
    pool: PgPool,
    store: PgWorkflowStore,
    project: Uuid,
    workflow: Uuid,
    mail: TestMail,
    jobs: DomainExecutorRegistry,
}

/// A step that goes well, and one no server knows.
fn graph(works: bool) -> Value {
    let step = if works {
        built_step("export", "log", json!({ "value": "exported" }))
    } else {
        built_step("export", "no-such-step", json!({}))
    };
    json!({
        "nodes": [built_step("start", "manual", json!({})), step],
        "edges": [{ "source": "start", "sourceHandle": "success", "target": "export" }],
    })
}

impl Site {
    async fn start() -> TestResult<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let config = PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = Arc::new(PgService::new(executor, config));
        let store = PgWorkflowStore::new(pool.clone(), Arc::clone(&service), SECRET, None);
        let (project, _) = seed_project(&pool, &["ada", "ben"]).await?;
        let workflow = json!({
            "name": "Nightly export", "isEnabled": true, "isArchived": false, "graph": graph(false),
        });
        let workflow = seed(&pool, project, "Workflow", workflow).await?;
        let mail = TestMail::default();
        let cache = Arc::new(LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache)
            .with_mail_service(mail.service(service));
        let mut jobs = DomainExecutorRegistry::ported_only();
        register_executors(&mut jobs, &deps);
        Ok(Some(Self {
            _database: database,
            pool,
            store,
            project,
            workflow,
            mail,
            jobs,
        }))
    }

    /// Somebody of the project who owns nothing in it yet: `{name}@example.com`.
    async fn member(&self, name: &str) -> TestResult<Uuid> {
        let email = format!("{name}@example.com");
        let person = json!({ "name": name, "email": email, "isEmailVerified": true });
        let person = seed(&self.pool, self.project, "User", person).await?;
        let address = json!({ "userId": person, "email": email, "isVerified": true });
        seed(&self.pool, self.project, "UserEmail", address).await?;
        let team = seed(&self.pool, self.project, "Team", json!({ "name": name })).await?;
        let member = json!({ "teamId": team, "userId": person, "hasAcceptedInvitation": true });
        seed(&self.pool, self.project, "TeamMember", member).await?;
        Ok(person)
    }

    /// Has the next runs of the workflow go well, or fail.
    async fn is_to_work(&self, works: bool) -> TestResult {
        sqlx::query(r#"UPDATE "Workflow" SET "graph" = $2 WHERE "_id" = $1"#)
            .bind(self.workflow)
            .bind(graph(works))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Runs the workflow, as its trigger does but for `with`.
    async fn runs(&self, with: impl FnOnce(&mut ExecuteWorkflowRequest)) -> TestResult<String> {
        let mut request = start_of(&self.workflow.to_string(), json!({}));
        with(&mut request);
        let engine = engine_of(
            self.store.clone(),
            &Arc::new(InMemoryWorkflowQueue::default()),
            Arc::new(RecordingIntegrationBackend::default()),
        );
        Ok(engine.execute(request).await?.id)
    }

    /// Since when the workflow is failing, and since when it works again.
    async fn standing(&self) -> TestResult<(Option<DateTime<Utc>>, Option<DateTime<Utc>>)> {
        let standing = sqlx::query_as(
            r#"SELECT "failingSince", "workedAgainAt" FROM "Workflow" WHERE "_id" = $1"#,
        );
        Ok(standing.bind(self.workflow).fetch_one(&self.pool).await?)
    }

    /// How long from now each notice that is owed waits, in minutes.
    async fn owed(&self) -> TestResult<Vec<i64>> {
        let waits = sqlx::query_scalar(
            r#"SELECT ROUND(EXTRACT(EPOCH FROM "available_at" - now()) / 60)::int8 FROM "ou_jobs"
               WHERE "payload" ->> 'jobName' = $1 AND "status" = 'queued' ORDER BY "id""#,
        );
        let waits = waits.bind(WORKFLOW_FAILING_NOTICE_JOB_NAME);
        Ok(waits.fetch_all(&self.pool).await?)
    }

    /// Does what the workers do for the notices that are owed, and says whom each email is to since
    /// the last time: "ada: [Workflow Failing] Nightly export".
    async fn told(&self) -> TestResult<Vec<String>> {
        let before = self.mail.taken().len();
        let failed = run_owed_notices(&self.jobs, &self.pool).await?;
        assert!(failed.is_empty(), "{failed:?}");
        let taken = self.mail.taken().into_iter().skip(before);
        let mut told: Vec<String> = taken
            .map(|(to, subject)| format!("{}: {subject}", to.replace("@example.com", "")))
            .collect();
        told.sort_unstable();
        Ok(told)
    }

    /// An hour goes by without a run.
    async fn an_hour_later(&self) -> TestResult {
        let hour = Duration::from_std(WORKS_AGAIN_AFTER)?;
        sqlx::query(
            r#"UPDATE "Workflow" SET "failingSince" = "failingSince" - $2,
                   "workedAgainAt" = "workedAgainAt" - $2 WHERE "_id" = $1"#,
        )
        .bind(self.workflow)
        .bind(hour)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

const FAILING: &str = "[Workflow Failing] Nightly export";
const WORKS_AGAIN: &str = "[Workflow Works Again] Nightly export";

#[tokio::test]
async fn its_owners_are_told_once_that_it_fails_and_once_that_it_works_again() -> TestResult {
    let Some(site) = Site::start().await? else {
        return Ok(());
    };
    let cleo = site.member("cleo").await?;
    let owner = json!({ "workflowId": site.workflow, "userId": cleo });
    seed(&site.pool, site.project, "WorkflowOwnerUser", owner).await?;
    site.member("dan").await?;

    let run = site.runs(|_| ()).await?;
    let (failing_since, _) = site.standing().await?;
    // A workflow keeps it to the millisecond.
    let ended: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT date_trunc('milliseconds', "completedAt") FROM "WorkflowLog"
           WHERE "_id" = $1::uuid"#,
    )
    .bind(&run)
    .fetch_one(&site.pool)
    .await?;
    assert_eq!(failing_since, ended);
    assert!(failing_since.is_some());
    assert_eq!(site.owed().await?, [0]);
    assert_eq!(site.told().await?, [format!("cleo: {FAILING}")]);
    let email = site.mail.bodies().pop().ok_or("no email")?;
    let link = format!(
        "/dashboard/{}/workflows/{}/logs",
        site.project, site.workflow
    );
    for part in ["Nightly export", "Acme", "no-such-step", link.as_str()] {
        assert!(email.contains(part), "{part}: {email}");
    }

    // It goes on failing: they know.
    site.runs(|_| ()).await?;
    assert_eq!(site.standing().await?.0, failing_since);
    assert!(site.told().await?.is_empty());

    // It works again, and an hour later it still does.
    site.is_to_work(true).await?;
    site.runs(|_| ()).await?;
    let (failing_since, worked_again_at) = site.standing().await?;
    assert_eq!(failing_since, None);
    assert!(worked_again_at.is_some());
    assert_eq!(site.owed().await?, [60]);
    site.runs(|_| ()).await?;
    assert_eq!(site.standing().await?.1, worked_again_at);
    assert_eq!(site.told().await?, [format!("cleo: {WORKS_AGAIN}")]);
    assert_eq!(site.standing().await?, (None, None));

    // The next time it fails is another time.
    site.is_to_work(false).await?;
    site.runs(|_| ()).await?;
    assert_eq!(site.told().await?, [format!("cleo: {FAILING}")]);
    Ok(())
}

#[tokio::test]
async fn one_that_fails_now_and_then_is_told_of_once() -> TestResult {
    let Some(site) = Site::start().await? else {
        return Ok(());
    };
    site.runs(|_| ()).await?;
    // Nobody owns it: the project's owners are told.
    let of_failing = [format!("ada: {FAILING}"), format!("ben: {FAILING}")];
    assert_eq!(site.told().await?, of_failing);

    // It went well once and failed again within the hour: neither is told.
    site.is_to_work(true).await?;
    site.runs(|_| ()).await?;
    site.is_to_work(false).await?;
    site.runs(|_| ()).await?;
    let (failing_since, worked_again_at) = site.standing().await?;
    assert!(failing_since.is_some());
    assert_eq!(worked_again_at, None);
    assert!(site.told().await?.is_empty());

    // It went well, and more than an hour later it fails, before anybody was told that it worked
    // again: that it fails is told, and no more that it worked.
    site.is_to_work(true).await?;
    site.runs(|_| ()).await?;
    site.an_hour_later().await?;
    site.is_to_work(false).await?;
    site.runs(|_| ()).await?;
    assert_eq!(site.told().await?, of_failing);
    Ok(())
}

#[tokio::test]
async fn a_run_that_does_not_say_how_it_does_tells_nobody() -> TestResult {
    let Some(site) = Site::start().await? else {
        return Ok(());
    };
    let somebody = site.member("cleo").await?.to_string();
    // Whoever starts it by hand sees that it failed, and the others try it out.
    site.runs(|run| run.started_by_user_id = Some(somebody.clone()))
        .await?;
    site.runs(|run| run.is_dry_run = true).await?;
    site.runs(|run| run.run_only_component_id = Some("export".to_string()))
        .await?;
    assert_eq!(site.standing().await?, (None, None));
    assert!(site.owed().await?.is_empty());

    // That it goes well by hand does say that it works again.
    site.runs(|_| ()).await?;
    assert_eq!(site.told().await?.len(), 2);
    site.is_to_work(true).await?;
    site.runs(|run| run.is_dry_run = true).await?;
    assert!(site.standing().await?.0.is_some());
    site.runs(|run| run.started_by_user_id = Some(somebody))
        .await?;
    assert_eq!(site.standing().await?.0, None);
    let works_again = [format!("ada: {WORKS_AGAIN}"), format!("ben: {WORKS_AGAIN}")];
    assert_eq!(site.told().await?, works_again);
    Ok(())
}

#[tokio::test]
async fn a_run_that_is_ended_because_its_time_is_over_counts() -> TestResult {
    let Some(site) = Site::start().await? else {
        return Ok(());
    };
    let long_ago = Utc::now() - Duration::days(1);
    let mut lost = json!({
        "workflowId": site.workflow, "workflowStatus": "Running", "logs": "",
        "startedAt": long_ago, "createdAt": long_ago, "updatedAt": long_ago,
        "stepTrace": { "isDryRun": true, "steps": [] },
    });
    seed(&site.pool, site.project, "WorkflowLog", lost.clone()).await?;
    let sweeper = TimeoutJobsSweeper::default();
    let swept = sweeper.run_once(&site.store, Utc::now()).await?;
    assert_eq!(swept.running_timed_out, 1);
    assert_eq!(site.standing().await?, (None, None));

    lost["stepTrace"] = json!({ "steps": [] });
    seed(&site.pool, site.project, "WorkflowLog", lost).await?;
    let swept = sweeper.run_once(&site.store, Utc::now()).await?;
    assert_eq!(swept.running_timed_out, 1);
    assert!(site.standing().await?.0.is_some());
    assert_eq!(site.told().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn nobody_is_told_of_a_workflow_that_never_runs_again() -> TestResult {
    for gone in [r#""isArchived" = TRUE"#, r#""deletedAt" = now()"#] {
        let Some(site) = Site::start().await? else {
            return Ok(());
        };
        site.runs(|_| ()).await?;
        let sql = format!(r#"UPDATE "Workflow" SET {gone} WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(site.workflow)
            .execute(&site.pool)
            .await?;
        assert!(site.told().await?.is_empty(), "{gone}");
    }
    Ok(())
}

#[tokio::test]
async fn who_turned_it_off_is_not_told() -> TestResult {
    let Some(site) = Site::start().await? else {
        return Ok(());
    };
    let ada: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "User" WHERE "name" = 'ada'"#)
        .fetch_one(&site.pool)
        .await?;
    let off = json!({
        "userId": ada, "alertByEmail": false,
        "eventType": ou_workers::executors::workflow_failing::EVENT_WORKFLOW_FAILING_OWNER,
    });
    seed(&site.pool, site.project, "UserNotificationSetting", off).await?;
    site.runs(|_| ()).await?;
    assert_eq!(site.told().await?, [format!("ben: {FAILING}")]);
    Ok(())
}
