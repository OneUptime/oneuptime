//! The entry in the feed of an incident, an episode or a maintenance event after its subscribers
//! were told something: which message it was and whether everyone got it, and beside it what went
//! out on each status page.

use super::delivery_record::{DeliveryRecord, Settlement};
use super::{
    EventNotificationPayload, Subject, SubscriberNotificationJobKind as Kind,
    STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE,
};
use crate::executors::support::ExecutorDeps;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_i18n::ServerTranslator;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::DashboardUrl;
use ou_notifications::subscriber_messages::MessageValue;
use std::sync::Arc;
use uuid::Uuid;

const ENTRY_TYPE: &str = "SubscriberNotificationSent";
const BLUE: &str = "#3b82f6";
const RED: &str = "#ef4444";
const YELLOW: &str = "#ffbf53";

/// Beside the entry of a reminder that did not come to its last subscriber.
const NEXT_RUN_GOES_ON: &str =
    "OneUptime goes on with the others in the next minute, until the maintenance starts.";

const NOT_SENT_FOR_THE_CREATION: &str =
    "📧 **No notification sent to subscribers** for the creation of ";

/// Writes the entry of the notification `kind` about `payload`. An announcement has no feed.
pub(super) async fn write_feed_entry(
    deps: &ExecutorDeps,
    kind: Kind,
    payload: &EventNotificationPayload,
    record: &DeliveryRecord,
) {
    let (event_type, id) = match kind.subject() {
        Subject::Incident => (WorkspaceEventType::Incident, payload.incident_id),
        Subject::Episode => (WorkspaceEventType::IncidentEpisode, payload.episode_id),
        Subject::Maintenance => (
            WorkspaceEventType::ScheduledMaintenance,
            payload.scheduled_maintenance_id,
        ),
        Subject::Announcement => return,
    };
    let Some(id) = id else {
        return;
    };
    let about = WorkspaceRecord::new(payload.project_id.to_string(), event_type, id.to_string());
    let settlement = record.settlement();
    // The incident's channel knows of the change itself; that somebody did not hear of it is news
    // there. What its first notification and its postmortem did is in the feed alone.
    let is_news = settlement == Settlement::FellShort
        && kind.subject() == Subject::Incident
        && !matches!(
            kind,
            Kind::IncidentCreated | Kind::IncidentPostmortemPublished
        );
    let more = more_information(kind, payload.note.as_ref(), record);
    let said = |link: &MarkdownText| sentence(kind, settlement, payload, link);
    write_entry(deps, &about, settlement, said, more, is_news).await;
}

/// Writes that the subscribers of the maintenance event `id` were reminded of it, or `Err` with
/// why they were not.
pub(super) async fn write_reminder_entry(
    deps: &ExecutorDeps,
    project_id: Uuid,
    id: Uuid,
    reminded: Result<&DeliveryRecord, &'static str>,
) {
    let (settlement, more) = match reminded {
        Ok(record) => {
            let more = more_information(Kind::ScheduledMaintenanceCreated, None, record);
            let goes_on = FeedMarkdown::as_markdown(NEXT_RUN_GOES_ON);
            let more = if record.is_cut_short() {
                FeedMarkdown::join(&[(&more).into(), (&goes_on).into()], "\n\n")
            } else {
                more
            };
            (record.settlement(), more)
        }
        Err(reason) => (Settlement::Skipped, FeedMarkdown::as_markdown(reason)),
    };
    write_reminder(deps, project_id, id, settlement, more).await;
}

/// Writes that nobody is reminded of the maintenance event `id` any more, and `why`.
/// `is_with_some`: some of the subscribers were reminded before.
pub(super) async fn write_given_up_reminder(
    deps: &ExecutorDeps,
    project_id: Uuid,
    id: Uuid,
    is_with_some: bool,
    why: &'static str,
) {
    let settlement = if is_with_some {
        Settlement::FellShort
    } else {
        Settlement::Skipped
    };
    let more = FeedMarkdown::as_markdown(why);
    write_reminder(deps, project_id, id, settlement, more).await;
}

async fn write_reminder(
    deps: &ExecutorDeps,
    project_id: Uuid,
    id: Uuid,
    settlement: Settlement,
    more: MarkdownText,
) {
    let (before, after) = match settlement {
        Settlement::Sent => (
            "🗓️ **Reminder Notification Sent to Subscribers for ",
            "**:\nReminder notification sent to status page subscribers for this maintenance event.",
        ),
        Settlement::FellShort => (
            "🗓️ **Not every subscriber was sent the reminder** for ",
            ".",
        ),
        Settlement::Skipped => (
            "🗓️ **No Reminder Notification Sent to Subscribers for ",
            "**",
        ),
    };
    let about = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::ScheduledMaintenance,
        id.to_string(),
    );
    let said = |link: &MarkdownText| FeedMarkdown::template(&[before, after], &[link.into()]);
    write_entry(deps, &about, settlement, said, more, false).await;
}

/// Writes the entry that says `said` of the link to `about`. `is_news`: its channels hear of it.
async fn write_entry(
    deps: &ExecutorDeps,
    about: &WorkspaceRecord,
    settlement: Settlement,
    said: impl Fn(&MarkdownText) -> MarkdownText,
    more_information: MarkdownText,
    is_news: bool,
) {
    let feeds = RecordFeeds::new(
        DashboardUrl::from_env(&deps.env),
        Arc::clone(&deps.workspace_messaging),
    );
    let link = match feeds.name(&deps.service, about).await {
        Ok(name) => name.markdown(),
        Err(error) => {
            tracing::error!(
                record_id = %about.id,
                %error,
                "The feed could not be told what a status page's subscribers were sent"
            );
            return;
        }
    };
    let color = match settlement {
        Settlement::Sent => BLUE,
        Settlement::FellShort => RED,
        Settlement::Skipped => YELLOW,
    };
    let mut entry = RecordEntry::new(ENTRY_TYPE, said(&link).into_string())
        .color(color)
        .more_information(Some(more_information.into_string()));
    if is_news {
        entry = entry.posted();
    }
    feeds.write(&deps.service, about, entry).await;
}

/// What the entry of a notification says, with the link to what it is about.
fn sentence(
    kind: Kind,
    settlement: Settlement,
    payload: &EventNotificationPayload,
    link: &MarkdownText,
) -> MarkdownText {
    use Settlement::{FellShort, Sent, Skipped};
    let (before, after) = match kind {
        Kind::IncidentCreated => match settlement {
            Sent => (
                "📧 **Subscriber Incident Created Notification Sent for ",
                "**:\nNotification sent to status page subscribers because this incident was created.",
            ),
            FellShort => (
                "📧 **Subscriber Incident Created Notification Failed for some subscribers of ",
                "**:\nNot every status page subscriber was sent the notification that this incident was created. Retry sends it only to the subscribers who were not sent it yet.",
            ),
            Skipped => (NOT_SENT_FOR_THE_CREATION, "."),
        },
        Kind::EpisodeCreated => match settlement {
            Sent => (
                "📧 **Subscriber Episode Created Notification Sent for ",
                "**:\nNotification sent to status page subscribers because this episode was created.",
            ),
            FellShort => (
                "📧 **Not every subscriber was sent the notification** that ",
                " was created.",
            ),
            Skipped => (NOT_SENT_FOR_THE_CREATION, "."),
        },
        Kind::ScheduledMaintenanceCreated => match (settlement, payload.has_publish_time) {
            (Sent, false) => (
                "📧 **Subscriber Scheduled Maintenance Scheduled Notification Sent for ",
                "**:\nNotification sent to status page subscribers because this scheduled maintenance was created.",
            ),
            (Sent, true) => (
                "📧 **Subscriber Scheduled Maintenance Scheduled Notification Sent for ",
                "**:\nNotification sent to status page subscribers because this scheduled maintenance was published on its status pages.",
            ),
            (FellShort, false) => (
                "📧 **Not every subscriber was sent the notification** that ",
                " was created.",
            ),
            (FellShort, true) => (
                "📧 **Not every subscriber was sent the notification** that ",
                " was published on its status pages.",
            ),
            (Skipped, _) => (NOT_SENT_FOR_THE_CREATION, "."),
        },
        Kind::IncidentPostmortemPublished => match settlement {
            Sent => (
                "📧 **Subscriber Incident Postmortem Notification Sent for ",
                "**:\nNotification sent to status page subscribers because postmortem was published for this incident.",
            ),
            FellShort => (
                "📧 **Not every subscriber was sent the postmortem notification** for ",
                ".",
            ),
            Skipped => (
                "📧 **No postmortem notification sent to subscribers** for ",
                ".",
            ),
        },
        Kind::IncidentNoteCreated
        | Kind::EpisodeNoteCreated
        | Kind::ScheduledMaintenanceNoteCreated => match settlement {
            Sent => (
                "📧 **Notification sent to subscribers** because a public note is added to this ",
                ".",
            ),
            FellShort => (
                "📧 **Not every subscriber was sent the notification** that a public note is added to this ",
                ".",
            ),
            Skipped => (
                "📧 **No notification sent to subscribers** for the public note on ",
                ".",
            ),
        },
        Kind::IncidentNoteUpdated
        | Kind::EpisodeNoteUpdated
        | Kind::ScheduledMaintenanceNoteUpdated => match settlement {
            Sent => (
                "📧 **Notification sent to subscribers** because a public note was updated on this ",
                ".",
            ),
            FellShort => (
                "📧 **Not every subscriber was sent the notification** that a public note was updated on this ",
                ".",
            ),
            Skipped => (
                "📧 **No notification sent to subscribers** for the updated public note on ",
                ".",
            ),
        },
        Kind::IncidentStateChanged
        | Kind::EpisodeStateChanged
        | Kind::ScheduledMaintenanceStateChanged => {
            let before = match settlement {
                Sent => "📧 **Status Page Subscribers have been notified** about the state change of the ",
                FellShort => "📧 **Not every Status Page Subscriber was notified** about the state change of the ",
                Skipped => "📧 **No notification sent to subscribers** for the state change of ",
            };
            let state = payload.state(&ServerTranslator::for_reader(Some("en")));
            return FeedMarkdown::template(
                &[before, " to **", "**"],
                &[link.into(), (&state).into()],
            );
        }
        Kind::AnnouncementCreated | Kind::AnnouncementUpdated => {
            return MarkdownText::default();
        }
    };
    FeedMarkdown::template(&[before, after], &[link.into()])
}

/// What stands beside the entry: the note, what went out on each status page or why nothing did,
/// and the custom field values that went with it.
fn more_information(
    kind: Kind,
    note: Option<&MessageValue>,
    record: &DeliveryRecord,
) -> MarkdownText {
    let first = if record.is_project_blocked {
        FeedMarkdown::as_markdown(STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE)
    } else if record.settlement() == Settlement::Skipped {
        FeedMarkdown::as_markdown(match kind.subject() {
            Subject::Incident if kind == Kind::IncidentCreated => "Subscriber notifications were skipped because every associated status page either does not send notifications to its subscribers, hides incidents, is left out by this incident's status page scope, was already sent this notification, or had no matching subscribers.",
            Subject::Incident => "Subscriber notifications were skipped because every associated status page either does not send notifications to its subscribers, hides incidents, is left out by this incident's status page scope, or had no matching subscribers.",
            Subject::Episode => "Subscriber notifications were skipped because every associated status page either does not send notifications to its subscribers, hides episodes, is left out by the status page scope of the episode's incidents, or had no matching subscribers.",
            Subject::Maintenance => "Subscriber notifications were skipped because all associated status pages either do not send notifications to their subscribers, hide maintenance events, or had no matching subscribers.",
            Subject::Announcement => "",
        })
    } else if let Some(note) = note {
        let note = FeedMarkdown::as_markdown(&note.markdown);
        FeedMarkdown::template(&["**Public Note:**\n\n", ""], &[(&note).into()])
    } else {
        MarkdownText::default()
    };
    let parts = [first, record.markdown(), record.custom_fields_sent.clone()];
    let parts: Vec<MarkdownArg<'_>> = parts
        .iter()
        .filter(|part| !part.is_empty())
        .map(MarkdownArg::from)
        .collect();
    FeedMarkdown::join(&parts, "\n\n")
}
