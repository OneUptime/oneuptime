//! The link that confirms a visitor's subscription to a status page, on PostgreSQL: one a server
//! sent while it still ran on Node, and one that is opened several times at once (#17637).

use crate::common::{self, send, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use futures::future::join_all;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, RecordingSubscriberNotifier, SubscriberNotificationKind,
};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The code of a link Node sent, 32 characters since October and six digits before.
const NODES_CODE: &str = "0123456789abcdef0123456789abcdef";
const NODES_SHORT_CODE: &str = "482913";

/// A status page people subscribe to, and what they are sent.
struct Page {
    pool: PgPool,
    router: Router,
    notifier: Arc<RecordingSubscriberNotifier>,
    project: Uuid,
    id: Uuid,
    _database: ou_testkit::TestPgDatabase,
}

async fn page() -> TestResult<Option<Page>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let (project, id) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, 'Shop', 'shop');
           INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{id}', 1, '{project}', 'Shop Status', 'shop-status');"#
    )))
    .execute(&pool)
    .await?;
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let notifier = Arc::new(RecordingSubscriberNotifier::default());
    let state = PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_subscriber_notifier(notifier.clone());
    Ok(Some(Page {
        pool,
        router: common::router(Arc::new(state)),
        notifier,
        project,
        id,
        _database: database,
    }))
}

impl Page {
    /// Somebody subscribed an hour ago and has been sent a link with `code`: the subscription.
    async fn waiting(&self, code: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId",
                   "subscriberEmail", "unsubscribeToken", "subscriptionConfirmationToken",
                   "sendYouHaveSubscribedMessage", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, true, NOW() - INTERVAL '1 hour')"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(self.id)
        .bind(format!("{}@example.com", id.simple()))
        .bind("c".repeat(64))
        .bind(code)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn open(&self, subscription: Uuid, code: &str) -> TestResult<StatusCode> {
        let link = format!(
            "/api/status-page/confirm-subscription/{subscription}?verification-token={code}"
        );
        Ok(send(&self.router, Method::GET, &link, &[], None)
            .await?
            .status)
    }

    /// Whether the subscription is confirmed, and how often its row was written.
    async fn stored(&self, subscription: Uuid) -> TestResult<(bool, i32)> {
        Ok(sqlx::query_as(
            r#"SELECT "isSubscriptionConfirmed", "version" FROM "StatusPageSubscriber"
               WHERE "_id" = $1"#,
        )
        .bind(subscription)
        .fetch_one(&self.pool)
        .await?)
    }

    /// How often a subscriber was told that it is subscribed now.
    fn welcomes(&self, subscription: Uuid) -> usize {
        let id = subscription.to_string();
        self.notifier
            .messages()
            .iter()
            .filter(|sent| {
                sent.subscriber_id == id && sent.kind == SubscriberNotificationKind::Subscribed
            })
            .count()
    }
}

#[tokio::test]
async fn a_link_sent_before_the_update_to_this_server_confirms_its_subscription() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    for code in [NODES_CODE, NODES_SHORT_CODE] {
        let subscription = page.waiting(code).await?;
        assert_eq!(page.open(subscription, code).await?, StatusCode::OK);
        assert_eq!(page.stored(subscription).await?, (true, 2), "{code}");
        // Opened once more, it says the same and sends nothing.
        assert_eq!(page.open(subscription, code).await?, StatusCode::OK);
        assert_eq!(page.stored(subscription).await?, (true, 2), "{code}");
        assert_eq!(page.welcomes(subscription), 1, "{code}");
    }
    Ok(())
}

#[tokio::test]
async fn a_short_code_confirms_nothing_once_a_wrong_one_was_tried() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    let guessed = page.waiting(NODES_SHORT_CODE).await?;
    // The link without its code tries none.
    assert_eq!(page.open(guessed, "").await?, StatusCode::NOT_FOUND);
    assert_eq!(page.stored(guessed).await?, (false, 1));
    assert_eq!(page.open(guessed, "482914").await?, StatusCode::NOT_FOUND);
    assert_eq!(
        page.open(guessed, NODES_SHORT_CODE).await?,
        StatusCode::NOT_FOUND
    );
    assert_eq!(page.stored(guessed).await?, (false, 2));
    assert_eq!(page.welcomes(guessed), 0);

    // Nobody guesses a long one, so a wrong code does it no harm.
    for code in [NODES_CODE.to_string(), "d".repeat(64)] {
        let waiting = page.waiting(&code).await?;
        assert_eq!(page.open(waiting, "482914").await?, StatusCode::NOT_FOUND);
        assert_eq!(page.open(waiting, &code).await?, StatusCode::OK);
        assert_eq!(page.stored(waiting).await?, (true, 2), "{code}");
    }
    Ok(())
}

#[tokio::test]
async fn a_link_opened_many_times_at_once_sends_one_message() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    let code = "d".repeat(64);
    let subscription = page.waiting(&code).await?;
    let answers = join_all((0..6).map(|_| page.open(subscription, &code))).await;
    for answer in answers {
        assert_eq!(answer?, StatusCode::OK);
    }
    assert_eq!(page.stored(subscription).await?, (true, 2));
    assert_eq!(page.welcomes(subscription), 1);
    Ok(())
}
