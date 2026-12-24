//! A status page can have a hundred thousand subscribers. Whoever signs up, or asks for the link
//! that manages a subscription, has the server read those that can be their own, not all of them.

use crate::common::TestResult;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{PlatformConfig, PlatformStore, StatusPageSubscriberFull};
use ou_domain_platform::testing::ensure_project;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// A page's subscribers, each with one contact.
const SUBSCRIBERS: [(&str, &str); 9] = [
    ("subscriberEmail", "ann@example.com"),
    ("subscriberEmail", "bo@example.com"),
    ("subscriberPhone", "+14155550100"),
    ("subscriberPhone", "0014155550199"),
    ("slackWorkspaceName", "Acme"),
    ("microsoftTeamsWorkspaceName", "Acme Teams"),
    ("slackIncomingWebhookUrl", "https://hooks.slack.com/one"),
    (
        "microsoftTeamsIncomingWebhookUrl",
        "https://example.com/teams",
    ),
    ("subscriberWebhook", "https://example.com/hook"),
];

/// What `subscriber` has in `column`.
fn contact_in<'a>(subscriber: &'a StatusPageSubscriberFull, column: &str) -> Option<&'a str> {
    match column {
        "subscriberEmail" => &subscriber.record.subscriber_email,
        "subscriberPhone" => &subscriber.subscriber_phone,
        "slackWorkspaceName" => &subscriber.slack_workspace_name,
        "microsoftTeamsWorkspaceName" => &subscriber.microsoft_teams_workspace_name,
        "slackIncomingWebhookUrl" => &subscriber.slack_incoming_webhook_url,
        "microsoftTeamsIncomingWebhookUrl" => &subscriber.microsoft_teams_incoming_webhook_url,
        _ => &subscriber.subscriber_webhook,
    }
    .as_deref()
}

#[tokio::test]
async fn of_a_pages_subscriptions_those_of_one_contact_are_read() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let pages = [Uuid::new_v4(), Uuid::new_v4()];
    for page in pages {
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Status', $3)"#,
        )
        .bind(page)
        .bind(project)
        .bind(page.to_string())
        .execute(&pool)
        .await?;
        for (column, contact) in SUBSCRIBERS {
            sqlx::query(AssertSqlSafe(format!(
                r#"INSERT INTO "StatusPageSubscriber" ("version", "projectId", "statusPageId",
                       "unsubscribeToken", "{column}") VALUES (1, $1, $2, 'code', $3)"#
            )))
            .bind(project)
            .bind(page)
            .bind(contact)
            .execute(&pool)
            .await?;
        }
    }
    let page = pages[0].to_string();
    for (column, asked, kept) in [
        ("subscriberEmail", " Ann@EXAMPLE.com ", "ann@example.com"),
        ("subscriberPhone", "+1 (415) 555-0199", "0014155550199"),
        ("slackWorkspaceName", "ACME", "Acme"),
        ("microsoftTeamsWorkspaceName", "acme teams", "Acme Teams"),
        // Webhooks are kept encrypted, so all of a kind are read and compared by the server.
        (
            "slackIncomingWebhookUrl",
            "https://hooks.slack.com/two",
            "https://hooks.slack.com/one",
        ),
        (
            "microsoftTeamsIncomingWebhookUrl",
            "https://example.com/two",
            "https://example.com/teams",
        ),
        (
            "subscriberWebhook",
            "https://example.com/two",
            "https://example.com/hook",
        ),
    ] {
        let read = store.list_subscribers_with(&page, column, asked).await?;
        let read: Vec<_> = read.iter().map(|one| contact_in(one, column)).collect();
        assert_eq!(read, [Some(kept)], "{column}");
    }
    let nobody = store.list_subscribers_with(&page, "subscriberEmail", "cy@example.com");
    assert!(nobody.await?.is_empty());
    Ok(())
}
