//! A message that is not sent says the one reason why.

use super::subscribed::{merged, Subscribed, TestResult};
use super::SubscriberNotificationJobKind as Kind;
use super::*;

/// What a row of `kind` waiting to be sent has.
pub(super) fn waiting(kind: Kind) -> Value {
    let meta = kind.meta();
    let mut row = json!({ meta.status_col: "Pending" });
    if let Some(column) = meta.should_notify_col {
        row[column] = json!(true);
    }
    if let Some(column) = meta.create_status_col_for_update {
        row[column] = json!("Success");
    }
    if meta.requires_published {
        row["isPublished"] = json!(true);
    }
    row
}

/// A note or a state change of `record`, waiting to be sent.
pub(super) async fn about(
    shop: &Subscribed,
    kind: Kind,
    record: Value,
    state: Value,
) -> TestResult<Uuid> {
    let row = if kind.meta().table.ends_with("StateTimeline") {
        merged(state, json!({ "startsAt": Utc::now() }))
    } else {
        json!({ "note": "We are looking into it.", "postedAt": Utc::now() })
    };
    let row = merged(merged(row, record), waiting(kind));
    shop.row(kind.meta().table, row).await
}

/// The job of `kind` sends nothing about the row `id`, and says why.
async fn is_skipped(shop: &Subscribed, kind: Kind, id: Uuid, reason: &str) -> TestResult {
    assert_eq!(shop.told_by(kind).await?, Vec::<Value>::new(), "{kind:?}");
    assert!(shop.emailed().await.is_empty(), "{kind:?}");
    let (status, message) = shop.ended(kind, id).await?;
    let ended = (status.as_str(), message.as_deref());
    assert_eq!(ended, ("Skipped", Some(reason)), "{kind:?}");
    Ok(())
}

#[tokio::test]
async fn an_incident_that_is_not_told_of_says_whether_it_is_hidden_or_has_no_monitor() -> TestResult
{
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let new = waiting(Kind::IncidentCreated);
    let hidden = shop
        .incident(merged(
            new.clone(),
            json!({ "isVisibleOnStatusPage": false }),
        ))
        .await?;
    // The Dashboard finds the words of the badge by this sentence.
    let reason = "Incident is not visible on status pages. Skipping notifications to subscribers.";
    is_skipped(&shop, Kind::IncidentCreated, hidden, reason).await?;

    let private = shop
        .incident(merged(new.clone(), json!({ "isPrivate": true })))
        .await?;
    is_skipped(&shop, Kind::IncidentCreated, private, reason).await?;

    let on_no_monitor = shop.incident_on_no_monitor(new).await?;
    let reason =
        "No monitors are attached to this incident. Skipping notifications to subscribers.";
    is_skipped(&shop, Kind::IncidentCreated, on_no_monitor, reason).await?;

    let fixing = json!({ "name": "Fixing", "color": "#2563eb", "order": 2 });
    let fixing = json!({ "incidentStateId": shop.row("IncidentState", fixing).await? });
    for kind in [
        Kind::IncidentNoteCreated,
        Kind::IncidentNoteUpdated,
        Kind::IncidentStateChanged,
    ] {
        for (incident, reason) in [
            (
                hidden,
                "Incident is not visible on status page. Skipping notifications.",
            ),
            (
                on_no_monitor,
                "No monitors are attached to the related incident. Skipping notifications.",
            ),
        ] {
            let incident = json!({ "incidentId": incident });
            let row = about(&shop, kind, incident, fixing.clone()).await?;
            is_skipped(&shop, kind, row, reason).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_episode_that_is_not_told_of_says_whether_it_is_hidden_or_has_no_monitor() -> TestResult
{
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let on_a_monitor = shop.incident(json!({})).await?;
    let on_no_monitor = shop.incident_on_no_monitor(json!({})).await?;
    let hidden = "Episode is not visible on status page. Skipping notifications.";
    let no_monitor =
        "No monitors are attached to the incidents in this episode. Skipping notifications.";
    let fixing = json!({ "name": "Fixing", "color": "#2563eb", "order": 2 });
    let fixing = json!({ "incidentStateId": shop.row("IncidentState", fixing).await? });

    for (is_visible, member, reason) in [
        (false, on_a_monitor, hidden),
        (true, on_no_monitor, no_monitor),
    ] {
        let episode = json!({
            "title": "Checkout outage",
            "isVisibleOnStatusPage": is_visible,
            "currentIncidentStateId": shop.state,
        });
        let episode = merged(episode, waiting(Kind::EpisodeCreated));
        let episode = shop.row("IncidentEpisode", episode).await?;
        let member = json!({ "incidentEpisodeId": episode, "incidentId": member });
        shop.row("IncidentEpisodeMember", member).await?;
        is_skipped(&shop, Kind::EpisodeCreated, episode, reason).await?;

        for kind in [
            Kind::EpisodeNoteCreated,
            Kind::EpisodeNoteUpdated,
            Kind::EpisodeStateChanged,
        ] {
            let episode = json!({ "incidentEpisodeId": episode });
            let row = about(&shop, kind, episode, fixing.clone()).await?;
            is_skipped(&shop, kind, row, reason).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_maintenance_event_that_is_not_told_of_says_why() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let state = |name: &str| json!({ "name": name, "color": "#2563eb", "order": 1 });
    let ongoing = shop
        .row("ScheduledMaintenanceState", state("Ongoing"))
        .await?;
    let ongoing = json!({ "scheduledMaintenanceStateId": ongoing });
    let scheduled = merged(state("Scheduled"), json!({ "isScheduledState": true }));
    let scheduled = shop.row("ScheduledMaintenanceState", scheduled).await?;
    let event = json!({
        "title": "New database",
        "currentScheduledMaintenanceStateId": scheduled,
        "startsAt": Utc::now(),
        "endsAt": Utc::now() + ChronoDuration::hours(1),
        "isVisibleOnStatusPage": true,
    });
    let event = merged(event, waiting(Kind::ScheduledMaintenanceCreated));

    let hidden = json!({ "isVisibleOnStatusPage": false });
    let reason = "Notifications skipped as scheduled maintenance is not visible on status page.";
    let on_no_page =
        "No status pages are configured for this scheduled maintenance. Skipping notifications.";
    for (with, reason) in [(hidden, reason), (json!({}), on_no_page)] {
        let event = shop
            .row("ScheduledMaintenance", merged(event.clone(), with))
            .await?;
        is_skipped(&shop, Kind::ScheduledMaintenanceCreated, event, reason).await?;
        for kind in [
            Kind::ScheduledMaintenanceNoteCreated,
            Kind::ScheduledMaintenanceNoteUpdated,
            Kind::ScheduledMaintenanceStateChanged,
        ] {
            let event = json!({ "scheduledMaintenanceId": event });
            let row = about(&shop, kind, event, ongoing.clone()).await?;
            is_skipped(&shop, kind, row, reason).await?;
        }
    }

    // One that is published later waits; what is said of it meanwhile does not.
    let later = json!({ "publishOnStatusPageAt": Utc::now() + ChronoDuration::hours(1) });
    let event = shop
        .row("ScheduledMaintenance", merged(event, later))
        .await?;
    let kind = Kind::ScheduledMaintenanceCreated;
    assert_eq!(shop.told_by(kind).await?, Vec::<Value>::new());
    assert_eq!(
        shop.ended(kind, event).await?,
        ("Pending".to_string(), None)
    );
    let kind = Kind::ScheduledMaintenanceNoteCreated;
    let event = json!({ "scheduledMaintenanceId": event });
    let note = about(&shop, kind, event, ongoing).await?;
    let reason =
        "Notifications skipped as scheduled maintenance is not published on status pages yet.";
    is_skipped(&shop, kind, note, reason).await
}
