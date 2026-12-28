//! A contact is sent so many subscription messages an hour, whoever subscribes it to a status
//! page (#18237): the visitors who sign up and the subscribers the team adds count together, on
//! PostgreSQL. Only what is sent counts.

use crate::common::{self, send_json, TestResult};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, RecordingSubscriberNotifier, SubscriberNotificationKind,
};
use ou_domain_platform::status_page_subscribers::{NewSubscriberMessages, SubscriberMessageLimits};
use ou_model_hooks::{register_model_hooks, ModelHookDeps, StatusPageSubscriberMessagesRelay};
use ou_security::{InMemoryRateLimitStore, ManualClock};
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The messages a contact is sent an hour here.
const PER_CONTACT: u64 = 2;
/// A minute before the end of an hour.
const NOW_MS: u64 = 472_222 * 3_600_000 + 59 * 60_000;
/// Added confirmed and not told: nothing is sent.
const NO_MESSAGE: [(&str, bool); 2] = [
    ("isSubscriptionConfirmed", true),
    ("sendYouHaveSubscribedMessage", false),
];

/// Fails a create once every check of it has passed, while it is on.
struct FailsLast(AtomicBool);

#[async_trait]
impl ModelHooks for FailsLast {
    async fn on_create_permitted(
        &self,
        _: HookContext<'_>,
        _: &mut OnCreate,
    ) -> Result<(), DbError> {
        if self.0.load(Ordering::SeqCst) {
            return Err(DbError::ServiceUnavailable("Not now.".to_string()));
        }
        Ok(())
    }
}

/// A project whose pages take every kind of contact, and what their subscribers are sent.
struct Shop {
    pool: PgPool,
    router: Router,
    notifier: Arc<RecordingSubscriberNotifier>,
    team: PgService,
    fails_last: Arc<FailsLast>,
    project: Uuid,
    _database: ou_testkit::TestPgDatabase,
}

async fn shop() -> TestResult<Option<Shop>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableSmsNotifications")
           VALUES ($1, 1, 'Shop', 'shop', true)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let config = PlatformConfig {
        subscriber_message_limits: SubscriberMessageLimits {
            sign_ups: (1_000, PER_CONTACT),
            text_messages_per_ip: 1_000,
            ..SubscriberMessageLimits::default()
        },
        ..PlatformConfig::default()
    };
    let relay = StatusPageSubscriberMessagesRelay::new();
    let fails_last = Arc::new(FailsLast(AtomicBool::new(false)));
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_status_page_subscriber_messages(relay.clone());
    register_model_hooks(&mut hooks, &deps)?;
    hooks.register_additional("StatusPageSubscriber", fails_last.clone())?;
    let team = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let notifier = Arc::new(RecordingSubscriberNotifier::default());
    let mut state = PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_subscriber_notifier(notifier.clone());
    let clock = Arc::new(ManualClock::new(NOW_MS));
    state.rate_limit_store = Arc::new(InMemoryRateLimitStore::with_clock(clock));
    let state = Arc::new(state);
    assert!(relay.fill(Arc::new(NewSubscriberMessages::new(state.clone()))));
    Ok(Some(Shop {
        pool,
        router: common::router(state),
        notifier,
        team,
        fails_last,
        project,
        _database: database,
    }))
}

impl Shop {
    /// A status page of its own, for a contact is subscribed to a page once.
    async fn page(&self) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug",
                   "isPublicStatusPage", "enableSmsSubscribers", "enableSlackSubscribers",
                   "enableMicrosoftTeamsSubscribers", "enableWebhookSubscribers")
               VALUES ($1, 1, $2, $1::text, $1::text, true, true, true, true, true)"#,
        )
        .bind(id)
        .bind(self.project)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A visitor signs `contact` up on a page: whether they may.
    async fn sign_up(&self, page: Uuid, column: &str, contact: &str) -> TestResult<StatusCode> {
        let path = format!("/api/status-page/subscribe/{page}");
        let contact = json!({ column: contact });
        let answer = send_json(&self.router, Method::POST, &path, &[], &contact).await?;
        Ok(answer.status)
    }

    /// Somebody of the team adds a subscriber with `contacts` to a page.
    async fn add(
        &self,
        page: Uuid,
        contacts: &[(&str, &str)],
        switches: &[(&str, bool)],
    ) -> TestResult<Result<(), DbError>> {
        let mut row = json!({ "statusPageId": page, "projectId": self.project });
        for (column, contact) in contacts {
            row[*column] = json!(contact);
        }
        for (column, is_on) in switches {
            row[*column] = json!(is_on);
        }
        let table = find_table("StatusPageSubscriber").ok_or("no subscribers")?;
        let row = row.as_object().cloned().unwrap_or_default();
        let added = self
            .team
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await;
        Ok(added.map(drop))
    }

    /// The first `count` messages, which are sent beside the creates.
    async fn sent(&self, count: usize) -> TestResult<Vec<(String, SubscriberNotificationKind)>> {
        let messages = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let messages = self.notifier.messages();
                if messages.len() >= count {
                    return messages;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        Ok(messages
            .into_iter()
            .map(|message| (message.destination, message.kind))
            .collect())
    }

    async fn subscribers_of(&self, page: Uuid) -> TestResult<i64> {
        let count = r#"SELECT count(*) FROM "StatusPageSubscriber" WHERE "statusPageId" = $1"#;
        Ok(sqlx::query_scalar(AssertSqlSafe(count))
            .bind(page)
            .fetch_one(&self.pool)
            .await?)
    }
}

fn is_refused(added: &Result<(), DbError>, name: &str) -> bool {
    let words = format!("Too many subscription messages were sent to {name} in the last hour. Please try again later, or add it without a message.");
    matches!(added, Err(DbError::TooManyRequestsWithRetryAfter { message, retry_after_secs: 60 })
        if *message == words)
}

#[tokio::test]
async fn visitors_and_the_team_share_the_count_of_each_kind_of_contact() -> TestResult {
    let shop = ou_testkit::or_skip!(shop().await?);
    let pages = [shop.page().await?, shop.page().await?, shop.page().await?];
    for (sent, (column, [kept, same], name)) in [
        (
            "subscriberEmail",
            ["ann@example.com", "Ann+news@EXAMPLE.com"],
            "this email address",
        ),
        (
            "subscriberPhone",
            ["+14155550100", "00 1 (415) 555-0100"],
            "this phone number",
        ),
        (
            "slackIncomingWebhookUrl",
            [
                "https://hooks.slack.com/services/T0/B0/one",
                "https://HOOKS.slack.com:443/services/T0/B0/one",
            ],
            "this Slack channel",
        ),
        (
            "microsoftTeamsIncomingWebhookUrl",
            [
                "https://example.webhook.office.com/webhookb2/one",
                "https://EXAMPLE.webhook.office.com/webhookb2/one",
            ],
            "this Microsoft Teams channel",
        ),
        (
            "subscriberWebhook",
            [
                "https://93.184.216.34/hooks/one",
                "https://93.184.216.34:443/hooks/one",
            ],
            "this webhook",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let status = shop.sign_up(pages[0], column, kept).await?;
        assert_eq!(status, StatusCode::OK, "{column}");
        shop.add(pages[1], &[(column, same)], &[]).await??;
        shop.sent(2 * (sent + 1)).await?;

        let before = shop.subscribers_of(pages[2]).await?;
        for contact in [kept, same] {
            let added = shop.add(pages[2], &[(column, contact)], &[]).await?;
            assert!(is_refused(&added, name), "{column}: {added:?}");
        }
        let status = shop.sign_up(pages[2], column, kept).await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{column}");
        assert_eq!(shop.subscribers_of(pages[2]).await?, before, "{column}");
        // Without a message it is added all the same.
        shop.add(pages[2], &[(column, kept)], &NO_MESSAGE).await??;
        assert_eq!(shop.subscribers_of(pages[2]).await?, before + 1);
    }
    assert_eq!(shop.sent(10).await?.len(), 10);
    Ok(())
}

#[tokio::test]
async fn only_what_is_sent_counts_and_a_create_that_fails_gives_its_count_back() -> TestResult {
    let shop = ou_testkit::or_skip!(shop().await?);
    let ann = ("subscriberEmail", "ann@example.com");
    for _ in 0..=PER_CONTACT {
        shop.add(shop.page().await?, &[ann], &NO_MESSAGE).await??;
    }
    shop.fails_last.0.store(true, Ordering::SeqCst);
    let page = shop.page().await?;
    for _ in 0..=PER_CONTACT {
        let added = shop.add(page, &[ann], &[]).await?;
        assert!(
            matches!(&added, Err(DbError::ServiceUnavailable(said)) if said == "Not now."),
            "{added:?}"
        );
    }
    shop.fails_last.0.store(false, Ordering::SeqCst);
    for _ in 0..PER_CONTACT {
        let status = shop.sign_up(shop.page().await?, ann.0, ann.1).await?;
        assert_eq!(status, StatusCode::OK);
    }
    let added = shop.add(page, &[ann], &[]).await?;
    assert!(is_refused(&added, "this email address"), "{added:?}");
    Ok(())
}

#[tokio::test]
async fn a_subscriber_with_several_contacts_is_told_and_counted_on_each() -> TestResult {
    let shop = ou_testkit::or_skip!(shop().await?);
    let (email, phone, webhook) = (
        ("subscriberEmail", "ann@example.com"),
        ("subscriberPhone", "+14155550100"),
        ("subscriberWebhook", "https://93.184.216.34/hooks/one"),
    );
    shop.add(shop.page().await?, &[email, phone, webhook], &[])
        .await??;
    let mut sent = shop.sent(3).await?;
    sent.sort_by(|one, other| one.0.cmp(&other.0));
    let (confirm, welcome) = (
        SubscriberNotificationKind::Confirmation,
        SubscriberNotificationKind::Subscribed,
    );
    assert_eq!(
        sent,
        [
            (phone.1.to_string(), confirm),
            (email.1.to_string(), confirm),
            (webhook.1.to_string(), welcome),
        ]
    );

    shop.add(shop.page().await?, &[phone], &[]).await??;
    let page = shop.page().await?;
    for _ in 0..=PER_CONTACT {
        let added = shop.add(page, &[email, phone], &[]).await?;
        assert!(is_refused(&added, "this phone number"), "{added:?}");
    }
    assert_eq!(shop.subscribers_of(page).await?, 0);
    // The address was sent nothing by those.
    shop.add(page, &[email], &[]).await??;
    let added = shop.add(shop.page().await?, &[email], &[]).await?;
    assert!(is_refused(&added, "this email address"), "{added:?}");
    Ok(())
}
