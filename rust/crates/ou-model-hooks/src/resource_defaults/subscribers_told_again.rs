//! Telling every subscriber of a status page again (#18834). Retry of a notification that fell
//! short goes on with the subscribers who were not sent it. Whoever wants everybody told says so
//! in the request that queues it.

use super::*;

/// Every notification to the subscribers of status pages: the table of the record it is about,
/// the column that says how it stands, and the one with its message.
pub const SUBSCRIBER_NOTIFICATIONS: [(&str, &str, &str); 15] = [
    (
        "Incident",
        "subscriberNotificationStatusOnIncidentCreated",
        "subscriberNotificationStatusMessage",
    ),
    (
        "Incident",
        "subscriberNotificationStatusOnPostmortemPublished",
        "subscriberNotificationStatusMessageOnPostmortemPublished",
    ),
    (
        "IncidentPublicNote",
        "subscriberNotificationStatusOnNoteCreated",
        "subscriberNotificationStatusMessage",
    ),
    (
        "IncidentPublicNote",
        "subscriberNotificationStatusOnNoteUpdated",
        "subscriberNotificationStatusMessageOnNoteUpdated",
    ),
    (
        "IncidentStateTimeline",
        "subscriberNotificationStatus",
        "subscriberNotificationStatusMessage",
    ),
    (
        "IncidentEpisode",
        "subscriberNotificationStatusOnEpisodeCreated",
        "subscriberNotificationStatusMessage",
    ),
    (
        "IncidentEpisodePublicNote",
        "subscriberNotificationStatusOnNoteCreated",
        "subscriberNotificationStatusMessage",
    ),
    (
        "IncidentEpisodePublicNote",
        "subscriberNotificationStatusOnNoteUpdated",
        "subscriberNotificationStatusMessageOnNoteUpdated",
    ),
    (
        "IncidentEpisodeStateTimeline",
        "subscriberNotificationStatus",
        "subscriberNotificationStatusMessage",
    ),
    (
        "ScheduledMaintenance",
        "subscriberNotificationStatusOnEventScheduled",
        "subscriberNotificationStatusMessage",
    ),
    (
        "ScheduledMaintenancePublicNote",
        "subscriberNotificationStatusOnNoteCreated",
        "subscriberNotificationStatusMessage",
    ),
    (
        "ScheduledMaintenancePublicNote",
        "subscriberNotificationStatusOnNoteUpdated",
        "subscriberNotificationStatusMessageOnNoteUpdated",
    ),
    (
        "ScheduledMaintenanceStateTimeline",
        "subscriberNotificationStatus",
        "subscriberNotificationStatusMessage",
    ),
    (
        "StatusPageAnnouncement",
        "subscriberNotificationStatus",
        "subscriberNotificationStatusMessage",
    ),
    (
        "StatusPageAnnouncement",
        "subscriberNotificationStatusOnAnnouncementUpdated",
        "subscriberNotificationStatusMessageOnAnnouncementUpdated",
    ),
];

/// Misc data key with which an update that queues a notification again asks to have it sent to
/// every subscriber, also to those who got it
/// (`SubscriberNotificationResend.toAllSubscribersMiscDataKey`).
pub const SUBSCRIBERS_ALL_AGAIN_KEY: &str = "sendNotificationToAllSubscribersAgain";

/// What stands on such a notification until it is sent. The worker knows it by these words.
pub const SUBSCRIBERS_ALL_AGAIN_QUEUED_MESSAGE: &str =
    "Queued to be sent again to every subscriber, including those who already got it.";

/// Marks a notification that is queued for every subscriber again.
#[derive(Debug, Clone, Copy)]
struct SubscribersAllAgainHooks;

#[async_trait]
impl ModelHooks for SubscribersAllAgainHooks {
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if !is_strict_yes(update_by.misc_data_props.get(SUBSCRIBERS_ALL_AGAIN_KEY)) {
            return Ok(());
        }
        for (table, status, message) in SUBSCRIBER_NOTIFICATIONS {
            if table != ctx.table.table_name || !queues_notification(&update_by.data, status) {
                continue;
            }
            let data = &mut update_by.data;
            data.insert(
                message.to_owned(),
                json!(SUBSCRIBERS_ALL_AGAIN_QUEUED_MESSAGE),
            );
            if status == "subscriberNotificationStatusOnIncidentCreated" {
                data.insert("statusPagesNotifiedOnCreation".to_owned(), json!([]));
            }
        }
        Ok(())
    }
}

/// Registers the hook that takes [`SUBSCRIBERS_ALL_AGAIN_KEY`] beside each table's own hooks.
pub fn register_subscribers_told_again_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    let mut tables = SUBSCRIBER_NOTIFICATIONS.map(|(table, _, _)| table).to_vec();
    tables.dedup();
    for table in tables {
        registry.register_additional(table, Arc::new(SubscribersAllAgainHooks))?;
    }
    Ok(())
}
