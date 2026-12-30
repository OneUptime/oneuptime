//! The first state of a record is in the message about the new record: its row of the timeline is
//! no message of its own. The next state is.

use super::subscribed::{Subscribed, TestResult};
use super::*;

#[tokio::test]
async fn a_first_state_is_skipped_and_the_next_one_is_sent_once() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let incident = shop.incident(json!({})).await?;
    let episode = json!({ "title": "Checkout outage", "isVisibleOnStatusPage": true, "currentIncidentStateId": shop.state });
    let episode = shop.row("IncidentEpisode", episode).await?;
    let member = json!({ "incidentEpisodeId": episode, "incidentId": incident });
    shop.row("IncidentEpisodeMember", member).await?;
    let scheduled =
        json!({ "name": "Scheduled", "color": "#2563eb", "order": 1, "isScheduledState": true });
    let scheduled = shop.row("ScheduledMaintenanceState", scheduled).await?;
    let event = json!({
        "title": "New database",
        "currentScheduledMaintenanceStateId": scheduled,
        "startsAt": Utc::now(),
        "endsAt": Utc::now() + ChronoDuration::hours(1),
        "isVisibleOnStatusPage": true,
    });
    let event = shop.row("ScheduledMaintenance", event).await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId")
           VALUES ($1, $2)"#,
    )
    .bind(event)
    .bind(shop.page)
    .execute(&shop.pool)
    .await?;
    let next = json!({ "name": "Next", "color": "#2563eb", "order": 2 });
    let fixing = shop.row("IncidentState", next.clone()).await?;
    let ongoing = shop.row("ScheduledMaintenanceState", next).await?;

    for (kind, record, state_key, first, next, reason) in [
        (
            SubscriberNotificationJobKind::IncidentStateChanged,
            ("incidentId", incident),
            "incidentStateId",
            shop.state,
            fixing,
            "Notification already sent when the incident was created. So, incident state change notification is skipped.",
        ),
        (
            SubscriberNotificationJobKind::EpisodeStateChanged,
            ("incidentEpisodeId", episode),
            "incidentStateId",
            shop.state,
            fixing,
            "Notification already sent when the episode was created. So, episode state change notification is skipped.",
        ),
        (
            SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged,
            ("scheduledMaintenanceId", event),
            "scheduledMaintenanceStateId",
            scheduled,
            ongoing,
            "Notification already sent when the scheduled maintenance was created. So, maintenance event state change notification is skipped.",
        ),
    ] {
        let in_state = |state: Uuid| {
            json!({
                record.0: record.1,
                state_key: state,
                "startsAt": Utc::now(),
                "shouldStatusPageSubscribersBeNotified": true,
                "subscriberNotificationStatus": "Pending",
            })
        };
        let table = kind.meta().table;

        let row = shop.row(table, in_state(first)).await?;
        assert_eq!(shop.told_by(kind).await?, Vec::<Value>::new(), "{kind:?}");
        assert!(shop.emailed().await.is_empty());
        let (status, message) = shop.ended(kind, row).await?;
        assert_eq!((status.as_str(), message.as_deref()), ("Skipped", Some(reason)));

        shop.row(table, in_state(next)).await?;
        for times in [1, 0] {
            let sent = shop.told_by(kind).await?;
            let sent: Vec<&Value> = sent.iter().map(|message| &message["eventType"]).collect();
            assert_eq!(sent, vec![&json!(kind.meta().webhook_event_type); times]);
            assert_eq!(shop.emailed().await.len(), times, "{kind:?}");
        }
    }
    Ok(())
}
