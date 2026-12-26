//! `TeamMember:SyncSubscriptionSeats` and `ActiveMonitoring:ReportUsage` (#14512): each run is
//! for the one project whose change queued it - read from the job the billing hooks queue, as
//! Node's jobs read `job.data.projectId` - and tells Stripe about that project only. A run whose
//! Stripe call fails fails, so the queue tries it again; a job that does not say which project
//! it is for is dropped, as Node dropped it, never run for every project.
//!
//! `PaymentProvider:EndSubscriptions` (#17775) ends the card subscriptions a project has let go of.

#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[path = "support/logged.rs"]
mod logged;
#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use chrono::Utc;
use fake_marketplace::FakeMarketplace;
use logged::Logged;
use ou_billing::{
    BillingProvider, BillingService, BillingSettings, ProductType, SubscriptionPlans,
};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{
    find_table, AccessChangeRelay, CreateBy, DbError, DeleteBy, InteractionProps,
    PermissionRefreshRelay, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::hooks::{register_model_hooks_with_billing, ProjectBillingConfig};
use ou_ee::billing::StripeBillingProvider;
use ou_ee::billing_hooks::{
    register_billing_model_hooks, BillingHookRuntime, BillingHookRuntimeCell,
    ACTIVE_MONITOR_USAGE_REPORT_JOB, MONITOR_TABLE, PROJECT_TABLE, TEAM_MEMBER_SEAT_SYNC_JOB,
    TEAM_MEMBER_TABLE,
};
use ou_ee::cloud_marketplace_adapters::MarketplacePurchaseFacts;
use ou_ee::license::{LicenseProvider, TrustedLicenseKeyRing};
use ou_ee::marketplace::{
    CloudMarketplaceKind, CompleteClaimError, LinkTarget, PgMarketplaceStore, PurchaseLink,
};
use ou_ee::pg_billing::{EnterpriseBillingProvider, END_SUBSCRIPTIONS_JOB};
use ou_ee::pg_governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::pg_license::PgLicenseStore;
use ou_ee::plan_change_notices::{OperatorSlack, SubscriptionNotices};
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_jobs::{ClaimedJob, PgJobQueue};
use ou_notifications::slack::SlackClient;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use stripe::{refusal, reply, MockStripe};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PLANS: [(&str, &str); 2] = [
    (
        "SUBSCRIPTION_PLAN_FREE",
        "Free,price_free_m,price_free_y,0,0,1,0",
    ),
    (
        "SUBSCRIPTION_PLAN_GROWTH",
        "Growth,price_growth_m,price_growth_y,22,220,2,14",
    ),
];

/// A project on the Growth plan with a seat subscription and a metered one.
async fn insert_paid_project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let short = &id.simple().to_string()[..8];
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "paymentProviderCustomerId", "paymentProviderPlanId",
            "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
            "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
            "paymentProviderSubscriptionSeats")
           VALUES ($1, 1, $2, $3, $4, 'price_growth_m', $5, $6, 'active', 'active', 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("slug-{}", id.simple()))
    .bind(format!("cus_{short}"))
    .bind(format!("sub_{short}"))
    .bind(format!("sub_{short}_metered"))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_member(
    pool: &PgPool,
    project_id: Uuid,
    team_id: Uuid,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_user(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, $2, $3)"#)
        .bind(id)
        .bind(format!("{}@seats.test", id.simple()))
        .bind(format!("u-{}", id.simple()))
        .execute(pool)
        .await?;
    Ok(id)
}

async fn insert_team(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Team', $3)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("t-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_monitor(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', true, 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("op-{}", status_id.simple()))
    .execute(pool)
    .await?;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'API monitor', $3, 'API', $4)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("m-{}", id.simple()))
    .bind(status_id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The service the API writes through, with the billing hooks on, as the server registers them.
fn billing_service(pool: &PgPool, stripe: Arc<dyn BillingProvider>) -> PgService {
    let runtime = BillingHookRuntime {
        is_billing_enabled: true,
        provider: Some(stripe),
        cache: None,
        semaphore: Arc::new(Semaphore::in_process()),
        plans: ou_billing::SubscriptionPlans::from_env(PLANS),
        ..BillingHookRuntime::default()
    };
    service_with(pool, runtime)
}

/// The records on `pool`, with the billing hooks as `runtime` has them.
fn service_with(pool: &PgPool, runtime: BillingHookRuntime) -> PgService {
    let runtime = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        pool: Some(pool.clone()),
        ..runtime
    }));
    let mut hooks = PgHookRegistry::new();
    let _ = register_billing_model_hooks(&mut hooks, runtime);
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )
}

/// The Enterprise worker's executor, with billing on and `stripe` as its payment provider.
fn executor(
    pool: &PgPool,
    stripe: Option<Arc<dyn BillingProvider>>,
) -> Result<EnterpriseJobExecutor, Box<dyn std::error::Error>> {
    executor_telling(pool, stripe, SubscriptionNotices::default())
}

/// [`executor`], whose `notices` hear of subscriptions.
fn executor_telling(
    pool: &PgPool,
    stripe: Option<Arc<dyn BillingProvider>>,
    notices: SubscriptionNotices,
) -> Result<EnterpriseJobExecutor, Box<dyn std::error::Error>> {
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let license = Arc::new(LicenseProvider::new(
        Arc::new(PgLicenseStore::new(pool.clone())),
        TrustedLicenseKeyRing::default(),
    ));
    let mut env: Vec<(&str, &str)> = vec![
        ("BILLING_ENABLED", "true"),
        ("BILLING_PRIVATE_KEY", "sk_test_seats"),
    ];
    env.extend(PLANS);
    let ctx = EnterpriseJobContext::new(
        pool.clone(),
        None,
        EnvSource::from_pairs(env),
        Arc::clone(&license),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(
            pool.clone(),
            ch.clone(),
            license,
            false,
        )),
        Arc::new(PgGovernanceStore::new(pool.clone(), ch, None)),
        stripe,
    );
    Ok(EnterpriseJobExecutor::new(Arc::new(ctx.telling(notices))))
}

/// What the hooks queued for `job_name`, as the worker claims it.
async fn queued_payloads(pool: &PgPool, job_name: &str) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT payload FROM ou_jobs WHERE payload->>'jobName' = $1 ORDER BY id"#)
        .bind(job_name)
        .fetch_all(pool)
        .await
}

async fn run(
    executor: &EnterpriseJobExecutor,
    job_name: &str,
    payload: Value,
) -> Result<JobExecutionResult, HandlerError> {
    run_try(executor, job_name, payload, (1, 1)).await
}

/// One try of a job, of as many as it has in all.
async fn run_try(
    executor: &EnterpriseJobExecutor,
    job_name: &str,
    payload: Value,
    (attempt, tries): (i32, i32),
) -> Result<JobExecutionResult, HandlerError> {
    let spec = enterprise_job_catalog()
        .iter()
        .find(|spec| spec.name == job_name)
        .ok_or_else(|| HandlerError::Failed(format!("no job {job_name}")))?;
    let ctx = WorkerJobContext::new(job_name, spec.queue, payload, JobDeadline::none())
        .with_attempt(attempt, tries);
    executor.execute(spec, &ctx).await
}

/// The one queued job that ends subscriptions: what it is told, how many tries it has, and how
/// many seconds it is held.
async fn the_ending_job(pool: &PgPool) -> Result<(Value, i32, f64), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "payload", "max_attempts",
                  EXTRACT(EPOCH FROM "available_at" - "created_at")::float8
           FROM "ou_jobs" WHERE "payload"->>'jobName' = $1"#,
    )
    .bind(END_SUBSCRIPTIONS_JOB)
    .fetch_one(pool)
    .await
}

/// The plan's subscription and the metered one of a project of [`insert_paid_project`].
fn subscriptions_of(project: Uuid) -> [String; 2] {
    let plan = format!("sub_{}", &project.simple().to_string()[..8]);
    let metered = format!("{plan}_metered");
    [plan, metered]
}

async fn seats_of(pool: &PgPool, project_id: Uuid) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "paymentProviderSubscriptionSeats" FROM "Project" WHERE _id = $1"#)
        .bind(project_id)
        .fetch_one(pool)
        .await
}

fn subscription(id: &str, item: &str, price: &str, quantity: u64) -> Value {
    json!({
        "id": id,
        "customer": format!("cus_{}", id.trim_start_matches("sub_")),
        "status": "active",
        "items": { "data": [{ "id": item, "price": { "id": price }, "quantity": quantity }] }
    })
}

#[tokio::test]
async fn a_membership_change_syncs_the_seats_of_its_own_project_and_no_other() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    // Two paid projects, each with its owner: one seat each, as Stripe holds them.
    let joined = insert_paid_project(&pool, "Joined").await?;
    let other = insert_paid_project(&pool, "Other").await?;
    let joined_team = insert_team(&pool, joined).await?;
    let other_team = insert_team(&pool, other).await?;
    let owner = insert_user(&pool).await?;
    let other_owner = insert_user(&pool).await?;
    insert_member(&pool, joined, joined_team, owner).await?;
    insert_member(&pool, other, other_team, other_owner).await?;
    let joined_sub = format!("sub_{}", &joined.simple().to_string()[..8]);

    let mock = MockStripe::default();
    let base = mock.serve().await?;
    let stripe: Arc<dyn BillingProvider> =
        Arc::new(StripeBillingProvider::new("sk_test_seats", Some(base))?.with_retry_scale_ms(1));

    // A second person of the project, whom Stripe does not bill yet, is added to another of
    // its teams through the API: the membership hook queues the project's seat sync.
    let second = insert_user(&pool).await?;
    insert_member(&pool, joined, joined_team, second).await?;
    let second_team = insert_team(&pool, joined).await?;
    let svc = billing_service(&pool, Arc::clone(&stripe));
    let tm_table = find_table(TEAM_MEMBER_TABLE).ok_or("no TeamMember table")?;
    let mut data = Map::new();
    data.insert("projectId".into(), json!(joined.to_string()));
    data.insert("teamId".into(), json!(second_team.to_string()));
    data.insert("userId".into(), json!(second.to_string()));
    let mut props = InteractionProps::root();
    props.tenant_id = Some(joined.to_string());
    svc.create(tm_table, data, &props, Vec::new()).await?;
    let queued = queued_payloads(&pool, TEAM_MEMBER_SEAT_SYNC_JOB).await?;
    assert_eq!(queued.len(), 1, "one seat sync is queued: {queued:?}");
    let payload = queued[0].clone();
    assert_eq!(payload["data"]["projectId"], json!(joined.to_string()));

    // The worker runs it: Stripe is told the project's two people, and nothing of the other.
    mock.on(
        &format!("GET /subscriptions/{joined_sub}"),
        vec![reply(
            200,
            subscription(&joined_sub, "si_joined", "price_growth_m", 1),
        )],
    );
    mock.on(
        &format!("POST /subscriptions/{joined_sub}"),
        vec![reply(
            200,
            subscription(&joined_sub, "si_joined", "price_growth_m", 2),
        )],
    );
    let exec = executor(&pool, Some(Arc::clone(&stripe)))?;
    let done = run(&exec, TEAM_MEMBER_SEAT_SYNC_JOB, payload.clone()).await?;
    assert_eq!(done.records_processed, 1);
    let calls = mock.take_calls();
    assert_eq!(
        calls.iter().map(|call| call.route()).collect::<Vec<_>>(),
        vec![
            format!("GET /subscriptions/{joined_sub}"),
            format!("POST /subscriptions/{joined_sub}"),
        ]
    );
    let form = calls[1].form();
    assert!(form.contains(&("items[0][id]".to_string(), "si_joined".to_string())));
    assert!(form.contains(&("items[0][quantity]".to_string(), "2".to_string())));
    assert_eq!(seats_of(&pool, joined).await?, Some(2));
    assert_eq!(seats_of(&pool, other).await?, Some(1));

    // Stripe refuses: the run fails, so the queue tries it again, and the seats are not taken
    // for synced (the fifteen-minute reconciliation finds them too).
    insert_member(&pool, joined, joined_team, insert_user(&pool).await?).await?;
    mock.on(
        &format!("GET /subscriptions/{joined_sub}"),
        vec![reply(
            200,
            subscription(&joined_sub, "si_joined", "price_growth_m", 2),
        )],
    );
    mock.on(
        &format!("POST /subscriptions/{joined_sub}"),
        vec![stripe::refusal(
            400,
            "invalid_request_error",
            None,
            "This subscription cannot be updated.",
        )],
    );
    let failed = run(&exec, TEAM_MEMBER_SEAT_SYNC_JOB, payload.clone()).await;
    assert!(failed.is_err(), "a refused sync fails its run: {failed:?}");
    assert_eq!(seats_of(&pool, joined).await?, None);
    assert_eq!(seats_of(&pool, other).await?, Some(1));
    mock.take_calls();

    // A job that names no project is dropped: no project is synced, Stripe is not called.
    for nameless in [
        json!({ "jobName": TEAM_MEMBER_SEAT_SYNC_JOB, "data": {} }),
        json!({ "jobName": TEAM_MEMBER_SEAT_SYNC_JOB, "data": { "projectId": "not-a-uuid" } }),
        // Where the run used to look for it: not where the hooks put it.
        json!({ "projectId": other.to_string() }),
    ] {
        let dropped = run(&exec, TEAM_MEMBER_SEAT_SYNC_JOB, nameless).await?;
        assert_eq!(dropped.records_processed, 0);
        assert!(dropped.summary.contains("dropped"), "{}", dropped.summary);
    }
    assert!(mock.calls().is_empty(), "{:?}", mock.routes());
    assert_eq!(seats_of(&pool, other).await?, Some(1));

    // With billing off the sync does nothing.
    let off = executor(&pool, None)?;
    let nothing = run(&off, TEAM_MEMBER_SEAT_SYNC_JOB, payload).await?;
    assert_eq!(nothing.records_processed, 0);
    assert!(nothing.summary.contains("billing is not enabled"));
    assert!(mock.calls().is_empty());
    assert_eq!(seats_of(&pool, joined).await?, None);
    Ok(())
}

/// Both jobs count what there is when they run, so a change made while one runs, which may have
/// counted already, is counted by one more after it.
#[tokio::test]
async fn a_change_made_while_its_project_is_counted_is_counted_right_after() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    let project = insert_paid_project(&pool, "Growing").await?;
    let mock = MockStripe::default();
    let base = mock.serve().await?;
    let stripe = StripeBillingProvider::new("sk_test_seats", Some(base))?;
    let svc = billing_service(&pool, Arc::new(stripe));
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project.to_string());
    let everybody = insert_team(&pool, project).await?;
    let somebody_joins_a_team = async || -> TestResult {
        let person = insert_user(&pool).await?;
        insert_member(&pool, project, everybody, person).await?;
        let mut data = Map::new();
        data.insert("projectId".into(), json!(project));
        data.insert("teamId".into(), json!(insert_team(&pool, project).await?));
        data.insert("userId".into(), json!(person));
        let team_member = find_table(TEAM_MEMBER_TABLE).ok_or("no TeamMember table")?;
        svc.create(team_member, data, &props, Vec::new()).await?;
        Ok(())
    };
    let a_monitor_is_archived = async || -> TestResult {
        let monitor = insert_monitor(&pool, project).await?;
        let query = Map::from_iter([("_id".to_string(), json!(monitor))]);
        let data = Map::from_iter([("isArchived".to_string(), json!(true))]);
        let mut update = UpdateBy::new(query, data, props.clone());
        update.limit = 1;
        let monitors = find_table(MONITOR_TABLE).ok_or("no Monitor table")?;
        svc.update_by(monitors, update).await?;
        Ok(())
    };
    let next = async || {
        // Both wait a little before they are due.
        sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = NOW()"#)
            .execute(&pool)
            .await?;
        queue
            .claim_next("Worker", "a-worker", Duration::from_secs(600))
            .await
    };

    // Two people join a team, and two monitors are archived, before a worker comes: it counts once.
    for _ in 0..2 {
        somebody_joins_a_team().await?;
        a_monitor_is_archived().await?;
    }
    let mut running = Vec::new();
    while let Some(job) = next().await? {
        running.push(job);
    }
    let names = |jobs: &[ClaimedJob]| -> Vec<Value> {
        let mut names: Vec<Value> = jobs
            .iter()
            .map(|job| job.payload["jobName"].clone())
            .collect();
        names.sort_by_key(Value::to_string);
        names
    };
    let both = [
        json!(ACTIVE_MONITOR_USAGE_REPORT_JOB),
        json!(TEAM_MEMBER_SEAT_SYNC_JOB),
    ];
    assert_eq!(names(&running), both);

    // While it counts, there is one more of each.
    somebody_joins_a_team().await?;
    a_monitor_is_archived().await?;
    assert!(next().await?.is_none(), "two at a time");
    let mut after = Vec::new();
    for job in &running {
        assert!(queue.ack(job.id, "a-worker").await?);
        after.push(next().await?.ok_or("nothing counts the change")?);
    }
    assert_eq!(names(&after), both);
    assert!(next().await?.is_none());
    Ok(())
}

#[tokio::test]
async fn a_seat_sync_whose_lock_another_holds_fails_its_run() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = insert_paid_project(&pool, "Locked").await?;
    let semaphore = Semaphore::in_process();
    // Held for as long as the test can take on a busy machine: a lease that ran out before the
    // sync asked would let the sync take the lock.
    let held = semaphore
        .lock(LockRequest {
            lock_timeout: Some(Duration::from_secs(600)),
            ..LockRequest::new(
                ou_ee::pg_billing::TEAM_MEMBER_SEAT_SYNC_LOCK_NAMESPACE,
                project.to_string(),
            )
        })
        .await?;
    let mock = MockStripe::default();
    let stripe = StripeBillingProvider::new("sk_test_seats", Some(mock.serve().await?))?
        .with_retry_scale_ms(1);
    let store = ou_ee::pg_billing::PgBillingStore::new(pool.clone());
    let refused = store
        .sync_project_seats_locked(project, Some(&stripe), &semaphore)
        .await;
    let message = refused.err().ok_or("a held lock fails the sync")?;
    assert!(message.contains("their lock was not taken"), "{message}");
    assert!(mock.calls().is_empty());
    assert_eq!(seats_of(&pool, project).await?, Some(1));
    semaphore.release(&held).await?;
    Ok(())
}

#[tokio::test]
async fn a_monitor_change_reports_the_active_monitors_of_its_own_project_and_no_other() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let changed = insert_paid_project(&pool, "Changed").await?;
    let other = insert_paid_project(&pool, "Untouched").await?;
    let first = insert_monitor(&pool, changed).await?;
    insert_monitor(&pool, changed).await?;
    insert_monitor(&pool, other).await?;
    let metered_sub = format!("sub_{}_metered", &changed.simple().to_string()[..8]);

    let mock = MockStripe::default();
    let base = mock.serve().await?;
    let stripe: Arc<dyn BillingProvider> =
        Arc::new(StripeBillingProvider::new("sk_test_seats", Some(base))?.with_retry_scale_ms(1));

    // A monitor of the project is unarchived through the API: the monitor hook queues the
    // project's usage report.
    let svc = billing_service(&pool, Arc::clone(&stripe));
    let mon_table = find_table(MONITOR_TABLE).ok_or("no Monitor table")?;
    let mut query = Map::new();
    query.insert("_id".into(), json!(first.to_string()));
    let mut data = Map::new();
    data.insert("isArchived".into(), json!(false));
    let mut props = InteractionProps::root();
    props.tenant_id = Some(changed.to_string());
    let mut update = UpdateBy::new(query, data, props);
    update.limit = 1;
    svc.update_by(mon_table, update).await?;
    let queued = queued_payloads(&pool, ACTIVE_MONITOR_USAGE_REPORT_JOB).await?;
    assert_eq!(queued.len(), 1, "one usage report is queued: {queued:?}");
    let payload = queued[0].clone();

    // The worker runs it: Stripe gets the project's two active monitors, and nothing of the other.
    let monitor_price = BillingService::new(BillingSettings::new(true, "sk_test_seats", ""), None)
        .metered_plan_price_id(ProductType::ActiveMonitoring)?;
    mock.on(
        &format!("GET /subscriptions/{metered_sub}"),
        vec![reply(
            200,
            json!({
                "id": metered_sub,
                "customer": format!("cus_{}", &changed.simple().to_string()[..8]),
                "status": "active",
                "items": { "data": [{ "id": "si_monitors", "price": { "id": monitor_price } }] }
            }),
        )],
    );
    mock.on(
        "POST /subscription_items/si_monitors/usage_records",
        vec![reply(200, json!({ "id": "ur_monitors" }))],
    );
    let exec = executor(&pool, Some(Arc::clone(&stripe)))?;
    let done = run(&exec, ACTIVE_MONITOR_USAGE_REPORT_JOB, payload.clone()).await?;
    assert_eq!(done.records_processed, 1);
    let calls = mock.take_calls();
    let usage: Vec<_> = calls
        .iter()
        .filter(|call| call.route() == "POST /subscription_items/si_monitors/usage_records")
        .collect();
    assert_eq!(
        usage.len(),
        1,
        "{:?}",
        calls.iter().map(|c| c.route()).collect::<Vec<_>>()
    );
    assert!(usage[0]
        .form()
        .contains(&("quantity".to_string(), "2".to_string())));
    assert!(
        calls
            .iter()
            .all(|call| !call.path.contains(&other.simple().to_string()[..8])),
        "nothing of the other project: {:?}",
        calls.iter().map(|c| c.route()).collect::<Vec<_>>()
    );
    let counts = |project: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<i32>, Option<i32>)>(
                r#"SELECT "currentActiveMonitorsCount", "paymentProviderActiveMonitorsCount"
                   FROM "Project" WHERE _id = $1"#,
            )
            .bind(project)
            .fetch_one(&pool)
            .await
        }
    };
    assert_eq!(counts(changed).await?, (Some(2), Some(2)));
    let (other_current, other_reported) = counts(other).await?;
    assert_ne!(other_current, Some(1), "the other project is not counted");
    assert_ne!(other_reported, Some(1), "nor reported");

    // Stripe fails: the run fails, so the queue tries it again.
    mock.on(
        &format!("GET /subscriptions/{metered_sub}"),
        vec![stripe::refusal(500, "api_error", None, "Stripe is down.")],
    );
    let failed = run(&exec, ACTIVE_MONITOR_USAGE_REPORT_JOB, payload).await;
    assert!(failed.is_err(), "a failed report fails its run: {failed:?}");
    mock.take_calls();

    // A job that names no project is dropped, never run for every project.
    let dropped = run(
        &exec,
        ACTIVE_MONITOR_USAGE_REPORT_JOB,
        json!({ "jobName": ACTIVE_MONITOR_USAGE_REPORT_JOB, "data": {} }),
    )
    .await?;
    assert_eq!(dropped.records_processed, 0);
    assert!(dropped.summary.contains("dropped"));
    assert!(mock.calls().is_empty(), "{:?}", mock.routes());
    let (other_current, _) = counts(other).await?;
    assert_ne!(other_current, Some(1));
    Ok(())
}

/// A new project is subscribed to its plan before it is written. Where it does not come about then,
/// its subscriptions are ended, by a job that was queued as they were made; one that is there keeps
/// them (#18868).
#[tokio::test]
async fn the_subscriptions_of_a_project_that_did_not_come_about_are_ended() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mock = MockStripe::default();
    let stripe = StripeBillingProvider::new("sk_test_seats", Some(mock.serve().await?))?;
    let stripe = Arc::new(stripe.with_retry_scale_ms(1));
    let url = "https://oneuptime.example.com";
    let stripe = EnterpriseBillingProvider::new(stripe, pool.clone(), None, url);
    let stripe: Arc<dyn BillingProvider> = Arc::new(stripe);
    let config = ProjectBillingConfig {
        billing_enabled: true,
        billing_settings: BillingSettings::new(true, "sk_test_seats", ""),
        subscription_plans: SubscriptionPlans::from_env(PLANS),
        billing_provider: Some(Arc::clone(&stripe)),
        ..ProjectBillingConfig::default()
    };
    let mut hooks = PgHookRegistry::new();
    let (permissions, access) = (PermissionRefreshRelay::new(), AccessChangeRelay::new());
    register_model_hooks_with_billing(&mut hooks, permissions, access, config)?;
    let executor_of_writes = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = PgService::new(
        executor_of_writes,
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let worker = executor(&pool, Some(stripe))?;
    let table = find_table(PROJECT_TABLE).ok_or("no Project table")?;
    let ada = insert_user(&pool).await?;
    let create = async |name: &str| {
        let project = [
            ("name", json!(name)),
            ("paymentProviderPlanId", json!("price_growth_m")),
            ("createdByUserId", json!(ada)),
        ];
        let project = project.map(|(column, value)| (column.to_string(), value));
        let create = CreateBy::new(Map::from_iter(project), InteractionProps::root());
        service.create_with(table, create).await.map(|_| ())
    };
    let is_there = async |name: &str| {
        let is_there = r#"SELECT EXISTS (SELECT 1 FROM "Project" WHERE "name" = $1)"#;
        let is_there = sqlx::query_scalar::<_, bool>(is_there).bind(name);
        is_there.fetch_one(&pool).await
    };
    let subscribed = |id: &str| reply(200, json!({ "id": id, "object": "subscription" }));
    let subscribes = "POST /subscriptions";

    // The database refuses one of its teams.
    let refuses = r#"ALTER TABLE "Team" ADD CONSTRAINT "refuses" CHECK ("name" <> 'Members')"#;
    sqlx::query(refuses).execute(&pool).await?;
    mock.on(
        subscribes,
        vec![subscribed("sub_lost"), subscribed("sub_lost_metered")],
    );
    assert!(create("Lost").await.is_err());
    assert!(!is_there("Lost").await?);
    let (payload, tries, held) = the_ending_job(&pool).await?;
    assert_eq!((tries, held), (5, 600.0));
    // Stripe does not end one of them, each of the three times it is asked: the run fails, so the
    // queue tries it again.
    let not_now = vec![refusal(400, "invalid_request_error", None, "Not now."); 3];
    mock.on("DELETE /subscriptions/sub_lost_metered", not_now.clone());
    let failed = run(&worker, END_SUBSCRIPTIONS_JOB, payload.clone()).await;
    let error = failed.err().ok_or("it is still open")?.to_string();
    let open = "are still open after the project could not be created: sub_lost_metered: ";
    assert!(error.contains(open), "{error}");
    mock.take_calls();
    let done = run(&worker, END_SUBSCRIPTIONS_JOB, payload).await?;
    assert_eq!(done.records_processed, 2, "{}", done.summary);
    assert_eq!(
        mock.routes(),
        [
            "DELETE /subscriptions/sub_lost",
            "DELETE /subscriptions/sub_lost_metered"
        ]
    );

    // One that is there names them.
    let takes = r#"ALTER TABLE "Team" DROP CONSTRAINT "refuses";
                   DELETE FROM "ou_jobs""#;
    sqlx::raw_sql(takes).execute(&pool).await?;
    mock.on(
        subscribes,
        vec![subscribed("sub_kept"), subscribed("sub_kept_metered")],
    );
    assert_eq!(create("Kept").await, Ok(()));
    let (payload, ..) = the_ending_job(&pool).await?;
    mock.take_calls();
    let done = run(&worker, END_SUBSCRIPTIONS_JOB, payload).await?;
    assert_eq!(done.records_processed, 0, "{}", done.summary);
    assert!(mock.take_calls().is_empty());

    // Stripe takes the plan and refuses what is metered.
    let no_price = refusal(400, "invalid_request_error", None, "No such price.");
    mock.on(subscribes, vec![subscribed("sub_half"), no_price]);
    let refused = create("Half").await;
    assert_eq!(refused, Err(DbError::BadData("No such price.".to_string())));
    assert!(!is_there("Half").await?);
    let last = mock.take_calls().pop().ok_or("Stripe was not asked")?;
    assert_eq!(last.route(), "DELETE /subscriptions/sub_half");

    // No job can be queued: nothing would end them later. One that Stripe does not end now is
    // named to the people who run the server.
    let refuses = r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "refuses" CHECK (false) NOT VALID"#;
    sqlx::query(refuses).execute(&pool).await?;
    mock.on(
        subscribes,
        vec![subscribed("sub_out"), subscribed("sub_out_metered")],
    );
    mock.on("DELETE /subscriptions/sub_out", not_now);
    let (logged, _guard) = Logged::start();
    let out = create("Out").await;
    assert!(
        matches!(out, Err(DbError::ServiceUnavailable(_))),
        "{out:?}"
    );
    assert!(!is_there("Out").await?);
    let asked = mock.routes();
    let ended = ["sub_out", "sub_out_metered"].map(|id| format!("DELETE /subscriptions/{id}"));
    assert!(asked.ends_with(&ended), "{asked:?}");
    let told = logged.with("has to be cancelled by hand");
    let is_named = |line: &String| line.contains("Subscription sub_out is still open");
    assert!(told.len() == 1 && told.iter().all(is_named), "{told:?}");
    Ok(())
}

/// The server stops as soon as it has deleted a project, and Stripe is down for a day after. The
/// job was queued before the delete, waits for it, and is tried again until both subscriptions
/// have ended. After the last try the people who run the server read which are left. A delete the
/// database refused leaves the project its subscriptions.
#[tokio::test]
async fn a_deleted_projects_subscriptions_end_whatever_happens_to_the_server() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = insert_paid_project(&pool, "Leaving").await?;
    let [plan, metered] = subscriptions_of(project);
    let (mock, slack) = (MockStripe::default(), FakeMarketplace::default());
    let stripe = StripeBillingProvider::new("sk_test_seats", Some(mock.serve().await?))?;
    let stripe: Arc<dyn BillingProvider> = Arc::new(stripe.with_retry_scale_ms(1));
    let operator_slack = OperatorSlack {
        webhook: slack.serve().await?,
        client: SlackClient::new("https://slack.test/api", false),
    };
    let notices = SubscriptionNotices {
        operator_slack: Some(operator_slack),
        ..SubscriptionNotices::default()
    };
    let worker = executor_telling(&pool, Some(Arc::clone(&stripe)), notices)?;
    let service = billing_service(&pool, stripe);
    let delete = async || {
        let query = Map::from_iter([("_id".to_string(), json!(project))]);
        let table = find_table(PROJECT_TABLE).ok_or("no Project table")?;
        let delete = DeleteBy::new(query, InteractionProps::root());
        let deleted = service.delete_by(table, delete).await;
        deleted.map_err(|error| error.to_string())
    };

    let stays = r#"CREATE TABLE "Stays" AS SELECT "_id" FROM "Project";
                   ALTER TABLE "Stays" ADD FOREIGN KEY ("_id") REFERENCES "Project" ("_id")"#;
    sqlx::raw_sql(stays).execute(&pool).await?;
    assert!(delete().await.is_err());
    let (refused, ..) = the_ending_job(&pool).await?;
    let done = run(&worker, END_SUBSCRIPTIONS_JOB, refused).await?;
    assert_eq!(done.records_processed, 0, "{}", done.summary);
    sqlx::query(r#"DROP TABLE "Stays""#).execute(&pool).await?;
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;

    assert_eq!(delete().await?, 1);
    assert!(mock.calls().is_empty(), "{:?}", mock.routes());
    let (payload, tries, held) = the_ending_job(&pool).await?;
    assert_eq!(held, 600.0);
    let wait = payload["backoffDelayInMs"].as_u64().ok_or("no wait")?;
    let in_all: u64 = (0..tries - 1).map(|tried| wait << tried).sum();
    assert!(Duration::from_millis(in_all) > Duration::from_secs(24 * 60 * 60));

    let down = refusal(500, "api_error", None, "Stripe is down.");
    let gone = "No such subscription";
    let gone = refusal(404, "invalid_request_error", Some("resource_missing"), gone);
    let (ends_plan, ends_metered) = (
        format!("DELETE /subscriptions/{plan}"),
        format!("DELETE /subscriptions/{metered}"),
    );
    mock.on(&ends_plan, vec![reply(200, json!({})), gone.clone(), gone]);
    // Each try asks three times.
    mock.on(&ends_metered, vec![down; 6]);
    let (logged, _guard) = Logged::start();
    for attempt in [1, tries] {
        let failed = run_try(
            &worker,
            END_SUBSCRIPTIONS_JOB,
            payload.clone(),
            (attempt, tries),
        );
        let error = failed.await.err().ok_or("it is still open")?.to_string();
        let open = format!(
            "Subscriptions of project {project} are still open after the project was deleted: {metered}: "
        );
        assert!(error.contains(&open), "{error}");
        let told = logged.with("have to be cancelled by hand");
        assert_eq!(told.len(), usize::from(attempt == tries), "{told:?}");
    }
    let told = format!(
        "*Subscriptions could not be cancelled after the project was deleted:*\n*Project ID:* {project}\n*Subscriptions still open at the payment provider:* {}\nThese are no longer recorded against the project and have to be cancelled by hand.",
        metered.replace('_', "\\_")
    );
    assert_eq!(slack.slack_texts(1).await, [told]);

    let done = run(&worker, END_SUBSCRIPTIONS_JOB, payload).await?;
    assert_eq!(done.records_processed, 2, "{}", done.summary);
    Ok(())
}

/// Where OneUptime is sold, what is kept of a deleted project says who had it and how to reach
/// them: as they are called now, and with what the one who deleted it said of their work where
/// the one who made it said nothing. The project is deleted when that cannot be kept too, and the
/// log says so. On a self-hosted server nothing is kept (#17870).
#[tokio::test]
async fn what_is_kept_of_a_deleted_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (ada, bo) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, slug, email, name, "companyName",
               "companyPhoneNumber", "companySize", "jobRole")
           VALUES ($1, 1, 'ada', 'ada@acme.test', 'Ada Lovelace', 'Acme', NULL, '', NULL),
                  ($2, 1, 'bo', 'bo@acme.test', 'Bo', 'Elsewhere', '+14155550100', '11 to 50',
                   'Engineer')"#,
    )
    .bind(ada)
    .bind(bo)
    .execute(&pool)
    .await?;
    let shop = insert_paid_project(&pool, "Shop").await?;
    let before: Value = sqlx::query_scalar(
        r#"UPDATE "Project" project
           SET "createdByUserId" = $2, "createdOwnerName" = 'Ada Byron',
               "createdOwnerEmail" = 'ada@before.test', "createdAt" = '2026-01-02 03:04:05Z',
               "trialEndsAt" = '2026-02-03 04:05:06Z', "planName" = 'Growth',
               "currentActiveMonitorsCount" = 12, "isBlocked" = true
           WHERE _id = $1 RETURNING to_jsonb(project)"#,
    )
    .bind(shop)
    .bind(ada)
    .fetch_one(&pool)
    .await?;

    let table = find_table(PROJECT_TABLE).ok_or("no Project table")?;
    let delete = async |service: &PgService, project: Uuid, by: Option<Uuid>| {
        let query = Map::from_iter([("_id".to_string(), json!(project))]);
        let mut props = InteractionProps::root();
        props.user_id = by.map(|id| id.to_string());
        let mut delete = DeleteBy::new(query, props);
        let reason = ("deletionReason".to_string(), json!("Too expensive"));
        delete.misc_data_props.extend(by.map(|_| reason));
        service.delete_by(table, delete).await
    };
    let kept = async |project: Uuid| {
        let of_the_row = [
            "_id",
            "version",
            "createdAt",
            "updatedAt",
            "deletedAt",
            "projectDeletedAt",
            "createdByActorType",
            "createdByActorId",
            "lastModifiedAt",
            "lastModifiedByActorType",
            "lastModifiedByActorId",
            "lastModifiedByUserId",
        ];
        let kept: Result<Option<Value>, _> = sqlx::query_scalar(
            r#"SELECT to_jsonb(kept) - $2::text[] FROM "DeletedProject" kept
               WHERE "projectId" = $1 AND NOW() - "projectDeletedAt" < INTERVAL '1 minute'"#,
        )
        .bind(project)
        .bind(of_the_row.as_slice())
        .fetch_optional(&pool)
        .await;
        kept
    };

    let stripe_at = MockStripe::default().serve().await?;
    let stripe = StripeBillingProvider::new("sk_test_seats", Some(stripe_at))?;
    let service = billing_service(&pool, Arc::new(stripe));
    assert_eq!(delete(&service, shop, Some(bo)).await?, 1);
    let expected = json!({
        "projectId": shop,
        "projectName": "Shop",
        "projectSlug": before["slug"],
        "projectCreatedAt": before["createdAt"],
        "deletionReason": "Too expensive",
        "projectDeletedByUserId": bo,
        "projectDeletedByUserName": "Bo",
        "projectDeletedByUserEmail": "bo@acme.test",
        "projectCreatedByUserId": ada,
        "projectCreatedByUserName": "Ada Lovelace",
        "projectCreatedByUserEmail": "ada@acme.test",
        "companyName": "Acme",
        "companyPhoneNumber": "+14155550100",
        "companySize": "11 to 50",
        "jobRole": "Engineer",
        "planName": "Growth",
        "paymentProviderPlanId": before["paymentProviderPlanId"],
        "paymentProviderCustomerId": before["paymentProviderCustomerId"],
        "paymentProviderSubscriptionId": before["paymentProviderSubscriptionId"],
        "paymentProviderSubscriptionStatus": "active",
        "paymentProviderSubscriptionSeats": 1,
        "trialEndsAt": before["trialEndsAt"],
        "activeMonitorCount": 12,
        "wasProjectBlocked": true,
    });
    assert_eq!(kept(shop).await?, Some(expected));

    // Nobody is known who made it, and the server itself deletes it.
    let blog = insert_paid_project(&pool, "Blog").await?;
    assert_eq!(delete(&service, blog, None).await?, 1);
    let of_the_blog = kept(blog).await?.ok_or("nothing is kept")?;
    assert_eq!(of_the_blog["projectName"], json!("Blog"));
    for nothing in ["projectCreatedByUserEmail", "companyName", "deletionReason"] {
        assert_eq!(of_the_blog[nothing], Value::Null, "{nothing}");
    }

    let refuses = r#"ALTER TABLE "DeletedProject" ADD CHECK ("projectName" <> 'News')"#;
    sqlx::query(refuses).execute(&pool).await?;
    let news = insert_paid_project(&pool, "News").await?;
    let (logged, _guard) = Logged::start();
    assert_eq!(delete(&service, news, Some(ada)).await?, 1);
    assert_eq!(kept(news).await?, None);
    let told = format!("Project {news} was deleted, and no record of it could be kept: ");
    assert_eq!(logged.with(&told).len(), 1);

    let self_hosted = service_with(&pool, BillingHookRuntime::default());
    let own = insert_paid_project(&pool, "Own").await?;
    assert_eq!(delete(&self_hosted, own, Some(ada)).await?, 1);
    assert_eq!(kept(own).await?, None);
    Ok(())
}

/// A project moves to a cloud marketplace, and the server stops, or Stripe does not answer. The
/// job came with the move, runs at once and is tried again until the card has paid what it owes
/// and nothing after. A move that was refused leaves no job.
#[tokio::test]
async fn a_moved_projects_card_subscriptions_end_on_a_final_invoice() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = insert_paid_project(&pool, "Moving").await?;
    let [plan, metered] = subscriptions_of(project);
    let purchase = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription"
               (_id, version, marketplace, "externalSubscriptionId", status)
           VALUES ($1, 1, 'AWS', 'agreement-1', 'Pending')"#,
    )
    .bind(purchase)
    .execute(&pool)
    .await?;
    let store = PgMarketplaceStore::new(pool.clone());
    let link = PurchaseLink {
        purchase_id: Uuid::new_v4(),
        marketplace: CloudMarketplaceKind::Aws,
        user_id: insert_user(&pool).await?,
        target: LinkTarget::Existing(project),
        facts: &MarketplacePurchaseFacts::default(),
        now: Utc::now(),
    };
    let refused = store.link_to_project(link).await;
    assert_eq!(refused, Err(CompleteClaimError::AlreadyClaimed));
    assert!(the_ending_job(&pool).await.is_err());
    let link = PurchaseLink {
        purchase_id: purchase,
        ..link
    };
    assert_eq!(store.link_to_project(link).await, Ok(project));
    let (payload, _, held) = the_ending_job(&pool).await?;
    assert_eq!(held, 0.0);

    let mock = MockStripe::default();
    let stripe = StripeBillingProvider::new("sk_test_seats", Some(mock.serve().await?))?;
    let url = "https://oneuptime.example.com";
    let stripe = EnterpriseBillingProvider::new(Arc::new(stripe), pool.clone(), None, url);
    let worker = executor(&pool, Some(Arc::new(stripe)))?;
    let ends_plan = format!("DELETE /subscriptions/{plan}");
    let ends_metered = format!("DELETE /subscriptions/{metered}");
    let down = refusal(503, "api_error", None, "Stripe is down.");
    mock.on(&ends_plan, vec![down]);
    let failed = run(&worker, END_SUBSCRIPTIONS_JOB, payload.clone()).await;
    assert!(failed.is_err(), "{failed:?}");
    let done = run(&worker, END_SUBSCRIPTIONS_JOB, payload.clone()).await?;
    assert_eq!(done.records_processed, 2, "{}", done.summary);
    let calls = mock.take_calls();
    assert_eq!(calls.len(), 4);
    for (call, route) in calls.iter().zip([&ends_plan, &ends_metered].repeat(2)) {
        assert_eq!(&call.route(), route);
        assert_eq!(call.query, "invoice_now=true&prorate=true");
    }

    // Without a payment provider, without a database, and told of nothing, it fails as well.
    let unpaid = executor(&pool, None)?;
    let failed = run(&unpaid, END_SUBSCRIPTIONS_JOB, payload.clone()).await;
    assert!(failed.is_err(), "{failed:?}");
    pool.close().await;
    for payload in [payload, json!({})] {
        let failed = run(&worker, END_SUBSCRIPTIONS_JOB, payload).await;
        assert!(failed.is_err(), "{failed:?}");
    }
    assert!(mock.calls().is_empty());
    Ok(())
}
