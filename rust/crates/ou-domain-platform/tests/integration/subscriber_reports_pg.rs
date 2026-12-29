//! Whether an email subscriber gets the status page's reports, on PostgreSQL (#12474): a choice of
//! its own on the Subscribe and Update Subscription pages, whatever else the page lets its
//! subscribers choose.

use crate::common::{send, send_json, TestResult};
use crate::subscriber_contacts_pg::{page, Page};
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

impl Page {
    /// Signs somebody new up, with `choices` beside their address: their subscription, and
    /// whether it gets the reports.
    async fn sign_up_with(&self, choices: Value) -> TestResult<(Uuid, bool)> {
        let mut body = choices;
        body["subscriberEmail"] = json!(format!("{}@example.com", Uuid::new_v4().simple()));
        let path = format!("/api/status-page/subscribe/{}", self.id);
        let signed_up = send_json(&self.router, Method::POST, &path, &[], &body).await?;
        assert_eq!(signed_up.status, StatusCode::OK, "{}", signed_up.text()?);
        let id = signed_up.json()?["subscriberId"].clone();
        let id = Uuid::parse_str(id.as_str().ok_or("no subscription")?)?;
        Ok((id, self.gets_reports(id).await?))
    }

    async fn gets_reports(&self, subscriber: Uuid) -> TestResult<bool> {
        Ok(sqlx::query_scalar(
            r#"SELECT "isSubscribedToReports" FROM "StatusPageSubscriber" WHERE "_id" = $1"#,
        )
        .bind(subscriber)
        .fetch_one(&self.pool)
        .await?)
    }

    /// What the page gives its new subscribers from now on.
    async fn gives_reports_to_new_ones(&self, gives_them: bool) -> TestResult {
        sqlx::query(
            r#"UPDATE "StatusPage" SET "sendReportsToNewSubscribers" = $2 WHERE "_id" = $1"#,
        )
        .bind(self.id)
        .bind(gives_them)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// Whoever signs up gets the reports as they say, or else as the page gives them to new
/// subscribers. That goes for a page that leaves neither resources nor event types to them too.
#[tokio::test]
async fn whoever_signs_up_gets_the_reports_they_ask_for_or_what_the_page_gives() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    let mut signed_up = Vec::new();
    // A page that never said otherwise gives them.
    for (gives_them, change) in [(true, None), (false, Some(false)), (true, Some(true))] {
        if let Some(change) = change {
            page.gives_reports_to_new_ones(change).await?;
        }
        for (choices, gets_them) in [
            (json!({}), gives_them),
            (json!({ "isSubscribedToReports": null }), gives_them),
            (json!({ "isSubscribedToReports": true }), true),
            (json!({ "isSubscribedToReports": false }), false),
        ] {
            let said = choices.to_string();
            let (id, reports) = page.sign_up_with(choices).await?;
            assert_eq!(
                reports, gets_them,
                "{said}, the page gives them: {gives_them}"
            );
            signed_up.push((id, gets_them));
        }
    }
    // What the page gives new ones is not taken from those it has.
    for (id, gets_them) in signed_up {
        assert_eq!(page.gets_reports(id).await?, gets_them, "{id}");
    }
    Ok(())
}

/// The Update Subscription page shows whether the subscriber gets the reports, and stops them
/// alone: everything else they get stays as it is. The page leaves them neither resources nor
/// event types to choose.
#[tokio::test]
async fn a_subscriber_stops_the_reports_and_nothing_else() -> TestResult {
    let page = ou_testkit::or_skip!(page().await?);
    let (subscriber, token) = (Uuid::new_v4(), "e".repeat(64));
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId",
               "subscriberEmail", "unsubscribeToken", "isSubscriptionConfirmed",
               "isSubscribedToAllEventTypes", "statusPageEventTypes", "language")
           VALUES ($1, 1, $2, $3, 'ann@example.com', $4, true, false, '["Incident"]', 'de')"#,
    )
    .bind(subscriber)
    .bind(page.project)
    .bind(page.id)
    .bind(&token)
    .execute(&page.pool)
    .await?;
    let everything_else = || {
        sqlx::query_scalar::<_, Value>(
            r#"SELECT to_jsonb(s) - 'isSubscribedToReports' - 'updatedAt' - 'version'
               FROM "StatusPageSubscriber" s"#,
        )
        .fetch_one(&page.pool)
    };
    let before = everything_else().await?;
    let link = format!("{}/{subscriber}/{token}", page.id);
    let held = || async {
        let path = format!("/api/status-page/get-subscription/{link}");
        let answer = send(&page.router, Method::POST, &path, &[], None).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
        TestResult::Ok(answer.json()?["isSubscribedToReports"].clone())
    };
    // They were subscribed before there was a choice, and get the reports.
    assert_eq!(held().await?, json!(true));

    let path = format!("/api/status-page/update-subscription/{link}");
    for (change, gets_them) in [
        (json!({ "isSubscribedToReports": false }), false),
        // Neither says anything of the reports.
        (json!({ "isUnsubscribed": false }), false),
        (
            json!({ "language": "de", "isSubscribedToReports": null }),
            false,
        ),
        // As the page sends it: a page that leaves no event types to choose takes none.
        (
            json!({ "data": { "isSubscribedToReports": true, "isSubscribedToAllEventTypes": true } }),
            true,
        ),
        (
            json!({ "isSubscribedToReports": false, "isUnsubscribed": false }),
            false,
        ),
    ] {
        let saved = send_json(&page.router, Method::PUT, &path, &[], &change).await?;
        assert_eq!(saved.status, StatusCode::OK, "{change}: {}", saved.text()?);
        assert_eq!(held().await?, json!(gets_them), "{change}");
        assert_eq!(page.gets_reports(subscriber).await?, gets_them, "{change}");
        assert_eq!(everything_else().await?, before, "{change}");
    }
    Ok(())
}
