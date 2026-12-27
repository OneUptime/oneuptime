//! Subscribers can hear of a record for the first time when it is over: it was declared then, or
//! shown then, or sent again. They are told that it is over (#20881).

use super::deliveries::sent;
use super::in_order::{happened, is_now};
use super::sendings::record;
use super::subscribed::{merged, Subscribed, TestResult};
use super::SubscriberNotificationJobKind as Kind;
use super::*;
use crate::executors::status_page_subscribers::delivery_record::Settlement;
use crate::test_helpers::{answered, Endpoint};

/// The shop, and an address that takes the messages of a subscriber on Slack and of one on
/// Microsoft Teams.
async fn shop_with_chats() -> TestResult<Option<(Subscribed, Endpoint)>> {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(None);
    };
    let chats = Endpoint::answering(|_, _| answered(200)).await?;
    for (column, path) in [
        ("slackIncomingWebhookUrl", "slack"),
        ("microsoftTeamsIncomingWebhookUrl", "teams"),
    ] {
        let address = json!({ column: format!("{}/{path}", chats.url) });
        shop.subscriber(address, true).await?;
    }
    Ok(Some((shop, chats)))
}

/// A state of the project's incidents, the `order`th of them.
async fn state(shop: &Subscribed, name: &str, order: i32, with: Value) -> TestResult<Uuid> {
    let state = json!({ "name": name, "color": "#2563eb", "order": order });
    shop.row("IncidentState", merged(state, with)).await
}

/// The email about the row `id` that the shop's reader is sent by `kind`, which reaches every
/// other subscriber too.
async fn emailed(shop: &Subscribed, kind: Kind, id: Uuid) -> TestResult<String> {
    let record = sent(shop, kind, id, |_| ()).await?;
    assert_eq!(record.settlement(), Settlement::Sent, "{record:?}");
    let mut emails = std::mem::take(&mut *shop.emails.lock().await);
    match (emails.pop(), emails.is_empty()) {
        (Some((_, subject, html)), true) => {
            assert!(subject.starts_with('['), "{subject}");
            Ok(html)
        }
        (email, _) => Err(format!("{email:?} is not the only email").into()),
    }
}

/// Whether an email about an incident or an episode says that it is over, in `state`, and else
/// that it is new.
fn is_told_as_over(html: &str, state: &str) -> bool {
    let is_over = html.contains(" is over.");
    let heading = format!(" is {state}</h1>");
    assert_eq!(html.contains(&heading), is_over, "{html}");
    assert_eq!(html.contains("Current State"), is_over, "{html}");
    assert_eq!(html.contains(">New Incident: "), !is_over, "{html}");
    is_over
}

/// A state of the project's own that comes after Resolved is one of what is over. A new incident,
/// and one that somebody works on, is told as it was.
#[tokio::test]
async fn a_new_record_that_is_over_is_told_as_over_on_every_channel() -> TestResult {
    let Some((shop, chats)) = shop_with_chats().await? else {
        return Ok(());
    };
    let is_resolved = json!({ "isResolvedState": true });
    let states = [
        (shop.state, "Identified", false),
        (
            state(&shop, "Acknowledged", 2, json!({})).await?,
            "Acknowledged",
            false,
        ),
        (
            state(&shop, "Resolved", 3, is_resolved).await?,
            "Resolved",
            true,
        ),
        (
            state(&shop, "Reviewed", 4, json!({})).await?,
            "Reviewed",
            true,
        ),
    ];
    for kind in [Kind::IncidentCreated, Kind::EpisodeCreated] {
        for (times, (state, name, is_over)) in states.into_iter().enumerate() {
            let what = format!("{kind:?} in {name}");
            let in_state = json!({ "currentIncidentStateId": state });
            let id = record(&shop, kind.subject(), in_state).await?;
            let html = emailed(&shop, kind, id).await?;
            assert_eq!(is_told_as_over(&html, name), is_over, "{what}");

            let [slack, teams] = ["/slack", "/teams"].map(|path| chats.taken(path).pop());
            let slack = slack.ok_or("nothing in Slack")?.to_string();
            let line = format!("*Status:* {name}");
            assert_eq!(slack.contains(&line), is_over, "{what}: {slack}");
            let teams = teams.ok_or("nothing in Microsoft Teams")?.to_string();
            assert_eq!(teams.contains(name), is_over, "{what}: {teams}");
            // A webhook names the state of whatever it is sent.
            let webhooks = shop.webhooks().await;
            assert_eq!(webhooks.len(), 1, "{what}, sent {times} before");
            assert_eq!(webhooks[0]["data"]["state"], name, "{what}");
        }
    }
    Ok(())
}

/// Subscribers hear next what the incident came to, and in the right order: they are not told
/// before that it is over. Sent again later, the first message says it.
#[tokio::test]
async fn a_record_whose_end_is_told_next_is_told_as_new() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let resolved = state(&shop, "Resolved", 3, json!({ "isResolvedState": true })).await?;
    for (kind, next) in [
        (Kind::IncidentCreated, Kind::IncidentStateChanged),
        (Kind::IncidentCreated, Kind::IncidentNoteCreated),
        (Kind::EpisodeCreated, Kind::EpisodeStateChanged),
    ] {
        let in_state = json!({ "currentIncidentStateId": resolved });
        let id = record(&shop, kind.subject(), in_state).await?;
        let change = happened(&shop, next, id, "Acknowledged", Utc::now()).await?;
        if next == Kind::IncidentNoteCreated {
            // A note that names no state says nothing of how it stands.
            let html = emailed(&shop, kind, id).await?;
            assert!(is_told_as_over(&html, "Resolved"), "{next:?}");
            sqlx::query(
                r#"UPDATE "IncidentPublicNote" SET "postedWithIncidentStateId" = $2
                   WHERE "_id" = $1"#,
            )
            .bind(change)
            .bind(resolved)
            .execute(&shop.pool)
            .await?;
        }
        for (status, is_over) in [
            ("Pending", false),
            ("InProgress", false),
            ("Success", true),
            ("Skipped", true),
            ("Failed", true),
        ] {
            is_now(&shop, next, change, status).await?;
            let html = emailed(&shop, kind, id).await?;
            assert_eq!(
                is_told_as_over(&html, "Resolved"),
                is_over,
                "{next:?} is {status}"
            );
        }
        // A state change that nobody is to be told of.
        is_now(&shop, next, change, "Pending").await?;
        let meta = next.meta();
        let is_wanted = meta.should_notify_col.ok_or("cannot be turned off")?;
        let turned_off = format!(
            r#"UPDATE "{}" SET "{is_wanted}" = FALSE WHERE "_id" = $1"#,
            meta.table
        );
        sqlx::query(sqlx::AssertSqlSafe(turned_off))
            .bind(change)
            .execute(&shop.pool)
            .await?;
        let html = emailed(&shop, kind, id).await?;
        assert!(is_told_as_over(&html, "Resolved"), "{next:?} is turned off");
    }
    Ok(())
}

/// The email about a maintenance event that is sent late, by Retry or as a reminder, says how the
/// event stands.
#[tokio::test]
async fn the_email_about_maintenance_names_the_state_it_is_in() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let kind = Kind::ScheduledMaintenanceCreated;
    let event = record(&shop, kind.subject(), json!({})).await?;
    let status = |state: &str| format!(">{state}<");
    let html = emailed(&shop, kind, event).await?;
    assert!(html.contains(&status("Scheduled")), "{html}");

    let ongoing =
        json!({ "name": "Ongoing", "color": "#2563eb", "order": 2, "isOngoingState": true });
    let ongoing = shop.row("ScheduledMaintenanceState", ongoing).await?;
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = $2
           WHERE "_id" = $1"#,
    )
    .bind(event)
    .bind(ongoing)
    .execute(&shop.pool)
    .await?;
    let html = emailed(&shop, kind, event).await?;
    assert!(html.contains(&status("Ongoing")), "{html}");
    assert!(!html.contains(&status("Scheduled")), "{html}");
    Ok(())
}
