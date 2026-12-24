//! Who a status page takes when visitors sign up, on PostgreSQL (#17016): addresses at its
//! domains and their subdomains, and one subscription of each contact, however it is written and
//! however many ask for it at once. Whoever signs up again is told what is so.

use crate::common::{self, send, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, RecordingSubscriberNotifier,
};
use ou_domain_platform::status_page_subscribers::ALREADY_SUBSCRIBED_MESSAGE;
use ou_model_hooks::resource_defaults::CONTACT_ALREADY_SUBSCRIBED_MESSAGE;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::future::Future;
use std::sync::Arc;
use tokio::task::JoinSet;
use uuid::Uuid;

/// One contact of each kind as it is kept, and as somebody else writes it.
const CONTACTS: [(&str, [&str; 2]); 5] = [
    ("subscriberEmail", ["ann@example.com", " Ann@EXAMPLE.com "]),
    ("subscriberPhone", ["+14155550100", "00 1 (415) 555-0100"]),
    (
        "slackIncomingWebhookUrl",
        [
            "https://hooks.slack.com/services/T0/B0/one",
            "https://HOOKS.slack.com:443/services/T0/B0/one",
        ],
    ),
    (
        "microsoftTeamsIncomingWebhookUrl",
        [
            "https://example.webhook.office.com/webhookb2/one",
            "https://EXAMPLE.webhook.office.com/webhookb2/one",
        ],
    ),
    (
        "subscriberWebhook",
        [
            "https://93.184.216.34/hooks/one",
            "https://93.184.216.34:443/hooks/one",
        ],
    ),
];

/// A status page that takes every kind of contact, and what its subscribers are sent.
pub(crate) struct Page {
    pub(crate) pool: PgPool,
    pub(crate) router: Router,
    notifier: Arc<RecordingSubscriberNotifier>,
    /// What the team adds subscribers through.
    pub(crate) team: Arc<PgService>,
    pub(crate) project: Uuid,
    pub(crate) id: Uuid,
    _database: ou_testkit::TestPgDatabase,
}

pub(crate) async fn page() -> TestResult<Option<Page>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let (project, id) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableSmsNotifications")
           VALUES ('{project}', 1, 'Shop', 'shop', true);
           INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug",
               "isPublicStatusPage", "enableSmsSubscribers", "enableSlackSubscribers",
               "enableMicrosoftTeamsSubscribers", "enableWebhookSubscribers")
           VALUES ('{id}', 1, '{project}', 'Shop Status', 'shop-status', true, true, true, true, true);"#
    )))
    .execute(&pool)
    .await?;
    let config = PlatformConfig::default();
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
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
        team: Arc::new(team),
        project,
        id,
        _database: database,
    }))
}

impl Page {
    /// A visitor signs `contact` up.
    fn sign_up(
        &self,
        column: &str,
        contact: &str,
    ) -> impl Future<Output = TestResult<HttpResponse>> + Send + 'static {
        let path = format!("/api/status-page/subscribe/{}", self.id);
        let (router, contact) = (self.router.clone(), json!({ column: contact }));
        async move { send_json(&router, Method::POST, &path, &[], &contact).await }
    }

    /// Somebody of the team adds `contact`.
    fn add(
        &self,
        column: &str,
        contact: &str,
    ) -> impl Future<Output = TestResult<Result<(), DbError>>> + Send + 'static {
        let row = json!({ "statusPageId": self.id, "projectId": self.project, column: contact });
        let team = Arc::clone(&self.team);
        async move {
            let table = find_table("StatusPageSubscriber").ok_or("no subscribers")?;
            let row = row.as_object().cloned().unwrap_or_default();
            let root = InteractionProps::root();
            let added = team.create(table, row, &root, Vec::new()).await;
            Ok(added.map(drop))
        }
    }

    /// How many subscriptions of the page have a contact of this kind.
    async fn subscriptions(&self, column: &str) -> TestResult<i64> {
        let count = format!(
            r#"SELECT count("{column}") FROM "StatusPageSubscriber" WHERE "deletedAt" IS NULL"#
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(count))
            .fetch_one(&self.pool)
            .await?)
    }

    /// Runs `sql` on the page's subscriptions.
    async fn change(&self, sql: &'static str) -> TestResult {
        sqlx::query(sql).execute(&self.pool).await?;
        Ok(())
    }
}

/// The words an answer refuses with, and in how many seconds it may be asked again.
pub(crate) fn told(answer: &HttpResponse) -> TestResult<(StatusCode, String, Option<u64>)> {
    let message = answer.json()?["message"].as_str().map(str::to_string);
    let wait = answer.header("retry-after").map(str::parse).transpose()?;
    Ok((answer.status, message.ok_or("no words")?, wait))
}

#[tokio::test]
async fn whoever_signs_up_again_is_told_what_is_so() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    let link_sent = [
        "We already sent a link to confirm this subscription to this email address. Open it to subscribe, and check your spam folder if you cannot find it. The link works for 24 hours; after that, you can sign up again for a new one.",
        "We already sent a link to confirm this subscription to this phone number. Open it to subscribe. The link works for 24 hours; after that, you can sign up again for a new one.",
    ];
    for ((column, [kept, same]), link_sent) in CONTACTS.into_iter().zip(link_sent) {
        let sent = page.notifier.messages().len();
        let first = page.sign_up(column, same).await?;
        assert_eq!(first.status, StatusCode::OK, "{}", first.text()?);
        let links = page.notifier.messages();
        assert_eq!(links.len(), sent + 1);
        // It is written to, and kept, in its one form.
        assert_eq!(links[sent].destination, kept);

        let (status, words, wait) = told(&page.sign_up(column, kept).await?)?;
        assert_eq!(
            (status, words.as_str()),
            (StatusCode::TOO_MANY_REQUESTS, link_sent)
        );
        assert!(
            wait.is_some_and(|secs| (86_000..=86_400).contains(&secs)),
            "{wait:?}"
        );
        assert_eq!(page.notifier.messages().len(), sent + 1, "sent again");

        let (_, link) = links[sent]
            .action_url
            .split_once("/confirm-subscription/")
            .ok_or("no link that confirms")?;
        let confirm = format!("/api/status-page/confirm-subscription/{link}");
        let confirmed = send(&page.router, Method::GET, &confirm, &[], None).await?;
        assert_eq!(confirmed.status, StatusCode::OK);
        assert_eq!(
            told(&page.sign_up(column, same).await?)?,
            (
                StatusCode::BAD_REQUEST,
                ALREADY_SUBSCRIBED_MESSAGE.to_string(),
                None
            )
        );
        assert_eq!(page.subscriptions(column).await?, 1);
    }
    Ok(())
}

/// A link that has run out, and a cancelled subscription, keep nobody from signing up.
#[tokio::test]
async fn a_new_sign_up_replaces_one_that_holds_its_contact_no_more() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    let (column, [kept, same]) = CONTACTS[0];
    for ended in [
        r#"UPDATE "StatusPageSubscriber" SET "createdAt" = NOW() - INTERVAL '25 hours'"#,
        r#"UPDATE "StatusPageSubscriber" SET "isUnsubscribed" = true"#,
    ] {
        let first = page.sign_up(column, same).await?;
        assert_eq!(first.status, StatusCode::OK, "{}", first.text()?);
        page.change(ended).await?;
        let second = page.sign_up(column, kept).await?;
        assert_eq!(second.status, StatusCode::OK, "{}", second.text()?);
        assert_eq!(page.subscriptions(column).await?, 1);
        page.change(r#"DELETE FROM "StatusPageSubscriber""#).await?;
    }
    Ok(())
}

#[tokio::test]
async fn of_sign_ups_sent_together_one_subscribes_and_one_message_goes_out() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    for (column, written) in CONTACTS {
        let sent_before = page.notifier.messages().len();
        let mut sent = JoinSet::new();
        for contact in written.repeat(4) {
            sent.spawn(page.sign_up(column, contact));
        }
        let mut taken = 0;
        while let Some(answer) = sent.join_next().await {
            let answer = answer??;
            if answer.status == StatusCode::OK {
                taken += 1;
                continue;
            }
            let (status, words, _) = told(&answer)?;
            let is_so = match column {
                "subscriberEmail" | "subscriberPhone" => {
                    status == StatusCode::TOO_MANY_REQUESTS
                        && words.starts_with("We already sent a link to confirm this subscription")
                }
                _ => status == StatusCode::BAD_REQUEST && words == ALREADY_SUBSCRIBED_MESSAGE,
            };
            assert!(is_so, "{column}: {status} {words}");
        }
        assert_eq!(taken, 1, "{column}");
        assert_eq!(page.subscriptions(column).await?, 1, "{column}");
        assert_eq!(page.notifier.messages().len(), sent_before + 1, "{column}");
    }
    Ok(())
}

#[tokio::test]
async fn a_visitor_and_the_team_add_a_contact_once() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    for (column, [kept, same]) in CONTACTS {
        let mut sent: JoinSet<TestResult<bool>> = JoinSet::new();
        for _ in 0..4 {
            let (visitor, teammate) = (page.sign_up(column, same), page.add(column, kept));
            sent.spawn(async move { Ok(visitor.await?.status == StatusCode::OK) });
            sent.spawn(async move {
                match teammate.await? {
                    Ok(()) => Ok(true),
                    Err(DbError::BadData(words)) => {
                        assert_eq!(words, CONTACT_ALREADY_SUBSCRIBED_MESSAGE);
                        Ok(false)
                    }
                    Err(other) => Err(other.into()),
                }
            });
        }
        let mut taken = 0;
        while let Some(is_taken) = sent.join_next().await {
            taken += usize::from(is_taken??);
        }
        assert_eq!(taken, 1, "{column}");
        assert_eq!(page.subscriptions(column).await?, 1, "{column}");
    }
    Ok(())
}

#[tokio::test]
async fn an_address_at_a_subdomain_of_an_allowed_domain_signs_up() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    // As an earlier version saved it.
    page.change(
        r#"UPDATE "StatusPage" SET "allowedSubscriberEmailDomains" = '@Example.com partner.example'"#,
    )
    .await?;
    let column = "subscriberEmail";
    for address in ["ann@mail.example.com", "bo@EU.partner.example"] {
        let answer = page.sign_up(column, address).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    }
    let refused = page.sign_up(column, "ann@notexample.com").await?;
    assert_eq!(
        told(&refused)?,
        (
            StatusCode::BAD_REQUEST,
            "Only email addresses at example.com or partner.example can subscribe to this status page."
                .to_string(),
            None
        )
    );
    Ok(())
}

/// A cancelled subscription, whose contact the team has given to another since, is not turned on
/// again beside it.
#[tokio::test]
async fn a_visitor_is_not_subscribed_a_second_time_by_the_page_that_manages_it() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    let (column, [kept, _]) = CONTACTS[0];
    let (cancelled, code) = (Uuid::new_v4(), "c".repeat(64));
    let another = (Uuid::new_v4(), "d".repeat(64), false);
    for (id, code, is_unsubscribed) in [(cancelled, code.clone(), true), another] {
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId",
                   "subscriberEmail", "unsubscribeToken", "isUnsubscribed",
                   "isSubscriptionConfirmed")
               VALUES ($1, 1, $2, $3, $4, $5, $6, true)"#,
        )
        .bind(id)
        .bind(page.project)
        .bind(page.id)
        .bind(kept)
        .bind(code)
        .bind(is_unsubscribed)
        .execute(&page.pool)
        .await?;
    }
    let link = format!(
        "/api/status-page/update-subscription/{}/{cancelled}/{code}",
        page.id
    );
    let turn_on = json!({ "isUnsubscribed": false });
    let answer = send_json(&page.router, Method::PUT, &link, &[], &turn_on).await?;
    assert_eq!(
        told(&answer)?,
        (
            StatusCode::BAD_REQUEST,
            ALREADY_SUBSCRIBED_MESSAGE.to_string(),
            None
        )
    );
    // Once the other is cancelled too, it can be.
    page.change(r#"UPDATE "StatusPageSubscriber" SET "isUnsubscribed" = true"#)
        .await?;
    let answer = send_json(&page.router, Method::PUT, &link, &[], &turn_on).await?;
    assert_eq!(answer.json()?["isUnsubscribed"], Value::Bool(false));
    assert_eq!(page.subscriptions(column).await?, 2);
    Ok(())
}
