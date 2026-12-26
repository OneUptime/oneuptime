//! What Meta reports of a page's WhatsApp message (#17300), through its webhook against a real
//! PostgreSQL: that it could not be delivered, that it arrived, and that it was read.

use std::array::from_fn;

use axum::http::StatusCode;
use chrono::Utc;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::provider_reports_pg::{Installation, SECRET};
use crate::provider_webhooks::Webhook;
use crate::router_support::BoxError;
use crate::telephony_support::seed_page;

type TestResult = Result<(), BoxError>;

/// What a page says once Meta took its message.
const TAKEN: &str = "Message ID: wamid.1";

/// What Meta reports of `message` now, `more` with it.
fn status_of(message: &str, status: &str, more: Value) -> Value {
    let mut report = json!({
        "id": message, "status": status, "recipient_id": "14155550100",
        "timestamp": Utc::now().timestamp().to_string(),
    });
    if let (Some(report), Value::Object(more)) = (report.as_object_mut(), more) {
        report.extend(more);
    }
    report
}

/// Why Meta could not deliver a message: its details say its title again.
fn undeliverable() -> Value {
    json!({ "errors": [{
        "code": 131_026, "title": "Message undeliverable",
        "error_data": { "details": "Message Undeliverable." },
    }] })
}

/// What a page says of `message` then.
fn says_undeliverable(message: &str) -> String {
    format!("Delivery status: Failed. Message ID: {message}. Provider error: Message undeliverable (code 131026).")
}

impl Installation {
    /// What Meta's webhook with these statuses is answered.
    async fn meta_reports(&self, statuses: &[Value]) -> Result<StatusCode, BoxError> {
        let changes = json!([{ "value": { "statuses": statuses } }]);
        let event =
            json!({ "object": "whatsapp_business_account", "entry": [{ "changes": changes }] });
        let report = Webhook::with_json("WhatsApp", SECRET, "/whatsapp/webhook", &event)?;
        self.answers(&report).await
    }
}

/// A page that says `status`, and the log of its WhatsApp message `message`, which Meta took.
async fn page_by(pool: &PgPool, message: &str, status: &str) -> Result<Uuid, BoxError> {
    let [project, user, page] = from_fn(|_| Uuid::new_v4());
    seed_page(pool, project, user, page).await?;
    sqlx::query(
        r#"UPDATE "UserOnCallLogTimeline"
           SET "status" = $2, "statusMessage" = $3, "isAcknowledged" = $2 = 'Acknowledged'
           WHERE "_id" = $1"#,
    )
    .bind(page)
    .bind(status)
    .bind(TAKEN)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WhatsAppLog" ("projectId", "toNumber", "status", "whatsAppMessageId",
               "whatsAppCostInUSDCents", "userOnCallLogTimelineId", "version")
           VALUES ($1, '+14155550100', 'Sent', $2, 0, $3, 1)"#,
    )
    .bind(project)
    .bind(message)
    .bind(page)
    .execute(pool)
    .await?;
    Ok(page)
}

/// What a page says: its status, and its line.
async fn says(pool: &PgPool, page: Uuid) -> Result<(String, String), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(page)
    .fetch_one(pool)
    .await
}

fn said(status: &str, line: &str) -> (String, String) {
    (status.to_owned(), line.to_owned())
}

/// Meta's report may come before the send has written that Meta took the message.
#[tokio::test]
async fn a_page_meta_could_not_deliver_says_so_in_metas_words() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::new().await?);
    let pool = &installation.pool;
    for (message, before) in [("wamid.1", "Sent"), ("wamid.2", "Sending")] {
        let page = page_by(pool, message, before).await?;
        let failed = [status_of(message, "failed", undeliverable())];
        for _ in 0..2 {
            let answer = installation.meta_reports(&failed).await?;
            assert_eq!(answer, StatusCode::OK);
            let line = says_undeliverable(message);
            assert_eq!(says(pool, page).await?, said("Error", &line), "{before}");
        }
    }
    Ok(())
}

/// Meta reports each step on its own, or several at once and not in their order.
#[tokio::test]
async fn a_page_says_that_it_arrived_and_that_it_was_read() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::new().await?);
    let pool = &installation.pool;
    let page = page_by(pool, "wamid.1", "Sent").await?;
    let arrived = "Delivery status: Delivered. Message ID: wamid.1.";
    let read = "Delivery status: Read. Message ID: wamid.1.";
    for (status, line) in [
        ("sent", TAKEN),
        ("delivered", arrived),
        ("delivered", arrived),
        ("read", read),
        ("delivered", read),
        ("read", read),
    ] {
        let report = status_of("wamid.1", status, json!({}));
        let answer = installation.meta_reports(&[report]).await?;
        assert_eq!(answer, StatusCode::OK);
        assert_eq!(says(pool, page).await?, said("Sent", line), "{status}");
    }

    let at_once = page_by(pool, "wamid.2", "Sending").await?;
    let reports = ["read", "delivered"].map(|status| status_of("wamid.2", status, json!({})));
    assert_eq!(installation.meta_reports(&reports).await?, StatusCode::OK);
    let read = "Delivery status: Read. Message ID: wamid.2.";
    assert_eq!(says(pool, at_once).await?, said("Sent", read));

    // Another server had written that it arrived, and tells the page of it after this one told
    // that it was read.
    sqlx::query(
        r#"UPDATE "WhatsAppLog" SET "status" = 'Delivered' WHERE "whatsAppMessageId" = 'wamid.2'"#,
    )
    .execute(pool)
    .await?;
    let late = status_of("wamid.2", "delivered", json!({}));
    assert_eq!(installation.meta_reports(&[late]).await?, StatusCode::OK);
    assert_eq!(says(pool, at_once).await?, said("Sent", read));
    Ok(())
}

/// Whoever answered a page has answered it, whatever is reported of its message then.
#[tokio::test]
async fn a_page_that_is_over_is_not_told() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::new().await?);
    let pool = &installation.pool;
    let mut message = 0;
    for over in ["Acknowledged", "Skipped", "Passed On", "Error"] {
        for status in ["delivered", "read", "failed"] {
            message += 1;
            let id = format!("wamid.{message}");
            let page = page_by(pool, &id, over).await?;
            let report = status_of(&id, status, undeliverable());
            assert_eq!(installation.meta_reports(&[report]).await?, StatusCode::OK);
            let is = says(pool, page).await?;
            assert_eq!(is, said(over, TAKEN), "{status}");
        }
    }
    Ok(())
}

/// The database fails for a moment once the message's log was written: Meta is asked to report it
/// again, and the page is told then.
#[tokio::test]
async fn a_page_the_database_did_not_take_is_told_when_the_report_comes_again() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::new().await?);
    let pool = &installation.pool;
    let read = "Delivery status: Read. Message ID: wamid.2.";
    for (message, status, page_status, line) in [
        ("wamid.1", "failed", "Error", says_undeliverable("wamid.1")),
        ("wamid.2", "read", "Sent", read.to_owned()),
    ] {
        let page = page_by(pool, message, "Sent").await?;
        let report = [status_of(message, status, undeliverable())];
        installation.cannot_write("UserOnCallLogTimeline").await?;
        let answer = installation.meta_reports(&report).await?;
        assert_eq!(answer, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(says(pool, page).await?, said("Sent", TAKEN));
        installation.writes_again("UserOnCallLogTimeline").await?;
        assert_eq!(installation.meta_reports(&report).await?, StatusCode::OK);
        assert_eq!(says(pool, page).await?, said(page_status, &line));
    }
    Ok(())
}

/// Meta may report a message before its answer to the send is written: it is asked to report it
/// again, and the page is told then.
#[tokio::test]
async fn a_report_that_comes_before_the_message_has_its_id_is_asked_for_again() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::new().await?);
    let pool = &installation.pool;
    let page = page_by(pool, "wamid.1", "Sending").await?;
    let set_log = async |status: &str, id: Option<&str>| {
        sqlx::query(r#"UPDATE "WhatsAppLog" SET "status" = $1, "whatsAppMessageId" = $2"#)
            .bind(status)
            .bind(id)
            .execute(pool)
            .await
    };
    set_log("Queued", None).await?;
    let report = [status_of("wamid.1", "failed", undeliverable())];
    let early = installation.meta_reports(&report).await?;
    assert_eq!(early, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(says(pool, page).await?, said("Sending", TAKEN));

    set_log("Sent", Some("wamid.1")).await?;
    assert_eq!(installation.meta_reports(&report).await?, StatusCode::OK);
    let line = says_undeliverable("wamid.1");
    assert_eq!(says(pool, page).await?, said("Error", &line));
    Ok(())
}
