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
//!    fans out to subscribers.
//! 3. **Job #17 (`StatusPage:SendReportToSubscribers`)**: calendar-aware
//!    `sendNextReportBy` advancement (`ou_tz::Tz`), uncapped
//!    `MonitorStatusTimeline` uptime/downtime aggregation across resources &
//!    groups, scoped incident counts, `StatusPageSubscriberReport.hbs` (or
//!    custom Handlebars report template) emailed to confirmed subscribers.
//! 4. **Job #18 (`StatusPageSubscriber:TimeoutStuckNotifications`)**: 40-minute
//!    cutoff (`JOB_TIMEOUT_IN_MS (30m) + 10m`) matching Node's
//!    `SubscriberNotificationTiming.STUCK_AFTER_IN_MS`.
//! 5. **Job #19 (`EmailRollup:FlushDueRollups`)**: owner-email burst rollup
//!    scanning `UserNotificationEmailRollupItem`, atomically claiming
//!    `UserNotificationEmailRollupBatch`, re-checking `TeamMember` +
//!    `UserNotificationSetting.alertByEmail` + verified `UserEmail`, rendering
//!    `NotificationRollup.hbs`, and emailing project owners.

use crate::executors::incident_custom_fields::IncidentCustomFields;
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::{HeldPermit, PermitRequest, Semaphore};
use ou_config::EnvSource;
use ou_markdown::escape::safe_html_escape;
use ou_markdown::fit::convert_markdown_tables_for_slack;
use ou_model_hooks::subscriber_templates::{fill_placeholders, is_custom_field_variable};
use ou_tz::Tz;
use rand::RngCore;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

mod delivery;
mod event_payload;
mod reports;
mod rollups;
#[cfg(test)]
mod tests;

pub use event_payload::run_subscriber_notification_job;
pub use reports::{
    build_test_status_page_report, compute_initial_next_report_date, compute_next_reminder_time,
    compute_next_report_date, merge_time_intervals_secs, resolve_status_page_report_period,
    send_scheduled_maintenance_subscriber_reminders, send_status_page_reports,
    StatusPageReportPeriod, StatusPageReportPeriodTexts, TestReportRefusal, TestStatusPageReport,
    STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE, STATUS_PAGE_GONE_MESSAGE,
    STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE,
};
pub use rollups::{build_email_rollup_template_vars, flush_due_email_rollups};

use delivery::{
    deliver_event_to_subscribers, load_custom_template, query_subscribers_batch,
    write_subscriber_notification_feed, CustomTemplateRow, DeliveryReport,
};
use event_payload::{
    load_eligible_status_pages, load_event_payload, load_status_pages, resolve_pages_for_reaches,
    resolve_resources_by_page,
};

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
const SUBSCRIBER_SEND_WINDOW: Duration = Duration::from_secs(20 * 60);
const WEBHOOK_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(30);
const WEBHOOK_MAX_ATTEMPTS: usize = 3;
const EMAIL_ROLLUP_FLUSH_AFTER_MINUTES: i64 = 5;
const EMAIL_ROLLUP_EPOCH_MINUTES: i64 = 5;
const EMAIL_ROLLUP_MAX_ITEMS_PER_BATCH: i64 = 500;
const EMAIL_ROLLUP_MAX_ROWS_RENDERED: usize = 100;
const EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK: usize = 50;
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
    status_page_event_type: &'static str,
    custom_template_event_type: &'static str,
    default_hbs_template: &'static str,
    webhook_event_type: &'static str,
    visibility_col: &'static str,
}

impl SubscriberNotificationJobKind {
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
                status_page_event_type: "Incident",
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
                status_page_event_type: "Incident",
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
                status_page_event_type: "Incident",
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
                status_page_event_type: "Incident",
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
                status_page_event_type: "Incident",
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
                status_page_event_type: "Incident",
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
                status_page_event_type: "Incident",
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
                status_page_event_type: "Incident",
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
                status_page_event_type: "Incident",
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
                status_page_event_type: "Scheduled Event",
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
                status_page_event_type: "Scheduled Event",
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
                status_page_event_type: "Scheduled Event",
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
                status_page_event_type: "Scheduled Event",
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
                status_page_event_type: "Announcement",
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
                status_page_event_type: "Announcement",
                custom_template_event_type: "Subscriber Announcement Updated",
                default_hbs_template: "SubscriberAnnouncementUpdated.hbs",
                webhook_event_type: "AnnouncementUpdated",
                visibility_col: "showAnnouncementsOnStatusPage",
            },
        }
    }
}

#[derive(Debug, Clone)]
struct LoadedStatusPage {
    id: Uuid,
    project_id: Uuid,
    name: String,
    is_public: bool,
    url: String,
    logo_url: String,
    footer_text: String,
    default_language: String,
    smtp_config_id: Option<Uuid>,
    call_sms_config_id: Option<Uuid>,
    send_subscriber_notifications: bool,
    allow_choose_resources: bool,
    allow_choose_event_types: bool,
    allow_choose_categories: bool,
    limit_to_private_users: bool,
    allowed_email_domains: Vec<String>,
    subscriber_timezones: Vec<String>,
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
    all_categories: bool,
    category_ids: HashSet<Uuid>,
    event_types: Vec<String>,
    unsubscribe_token: String,
    is_added_by_team: bool,
    language: Option<String>,
}

#[derive(Debug, Clone)]
struct SubscriberBatch {
    subscribers: Vec<LoadedSubscriber>,
    rows_fetched: usize,
    last_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
struct EventNotificationPayload {
    project_id: Uuid,
    title: String,
    description_markdown: String,
    summary_markdown: String,
    details_path: String,
    incident_number: String,
    severity_name: Option<String>,
    severity_color: Option<String>,
    state_name: Option<String>,
    state_color: Option<String>,
    note_markdown: Option<String>,
    postmortem_markdown: Option<String>,
    posted_at: Option<DateTime<Utc>>,
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
    incident_labels: Vec<String>,
    incident_custom_fields: IncidentCustomFields,
    /// The monitors of a scheduled event or an announcement, whose pages are
    /// those that list them (or `explicit_page_ids`). An incident or an
    /// episode reaches its pages through `incident_reaches` instead.
    monitor_ids: Vec<Uuid>,
    /// Where an incident, or each incident of an episode, reaches: its
    /// monitors and the pages it is limited to (`resolve_pages_for_reaches`).
    /// `None` for scheduled events and announcements.
    incident_reaches: Option<Vec<IncidentReach>>,
    explicit_page_ids: Option<Vec<Uuid>>,
    already_notified_pages: HashSet<String>,
    incident_id: Option<Uuid>,
    episode_id: Option<Uuid>,
    scheduled_maintenance_id: Option<Uuid>,
    announcement_id: Option<Uuid>,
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

/// The resources each status page lists, by page: each resource's id and the
/// name the page shows it under.
type ResourcesByPage = HashMap<Uuid, Vec<(Uuid, String)>>;

/// The status pages a set of incidents reaches (Node's
/// `ResolvedIncidentStatusPages`).
#[derive(Debug, Default)]
struct ReachedStatusPages {
    /// The resources each reached page lists that the incidents affect, only
    /// those their scope lets through: a page reached through one incident of
    /// an episode lists only that incident's resources.
    resources_by_page: ResourcesByPage,
    /// Whether any of the incidents is limited to status pages: email and SMS
    /// then go once per address across the pages of the send.
    is_scoped: bool,
}

/// Computes a contrasting badge text color (`#000000` or `#ffffff`) for a hex
/// background color, matching Node's `Color.shouldUseDarkText`.
pub fn contrast_text_color(hex: &str) -> &'static str {
    let clean = hex.trim().trim_start_matches('#');
    // A color is typed: one with other letters in it is no hex color, and reads as none.
    let clean = if clean.is_ascii() { clean } else { "" };
    let rgb = if clean.len() == 6 {
        let r = u8::from_str_radix(&clean[0..2], 16).ok();
        let g = u8::from_str_radix(&clean[2..4], 16).ok();
        let b = u8::from_str_radix(&clean[4..6], 16).ok();
        match (r, g, b) {
            (Some(r), Some(g), Some(b)) => Some((r, g, b)),
            _ => None,
        }
    } else if clean.len() == 3 {
        let expand = |ch: &str| u8::from_str_radix(ch, 16).ok().map(|v| v * 17);
        match (
            expand(&clean[0..1]),
            expand(&clean[1..2]),
            expand(&clean[2..3]),
        ) {
            (Some(r), Some(g), Some(b)) => Some((r, g, b)),
            _ => None,
        }
    } else {
        None
    };
    let Some((r, g, b)) = rgb else {
        return "#ffffff";
    };
    let luminance = 0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b);
    if luminance > 186.0 {
        "#000000"
    } else {
        "#ffffff"
    }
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

/// Converts standard Markdown to Slack `mrkdwn` syntax (bold, strikethrough,
/// headings, links, and tables) so Slack receives readable formatting rather
/// than raw Markdown syntax.
pub fn markdown_to_slack_mrkdwn(markdown: &str) -> String {
    let with_tables = convert_markdown_tables_for_slack(markdown);
    let mut lines_out = Vec::new();
    let mut in_code_fence = false;

    for line in with_tables.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_code_fence = !in_code_fence;
            lines_out.push(line.to_string());
            continue;
        }
        if in_code_fence {
            lines_out.push(line.to_string());
            continue;
        }

        // Convert ATX headings `# Title` -> `*Title*`.
        let hash_count = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hash_count)
            && trimmed
                .as_bytes()
                .get(hash_count)
                .is_some_and(|&b| b == b' ')
        {
            let heading = trimmed[hash_count + 1..].trim();
            let converted = convert_inline_markdown_to_slack(heading);
            lines_out.push(format!("*{converted}*"));
            continue;
        }

        lines_out.push(convert_inline_markdown_to_slack(line));
    }

    lines_out.join("\n")
}

fn convert_inline_markdown_to_slack(line: &str) -> String {
    // Convert [label](url) -> <url|label>, **bold** -> *bold*, ~~strike~~ -> ~strike~.
    let mut out = String::with_capacity(line.len() + 16);
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_code = false;

    while i < bytes.len() {
        if bytes[i] == b'`' {
            in_code = !in_code;
            out.push('`');
            i += 1;
            continue;
        }
        if !in_code {
            // Markdown link [label](url)
            if bytes[i] == b'[' {
                if let Some(rel_close_br) = line[i + 1..].find(']') {
                    let close_br = i + 1 + rel_close_br;
                    if bytes.get(close_br + 1) == Some(&b'(') {
                        if let Some(rel_close_par) = line[close_br + 2..].find(')') {
                            let close_par = close_br + 2 + rel_close_par;
                            let label = &line[i + 1..close_br];
                            let url = line[close_br + 2..close_par].trim();
                            if url.starts_with("http://")
                                || url.starts_with("https://")
                                || url.starts_with("mailto:")
                            {
                                out.push('<');
                                out.push_str(url);
                                out.push('|');
                                out.push_str(label);
                                out.push('>');
                                i = close_par + 1;
                                continue;
                            }
                        }
                    }
                }
            }
            // **bold** -> *bold*
            if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'*') {
                out.push('*');
                i += 2;
                continue;
            }
            // ~~strike~~ -> ~strike~
            if bytes[i] == b'~' && bytes.get(i + 1) == Some(&b'~') {
                out.push('~');
                i += 2;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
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
/// HTML a rich text field was rendered to (`CustomFieldTemplateValues::html_by_key`).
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

fn category_matches(
    enabled: bool,
    all: bool,
    incident: &HashSet<Uuid>,
    selected: &HashSet<Uuid>,
) -> bool {
    !enabled || all || incident.is_empty() || !incident.is_disjoint(selected)
}

#[cfg(test)]
mod category_tests {
    use super::*;
    #[test]
    fn category_delivery_includes_uncategorized_and_preserves_explicit_empty_selection() {
        let id = Uuid::from_u128(1);
        let selected = HashSet::from([id]);
        let empty = HashSet::new();
        assert!(category_matches(true, false, &empty, &empty));
        assert!(category_matches(true, false, &selected, &selected));
        assert!(!category_matches(true, false, &selected, &empty));
        assert!(category_matches(true, true, &selected, &empty));
        assert!(category_matches(false, false, &selected, &empty));
    }
}
