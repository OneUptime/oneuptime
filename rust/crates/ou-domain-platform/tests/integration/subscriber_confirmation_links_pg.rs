//! The link that confirms a visitor's subscription to a status page, on PostgreSQL: one a server
//! sent while it still ran on Node, one that is opened several times at once (#17637), and one
//! of a subscription that was cancelled (#20882).

use crate::common::{self, send, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use futures::future::join_all;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore, RecordingSubscriberNotifier, SubscriberNotificationKind,
};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The code of a link Node sent, 32 characters since October and six digits before.
const NODES_CODE: &str = "0123456789abcdef0123456789abcdef";
const NODES_SHORT_CODE: &str = "482913";

/// The code that ends a subscription, as each of its messages carries it.
fn leaving_code() -> String {
    "c".repeat(64)
}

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
        .bind(leaving_code())
        .bind(code)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn answer(&self, subscription: Uuid, code: &str) -> TestResult<HttpResponse> {
        let link = format!(
            "/api/status-page/confirm-subscription/{subscription}?verification-token={code}"
        );
        send(&self.router, Method::GET, &link, &[], None).await
    }

    async fn open(&self, subscription: Uuid, code: &str) -> TestResult<StatusCode> {
        Ok(self.answer(subscription, code).await?.status)
    }

    /// Somebody presses Unsubscribe on the page that the last link of each message opens.
    async fn cancel(&self, subscription: Uuid) -> TestResult {
        let link = format!(
            "/api/status-page/unsubscribe/{}/{subscription}/{}",
            self.id,
            leaving_code()
        );
        let left = send(&self.router, Method::POST, &link, &[], None).await?;
        assert_eq!(left.json()?["state"], "Unsubscribed");
        Ok(())
    }

    async fn is_cancelled(&self, subscription: Uuid) -> TestResult<bool> {
        Ok(sqlx::query_scalar(
            r#"SELECT "isUnsubscribed" FROM "StatusPageSubscriber" WHERE "_id" = $1"#,
        )
        .bind(subscription)
        .fetch_one(&self.pool)
        .await?)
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

#[tokio::test]
async fn a_link_of_a_cancelled_subscription_confirms_and_sends_nothing() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    for was_confirmed in [false, true] {
        let subscription = page.waiting(NODES_CODE).await?;
        if was_confirmed {
            assert_eq!(page.open(subscription, NODES_CODE).await?, StatusCode::OK);
        }
        page.cancel(subscription).await?;
        let stored = page.stored(subscription).await?;
        assert_eq!(stored.0, was_confirmed);

        // Opened twice, as people do when the first time said something they did not expect.
        for _ in 0..2 {
            let answer = page.answer(subscription, NODES_CODE).await?;
            assert_eq!(answer.status, StatusCode::CONFLICT, "{was_confirmed}");
            assert_eq!(
                answer.json()?["message"],
                "This subscription has been cancelled, and this link does not start it again. To hear from this status page again, subscribe again."
            );
        }
        assert_eq!(page.stored(subscription).await?, stored, "{was_confirmed}");
        assert!(page.is_cancelled(subscription).await?, "{was_confirmed}");
        assert_eq!(page.welcomes(subscription), usize::from(was_confirmed));

        // Whoever has no link of it learns nothing of the subscription.
        assert_eq!(
            page.open(subscription, "482914").await?,
            StatusCode::NOT_FOUND
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_old_link_of_a_cancelled_subscription_says_that_it_was_cancelled() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    let subscription = page.waiting(NODES_CODE).await?;
    page.cancel(subscription).await?;
    sqlx::query(
        r#"UPDATE "StatusPageSubscriber" SET "createdAt" = NOW() - INTERVAL '3 days'
           WHERE "_id" = $1"#,
    )
    .bind(subscription)
    .execute(&page.pool)
    .await?;
    assert_eq!(
        page.open(subscription, NODES_CODE).await?,
        StatusCode::CONFLICT
    );
    Ok(())
}

/// The link and Unsubscribe pressed at the same moment: whichever is first, the subscription ends
/// cancelled, and only one that was told "confirmed" is welcomed.
#[tokio::test]
async fn a_subscription_cancelled_while_its_link_is_opened_ends_cancelled() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    for _ in 0..8 {
        let subscription = page.waiting(NODES_CODE).await?;
        let (opened, cancelled) = tokio::join!(
            page.open(subscription, NODES_CODE),
            page.cancel(subscription)
        );
        cancelled?;
        let opened = opened?;
        assert!(
            [StatusCode::OK, StatusCode::CONFLICT].contains(&opened),
            "{opened}"
        );
        assert!(page.is_cancelled(subscription).await?);
        let is_confirmed = opened == StatusCode::OK;
        assert_eq!(page.stored(subscription).await?.0, is_confirmed);
        assert_eq!(page.welcomes(subscription), usize::from(is_confirmed));
    }

    // Cancelled after the link was read and before it is confirmed: nothing is written.
    let subscription = page.waiting(NODES_CODE).await?;
    page.cancel(subscription).await?;
    let store = PgPlatformStore::new(page.pool.clone(), &PlatformConfig::default());
    let id = subscription.to_string();
    assert!(!store.confirm_subscriber(&id, NODES_CODE).await?);
    assert!(!page.stored(subscription).await?.0);
    Ok(())
}

#[tokio::test]
async fn whoever_cancelled_can_subscribe_again_with_the_same_address() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    let cancelled = page.waiting(NODES_CODE).await?;
    page.cancel(cancelled).await?;
    let signed_up = send_json(
        &page.router,
        Method::POST,
        &format!("/api/status-page/subscribe/{}", page.id),
        &[],
        &json!({ "subscriberEmail": format!("{}@example.com", cancelled.simple()) }),
    )
    .await?;
    assert_eq!(signed_up.status, StatusCode::OK, "{}", signed_up.text()?);
    let (again, code): (Uuid, String) = sqlx::query_as(
        r#"SELECT "_id", "subscriptionConfirmationToken" FROM "StatusPageSubscriber"
           WHERE "isUnsubscribed" = false"#,
    )
    .fetch_one(&page.pool)
    .await?;
    assert_ne!(again, cancelled);
    assert_eq!(page.open(again, &code).await?, StatusCode::OK);
    assert_eq!(page.welcomes(again), 1);
    // Subscribing again replaced the cancelled subscription, so its old link confirms and sends nothing.
    assert_eq!(
        page.open(cancelled, NODES_CODE).await?,
        StatusCode::NOT_FOUND
    );
    assert_eq!(page.welcomes(cancelled), 0);
    assert_eq!(page.welcomes(again), 1);
    Ok(())
}
