//! #17815: a status page that is added to an incident while its subscribers are being told that
//! it was created.

use super::sendings::{until, Webhooks};
use super::subscribed::{merged, waiting, Subscribed, TestResult};
use super::*;
use crate::executors::status_page_subscribers::SubscriberNotificationJobKind::IncidentCreated;
use crate::test_helpers::{answered, Endpoint};
use ou_db_pg::testing::ToldWorkflows;
use std::time::Duration;

/// A second page that lists the monitor, with one subscriber and the columns of `with` on top.
async fn partner_page(shop: &Subscribed, with: Value) -> TestResult<Uuid> {
    let page = json!({
        "name": "Partner status",
        "isPublicStatusPage": true,
        "sendSubscriberNotifications": true,
        "enableEmailSubscribers": true,
    });
    let page = shop.row("StatusPage", merged(page, with)).await?;
    let resource = json!({ "statusPageId": page, "monitorId": shop.monitor, "displayName": "Checkout", "order": 1 });
    shop.row("StatusPageResource", resource).await?;
    let partner = json!({
        "statusPageId": page,
        "subscriberEmail": "partner@example.com",
        "isSubscribedToAllResources": true,
        "isSubscribedToAllEventTypes": true,
        "isSubscriptionConfirmed": true,
    });
    shop.row("StatusPageSubscriber", partner).await?;
    Ok(page)
}

/// A new incident that is limited to the shop's page.
async fn incident_on_the_shops_page(shop: &Subscribed) -> TestResult<Uuid> {
    let limited = json!({ "isScopedToStatusPages": true });
    let incident = shop
        .incident(merged(waiting(IncidentCreated), limited))
        .await?;
    let on = json!({ "incidentId": incident, "statusPageId": shop.page });
    shop.link("IncidentStatusPage", on).await?;
    Ok(incident)
}

/// The same, limited to `added` as well as soon as the first run tells the subscribers of the
/// shop's page: one of them is a webhook that adds it.
async fn incident_that_gets(shop: &Subscribed, added: Uuid) -> TestResult<Uuid> {
    let incident = incident_on_the_shops_page(shop).await?;
    let add = format!(
        r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId")
           VALUES ('{incident}', '{added}') RETURNING TRUE"#
    );
    shop.subscriber_that_asks("subscriberWebhook", add).await?;
    Ok(incident)
}

/// The pages that were told, as an incident lists them: by their IDs.
fn listed(mut pages: [Uuid; 2]) -> Value {
    pages.sort_unstable();
    json!(pages)
}

/// The pages the incident says were told, and how many it is limited to.
async fn pages_of(shop: &Subscribed, incident: Uuid) -> TestResult<(Option<Value>, i64)> {
    let pages = sqlx::query_as(
        r#"SELECT i."statusPagesNotifiedOnCreation",
                  (SELECT COUNT(*) FROM "IncidentStatusPage" WHERE "incidentId" = i."_id")
           FROM "Incident" i WHERE i."_id" = $1"#,
    );
    Ok(pages.bind(incident).fetch_one(&shop.pool).await?)
}

/// Who was sent an email since the last time.
async fn emailed(shop: &Subscribed) -> Vec<String> {
    let emails = shop.emailed().await.into_iter();
    emails.map(|(to, _)| to).collect()
}

#[tokio::test]
async fn a_page_that_is_added_meanwhile_is_told_by_the_next_run_and_nobody_twice() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let added = partner_page(&shop, json!({})).await?;
    let incident = incident_on_the_shops_page(&shop).await?;
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let webhook = json!({ "subscriberWebhook": format!("{}/0", webhooks.url) });
    shop.subscriber(webhook, true).await?;
    let workflows = ToldWorkflows::install(&shop.pool);

    // The time of the first run is up when the page is added.
    webhooks.answer(0);
    let deadline = JobDeadline::none();
    let (ran, is_added) = tokio::join!(
        run_subscriber_notification_job(&shop.deps, &deadline, IncidentCreated),
        async {
            until(|| async { Ok(webhooks.requests() == 1) }).await?;
            let on = json!({ "incidentId": incident, "statusPageId": added });
            shop.link("IncidentStatusPage", on).await?;
            deadline.end(DeadlineReason::Timeout("its time is up".to_owned()));
            webhooks.answer_all();
            TestResult::Ok(())
        }
    );
    is_added?;
    assert_eq!(ran?, 1);
    assert_eq!(shop.webhooks().await.len(), 1);
    assert_eq!(emailed(&shop).await, ["reader@example.com"]);
    let (status, message) = shop.ended(IncidentCreated, incident).await?;
    assert_eq!(status, "Pending");
    let queued = "Status pages were added to this incident while its subscribers were being sent \
                  the notification that it was created. The added pages will be sent it next.";
    assert_eq!(message.as_deref(), Some(queued));
    let told = json!([shop.page]);
    assert_eq!(pages_of(&shop, incident).await?, (Some(told), 2));
    // The workflows that watch the incident start when the notification ends, and when it waits
    // again.
    let statuses: Vec<Value> = (workflows.updated("Incident").into_iter())
        .filter_map(|(_, columns)| {
            columns
                .get("subscriberNotificationStatusOnIncidentCreated")
                .cloned()
        })
        .collect();
    assert_eq!(statuses, ["Success", "Pending"]);

    // The next run tells the added page, and the one after it nobody.
    for subscribers in [vec!["partner@example.com"], vec![]] {
        assert!(shop.told_by(IncidentCreated).await?.is_empty());
        assert_eq!(emailed(&shop).await, subscribers);
        let (status, message) = shop.ended(IncidentCreated, incident).await?;
        assert_eq!(status, "Success", "{message:?}");
        let told = listed([shop.page, added]);
        assert_eq!(pages_of(&shop, incident).await?, (Some(told), 2));
    }
    Ok(())
}

#[tokio::test]
async fn a_run_that_has_time_tells_the_added_page_itself() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let added = partner_page(&shop, json!({})).await?;
    let incident = incident_that_gets(&shop, added).await?;
    assert_eq!(shop.told_by(IncidentCreated).await?.len(), 1);
    assert_eq!(
        emailed(&shop).await,
        ["reader@example.com", "partner@example.com"]
    );
    let (status, message) = shop.ended(IncidentCreated, incident).await?;
    assert_eq!(status, "Success", "{message:?}");
    let told = listed([shop.page, added]);
    assert_eq!(pages_of(&shop, incident).await?, (Some(told), 2));
    Ok(())
}

#[tokio::test]
async fn an_added_page_that_would_tell_nobody_queues_nothing() -> TestResult {
    for tells_nobody in ["showIncidentsOnStatusPage", "sendSubscriberNotifications"] {
        let Some(shop) = Subscribed::new().await? else {
            return Ok(());
        };
        let added = partner_page(&shop, json!({ tells_nobody: false })).await?;
        let incident = incident_that_gets(&shop, added).await?;
        shop.told_by(IncidentCreated).await?;
        let (status, message) = shop.ended(IncidentCreated, incident).await?;
        assert_eq!(status, "Success", "{tells_nobody}: {message:?}");
        let told = json!([shop.page]);
        assert_eq!(pages_of(&shop, incident).await?, (Some(told), 2));
    }
    Ok(())
}

/// An incident without a record of the pages that were told counts as one of an old release, whose
/// added pages are sent nothing. So one is written also when no page was told.
#[tokio::test]
async fn an_incident_that_no_page_was_told_of_says_so() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let refuses = Endpoint::answering(|_, _| answered(400)).await?;
    let refuses = json!({ "subscriberWebhook": refuses.url });
    shop.subscriber(refuses, true).await?;
    let incident = shop.incident(waiting(IncidentCreated)).await?;
    shop.told_by(IncidentCreated).await?;
    let (status, message) = shop.ended(IncidentCreated, incident).await?;
    assert_eq!(status, "Failed", "{message:?}");
    assert_eq!(pages_of(&shop, incident).await?, (Some(json!([])), 0));
    Ok(())
}
