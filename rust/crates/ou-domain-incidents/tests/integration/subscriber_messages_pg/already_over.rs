//! Subscribers who hear of an incident for the first time when it is over are told once, and that
//! it is over (#20881).

use super::{on_a_deep_stack, Page, Shop, TestResult};
use serde_json::{json, Value};
use uuid::Uuid;

/// Where an email says that its incident is over, and where that it is new.
const RESOLVED: &str = ">Incident on Checkout is Resolved</h1>";
const NEW: &str = ">New Incident: Checkout is down</h1>";

/// An incident on the monitor, with `with` on top.
async fn declared(page: &Page, shop: &Shop, with: Value) -> TestResult<Uuid> {
    let mut incident = json!({
        "title": "Checkout is down",
        "incidentSeverityId": shop.severity,
        "monitors": [{ "_id": shop.monitor }],
    });
    for (column, value) in with.as_object().into_iter().flatten() {
        incident[column] = value.clone();
    }
    page.create("Incident", incident, json!({})).await
}

/// Moves the incident on, with its subscribers told.
async fn moved(page: &Page, incident: Uuid, state: Uuid) -> TestResult {
    let change = json!({
        "incidentId": incident,
        "incidentStateId": state,
        "shouldStatusPageSubscribersBeNotified": true,
    });
    page.create("IncidentStateTimeline", change, json!({}))
        .await?;
    Ok(())
}

/// Runs the jobs twice: the emails that were sent, by what each has of `RESOLVED` and `NEW`.
async fn emailed(page: &Page) -> TestResult<Vec<Vec<&'static str>>> {
    let before = page.mail.bodies().len();
    page.told().await?;
    page.told().await?;
    let emails = page.mail.bodies().into_iter().skip(before);
    let words = |email: String| {
        let words = [RESOLVED, NEW].into_iter();
        words.filter(|words| email.contains(words)).collect()
    };
    Ok(emails.map(words).collect())
}

#[test]
fn an_incident_that_is_over_when_it_is_first_told_is_told_as_over() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(page) = Page::new().await? else {
            return Ok(());
        };
        let shop = page.seed().await?;
        let reader = json!({
            "statusPageId": shop.status_page,
            "subscriberEmail": "reader@example.com",
            "isAddedByTeam": true,
            "isSubscribedToAllResources": true,
            "isSubscribedToAllEventTypes": true,
            "isSubscriptionConfirmed": true,
        });
        page.row("StatusPageSubscriber", reader).await?;

        // Declared for the record, the morning after.
        let over = json!({ "currentIncidentStateId": shop.resolved });
        declared(&page, &shop, over).await?;
        assert_eq!(emailed(&page).await?, [[RESOLVED]]);

        // Hidden while the team worked on it, and shown when it was over.
        let hidden = json!({ "isVisibleOnStatusPage": false });
        let hidden = declared(&page, &shop, hidden).await?;
        moved(&page, hidden, shop.acknowledged).await?;
        moved(&page, hidden, shop.resolved).await?;
        assert_eq!(emailed(&page).await?, Vec::<Vec<&str>>::new());
        let shown = json!({ "isVisibleOnStatusPage": true });
        let asks = json!({ "notifySubscribersOfIncidentCreatedOnPublish": true });
        page.update("Incident", hidden, shown, asks).await?;
        assert_eq!(emailed(&page).await?, [[RESOLVED]]);

        // One that people hear of from its beginning.
        let open = declared(&page, &shop, json!({})).await?;
        assert_eq!(emailed(&page).await?, [[NEW]]);
        moved(&page, open, shop.resolved).await?;
        assert_eq!(emailed(&page).await?, [[RESOLVED]]);

        // It is resolved before the first message is sent.
        let short = declared(&page, &shop, json!({})).await?;
        moved(&page, short, shop.resolved).await?;
        assert_eq!(emailed(&page).await?, [[NEW], [RESOLVED]]);
        Ok(())
    })
}
