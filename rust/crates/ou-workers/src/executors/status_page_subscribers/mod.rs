//! Status page subscriber notification engine across all 19 worker jobs
//! (`#14049`, matching Node's `Common/Server/Utils/StatusPage/*` and
//! `App/FeatureSet/Workers/Jobs/{Incident,IncidentEpisode,ScheduledMaintenance,Announcement,StatusPage,EmailRollup}/*`):
//!
//! 1. **16 event/update/note/timeline/postmortem/announcement/maintenance jobs**:
//!    - Scoped status page resolution (`IncidentStatusPageScope`, direct &
//!      monitor-group `StatusPageResource` lookup, episode member union).
//!    - Atomic hook-free CAS claim (`Pending -> InProgress`, optional `claimedAt`,
//!      optional `alsoSet` skipping pending update notifications).
//!    - Update-vs-create coordination (wait if create is `InProgress`, skip if
//!      create is `Pending` or announcement is not yet shown).
//!    - One record's notifications in the order in which it all happened: a
//!      later one waits until the older ones have ended (`waiting.rs`).
//!    - Keyset-paginated subscriber reads enforcing `isSubscriptionConfirmed`,
//!      `isUnsubscribed`, `limitSubscribersToPrivateUsers`, and
//!      `allowedSubscriberEmailDomains`, auto-minting 64-hex `unsubscribeToken`.
//!    - Per-subscriber resource intersection & `statusPageEventTypes` filtering.
//!    - Per-channel delivery: Email (custom `ProjectSMTPConfig` + custom
//!      `StatusPageSubscriberNotificationTemplate` gated on custom SMTP,
//!      `BlankTemplate.hbs` / 15 default `.hbs` templates, Markdown -> HTML,
//!      subscriber reader language), SMS (`ChannelDispatcher::send_sms` with
//!      `ProjectCallSMSConfig` & credential redaction), unsigned SSRF-pinned
//!      Webhook (public-only unless `isAddedByTeam`), Slack mrkdwn blocks,
//!      Microsoft Teams MessageCard — with scoped Email/SMS deduplication
//!      (releasing on send failure) and bounded concurrency (`SEND_CONCURRENCY`).
//!    - `Incident.statusPagesNotifiedOnCreation` checkpointing & feed entries.
//! 2. **Job #11 (`ScheduledMaintenance:SendSubscriberRemindersOnEventScheduled`)**:
//!    advances `nextSubscriberNotificationBeforeTheEventAt` from `Recurring[]`,
//!    checks visibility/blocked project, writes `ScheduledMaintenanceFeed`, and
//!    fans out to subscribers. A run that ends before the last of them is gone on
//!    with by the next, until the maintenance starts.
//! 3. **Job #17 (`StatusPage:SendReportToSubscribers`)**: calendar-aware
//!    `sendNextReportBy` advancement (`ou_tz::Tz`), uncapped
//!    `MonitorStatusTimeline` uptime/downtime aggregation across resources &
//!    groups, scoped incident counts, `StatusPageSubscriberReport.hbs` (or
//!    custom Handlebars report template) emailed to confirmed subscribers. A
//!    report that did not reach all of them is gone on with by the next run,
//!    until the page's next one is due, and its card says so.
//! 4. **Job #18 (`StatusPageSubscriber:TimeoutStuckNotifications`)**: 40-minute
//!    cutoff (`JOB_TIMEOUT_IN_MS (30m) + 10m`) matching Node's
//!    `SubscriberNotificationTiming.STUCK_AFTER_IN_MS`.
//! 5. **Job #19 (`EmailRollup:FlushDueRollups`)**: owner-email burst rollup
//!    scanning `UserNotificationEmailRollupItem`, atomically claiming
//!    `UserNotificationEmailRollupBatch`, re-checking `TeamMember` +
//!    `UserNotificationSetting.alertByEmail` + verified `UserEmail`, rendering
//!    `NotificationRollup.hbs`, and emailing project owners.

use self::delivery_record::Channel;
use crate::executors::incident_custom_fields::IncidentCustomFields;
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::{HeldPermit, PermitRequest, Semaphore};
use ou_config::EnvSource;
use ou_i18n::ServerTranslator;
use ou_markdown::escape::safe_html_escape;
use ou_model_hooks::resource_defaults::StatusPageEventType;
use ou_model_hooks::subscriber_templates::{fill_placeholders, is_custom_field_variable};
use ou_notifications::subscriber_messages::{DefaultNames, MessageValue};
use ou_tz::Tz;
use rand::RngCore;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

mod added_pages;
mod delivery;
mod delivery_record;
mod event_on_page;
mod event_payload;
mod feed_text;
mod field_pictures;
mod own_email;
mod own_texts;
mod pages;
mod public_note_reach;
mod reminders;
mod report_period;
mod reports;
mod rollup_email;
mod rollups;
mod sending;
mod skip_reasons;
#[cfg(test)]
mod tests;
mod turn;
mod undelivered_reports;
mod waiting;
mod webhook_body;

pub use event_payload::run_subscriber_notification_job;
pub use public_note_reach::{
    why_a_public_note_tells_nobody, PublicNoteNothingSentReason, PublicNoteOn,
};
pub use reminders::send_scheduled_maintenance_subscriber_reminders;
pub use report_period::{
    resolve_status_page_report_period, StatusPageReportPeriod, StatusPageReportPeriodTexts,
};
pub use reports::{
    build_test_status_page_report, merge_time_intervals_secs, send_status_page_reports,
    TestReportRefusal, TestStatusPageReport, STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE,
    STATUS_PAGE_GONE_MESSAGE, STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE,
};
pub use rollups::flush_due_email_rollups;
pub(crate) use sending::remove_old_sendings;
pub use undelivered_reports::{undelivered_report, UndeliveredReport};

const BATCH_LIMIT: i64 = 100;
const SUBSCRIBER_BATCH_SIZE: i64 = 1000;
const DEFAULT_SEND_CONCURRENCY: usize = 20;
/// Environment variable bounding how many notifications of one project a subscriber
/// notification job may send concurrently (`SubscriberNotificationRunLimit.ts`, `#14693`).
pub const SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT_ENV: &str =
    "SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT";
/// Default maximum concurrent subscriber notification sends per project (`2`).
pub const DEFAULT_MAX_CONCURRENT_SENDS_PER_PROJECT: usize = 2;
/// Distributed semaphore namespace for per-project subscriber notification slots
/// (matches Node's `SubscriberNotificationRunLimit.PROJECT_NAMESPACE`).
pub const SUBSCRIBER_PROJECT_SLOT_NAMESPACE: &str = "subscriber-notification-project";
/// TTL for a held per-project subscriber send slot (`PERMIT_TTL_IN_MS`, 2 minutes).
pub const SUBSCRIBER_PROJECT_SLOT_TTL: Duration = Duration::from_secs(2 * 60);
/// `SubscriberNotificationTiming.SEND_WINDOW_IN_MS` (20 minutes): stop starting
/// new subscriber sends after 20 minutes so the 30-minute job settles cleanly.
pub(crate) const SUBSCRIBER_SEND_WINDOW: Duration = Duration::from_secs(20 * 60);
const EMAIL_ROLLUP_FLUSH_AFTER_MINUTES: i64 = 5;
const EMAIL_ROLLUP_EPOCH_MINUTES: i64 = 5;
const EMAIL_ROLLUP_MAX_ITEMS_PER_BATCH: i64 = 500;
const EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK: i64 = 50;
const EMPTY_VALUE_MARK: &str = "\u{2014}";
const REPORT_GROUP_INDENT_PX: i64 = 16;

/// Describes one of the 16 event-driven status page subscriber notification jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriberNotificationJobKind {
    /// `Incident:SendNotificationToSubscribers`
    IncidentCreated,
    /// `Incident:SendPostmortemNotificationToSubscribers`
    IncidentPostmortemPublished,
    /// `IncidentPublicNote:SendNotificationToSubscribers`
    IncidentNoteCreated,
    /// `IncidentPublicNote:SendUpdateNotificationToSubscribers`
    IncidentNoteUpdated,
    /// `IncidentStateTimeline:SendNotificationToSubscribers`
    IncidentStateChanged,
    /// `IncidentEpisode:SendNotificationToSubscribers`
    EpisodeCreated,
    /// `IncidentEpisodePublicNote:SendNotificationToSubscribers`
    EpisodeNoteCreated,
    /// `IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers`
    EpisodeNoteUpdated,
    /// `IncidentEpisodeStateTimeline:SendNotificationToSubscribers`
    EpisodeStateChanged,
    /// `ScheduledMaintenance:SendNotificationToSubscribers`
    ScheduledMaintenanceCreated,
    /// `ScheduledMaintenancePublicNote:SendNotificationToSubscribers`
    ScheduledMaintenanceNoteCreated,
    /// `ScheduledMaintenancePublicNote:SendUpdateNotificationToSubscribers`
    ScheduledMaintenanceNoteUpdated,
    /// `ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers`
    ScheduledMaintenanceStateChanged,
    /// `Announcement:SendNotificationToSubscribers`
    AnnouncementCreated,
    /// `Announcement:SendUpdateNotificationToSubscribers`
    AnnouncementUpdated,
}

#[derive(Debug, Clone, Copy)]
struct JobMetadata {
    table: &'static str,
    status_col: &'static str,
    msg_col: &'static str,
    should_notify_col: Option<&'static str>,
    claimed_at_col: Option<&'static str>,
    also_skip_update_col: Option<(&'static str, &'static str)>,
    create_status_col_for_update: Option<&'static str>,
    requires_published: bool,
    status_page_event_type: StatusPageEventType,
    custom_template_event_type: &'static str,
    default_hbs_template: &'static str,
    webhook_event_type: &'static str,
    visibility_col: &'static str,
}

impl SubscriberNotificationJobKind {
    /// Every one of them.
    pub(crate) const ALL: [Self; 15] = [
        Self::IncidentCreated,
        Self::IncidentPostmortemPublished,
        Self::IncidentNoteCreated,
        Self::IncidentNoteUpdated,
        Self::IncidentStateChanged,
        Self::EpisodeCreated,
        Self::EpisodeNoteCreated,
        Self::EpisodeNoteUpdated,
        Self::EpisodeStateChanged,
        Self::ScheduledMaintenanceCreated,
        Self::ScheduledMaintenanceNoteCreated,
        Self::ScheduledMaintenanceNoteUpdated,
        Self::ScheduledMaintenanceStateChanged,
        Self::AnnouncementCreated,
        Self::AnnouncementUpdated,
    ];

    /// Canonical cron job name used as the per-project semaphore key prefix
    /// (`SubscriberNotificationRunLimit.takeProjectSlot`).
    pub const fn job_name(self) -> &'static str {
        match self {
            Self::IncidentCreated => "Incident:SendNotificationToSubscribers",
            Self::IncidentPostmortemPublished => "Incident:SendPostmortemNotificationToSubscribers",
            Self::IncidentNoteCreated => "IncidentPublicNote:SendNotificationToSubscribers",
            Self::IncidentNoteUpdated => "IncidentPublicNote:SendUpdateNotificationToSubscribers",
            Self::IncidentStateChanged => "IncidentStateTimeline:SendNotificationToSubscribers",
            Self::EpisodeCreated => "IncidentEpisode:SendNotificationToSubscribers",
            Self::EpisodeNoteCreated => "IncidentEpisodePublicNote:SendNotificationToSubscribers",
            Self::EpisodeNoteUpdated => {
                "IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers"
            }
            Self::EpisodeStateChanged => {
                "IncidentEpisodeStateTimeline:SendNotificationToSubscribers"
            }
            Self::ScheduledMaintenanceCreated => {
                "ScheduledMaintenance:SendNotificationToSubscribers"
            }
            Self::ScheduledMaintenanceNoteCreated => {
                "ScheduledMaintenancePublicNote:SendNotificationToSubscribers"
            }
            Self::ScheduledMaintenanceNoteUpdated => {
                "ScheduledMaintenancePublicNote:SendUpdateNotificationToSubscribers"
            }
            Self::ScheduledMaintenanceStateChanged => {
                "ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers"
            }
            Self::AnnouncementCreated => "Announcement:SendNotificationToSubscribers",
            Self::AnnouncementUpdated => "Announcement:SendUpdateNotificationToSubscribers",
        }
    }

    const fn meta(self) -> JobMetadata {
        match self {
            Self::IncidentCreated => JobMetadata {
                table: "Incident",
                status_col: "subscriberNotificationStatusOnIncidentCreated",
                msg_col: "subscriberNotificationStatusMessage",
                should_notify_col: Some("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated"),
                claimed_at_col: Some("subscriberNotificationClaimedAtOnIncidentCreated"),
                also_skip_update_col: None,
                create_status_col_for_update: None,
                requires_published: false,
                status_page_event_type: StatusPageEventType::Incident,
                custom_template_event_type: "Subscriber Incident Created",
                default_hbs_template: "SubscriberIncidentCreated.hbs",
                webhook_event_type: "IncidentCreated",
                visibility_col: "showIncidentsOnStatusPage",
            },
            Self::IncidentPostmortemPublished => JobMetadata {
                table: "Incident",
                status_col: "subscriberNotificationStatusOnPostmortemPublished",
                msg_col: "subscriberNotificationStatusMessageOnPostmortemPublished",
                should_notify_col: Some("notifySubscribersOnPostmortemPublished"),
                claimed_at_col: Some("subscriberNotificationClaimedAtOnPostmortemPublished"),
                also_skip_update_col: None,
                create_status_col_for_update: None,
                requires_published: false,
                status_page_event_type: StatusPageEventType::Incident,
                custom_template_event_type: "Subscriber Incident Postmortem Published",
                default_hbs_template: "SubscriberIncidentPostmortemCreated.hbs",
                webhook_event_type: "IncidentPostmortemPublished",
                visibility_col: "showIncidentsOnStatusPage",
            },
            Self::IncidentNoteCreated => JobMetadata {
                table: "IncidentPublicNote",
                status_col: "subscriberNotificationStatusOnNoteCreated",
                msg_col: "subscriberNotificationStatusMessage",
                should_notify_col: Some("shouldStatusPageSubscribersBeNotifiedOnNoteCreated"),
                claimed_at_col: None,
                also_skip_update_col: Some((
                    "subscriberNotificationStatusOnNoteUpdated",
                    "subscriberNotificationStatusMessageOnNoteUpdated",
                )),
                create_status_col_for_update: None,
                requires_published: true,
                status_page_event_type: StatusPageEventType::Incident,
                custom_template_event_type: "Subscriber Incident Note Created",
                default_hbs_template: "SubscriberIncidentNoteCreated.hbs",
                webhook_event_type: "IncidentNoteCreated",
                visibility_col: "showIncidentsOnStatusPage",
            },
            Self::IncidentNoteUpdated => JobMetadata {
                table: "IncidentPublicNote",
                status_col: "subscriberNotificationStatusOnNoteUpdated",
                msg_col: "subscriberNotificationStatusMessageOnNoteUpdated",
                should_notify_col: None,
                claimed_at_col: None,
                also_skip_update_col: None,
                create_status_col_for_update: Some("subscriberNotificationStatusOnNoteCreated"),
                requires_published: true,
                status_page_event_type: StatusPageEventType::Incident,
                custom_template_event_type: "Subscriber Incident Note Updated",
                default_hbs_template: "SubscriberIncidentNoteUpdated.hbs",
                webhook_event_type: "IncidentNoteUpdated",
                visibility_col: "showIncidentsOnStatusPage",
            },
            Self::IncidentStateChanged => JobMetadata {
                table: "IncidentStateTimeline",
                status_col: "subscriberNotificationStatus",
                msg_col: "subscriberNotificationStatusMessage",
                should_notify_col: Some("shouldStatusPageSubscribersBeNotified"),
                claimed_at_col: None,
                also_skip_update_col: None,
                create_status_col_for_update: None,
                requires_published: false,
                status_page_event_type: StatusPageEventType::Incident,
                custom_template_event_type: "Subscriber Incident State Changed",
                default_hbs_template: "SubscriberIncidentStateChanged.hbs",
                webhook_event_type: "IncidentStateChanged",
                visibility_col: "showIncidentsOnStatusPage",
            },
            Self::EpisodeCreated => JobMetadata {
                table: "IncidentEpisode",
                status_col: "subscriberNotificationStatusOnEpisodeCreated",
                msg_col: "subscriberNotificationStatusMessage",
                should_notify_col: Some("shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated"),
                claimed_at_col: Some("subscriberNotificationClaimedAtOnEpisodeCreated"),
                also_skip_update_col: None,
                create_status_col_for_update: None,
                requires_published: false,
                status_page_event_type: StatusPageEventType::Incident,
                custom_template_event_type: "Subscriber Episode Created",
                default_hbs_template: "SubscriberEpisodeCreated.hbs",
                webhook_event_type: "EpisodeCreated",
                visibility_col: "showEpisodesOnStatusPage",
            },
            Self::EpisodeNoteCreated => JobMetadata {
                table: "IncidentEpisodePublicNote",
                status_col: "subscriberNotificationStatusOnNoteCreated",
                msg_col: "subscriberNotificationStatusMessage",
                should_notify_col: Some("shouldStatusPageSubscribersBeNotifiedOnNoteCreated"),
                claimed_at_col: None,
                also_skip_update_col: Some((
                    "subscriberNotificationStatusOnNoteUpdated",
                    "subscriberNotificationStatusMessageOnNoteUpdated",
                )),
                create_status_col_for_update: None,
                requires_published: true,
                status_page_event_type: StatusPageEventType::Incident,
                custom_template_event_type: "Subscriber Episode Note Created",
                default_hbs_template: "SubscriberEpisodeNoteCreated.hbs",
                webhook_event_type: "EpisodeNoteCreated",
                visibility_col: "showEpisodesOnStatusPage",
            },
            Self::EpisodeNoteUpdated => JobMetadata {
                table: "IncidentEpisodePublicNote",
                status_col: "subscriberNotificationStatusOnNoteUpdated",
                msg_col: "subscriberNotificationStatusMessageOnNoteUpdated",
                should_notify_col: None,
                claimed_at_col: None,
                also_skip_update_col: None,
                create_status_col_for_update: Some("subscriberNotificationStatusOnNoteCreated"),
                requires_published: true,
                status_page_event_type: StatusPageEventType::Incident,
                custom_template_event_type: "Subscriber Episode Note Updated",
                default_hbs_template: "SubscriberEpisodeNoteUpdated.hbs",
                webhook_event_type: "EpisodeNoteUpdated",
                visibility_col: "showEpisodesOnStatusPage",
            },
            Self::EpisodeStateChanged => JobMetadata {
                table: "IncidentEpisodeStateTimeline",
                status_col: "subscriberNotificationStatus",
                msg_col: "subscriberNotificationStatusMessage",
                should_notify_col: Some("shouldStatusPageSubscribersBeNotified"),
                claimed_at_col: None,
                also_skip_update_col: None,
                create_status_col_for_update: None,
                requires_published: false,
                status_page_event_type: StatusPageEventType::Incident,
                custom_template_event_type: "Subscriber Episode State Changed",
                default_hbs_template: "SubscriberEpisodeStateChanged.hbs",
                webhook_event_type: "EpisodeStateChanged",
                visibility_col: "showEpisodesOnStatusPage",
            },
            Self::ScheduledMaintenanceCreated => JobMetadata {
                table: "ScheduledMaintenance",
                status_col: "subscriberNotificationStatusOnEventScheduled",
                msg_col: "subscriberNotificationStatusMessage",
                should_notify_col: Some("shouldStatusPageSubscribersBeNotifiedOnEventCreated"),
                claimed_at_col: None,
                also_skip_update_col: None,
                create_status_col_for_update: None,
                requires_published: false,
                status_page_event_type: StatusPageEventType::ScheduledEvent,
                custom_template_event_type: "Subscriber Scheduled Maintenance Created",
                default_hbs_template: "SubscriberScheduledMaintenanceEventCreated.hbs",
                webhook_event_type: "ScheduledMaintenanceCreated",
                visibility_col: "showScheduledMaintenanceEventsOnStatusPage",
            },
            Self::ScheduledMaintenanceNoteCreated => JobMetadata {
                table: "ScheduledMaintenancePublicNote",
                status_col: "subscriberNotificationStatusOnNoteCreated",
                msg_col: "subscriberNotificationStatusMessage",
                should_notify_col: Some("shouldStatusPageSubscribersBeNotifiedOnNoteCreated"),
                claimed_at_col: None,
                also_skip_update_col: Some((
                    "subscriberNotificationStatusOnNoteUpdated",
                    "subscriberNotificationStatusMessageOnNoteUpdated",
                )),
                create_status_col_for_update: None,
                requires_published: true,
                status_page_event_type: StatusPageEventType::ScheduledEvent,
                custom_template_event_type: "Subscriber Scheduled Maintenance Note Created",
                default_hbs_template: "SubscriberScheduledMaintenanceEventNoteCreated.hbs",
                webhook_event_type: "ScheduledMaintenanceNoteCreated",
                visibility_col: "showScheduledMaintenanceEventsOnStatusPage",
            },
            Self::ScheduledMaintenanceNoteUpdated => JobMetadata {
                table: "ScheduledMaintenancePublicNote",
                status_col: "subscriberNotificationStatusOnNoteUpdated",
                msg_col: "subscriberNotificationStatusMessageOnNoteUpdated",
                should_notify_col: None,
                claimed_at_col: None,
                also_skip_update_col: None,
                create_status_col_for_update: Some("subscriberNotificationStatusOnNoteCreated"),
                requires_published: true,
                status_page_event_type: StatusPageEventType::ScheduledEvent,
                custom_template_event_type: "Subscriber Scheduled Maintenance Note Updated",
                default_hbs_template: "SubscriberScheduledMaintenanceEventNoteUpdated.hbs",
                webhook_event_type: "ScheduledMaintenanceNoteUpdated",
                visibility_col: "showScheduledMaintenanceEventsOnStatusPage",
            },
            Self::ScheduledMaintenanceStateChanged => JobMetadata {
                table: "ScheduledMaintenanceStateTimeline",
                status_col: "subscriberNotificationStatus",
                msg_col: "subscriberNotificationStatusMessage",
                should_notify_col: Some("shouldStatusPageSubscribersBeNotified"),
                claimed_at_col: None,
                also_skip_update_col: None,
                create_status_col_for_update: None,
                requires_published: false,
                status_page_event_type: StatusPageEventType::ScheduledEvent,
                custom_template_event_type: "Subscriber Scheduled Maintenance State Changed",
                default_hbs_template: "SubscriberScheduledMaintenanceEventStateChanged.hbs",
                webhook_event_type: "ScheduledMaintenanceStateChanged",
                visibility_col: "showScheduledMaintenanceEventsOnStatusPage",
            },
            Self::AnnouncementCreated => JobMetadata {
                table: "StatusPageAnnouncement",
                status_col: "subscriberNotificationStatus",
                msg_col: "subscriberNotificationStatusMessage",
                should_notify_col: Some("shouldStatusPageSubscribersBeNotified"),
                claimed_at_col: None,
                also_skip_update_col: None,
                create_status_col_for_update: None,
                requires_published: false,
                status_page_event_type: StatusPageEventType::Announcement,
                custom_template_event_type: "Subscriber Announcement Created",
                default_hbs_template: "SubscriberAnnouncementCreated.hbs",
                webhook_event_type: "AnnouncementCreated",
                visibility_col: "showAnnouncementsOnStatusPage",
            },
            Self::AnnouncementUpdated => JobMetadata {
                table: "StatusPageAnnouncement",
                status_col: "subscriberNotificationStatusOnAnnouncementUpdated",
                msg_col: "subscriberNotificationStatusMessageOnAnnouncementUpdated",
                should_notify_col: None,
                claimed_at_col: None,
                also_skip_update_col: None,
                create_status_col_for_update: Some("subscriberNotificationStatus"),
                requires_published: false,
                status_page_event_type: StatusPageEventType::Announcement,
                custom_template_event_type: "Subscriber Announcement Updated",
                default_hbs_template: "SubscriberAnnouncementUpdated.hbs",
                webhook_event_type: "AnnouncementUpdated",
                visibility_col: "showAnnouncementsOnStatusPage",
            },
        }
    }
}

/// What a notification is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subject {
    Incident,
    Episode,
    Maintenance,
    Announcement,
}

impl Subject {
    /// What a page that does not show it does not show.
    const fn in_plural(self) -> &'static str {
        match self {
            Self::Incident => "incidents",
            Self::Episode => "episodes",
            Self::Maintenance => "scheduled maintenance events",
            Self::Announcement => "announcements",
        }
    }
}

impl SubscriberNotificationJobKind {
    const fn subject(self) -> Subject {
        match self {
            Self::IncidentCreated
            | Self::IncidentPostmortemPublished
            | Self::IncidentNoteCreated
            | Self::IncidentNoteUpdated
            | Self::IncidentStateChanged => Subject::Incident,
            Self::EpisodeCreated
            | Self::EpisodeNoteCreated
            | Self::EpisodeNoteUpdated
            | Self::EpisodeStateChanged => Subject::Episode,
            Self::ScheduledMaintenanceCreated
            | Self::ScheduledMaintenanceNoteCreated
            | Self::ScheduledMaintenanceNoteUpdated
            | Self::ScheduledMaintenanceStateChanged => Subject::Maintenance,
            Self::AnnouncementCreated | Self::AnnouncementUpdated => Subject::Announcement,
        }
    }

    /// The column of its row that names what the notification is about.
    const fn record_column(self) -> &'static str {
        match self {
            Self::IncidentCreated
            | Self::IncidentPostmortemPublished
            | Self::EpisodeCreated
            | Self::ScheduledMaintenanceCreated
            | Self::AnnouncementCreated
            | Self::AnnouncementUpdated => "_id",
            Self::IncidentNoteCreated | Self::IncidentNoteUpdated | Self::IncidentStateChanged => {
                "incidentId"
            }
            Self::EpisodeNoteCreated | Self::EpisodeNoteUpdated | Self::EpisodeStateChanged => {
                "incidentEpisodeId"
            }
            Self::ScheduledMaintenanceNoteCreated
            | Self::ScheduledMaintenanceNoteUpdated
            | Self::ScheduledMaintenanceStateChanged => "scheduledMaintenanceId",
        }
    }

    /// The column of its row that names the state the message tells of: the one the record moved to,
    /// or the one a note was posted with.
    const fn state_column(self) -> Option<&'static str> {
        match self {
            Self::IncidentStateChanged | Self::EpisodeStateChanged => Some("incidentStateId"),
            Self::ScheduledMaintenanceStateChanged => Some("scheduledMaintenanceStateId"),
            Self::IncidentNoteCreated => Some("postedWithIncidentStateId"),
            Self::ScheduledMaintenanceNoteCreated => Some("postedWithScheduledMaintenanceStateId"),
            _ => None,
        }
    }

    /// The message is the first about its record: it says that there is one.
    const fn is_of_new_record(self) -> bool {
        matches!(
            self,
            Self::IncidentCreated
                | Self::EpisodeCreated
                | Self::ScheduledMaintenanceCreated
                | Self::AnnouncementCreated
        )
    }

    const fn is_state_change(self) -> bool {
        matches!(
            self,
            Self::IncidentStateChanged
                | Self::EpisodeStateChanged
                | Self::ScheduledMaintenanceStateChanged
        )
    }

    /// The message tells what a public note says now, after it was edited.
    const fn is_note_update(self) -> bool {
        matches!(
            self,
            Self::IncidentNoteUpdated
                | Self::EpisodeNoteUpdated
                | Self::ScheduledMaintenanceNoteUpdated
        )
    }
}

#[derive(Debug, Clone, Default)]
struct LoadedStatusPage {
    id: Uuid,
    project_id: Uuid,
    /// What its visitors know it by: its title, or its name when it has none.
    name: String,
    /// What the team knows it by: its name in the dashboard, or its title.
    dashboard_name: String,
    is_public: bool,
    url: String,
    logo_url: String,
    footer_text: Option<String>,
    default_language: String,
    smtp_config_id: Option<Uuid>,
    call_sms_config_id: Option<Uuid>,
    /// It shows what the notification is about, as its settings have it.
    shows_event: bool,
    send_subscriber_notifications: bool,
    allow_choose_resources: bool,
    allow_choose_event_types: bool,
    limit_to_private_users: bool,
    allowed_email_domains: Vec<String>,
    subscriber_timezones: Vec<String>,
    show_incidents: bool,
    only_show_scoped_incidents: bool,
}

#[derive(Debug, Clone)]
struct LoadedSubscriber {
    id: Uuid,
    email: Option<String>,
    phone: Option<String>,
    webhook: Option<String>,
    slack_webhook: Option<String>,
    teams_webhook: Option<String>,
    is_subscribed_to_all_resources: bool,
    is_subscribed_to_all_event_types: bool,
    event_types: Vec<String>,
    is_subscribed_to_reports: bool,
    unsubscribe_token: String,
    is_added_by_team: bool,
    language: Option<String>,
}

impl LoadedSubscriber {
    /// With no address but those on `channels`.
    fn only_on(self, channels: &[Channel]) -> Self {
        let on = |channel, address: Option<String>| address.filter(|_| channels.contains(&channel));
        Self {
            email: on(Channel::Email, self.email),
            phone: on(Channel::Sms, self.phone),
            slack_webhook: on(Channel::Slack, self.slack_webhook),
            teams_webhook: on(Channel::MicrosoftTeams, self.teams_webhook),
            webhook: on(Channel::Webhook, self.webhook),
            ..self
        }
    }

    /// Whether the page's reports go to them: by email, unless they turned them off. The event
    /// types they picked say nothing about it.
    const fn gets_reports(&self) -> bool {
        self.is_subscribed_to_reports && self.gave(Channel::Email)
    }

    /// Whether they gave an address on `channel`.
    const fn gave(&self, channel: Channel) -> bool {
        match channel {
            Channel::Email => self.email.is_some(),
            Channel::Sms => self.phone.is_some(),
            Channel::Slack => self.slack_webhook.is_some(),
            Channel::MicrosoftTeams => self.teams_webhook.is_some(),
            Channel::Webhook => self.webhook.is_some(),
        }
    }
}

#[derive(Debug, Clone)]
struct SubscriberBatch {
    subscribers: Vec<LoadedSubscriber>,
    rows_fetched: usize,
    last_id: Option<Uuid>,
}

/// What a notification tells of its event, read once for every page and subscriber.
#[derive(Debug, Clone, Default)]
struct EventNotificationPayload {
    project_id: Uuid,
    title: String,
    description: MessageValue,
    details_path: String,
    /// Without the project's prefix; empty for an event that has none.
    incident_number: String,
    severity_name: Option<String>,
    severity_color: Option<String>,
    /// The state the event is in, or the one this message tells that it moved to.
    state_name: Option<String>,
    state_color: Option<String>,
    /// The message tells of the state: it is a state change, or a note posted with one.
    is_new_state: bool,
    /// The message is the first about an incident or an episode that is over: it says so.
    is_over: bool,
    note: Option<MessageValue>,
    /// Only in the message that publishes it: see `postmortem_in`.
    postmortem: Option<MessageValue>,
    posted_at: Option<DateTime<Utc>>,
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
    /// The scheduled event was given a time to be published at.
    has_publish_time: bool,
    incident_labels: Vec<String>,
    incident_custom_fields: IncidentCustomFields,
    /// The monitors of a scheduled event or an announcement, whose pages are
    /// those that list them (or `explicit_page_ids`). An incident or an
    /// episode reaches its pages through `incident_reaches` instead.
    monitor_ids: Vec<Uuid>,
    /// Where an incident, or each incident of an episode, reaches: its
    /// monitors and the pages it is limited to (`pages.rs`).
    /// `None` for scheduled events and announcements.
    incident_reaches: Option<Vec<IncidentReach>>,
    explicit_page_ids: Option<Vec<Uuid>>,
    already_notified_pages: HashSet<String>,
    incident_id: Option<Uuid>,
    episode_id: Option<Uuid>,
    scheduled_maintenance_id: Option<Uuid>,
    announcement_id: Option<Uuid>,
}

impl EventNotificationPayload {
    /// The postmortem, for the message that publishes it. No other message about the incident
    /// may hold it: nobody has said that it may leave the team.
    fn postmortem_in(&self, kind: SubscriberNotificationJobKind) -> Option<&MessageValue> {
        self.postmortem
            .as_ref()
            .filter(|_| kind == SubscriberNotificationJobKind::IncidentPostmortemPublished)
    }

    /// The names OneUptime itself gives the states of what this is about.
    const fn state_names(&self) -> DefaultNames {
        if self.scheduled_maintenance_id.is_some() {
            DefaultNames::MaintenanceStates
        } else {
            DefaultNames::IncidentStates
        }
    }

    /// The state the event is in, in words. One it moved to and that was deleted since is
    /// "Updated".
    fn state(&self, translator: &ServerTranslator) -> String {
        match &self.state_name {
            Some(name) => self.state_names().in_language(name, translator),
            None if self.is_new_state => translator.translate_text("Updated"),
            None => String::new(),
        }
    }

    /// That state, when this message tells of it.
    fn told_state(&self, translator: &ServerTranslator) -> Option<String> {
        (self.is_new_state || self.is_over).then(|| self.state(translator))
    }

    /// The severity in words, `none` for an event that has none.
    fn severity(&self, none: &str, translator: &ServerTranslator) -> String {
        match self
            .severity_name
            .as_deref()
            .filter(|name| !name.is_empty())
        {
            Some(name) => DefaultNames::IncidentSeverities.in_language(name, translator),
            None => none.to_owned(),
        }
    }
}

/// What decides which status pages one incident reaches (Node's
/// `IncidentStatusPageReach`): the monitors it is on, and the pages it is
/// limited to: `None` for an incident that is not limited to any, and an empty
/// list for a scope whose pages were all deleted, which reaches nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IncidentReach {
    monitor_ids: Vec<Uuid>,
    scoped_page_ids: Option<Vec<Uuid>>,
}

/// The time zones a page's subscribers read its dates in (`StatusPage.subscriberTimezones`),
/// each one once. None when it chose none, and its dates are then written in Node's six.
fn parse_subscriber_timezones(raw: Option<&Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw.and_then(Value::as_array).into_iter().flatten() {
        let name = item
            .as_str()
            .or_else(|| item.get("value").and_then(Value::as_str))
            .map(str::trim)
            .filter(|name| name.parse::<Tz>().is_ok());
        if let Some(name) = name.filter(|name| !out.iter().any(|known| known == name)) {
            out.push(name.to_string());
        }
    }
    out
}

/// Compiles a plain-text custom subscriber template (`{{ key }}`) without HTML escaping (Node's
/// `SubscriberNotificationTemplateCompiler.compileTemplate`).
pub fn compile_plain_template(template: &str, vars: &Map<String, Value>) -> String {
    fill_placeholders(template, |name| variable_text(vars, name))
}

/// Compiles a custom email HTML body template (`{{ key }}`), HTML-escaping plain
/// values while inserting `safe_html_keys` verbatim (matching Node's
/// `compileEmailBodyTemplate`). The custom fields' values are HTML already: escaped text, or the
/// HTML a rich text field was rendered to.
pub fn compile_email_body_template(
    template: &str,
    vars: &Map<String, Value>,
    safe_html_keys: &HashSet<&str>,
) -> String {
    fill_placeholders(template, |name| {
        variable_text(vars, name).map(|text| {
            if safe_html_keys.contains(name) || is_custom_field_variable(name) {
                text
            } else {
                safe_html_escape(&text)
            }
        })
    })
}

/// What a template variable says: empty for one without a value, none for a name that is no
/// variable of this message, whose placeholder is left as written. A custom field is reached by
/// its path (`incident.customFields.<key>`, or the older `customFields.<key>`).
fn variable_text(vars: &Map<String, Value>, name: &str) -> Option<String> {
    let value = vars.get(name).or_else(|| {
        let mut parts = name.split('.');
        let first = vars.get(parts.next()?)?;
        parts.try_fold(first, |value, part| value.get(part))
    })?;
    match value {
        Value::Null => Some(String::new()),
        other => value_to_string(other),
    }
}

fn value_to_string(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_allowed_domains(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    raw.split(|c: char| c == ',' || c.is_whitespace() || c == ';')
        .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn email_matches_allowed_domains(email: &str, allowed: &[String]) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let Some((_, domain)) = email.trim().rsplit_once('@') else {
        return false;
    };
    let domain = domain.to_ascii_lowercase();
    allowed
        .iter()
        .any(|a| domain == *a || domain.ends_with(&format!(".{a}")))
}

fn is_valid_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn mint_unsubscribe_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn normalize_phone_key(phone: &str) -> String {
    let mut out = String::with_capacity(phone.len());
    for ch in phone.chars() {
        if ch.is_ascii_digit() || (ch == '+' && out.is_empty()) {
            out.push(ch);
        }
    }
    out
}

/// Reads `SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT` (default `2`, min `1`,
/// `#14693`).
pub fn max_concurrent_sends_per_project_from_env(env: &EnvSource) -> usize {
    let mut warnings = Vec::new();
    let parsed = env.parse_int(
        SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT_ENV,
        i64::try_from(DEFAULT_MAX_CONCURRENT_SENDS_PER_PROJECT).unwrap_or(2),
        Some(1),
        None,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    usize::try_from(parsed)
        .unwrap_or(DEFAULT_MAX_CONCURRENT_SENDS_PER_PROJECT)
        .max(1)
}

/// Outcome of requesting one of a project's concurrent subscriber send slots
/// (`SubscriberNotificationRunLimit.takeProjectSlot`, `#14693`).
#[derive(Debug)]
pub enum ProjectSlotOutcome {
    /// A slot was acquired (or Valkey was unavailable so sending proceeds fail-open).
    Acquired(Option<HeldPermit>),
    /// The project already holds all `SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT`
    /// slots for this job; leave the notification Pending and move on to other projects.
    Busy,
}

/// Requests one of `project_id`'s concurrent subscriber send slots for `job_name`.
pub async fn take_project_slot(
    semaphore: &Semaphore,
    job_name: &str,
    project_id: Uuid,
    limit: usize,
) -> ProjectSlotOutcome {
    let limit_u32 = u32::try_from(limit.max(1)).unwrap_or(u32::MAX);
    let key = format!("{job_name}:{}", project_id.to_string().to_ascii_lowercase());
    let mut request = PermitRequest::new(SUBSCRIBER_PROJECT_SLOT_NAMESPACE, key, limit_u32);
    request.lock_timeout = Some(SUBSCRIBER_PROJECT_SLOT_TTL);
    request.acquire_attempts_limit = Some(1);
    request.acquire_timeout = Some(Duration::from_secs(5));
    request.retry_interval = Some(Duration::from_millis(50));

    match semaphore.acquire_permit(request).await {
        Ok(permit) => ProjectSlotOutcome::Acquired(Some(permit)),
        Err(err) if err.is_timeout() => {
            tracing::debug!(
                job = job_name,
                project_id = %project_id,
                limit = limit_u32,
                "{job_name}: project {project_id} already has {limit_u32} notification(s) being sent; leaving this one Pending."
            );
            ProjectSlotOutcome::Busy
        }
        Err(err) => {
            tracing::warn!(
                job = job_name,
                project_id = %project_id,
                error = %err,
                "{job_name}: could not take a slot for project {project_id}; sending without one."
            );
            ProjectSlotOutcome::Acquired(None)
        }
    }
}

/// Releases a previously acquired per-project subscriber send slot.
pub async fn release_project_slot(
    semaphore: &Semaphore,
    permit: Option<HeldPermit>,
    job_name: &str,
    project_id: Uuid,
) {
    let Some(permit) = permit else {
        return;
    };
    if let Err(err) = semaphore.release_permit(&permit).await {
        tracing::warn!(
            job = job_name,
            project_id = %project_id,
            error = %err,
            "{job_name}: could not release the slot of project {project_id}."
        );
    }
}
