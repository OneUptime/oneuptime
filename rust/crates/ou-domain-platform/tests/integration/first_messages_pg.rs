//! A new subscriber of a status page is sent its first message also when the mail server is away
//! just then, on PostgreSQL: the jobs that send it are run as a server's worker runs them.

use crate::common::mailbox::Mailbox;
use crate::common::stored_jobs::StoredJobs;
use crate::common::{self, send_json, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState,
};
use ou_domain_platform::status_page_subscribers::{
    register_first_messages, LiveSubscriberNotifier, NewSubscriberMessages,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps, StatusPageSubscriberMessagesRelay};
use ou_notifications::email::EmailError;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The job that sends one contact of a new subscriber its first message.
pub(crate) const FIRST_MESSAGE: &str = "StatusPageSubscriber:SendFirstMessage";

fn service_of(pool: &PgPool, hooks: PgHookRegistry) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: PlatformConfig::default().encryption_secret,
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// A worker that sends the first messages through `state`, its queue in `pool`.
pub(crate) async fn worker_of(
    pool: &PgPool,
    state: &Arc<PlatformDomainState>,
) -> TestResult<StoredJobs> {
    let mut executors = DomainExecutorRegistry::ported_only();
    register_first_messages(&mut executors, Arc::clone(state));
    let service = service_of(pool, PgHookRegistry::new());
    let cache = Arc::new(LocalCacheBackend::new(100));
    let deps = ExecutorDeps::new(pool.clone(), service, cache);
    StoredJobs::with(executors, &deps).await
}

/// A project with a public status page, its team, its worker and its mail server.
struct Shop {
    pool: PgPool,
    router: Router,
    team: Arc<PgService>,
    worker: StoredJobs,
    mailbox: Arc<Mailbox>,
    project: Uuid,
    page: Uuid,
    _database: ou_testkit::TestPgDatabase,
}

async fn shop() -> TestResult<Option<Shop>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let (project, page) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', 'shop')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug",
               "isPublicStatusPage", "enableEmailSubscribers")
           VALUES ($1, 1, $2, 'Shop', 'shop', true, true)"#,
    )
    .bind(page)
    .bind(project)
    .execute(&pool)
    .await?;

    let relay = StatusPageSubscriberMessagesRelay::new();
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_status_page_subscriber_messages(relay.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let mailbox = Arc::new(Mailbox::default());
    let mail = mailbox.mail_service(service_of(&pool, PgHookRegistry::new()));
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_live_subscriber_notifier(Arc::new(LiveSubscriberNotifier::with_mail_service(mail)));
    let state = Arc::new(state);
    assert!(relay.fill(Arc::new(NewSubscriberMessages::new(Arc::clone(&state)))));
    Ok(Some(Shop {
        team: service_of(&pool, hooks),
        worker: worker_of(&pool, &state).await?,
        router: common::router(state),
        pool,
        mailbox,
        project,
        page,
        _database: database,
    }))
}

impl Shop {
    /// A visitor signs up on the status page: what they are answered.
    async fn sign_up(&self, email: &str) -> TestResult<StatusCode> {
        let path = format!("/api/status-page/subscribe/{}", self.page);
        let contact = json!({ "subscriberEmail": email });
        let answer = send_json(&self.router, Method::POST, &path, &[], &contact).await?;
        Ok(answer.status)
    }

    /// Somebody of the team adds a subscriber.
    async fn add(&self, email: &str) -> TestResult<Result<(), DbError>> {
        let row = json!({
            "projectId": self.project,
            "statusPageId": self.page,
            "subscriberEmail": email,
        });
        let row = row.as_object().cloned().unwrap_or_default();
        let table = find_table("StatusPageSubscriber").ok_or("no subscribers")?;
        let root = InteractionProps::root();
        let added = self.team.create(table, row, &root, Vec::new()).await;
        Ok(added.map(drop))
    }

    /// Has the message that waits tried, which fails, until the last try is a quarter of an hour
    /// after the first.
    async fn try_for_a_quarter_of_an_hour(&self) -> TestResult {
        let mut seconds = 0.0;
        while seconds < 15.0 * 60.0 {
            let ended = self.worker.run_next(FIRST_MESSAGE).await?;
            assert!(matches!(ended, Some(Err(_))), "{ended:?}");
            let waits: f64 = sqlx::query_scalar(
                r#"SELECT EXTRACT(EPOCH FROM "available_at" - now())::float8 FROM "ou_jobs"
                   WHERE "payload" ->> 'jobName' = $1 AND "status" = 'queued'"#,
            )
            .bind(FIRST_MESSAGE)
            .fetch_one(&self.pool)
            .await?;
            seconds += waits;
        }
        Ok(())
    }
}

/// Until they are asked to confirm, a subscriber's address hears of nothing.
#[tokio::test]
async fn whoever_subscribes_while_the_mail_server_is_away_is_asked_to_confirm_later() -> TestResult
{
    let shop = ou_testkit::or_skip!(shop().await?);
    for (is_sign_up, address) in [(true, "ann@example.com"), (false, "bea@example.com")] {
        shop.mailbox
            .answers(Some(|| EmailError::Transport("nobody answers".to_string())));
        if is_sign_up {
            assert_eq!(shop.sign_up(address).await?, StatusCode::OK);
        } else {
            shop.add(address).await??;
        }
        let (kept, turn): (String, i32) = sqlx::query_as(
            r#"SELECT "payload"::text, "priority" FROM "ou_jobs"
               WHERE "payload" ->> 'jobName' = $1 AND "status" = 'queued'"#,
        )
        .bind(FIRST_MESSAGE)
        .fetch_one(&shop.pool)
        .await?;
        assert!(!kept.contains("example.com"), "{kept}");
        // The thousands that a team can add at once stand behind everything else.
        assert_eq!(turn, if is_sign_up { 0 } else { -10 });
        shop.try_for_a_quarter_of_an_hour().await?;
        assert!(shop.mailbox.take().is_empty());

        shop.mailbox.answers(None);
        let ended = shop.worker.run(FIRST_MESSAGE).await?;
        assert!(matches!(ended.as_slice(), [Ok(_)]), "{ended:?}");
        let emails = shop.mailbox.take();
        let [email] = emails.as_slice() else {
            return Err(format!("one email: {emails:?}").into());
        };
        assert_eq!(email.to, address);
        let subscriber: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "StatusPageSubscriber" WHERE "subscriberEmail" = $1"#,
        )
        .bind(address)
        .fetch_one(&shop.pool)
        .await?;
        let link = format!("/confirm-subscription/{subscriber}");
        assert!(email.html.contains(&link), "{}", email.html);
        assert!(shop.worker.run(FIRST_MESSAGE).await?.is_empty());
    }
    Ok(())
}

/// Nobody would ask them to confirm, and they could not subscribe again for a day.
#[tokio::test]
async fn nobody_is_subscribed_without_the_job_that_asks_them_to_confirm() -> TestResult {
    let shop = ou_testkit::or_skip!(shop().await?);
    sqlx::query(
        r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_no_first_message"
           CHECK ("idempotency_key" NOT LIKE 'StatusPageSubscriber:%') NOT VALID"#,
    )
    .execute(&shop.pool)
    .await?;
    let answered = shop.sign_up("ann@example.com").await?;
    assert_eq!(answered, StatusCode::SERVICE_UNAVAILABLE);
    assert!(shop.add("bea@example.com").await?.is_err());
    let subscribers: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "StatusPageSubscriber""#)
        .fetch_one(&shop.pool)
        .await?;
    assert_eq!(subscribers, 0);

    sqlx::query(r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "takes_no_first_message""#)
        .execute(&shop.pool)
        .await?;
    assert_eq!(shop.sign_up("ann@example.com").await?, StatusCode::OK);
    shop.add("bea@example.com").await??;
    let ended = shop.worker.run(FIRST_MESSAGE).await?;
    assert!(matches!(ended.as_slice(), [Ok(_), Ok(_)]), "{ended:?}");
    assert_eq!(shop.mailbox.take().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_first_message_that_nobody_wants_any_more_or_that_is_refused_is_not_tried_again(
) -> TestResult {
    let shop = ou_testkit::or_skip!(shop().await?);
    assert_eq!(shop.sign_up("ann@example.com").await?, StatusCode::OK);
    sqlx::query(r#"UPDATE "StatusPageSubscriber" SET "isUnsubscribed" = true"#)
        .execute(&shop.pool)
        .await?;
    let ended = shop.worker.run(FIRST_MESSAGE).await?;
    assert!(matches!(ended.as_slice(), [Ok(_)]), "{ended:?}");

    shop.mailbox.answers(Some(|| EmailError::Smtp {
        response_code: Some(550),
        response: "550 5.1.1 No such mailbox".to_string(),
        message: "No such mailbox".to_string(),
        refused_inline_images: false,
    }));
    assert_eq!(shop.sign_up("bea@example.com").await?, StatusCode::OK);
    let ended = shop.worker.run(FIRST_MESSAGE).await?;
    assert!(matches!(ended.as_slice(), [Ok(_)]), "{ended:?}");
    shop.mailbox.answers(None);
    assert!(shop.worker.run(FIRST_MESSAGE).await?.is_empty());
    assert!(shop.mailbox.take().is_empty());
    Ok(())
}
