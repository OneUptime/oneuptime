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

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::incident_custom_fields::{
    dates_in_html, dates_on_page, IncidentCustomFields,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::node_dates::{date_in_timezone, friendly_server_date};
use crate::user_notifications::{resolve_url_ips, ChannelDispatcher, NotificationAbout};
use chrono::{
    DateTime, Datelike, Days, Duration as ChronoDuration, NaiveDate, TimeZone, Timelike, Utc,
};
use futures::stream::{self, StreamExt};
use ou_cache::redis_semaphore::{HeldPermit, PermitRequest, Semaphore};
use ou_config::EnvSource;
use ou_crypto::{decrypt_with_rotation, encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_delivery_ledger::{
    DeliveryChannel, DeliveryConfig, DeliveryDestination, DeliveryDispatch, DeliveryProvider,
};
use ou_http_kit::ssrf::{PinnedDnsResolver, SsrfPolicy};
use ou_i18n::dates::{write_digits, write_month, DateShape};
use ou_i18n::figures::{write_duration, write_percent};
use ou_i18n::ServerTranslator;
use ou_markdown::email::render_email_markdown;
use ou_markdown::escape::safe_html_escape;
use ou_markdown::fit::convert_markdown_tables_for_slack;
use ou_markdown::remove_openstack_reach_from_description;
use ou_model_hooks::subscriber_templates::{fill_placeholders, is_custom_field_variable};
use ou_notifications::custom_channel::allows_private_network_webhooks;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_settings::EmailServer;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::rollup_category::{
    rollup_category_for_event, rollup_category_label, rollup_category_rank,
};
use ou_notifications::slack::{is_valid_slack_incoming_webhook_url, SlackClient};
use ou_notifications::teams::{
    is_valid_teams_incoming_webhook_url, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use ou_tz::Tz;
use rand::RngCore;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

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

/// Runs one of the 15 event/update/note/timeline/postmortem/announcement/maintenance
/// status page subscriber notification jobs (`#14049`), delivering notifications across
/// projects concurrently while capping each project to
/// `SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT` (`#14693`).
pub async fn run_subscriber_notification_job(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    kind: SubscriberNotificationJobKind,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let meta = kind.meta();
    let now = Utc::now();

    // 1. Mark rows with shouldNotify = FALSE directly as Skipped (unless explicit update job).
    if let Some(should_col) = meta.should_notify_col {
        let published_pred = if meta.requires_published {
            r#"AND "isPublished" = TRUE"#
        } else {
            ""
        };
        let extra_time_pred = match kind {
            SubscriberNotificationJobKind::AnnouncementCreated => {
                r#"AND ("showAnnouncementAt" IS NULL OR "showAnnouncementAt" <= $1)"#
            }
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated => {
                r#"AND ("publishOnStatusPageAt" IS NULL OR "publishOnStatusPageAt" <= $1)"#
            }
            _ => "",
        };
        let skip_sql = format!(
            r#"UPDATE "{table}"
               SET "{status}" = 'Skipped',
                   "{msg}" = 'Notifications are disabled for this event.',
                   "updatedAt" = NOW()
               WHERE "_id" IN (
                   SELECT "_id" FROM "{table}"
                   WHERE "deletedAt" IS NULL
                     AND "{status}" = 'Pending'
                     AND COALESCE("{should_col}", FALSE) = FALSE
                     {published_pred}
                     {extra_time_pred}
                   ORDER BY "_id" ASC
                   LIMIT $2
               )"#,
            table = meta.table,
            status = meta.status_col,
            msg = meta.msg_col,
        );
        let mut q = sqlx::query(sqlx::AssertSqlSafe(skip_sql.as_str()));
        if !extra_time_pred.is_empty() {
            q = q.bind(now).bind(BATCH_LIMIT);
        } else {
            let skip_no_time = format!(
                r#"UPDATE "{table}"
                   SET "{status}" = 'Skipped',
                       "{msg}" = 'Notifications are disabled for this event.',
                       "updatedAt" = NOW()
                   WHERE "_id" IN (
                       SELECT "_id" FROM "{table}"
                       WHERE "deletedAt" IS NULL
                         AND "{status}" = 'Pending'
                         AND COALESCE("{should_col}", FALSE) = FALSE
                         {published_pred}
                       ORDER BY "_id" ASC
                       LIMIT $1
                   )"#,
                table = meta.table,
                status = meta.status_col,
                msg = meta.msg_col,
            );
            let _ = sqlx::query(sqlx::AssertSqlSafe(skip_no_time.as_str()))
                .bind(BATCH_LIMIT)
                .execute(&deps.pool)
                .await;
            q = sqlx::query("SELECT 1");
        }
        if !extra_time_pred.is_empty() {
            let _ = q.execute(&deps.pool).await;
        }
    }

    // 2. Select pending rows to process.
    let published_pred = if meta.requires_published {
        r#"AND "isPublished" = TRUE"#
    } else {
        ""
    };
    let should_pred = match meta.should_notify_col {
        Some(col) => format!(r#"AND COALESCE("{col}", FALSE) = TRUE"#),
        None => String::new(),
    };
    let create_col_select = match meta.create_status_col_for_update {
        Some(col) => format!(r#", "{col}" AS "createStatus""#),
        None => r#", NULL::text AS "createStatus""#.to_string(),
    };
    let select_sql = format!(
        r#"SELECT "_id", "projectId", "version"{create_col_select}
           FROM "{table}"
           WHERE "deletedAt" IS NULL
             AND "{status}" = 'Pending'
             {should_pred}
             {published_pred}
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $1"#,
        table = meta.table,
        status = meta.status_col,
    );

    let pending_rows = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

    let processed = Arc::new(AtomicU64::new(0));
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let max_per_project = max_concurrent_sends_per_project_from_env(&deps.env);
    let batch_concurrency = max_per_project.saturating_add(2).max(4);
    let semaphore = Semaphore::from_backend(deps.valkey.as_deref());
    let job_name = kind.job_name();
    let first_error: Arc<TokioMutex<Option<HandlerError>>> = Arc::new(TokioMutex::new(None));

    stream::iter(pending_rows)
        .for_each_concurrent(batch_concurrency, |row| {
            let processed = Arc::clone(&processed);
            let dispatcher = &dispatcher;
            let semaphore = &semaphore;
            let first_error = Arc::clone(&first_error);
            async move {
                if deadline.has_passed() {
                    return;
                }
                let id: Uuid = match row.try_get("_id") {
                    Ok(v) => v,
                    Err(err) => {
                        let mut slot = first_error.lock().await;
                        if slot.is_none() {
                            *slot = Some(failed(err));
                        }
                        return;
                    }
                };
                let project_id: Uuid = match row.try_get("projectId") {
                    Ok(v) => v,
                    Err(err) => {
                        let mut slot = first_error.lock().await;
                        if slot.is_none() {
                            *slot = Some(failed(err));
                        }
                        return;
                    }
                };
                let version: i32 = row.try_get("version").unwrap_or(1);
                let create_status: Option<String> = row.try_get("createStatus").ok().flatten();

                // Update-vs-Create coordination (Jobs #4, #8, #13, #16).
                if let Some(ref c_st) = create_status {
                    if c_st == "InProgress" {
                        // Leave Pending while original post is still sending.
                        return;
                    }
                    if c_st == "Pending" {
                        let _ = settle_notification_status(
                            &deps.pool,
                            meta.table,
                            id,
                            meta.status_col,
                            meta.msg_col,
                            "Skipped",
                            "Subscribers have not been notified about the original post yet.",
                        )
                        .await;
                        processed.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                }

                // Load event payload and verify publication/visibility gates BEFORE claiming.
                let payload_opt =
                    match load_event_payload(&deps.pool, kind, id, project_id, now).await {
                        Ok(Some(p)) => p,
                        Ok(None) => {
                            // Hidden, private, unpublished postmortem, future announcement, or zero monitors.
                            let (should_wait, skip_msg) =
                                check_wait_vs_skip(&deps.pool, kind, id, now).await;
                            if should_wait {
                                return;
                            }
                            let _ = settle_notification_status(
                                &deps.pool,
                                meta.table,
                                id,
                                meta.status_col,
                                meta.msg_col,
                                "Skipped",
                                skip_msg,
                            )
                            .await;
                            processed.fetch_add(1, Ordering::Relaxed);
                            return;
                        }
                        Err(err) => {
                            tracing::warn!(job = ?kind, id = %id, "Failed to load subscriber event: {err}");
                            return;
                        }
                    };

                // Per-project fairness slot (`SubscriberNotificationRunLimit.takeProjectSlot`, #14693):
                // at most SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT notifications
                // of one project are sent at once; excess notifications stay Pending while other
                // projects proceed immediately.
                let permit = match take_project_slot(semaphore, job_name, project_id, max_per_project)
                    .await
                {
                    ProjectSlotOutcome::Acquired(permit) => permit,
                    ProjectSlotOutcome::Busy => return,
                };

                // Atomic hook-free CAS claim: Pending -> InProgress (preserving version).
                let claimed = match claim_pending_row(&deps.pool, meta, id, version, now).await {
                    Ok(v) => v,
                    Err(err) => {
                        release_project_slot(semaphore, permit, job_name, project_id).await;
                        let mut slot = first_error.lock().await;
                        if slot.is_none() {
                            *slot = Some(failed(err));
                        }
                        return;
                    }
                };
                if !claimed {
                    release_project_slot(semaphore, permit, job_name, project_id).await;
                    return;
                }

                let outcome = deliver_event_to_subscribers(
                    deps,
                    dispatcher,
                    kind,
                    &payload_opt,
                    deadline,
                    false,
                )
                .await;

                let (final_status, final_msg) = match outcome {
                    Ok(ref report) => {
                        if report.unreached > 0 {
                            (
                                "Failed",
                                format!(
                                    "Send window ended after sending {} notification(s) ({} failed); {} subscriber(s) were not reached. Retry to finish sending.",
                                    report.total_sent, report.total_failed, report.unreached
                                ),
                            )
                        } else if report.total_failed > 0 {
                            (
                                "Failed",
                                format!(
                                    "Sent {} notification(s), {} failed across {} status page(s).",
                                    report.total_sent, report.total_failed, report.pages_attempted
                                ),
                            )
                        } else if report.total_sent == 0 {
                            (
                                "Skipped",
                                if report.pages_attempted == 0 {
                                    "No eligible status pages to notify.".to_string()
                                } else {
                                    "No matching confirmed subscribers to notify.".to_string()
                                },
                            )
                        } else {
                            (
                                "Success",
                                format!(
                                    "Notified subscribers ({} sent) across {} status page(s).",
                                    report.total_sent, report.pages_attempted
                                ),
                            )
                        }
                    }
                    Err(ref err) => ("Failed", format!("Subscriber notification failed: {err}")),
                };

                let _ = settle_notification_status(
                    &deps.pool,
                    meta.table,
                    id,
                    meta.status_col,
                    meta.msg_col,
                    final_status,
                    &final_msg,
                )
                .await;

                // Write feed entry for incidents, episodes, and scheduled maintenance.
                write_subscriber_notification_feed(
                    &deps.pool,
                    &payload_opt,
                    final_status,
                    &final_msg,
                )
                .await;

                release_project_slot(semaphore, permit, job_name, project_id).await;
                processed.fetch_add(1, Ordering::Relaxed);
            }
        })
        .await;

    if let Some(err) = first_error.lock().await.take() {
        return Err(err);
    }

    Ok(processed.load(Ordering::Relaxed))
}

async fn check_wait_vs_skip(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    id: Uuid,
    now: DateTime<Utc>,
) -> (bool, &'static str) {
    match kind {
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated => {
            let publish_at: Option<DateTime<Utc>> = sqlx::query_scalar(
                r#"SELECT "publishOnStatusPageAt" FROM "ScheduledMaintenance"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            if publish_at.is_some_and(|dt| dt > now) {
                return (true, "");
            }
            (
                false,
                "Scheduled maintenance is not visible on status page.",
            )
        }
        SubscriberNotificationJobKind::AnnouncementCreated
        | SubscriberNotificationJobKind::AnnouncementUpdated => {
            let show_at: Option<DateTime<Utc>> = sqlx::query_scalar(
                r#"SELECT "showAnnouncementAt" FROM "StatusPageAnnouncement"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            if show_at.is_some_and(|dt| dt > now) {
                return (true, "");
            }
            let page_count: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "AnnouncementStatusPage" WHERE "announcementId" = $1"#,
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if page_count == 0 {
                return (
                    false,
                    "No status pages attached to this announcement. Skipping notifications.",
                );
            }
            (false, "Announcement is not eligible for notification.")
        }
        SubscriberNotificationJobKind::IncidentPostmortemPublished => {
            (false, "Postmortem is not published on status page.")
        }
        _ => (
            false,
            "Event is private, hidden from status pages, or has no affected resources.",
        ),
    }
}

async fn claim_pending_row(
    pool: &PgPool,
    meta: JobMetadata,
    id: Uuid,
    version: i32,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let claimed_set = match meta.claimed_at_col {
        Some(col) => format!(r#", "{col}" = $3"#),
        None => String::new(),
    };
    let sql = format!(
        r#"UPDATE "{table}"
           SET "{status}" = 'InProgress'{claimed_set},
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "version" = $2
             AND "{status}" = 'Pending'
             AND "deletedAt" IS NULL"#,
        table = meta.table,
        status = meta.status_col,
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(version);
    if meta.claimed_at_col.is_some() {
        query = query.bind(now);
    }
    let res = query.execute(pool).await?;
    if res.rows_affected() == 1 {
        if let Some((upd_status_col, upd_msg_col)) = meta.also_skip_update_col {
            let skip_upd = format!(
                r#"UPDATE "{table}"
                   SET "{upd_status_col}" = 'Skipped',
                       "{upd_msg_col}" = 'Covered by original note notification.',
                       "updatedAt" = NOW()
                   WHERE "_id" = $1
                     AND "{upd_status_col}" = 'Pending'
                     AND "deletedAt" IS NULL"#,
                table = meta.table,
            );
            let _ = sqlx::query(sqlx::AssertSqlSafe(skip_upd.as_str()))
                .bind(id)
                .execute(pool)
                .await;
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

async fn settle_notification_status(
    pool: &PgPool,
    table: &str,
    id: Uuid,
    status_col: &str,
    msg_col: &str,
    status: &str,
    message: &str,
) -> Result<(), sqlx::Error> {
    let clipped: String = message.chars().take(500).collect();
    let sql = format!(
        r#"UPDATE "{table}"
           SET "{status_col}" = $2,
               "{msg_col}" = $3,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(status)
        .bind(&clipped)
        .execute(pool)
        .await?;
    Ok(())
}

async fn load_event_payload(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    match kind {
        SubscriberNotificationJobKind::IncidentCreated
        | SubscriberNotificationJobKind::IncidentPostmortemPublished => {
            let row = sqlx::query(
                r#"SELECT i."title", i."description", i."incidentNumber", i."incidentNumberWithPrefix",
                          i."isVisibleOnStatusPage", COALESCE(i."isPrivate", FALSE) AS "isPrivate",
                          COALESCE(i."isScopedToStatusPages", FALSE) AS "isScopedToStatusPages",
                          i."statusPagesNotifiedOnCreation",
                          COALESCE(i."showPostmortemOnStatusPage", FALSE) AS "showPostmortemOnStatusPage",
                          i."postmortemNote", i."customFields",
                          s."name" AS "stateName", s."color" AS "stateColor",
                          sev."name" AS "sevName", sev."color" AS "sevColor"
                   FROM "Incident" i
                   LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
                   LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
                   WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some(r) = row else { return Ok(None) };
            let visible: bool = r.try_get("isVisibleOnStatusPage").unwrap_or(false);
            let is_private: bool = r.try_get("isPrivate").unwrap_or(false);
            if !visible || is_private {
                return Ok(None);
            }
            let postmortem_note: Option<String> = r.try_get("postmortemNote").ok().flatten();
            if kind == SubscriberNotificationJobKind::IncidentPostmortemPublished {
                let show_pm: bool = r.try_get("showPostmortemOnStatusPage").unwrap_or(false);
                if !show_pm
                    || postmortem_note
                        .as_deref()
                        .is_none_or(|s| s.trim().is_empty())
                {
                    return Ok(None);
                }
            }
            let monitors: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await?;
            let is_scoped: bool = r.try_get("isScopedToStatusPages").unwrap_or(false);
            let scoped_pages = if is_scoped {
                let ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "statusPageId" FROM "IncidentStatusPage" WHERE "incidentId" = $1"#,
                )
                .bind(id)
                .fetch_all(pool)
                .await?;
                Some(ids)
            } else {
                None
            };
            if monitors.is_empty() && scoped_pages.as_ref().is_none_or(Vec::is_empty) {
                return Ok(None);
            }
            let incident_labels: Vec<String> = sqlx::query_scalar(
                r#"SELECT l."name"
                   FROM "IncidentLabel" il
                   JOIN "Label" l ON l."_id" = il."labelId" AND l."deletedAt" IS NULL
                   WHERE il."incidentId" = $1
                   ORDER BY l."name" ASC"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await?;
            let raw_custom_fields: Option<Value> = r.try_get("customFields").ok().flatten();
            let incident_custom_fields =
                IncidentCustomFields::load(pool, project_id, raw_custom_fields.as_ref()).await?;
            let title: String = r.try_get("title").unwrap_or_default();
            // What a cloud's failure reaches is for the team alone: see `OPENSTACK_REACH_HEADING`.
            let description: String = remove_openstack_reach_from_description(
                r.try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .as_deref(),
            );
            let state_name: Option<String> = r.try_get("stateName").ok().flatten();
            let state_color: Option<String> = r.try_get("stateColor").ok().flatten();
            let sev_name: Option<String> = r.try_get("sevName").ok().flatten();
            let sev_color: Option<String> = r.try_get("sevColor").ok().flatten();
            let num_label: String = r
                .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    r.try_get::<Option<i32>, _>("incidentNumber")
                        .ok()
                        .flatten()
                        .map_or_else(String::new, |n| n.to_string())
                });
            let already_notified: HashSet<String> =
                if kind == SubscriberNotificationJobKind::IncidentCreated {
                    r.try_get::<Option<Value>, _>("statusPagesNotifiedOnCreation")
                        .ok()
                        .flatten()
                        .and_then(|v| v.as_array().cloned())
                        .map(|arr| {
                            arr.into_iter()
                                .filter_map(|x| x.as_str().map(|s| s.to_ascii_lowercase()))
                                .collect()
                        })
                        .unwrap_or_default()
                } else {
                    HashSet::new()
                };
            let summary_md = if kind == SubscriberNotificationJobKind::IncidentPostmortemPublished {
                postmortem_note.clone().unwrap_or_default()
            } else {
                description.clone()
            };

            Ok(Some(EventNotificationPayload {
                project_id,
                title,
                description_markdown: description,
                summary_markdown: summary_md,
                details_path: format!("/incidents/{id}"),
                incident_number: num_label,
                severity_name: sev_name,
                severity_color: sev_color,
                state_name,
                state_color,
                note_markdown: None,
                postmortem_markdown: postmortem_note,
                posted_at: None,
                starts_at: None,
                ends_at: None,
                incident_labels,
                incident_custom_fields,
                monitor_ids: Vec::new(),
                incident_reaches: Some(vec![IncidentReach {
                    monitor_ids: monitors,
                    scoped_page_ids: scoped_pages,
                }]),
                explicit_page_ids: None,
                already_notified_pages: already_notified,
                incident_id: Some(id),
                episode_id: None,
                scheduled_maintenance_id: None,
                announcement_id: None,
            }))
        }
        SubscriberNotificationJobKind::IncidentNoteCreated
        | SubscriberNotificationJobKind::IncidentNoteUpdated => {
            let row = sqlx::query(
                r#"SELECT n."incidentId", n."note", n."postedAt", n."createdAt",
                          ps."name" AS "postedStateName", ps."color" AS "postedStateColor"
                   FROM "IncidentPublicNote" n
                   LEFT JOIN "IncidentState" ps ON ps."_id" = n."postedWithIncidentStateId" AND ps."deletedAt" IS NULL
                   WHERE n."_id" = $1 AND n."deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some(r) = row else { return Ok(None) };
            let inc_id: Uuid = r.try_get("incidentId")?;
            let note_md: String = r
                .try_get::<Option<String>, _>("note")
                .ok()
                .flatten()
                .unwrap_or_default();
            let posted_at: Option<DateTime<Utc>> = r
                .try_get::<Option<DateTime<Utc>>, _>("postedAt")
                .ok()
                .flatten()
                .or_else(|| {
                    r.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                        .ok()
                        .flatten()
                });
            let posted_state: Option<String> = r.try_get("postedStateName").ok().flatten();
            let posted_state_color: Option<String> = r.try_get("postedStateColor").ok().flatten();
            let Some(mut base) = Box::pin(load_event_payload(
                pool,
                SubscriberNotificationJobKind::IncidentCreated,
                inc_id,
                project_id,
                now,
            ))
            .await?
            else {
                return Ok(None);
            };
            base.already_notified_pages.clear();
            base.summary_markdown = note_md.clone();
            base.note_markdown = Some(note_md);
            base.posted_at = posted_at;
            if let Some(ps) = posted_state {
                base.state_name = Some(ps);
                base.state_color = posted_state_color;
            }
            Ok(Some(base))
        }
        SubscriberNotificationJobKind::IncidentStateChanged => {
            let row = sqlx::query(
                r#"SELECT t."incidentId", s."name" AS "stateName", s."color" AS "stateColor"
                   FROM "IncidentStateTimeline" t
                   LEFT JOIN "IncidentState" s ON s."_id" = t."incidentStateId" AND s."deletedAt" IS NULL
                   WHERE t."_id" = $1 AND t."deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some(r) = row else { return Ok(None) };
            let inc_id: Uuid = r.try_get("incidentId")?;
            let st_name: Option<String> = r.try_get("stateName").ok().flatten();
            let st_color: Option<String> = r.try_get("stateColor").ok().flatten();
            let Some(mut base) = Box::pin(load_event_payload(
                pool,
                SubscriberNotificationJobKind::IncidentCreated,
                inc_id,
                project_id,
                now,
            ))
            .await?
            else {
                return Ok(None);
            };
            base.already_notified_pages.clear();
            base.state_name = st_name;
            base.state_color = st_color;
            Ok(Some(base))
        }
        SubscriberNotificationJobKind::EpisodeCreated => {
            let row = sqlx::query(
                r#"SELECT e."title", e."description",
                          e."isVisibleOnStatusPage", COALESCE(e."isPrivate", FALSE) AS "isPrivate",
                          s."name" AS "stateName", s."color" AS "stateColor",
                          sev."name" AS "sevName", sev."color" AS "sevColor"
                   FROM "IncidentEpisode" e
                   LEFT JOIN "IncidentState" s ON s."_id" = e."currentIncidentStateId" AND s."deletedAt" IS NULL
                   LEFT JOIN "IncidentSeverity" sev ON sev."_id" = e."incidentSeverityId" AND sev."deletedAt" IS NULL
                   WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some(r) = row else { return Ok(None) };
            let visible: bool = r.try_get("isVisibleOnStatusPage").unwrap_or(false);
            let is_private: bool = r.try_get("isPrivate").unwrap_or(false);
            if !visible || is_private {
                return Ok(None);
            }
            let members = load_episode_member_reaches(pool, id).await?;
            if !members.has_monitors {
                return Ok(None);
            }
            let title: String = r.try_get("title").unwrap_or_default();
            let description: String = remove_openstack_reach_from_description(
                r.try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .as_deref(),
            );
            let state_name: Option<String> = r.try_get("stateName").ok().flatten();
            let state_color: Option<String> = r.try_get("stateColor").ok().flatten();
            let sev_name: Option<String> = r.try_get("sevName").ok().flatten();
            let sev_color: Option<String> = r.try_get("sevColor").ok().flatten();
            Ok(Some(EventNotificationPayload {
                project_id,
                title,
                description_markdown: description.clone(),
                summary_markdown: description,
                details_path: format!("/incidents/{id}"),
                incident_number: String::new(),
                severity_name: sev_name,
                severity_color: sev_color,
                state_name,
                state_color,
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at: None,
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: Some(members.reaches),
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: Some(id),
                scheduled_maintenance_id: None,
                announcement_id: None,
            }))
        }
        SubscriberNotificationJobKind::EpisodeNoteCreated
        | SubscriberNotificationJobKind::EpisodeNoteUpdated => {
            let row = sqlx::query(
                r#"SELECT "incidentEpisodeId", "note", "postedAt", "createdAt"
                   FROM "IncidentEpisodePublicNote"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some(r) = row else { return Ok(None) };
            let ep_id: Uuid = r.try_get("incidentEpisodeId")?;
            let note_md: String = r
                .try_get::<Option<String>, _>("note")
                .ok()
                .flatten()
                .unwrap_or_default();
            let posted_at: Option<DateTime<Utc>> = r
                .try_get::<Option<DateTime<Utc>>, _>("postedAt")
                .ok()
                .flatten()
                .or_else(|| {
                    r.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                        .ok()
                        .flatten()
                });
            let Some(mut base) = Box::pin(load_event_payload(
                pool,
                SubscriberNotificationJobKind::EpisodeCreated,
                ep_id,
                project_id,
                now,
            ))
            .await?
            else {
                return Ok(None);
            };
            base.summary_markdown = note_md.clone();
            base.note_markdown = Some(note_md);
            base.posted_at = posted_at;
            Ok(Some(base))
        }
        SubscriberNotificationJobKind::EpisodeStateChanged => {
            let row = sqlx::query(
                r#"SELECT t."incidentEpisodeId", s."name" AS "stateName", s."color" AS "stateColor"
                   FROM "IncidentEpisodeStateTimeline" t
                   LEFT JOIN "IncidentState" s ON s."_id" = t."incidentStateId" AND s."deletedAt" IS NULL
                   WHERE t."_id" = $1 AND t."deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some(r) = row else { return Ok(None) };
            let ep_id: Uuid = r.try_get("incidentEpisodeId")?;
            let st_name: Option<String> = r.try_get("stateName").ok().flatten();
            let st_color: Option<String> = r.try_get("stateColor").ok().flatten();
            let Some(mut base) = Box::pin(load_event_payload(
                pool,
                SubscriberNotificationJobKind::EpisodeCreated,
                ep_id,
                project_id,
                now,
            ))
            .await?
            else {
                return Ok(None);
            };
            base.state_name = st_name;
            base.state_color = st_color;
            Ok(Some(base))
        }
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated => {
            let row = sqlx::query(
                r#"SELECT m."title", m."description", m."startsAt", m."endsAt",
                          m."isVisibleOnStatusPage", m."publishOnStatusPageAt",
                          s."name" AS "stateName", s."color" AS "stateColor"
                   FROM "ScheduledMaintenance" m
                   LEFT JOIN "ScheduledMaintenanceState" s
                     ON s."_id" = m."currentScheduledMaintenanceStateId" AND s."deletedAt" IS NULL
                   WHERE m."_id" = $1 AND m."deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some(r) = row else { return Ok(None) };
            let visible: bool = r.try_get("isVisibleOnStatusPage").unwrap_or(false);
            let publish_at: Option<DateTime<Utc>> =
                r.try_get("publishOnStatusPageAt").ok().flatten();
            if !visible || publish_at.is_some_and(|dt| dt > now) {
                return Ok(None);
            }
            let pages: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "statusPageId" FROM "ScheduledMaintenanceStatusPage"
                   WHERE "scheduledMaintenanceId" = $1"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await?;
            let monitors: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "monitorId" FROM "ScheduledMaintenanceMonitor"
                   WHERE "scheduledMaintenanceId" = $1"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await?;
            // A maintenance event is announced only on the status pages picked on it
            // (`getStatusPagesToSendNotification(event.statusPages)`): with none picked, on none,
            // though its monitors stand on pages.
            if pages.is_empty() {
                return Ok(None);
            }
            let title: String = r.try_get("title").unwrap_or_default();
            let description: String = r
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let starts_at: Option<DateTime<Utc>> = r.try_get("startsAt").ok().flatten();
            let ends_at: Option<DateTime<Utc>> = r.try_get("endsAt").ok().flatten();
            let state_name: Option<String> = r.try_get("stateName").ok().flatten();
            let state_color: Option<String> = r.try_get("stateColor").ok().flatten();
            Ok(Some(EventNotificationPayload {
                project_id,
                title,
                description_markdown: description.clone(),
                summary_markdown: description,
                details_path: format!("/scheduled-events/{id}"),
                incident_number: String::new(),
                severity_name: None,
                severity_color: None,
                state_name,
                state_color,
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at,
                ends_at,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: monitors,
                incident_reaches: None,
                explicit_page_ids: Some(pages),
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: None,
                scheduled_maintenance_id: Some(id),
                announcement_id: None,
            }))
        }
        SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated
        | SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated => {
            let row = sqlx::query(
                r#"SELECT n."scheduledMaintenanceId", n."note", n."postedAt", n."createdAt",
                          ps."name" AS "postedStateName", ps."color" AS "postedStateColor"
                   FROM "ScheduledMaintenancePublicNote" n
                   LEFT JOIN "ScheduledMaintenanceState" ps
                     ON ps."_id" = n."postedWithScheduledMaintenanceStateId" AND ps."deletedAt" IS NULL
                   WHERE n."_id" = $1 AND n."deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some(r) = row else { return Ok(None) };
            let ev_id: Uuid = r.try_get("scheduledMaintenanceId")?;
            let note_md: String = r
                .try_get::<Option<String>, _>("note")
                .ok()
                .flatten()
                .unwrap_or_default();
            let posted_at: Option<DateTime<Utc>> = r
                .try_get::<Option<DateTime<Utc>>, _>("postedAt")
                .ok()
                .flatten()
                .or_else(|| {
                    r.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                        .ok()
                        .flatten()
                });
            let posted_state: Option<String> = r.try_get("postedStateName").ok().flatten();
            let posted_state_color: Option<String> = r.try_get("postedStateColor").ok().flatten();
            let Some(mut base) = Box::pin(load_event_payload(
                pool,
                SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
                ev_id,
                project_id,
                now,
            ))
            .await?
            else {
                return Ok(None);
            };
            base.summary_markdown = note_md.clone();
            base.note_markdown = Some(note_md);
            base.posted_at = posted_at;
            if let Some(ps) = posted_state {
                base.state_name = Some(ps);
                base.state_color = posted_state_color;
            }
            Ok(Some(base))
        }
        SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged => {
            let row = sqlx::query(
                r#"SELECT t."scheduledMaintenanceId", s."name" AS "stateName", s."color" AS "stateColor"
                   FROM "ScheduledMaintenanceStateTimeline" t
                   LEFT JOIN "ScheduledMaintenanceState" s
                     ON s."_id" = t."scheduledMaintenanceStateId" AND s."deletedAt" IS NULL
                   WHERE t."_id" = $1 AND t."deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some(r) = row else { return Ok(None) };
            let ev_id: Uuid = r.try_get("scheduledMaintenanceId")?;
            let st_name: Option<String> = r.try_get("stateName").ok().flatten();
            let st_color: Option<String> = r.try_get("stateColor").ok().flatten();
            let Some(mut base) = Box::pin(load_event_payload(
                pool,
                SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
                ev_id,
                project_id,
                now,
            ))
            .await?
            else {
                return Ok(None);
            };
            base.state_name = st_name;
            base.state_color = st_color;
            Ok(Some(base))
        }
        SubscriberNotificationJobKind::AnnouncementCreated
        | SubscriberNotificationJobKind::AnnouncementUpdated => {
            let row = sqlx::query(
                r#"SELECT "title", "description", "showAnnouncementAt"
                   FROM "StatusPageAnnouncement"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some(r) = row else { return Ok(None) };
            let show_at: Option<DateTime<Utc>> = r.try_get("showAnnouncementAt").ok().flatten();
            if show_at.is_some_and(|dt| dt > now) {
                return Ok(None);
            }
            let pages: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "statusPageId" FROM "AnnouncementStatusPage"
                   WHERE "announcementId" = $1"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await?;
            if pages.is_empty() {
                // Announcements are always scoped strictly to the status pages picked on them.
                return Ok(None);
            }
            let monitors: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "monitorId" FROM "AnnouncementMonitor"
                   WHERE "announcementId" = $1"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await?;
            let title: String = r.try_get("title").unwrap_or_default();
            let description: String = r
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            Ok(Some(EventNotificationPayload {
                project_id,
                title,
                description_markdown: description.clone(),
                summary_markdown: description,
                details_path: format!("/announcements/{id}"),
                incident_number: String::new(),
                severity_name: None,
                severity_color: None,
                state_name: None,
                state_color: None,
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at: None,
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: monitors,
                incident_reaches: None,
                explicit_page_ids: Some(pages),
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: None,
                scheduled_maintenance_id: None,
                announcement_id: Some(id),
            }))
        }
    }
}

#[derive(Debug, Default)]
struct DeliveryReport {
    pages_attempted: u64,
    total_sent: u64,
    total_failed: u64,
    unreached: u64,
}

async fn resolve_resources_by_page(
    pool: &PgPool,
    project_id: Uuid,
    monitor_ids: &[Uuid],
) -> Result<ResourcesByPage, sqlx::Error> {
    if monitor_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT DISTINCT r."statusPageId", r."_id", r."displayName"
           FROM "StatusPageResource" r
           WHERE r."projectId" = $1
             AND r."deletedAt" IS NULL
             AND (
                 r."monitorId" = ANY($2::uuid[])
                 OR r."monitorGroupId" IN (
                     SELECT mgr."monitorGroupId"
                     FROM "MonitorGroupResource" mgr
                     WHERE mgr."monitorId" = ANY($2::uuid[])
                       AND mgr."deletedAt" IS NULL
                 )
             )"#,
    )
    .bind(project_id)
    .bind(monitor_ids)
    .fetch_all(pool)
    .await?;

    let mut by_page: ResourcesByPage = HashMap::new();
    for (page_id, res_id, display_name) in rows {
        by_page.entry(page_id).or_default().push((
            res_id,
            display_name.unwrap_or_else(|| "Resource".to_string()),
        ));
    }
    Ok(by_page)
}

/// Each id once, in the order first seen.
fn distinct_ids(ids: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

/// An episode's incidents, as they decide which status pages it reaches.
#[derive(Debug, Default)]
struct EpisodeMemberReaches {
    /// Whether any of its incidents is on a monitor, private ones included:
    /// an episode on none is not sent (Node's "No monitors are attached to
    /// the incidents in this episode").
    has_monitors: bool,
    /// One reach for each of its incidents that a status page may show: a
    /// private incident reaches no page, and does not make the episode count
    /// as limited to pages either.
    reaches: Vec<IncidentReach>,
}

/// The incidents of an episode, each with its monitors and the pages it is
/// limited to (Node's `IncidentStatusPageScope.getEpisodeMemberIncidents` and
/// `getIncidentScopes`): the episode reaches the union of the pages they
/// reach, each through its own scope.
async fn load_episode_member_reaches(
    pool: &PgPool,
    episode_id: Uuid,
) -> Result<EpisodeMemberReaches, sqlx::Error> {
    let members: Vec<(Uuid, bool, bool)> = sqlx::query_as(
        r#"SELECT DISTINCT i."_id",
                  COALESCE(i."isPrivate", FALSE),
                  i."isScopedToStatusPages"
           FROM "IncidentEpisodeMember" m
           JOIN "Incident" i ON i."_id" = m."incidentId" AND i."deletedAt" IS NULL
           WHERE m."incidentEpisodeId" = $1 AND m."deletedAt" IS NULL"#,
    )
    .bind(episode_id)
    .fetch_all(pool)
    .await?;
    if members.is_empty() {
        return Ok(EpisodeMemberReaches::default());
    }
    let incident_ids: Vec<Uuid> = members.iter().map(|(id, _, _)| *id).collect();
    let monitor_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "incidentId", "monitorId" FROM "IncidentMonitor"
           WHERE "incidentId" = ANY($1::uuid[])"#,
    )
    .bind(&incident_ids)
    .fetch_all(pool)
    .await?;
    let scope_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "incidentId", "statusPageId" FROM "IncidentStatusPage"
           WHERE "incidentId" = ANY($1::uuid[])"#,
    )
    .bind(&incident_ids)
    .fetch_all(pool)
    .await?;

    let mut monitors_by_incident: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (incident_id, monitor_id) in monitor_rows {
        monitors_by_incident
            .entry(incident_id)
            .or_default()
            .push(monitor_id);
    }
    let mut pages_by_incident: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (incident_id, page_id) in scope_rows {
        pages_by_incident
            .entry(incident_id)
            .or_default()
            .push(page_id);
    }

    let has_monitors = !monitors_by_incident.is_empty();
    let reaches = members
        .into_iter()
        .filter(|(_, is_private, _)| !is_private)
        .map(|(incident_id, _, is_scoped)| IncidentReach {
            monitor_ids: monitors_by_incident
                .remove(&incident_id)
                .unwrap_or_default(),
            // The flag decides, not the list: a scoped incident whose pages
            // were all deleted reaches nothing.
            scoped_page_ids: is_scoped
                .then(|| pages_by_incident.remove(&incident_id).unwrap_or_default()),
        })
        .collect();
    Ok(EpisodeMemberReaches {
        has_monitors,
        reaches,
    })
}

/// The status pages a set of incidents reaches, with the resources each page
/// lists that they affect (Node's `IncidentStatusPageScope.resolvePagesForReaches`).
/// Several incidents - an episode's members - reach the union of what each one
/// reaches, each through its own scope:
///
/// - an incident not limited to pages reaches every page that lists one of its
///   monitors (directly or through a monitor group), except a page that only
///   shows incidents limited to it (`onlyShowScopedIncidents`);
/// - an incident limited to pages reaches those of them that list one of its
///   monitors: a scope never puts it on a page that does not list them, and a
///   scope with no pages left reaches nothing.
///
/// A page whose flag cannot be read counts as showing only scoped incidents,
/// as Node's `showsOnlyScopedIncidents` fails closed.
/// Standalone advisories may reach explicit pages without monitors; episode members may not.
async fn resolve_pages_for_reaches(
    pool: &PgPool,
    project_id: Uuid,
    reaches: &[IncidentReach],
    allow_standalone_advisories: bool,
) -> Result<ReachedStatusPages, sqlx::Error> {
    let is_scoped = reaches.iter().any(|reach| reach.scoped_page_ids.is_some());

    // Unscoped incidents are looked up together; each scoped one on its own,
    // since its resources are kept to its own pages.
    let mut batches: Vec<(ResourcesByPage, Option<&[Uuid]>)> = Vec::new();
    let unscoped_monitors = distinct_ids(
        reaches
            .iter()
            .filter(|reach| reach.scoped_page_ids.is_none())
            .flat_map(|reach| reach.monitor_ids.iter().copied()),
    );
    if !unscoped_monitors.is_empty() {
        batches.push((
            resolve_resources_by_page(pool, project_id, &unscoped_monitors).await?,
            None,
        ));
    }
    for reach in reaches {
        let Some(scope) = reach.scoped_page_ids.as_deref() else {
            continue;
        };
        let monitors = distinct_ids(reach.monitor_ids.iter().copied());
        if scope.is_empty() {
            continue;
        }
        let resources = if monitors.is_empty() {
            if !allow_standalone_advisories {
                continue;
            }
            scope.iter().map(|page| (*page, Vec::new())).collect()
        } else {
            resolve_resources_by_page(pool, project_id, &monitors).await?
        };
        batches.push((resources, Some(scope)));
    }

    let candidate_page_ids = distinct_ids(
        batches
            .iter()
            .flat_map(|(by_page, _)| by_page.keys().copied()),
    );
    if candidate_page_ids.is_empty() {
        return Ok(ReachedStatusPages {
            resources_by_page: HashMap::new(),
            is_scoped,
        });
    }
    let pages_showing_unscoped: HashSet<Uuid> = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "StatusPage"
           WHERE "_id" = ANY($1::uuid[])
             AND "deletedAt" IS NULL
             AND "onlyShowScopedIncidents" = FALSE"#,
    )
    .bind(&candidate_page_ids)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    let mut resources_by_page: ResourcesByPage = HashMap::new();
    for (by_page, scope) in batches {
        for (page_id, resources) in by_page {
            let is_in_scope = match scope {
                None => pages_showing_unscoped.contains(&page_id),
                Some(scope) => scope.contains(&page_id),
            };
            if !is_in_scope {
                continue;
            }
            let reached = resources_by_page.entry(page_id).or_default();
            for (resource_id, name) in resources {
                if !reached.iter().any(|(id, _)| *id == resource_id) {
                    reached.push((resource_id, name));
                }
            }
        }
    }
    Ok(ReachedStatusPages {
        resources_by_page,
        is_scoped,
    })
}

async fn load_eligible_status_pages(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    candidate_ids: &[Uuid],
    visibility_col: &str,
) -> Result<Vec<LoadedStatusPage>, sqlx::Error> {
    let eligibility = format!(
        r#"AND COALESCE("sendSubscriberNotifications", TRUE) = TRUE
             AND COALESCE("{visibility_col}", TRUE) = TRUE"#
    );
    load_status_pages(pool, base_url, project_id, candidate_ids, &eligibility).await
}

/// The pages among `candidate_ids` that send anything at all (Node's
/// `getStatusPagesToSendNotification`): `project_id`'s, of a project that is not blocked, neither
/// archived nor deleted - those of them that also meet `eligibility`, a condition on the page's
/// own columns.
async fn load_status_pages(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    candidate_ids: &[Uuid],
    eligibility: &str,
) -> Result<Vec<LoadedStatusPage>, sqlx::Error> {
    if candidate_ids.is_empty() {
        return Ok(Vec::new());
    }
    // Check blocked project first.
    let project_blocked: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("isBlocked", FALSE) FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    .unwrap_or(false);
    if project_blocked {
        return Ok(Vec::new());
    }

    let sql = format!(
        r#"SELECT "_id", "projectId", "name", "pageTitle",
                  COALESCE("isPublicStatusPage", TRUE) AS "isPublicStatusPage",
                  "logoFileId", "smtpConfigId", "callSmsConfigId",
                  COALESCE("sendSubscriberNotifications", TRUE) AS "sendSubscriberNotifications",
                  COALESCE("allowSubscribersToChooseResources", FALSE) AS "allowChooseResources",
                  COALESCE("allowSubscribersToChooseEventTypes", FALSE) AS "allowChooseEvents",
                  COALESCE("allowSubscribersToChooseIncidentCategories", FALSE) AS "allowChooseCategories",
                  COALESCE("limitSubscribersToPrivateUsers", FALSE) AS "limitPrivate",
                  "allowedSubscriberEmailDomains",
                  "subscriberTimezones",
                  COALESCE("onlyShowScopedIncidents", FALSE) AS "onlyShowScopedIncidents",
                  COALESCE("defaultLanguage", 'en') AS "defaultLanguage",
                  COALESCE("enableCustomSubscriberEmailNotificationFooterText", FALSE) AS "customFooterOn",
                  "subscriberEmailNotificationFooterText"
           FROM "StatusPage"
           WHERE "_id" = ANY($1::uuid[])
             AND "projectId" = $2
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
             {eligibility}
           ORDER BY "name" ASC, "_id" ASC"#
    );

    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(candidate_ids)
        .bind(project_id)
        .fetch_all(pool)
        .await?;

    let mut pages = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(page_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let page_title: Option<String> = row.try_get("pageTitle").ok().flatten();
        let raw_name: String = row
            .try_get("name")
            .unwrap_or_else(|_| "Status Page".to_string());
        let name = page_title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(raw_name);
        let is_public: bool = row.try_get("isPublicStatusPage").unwrap_or(true);
        let logo_file_id: Option<Uuid> = row.try_get("logoFileId").ok().flatten();
        let smtp_config_id: Option<Uuid> = row.try_get("smtpConfigId").ok().flatten();
        let call_sms_config_id: Option<Uuid> = row.try_get("callSmsConfigId").ok().flatten();
        let custom_footer_on: bool = row.try_get("customFooterOn").unwrap_or(false);
        let custom_footer_txt: Option<String> = row
            .try_get("subscriberEmailNotificationFooterText")
            .ok()
            .flatten();
        let footer_text = if custom_footer_on {
            custom_footer_txt
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    "You are receiving this email because you subscribed to status updates."
                        .to_string()
                })
        } else {
            "You are receiving this email because you subscribed to status updates.".to_string()
        };
        let url = resolve_status_page_url(pool, base_url, page_id).await;
        let logo_url = if logo_file_id.is_some() {
            format!(
                "{}/status-page-api/logo/{page_id}",
                base_url.trim_end_matches('/')
            )
        } else {
            String::new()
        };
        let allowed_raw: Option<String> =
            row.try_get("allowedSubscriberEmailDomains").ok().flatten();
        let tz_raw: Option<Value> = row.try_get("subscriberTimezones").ok().flatten();

        pages.push(LoadedStatusPage {
            id: page_id,
            project_id,
            name,
            is_public,
            url,
            logo_url,
            footer_text,
            default_language: row
                .try_get::<String, _>("defaultLanguage")
                .unwrap_or_else(|_| "en".to_string()),
            smtp_config_id,
            call_sms_config_id,
            send_subscriber_notifications: row
                .try_get("sendSubscriberNotifications")
                .unwrap_or(true),
            allow_choose_resources: row.try_get("allowChooseResources").unwrap_or(false),
            allow_choose_event_types: row.try_get("allowChooseEvents").unwrap_or(false),
            allow_choose_categories: row.try_get("allowChooseCategories").unwrap_or(false),
            limit_to_private_users: row.try_get("limitPrivate").unwrap_or(false),
            allowed_email_domains: parse_allowed_domains(allowed_raw.as_deref()),
            subscriber_timezones: parse_subscriber_timezones(tz_raw.as_ref()),
            only_show_scoped_incidents: row.try_get("onlyShowScopedIncidents").unwrap_or(false),
        });
    }
    Ok(pages)
}

async fn resolve_status_page_url(pool: &PgPool, base_url: &str, page_id: Uuid) -> String {
    let domain_row: Option<(String, bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "fullDomain",
                  COALESCE("isSslProvisioned", FALSE),
                  COALESCE("isCustomCertificate", FALSE),
                  COALESCE("isCnameVerified", FALSE)
           FROM "StatusPageDomain"
           WHERE "statusPageId" = $1 AND "deletedAt" IS NULL
             AND (COALESCE("isSslProvisioned", FALSE) = TRUE
                  OR COALESCE("isCustomCertificate", FALSE) = TRUE
                  OR COALESCE("isCnameVerified", FALSE) = TRUE)
           ORDER BY (COALESCE("isSslProvisioned", FALSE) OR COALESCE("isCustomCertificate", FALSE)) DESC,
                    "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(page_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    if let Some((full_domain, ssl, custom_cert, _)) = domain_row {
        let trimmed = full_domain.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            let scheme = if ssl || custom_cert || base_url.starts_with("https://") {
                "https"
            } else {
                "http"
            };
            return format!("{scheme}://{trimmed}");
        }
    }
    format!("{}/status-page/{page_id}", base_url.trim_end_matches('/'))
}

/// Decrypts an encrypted `StatusPageSubscriber` column (`subscriberWebhook`,
/// `slackIncomingWebhookUrl`, `microsoftTeamsIncomingWebhookUrl`, or
/// `unsubscribeToken`), handling Rust `enc:v1:` ciphertext, legacy Node
/// ciphertext (with key rotation), and legacy plaintext values (`#14445`).
fn decrypt_subscriber_secret(
    raw: Option<String>,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    is_plain: impl Fn(&str) -> bool,
) -> Option<String> {
    let trimmed = raw?.trim().to_string();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) && is_plain(&trimmed) {
        return Some(trimmed);
    }
    let effective_secret = if encryption_secret.is_empty() {
        "secret"
    } else {
        encryption_secret
    };
    match decrypt_with_rotation(&trimmed, effective_secret, previous_encryption_secret) {
        Ok(plain) => {
            let plain_trimmed = plain.trim().to_string();
            (!plain_trimmed.is_empty()).then_some(plain_trimmed)
        }
        Err(_) if !trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) => Some(trimmed),
        Err(_) => None,
    }
}

fn is_plaintext_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

async fn query_subscribers_batch(
    deps: &ExecutorDeps,
    page: &LoadedStatusPage,
    after_id: Option<Uuid>,
) -> Result<SubscriberBatch, sqlx::Error> {
    let pool = &deps.pool;
    let encryption_secret = deps.env.encryption_secret_or_default();
    let previous_encryption_secret = deps.env.previous_encryption_secret();
    let private_clause = if page.limit_to_private_users {
        r#"AND "subscriberEmail" IS NOT NULL AND TRIM("subscriberEmail") <> ''
           AND LOWER(TRIM("subscriberEmail")) IN (
               SELECT LOWER(TRIM("email")) FROM "StatusPagePrivateUser"
               WHERE "statusPageId" = $1 AND "deletedAt" IS NULL AND "email" IS NOT NULL
           )"#
    } else {
        ""
    };
    let sql = format!(
        r#"SELECT "_id", "subscriberEmail", "subscriberPhone", "subscriberWebhook",
                  "slackIncomingWebhookUrl", "microsoftTeamsIncomingWebhookUrl",
                  COALESCE("isSubscribedToAllResources", TRUE) AS "allRes",
                  COALESCE("isSubscribedToAllEventTypes", TRUE) AS "allEv",
                  COALESCE("isSubscribedToAllIncidentCategories", TRUE) AS "allCategories",
                  ARRAY(SELECT c."statusPageIncidentCategoryId" FROM "StatusPageSubscriberStatusPageIncidentCategory" c WHERE c."statusPageSubscriberId" = "StatusPageSubscriber"."_id") AS "categoryIds",
                  "statusPageEventTypes", "unsubscribeToken",
                  COALESCE("isAddedByTeam", FALSE) AS "addedByTeam",
                  "language"
           FROM "StatusPageSubscriber"
           WHERE "statusPageId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isUnsubscribed", FALSE) = FALSE
             AND COALESCE("isSubscriptionConfirmed", TRUE) = TRUE
             AND ($2::uuid IS NULL OR "_id" > $2)
             {private_clause}
           ORDER BY "_id" ASC
           LIMIT $3"#
    );

    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(page.id)
        .bind(after_id)
        .bind(SUBSCRIBER_BATCH_SIZE)
        .fetch_all(pool)
        .await?;

    let rows_fetched = rows.len();
    let mut last_id: Option<Uuid> = None;
    let mut out = Vec::with_capacity(rows_fetched);
    for row in rows {
        let Ok(sub_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        last_id = Some(sub_id);
        let email: Option<String> = row
            .try_get::<Option<String>, _>("subscriberEmail")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(ref em) = email {
            if !email_matches_allowed_domains(em, &page.allowed_email_domains) {
                continue;
            }
        }

        let raw_token: Option<String> = row.try_get("unsubscribeToken").ok().flatten();
        let decrypted_token = decrypt_subscriber_secret(
            raw_token,
            &encryption_secret,
            previous_encryption_secret.as_deref(),
            is_valid_hex64,
        );
        let token = match decrypted_token.as_deref() {
            Some(t) if is_valid_hex64(t) => t.to_string(),
            _ => {
                let minted = mint_unsubscribe_token();
                let stored = if encryption_secret.is_empty() {
                    minted.clone()
                } else {
                    encrypt(&minted, &encryption_secret)
                };
                let _ = sqlx::query(
                    r#"UPDATE "StatusPageSubscriber"
                       SET "unsubscribeToken" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(sub_id)
                .bind(&stored)
                .execute(pool)
                .await;
                minted
            }
        };

        let event_types: Vec<String> = row
            .try_get::<Option<Value>, _>("statusPageEventTypes")
            .ok()
            .flatten()
            .and_then(|v| v.as_array().cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let (phone, webhook, slack_webhook, teams_webhook) = if page.limit_to_private_users {
            (None, None, None, None)
        } else {
            let clean = |col: &str| {
                row.try_get::<Option<String>, _>(col)
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            };
            let clean_secret_url = |col: &str| {
                decrypt_subscriber_secret(
                    row.try_get::<Option<String>, _>(col).ok().flatten(),
                    &encryption_secret,
                    previous_encryption_secret.as_deref(),
                    is_plaintext_url,
                )
            };
            (
                clean("subscriberPhone"),
                clean_secret_url("subscriberWebhook"),
                clean_secret_url("slackIncomingWebhookUrl"),
                clean_secret_url("microsoftTeamsIncomingWebhookUrl"),
            )
        };

        out.push(LoadedSubscriber {
            id: sub_id,
            email,
            phone,
            webhook,
            slack_webhook,
            teams_webhook,
            is_subscribed_to_all_resources: row.try_get("allRes").unwrap_or(true),
            is_subscribed_to_all_event_types: row.try_get("allEv").unwrap_or(true),
            all_categories: row.try_get("allCategories")?,
            category_ids: row
                .try_get::<Vec<Uuid>, _>("categoryIds")?
                .into_iter()
                .collect(),
            event_types,
            unsubscribe_token: token,
            is_added_by_team: row.try_get("addedByTeam").unwrap_or(false),
            language: row
                .try_get::<Option<String>, _>("language")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
        });
    }
    Ok(SubscriberBatch {
        subscribers: out,
        rows_fetched,
        last_id,
    })
}

async fn load_subscriber_resource_ids(
    pool: &PgPool,
    page_id: Uuid,
    subscriber_ids: &[Uuid],
) -> Result<HashMap<Uuid, HashSet<Uuid>>, sqlx::Error> {
    if subscriber_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT j."statusPageSubscriberId", j."statusPageResourceId"
           FROM "StatusPageSubscriberStatusPageResource" j
           JOIN "StatusPageResource" r
             ON r."_id" = j."statusPageResourceId"
            AND r."statusPageId" = $1
            AND r."deletedAt" IS NULL
           WHERE j."statusPageSubscriberId" = ANY($2::uuid[])"#,
    )
    .bind(page_id)
    .bind(subscriber_ids)
    .fetch_all(pool)
    .await?;

    let mut map: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (sub_id, res_id) in rows {
        map.entry(sub_id).or_default().insert(res_id);
    }
    Ok(map)
}

#[derive(Debug, Clone)]
struct CustomTemplateRow {
    email_subject: Option<String>,
    template_body: String,
}

async fn load_custom_template(
    pool: &PgPool,
    project_id: Uuid,
    page_id: Uuid,
    event_type: &str,
    method: &str,
) -> Option<CustomTemplateRow> {
    let (subj, body_opt): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT t."emailSubject", t."templateBody"
           FROM "StatusPageSubscriberNotificationTemplateStatusPage" j
           JOIN "StatusPageSubscriberNotificationTemplate" t
             ON t."_id" = j."statusPageSubscriberNotificationTemplateId"
            AND t."projectId" = $1
            AND t."deletedAt" IS NULL
           WHERE j."statusPageId" = $2
             AND j."projectId" = $1
             AND j."deletedAt" IS NULL
             AND t."eventType" = $3
             AND t."notificationMethod" = $4
           ORDER BY t."createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(page_id)
    .bind(event_type)
    .bind(method)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let body = body_opt.filter(|s| !s.trim().is_empty())?;
    Some(CustomTemplateRow {
        email_subject: subj.filter(|s| !s.trim().is_empty()),
        template_body: body,
    })
}

/// Builds BOTH the email-HTML variable map (used by default `.hbs` templates and
/// custom email HTML bodies) AND the plain-text variable map (used by email subjects,
/// SMS, Slack, and Microsoft Teams custom templates) from one unified `EventNotificationPayload`.
#[allow(clippy::too_many_arguments)]
fn build_event_template_vars(
    kind: SubscriberNotificationJobKind,
    page: &LoadedStatusPage,
    payload: &EventNotificationPayload,
    resources_names: &[String],
    affected_status_pages: &str,
    details_url: &str,
    unsubscribe_url: &str,
    translator: &ServerTranslator,
) -> (Map<String, Value>, Map<String, Value>) {
    let none_label = translator.translate_text("None");
    let resources_plain = if resources_names.is_empty() {
        none_label.clone()
    } else {
        resources_names.join(", ")
    };
    let resources_html = if resources_names.is_empty() {
        safe_html_escape(&none_label)
    } else {
        resources_names
            .iter()
            .map(|n| safe_html_escape(n))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let desc_html = if payload.description_markdown.trim().is_empty() {
        String::new()
    } else {
        render_email_markdown(&payload.description_markdown)
    };
    let note_plain = payload.note_markdown.as_deref().unwrap_or("").to_string();
    let note_html = if note_plain.trim().is_empty() {
        String::new()
    } else {
        render_email_markdown(&note_plain)
    };
    let postmortem_plain = payload
        .postmortem_markdown
        .as_deref()
        .unwrap_or("")
        .to_string();
    let postmortem_html = if postmortem_plain.trim().is_empty() {
        String::new()
    } else {
        render_email_markdown(&postmortem_plain)
    };

    // When it was posted, starts and ends, on the server's clock; and its start in each of the
    // page's time zones (`SubscriberTemplateValues.date`, `scheduledAt`).
    let language = translator.language();
    let date = |at: Option<DateTime<Utc>>| {
        at.map(|at| friendly_server_date(at, language))
            .unwrap_or_default()
    };
    let posted_at = date(payload.posted_at);
    let scheduled_start = date(payload.starts_at);
    let scheduled_end = date(payload.ends_at);
    let scheduled_at = payload
        .starts_at
        .map(|at| dates_on_page(at, &page.subscriber_timezones, language))
        .unwrap_or_default();

    let state_label = payload.state_name.as_deref().unwrap_or("").to_string();
    let state_color = payload.state_color.as_deref().unwrap_or("").to_string();
    let state_text_color = if state_color.is_empty() {
        String::new()
    } else {
        contrast_text_color(&state_color).to_string()
    };

    let sev_label = payload.severity_name.as_deref().unwrap_or("").to_string();
    let sev_color = payload.severity_color.as_deref().unwrap_or("").to_string();
    let sev_text_color = if sev_color.is_empty() {
        String::new()
    } else {
        contrast_text_color(&sev_color).to_string()
    };

    let labels_joined = payload.incident_labels.join(", ");

    let email_title = match kind {
        SubscriberNotificationJobKind::IncidentStateChanged
        | SubscriberNotificationJobKind::EpisodeStateChanged => {
            let effective_state = if state_label.is_empty() {
                translator.translate_text("Updated")
            } else {
                state_label.clone()
            };
            if resources_names.is_empty() {
                translator
                    .translate_template("Incident is {{state}}", &[("state", &effective_state)])
            } else {
                translator.translate_template(
                    "Incident on {{resources}} is {{state}}",
                    &[("resources", &resources_plain), ("state", &effective_state)],
                )
            }
        }
        _ => payload.title.clone(),
    };

    let mut email_vars = Map::new();
    let mut plain_vars = Map::new();

    // Shared status page variables
    for (k, v) in [
        ("statusPageName", page.name.as_str()),
        ("statusPageUrl", page.url.as_str()),
        ("detailsUrl", details_url),
        ("unsubscribeUrl", unsubscribe_url),
        ("logoUrl", page.logo_url.as_str()),
        (
            "isPublicStatusPage",
            if page.is_public { "true" } else { "false" },
        ),
        (
            "subscriberEmailNotificationFooterText",
            page.footer_text.as_str(),
        ),
        ("preheader", payload.title.as_str()),
        ("emailTitle", email_title.as_str()),
        ("affectedStatusPages", affected_status_pages),
        ("incidentLabels", labels_joined.as_str()),
    ] {
        email_vars.insert(k.to_string(), json!(v));
        plain_vars.insert(k.to_string(), json!(v));
    }

    email_vars.insert("resourcesAffected".to_string(), json!(resources_html));
    plain_vars.insert("resourcesAffected".to_string(), json!(resources_plain));

    // Note & postedAt (populated on note events + kept under postedNote alias)
    email_vars.insert("note".to_string(), json!(note_html));
    email_vars.insert("postedNote".to_string(), json!(note_html));
    email_vars.insert("postedAt".to_string(), json!(posted_at));
    plain_vars.insert("note".to_string(), json!(note_plain));
    plain_vars.insert("postedNote".to_string(), json!(note_plain));
    plain_vars.insert("postedAt".to_string(), json!(posted_at));

    // Incident fields
    if payload.incident_id.is_some() {
        for (k, v) in [
            ("incidentTitle", payload.title.as_str()),
            ("incidentNumber", payload.incident_number.as_str()),
            ("incidentState", state_label.as_str()),
            ("incidentStateColor", state_color.as_str()),
            ("incidentStateTextColor", state_text_color.as_str()),
            ("incidentSeverity", sev_label.as_str()),
            ("incidentSeverityColor", sev_color.as_str()),
            ("incidentSeverityTextColor", sev_text_color.as_str()),
        ] {
            if !v.is_empty()
                || matches!(
                    k,
                    "incidentTitle" | "incidentNumber" | "incidentState" | "incidentSeverity"
                )
            {
                email_vars.insert(k.to_string(), json!(v));
                plain_vars.insert(k.to_string(), json!(v));
            }
        }
        email_vars.insert("incidentDescription".to_string(), json!(desc_html));
        plain_vars.insert(
            "incidentDescription".to_string(),
            json!(payload.description_markdown),
        );
        email_vars.insert("postmortemNote".to_string(), json!(postmortem_html));
        email_vars.insert("incidentPostmortem".to_string(), json!(postmortem_html));
        plain_vars.insert("postmortemNote".to_string(), json!(postmortem_plain));
        plain_vars.insert("incidentPostmortem".to_string(), json!(postmortem_plain));

        let custom_fields = &payload.incident_custom_fields;
        let rows = custom_fields.email_rows(&page.subscriber_timezones);
        if !rows.is_empty() {
            email_vars.insert("customFieldRows".to_string(), Value::Array(rows));
        }
        let values = custom_fields.template_values(&page.subscriber_timezones, translator);
        for (vars, by_key) in [
            (&mut email_vars, values.html_by_key),
            (&mut plain_vars, values.plain_by_key),
        ] {
            let by_key = Value::Object(by_key);
            vars.insert("incident".to_string(), json!({ "customFields": by_key }));
            vars.insert("customFields".to_string(), by_key);
        }
    }

    // Episode fields
    if payload.episode_id.is_some() {
        for (k, v) in [
            ("episodeTitle", payload.title.as_str()),
            ("episodeState", state_label.as_str()),
            ("episodeStateColor", state_color.as_str()),
            ("episodeStateTextColor", state_text_color.as_str()),
            ("episodeSeverity", sev_label.as_str()),
            ("episodeSeverityColor", sev_color.as_str()),
            ("episodeSeverityTextColor", sev_text_color.as_str()),
        ] {
            if !v.is_empty() || matches!(k, "episodeTitle" | "episodeState" | "episodeSeverity") {
                email_vars.insert(k.to_string(), json!(v));
                plain_vars.insert(k.to_string(), json!(v));
            }
        }
        email_vars.insert("episodeDescription".to_string(), json!(desc_html));
        plain_vars.insert(
            "episodeDescription".to_string(),
            json!(payload.description_markdown),
        );
    }

    // Scheduled Maintenance fields (both default template keys & custom template keys)
    if payload.scheduled_maintenance_id.is_some() {
        for (k, v) in [
            ("eventTitle", payload.title.as_str()),
            ("scheduledMaintenanceTitle", payload.title.as_str()),
            ("scheduledEventTitle", payload.title.as_str()),
            ("eventState", state_label.as_str()),
            ("scheduledMaintenanceState", state_label.as_str()),
            ("scheduledEventState", state_label.as_str()),
            ("eventStateColor", state_color.as_str()),
            ("eventStateTextColor", state_text_color.as_str()),
        ] {
            if !v.is_empty()
                || matches!(
                    k,
                    "eventTitle"
                        | "scheduledMaintenanceTitle"
                        | "scheduledEventTitle"
                        | "eventState"
                        | "scheduledMaintenanceState"
                        | "scheduledEventState"
                )
            {
                email_vars.insert(k.to_string(), json!(v));
                plain_vars.insert(k.to_string(), json!(v));
            }
        }
        email_vars.insert("eventDescription".to_string(), json!(desc_html));
        email_vars.insert(
            "scheduledMaintenanceDescription".to_string(),
            json!(desc_html),
        );
        email_vars.insert("scheduledEventDescription".to_string(), json!(desc_html));
        email_vars.insert(
            "scheduledAt".to_string(),
            json!(dates_in_html(&scheduled_at)),
        );
        email_vars.insert("scheduledStartTime".to_string(), json!(scheduled_start));
        email_vars.insert("scheduledEndTime".to_string(), json!(scheduled_end));

        plain_vars.insert(
            "eventDescription".to_string(),
            json!(payload.description_markdown),
        );
        plain_vars.insert(
            "scheduledMaintenanceDescription".to_string(),
            json!(payload.description_markdown),
        );
        plain_vars.insert(
            "scheduledEventDescription".to_string(),
            json!(payload.description_markdown),
        );
        plain_vars.insert("scheduledAt".to_string(), json!(scheduled_at.join(", ")));
        plain_vars.insert("scheduledStartTime".to_string(), json!(scheduled_start));
        plain_vars.insert("scheduledEndTime".to_string(), json!(scheduled_end));
    }

    // Announcement fields
    if payload.announcement_id.is_some() {
        email_vars.insert("announcementTitle".to_string(), json!(payload.title));
        email_vars.insert("announcementDescription".to_string(), json!(desc_html));
        plain_vars.insert("announcementTitle".to_string(), json!(payload.title));
        plain_vars.insert(
            "announcementDescription".to_string(),
            json!(payload.description_markdown),
        );
    }

    (email_vars, plain_vars)
}

#[derive(Debug, Clone)]
struct LocalizedDefaultCopy {
    email_subject: String,
    sms_body: String,
    slack_text: String,
    teams_title: String,
    teams_markdown: String,
}

#[allow(clippy::too_many_arguments)]
fn build_localized_default_copy(
    kind: SubscriberNotificationJobKind,
    page: &LoadedStatusPage,
    payload: &EventNotificationPayload,
    resources_names: &[String],
    details_url: &str,
    unsubscribe_url: &str,
    translator: &ServerTranslator,
    is_reminder: bool,
) -> LocalizedDefaultCopy {
    let state = payload
        .state_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| translator.translate_text("Updated"));
    let severity = payload.severity_name.as_deref().unwrap_or("");
    let none_label = translator.translate_text("None");
    let resources_plain = if resources_names.is_empty() {
        none_label
    } else {
        resources_names.join(", ")
    };

    let base_subject =
        match kind {
            SubscriberNotificationJobKind::IncidentCreated
            | SubscriberNotificationJobKind::EpisodeCreated => {
                translator.translate_template("[Incident] {{title}}", &[("title", &payload.title)])
            }
            SubscriberNotificationJobKind::IncidentPostmortemPublished => translator
                .translate_template("[Postmortem] {{title}}", &[("title", &payload.title)]),
            SubscriberNotificationJobKind::IncidentNoteCreated
            | SubscriberNotificationJobKind::EpisodeNoteCreated => translator
                .translate_template("[Incident Update] {{title}}", &[("title", &payload.title)]),
            SubscriberNotificationJobKind::IncidentNoteUpdated
            | SubscriberNotificationJobKind::EpisodeNoteUpdated => translator.translate_template(
                "[Incident Note Updated] {{title}}",
                &[("title", &payload.title)],
            ),
            SubscriberNotificationJobKind::IncidentStateChanged
            | SubscriberNotificationJobKind::EpisodeStateChanged => translator.translate_template(
                "[Incident {{state}}] {{title}}",
                &[("state", &state), ("title", &payload.title)],
            ),
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated => translator
                .translate_template(
                    "[Scheduled Maintenance] {{title}}",
                    &[("title", &payload.title)],
                ),
            SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated => translator
                .translate_template(
                    "[Scheduled Maintenance Update] {{title}}",
                    &[("title", &payload.title)],
                ),
            SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated => translator
                .translate_template(
                    "[Scheduled Maintenance Note Updated] {{title}}",
                    &[("title", &payload.title)],
                ),
            SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged => translator
                .translate_template(
                    "[Scheduled Maintenance {{state}}] {{title}}",
                    &[("state", &state), ("title", &payload.title)],
                ),
            SubscriberNotificationJobKind::AnnouncementCreated => translator
                .translate_template("[Announcement] {{title}}", &[("title", &payload.title)]),
            SubscriberNotificationJobKind::AnnouncementUpdated => translator.translate_template(
                "[Announcement Updated] {{title}}",
                &[("title", &payload.title)],
            ),
        };
    let subject_with_prefix = if is_reminder {
        format!("[Reminder] {base_subject}")
    } else {
        base_subject
    };
    let email_subject = format!("{} - {}", page.name, subject_with_prefix);

    let sms_links = translator.translate_template(
        "Details: {{detailsUrl}}. Unsub: {{unsubscribeUrl}}",
        &[
            ("detailsUrl", details_url),
            ("unsubscribeUrl", unsubscribe_url),
        ],
    );
    let sms_lead = match kind {
        SubscriberNotificationJobKind::IncidentCreated
        | SubscriberNotificationJobKind::EpisodeCreated => translator.translate_template(
            "Incident {{title}} ({{severity}}) on {{statusPageName}}. Impact: {{resources}}.",
            &[
                ("title", &payload.title),
                ("severity", severity),
                ("statusPageName", &page.name),
                ("resources", &resources_plain),
            ],
        ),
        SubscriberNotificationJobKind::IncidentPostmortemPublished => translator
            .translate_template(
            "Postmortem: {{title}} ({{severity}}) on {{statusPageName}}. Impact: {{resources}}.",
            &[
                ("title", &payload.title),
                ("severity", severity),
                ("statusPageName", &page.name),
                ("resources", &resources_plain),
            ],
        ),
        SubscriberNotificationJobKind::IncidentNoteCreated
        | SubscriberNotificationJobKind::IncidentNoteUpdated
        | SubscriberNotificationJobKind::EpisodeNoteCreated
        | SubscriberNotificationJobKind::EpisodeNoteUpdated => {
            let head = translator.translate_template(
                "Incident update: {{title}} on {{statusPageName}}.",
                &[("title", &payload.title), ("statusPageName", &page.name)],
            );
            let sub = if matches!(
                kind,
                SubscriberNotificationJobKind::IncidentNoteUpdated
                    | SubscriberNotificationJobKind::EpisodeNoteUpdated
            ) {
                translator.translate_text("A note has been updated.")
            } else {
                translator.translate_text("A new note is posted.")
            };
            format!("{head} {sub}")
        }
        SubscriberNotificationJobKind::IncidentStateChanged
        | SubscriberNotificationJobKind::EpisodeStateChanged => translator.translate_template(
            "Incident {{title}} on {{statusPageName}} is {{state}}.",
            &[
                ("title", &payload.title),
                ("statusPageName", &page.name),
                ("state", &state),
            ],
        ),
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated => {
            if resources_names.is_empty() {
                translator.translate_template(
                    "Scheduled Maintenance: {{title}} on {{statusPageName}}.",
                    &[("title", &payload.title), ("statusPageName", &page.name)],
                )
            } else {
                translator.translate_template(
                    "Scheduled Maintenance: {{title}} on {{statusPageName}}. Impact: {{resources}}.",
                    &[
                        ("title", &payload.title),
                        ("statusPageName", &page.name),
                        ("resources", &resources_plain),
                    ],
                )
            }
        }
        SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated => translator
            .translate_template(
                "Maintenance update: {{title}} on {{statusPageName}}.",
                &[("title", &payload.title), ("statusPageName", &page.name)],
            ),
        SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated => translator
            .translate_template(
                "Maintenance note updated: {{title}} on {{statusPageName}}.",
                &[("title", &payload.title), ("statusPageName", &page.name)],
            ),
        SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged => translator
            .translate_template(
                "Maintenance {{title}} on {{statusPageName}} is {{state}}.",
                &[
                    ("title", &payload.title),
                    ("statusPageName", &page.name),
                    ("state", &state),
                ],
            ),
        SubscriberNotificationJobKind::AnnouncementCreated => translator.translate_template(
            "Announcement {{title}} on {{statusPageName}}.",
            &[("title", &payload.title), ("statusPageName", &page.name)],
        ),
        SubscriberNotificationJobKind::AnnouncementUpdated => translator.translate_template(
            "Announcement updated: {{title}} on {{statusPageName}}.",
            &[("title", &payload.title), ("statusPageName", &page.name)],
        ),
    };
    let sms_body = format!("{sms_lead} {sms_links}");

    let view_label = translator.translate_text("View Status Page");
    let unsub_label = translator.translate_text("Unsubscribe");
    let resources_label = translator.translate_text("Resources Affected:");
    let severity_label = translator.translate_text("Severity:");
    let status_label = translator.translate_text("Status:");
    // When a scheduled maintenance starts, in its announcement and its reminders.
    let scheduled_date = payload
        .starts_at
        .filter(|_| kind == SubscriberNotificationJobKind::ScheduledMaintenanceCreated)
        .map(|at| friendly_server_date(at, translator.language()));
    let date_label = translator.translate_text("Scheduled Date:");
    // The incident's custom fields marked to be included, one per line.
    let custom_fields = payload
        .incident_custom_fields
        .markdown_lines(&page.subscriber_timezones);

    let summary_slack = markdown_to_slack_mrkdwn(&payload.summary_markdown);
    let mut slack_parts = vec![format!("*{}* — {}", page.name, subject_with_prefix)];
    if let Some(date) = &scheduled_date {
        slack_parts.push(format!("*{date_label}* {date}"));
    }
    if !resources_names.is_empty() {
        slack_parts.push(format!("*{resources_label}* {resources_plain}"));
    }
    if !severity.is_empty() {
        slack_parts.push(format!("*{severity_label}* {severity}"));
    }
    if !state.is_empty()
        && matches!(
            kind,
            SubscriberNotificationJobKind::IncidentStateChanged
                | SubscriberNotificationJobKind::EpisodeStateChanged
                | SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged
        )
    {
        slack_parts.push(format!("*{status_label}* {state}"));
    }
    if !summary_slack.trim().is_empty() {
        slack_parts.push(summary_slack);
    }
    slack_parts.extend(
        custom_fields
            .iter()
            .map(|line| markdown_to_slack_mrkdwn(line)),
    );
    slack_parts.push(format!(
        "<{details_url}|{view_label}> | <{unsubscribe_url}|{unsub_label}>"
    ));
    let slack_text = slack_parts.join("\n");

    let mut teams_parts = vec![format!("**{}** — {}", page.name, subject_with_prefix)];
    if let Some(date) = &scheduled_date {
        teams_parts.push(format!("**{date_label}** {date}"));
    }
    if !resources_names.is_empty() {
        teams_parts.push(format!("**{resources_label}** {resources_plain}"));
    }
    if !severity.is_empty() {
        teams_parts.push(format!("**{severity_label}** {severity}"));
    }
    if !state.is_empty()
        && matches!(
            kind,
            SubscriberNotificationJobKind::IncidentStateChanged
                | SubscriberNotificationJobKind::EpisodeStateChanged
                | SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged
        )
    {
        teams_parts.push(format!("**{status_label}** {state}"));
    }
    if !payload.summary_markdown.trim().is_empty() {
        teams_parts.push(payload.summary_markdown.clone());
    }
    teams_parts.extend(custom_fields);
    teams_parts.push(format!(
        "[{view_label}]({details_url}) | [{unsub_label}]({unsubscribe_url})"
    ));
    let teams_markdown = teams_parts.join("\n\n");

    LocalizedDefaultCopy {
        email_subject,
        sms_body,
        slack_text,
        teams_title: subject_with_prefix,
        teams_markdown,
    }
}

/// Builds the subscriber webhook JSON payload matching Node's documented `data`
/// fields for every event kind while keeping the concise alias fields beside them.
fn build_subscriber_webhook_payload(
    kind: SubscriberNotificationJobKind,
    page: &LoadedStatusPage,
    payload: &EventNotificationPayload,
    resources_plain: &str,
    details_url: &str,
    unsubscribe_url: &str,
) -> Value {
    let meta = kind.meta();
    let mut data = Map::new();

    if let Some(inc_id) = payload.incident_id {
        data.insert("incidentId".to_string(), json!(inc_id.to_string()));
        data.insert("incidentNumber".to_string(), json!(payload.incident_number));
        data.insert("incidentTitle".to_string(), json!(payload.title));
        data.insert(
            "incidentDescription".to_string(),
            json!(payload.description_markdown),
        );
        data.insert(
            "incidentSeverity".to_string(),
            json!(payload.severity_name.as_deref().unwrap_or("")),
        );
        if let Some(ref st) = payload.state_name {
            data.insert("incidentState".to_string(), json!(st));
        }
        data.insert("resourcesAffected".to_string(), json!(resources_plain));
        data.insert(
            "customFields".to_string(),
            Value::Object(payload.incident_custom_fields.webhook_fields()),
        );
        if let Some(ref pm) = payload.postmortem_markdown {
            data.insert("postmortemNote".to_string(), json!(pm));
        }
        if let Some(ref note) = payload.note_markdown {
            data.insert("note".to_string(), json!(note));
        }
        // Keep concise alias keys beside Node's keys
        data.insert("title".to_string(), json!(payload.title));
        data.insert(
            "description".to_string(),
            json!(payload.description_markdown),
        );
        data.insert("state".to_string(), json!(payload.state_name));
        data.insert("severity".to_string(), json!(payload.severity_name));
    } else if let Some(ep_id) = payload.episode_id {
        data.insert("episodeId".to_string(), json!(ep_id.to_string()));
        data.insert("episodeTitle".to_string(), json!(payload.title));
        data.insert(
            "episodeDescription".to_string(),
            json!(payload.description_markdown),
        );
        data.insert(
            "incidentSeverity".to_string(),
            json!(payload.severity_name.as_deref().unwrap_or("")),
        );
        if let Some(ref st) = payload.state_name {
            data.insert("incidentState".to_string(), json!(st));
        }
        data.insert("resourcesAffected".to_string(), json!(resources_plain));
        if let Some(ref note) = payload.note_markdown {
            data.insert("note".to_string(), json!(note));
        }
        // Keep concise alias keys beside Node's keys
        data.insert("title".to_string(), json!(payload.title));
        data.insert(
            "description".to_string(),
            json!(payload.description_markdown),
        );
        data.insert("state".to_string(), json!(payload.state_name));
        data.insert("severity".to_string(), json!(payload.severity_name));
    } else if let Some(sm_id) = payload.scheduled_maintenance_id {
        data.insert(
            "scheduledMaintenanceId".to_string(),
            json!(sm_id.to_string()),
        );
        data.insert(
            "scheduledMaintenanceTitle".to_string(),
            json!(payload.title),
        );
        data.insert(
            "scheduledMaintenanceDescription".to_string(),
            json!(payload.description_markdown),
        );
        if let Some(ref st) = payload.state_name {
            data.insert("scheduledMaintenanceState".to_string(), json!(st));
        }
        for (name, at) in [
            ("scheduledStartTime", payload.starts_at),
            ("scheduledEndTime", payload.ends_at),
        ] {
            let date = at.map(|at| friendly_server_date(at, "en"));
            data.insert(name.to_string(), json!(date.unwrap_or_default()));
        }
        data.insert(
            "startsAt".to_string(),
            json!(payload.starts_at.map(|d| d.to_rfc3339())),
        );
        data.insert(
            "endsAt".to_string(),
            json!(payload.ends_at.map(|d| d.to_rfc3339())),
        );
        data.insert("resourcesAffected".to_string(), json!(resources_plain));
        if let Some(ref note) = payload.note_markdown {
            data.insert("note".to_string(), json!(note));
        }
        // Keep concise alias keys beside Node's keys
        data.insert("title".to_string(), json!(payload.title));
        data.insert(
            "description".to_string(),
            json!(payload.description_markdown),
        );
        data.insert("state".to_string(), json!(payload.state_name));
    } else if let Some(ann_id) = payload.announcement_id {
        data.insert("announcementId".to_string(), json!(ann_id.to_string()));
        data.insert("announcementTitle".to_string(), json!(payload.title));
        data.insert(
            "announcementDescription".to_string(),
            json!(payload.description_markdown),
        );
        if !resources_plain.is_empty() {
            data.insert("resourcesAffected".to_string(), json!(resources_plain));
        }
        // Keep concise alias keys beside Node's keys
        data.insert("title".to_string(), json!(payload.title));
        data.insert(
            "description".to_string(),
            json!(payload.description_markdown),
        );
    }

    data.insert("detailsUrl".to_string(), json!(details_url));

    json!({
        "eventType": meta.webhook_event_type,
        "statusPageId": page.id.to_string(),
        "statusPageName": page.name,
        "statusPageUrl": page.url,
        "unsubscribeUrl": unsubscribe_url,
        "data": Value::Object(data),
    })
}

async fn deliver_event_to_subscribers(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    kind: SubscriberNotificationJobKind,
    payload: &EventNotificationPayload,
    deadline: &JobDeadline,
    is_reminder: bool,
) -> Result<DeliveryReport, String> {
    let meta = kind.meta();
    let send_window_deadline = Instant::now() + SUBSCRIBER_SEND_WINDOW;

    // The pages to tell, with the resources each lists that the event affects.
    // An incident or an episode reaches them through its incidents' monitors,
    // each narrowed by its status page scope; email and SMS then go once per
    // address across pages when one of the incidents is scoped.
    let (resources_by_page, candidate_page_ids, use_dedupe) =
        if let Some(ref reaches) = payload.incident_reaches {
            let reached = resolve_pages_for_reaches(
                &deps.pool,
                payload.project_id,
                reaches,
                payload.incident_id.is_some(),
            )
            .await
            .map_err(|e| format!("failed to resolve status page resources: {e}"))?;
            let page_ids: Vec<Uuid> = reached.resources_by_page.keys().copied().collect();
            (reached.resources_by_page, page_ids, reached.is_scoped)
        } else {
            let by_page =
                resolve_resources_by_page(&deps.pool, payload.project_id, &payload.monitor_ids)
                    .await
                    .map_err(|e| format!("failed to resolve status page resources: {e}"))?;
            let page_ids: Vec<Uuid> = payload
                .explicit_page_ids
                .clone()
                .unwrap_or_else(|| by_page.keys().copied().collect());
            (by_page, page_ids, false)
        };

    let pages = load_eligible_status_pages(
        &deps.pool,
        &deps.public_base_url(),
        payload.project_id,
        &candidate_page_ids,
        meta.visibility_col,
    )
    .await
    .map_err(|e| format!("failed to load eligible status pages: {e}"))?;

    let affected_status_pages = pages
        .iter()
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");

    let mut report = DeliveryReport::default();
    let dedupe_emails: Arc<TokioMutex<HashSet<String>>> = Arc::new(TokioMutex::new(HashSet::new()));
    let dedupe_phones: Arc<TokioMutex<HashSet<String>>> = Arc::new(TokioMutex::new(HashSet::new()));

    let concurrency = deps
        .env
        .get_non_empty("SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_SEND_CONCURRENCY);

    let allow_private_team_webhooks = allows_private_network_webhooks(
        deps.env
            .get_non_empty("ALLOW_PRIVATE_NETWORK_WEBHOOKS")
            .as_deref(),
    );

    let slack_client = SlackClient::new("https://slack.com/api", true);
    let teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true);

    for page in &pages {
        if !page.send_subscriber_notifications {
            continue;
        }
        let page_id_lower = page.id.to_string().to_ascii_lowercase();
        if payload.already_notified_pages.contains(&page_id_lower) {
            continue;
        }
        if deadline.has_passed() || Instant::now() >= send_window_deadline {
            report.unreached = report.unreached.saturating_add(1);
            break;
        }
        report.pages_attempted = report.pages_attempted.saturating_add(1);

        let page_resources = resources_by_page.get(&page.id).cloned().unwrap_or_default();
        let affected_res_ids: HashSet<Uuid> = page_resources.iter().map(|(id, _)| *id).collect();
        let resources_names: Vec<String> = page_resources.iter().map(|(_, n)| n.clone()).collect();
        let resources_plain = resources_names.join(", ");

        // Load custom SMTP server if configured on StatusPage.
        let custom_smtp_server: Option<EmailServer> =
            match (page.smtp_config_id, dispatcher.mail_service()) {
                (Some(smtp_id), Some(mail)) => mail
                    .project_smtp_config_server(&smtp_id.to_string())
                    .await
                    .ok()
                    .flatten(),
                _ => None,
            };

        // Load custom templates per channel.
        let custom_email_tpl = if custom_smtp_server.is_some() {
            load_custom_template(
                &deps.pool,
                payload.project_id,
                page.id,
                meta.custom_template_event_type,
                "Email",
            )
            .await
        } else {
            None
        };
        let custom_sms_tpl = load_custom_template(
            &deps.pool,
            payload.project_id,
            page.id,
            meta.custom_template_event_type,
            "SMS",
        )
        .await;
        let custom_slack_tpl = load_custom_template(
            &deps.pool,
            payload.project_id,
            page.id,
            meta.custom_template_event_type,
            "Slack",
        )
        .await;
        let custom_teams_tpl = load_custom_template(
            &deps.pool,
            payload.project_id,
            page.id,
            meta.custom_template_event_type,
            "Microsoft Teams",
        )
        .await;

        let details_url = format!("{}{}", page.url.trim_end_matches('/'), payload.details_path);
        let is_announcement_without_resources = matches!(
            kind,
            SubscriberNotificationJobKind::AnnouncementCreated
                | SubscriberNotificationJobKind::AnnouncementUpdated
        ) && affected_res_ids.is_empty();

        let category_ids: HashSet<Uuid> = if let Some(incident_id) = payload.incident_id {
            sqlx::query_scalar::<_, Uuid>(r#"SELECT c."_id" FROM "StatusPageIncidentCategory" c
                JOIN "IncidentLabel" il ON il."labelId" = c."labelId"
                WHERE il."incidentId" = $1 AND c."statusPageId" = $2 AND c."projectId" = $3 AND c."deletedAt" IS NULL"#)
                .bind(incident_id).bind(page.id).bind(payload.project_id).fetch_all(&deps.pool).await
                .map_err(|error| format!("failed to resolve incident categories: {error}"))?.into_iter().collect()
        } else {
            HashSet::new()
        };
        let mut page_sent = 0u64;
        let mut page_failed = 0u64;
        let mut page_unreached = 0u64;
        let mut after_id: Option<Uuid> = None;

        loop {
            let batch = query_subscribers_batch(deps, page, after_id)
                .await
                .map_err(|e| format!("failed to query subscribers batch: {e}"))?;
            let rows_fetched = batch.rows_fetched;
            after_id = batch.last_id;
            if rows_fetched == 0 {
                break;
            }

            let sub_ids: Vec<Uuid> = batch.subscribers.iter().map(|s| s.id).collect();
            let sub_res_map = if page.allow_choose_resources && !sub_ids.is_empty() {
                load_subscriber_resource_ids(&deps.pool, page.id, &sub_ids)
                    .await
                    .map_err(|e| format!("failed to load subscriber resources: {e}"))?
            } else {
                HashMap::new()
            };

            let eligible: Vec<LoadedSubscriber> = batch
                .subscribers
                .into_iter()
                .filter(|sub| {
                    // Uncategorized incidents bypass categories, retaining resource and event rules.
                    if !category_matches(
                        page.allow_choose_categories,
                        sub.all_categories,
                        &category_ids,
                        &sub.category_ids,
                    ) {
                        return false;
                    }
                    if page.allow_choose_resources
                        && !sub.is_subscribed_to_all_resources
                        && !is_announcement_without_resources
                    {
                        let chosen = sub_res_map.get(&sub.id);
                        let intersects = chosen.is_some_and(|set| {
                            set.iter().any(|rid| affected_res_ids.contains(rid))
                        });
                        if !intersects {
                            return false;
                        }
                    }
                    !(page.allow_choose_event_types
                        && !sub.is_subscribed_to_all_event_types
                        && !sub
                            .event_types
                            .iter()
                            .any(|t| t == meta.status_page_event_type))
                })
                .collect();

            if deadline.has_passed() || Instant::now() >= send_window_deadline {
                page_unreached = page_unreached.saturating_add(eligible.len().max(1) as u64);
                break;
            }

            let results: Vec<(u64, u64, u64)> = stream::iter(eligible)
                .map(|sub| {
                    let dedupe_emails = Arc::clone(&dedupe_emails);
                    let dedupe_phones = Arc::clone(&dedupe_phones);
                    let custom_smtp_server = custom_smtp_server.clone();
                    let custom_email_tpl = custom_email_tpl.clone();
                    let custom_sms_tpl = custom_sms_tpl.clone();
                    let custom_slack_tpl = custom_slack_tpl.clone();
                    let custom_teams_tpl = custom_teams_tpl.clone();
                    let resources_names = resources_names.clone();
                    let resources_plain = resources_plain.clone();
                    let affected_status_pages = affected_status_pages.clone();
                    let details_url = details_url.clone();
                    let slack_client = slack_client.clone();
                    let teams_client = teams_client.clone();
                    async move {
                        if deadline.has_passed() || Instant::now() >= send_window_deadline {
                            return (0, 0, 1);
                        }
                        let mut sent = 0u64;
                        let mut failed = 0u64;
                        let unsubscribe_url = format!(
                            "{}/unsubscribe/{}-{}",
                            page.url.trim_end_matches('/'),
                            sub.id.to_string().to_ascii_lowercase(),
                            sub.unsubscribe_token
                        );
                        let reader_lang = sub
                            .language
                            .clone()
                            .unwrap_or_else(|| page.default_language.clone());
                        let translator = ServerTranslator::for_reader(Some(&reader_lang));
                        let vars_in = |translator: &ServerTranslator| {
                            build_event_template_vars(
                                kind,
                                page,
                                payload,
                                &resources_names,
                                &affected_status_pages,
                                &details_url,
                                &unsubscribe_url,
                                translator,
                            )
                        };
                        // OneUptime's own email is in the subscriber's language. A page's own
                        // template is one text for all: its values are in the page's language
                        // (`SubscriberTemplateValues`).
                        let (email_vars, _) = vars_in(&translator);
                        let (template_email_vars, template_plain_vars) =
                            vars_in(&ServerTranslator::for_reader(Some(&page.default_language)));
                        let copy = build_localized_default_copy(
                            kind,
                            page,
                            payload,
                            &resources_names,
                            &details_url,
                            &unsubscribe_url,
                            &translator,
                            is_reminder,
                        );

                        let about = NotificationAbout {
                            project_id: Some(payload.project_id),
                            incident_id: payload.incident_id,
                            scheduled_maintenance_id: payload.scheduled_maintenance_id,
                            status_page_id: Some(page.id),
                            status_page_announcement_id: payload.announcement_id,
                            project_call_sms_config_id: page.call_sms_config_id,
                            // The page's own SMS config or the server's, never the project's default.
                            is_to_status_page_subscriber: true,
                            ..NotificationAbout::default()
                        };

                        // 1. Email
                        if let Some(ref to_email) = sub.email {
                            let norm = to_email.trim().to_ascii_lowercase();
                            let proceed = if use_dedupe {
                                dedupe_emails.lock().await.insert(norm.clone())
                            } else {
                                true
                            };
                            if proceed {
                                let envelope = if let Some(ref tpl) = custom_email_tpl {
                                    let safe_keys = HashSet::from([
                                        "resourcesAffected",
                                        "incidentDescription",
                                        "postmortemNote",
                                        "incidentPostmortem",
                                        "episodeDescription",
                                        "eventDescription",
                                        "scheduledMaintenanceDescription",
                                        "scheduledEventDescription",
                                        "announcementDescription",
                                        "note",
                                        "postedNote",
                                        "postedAt",
                                        "scheduledAt",
                                        "subscriberEmailNotificationFooterText",
                                    ]);
                                    let compiled_body = compile_email_body_template(
                                        &tpl.template_body,
                                        &template_email_vars,
                                        &safe_keys,
                                    );
                                    let compiled_subj = tpl
                                        .email_subject
                                        .as_deref()
                                        .map(|s| compile_plain_template(s, &template_plain_vars))
                                        .unwrap_or_else(|| copy.email_subject.clone());
                                    let mut blank_vars = Map::new();
                                    blank_vars.insert("body".to_string(), json!(compiled_body));
                                    EmailEnvelope {
                                        subject: compiled_subj,
                                        is_subject_literal: true,
                                        template_type: Some("BlankTemplate.hbs".to_string()),
                                        vars: blank_vars,
                                        body: None,
                                        language: None,
                                    }
                                } else {
                                    EmailEnvelope {
                                        subject: copy.email_subject.clone(),
                                        is_subject_literal: true,
                                        template_type: Some(meta.default_hbs_template.to_string()),
                                        vars: email_vars.clone(),
                                        body: None,
                                        language: (reader_lang != "en")
                                            .then_some(reader_lang.clone()),
                                    }
                                };
                                let out = dispatcher
                                    .send_email(to_email, envelope, &about, custom_smtp_server)
                                    .await;
                                if out.sent {
                                    sent += 1;
                                } else {
                                    if use_dedupe {
                                        dedupe_emails.lock().await.remove(&norm);
                                    }
                                    failed += 1;
                                }
                            }
                        }

                        // 2. SMS (always plain text variables, never email HTML)
                        if let Some(ref phone) = sub.phone {
                            let norm = normalize_phone_key(phone);
                            let proceed = if use_dedupe {
                                dedupe_phones.lock().await.insert(norm.clone())
                            } else {
                                true
                            };
                            if proceed {
                                let sms_body = if let Some(ref tpl) = custom_sms_tpl {
                                    compile_plain_template(&tpl.template_body, &template_plain_vars)
                                } else {
                                    copy.sms_body.clone()
                                };
                                let out = dispatcher.send_sms(phone, &sms_body, &about).await;
                                if out.sent {
                                    sent += 1;
                                } else {
                                    if use_dedupe {
                                        dedupe_phones.lock().await.remove(&norm);
                                    }
                                    failed += 1;
                                }
                            }
                        }

                        // 3. Unsigned SSRF-pinned Webhook (never deduped)
                        if let Some(ref wh_url) = sub.webhook {
                            let body = build_subscriber_webhook_payload(
                                kind,
                                page,
                                payload,
                                &resources_plain,
                                &details_url,
                                &unsubscribe_url,
                            );
                            let ssrf = if sub.is_added_by_team && allow_private_team_webhooks {
                                SsrfPolicy {
                                    allow_private_networks: true,
                                    ..SsrfPolicy::default()
                                }
                            } else {
                                SsrfPolicy::default()
                            };
                            let dispatch = start_subscriber_post(
                                DeliveryChannel::Webhook,
                                DeliveryProvider::Webhook,
                                DeliveryDestination::StatusPageSubscriber,
                            );
                            let delivered =
                                send_unsigned_subscriber_webhook(wh_url, &body, &ssrf).await;
                            count_subscriber_post(dispatch, delivered);
                            if delivered {
                                sent += 1;
                            } else {
                                failed += 1;
                            }
                        }

                        // 4. Slack Incoming Webhook (never deduped; plain vars + Slack mrkdwn)
                        if let Some(ref slack_url) = sub.slack_webhook {
                            let text = if let Some(ref tpl) = custom_slack_tpl {
                                markdown_to_slack_mrkdwn(&compile_plain_template(
                                    &tpl.template_body,
                                    &template_plain_vars,
                                ))
                            } else {
                                copy.slack_text.clone()
                            };
                            let dispatch = start_subscriber_post(
                                DeliveryChannel::Slack,
                                DeliveryProvider::Slack,
                                DeliveryDestination::IncomingWebhook,
                            );
                            let ok = if is_valid_slack_incoming_webhook_url(slack_url) {
                                let blocks = vec![json!({
                                    "type": "section",
                                    "text": {
                                        "type": "mrkdwn",
                                        "text": text.chars().take(3000).collect::<String>(),
                                    }
                                })];
                                slack_client
                                    .send_incoming_webhook(slack_url, &text, Some(&blocks))
                                    .await
                                    .is_ok()
                            } else {
                                false
                            };
                            count_subscriber_post(dispatch, ok);
                            if ok {
                                sent += 1;
                            } else {
                                failed += 1;
                            }
                        }

                        // 5. Microsoft Teams Incoming Webhook (never deduped; plain vars)
                        if let Some(ref teams_url) = sub.teams_webhook {
                            let md = if let Some(ref tpl) = custom_teams_tpl {
                                compile_plain_template(&tpl.template_body, &template_plain_vars)
                            } else {
                                copy.teams_markdown.clone()
                            };
                            let dispatch = start_subscriber_post(
                                DeliveryChannel::MicrosoftTeams,
                                DeliveryProvider::MicrosoftTeams,
                                DeliveryDestination::IncomingWebhook,
                            );
                            let ok = if is_valid_teams_incoming_webhook_url(teams_url) {
                                teams_client
                                    .send_incoming_webhook(teams_url, &copy.teams_title, &md)
                                    .await
                                    .is_ok()
                            } else {
                                false
                            };
                            count_subscriber_post(dispatch, ok);
                            if ok {
                                sent += 1;
                            } else {
                                failed += 1;
                            }
                        }

                        (sent, failed, 0)
                    }
                })
                .buffer_unordered(concurrency)
                .collect()
                .await;

            for (s, f, u) in results {
                page_sent = page_sent.saturating_add(s);
                page_failed = page_failed.saturating_add(f);
                page_unreached = page_unreached.saturating_add(u);
            }

            if page_unreached > 0
                || rows_fetched < (SUBSCRIBER_BATCH_SIZE as usize)
                || after_id.is_none()
            {
                break;
            }
        }

        report.total_sent = report.total_sent.saturating_add(page_sent);
        report.total_failed = report.total_failed.saturating_add(page_failed);
        report.unreached = report.unreached.saturating_add(page_unreached);

        // Checkpoint completed page on Incident Created so retries resume cleanly.
        if kind == SubscriberNotificationJobKind::IncidentCreated
            && page_failed == 0
            && page_unreached == 0
        {
            if let Some(inc_id) = payload.incident_id {
                let _ = sqlx::query(
                    r#"UPDATE "Incident"
                       SET "statusPagesNotifiedOnCreation" =
                           CASE
                               WHEN jsonb_typeof("statusPagesNotifiedOnCreation") = 'array'
                               THEN "statusPagesNotifiedOnCreation" || to_jsonb($2::text)
                               ELSE jsonb_build_array($2::text)
                           END,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(inc_id)
                .bind(&page_id_lower)
                .execute(&deps.pool)
                .await;
            }
        }
    }

    Ok(report)
}

/// One post to a status page subscriber's own endpoint - its webhook, its Slack or Microsoft
/// Teams incoming webhook - as its request is about to be made, as the Node release's
/// `StatusPageSubscriberWebhookUtil` and `measureIncomingWebhookPost` started it: on the
/// subscriber's own endpoint, never an on-call page.
fn start_subscriber_post(
    channel: DeliveryChannel,
    provider: DeliveryProvider,
    destination: DeliveryDestination,
) -> DeliveryDispatch {
    DeliveryDispatch::start(channel)
        .via(provider)
        .to_destination(destination)
        .on_settings(DeliveryConfig::Project)
}

/// Counts the post `dispatch` started for OneUptime Health > Delivery and
/// `notification.send.count`: delivered only when the endpoint took it.
fn count_subscriber_post(mut dispatch: DeliveryDispatch, delivered: bool) {
    dispatch.end_as_sent(delivered);
}

async fn send_unsigned_subscriber_webhook(
    raw_url: &str,
    payload: &Value,
    ssrf_policy: &SsrfPolicy,
) -> bool {
    let Ok(ips) = resolve_url_ips(raw_url).await else {
        return false;
    };
    let Ok(validated) = ssrf_policy.validate_url_and_ips(raw_url, &ips) else {
        return false;
    };
    let mut builder = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WEBHOOK_ATTEMPT_TIMEOUT);
    if let Some(url::Host::Domain(domain)) = validated.host() {
        builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(domain, ips)));
    }
    let Ok(client) = builder.build() else {
        return false;
    };
    for attempt in 0..WEBHOOK_MAX_ATTEMPTS {
        match client
            .post(raw_url)
            .header(reqwest::header::USER_AGENT, "OneUptime-Webhook/1.0")
            .json(payload)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => return true,
            _ => {
                if attempt + 1 < WEBHOOK_MAX_ATTEMPTS {
                    tokio::time::sleep(Duration::from_millis(250 * (1u64 << attempt))).await;
                }
            }
        }
    }
    false
}

async fn write_subscriber_notification_feed(
    pool: &PgPool,
    payload: &EventNotificationPayload,
    status: &str,
    message: &str,
) {
    let color = if status == "Success" {
        "#3b82f6"
    } else if status == "Skipped" {
        "#eab308"
    } else {
        "#ef4444"
    };
    if let Some(inc_id) = payload.incident_id {
        let _ = sqlx::query(
            r#"INSERT INTO "IncidentFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
                   "incidentFeedEventType", "feedInfoInMarkdown", "displayColor", "postedAt"
               ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'SubscriberNotificationSent', $4, $5, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(payload.project_id)
        .bind(inc_id)
        .bind(message)
        .bind(color)
        .execute(pool)
        .await;
    } else if let Some(ep_id) = payload.episode_id {
        let _ = sqlx::query(
            r#"INSERT INTO "IncidentEpisodeFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "incidentEpisodeId",
                   "incidentEpisodeFeedEventType", "feedInfoInMarkdown", "displayColor", "postedAt"
               ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'SubscriberNotificationSent', $4, $5, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(payload.project_id)
        .bind(ep_id)
        .bind(message)
        .bind(color)
        .execute(pool)
        .await;
    } else if let Some(sm_id) = payload.scheduled_maintenance_id {
        let _ = sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "scheduledMaintenanceId",
                   "scheduledMaintenanceFeedEventType", "feedInfoInMarkdown", "displayColor", "postedAt"
               ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'SubscriberNotificationSent', $4, $5, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(payload.project_id)
        .bind(sm_id)
        .bind(message)
        .bind(color)
        .execute(pool)
        .await;
    }
}

/// Computes the earliest reminder time strictly after `now` from `starts_at` minus
/// each `Recurring` interval entry (`sendSubscriberNotificationsOnBeforeTheEvent`).
pub fn compute_next_reminder_time(
    starts_at: DateTime<Utc>,
    reminders_json: Option<&Value>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let arr = reminders_json?.as_array()?;
    let mut best: Option<DateTime<Utc>> = None;
    for entry in arr {
        let Some(delta) = parse_recurring_duration(entry) else {
            continue;
        };
        let candidate = ou_tz::earlier(starts_at, Some(delta));
        if candidate > now && best.is_none_or(|b| candidate < b) {
            best = Some(candidate);
        }
    }
    best
}

fn parse_recurring_duration(entry: &Value) -> Option<ChronoDuration> {
    let val_obj = entry.get("value").unwrap_or(entry);
    let interval_type = val_obj
        .get("intervalType")
        .and_then(Value::as_str)
        .unwrap_or("");
    let count = val_obj
        .get("intervalCount")
        .and_then(|c| c.get("value").or(Some(c)))
        .and_then(Value::as_i64)
        .unwrap_or(1)
        .max(1);
    match interval_type {
        "Minute" | "Minutes" => ChronoDuration::try_minutes(count),
        "Hour" | "Hours" => ChronoDuration::try_hours(count),
        "Day" | "Days" => ChronoDuration::try_days(count),
        "Week" | "Weeks" => ChronoDuration::try_weeks(count),
        "Month" | "Months" => ChronoDuration::try_days(count.checked_mul(30)?),
        "Year" | "Years" => ChronoDuration::try_days(count.checked_mul(365)?),
        _ => None,
    }
}

/// Job #11: `ScheduledMaintenance:SendSubscriberRemindersOnEventScheduled`.
pub async fn send_scheduled_maintenance_subscriber_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "startsAt", "sendSubscriberNotificationsOnBeforeTheEvent"
           FROM "ScheduledMaintenance"
           WHERE "deletedAt" IS NULL
             AND "nextSubscriberNotificationBeforeTheEventAt" IS NOT NULL
             AND "nextSubscriberNotificationBeforeTheEventAt" <= $1
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut processed = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let starts_at: Option<DateTime<Utc>> = row.try_get("startsAt").ok().flatten();
        let reminders_json: Option<Value> = row
            .try_get("sendSubscriberNotificationsOnBeforeTheEvent")
            .ok()
            .flatten();

        let next_reminder =
            starts_at.and_then(|st| compute_next_reminder_time(st, reminders_json.as_ref(), now));

        let updated = sqlx::query(
            r#"UPDATE "ScheduledMaintenance"
               SET "nextSubscriberNotificationBeforeTheEventAt" = $2,
                   "updatedAt" = $1
               WHERE "_id" = $3
                 AND "nextSubscriberNotificationBeforeTheEventAt" <= $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(now)
        .bind(next_reminder)
        .bind(id)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if updated.rows_affected() == 0 {
            continue;
        }
        processed = processed.saturating_add(1);

        if let Ok(Some(payload)) = load_event_payload(
            &deps.pool,
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
            id,
            project_id,
            now,
        )
        .await
        {
            let delivery = deliver_event_to_subscribers(
                deps,
                &dispatcher,
                SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
                &payload,
                deadline,
                true,
            )
            .await;
            let (st, msg) = match delivery {
                Ok(rep) if rep.total_failed > 0 => (
                    "Failed",
                    format!(
                        "Reminder sent {} notification(s), {} failed.",
                        rep.total_sent, rep.total_failed
                    ),
                ),
                Ok(rep) if rep.total_sent > 0 => (
                    "Success",
                    format!("Reminder sent to {} subscriber(s).", rep.total_sent),
                ),
                Ok(_) => (
                    "Skipped",
                    "No subscribers notified for reminder.".to_string(),
                ),
                Err(e) => ("Failed", format!("Reminder failed: {e}")),
            };
            write_subscriber_notification_feed(&deps.pool, &payload, st, &msg).await;
        }
    }
    Ok(processed)
}

/// Adds `days` whole calendar days in `tz` while keeping local wall-clock time
/// across DST transitions (matching Node's `Recurring.getOccurrence`).
fn add_calendar_days_tz(dt: DateTime<Tz>, days: i64) -> DateTime<Tz> {
    let target_date = if days >= 0 {
        dt.date_naive().checked_add_days(Days::new(days as u64))
    } else {
        dt.date_naive()
            .checked_sub_days(Days::new(days.unsigned_abs()))
    };
    let Some(target_date) = target_date else {
        // More days than the calendar holds: the first or the last time OneUptime keeps.
        let end = if days < 0 {
            ou_tz::EARLIEST
        } else {
            ou_tz::latest()
        };
        return end.with_timezone(&dt.timezone());
    };
    let naive = target_date.and_time(dt.time());
    dt.timezone()
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            // Spring-forward gap: step forward 1 hour to the next valid local wall-clock time.
            let shifted = naive + ChronoDuration::hours(1);
            dt.timezone().from_local_datetime(&shifted).earliest()
        })
        .unwrap_or_else(|| ou_tz::later(dt, ChronoDuration::try_days(days)))
}

fn parse_recurring_spec(interval_json: Option<&Value>) -> (&str, i64) {
    let val_obj = interval_json.and_then(|v| v.get("value").or(Some(v)));
    let interval_type = val_obj
        .and_then(|v| v.get("intervalType"))
        .and_then(Value::as_str)
        .unwrap_or("Week");
    let count = val_obj
        .and_then(|v| v.get("intervalCount"))
        .and_then(|c| c.get("value").or(Some(c)))
        .and_then(Value::as_i64)
        .unwrap_or(1)
        .max(1);
    (interval_type, count)
}

/// Computes the next calendar-aware, DST-preserving report send time strictly
/// after `now` in `tz_name` (matching Node's `Recurring.getNextDateAfter`).
pub fn compute_next_report_date(
    current: DateTime<Utc>,
    interval_json: Option<&Value>,
    tz_name: Option<&str>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let tz: Tz = tz_name
        .and_then(|s| s.trim().parse::<Tz>().ok())
        .unwrap_or(ou_tz::UTC);
    let (interval_type, count) = parse_recurring_spec(interval_json);

    let anchor = current.with_timezone(&tz);
    let now_tz = now.with_timezone(&tz);
    if anchor > now_tz {
        return anchor.with_timezone(&Utc);
    }

    for step in 1..=2000i64 {
        let candidate = match interval_type {
            "Hour" | "Hours" => ou_tz::later(
                anchor,
                ChronoDuration::try_hours(count.saturating_mul(step)),
            ),
            "Day" | "Days" => add_calendar_days_tz(anchor, count.saturating_mul(step)),
            "Week" | "Weeks" => {
                add_calendar_days_tz(anchor, count.saturating_mul(step).saturating_mul(7))
            }
            "Month" | "Months" => add_months_tz(
                anchor,
                i32::try_from(count.saturating_mul(step)).unwrap_or(1),
            ),
            "Year" | "Years" => add_months_tz(
                anchor,
                i32::try_from(count.saturating_mul(step).saturating_mul(12)).unwrap_or(12),
            ),
            _ => add_calendar_days_tz(anchor, step.saturating_mul(7)),
        };
        if candidate > now_tz {
            return candidate.with_timezone(&Utc);
        }
    }
    add_calendar_days_tz(now_tz, 7).with_timezone(&Utc)
}

/// Computes `sendNextReportBy` when a status page enables or reschedules reports
/// (for use by StatusPage create/update hooks, matching Node's `StatusPageService.ts`).
pub fn compute_initial_next_report_date(
    report_start_date_time: Option<DateTime<Utc>>,
    interval_json: Option<&Value>,
    tz_name: Option<&str>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let anchor = report_start_date_time.unwrap_or(now);
    compute_next_report_date(anchor, interval_json, tz_name, now)
}

fn add_months_tz(dt: DateTime<Tz>, months: i32) -> DateTime<Tz> {
    let total_months = (dt.year() * 12 + (dt.month0() as i32)).saturating_add(months);
    let new_year = total_months.div_euclid(12);
    let new_month0 = total_months.rem_euclid(12) as u32;
    let max_day = days_in_month(new_year, new_month0 + 1);
    let new_day = dt.day().min(max_day);
    let Some(date) = NaiveDate::from_ymd_opt(new_year, new_month0 + 1, new_day) else {
        // More months than the calendar holds: the first or the last time OneUptime keeps.
        let end = if months < 0 {
            ou_tz::EARLIEST
        } else {
            ou_tz::latest()
        };
        return end.with_timezone(&dt.timezone());
    };
    let naive = date.and_time(dt.time());
    dt.timezone()
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            let shifted = naive + ChronoDuration::hours(1);
            dt.timezone().from_local_datetime(&shifted).earliest()
        })
        .unwrap_or_else(|| ou_tz::later(dt, ChronoDuration::try_days(i64::from(months) * 30)))
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    let cur = NaiveDate::from_ymd_opt(year, month, 1);
    match (cur, next) {
        (Some(c), Some(n)) => u32::try_from((n - c).num_days()).unwrap_or(28),
        _ => 28,
    }
}

/// Resolved reporting window for a status page email report (port of Node's
/// `Common/Utils/StatusPage/ReportPeriod.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageReportPeriod {
    /// Inclusive window start in UTC.
    pub start_date: DateTime<Utc>,
    /// Inclusive window end in UTC.
    pub end_date: DateTime<Utc>,
    /// Whole days spanned by the period (`>= 1`).
    pub number_of_days: i64,
    /// Canonical IANA timezone name used for boundaries & labels.
    pub timezone: String,
    /// `"Rolling"` or `"PreviousCalendarPeriod"`.
    pub period_type: String,
    /// Calendar interval type when `PreviousCalendarPeriod`.
    pub interval_type: Option<String>,
    /// Calendar interval count when `PreviousCalendarPeriod`.
    pub interval_count: i64,
}

/// What a report says it covers, in its reader's language (`StatusPageReportPeriodTexts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageReportPeriodTexts {
    /// After "your status summary for": "the last 30 days", "July 2026".
    pub period_name: String,
    /// "30 days (Jun 30, 2026 - Jul 30, 2026)", "Jul 1, 2026 - Jul 31, 2026".
    pub report_dates: String,
    /// The first day: "Jul 1, 2026".
    pub start_date: String,
    /// The last day: "Jul 31, 2026".
    pub end_date: String,
}

impl StatusPageReportPeriod {
    /// The period's name and its dates in `translator`'s language (`getPeriodTexts`): each day
    /// as the language writes one, read in the period's time zone.
    pub fn texts(&self, translator: &ServerTranslator) -> StatusPageReportPeriodTexts {
        let language = translator.language();
        let day =
            |at: DateTime<Utc>| date_in_timezone(at, &self.timezone, DateShape::DAY, language);
        let (start_date, end_date) = (day(self.start_date), day(self.end_date));
        let dates = [
            ("startDate", start_date.as_str()),
            ("endDate", end_date.as_str()),
        ];
        let range = translator.translate_template("{{startDate}} - {{endDate}}", &dates);
        let (period_name, report_dates) = if self.period_type == "PreviousCalendarPeriod" {
            (self.calendar_name(translator, &start_date, &range), range)
        } else {
            // One day is a sentence of its own: Russian's "one" form is for 21 and 31 too, and
            // names its count.
            let name = if self.number_of_days == 1 {
                translator.translate_text("the last day")
            } else {
                translator.translate_plural(
                    "the last {{count}} day",
                    "the last {{count}} days",
                    self.number_of_days,
                    &[],
                )
            };
            let dates = translator.translate_plural(
                "{{count}} day ({{startDate}} - {{endDate}})",
                "{{count}} days ({{startDate}} - {{endDate}})",
                self.number_of_days,
                &dates,
            );
            (
                write_digits(&name, language),
                write_digits(&dates, language),
            )
        };
        StatusPageReportPeriodTexts {
            period_name,
            report_dates,
            start_date,
            end_date,
        }
    }

    /// A calendar period's name (`getCalendarPeriodName`). Only a single unit has one a reader
    /// already knows ("July 2026"); anything longer reads clearer as its dates.
    fn calendar_name(
        &self,
        translator: &ServerTranslator,
        start_date: &str,
        range: &str,
    ) -> String {
        let unit = self
            .interval_type
            .as_deref()
            .filter(|_| self.interval_count == 1);
        let zone = self.timezone.parse::<Tz>().unwrap_or(ou_tz::UTC);
        let start = self.start_date.with_timezone(&zone).naive_local();
        let language = translator.language();
        match unit {
            Some("Month" | "Months") => write_month(start, language),
            Some("Year" | "Years") => write_digits(&start.year().to_string(), language),
            Some("Week" | "Weeks") => {
                translator.translate_template("the week of {{date}}", &[("date", start_date)])
            }
            Some("Day" | "Days") => start_date.to_string(),
            _ => range.to_string(),
        }
    }
}

fn start_of_local_midnight(tz: Tz, date: NaiveDate) -> DateTime<Tz> {
    let naive = date
        .and_hms_opt(0, 0, 0)
        .unwrap_or_else(|| date.and_time(chrono::NaiveTime::MIN));
    tz.from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            let shifted = naive + ChronoDuration::hours(1);
            tz.from_local_datetime(&shifted).earliest()
        })
        .unwrap_or_else(|| Utc::now().with_timezone(&tz))
}

/// Resolves the exact reporting period for a status page report, matching Node's
/// `StatusPageReportPeriodUtil.getReportPeriod` (`ReportPeriod.ts`).
pub fn resolve_status_page_report_period(
    period_type_raw: Option<&str>,
    interval_json: Option<&Value>,
    report_data_in_days: Option<i32>,
    tz_name: Option<&str>,
    sent_at: DateTime<Utc>,
) -> StatusPageReportPeriod {
    let tz: Tz = tz_name
        .and_then(|s| s.trim().parse::<Tz>().ok())
        .unwrap_or(ou_tz::UTC);
    let tz_str = tz.name().to_string();
    let is_previous_calendar = period_type_raw.is_some_and(|raw| {
        let norm = raw.trim().to_ascii_lowercase().replace(' ', "");
        norm == "previouscalendarperiod"
    });

    let (start_date, end_date, number_of_days, period_type, interval_type, interval_count) =
        if is_previous_calendar {
            let (itype, icount) = parse_recurring_spec(interval_json);
            let local_sent = sent_at.with_timezone(&tz);
            let end_exclusive_tz = match itype {
                "Hour" | "Hours" => {
                    let naive = local_sent
                        .date_naive()
                        .and_hms_opt(local_sent.hour(), 0, 0)
                        .unwrap_or_else(|| local_sent.naive_local());
                    tz.from_local_datetime(&naive)
                        .earliest()
                        .unwrap_or(local_sent)
                }
                "Day" | "Days" => start_of_local_midnight(tz, local_sent.date_naive()),
                "Week" | "Weeks" => {
                    let days_since_monday = i64::from(local_sent.weekday().num_days_from_monday());
                    let monday = local_sent
                        .date_naive()
                        .checked_sub_days(Days::new(days_since_monday as u64))
                        .unwrap_or_else(|| local_sent.date_naive());
                    start_of_local_midnight(tz, monday)
                }
                "Month" | "Months" => {
                    let first = NaiveDate::from_ymd_opt(local_sent.year(), local_sent.month(), 1)
                        .unwrap_or_else(|| local_sent.date_naive());
                    start_of_local_midnight(tz, first)
                }
                "Year" | "Years" => {
                    let jan1 = NaiveDate::from_ymd_opt(local_sent.year(), 1, 1)
                        .unwrap_or_else(|| local_sent.date_naive());
                    start_of_local_midnight(tz, jan1)
                }
                _ => start_of_local_midnight(tz, local_sent.date_naive()),
            };
            let start_tz = match itype {
                "Hour" | "Hours" => {
                    ou_tz::earlier(end_exclusive_tz, ChronoDuration::try_hours(icount))
                }
                "Day" | "Days" => add_calendar_days_tz(end_exclusive_tz, -icount),
                "Week" | "Weeks" => {
                    add_calendar_days_tz(end_exclusive_tz, (-icount).saturating_mul(7))
                }
                "Month" | "Months" => {
                    add_months_tz(end_exclusive_tz, -i32::try_from(icount).unwrap_or(1))
                }
                "Year" | "Years" => {
                    let months = i32::try_from(icount.saturating_mul(12)).unwrap_or(12);
                    add_months_tz(end_exclusive_tz, -months)
                }
                _ => add_calendar_days_tz(end_exclusive_tz, (-icount).saturating_mul(7)),
            };
            let start_utc = start_tz.with_timezone(&Utc);
            let end_exclusive_utc = end_exclusive_tz.with_timezone(&Utc);
            let end_utc = end_exclusive_utc - ChronoDuration::milliseconds(1);
            let days = (((end_exclusive_utc - start_utc).num_milliseconds() as f64)
                / (86_400_000.0))
                .round()
                .max(1.0) as i64;
            (
                start_utc,
                end_utc,
                days,
                "PreviousCalendarPeriod".to_string(),
                Some(itype.to_string()),
                icount,
            )
        } else {
            let days = i64::from(report_data_in_days.filter(|&d| d >= 1).unwrap_or(30));
            let start_utc = ou_tz::earlier(sent_at, ChronoDuration::try_days(days));
            (start_utc, sent_at, days, "Rolling".to_string(), None, 1)
        };

    StatusPageReportPeriod {
        start_date,
        end_date,
        number_of_days,
        timezone: tz_str,
        period_type,
        interval_type,
        interval_count,
    }
}

/// Computes the union duration in seconds of possibly overlapping `[start, end]` intervals.
pub fn merge_time_intervals_secs(intervals: &[(DateTime<Utc>, DateTime<Utc>)]) -> f64 {
    if intervals.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<(DateTime<Utc>, DateTime<Utc>)> =
        intervals.iter().copied().filter(|(s, e)| e > s).collect();
    if sorted.is_empty() {
        return 0.0;
    }
    sorted.sort_by_key(|(s, _)| *s);
    let mut total_ms: i64 = 0;
    let mut cur_start = sorted[0].0;
    let mut cur_end = sorted[0].1;
    for (s, e) in sorted.into_iter().skip(1) {
        if s <= cur_end {
            if e > cur_end {
                cur_end = e;
            }
        } else {
            total_ms = total_ms.saturating_add((cur_end - cur_start).num_milliseconds());
            cur_start = s;
            cur_end = e;
        }
    }
    total_ms = total_ms.saturating_add((cur_end - cur_start).num_milliseconds());
    (total_ms as f64) / 1000.0
}

fn precision_decimals(precision: Option<&str>) -> usize {
    match precision.unwrap_or("") {
        "99% (No Decimal)" => 0,
        "99.9% (One Decimal)" => 1,
        "99.999% (Three Decimal)" => 3,
        _ => 2,
    }
}

fn round_uptime_percent(covered_secs: f64, downtime_secs: f64, decimals: usize) -> Option<f64> {
    if covered_secs <= 0.0 {
        return None;
    }
    let clamped_down = downtime_secs.clamp(0.0, covered_secs);
    let raw = ((covered_secs - clamped_down) / covered_secs * 100.0).clamp(0.0, 100.0);
    let factor = 10_f64.powi(decimals as i32);
    Some((raw * factor).round() / factor)
}

fn format_uptime_percent(pct: f64, decimals: usize) -> String {
    format!("{pct:.decimals$}%")
}

fn downtime_minutes_ceil(downtime_secs: f64) -> u64 {
    let ms = (downtime_secs.max(0.0) * 1000.0).round();
    (ms / 60_000.0).ceil() as u64
}

#[derive(Debug, Clone)]
struct ReportTimelineSpan {
    status_id: Uuid,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct ReportResourceData {
    display_name: String,
    status_page_group_id: Option<Uuid>,
    monitor_ids: Vec<Uuid>,
    uptime_percent: Option<f64>,
    /// In English, "99.95%", or a dash for none.
    uptime_percent_as_string: String,
    downtime_secs: f64,
    /// How long it was down, in whole minutes; `None` where nothing was measured.
    downtime_minutes: Option<u64>,
    total_incident_count: i64,
    not_monitored_key: Option<&'static str>,
}

#[derive(Debug, Clone)]
struct ReportGroupRow {
    id: Uuid,
    name: String,
    parent_id: Option<Uuid>,
}

/// Job #17: `StatusPage:SendReportToSubscribers`.
pub async fn send_status_page_reports(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rows = sqlx::query(
        r#"SELECT sp."_id", sp."projectId", sp."sendNextReportBy",
                  sp."reportRecurringInterval", sp."reportDataInDays",
                  sp."reportPeriodType", sp."reportTimezone",
                  COALESCE(sp."sendSubscriberNotifications", TRUE) AS "sendSubNotif"
           FROM "StatusPage" sp
           JOIN "Project" p ON p."_id" = sp."projectId" AND p."deletedAt" IS NULL
           WHERE sp."deletedAt" IS NULL
             AND COALESCE(sp."isArchived", FALSE) = FALSE
             AND COALESCE(p."isBlocked", FALSE) = FALSE
             AND sp."isReportEnabled" = TRUE
             AND sp."sendNextReportBy" IS NOT NULL
             AND sp."sendNextReportBy" <= $1
           ORDER BY sp."_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let concurrency = deps
        .env
        .get_non_empty("SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_SEND_CONCURRENCY);
    let mut processed = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let page_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let current_due: DateTime<Utc> = row.try_get("sendNextReportBy").unwrap_or(now);
        let interval: Option<Value> = row.try_get("reportRecurringInterval").ok().flatten();
        let data_in_days: Option<i32> = row.try_get("reportDataInDays").ok().flatten();
        let period_type: Option<String> = row.try_get("reportPeriodType").ok().flatten();
        let tz_name: Option<String> = row.try_get("reportTimezone").ok().flatten();
        let send_sub_notif: bool = row.try_get("sendSubNotif").unwrap_or(true);
        let next_due =
            compute_next_report_date(current_due, interval.as_ref(), tz_name.as_deref(), now);

        let updated = sqlx::query(
            r#"UPDATE "StatusPage"
               SET "sendNextReportBy" = $2,
                   "updatedAt" = $1
               WHERE "_id" = $3
                 AND "sendNextReportBy" <= $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(now)
        .bind(next_due)
        .bind(page_id)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if updated.rows_affected() == 0 {
            continue;
        }
        processed = processed.saturating_add(1);

        if !send_sub_notif {
            continue;
        }

        let pages = load_eligible_status_pages(
            &deps.pool,
            &base_url,
            project_id,
            &[page_id],
            "isReportEnabled",
        )
        .await
        .map_err(failed)?;
        let Some(page) = pages.first() else {
            continue;
        };

        let period = Arc::new(resolve_status_page_report_period(
            period_type.as_deref(),
            interval.as_ref(),
            data_in_days,
            tz_name.as_deref(),
            now,
        ));
        let report_data = Arc::new(
            build_status_page_report_data(&deps.pool, page, &period)
                .await
                .map_err(failed)?,
        );

        let custom_smtp_server = match (page.smtp_config_id, dispatcher.mail_service()) {
            (Some(smtp_id), Some(mail)) => mail
                .project_smtp_config_server(&smtp_id.to_string())
                .await
                .ok()
                .flatten(),
            _ => None,
        };
        let custom_tpl = if custom_smtp_server.is_some() {
            load_custom_template(
                &deps.pool,
                project_id,
                page_id,
                "Subscriber Report",
                "Email",
            )
            .await
        } else {
            None
        };

        // What each email says, by its reader's language. The values of a page's own template,
        // one text for all, are in the page's language (`getReportInLanguage`).
        let is_own_template = custom_tpl.is_some();
        let mut report_vars_by_lang: HashMap<String, (Map<String, Value>, String)> = HashMap::new();
        let mut after_id: Option<Uuid> = None;

        loop {
            if deadline.has_passed() {
                break;
            }
            let batch = query_subscribers_batch(deps, page, after_id)
                .await
                .map_err(failed)?;
            let rows_fetched = batch.rows_fetched;
            after_id = batch.last_id;
            if rows_fetched == 0 {
                break;
            }

            // Pre-build one report vars map per reader language appearing in this batch.
            for sub in &batch.subscribers {
                if sub.email.is_none() {
                    continue;
                }
                let lang = sub
                    .language
                    .clone()
                    .unwrap_or_else(|| page.default_language.clone());
                report_vars_by_lang.entry(lang.clone()).or_insert_with(|| {
                    report_email_words(page, &period, &report_data, &lang, is_own_template)
                });
            }

            let lang_cache = Arc::new(report_vars_by_lang.clone());
            let email_subs: Vec<LoadedSubscriber> = batch
                .subscribers
                .into_iter()
                .filter(|s| s.email.is_some())
                .collect();

            stream::iter(email_subs)
                .map(|sub| {
                    let lang_cache = Arc::clone(&lang_cache);
                    let period = Arc::clone(&period);
                    let report_data = Arc::clone(&report_data);
                    let custom_tpl = custom_tpl.clone();
                    let custom_smtp_server = custom_smtp_server.clone();
                    let dispatcher = dispatcher.clone();
                    async move {
                        if deadline.has_passed() {
                            return;
                        }
                        let Some(ref to_email) = sub.email else {
                            return;
                        };
                        let unsubscribe_url = format!(
                            "{}/unsubscribe/{}-{}",
                            page.url.trim_end_matches('/'),
                            sub.id.to_string().to_ascii_lowercase(),
                            sub.unsubscribe_token
                        );
                        let lang = sub
                            .language
                            .clone()
                            .unwrap_or_else(|| page.default_language.clone());
                        let (mut vars, default_subject) =
                            lang_cache.get(&lang).cloned().unwrap_or_else(|| {
                                report_email_words(
                                    page,
                                    &period,
                                    &report_data,
                                    &lang,
                                    is_own_template,
                                )
                            });
                        vars.insert("unsubscribeUrl".to_string(), json!(unsubscribe_url));

                        let envelope =
                            report_email_envelope(custom_tpl.as_ref(), vars, default_subject, lang);
                        let about = NotificationAbout {
                            project_id: Some(project_id),
                            status_page_id: Some(page_id),
                            ..NotificationAbout::default()
                        };
                        let _ = dispatcher
                            .send_email(to_email, envelope, &about, custom_smtp_server)
                            .await;
                    }
                })
                .buffer_unordered(concurrency)
                .collect::<Vec<()>>()
                .await;

            if rows_fetched < (SUBSCRIBER_BATCH_SIZE as usize) || after_id.is_none() {
                break;
            }
        }
    }

    Ok(processed)
}

/// A report's values and OneUptime's own subject, for a reader of `language`. The values of a
/// page's own template are in the page's language: everyone it goes to reads the same text.
fn report_email_words(
    page: &LoadedStatusPage,
    period: &StatusPageReportPeriod,
    report: &ComputedStatusPageReport,
    language: &str,
    is_own_template: bool,
) -> (Map<String, Value>, String) {
    let reader = ServerTranslator::for_reader(Some(language));
    let vars = if is_own_template {
        let page_language = ServerTranslator::for_reader(Some(&page.default_language));
        report.to_template_vars(page, period, &page_language)
    } else {
        report.to_template_vars(page, period, &reader)
    };
    let subject = reader.translate_template(
        "[Report] {{statusPageName}}",
        &[("statusPageName", &page.name)],
    );
    (vars, subject)
}

/// A report's email (Node's `sendEmailReport`'s `sendEmail`): the page's custom report template
/// when it has one - with its own subject, a Handlebars template like its body, else OneUptime's
/// - or the built-in report, its words in `language`.
fn report_email_envelope(
    custom_tpl: Option<&CustomTemplateRow>,
    vars: Map<String, Value>,
    default_subject: String,
    language: String,
) -> EmailEnvelope {
    match custom_tpl {
        Some(tpl) => EmailEnvelope {
            subject: tpl.email_subject.clone().unwrap_or(default_subject),
            is_subject_literal: tpl.email_subject.is_none(),
            template_type: None,
            vars,
            body: Some(tpl.template_body.clone()),
            language: None,
        },
        None => EmailEnvelope {
            subject: default_subject,
            is_subject_literal: true,
            template_type: Some("StatusPageSubscriberReport.hbs".to_string()),
            vars,
            body: None,
            language: (language != "en").then_some(language),
        },
    }
}

/// What a page of a blocked project is refused a report with
/// (`STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE`).
pub const STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE: &str = "This project has been blocked, so its status pages send nothing to their subscribers. Please contact your administrator.";

/// What an archived page is refused a report with (`STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE`).
pub const STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE: &str =
    "This status page is archived, so it sends nothing to its subscribers. Unarchive it first.";

/// What a page that is no more is refused a report with (`STATUS_PAGE_GONE_MESSAGE`).
pub const STATUS_PAGE_GONE_MESSAGE: &str =
    "This status page no longer exists. It may have been deleted.";

/// Why a status page's test report goes to no one: the page sends nothing at all, so Node's
/// `getStatusPagesToSendNotification` leaves it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestReportRefusal {
    /// The page's project is blocked.
    ProjectBlocked,
    /// The page is archived.
    Archived,
    /// The page is deleted, or was never there.
    Gone,
}

impl TestReportRefusal {
    /// What the sender is told (`StatusPageService.sendEmailReport`).
    pub const fn message(self) -> &'static str {
        match self {
            Self::ProjectBlocked => STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE,
            Self::Archived => STATUS_PAGE_ARCHIVED_SENDS_NOTHING_MESSAGE,
            Self::Gone => STATUS_PAGE_GONE_MESSAGE,
        }
    }
}

/// A status page's test report: the one email Node's `StatusPageService.sendEmailReport` sends
/// when it is given an address, and how it is sent.
#[derive(Debug)]
pub struct TestStatusPageReport {
    /// The report, to the address asked for.
    pub email: OutgoingEmail,
    /// About the page, through its own SMTP server when it has one.
    pub options: EmailSendOptions,
}

/// The test report of `page_id`, a page of `project_id`, to `to_email`
/// (`StatusPageService.sendEmailReport({ email })`): the report its subscribers get next - the
/// period its report settings give, measured up to `now` - as one without a language of their
/// own reads it, in the page's default language, with no unsubscribe link. It is built whether
/// or not the page sends its subscribers anything or has its reports switched on; a page that
/// sends nothing at all is refused, saying why. The page's custom report template is used, as for
/// its subscribers, only through the page's own SMTP server.
pub async fn build_test_status_page_report(
    pool: &PgPool,
    mail: &MailService,
    base_url: &str,
    project_id: Uuid,
    page_id: Uuid,
    to_email: &str,
    now: DateTime<Utc>,
) -> Result<Result<TestStatusPageReport, TestReportRefusal>, sqlx::Error> {
    let pages = load_status_pages(pool, base_url, project_id, &[page_id], "").await?;
    let Some(page) = pages.first() else {
        return Ok(Err(test_report_refusal(pool, page_id).await?));
    };
    let Some(settings) = sqlx::query(
        r#"SELECT "reportRecurringInterval", "reportDataInDays", "reportPeriodType",
                  "reportTimezone"
           FROM "StatusPage"
           WHERE "_id" = $1"#,
    )
    .bind(page_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(Err(TestReportRefusal::Gone));
    };
    let interval: Option<Value> = settings.try_get("reportRecurringInterval").ok().flatten();
    let data_in_days: Option<i32> = settings.try_get("reportDataInDays").ok().flatten();
    let period_type: Option<String> = settings.try_get("reportPeriodType").ok().flatten();
    let tz_name: Option<String> = settings.try_get("reportTimezone").ok().flatten();
    let period = resolve_status_page_report_period(
        period_type.as_deref(),
        interval.as_ref(),
        data_in_days,
        tz_name.as_deref(),
        now,
    );
    let report_data = build_status_page_report_data(pool, page, &period).await?;

    let custom_smtp_server = match page.smtp_config_id {
        Some(smtp_id) => mail
            .project_smtp_config_server(&smtp_id.to_string())
            .await
            .ok()
            .flatten(),
        None => None,
    };
    let custom_tpl = if custom_smtp_server.is_some() {
        load_custom_template(pool, project_id, page_id, "Subscriber Report", "Email").await
    } else {
        None
    };

    let language = page.default_language.clone();
    let (mut vars, subject) =
        report_email_words(page, &period, &report_data, &language, custom_tpl.is_some());
    vars.insert("unsubscribeUrl".to_string(), json!(""));
    let envelope = report_email_envelope(custom_tpl.as_ref(), vars, subject, language);
    Ok(Ok(TestStatusPageReport {
        email: OutgoingEmail {
            to_email: to_email.to_string(),
            envelope,
            ..OutgoingEmail::default()
        },
        options: EmailSendOptions {
            email_server: custom_smtp_server,
            project_id: Some(project_id.to_string()),
            about: EmailAbout {
                status_page_id: Some(page_id.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        },
    }))
}

/// Why `page_id` sends nothing, as Node says it: its project's block first, which unarchiving
/// would not lift, then its archiving; else it is gone.
async fn test_report_refusal(
    pool: &PgPool,
    page_id: Uuid,
) -> Result<TestReportRefusal, sqlx::Error> {
    let row: Option<(bool, bool)> = sqlx::query_as(
        r#"SELECT COALESCE(p."isBlocked", FALSE), COALESCE(sp."isArchived", FALSE)
           FROM "StatusPage" sp
           LEFT JOIN "Project" p ON p."_id" = sp."projectId" AND p."deletedAt" IS NULL
           WHERE sp."_id" = $1 AND sp."deletedAt" IS NULL"#,
    )
    .bind(page_id)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some((true, _)) => TestReportRefusal::ProjectBlocked,
        Some((false, true)) => TestReportRefusal::Archived,
        _ => TestReportRefusal::Gone,
    })
}

#[derive(Debug, Clone)]
struct ComputedStatusPageReport {
    total_resources: usize,
    total_incidents: i64,
    has_uptime: bool,
    average_uptime_percent: String,
    total_downtime_minutes: Option<u64>,
    has_groups: bool,
    resources: Vec<ReportResourceData>,
    groups: Vec<ReportGroupRow>,
    group_metrics: HashMap<Uuid, ComputedGroupMetrics>,
}

#[derive(Debug, Clone)]
struct ComputedGroupMetrics {
    total_resources: usize,
    uptime_percent_as_string: String,
    downtime_minutes: Option<u64>,
    total_incident_count: i64,
}

/// A report's downtime in `language`: "4 hours, 39 minutes", or a dash where nothing was
/// measured.
fn write_downtime(minutes: Option<u64>, language: &str) -> String {
    minutes.map_or_else(
        || EMPTY_VALUE_MARK.to_string(),
        |minutes| write_duration(minutes, language),
    )
}

impl ComputedStatusPageReport {
    fn to_template_vars(
        &self,
        page: &LoadedStatusPage,
        period: &StatusPageReportPeriod,
        translator: &ServerTranslator,
    ) -> Map<String, Value> {
        let language = translator.language();
        let mut resource_values = Vec::with_capacity(self.resources.len());
        let mut group_by_id: HashMap<Uuid, &ReportGroupRow> = HashMap::new();
        for g in &self.groups {
            group_by_id.insert(g.id, g);
        }

        let mut resources_by_group: HashMap<Uuid, Vec<Value>> = HashMap::new();
        let mut ungrouped_resources: Vec<Value> = Vec::new();

        for res in &self.resources {
            let group_name = res
                .status_page_group_id
                .and_then(|gid| group_by_id.get(&gid))
                .map(|g| g.name.clone())
                .unwrap_or_default();
            let mut item = Map::new();
            item.insert("isGroup".to_string(), json!(false));
            item.insert("name".to_string(), json!(res.display_name));
            item.insert("resourceName".to_string(), json!(res.display_name));
            item.insert("groupName".to_string(), json!(group_name));
            item.insert("depth".to_string(), json!(0));
            item.insert("indentInPixels".to_string(), json!(0));
            item.insert(
                "uptimePercentAsString".to_string(),
                json!(write_percent(&res.uptime_percent_as_string, language)),
            );
            item.insert(
                "downtimeInHoursAndMinutes".to_string(),
                json!(write_downtime(res.downtime_minutes, language)),
            );
            item.insert(
                "totalIncidentCount".to_string(),
                json!(res.total_incident_count),
            );
            if let Some(key) = res.not_monitored_key {
                item.insert(
                    "notMonitoredText".to_string(),
                    json!(translator.translate_text(key)),
                );
            }
            let item_val = Value::Object(item);
            resource_values.push(item_val.clone());

            match res.status_page_group_id {
                Some(gid) if group_by_id.contains_key(&gid) => {
                    resources_by_group.entry(gid).or_default().push(item_val);
                }
                _ => ungrouped_resources.push(item_val),
            }
        }

        // Build cycle-safe group tree & flattened render rows (matching StatusPageReportTreeUtil).
        let mut children_by_parent: HashMap<Option<Uuid>, Vec<Uuid>> = HashMap::new();
        for g in &self.groups {
            let parent = g.parent_id.filter(|pid| group_by_id.contains_key(pid));
            children_by_parent.entry(parent).or_default().push(g.id);
        }

        let mut rows: Vec<Value> = ungrouped_resources.clone();
        let mut visited: HashSet<Uuid> = HashSet::new();

        #[allow(clippy::too_many_arguments)]
        fn push_group_rows(
            gid: Uuid,
            depth: i64,
            group_by_id: &HashMap<Uuid, &ReportGroupRow>,
            group_metrics: &HashMap<Uuid, ComputedGroupMetrics>,
            resources_by_group: &HashMap<Uuid, Vec<Value>>,
            children_by_parent: &HashMap<Option<Uuid>, Vec<Uuid>>,
            visited: &mut HashSet<Uuid>,
            rows: &mut Vec<Value>,
            language: &str,
        ) {
            if !visited.insert(gid) {
                return;
            }
            let Some(group) = group_by_id.get(&gid) else {
                return;
            };
            let metrics = group_metrics.get(&gid);
            rows.push(json!({
                "isGroup": true,
                "name": group.name,
                "depth": depth,
                "indentInPixels": depth * REPORT_GROUP_INDENT_PX,
                "totalResources": metrics.map_or(0, |m| m.total_resources),
                "uptimePercentAsString": metrics.map_or_else(
                    || EMPTY_VALUE_MARK.to_string(),
                    |m| write_percent(&m.uptime_percent_as_string, language),
                ),
                "downtimeInHoursAndMinutes":
                    write_downtime(metrics.and_then(|m| m.downtime_minutes), language),
                "totalIncidentCount": metrics.map_or(0, |m| m.total_incident_count),
            }));
            if let Some(group_res) = resources_by_group.get(&gid) {
                for r in group_res {
                    let mut r_obj = r.clone();
                    if let Some(map) = r_obj.as_object_mut() {
                        map.insert("depth".to_string(), json!(depth + 1));
                        map.insert(
                            "indentInPixels".to_string(),
                            json!((depth + 1) * REPORT_GROUP_INDENT_PX),
                        );
                    }
                    rows.push(r_obj);
                }
            }
            if let Some(sub_ids) = children_by_parent.get(&Some(gid)) {
                for sub_id in sub_ids {
                    push_group_rows(
                        *sub_id,
                        depth + 1,
                        group_by_id,
                        group_metrics,
                        resources_by_group,
                        children_by_parent,
                        visited,
                        rows,
                        language,
                    );
                }
            }
        }

        if let Some(roots) = children_by_parent.get(&None) {
            for root_id in roots {
                push_group_rows(
                    *root_id,
                    0,
                    &group_by_id,
                    &self.group_metrics,
                    &resources_by_group,
                    &children_by_parent,
                    &mut visited,
                    &mut rows,
                    language,
                );
            }
        }
        // Promote any cyclic groups so none silently disappear.
        for g in &self.groups {
            if !visited.contains(&g.id) {
                push_group_rows(
                    g.id,
                    0,
                    &group_by_id,
                    &self.group_metrics,
                    &resources_by_group,
                    &children_by_parent,
                    &mut visited,
                    &mut rows,
                    language,
                );
            }
        }

        let mut vars = build_status_page_report_template_vars(
            page,
            &period.texts(translator),
            &period.timezone,
            &write_percent(&self.average_uptime_percent, language),
            &write_downtime(self.total_downtime_minutes, language),
            self.total_incidents,
            self.total_resources > 0,
            self.has_uptime,
            resource_values,
            rows,
        );
        if let Some(Value::Object(ref mut rep)) = vars.get_mut("report") {
            rep.insert("hasGroups".to_string(), json!(self.has_groups));
        }
        vars
    }
}

async fn build_status_page_report_data(
    pool: &PgPool,
    page: &LoadedStatusPage,
    period: &StatusPageReportPeriod,
) -> Result<ComputedStatusPageReport, sqlx::Error> {
    let start_at = period.start_date;
    let end_at = period.end_date;

    let downtime_status_ids: HashSet<Uuid> = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "monitorStatusId" FROM "StatusPageDownMonitorStatus"
           WHERE "statusPageId" = $1"#,
    )
    .bind(page.id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    let resource_rows = sqlx::query(
        r#"SELECT "_id", "displayName", "monitorId", "monitorGroupId",
                  "statusPageGroupId", "uptimePercentPrecision"
           FROM "StatusPageResource"
           WHERE "statusPageId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "_id" ASC"#,
    )
    .bind(page.id)
    .fetch_all(pool)
    .await?;

    if resource_rows.is_empty() {
        return Ok(ComputedStatusPageReport {
            total_resources: 0,
            total_incidents: 0,
            has_uptime: false,
            average_uptime_percent: EMPTY_VALUE_MARK.to_string(),
            total_downtime_minutes: None,
            has_groups: false,
            resources: Vec::new(),
            groups: Vec::new(),
            group_metrics: HashMap::new(),
        });
    }

    let group_rows_db: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "_id", "name", "parentStatusPageGroupId"
           FROM "StatusPageGroup"
           WHERE "statusPageId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "_id" ASC"#,
    )
    .bind(page.id)
    .fetch_all(pool)
    .await?;
    let groups: Vec<ReportGroupRow> = group_rows_db
        .into_iter()
        .map(|(id, name, parent_id)| ReportGroupRow {
            id,
            name,
            parent_id,
        })
        .collect();

    // Expand monitor groups referenced by StatusPageResources.
    let mut monitor_group_ids: Vec<Uuid> = Vec::new();
    for r in &resource_rows {
        if let Ok(Some(mgid)) = r.try_get::<Option<Uuid>, _>("monitorGroupId") {
            if !monitor_group_ids.contains(&mgid) {
                monitor_group_ids.push(mgid);
            }
        }
    }
    let mut monitors_in_group: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !monitor_group_ids.is_empty() {
        let mgr_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "monitorGroupId", "monitorId"
               FROM "MonitorGroupResource"
               WHERE "monitorGroupId" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL"#,
        )
        .bind(&monitor_group_ids)
        .fetch_all(pool)
        .await?;
        for (mgid, mid) in mgr_rows {
            monitors_in_group.entry(mgid).or_default().push(mid);
        }
    }

    // Collect every distinct monitor ID across direct resources and monitor groups.
    let mut all_monitor_ids: Vec<Uuid> = Vec::new();
    let mut all_monitor_set: HashSet<Uuid> = HashSet::new();
    let mut resource_monitor_lists: Vec<Vec<Uuid>> = Vec::with_capacity(resource_rows.len());
    for r in &resource_rows {
        let mut mids: Vec<Uuid> = Vec::new();
        if let Ok(Some(mid)) = r.try_get::<Option<Uuid>, _>("monitorId") {
            mids.push(mid);
        }
        if let Ok(Some(mgid)) = r.try_get::<Option<Uuid>, _>("monitorGroupId") {
            if let Some(members) = monitors_in_group.get(&mgid) {
                for &m in members {
                    if !mids.contains(&m) {
                        mids.push(m);
                    }
                }
            }
        }
        for &m in &mids {
            if all_monitor_set.insert(m) {
                all_monitor_ids.push(m);
            }
        }
        resource_monitor_lists.push(mids);
    }

    // Fetch monitor firstMeasuredAt + monitorType so unmeasured monitors distinguish
    // "Not monitored yet" vs "Not monitored".
    let mut monitor_measured_by_end: HashMap<Uuid, bool> = HashMap::new();
    if !all_monitor_ids.is_empty() {
        let mon_meta: Vec<(Uuid, Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "_id", "monitorType", "firstMeasuredAt"
               FROM "Monitor"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&all_monitor_ids)
        .fetch_all(pool)
        .await?;
        for (mid, mtype, first_measured) in mon_meta {
            let was_checked =
                mtype.as_deref() == Some("Manual") || first_measured.is_some_and(|ts| ts <= end_at);
            monitor_measured_by_end.insert(mid, was_checked);
        }
    }

    // Query uncapped MonitorStatusTimeline spans using Node's exact `getTimelineSourceCtes` logic.
    let mut spans_by_monitor: HashMap<Uuid, Vec<ReportTimelineSpan>> = HashMap::new();
    if !all_monitor_ids.is_empty() {
        let timeline_rows = sqlx::query(
            r#"WITH measured AS (
                 SELECT m."_id" AS monitor_id,
                        CASE
                          WHEN m."monitorType" IS NULL
                            OR m."monitorType" = 'Manual'
                            OR NOT EXISTS (
                              SELECT 1
                              FROM "DataMigrations" dm
                              WHERE dm."name" = 'BackfillMonitorFirstMeasuredAtForUptimeHistory'
                                AND dm."executed" = true
                                AND dm."deletedAt" IS NULL
                            )
                            THEN '-infinity'::timestamptz
                          ELSE COALESCE(m."firstMeasuredAt", 'infinity'::timestamptz)
                        END AS measured_from
                 FROM "Monitor" m
                 WHERE m."_id" = ANY($1::uuid[])
               ),
               src AS (
                 SELECT t."monitorId" AS "monitorId",
                        t."monitorStatusId" AS "monitorStatusId",
                        GREATEST(
                          COALESCE(t."startsAt", t."createdAt"),
                          $2,
                          CASE
                            WHEN COALESCE(t."isMonitoringOff", false)
                              OR COALESCE(t."startsAt", t."createdAt")
                                 >= COALESCE(mf.measured_from, '-infinity'::timestamptz)
                              THEN '-infinity'::timestamptz
                            WHEN EXISTS (
                              SELECT 1
                              FROM "MonitorStatus" ms
                              WHERE ms."_id" = t."monitorStatusId"
                                AND ms."isOperationalState" IS TRUE
                                AND ms."isOfflineState" IS NOT TRUE
                            ) THEN mf.measured_from
                            ELSE '-infinity'::timestamptz
                          END
                        ) AS "clampedStart",
                        LEAST(
                          COALESCE(
                            t."endsAt",
                            LEAD(COALESCE(t."startsAt", t."createdAt")) OVER (
                              PARTITION BY t."monitorId"
                              ORDER BY COALESCE(t."startsAt", t."createdAt") ASC,
                                       t."endsAt" ASC NULLS LAST,
                                       t."_id" ASC
                            ),
                            $3
                          ),
                          $3
                        ) AS "clampedEnd",
                        COALESCE(t."isMonitoringOff", false) AS "isMonitoringOff"
                 FROM "MonitorStatusTimeline" t
                 LEFT JOIN measured mf ON mf.monitor_id = t."monitorId"
                 WHERE t."deletedAt" IS NULL
                   AND t."monitorId" = ANY($1::uuid[])
                   AND COALESCE(t."startsAt", t."createdAt") < $3
                   AND (t."endsAt" IS NULL OR t."endsAt" > $2)
               )
               SELECT "monitorId", "monitorStatusId", "clampedStart", "clampedEnd"
               FROM src
               WHERE "clampedEnd" > "clampedStart"
                 AND "isMonitoringOff" = FALSE
               ORDER BY "monitorId" ASC, "clampedStart" ASC"#,
        )
        .bind(&all_monitor_ids)
        .bind(start_at)
        .bind(end_at)
        .fetch_all(pool)
        .await?;

        for tr in timeline_rows {
            let monitor_id: Uuid = tr.try_get("monitorId")?;
            let status_id: Uuid = tr.try_get("monitorStatusId")?;
            let starts_at: DateTime<Utc> = tr.try_get("clampedStart")?;
            let ends_at: DateTime<Utc> = tr.try_get("clampedEnd")?;
            if ends_at > starts_at {
                spans_by_monitor
                    .entry(monitor_id)
                    .or_default()
                    .push(ReportTimelineSpan {
                        status_id,
                        starts_at,
                        ends_at,
                    });
            }
        }
    }

    // Load all visible, non-private incidents scoped to this status page in `[start_at, end_at]`.
    let mut incidents_by_monitor: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    let mut page_incidents: HashSet<Uuid> = HashSet::new();
    if !all_monitor_ids.is_empty() {
        let inc_rows: Vec<(Uuid, Uuid)> = if page.only_show_scoped_incidents {
            sqlx::query_as(
                r#"SELECT DISTINCT i."_id", im."monitorId"
                   FROM "Incident" i
                   JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
                   JOIN "IncidentStatusPage" isp
                     ON isp."incidentId" = i."_id" AND isp."statusPageId" = $5
                   WHERE i."projectId" = $1
                     AND i."deletedAt" IS NULL
                     AND i."isVisibleOnStatusPage" = TRUE
                     AND COALESCE(i."isPrivate", FALSE) = FALSE
                     AND COALESCE(i."isScopedToStatusPages", FALSE) = TRUE
                     AND i."createdAt" >= $2
                     AND i."createdAt" <= $3
                     AND im."monitorId" = ANY($4::uuid[])"#,
            )
            .bind(page.project_id)
            .bind(start_at)
            .bind(end_at)
            .bind(&all_monitor_ids)
            .bind(page.id)
            .fetch_all(pool)
            .await?
        } else {
            sqlx::query_as(
                r#"SELECT DISTINCT i."_id", im."monitorId"
                   FROM "Incident" i
                   JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
                   WHERE i."projectId" = $1
                     AND i."deletedAt" IS NULL
                     AND i."isVisibleOnStatusPage" = TRUE
                     AND COALESCE(i."isPrivate", FALSE) = FALSE
                     AND (
                         COALESCE(i."isScopedToStatusPages", FALSE) = FALSE
                         OR EXISTS (
                             SELECT 1 FROM "IncidentStatusPage" isp
                             WHERE isp."incidentId" = i."_id" AND isp."statusPageId" = $5
                         )
                     )
                     AND i."createdAt" >= $2
                     AND i."createdAt" <= $3
                     AND im."monitorId" = ANY($4::uuid[])"#,
            )
            .bind(page.project_id)
            .bind(start_at)
            .bind(end_at)
            .bind(&all_monitor_ids)
            .bind(page.id)
            .fetch_all(pool)
            .await?
        };
        for (inc_id, mon_id) in inc_rows {
            page_incidents.insert(inc_id);
            incidents_by_monitor
                .entry(mon_id)
                .or_default()
                .insert(inc_id);
        }
    }

    let merged_totals_for = |mids: &[Uuid]| -> (f64, f64) {
        let mut covered = Vec::new();
        let mut down = Vec::new();
        for mid in mids {
            if let Some(spans) = spans_by_monitor.get(mid) {
                for sp in spans {
                    covered.push((sp.starts_at, sp.ends_at));
                    if downtime_status_ids.contains(&sp.status_id) {
                        down.push((sp.starts_at, sp.ends_at));
                    }
                }
            }
        }
        (
            merge_time_intervals_secs(&covered),
            merge_time_intervals_secs(&down),
        )
    };

    let incident_count_for = |mids: &[Uuid]| -> i64 {
        let mut distinct = HashSet::new();
        for mid in mids {
            if let Some(set) = incidents_by_monitor.get(mid) {
                distinct.extend(set.iter().copied());
            }
        }
        distinct.len() as i64
    };

    let mut resources: Vec<ReportResourceData> = Vec::with_capacity(resource_rows.len());
    let mut measured_uptimes: Vec<f64> = Vec::new();
    let mut resource_downtimes: Vec<f64> = Vec::with_capacity(resource_rows.len());

    for (idx, row) in resource_rows.iter().enumerate() {
        let display_name: String = row
            .try_get::<Option<String>, _>("displayName")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Resource".to_string());
        let status_page_group_id: Option<Uuid> = row.try_get("statusPageGroupId").ok().flatten();
        let precision_str: Option<String> = row.try_get("uptimePercentPrecision").ok().flatten();
        let decimals = precision_decimals(precision_str.as_deref());
        let mids = &resource_monitor_lists[idx];

        let (covered_secs, downtime_secs) = merged_totals_for(mids);
        let uptime_percent = round_uptime_percent(covered_secs, downtime_secs, decimals);
        let inc_count = incident_count_for(mids);

        let (uptime_str, downtime_minutes, not_monitored_key, effective_down) =
            if let Some(pct) = uptime_percent {
                measured_uptimes.push(pct);
                (
                    format_uptime_percent(pct, decimals),
                    Some(downtime_minutes_ceil(downtime_secs)),
                    None,
                    downtime_secs,
                )
            } else {
                let not_monitored = if mids.is_empty() {
                    Some("Not monitored")
                } else {
                    let any_checked = mids
                        .iter()
                        .any(|m| monitor_measured_by_end.get(m).copied().unwrap_or(false));
                    if any_checked {
                        Some("Not monitored")
                    } else {
                        Some("Not monitored yet")
                    }
                };
                (EMPTY_VALUE_MARK.to_string(), None, not_monitored, 0.0)
            };

        resource_downtimes.push(effective_down);
        resources.push(ReportResourceData {
            display_name,
            status_page_group_id,
            monitor_ids: mids.clone(),
            uptime_percent,
            uptime_percent_as_string: uptime_str,
            downtime_secs: effective_down,
            downtime_minutes,
            total_incident_count: inc_count,
            not_monitored_key,
        });
    }

    let has_uptime = !measured_uptimes.is_empty();
    let average_uptime_percent = if has_uptime {
        let avg = measured_uptimes.iter().sum::<f64>() / (measured_uptimes.len() as f64);
        format!("{avg:.2}%")
    } else {
        EMPTY_VALUE_MARK.to_string()
    };

    let (_, merged_page_down) = merged_totals_for(&all_monitor_ids);
    let page_down_secs = resource_downtimes
        .iter()
        .copied()
        .fold(merged_page_down, f64::max);
    let total_downtime_minutes = has_uptime.then(|| downtime_minutes_ceil(page_down_secs));

    // Compute rolled-up metrics for every StatusPageGroup (including descendants).
    let mut children_map: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for g in &groups {
        if let Some(pid) = g.parent_id {
            children_map.entry(pid).or_default().push(g.id);
        }
    }
    let mut group_metrics: HashMap<Uuid, ComputedGroupMetrics> = HashMap::new();
    for g in &groups {
        let mut subtree: HashSet<Uuid> = HashSet::new();
        let mut stack = vec![g.id];
        while let Some(cur) = stack.pop() {
            if subtree.insert(cur) {
                if let Some(kids) = children_map.get(&cur) {
                    stack.extend(kids.iter().copied());
                }
            }
        }
        let mut sub_res_count = 0usize;
        let mut sub_uptimes: Vec<f64> = Vec::new();
        let mut sub_down_max: f64 = 0.0;
        let mut sub_monitors: Vec<Uuid> = Vec::new();
        let mut sub_mon_set: HashSet<Uuid> = HashSet::new();

        for res in &resources {
            if res
                .status_page_group_id
                .is_some_and(|gid| subtree.contains(&gid))
            {
                sub_res_count += 1;
                if let Some(pct) = res.uptime_percent {
                    sub_uptimes.push(pct);
                }
                sub_down_max = sub_down_max.max(res.downtime_secs);
                for &m in &res.monitor_ids {
                    if sub_mon_set.insert(m) {
                        sub_monitors.push(m);
                    }
                }
            }
        }

        let (_, merged_sub_down) = merged_totals_for(&sub_monitors);
        let group_down = merged_sub_down.max(sub_down_max);
        let group_has_uptime = !sub_uptimes.is_empty();
        let group_uptime_str = if group_has_uptime {
            let avg = sub_uptimes.iter().sum::<f64>() / (sub_uptimes.len() as f64);
            format!("{avg:.2}%")
        } else {
            EMPTY_VALUE_MARK.to_string()
        };
        let downtime_minutes = group_has_uptime.then(|| downtime_minutes_ceil(group_down));

        group_metrics.insert(
            g.id,
            ComputedGroupMetrics {
                total_resources: sub_res_count,
                uptime_percent_as_string: group_uptime_str,
                downtime_minutes,
                total_incident_count: incident_count_for(&sub_monitors),
            },
        );
    }

    Ok(ComputedStatusPageReport {
        total_resources: resources.len(),
        total_incidents: page_incidents.len() as i64,
        has_uptime,
        average_uptime_percent,
        total_downtime_minutes,
        has_groups: !groups.is_empty(),
        resources,
        groups,
        group_metrics,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_status_page_report_template_vars(
    page: &LoadedStatusPage,
    period: &StatusPageReportPeriodTexts,
    report_timezone: &str,
    average_uptime_percent: &str,
    total_downtime_in_hours_and_minutes: &str,
    total_incidents: i64,
    has_resources: bool,
    has_uptime: bool,
    report_resources: Vec<Value>,
    report_rows: Vec<Value>,
) -> Map<String, Value> {
    let total_resources = report_resources.len();
    let mut vars = Map::new();
    vars.insert("statusPageName".to_string(), json!(page.name));
    vars.insert("statusPageUrl".to_string(), json!(page.url));
    // Node's report gives the page's address as its details too, for a custom template to link.
    vars.insert("detailsUrl".to_string(), json!(page.url));
    vars.insert("logoUrl".to_string(), json!(page.logo_url));
    vars.insert(
        "isPublicStatusPage".to_string(),
        json!(if page.is_public { "true" } else { "false" }),
    );
    vars.insert(
        "hasResources".to_string(),
        json!(if has_resources { "true" } else { "false" }),
    );
    vars.insert(
        "hasUptime".to_string(),
        json!(if has_uptime { "true" } else { "false" }),
    );
    vars.insert(
        "subscriberEmailNotificationFooterText".to_string(),
        json!(page.footer_text),
    );
    vars.insert("reportPeriod".to_string(), json!(period.period_name));
    vars.insert(
        "report".to_string(),
        json!({
            "reportDates": period.report_dates,
            "reportPeriodName": period.period_name,
            "averageUptimePercent": average_uptime_percent,
            "reportStartDate": period.start_date,
            "reportEndDate": period.end_date,
            "reportTimezone": report_timezone,
            "totalDowntimeInHoursAndMinutes": total_downtime_in_hours_and_minutes,
            "totalIncidents": total_incidents,
            "totalResources": total_resources,
            "resources": report_resources,
            "rows": report_rows,
            "hasGroups": false,
        }),
    );
    vars
}

fn escape_rollup_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Builds the exact template variables consumed by `NotificationRollup.hbs`.
pub fn build_email_rollup_template_vars(
    project_id: Uuid,
    project_name: &str,
    dashboard_base_url: &str,
    total_count: usize,
    items: &[(String, String, Option<String>)],
) -> Map<String, Value> {
    let base = dashboard_base_url.trim_end_matches('/');
    let project_home_link = format!("{base}/dashboard/{project_id}");
    let preferences_link =
        format!("{base}/dashboard/{project_id}/user-settings/notification-settings");
    let escaped_project = escape_rollup_html(project_name);
    let noun = if total_count == 1 {
        "notification"
    } else {
        "notifications"
    };
    let rollup_title = format!("{total_count} {noun} in {project_name}");
    let rollup_intro_html = format!(
        "Here is a summary of recent notifications for <strong>{escaped_project}</strong>."
    );
    let summary_count = format!("{total_count} {noun}");
    let summary_window = format!("Last {EMAIL_ROLLUP_FLUSH_AFTER_MINUTES} minutes");

    // Each item in the category Node filed its event type in
    // (`ROLLUP_CATEGORY_BY_EVENT_TYPE`), each section in Node's order and under
    // its heading (`ROLLUP_CATEGORY_ORDER`, `ROLLUP_CATEGORY_LABEL`).
    let mut category_order: Vec<&'static str> = Vec::new();
    let mut category_totals: std::collections::HashMap<&'static str, usize> =
        std::collections::HashMap::new();
    for (ev, _, _) in items {
        let cat = rollup_category_for_event(ev);
        if !category_totals.contains_key(cat) {
            category_order.push(cat);
        }
        *category_totals.entry(cat).or_insert(0) += 1;
    }
    category_order.sort_by_key(|cat| rollup_category_rank(cat));

    // The counts line: the most first, then by heading (`buildRollupEmail`).
    let mut counted: Vec<(usize, &'static str)> = category_order
        .iter()
        .map(|cat| {
            (
                category_totals.get(cat).copied().unwrap_or(0),
                rollup_category_label(cat),
            )
        })
        .collect();
    counted.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let category_counts = counted
        .iter()
        .map(|(count, label)| format!("{count} {label}"))
        .collect::<Vec<_>>()
        .join(" \u{00b7} ");

    let rendered_slice = &items[..items.len().min(EMAIL_ROLLUP_MAX_ROWS_RENDERED)];
    let mut rows: Vec<Value> = Vec::with_capacity(rendered_slice.len());
    for cat in &category_order {
        let cat_count = category_totals.get(cat).copied().unwrap_or(0);
        let mut first_in_section = true;
        for (ev, subj, link_opt) in rendered_slice {
            if rollup_category_for_event(ev) != *cat {
                continue;
            }
            let link = link_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("");
            let has_link = !link.is_empty();
            rows.push(json!({
                "isSectionStart": if first_in_section { "true" } else { "false" },
                "sectionLabel": rollup_category_label(cat),
                "sectionCount": format!("{cat_count}"),
                "rowBackground": "#ffffff",
                "hasLink": if has_link { "true" } else { "false" },
                "link": link,
                "title": subj,
                "hasDetails": "false",
                "hasSeverity": "false",
                "hasSeverityColor": "false",
                "hasCurrentState": "false",
                "hasCurrentStateColor": "false",
                "metaLabel": ev,
            }));
            first_in_section = false;
        }
    }

    let omitted = total_count.saturating_sub(rows.len());
    let has_more = omitted > 0;
    let more_text_html = if has_more {
        format!(
            "And <strong>{omitted}</strong> more {} in <strong>{escaped_project}</strong>.",
            if omitted == 1 {
                "notification"
            } else {
                "notifications"
            }
        )
    } else {
        String::new()
    };

    let mut vars = Map::new();
    vars.insert("projectName".to_string(), json!(project_name));
    vars.insert("rollupTitle".to_string(), json!(rollup_title));
    vars.insert("rollupIntroHtml".to_string(), json!(rollup_intro_html));
    vars.insert("summaryCount".to_string(), json!(summary_count));
    vars.insert("summaryWindow".to_string(), json!(summary_window));
    vars.insert("categoryCounts".to_string(), json!(category_counts));
    vars.insert("rows".to_string(), Value::Array(rows));
    vars.insert(
        "hasMore".to_string(),
        json!(if has_more { "true" } else { "false" }),
    );
    vars.insert("moreTextHtml".to_string(), json!(more_text_html));
    vars.insert("projectHomeLink".to_string(), json!(project_home_link));
    vars.insert(
        "preferencesHtml".to_string(),
        json!("You received this digest because owner email notifications are enabled for your account in this project."),
    );
    vars.insert("preferencesLink".to_string(), json!(preferences_link));
    vars
}

/// Job #19: `EmailRollup:FlushDueRollups` (owner-email burst rollup using
/// `NotificationRollup.hbs`).
pub async fn flush_due_email_rollups(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(EMAIL_ROLLUP_FLUSH_AFTER_MINUTES);
    let epoch_secs =
        (now.timestamp() / (EMAIL_ROLLUP_EPOCH_MINUTES * 60)) * (EMAIL_ROLLUP_EPOCH_MINUTES * 60);
    let claim_epoch = DateTime::from_timestamp(epoch_secs, 0).unwrap_or(now);
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut processed = 0u64;

    // 1. Flush any due unbatched `UserNotificationEmailRollupItem` buckets.
    let buckets: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
        r#"SELECT DISTINCT "projectId", "userId", "toEmail"
           FROM "UserNotificationEmailRollupItem"
           WHERE "deletedAt" IS NULL
             AND "sentAt" IS NULL
             AND "createdAt" <= $1
           LIMIT $2"#,
    )
    .bind(cutoff)
    .bind(i64::try_from(EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK).unwrap_or(50))
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for (project_id, user_id, to_email) in buckets {
        if deadline.has_passed() {
            break;
        }
        let batch_id = Uuid::new_v4();
        let inserted = sqlx::query(
            r#"INSERT INTO "UserNotificationEmailRollupBatch" (
                   "_id", "createdAt", "updatedAt", "version",
                   "projectId", "userId", "toEmail",
                   "claimEpochStartsAt", "claimedAt", "itemCount",
                   "status", "statusMessage"
               ) VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $2, 0, 'Claimed', 'Claimed for flush.')
               ON CONFLICT DO NOTHING"#,
        )
        .bind(batch_id)
        .bind(now)
        .bind(project_id)
        .bind(user_id)
        .bind(&to_email)
        .bind(claim_epoch)
        .execute(&deps.pool)
        .await;
        let Ok(ins) = inserted else {
            continue;
        };
        if ins.rows_affected() == 0 {
            continue;
        }

        // Claim up to 500 oldest items FIFO.
        let stamped: Vec<(Uuid, String, String, Option<String>)> = sqlx::query_as(
            r#"WITH picked AS (
                   SELECT "_id" FROM "UserNotificationEmailRollupItem"
                   WHERE "deletedAt" IS NULL
                     AND "sentAt" IS NULL
                     AND "projectId" = $1
                     AND "userId" = $2
                     AND "toEmail" = $3
                   ORDER BY "createdAt" ASC, "_id" ASC
                   LIMIT $4
               )
               UPDATE "UserNotificationEmailRollupItem" i
               SET "sentAt" = $5, "rollupBatchId" = $6, "updatedAt" = $5
               FROM picked
               WHERE i."_id" = picked."_id" AND i."sentAt" IS NULL
               RETURNING i."_id", i."eventType", i."subject", i."viewLink""#,
        )
        .bind(project_id)
        .bind(user_id)
        .bind(&to_email)
        .bind(EMAIL_ROLLUP_MAX_ITEMS_PER_BATCH)
        .bind(now)
        .bind(batch_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        if stamped.is_empty() {
            let _ =
                finalize_rollup_batch(&deps.pool, batch_id, "Empty", 0, "No pending items.").await;
            continue;
        }

        // Re-verify membership, verified email, and enabled event types.
        let is_member: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(false);

        let email_verified: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "UserEmail"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND LOWER("email") = LOWER($3)
                     AND "isVerified" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .bind(&to_email)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(false);

        if !is_member || !email_verified {
            let _ = finalize_rollup_batch(
                &deps.pool,
                batch_id,
                "Skipped",
                i32::try_from(stamped.len()).unwrap_or(0),
                "User is no longer a project member or email is unverified.",
            )
            .await;
            processed = processed.saturating_add(1);
            continue;
        }

        let enabled_events: HashSet<String> = sqlx::query_scalar::<_, String>(
            r#"SELECT "eventType" FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "alertByEmail" = TRUE AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();

        let filtered: Vec<&(Uuid, String, String, Option<String>)> = stamped
            .iter()
            .filter(|(_, ev, _, _)| enabled_events.is_empty() || enabled_events.contains(ev))
            .collect();

        if filtered.is_empty() {
            let _ = finalize_rollup_batch(
                &deps.pool,
                batch_id,
                "Skipped",
                0,
                "All rolled-up notification types were disabled by user.",
            )
            .await;
            processed = processed.saturating_add(1);
            continue;
        }

        let project_name: String = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());

        let count = filtered.len();
        let rollup_items: Vec<(String, String, Option<String>)> = filtered
            .iter()
            .map(|(_, ev, subj, link)| (ev.clone(), subj.clone(), link.clone()))
            .collect();
        let subject = format!("[{project_name}] {count} notifications rolled up");
        let vars = build_email_rollup_template_vars(
            project_id,
            &project_name,
            &deps.public_base_url(),
            count,
            &rollup_items,
        );

        let envelope = EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("NotificationRollup.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        let out = dispatcher
            .send_email(&to_email, envelope, &about, None)
            .await;
        let (st, msg) = if out.sent {
            ("Sent", "Rollup digest email sent.")
        } else {
            ("Failed", out.status_message.as_str())
        };
        let _ = finalize_rollup_batch(
            &deps.pool,
            batch_id,
            st,
            i32::try_from(count).unwrap_or(0),
            msg,
        )
        .await;
        processed = processed.saturating_add(1);
    }

    // 2. Also settle any pre-existing `'Pending'` rollup batches (legacy/test rows).
    let pending_batches: Vec<(Uuid, Uuid, Uuid, String, i32)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "userId", "toEmail", COALESCE("itemCount", 0)
           FROM "UserNotificationEmailRollupBatch"
           WHERE "deletedAt" IS NULL
             AND "status" = 'Pending'
             AND "claimEpochStartsAt" <= $1
           ORDER BY "claimEpochStartsAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for (batch_id, project_id, user_id, to_email, item_count) in pending_batches {
        if deadline.has_passed() {
            break;
        }
        let project_name: String = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
        let vars = build_email_rollup_template_vars(
            project_id,
            &project_name,
            &deps.public_base_url(),
            usize::try_from(item_count.max(0)).unwrap_or(0),
            &[],
        );
        let envelope = EmailEnvelope {
            subject: format!("{item_count} notifications rolled up"),
            is_subject_literal: true,
            template_type: Some("NotificationRollup.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        let out = dispatcher
            .send_email(&to_email, envelope, &about, None)
            .await;
        let (st, msg) = if out.sent {
            ("Sent", "Rollup batch flushed.")
        } else {
            ("Failed", out.status_message.as_str())
        };
        let _ = finalize_rollup_batch(&deps.pool, batch_id, st, item_count, msg).await;
        processed = processed.saturating_add(1);
    }

    Ok(processed)
}

async fn finalize_rollup_batch(
    pool: &PgPool,
    batch_id: Uuid,
    status: &str,
    item_count: i32,
    message: &str,
) -> Result<(), sqlx::Error> {
    let clipped: String = message.chars().take(500).collect();
    sqlx::query(
        r#"UPDATE "UserNotificationEmailRollupBatch"
           SET "status" = $2,
               "itemCount" = $3,
               "statusMessage" = $4,
               "sentAt" = CASE WHEN $2 = 'Sent' THEN NOW() ELSE "sentAt" END,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(batch_id)
    .bind(status)
    .bind(item_count)
    .bind(&clipped)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executors::incident_custom_fields::IncidentCustomField;
    use chrono::TimeZone;
    use ou_notifications::email_templates::render_email_template;

    #[test]
    fn custom_email_template_escapes_plain_values_and_keeps_safe_html() {
        let mut vars = Map::new();
        vars.insert(
            "incidentTitle".to_string(),
            json!("<script>alert(1)</script>"),
        );
        vars.insert(
            "incidentDescription".to_string(),
            json!("<p><strong>Outage</strong></p>"),
        );
        vars.insert("customFields".to_string(), json!({ "region": "us-east-1" }));
        let safe = HashSet::from(["incidentDescription"]);

        let html = compile_email_body_template(
            "Title: {{ incidentTitle }} Body: {{incidentDescription}} Region: {{ customFields.region }}",
            &vars,
            &safe,
        );
        assert!(
            html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
            "{html}"
        );
        assert!(html.contains("<p><strong>Outage</strong></p>"), "{html}");
        assert!(html.contains("Region: us-east-1"), "{html}");

        let plain = compile_plain_template("SMS: {{ incidentTitle }}", &vars);
        assert_eq!(plain, "SMS: <script>alert(1)</script>");
    }

    /// A custom template sends what Node's compiler filled, and nothing else: the placeholders
    /// whose names are letters, digits, underscores and dots - which are the ones read when it is
    /// saved, to ask whether its writer may read the incident records it places.
    #[test]
    fn a_custom_template_is_filled_only_where_its_placeholders_are_read() {
        let mut vars = Map::new();
        let fields =
            json!({ "on_call": "Sam &amp; Kim", "On Call": "Sam & Kim", "on-call": "Sam" });
        vars.insert("incidentTitle".to_string(), json!("Outage"));
        vars.insert("postedAt".to_string(), Value::Null);
        vars.insert("customFields".to_string(), fields.clone());
        vars.insert("incident".to_string(), json!({ "customFields": fields }));

        for left in [
            "{{customFields.On Call}}",
            "{{incident.customFields.On Call}}",
            "{{ incident.customFields.on-call }}",
            // No variable of this message, and no text of its own.
            "{{episodeTitle}}",
            "{{customFields}}",
            "{{incident.customFields}}",
        ] {
            assert_eq!(compile_plain_template(left, &vars), left);
            assert_eq!(
                compile_email_body_template(left, &vars, &HashSet::new()),
                left
            );
        }
        // A variable without a value is empty.
        assert_eq!(
            compile_plain_template("{{incidentTitle}}{{postedAt}}.", &vars),
            "Outage."
        );
        // A custom field's value is HTML already, so it is not escaped a second time.
        for name in ["incident.customFields.on_call", "customFields.on_call"] {
            assert_eq!(
                compile_email_body_template(
                    &format!("<b>{{{{{name}}}}}</b>"),
                    &vars,
                    &HashSet::new()
                ),
                "<b>Sam &amp; Kim</b>"
            );
        }
    }

    #[test]
    fn allowed_domain_matching_supports_exact_and_subdomains() {
        let allowed = parse_allowed_domains(Some("@acme.com, example.org"));
        assert!(email_matches_allowed_domains("ops@acme.com", &allowed));
        assert!(email_matches_allowed_domains("ops@eu.acme.com", &allowed));
        assert!(!email_matches_allowed_domains("ops@evilacme.com", &allowed));
        assert!(email_matches_allowed_domains("user@example.org", &allowed));
    }

    #[test]
    fn reminder_and_report_schedule_advancement() -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc
            .with_ymd_and_hms(2026, 6, 10, 12, 0, 0)
            .single()
            .ok_or("invalid now")?;
        let starts = Utc
            .with_ymd_and_hms(2026, 6, 12, 12, 0, 0)
            .single()
            .ok_or("invalid starts")?;
        let reminders = json!([
            { "intervalType": "Day", "intervalCount": { "value": 3 } }, // 2026-06-09 (past)
            { "intervalType": "Day", "intervalCount": { "value": 1 } }, // 2026-06-11 (future)
            { "intervalType": "Hour", "intervalCount": { "value": 1 } } // 2026-06-12 11:00 (future)
        ]);
        let next = compute_next_reminder_time(starts, Some(&reminders), now);
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 6, 11, 12, 0, 0).single());

        let report_due = Utc
            .with_ymd_and_hms(2026, 1, 31, 9, 0, 0)
            .single()
            .ok_or("invalid report_due")?;
        let monthly = json!({ "intervalType": "Month", "intervalCount": { "value": 1 } });
        let next_rep =
            compute_next_report_date(report_due, Some(&monthly), Some("UTC"), report_due);
        assert_eq!(
            Some(next_rep),
            Utc.with_ymd_and_hms(2026, 2, 28, 9, 0, 0).single()
        );
        Ok(())
    }

    #[derive(Debug, Default)]
    struct RecordingMailTransport {
        sent: Arc<TokioMutex<Vec<(String, String)>>>,
    }

    #[async_trait::async_trait]
    impl ou_notifications::email::MailTransport for RecordingMailTransport {
        fn provider_name(&self) -> &'static str {
            "recording-test"
        }

        async fn send_mail(
            &self,
            msg: &ou_notifications::email::EmailMessage,
        ) -> Result<Option<String>, ou_notifications::email::EmailError> {
            self.sent
                .lock()
                .await
                .push((msg.to.clone(), msg.subject.clone()));
            Ok(Some("mock-msg-id".to_string()))
        }
    }

    #[derive(Debug)]
    struct RecordingMailTransports {
        sent: Arc<TokioMutex<Vec<(String, String)>>>,
    }

    #[async_trait::async_trait]
    impl ou_notifications::email_service::MailTransports for RecordingMailTransports {
        async fn transport(
            &self,
            _server: &EmailServer,
            _timeout: Option<Duration>,
        ) -> Result<
            Box<dyn ou_notifications::email::MailTransport>,
            ou_notifications::email_service::EmailSendError,
        > {
            Ok(Box::new(RecordingMailTransport {
                sent: Arc::clone(&self.sent),
            }))
        }

        fn server_sendgrid(
            &self,
            _config: &ou_notifications::email_settings::SendGridConfig,
        ) -> Box<dyn ou_notifications::email::MailTransport> {
            Box::new(RecordingMailTransport {
                sent: Arc::clone(&self.sent),
            })
        }
    }

    type SentEmailLog = Arc<TokioMutex<Vec<(String, String)>>>;

    fn recording_mail_service(
        pool: &PgPool,
    ) -> (
        Arc<ou_db_pg::PgService>,
        Arc<ou_notifications::email_service::MailService>,
        SentEmailLog,
    ) {
        let sent = Arc::new(TokioMutex::new(Vec::new()));
        let pg_service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let mail = Arc::new(ou_notifications::email_service::MailService::new(
            Arc::new(ou_notifications::email_store::PgEmailStore::new(
                Arc::clone(&pg_service),
            )),
            Arc::new(RecordingMailTransports {
                sent: Arc::clone(&sent),
            }),
            ou_notifications::email_settings::ServerEmailEnvironmentReading {
                is_set: true,
                server_type: Some(ou_notifications::email_settings::EmailServerType::Sendgrid),
                settings: Some(ou_notifications::email_settings::ServerEmailSettings {
                    email_server_type: Some("Sendgrid".to_string()),
                    sendgrid_api_key: Some("SG.test-key".to_string()),
                    sendgrid_from_email: Some("alerts@oneuptime.test".to_string()),
                    sendgrid_from_name: Some("OneUptime Test".to_string()),
                    ..ou_notifications::email_settings::ServerEmailSettings::default()
                }),
                problems: Vec::new(),
                ignored: Vec::new(),
            },
            ou_notifications::email_templates::EmailRenderSettings::default(),
            "https://oneuptime.test/admin".to_string(),
        ));
        (pg_service, mail, sent)
    }

    #[tokio::test]
    async fn live_pg_category_delivery_keeps_uncategorized_resource_and_event_preferences(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let (service, mail, sent) = recording_mail_service(&pool);
        let deps = ExecutorDeps::new(
            pool.clone(),
            service,
            Arc::new(ou_cache::LocalCacheBackend::new(128)),
        )
        .with_mail_service(mail);
        let project = Uuid::new_v4();
        let page = Uuid::new_v4();
        let label = Uuid::new_v4();
        let category = Uuid::new_v4();
        let incident = Uuid::new_v4();
        let state = Uuid::new_v4();
        let severity = Uuid::new_v4();
        let matching = Uuid::new_v4();
        let other = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Project', $2, 1)"#)
            .bind(project).bind(project.to_string()).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version", "isPublicStatusPage", "allowSubscribersToChooseIncidentCategories", "allowSubscribersToChooseResources", "allowSubscribersToChooseEventTypes") VALUES ($1, $2, 'Advisories', $3, 1, TRUE, TRUE, TRUE, TRUE)"#)
            .bind(page).bind(project).bind(page.to_string()).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version") VALUES ($1, $2, 'Internal security', $3, '#123456', 1)"#)
            .bind(label).bind(project).bind(label.to_string()).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "StatusPageIncidentCategory" ("_id", "projectId", "statusPageId", "labelId", "publicName", "version") VALUES ($1, $2, $3, $4, 'Security advisories', 1)"#)
            .bind(category).bind(project).bind(page).bind(label).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "version", "isCreatedState") VALUES ($1, $2, 'Investigating', $3, '#123456', 1, 1, TRUE)"#)
            .bind(state).bind(project).bind(state.to_string()).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version") VALUES ($1, $2, 'Major', $3, '#123456', 1, 1)"#)
            .bind(severity).bind(project).bind(severity.to_string()).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "version", "currentIncidentStateId", "incidentSeverityId", "isVisibleOnStatusPage", "isScopedToStatusPages") VALUES ($1, $2, 'Security notice', $3, 1, $4, $5, TRUE, TRUE)"#)
            .bind(incident).bind(project).bind(incident.to_string()).bind(state).bind(severity).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ($1, $2)"#,
        )
        .bind(incident)
        .bind(page)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
            .bind(incident)
            .bind(label)
            .execute(&pool)
            .await?;
        for (id, email) in [
            (matching, "matching@example.com"),
            (other, "other@example.com"),
        ] {
            sqlx::query(r#"INSERT INTO "StatusPageSubscriber" ("_id", "projectId", "statusPageId", "version", "subscriberEmail", "unsubscribeToken", "isSubscriptionConfirmed", "isSubscribedToAllIncidentCategories", "isSubscribedToAllResources", "isSubscribedToAllEventTypes") VALUES ($1, $2, $3, 1, $4, $5, TRUE, FALSE, TRUE, TRUE)"#)
                .bind(id).bind(project).bind(page).bind(email).bind("a".repeat(64)).execute(&pool).await?;
        }
        sqlx::query(r#"INSERT INTO "StatusPageSubscriberStatusPageIncidentCategory" ("statusPageSubscriberId", "statusPageIncidentCategoryId") VALUES ($1, $2)"#)
            .bind(matching).bind(category).execute(&pool).await?;
        let kind = SubscriberNotificationJobKind::IncidentCreated;
        let payload = load_event_payload(&pool, kind, incident, project, Utc::now())
            .await?
            .ok_or("standalone advisory payload")?;
        assert!(payload.monitor_ids.is_empty());
        assert!(resolve_pages_for_reaches(
            &pool,
            project,
            payload
                .incident_reaches
                .as_deref()
                .ok_or("incident reach")?,
            false,
        )
        .await?
        .resources_by_page
        .is_empty());
        let dispatcher = ChannelDispatcher::from_executor_deps(&deps);
        deliver_event_to_subscribers(
            &deps,
            &dispatcher,
            kind,
            &payload,
            &JobDeadline::none(),
            false,
        )
        .await
        .map_err(std::io::Error::other)?;
        assert_eq!(
            sent.lock()
                .await
                .iter()
                .map(|message| message.0.as_str())
                .collect::<Vec<_>>(),
            vec!["matching@example.com"]
        );
        sent.lock().await.clear();
        sqlx::query(r#"DELETE FROM "IncidentLabel" WHERE "incidentId" = $1"#)
            .bind(incident)
            .execute(&pool)
            .await?;
        deliver_event_to_subscribers(
            &deps,
            &dispatcher,
            kind,
            &payload,
            &JobDeadline::none(),
            false,
        )
        .await
        .map_err(std::io::Error::other)?;
        assert_eq!(sent.lock().await.len(), 2);
        sent.lock().await.clear();
        sqlx::query(r#"UPDATE "StatusPageSubscriber" SET "isSubscribedToAllEventTypes" = FALSE, "statusPageEventTypes" = '[]'::jsonb WHERE "_id" = $1"#).bind(other).execute(&pool).await?;
        deliver_event_to_subscribers(
            &deps,
            &dispatcher,
            kind,
            &payload,
            &JobDeadline::none(),
            false,
        )
        .await
        .map_err(std::io::Error::other)?;
        assert_eq!(sent.lock().await.len(), 1);
        sent.lock().await.clear();
        sqlx::query(r#"UPDATE "StatusPageSubscriber" SET "isSubscribedToAllResources" = FALSE WHERE "_id" = $1"#).bind(matching).execute(&pool).await?;
        deliver_event_to_subscribers(
            &deps,
            &dispatcher,
            kind,
            &payload,
            &JobDeadline::none(),
            false,
        )
        .await
        .map_err(std::io::Error::other)?;
        assert!(sent.lock().await.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn live_pg_incident_notifications_coordination_reminders_reports_and_rollups(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let (pg_service, mail_service, sent_emails) = recording_mail_service(&pool);
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(128));
        let deps =
            ExecutorDeps::new(pool.clone(), pg_service, cache).with_mail_service(mail_service);
        let now = Utc::now();

        // Seed Project, User, TeamMember, UserEmail
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Acme Status', $2)"#,
        )
        .bind(project_id)
        .bind(format!("acme-status-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, 'owner@acme.test', 'Acme Owner', $2)"#,
        )
        .bind(user_id)
        .bind(format!("owner-{}", user_id.simple()))
        .execute(&pool)
        .await?;

        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Ops', $3)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("ops-{}", team_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "TeamMember"
               ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "UserEmail"
               ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
               VALUES ($1, 1, $2, $3, 'owner@acme.test', TRUE, '123456')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .execute(&pool)
        .await?;

        // Monitor + statuses + StatusPage + Resource
        let mon_ok = Uuid::new_v4();
        let mon_down = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus"
               ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
               VALUES ($1, 1, $3, 'Operational', 'op', '#00ff00', TRUE, 1),
                      ($2, 1, $3, 'Offline', 'off', '#ff0000', FALSE, 2)"#,
        )
        .bind(mon_ok)
        .bind(mon_down)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let monitor_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor"
               ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, 'API Gateway', $3, 'Website', $4)"#,
        )
        .bind(monitor_id)
        .bind(project_id)
        .bind(format!("api-gw-{}", monitor_id.simple()))
        .bind(mon_ok)
        .execute(&pool)
        .await?;

        let status_page_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPage"
               ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage",
                "enableEmailSubscribers", "enableSmsSubscribers", "enableWebhookSubscribers",
                "allowSubscribersToChooseResources", "allowSubscribersToChooseEventTypes",
                "allowedSubscriberEmailDomains",
                "isReportEnabled", "sendNextReportBy", "reportDataInDays", "reportRecurringInterval")
               VALUES ($1, 1, $2, 'Acme Cloud', $3, TRUE,
                       TRUE, FALSE, FALSE,
                       TRUE, TRUE,
                       'acme.test',
                       TRUE, $4, 7, '{"intervalType":"Day","intervalCount":{"value":7}}'::jsonb)"#,
        )
        .bind(status_page_id)
        .bind(project_id)
        .bind(format!("acme-cloud-{}", status_page_id.simple()))
        .bind(now - ChronoDuration::minutes(5))
        .execute(&pool)
        .await?;

        let sp_res_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageResource"
               ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
               VALUES ($1, 1, $2, $3, $4, 'API Gateway', 1)"#,
        )
        .bind(sp_res_id)
        .bind(project_id)
        .bind(status_page_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

        // Subscribers:
        // 1. confirmed, matching domain & subscribed to all resources + Incident event -> DELIVER
        // 2. confirmed, wrong domain -> FILTERED OUT
        // 3. unconfirmed -> FILTERED OUT
        let sub_good = Uuid::new_v4();
        let sub_bad_domain = Uuid::new_v4();
        let sub_unconfirmed = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber"
               ("_id", "version", "projectId", "statusPageId", "subscriberEmail",
                "isSubscriptionConfirmed", "isUnsubscribed",
                "isSubscribedToAllResources", "isSubscribedToAllEventTypes",
                "statusPageEventTypes")
               VALUES
                 ($1, 1, $4, $5, 'alice@acme.test', TRUE, FALSE, TRUE, FALSE, '["Incident"]'::jsonb),
                 ($2, 1, $4, $5, 'bob@other.test', TRUE, FALSE, TRUE, TRUE, '[]'::jsonb),
                 ($3, 1, $4, $5, 'carol@acme.test', FALSE, FALSE, TRUE, TRUE, '[]'::jsonb)"#,
        )
        .bind(sub_good)
        .bind(sub_bad_domain)
        .bind(sub_unconfirmed)
        .bind(project_id)
        .bind(status_page_id)
        .execute(&pool)
        .await?;

        // Incident + IncidentPublicNote
        let inc_state = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState"
               ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order")
               VALUES ($1, 1, $2, 'Investigating', 'inv', '#ff0000', TRUE, 1)"#,
        )
        .bind(inc_state)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let inc_sev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity"
               ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Critical', 'crit', '#ff0000', 1)"#,
        )
        .bind(inc_sev)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let incident_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident"
               ("_id", "version", "projectId", "title", "description", "slug",
                "currentIncidentStateId", "incidentSeverityId",
                "isVisibleOnStatusPage",
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
                "subscriberNotificationStatusOnIncidentCreated")
               VALUES ($1, 1, $2, 'API Latency Spike', '**Investigating** elevated latency', $3,
                       $4, $5, TRUE, TRUE, 'Pending')"#,
        )
        .bind(incident_id)
        .bind(project_id)
        .bind(format!("inc-{}", incident_id.simple()))
        .bind(inc_state)
        .bind(inc_sev)
        .execute(&pool)
        .await?;

        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(incident_id)
            .bind(monitor_id)
            .execute(&pool)
            .await?;

        // Public note with both NoteCreated and NoteUpdated Pending -> Update-vs-Create coordination skips NoteUpdated!
        let note_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentPublicNote"
               ("_id", "version", "projectId", "incidentId", "note", "isPublished",
                "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                "subscriberNotificationStatusOnNoteCreated",
                "subscriberNotificationStatusOnNoteUpdated")
               VALUES ($1, 1, $2, $3, 'Initial update', TRUE, TRUE, 'Pending', 'Pending')"#,
        )
        .bind(note_id)
        .bind(project_id)
        .bind(incident_id)
        .execute(&pool)
        .await?;

        let note_update_before_create = run_subscriber_notification_job(
            &deps,
            &JobDeadline::none(),
            SubscriberNotificationJobKind::IncidentNoteUpdated,
        )
        .await?;
        assert_eq!(note_update_before_create, 1);
        let note_update_status: String = sqlx::query_scalar(
            r#"SELECT "subscriberNotificationStatusOnNoteUpdated" FROM "IncidentPublicNote" WHERE "_id" = $1"#,
        )
        .bind(note_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(note_update_status, "Skipped");

        // Now run Incident:SendNotificationToSubscribers -> emails ONLY alice@acme.test, checkpoints page, writes IncidentFeed, mints unsubscribeToken
        let inc_processed = run_subscriber_notification_job(
            &deps,
            &JobDeadline::none(),
            SubscriberNotificationJobKind::IncidentCreated,
        )
        .await?;
        assert_eq!(inc_processed, 1);

        let inc_row = sqlx::query(
            r#"SELECT "subscriberNotificationStatusOnIncidentCreated" AS st,
                      "statusPagesNotifiedOnCreation" AS pages
               FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(incident_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(inc_row.try_get::<String, _>("st")?, "Success");
        let notified_pages: Option<Value> = inc_row.try_get("pages")?;
        assert_eq!(
            notified_pages,
            Some(json!([status_page_id.to_string().to_ascii_lowercase()]))
        );

        let stored_token: Option<String> = sqlx::query_scalar(
            r#"SELECT "unsubscribeToken" FROM "StatusPageSubscriber" WHERE "_id" = $1"#,
        )
        .bind(sub_good)
        .fetch_one(&pool)
        .await?;
        // The minted token is kept encrypted at rest, as Node kept it: with Node's own key on a
        // server that set no ENCRYPTION_SECRET, as this one.
        let stored_token = stored_token.unwrap_or_default();
        assert!(
            stored_token.starts_with(ENCRYPTED_VALUE_PREFIX),
            "{stored_token}"
        );
        let token =
            decrypt_with_rotation(&stored_token, ou_config::DEFAULT_ENCRYPTION_SECRET, None)?;
        assert!(is_valid_hex64(&token), "{token}");

        let feed_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncidentFeed"
               WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'SubscriberNotificationSent'"#,
        )
        .bind(incident_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(feed_count, 1);

        {
            let emails = sent_emails.lock().await;
            assert_eq!(emails.len(), 1, "only alice@acme.test should be emailed");
            assert_eq!(emails[0].0, "alice@acme.test");
            assert!(emails[0].1.contains("API Latency Spike"), "{}", emails[0].1);
        }

        // Test Job #11: ScheduledMaintenance reminder advancement + delivery
        let sm_state = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState"
               ("_id", "version", "projectId", "name", "slug", "color", "isScheduledState", "order")
               VALUES ($1, 1, $2, 'Scheduled', 'sched', '#3b82f6', TRUE, 1)"#,
        )
        .bind(sm_state)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let sm_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance"
               ("_id", "version", "projectId", "title", "description", "slug",
                "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                "isVisibleOnStatusPage",
                "nextSubscriberNotificationBeforeTheEventAt",
                "sendSubscriberNotificationsOnBeforeTheEvent")
               VALUES ($1, 1, $2, 'DB Upgrade', 'Routine upgrade', $3,
                       $4, $5, $6, TRUE, $7,
                       '[{"intervalType":"Hour","intervalCount":{"value":1}}]'::jsonb)"#,
        )
        .bind(sm_id)
        .bind(project_id)
        .bind(format!("sm-{}", sm_id.simple()))
        .bind(sm_state)
        .bind(now + ChronoDuration::hours(4))
        .bind(now + ChronoDuration::hours(5))
        .bind(now - ChronoDuration::minutes(1))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStatusPage"
               ("scheduledMaintenanceId", "statusPageId") VALUES ($1, $2)"#,
        )
        .bind(sm_id)
        .bind(status_page_id)
        .execute(&pool)
        .await?;

        // Subscribe alice to all event types so maintenance reminder & reports also reach her
        sqlx::query(
            r#"UPDATE "StatusPageSubscriber"
               SET "isSubscribedToAllEventTypes" = TRUE WHERE "_id" = $1"#,
        )
        .bind(sub_good)
        .execute(&pool)
        .await?;

        let rem_count =
            send_scheduled_maintenance_subscriber_reminders(&deps, &JobDeadline::none()).await?;
        assert_eq!(rem_count, 1);
        let next_rem: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "nextSubscriberNotificationBeforeTheEventAt" FROM "ScheduledMaintenance" WHERE "_id" = $1"#,
        )
        .bind(sm_id)
        .fetch_one(&pool)
        .await?;
        assert!(next_rem.is_some_and(|t| t > now));

        // Test Job #17: StatusPage:SendReportToSubscribers
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline"
               ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(monitor_id)
        .bind(mon_down)
        .bind(now - ChronoDuration::days(2))
        .bind(now - ChronoDuration::days(2) + ChronoDuration::minutes(30))
        .execute(&pool)
        .await?;

        let reports_sent = send_status_page_reports(&deps, &JobDeadline::none()).await?;
        assert_eq!(reports_sent, 1);
        let next_rep: Option<DateTime<Utc>> =
            sqlx::query_scalar(r#"SELECT "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1"#)
                .bind(status_page_id)
                .fetch_one(&pool)
                .await?;
        assert!(next_rep.is_some_and(|t| t > now));

        // Test Job #19: EmailRollup:FlushDueRollups
        for idx in 0..2 {
            sqlx::query(
                r#"INSERT INTO "UserNotificationEmailRollupItem"
                   ("_id", "version", "projectId", "userId", "toEmail",
                    "eventType", "rollupCategory", "subject", "viewLink", "createdAt")
                   VALUES ($1, 1, $2, $3, 'owner@acme.test',
                           'Incident Created', 'Incident', $4, 'https://oneuptime.test/inc', $5)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(user_id)
            .bind(format!("Burst Incident #{idx}"))
            .bind(now - ChronoDuration::minutes(10))
            .execute(&pool)
            .await?;
        }

        let rollups = flush_due_email_rollups(&deps, &JobDeadline::none()).await?;
        assert_eq!(rollups, 1);
        let batch_row = sqlx::query(
            r#"SELECT "status", "itemCount" FROM "UserNotificationEmailRollupBatch"
               WHERE "projectId" = $1 AND "userId" = $2"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(batch_row.try_get::<String, _>("status")?, "Sent");
        assert_eq!(batch_row.try_get::<i32, _>("itemCount")?, 2);

        // Confirm all 4 emails were actually logged in EmailLog via MailService
        let email_log_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "EmailLog" WHERE "projectId" = $1 AND "status" = 'Success'"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            email_log_count, 4,
            "incident + reminder + report + rollup emails should all succeed and log in EmailLog"
        );
        Ok(())
    }

    #[test]
    fn status_page_subscriber_report_template_renders_full_sections(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let page = LoadedStatusPage {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            name: "Acme Status".to_string(),
            is_public: true,
            url: "https://status.acme.test".to_string(),
            logo_url: String::new(),
            footer_text: "Thank you for subscribing.".to_string(),
            default_language: "en".to_string(),
            smtp_config_id: None,
            call_sms_config_id: None,
            send_subscriber_notifications: true,
            allow_choose_resources: true,
            allow_choose_event_types: true,
            allow_choose_categories: false,
            limit_to_private_users: false,
            allowed_email_domains: Vec::new(),
            subscriber_timezones: vec!["UTC".to_string()],
            only_show_scoped_incidents: false,
        };
        let row = json!({
            "isGroup": false,
            "name": "Payments API",
            "depth": 0,
            "indentInPixels": 0,
            "uptimePercentAsString": "99.92%",
            "downtimeInHoursAndMinutes": "0h 15m",
            "totalIncidentCount": 2,
        });
        let vars = build_status_page_report_template_vars(
            &page,
            &StatusPageReportPeriodTexts {
                period_name: "the last 7 days".to_string(),
                report_dates: "7 days (Apr 1, 2026 - Apr 8, 2026)".to_string(),
                start_date: "Apr 1, 2026".to_string(),
                end_date: "Apr 8, 2026".to_string(),
            },
            "UTC",
            "99.92%",
            "0h 15m",
            2,
            true,
            true,
            vec![row.clone()],
            vec![row],
        );
        let html = render_email_template("StatusPageSubscriberReport.hbs", &Value::Object(vars))?;
        assert!(html.contains("Uptime Report: Acme Status"));
        assert!(html.contains("99.92%"));
        assert!(html.contains("0h 15m"));
        assert!(html.contains("Payments API"));
        assert!(html.contains("Per-resource breakdown"));
        assert!(html.contains("Apr 1, 2026"));
        Ok(())
    }

    #[test]
    fn notification_rollup_template_renders_sections_links_and_escaped_html(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let project_id = Uuid::new_v4();
        let items = vec![
            (
                "Send alert created notification when I am the owner of the alert".to_string(),
                "High CPU on node-1".to_string(),
                None,
            ),
            (
                "Send incident created notification when I am the owner of the incident"
                    .to_string(),
                "DB Latency Spike".to_string(),
                Some("https://oneuptime.test/dashboard/inc/1".to_string()),
            ),
        ];
        let vars = build_email_rollup_template_vars(
            project_id,
            "Acme <Prod>",
            "https://oneuptime.test",
            5,
            &items,
        );
        let html = render_email_template("NotificationRollup.hbs", &Value::Object(vars))?;
        assert!(html.contains("5 notifications in Acme &lt;Prod&gt;"));
        assert!(html.contains("<strong>Acme &lt;Prod&gt;</strong>"));
        // Node's headings, the counts by heading when they tie, and the
        // sections in Node's order: incidents before alerts.
        assert!(html.contains("1 Alerts \u{00b7} 1 Incidents"), "{html}");
        let incidents = html.find(">Incidents<").ok_or("no Incidents section")?;
        let alerts = html.find(">Alerts<").ok_or("no Alerts section")?;
        assert!(incidents < alerts);
        assert!(html.contains("DB Latency Spike"));
        assert!(html.contains("https://oneuptime.test/dashboard/inc/1"));
        assert!(html.contains("High CPU on node-1"));
        assert!(html.contains("And <strong>3</strong> more notifications"));
        assert!(html.contains(&format!(
            "https://oneuptime.test/dashboard/{project_id}/user-settings/notification-settings"
        )));
        Ok(())
    }

    #[test]
    fn decrypt_subscriber_secret_handles_encrypted_rotated_and_plaintext_values() {
        let current = "current-secret-key";
        let previous = "previous-secret-key";
        let webhook = "https://hooks.example.com/status-page";
        let slack = "https://hooks.slack.com/services/T000/B000/XXXX";
        let token = "a".repeat(64);

        let enc_webhook = encrypt(webhook, current);
        let enc_slack_prev = encrypt(slack, previous);
        let enc_token = encrypt(&token, current);

        assert_eq!(
            decrypt_subscriber_secret(Some(enc_webhook), current, Some(previous), is_plaintext_url),
            Some(webhook.to_string())
        );
        assert_eq!(
            decrypt_subscriber_secret(
                Some(enc_slack_prev),
                current,
                Some(previous),
                is_plaintext_url
            ),
            Some(slack.to_string())
        );
        assert_eq!(
            decrypt_subscriber_secret(Some(enc_token), current, Some(previous), is_valid_hex64),
            Some(token.clone())
        );
        assert_eq!(
            decrypt_subscriber_secret(
                Some(webhook.to_string()),
                current,
                Some(previous),
                is_plaintext_url
            ),
            Some(webhook.to_string())
        );
        assert_eq!(
            decrypt_subscriber_secret(Some(token.clone()), current, Some(previous), is_valid_hex64),
            Some(token)
        );
        assert_eq!(
            decrypt_subscriber_secret(
                Some(format!("{ENCRYPTED_VALUE_PREFIX}corrupted")),
                current,
                None,
                is_plaintext_url
            ),
            None
        );
    }

    #[test]
    fn all_15_subscriber_hbs_templates_render_with_complete_content_and_colors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let page = LoadedStatusPage {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            name: "Acme Status".to_string(),
            is_public: true,
            url: "https://status.acme.test".to_string(),
            logo_url: String::new(),
            footer_text: "Acme footer.".to_string(),
            default_language: "en".to_string(),
            smtp_config_id: None,
            call_sms_config_id: None,
            send_subscriber_notifications: true,
            allow_choose_resources: false,
            allow_choose_event_types: false,
            allow_choose_categories: false,
            limit_to_private_users: false,
            allowed_email_domains: Vec::new(),
            subscriber_timezones: vec!["America/New_York".to_string(), "UTC".to_string()],
            only_show_scoped_incidents: false,
        };
        let dt = Utc
            .with_ymd_and_hms(2026, 12, 20, 2, 0, 0)
            .single()
            .ok_or("invalid dt")?;
        let en = ServerTranslator::for_reader(Some("en"));
        let resources = vec!["API Gateway".to_string(), "Checkout".to_string()];

        let cf_payload = IncidentCustomFields(vec![IncidentCustomField {
            name: "Customer Impact".to_string(),
            variable_key: Some("region".to_string()),
            field_type: Some("Text".to_string()),
            is_included: true,
            value: Some(json!("EU region only")),
        }]);

        let cases: Vec<(
            SubscriberNotificationJobKind,
            EventNotificationPayload,
            &[&str],
        )> = vec![
            (
                SubscriberNotificationJobKind::IncidentCreated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Database Failover".to_string(),
                    description_markdown: "**Primary** node failed over".to_string(),
                    summary_markdown: "**Primary** node failed over".to_string(),
                    details_path: "/incidents/1".to_string(),
                    incident_number: "42".to_string(),
                    severity_name: Some("Critical".to_string()),
                    severity_color: Some("#ef4444".to_string()),
                    state_name: Some("Investigating".to_string()),
                    state_color: Some("#f59e0b".to_string()),
                    note_markdown: None,
                    postmortem_markdown: None,
                    posted_at: None,
                    starts_at: None,
                    ends_at: None,
                    incident_labels: vec!["prod".to_string(), "tier-1".to_string()],
                    incident_custom_fields: cf_payload.clone(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: Some(Uuid::new_v4()),
                    episode_id: None,
                    scheduled_maintenance_id: None,
                    announcement_id: None,
                },
                &[
                    "Database Failover",
                    "Critical",
                    "#ef4444",
                    "EU region only",
                    "Primary",
                ],
            ),
            (
                SubscriberNotificationJobKind::IncidentPostmortemPublished,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Database Failover".to_string(),
                    description_markdown: "Desc".to_string(),
                    summary_markdown: "Root cause was disk saturation".to_string(),
                    details_path: "/incidents/1".to_string(),
                    incident_number: "42".to_string(),
                    severity_name: Some("Critical".to_string()),
                    severity_color: Some("#ef4444".to_string()),
                    state_name: Some("Resolved".to_string()),
                    state_color: Some("#10b981".to_string()),
                    note_markdown: None,
                    postmortem_markdown: Some("Root cause was **disk saturation**.".to_string()),
                    posted_at: None,
                    starts_at: None,
                    ends_at: None,
                    incident_labels: vec!["prod".to_string()],
                    incident_custom_fields: cf_payload.clone(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: Some(Uuid::new_v4()),
                    episode_id: None,
                    scheduled_maintenance_id: None,
                    announcement_id: None,
                },
                &["Database Failover", "disk saturation", "EU region only"],
            ),
            (
                SubscriberNotificationJobKind::IncidentNoteCreated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Database Failover".to_string(),
                    description_markdown: "Desc".to_string(),
                    summary_markdown: "Mitigation deployed".to_string(),
                    details_path: "/incidents/1".to_string(),
                    incident_number: "42".to_string(),
                    severity_name: Some("Critical".to_string()),
                    severity_color: Some("#ef4444".to_string()),
                    state_name: Some("Identified".to_string()),
                    state_color: Some("#3b82f6".to_string()),
                    note_markdown: Some("Mitigation deployed in **eu-west-1**.".to_string()),
                    postmortem_markdown: None,
                    posted_at: Some(dt),
                    starts_at: None,
                    ends_at: None,
                    incident_labels: vec!["prod".to_string()],
                    incident_custom_fields: cf_payload.clone(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: Some(Uuid::new_v4()),
                    episode_id: None,
                    scheduled_maintenance_id: None,
                    announcement_id: None,
                },
                &[
                    "Database Failover",
                    "Mitigation deployed",
                    "Identified",
                    "EU region only",
                ],
            ),
            (
                SubscriberNotificationJobKind::IncidentNoteUpdated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Database Failover".to_string(),
                    description_markdown: "Desc".to_string(),
                    summary_markdown: "Revised mitigation note".to_string(),
                    details_path: "/incidents/1".to_string(),
                    incident_number: "42".to_string(),
                    severity_name: Some("Critical".to_string()),
                    severity_color: Some("#ef4444".to_string()),
                    state_name: Some("Identified".to_string()),
                    state_color: Some("#3b82f6".to_string()),
                    note_markdown: Some("Revised mitigation note text".to_string()),
                    postmortem_markdown: None,
                    posted_at: Some(dt),
                    starts_at: None,
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: cf_payload.clone(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: Some(Uuid::new_v4()),
                    episode_id: None,
                    scheduled_maintenance_id: None,
                    announcement_id: None,
                },
                &["Revised mitigation note text", "EU region only"],
            ),
            (
                SubscriberNotificationJobKind::IncidentStateChanged,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Database Failover".to_string(),
                    description_markdown: "Desc".to_string(),
                    summary_markdown: "Desc".to_string(),
                    details_path: "/incidents/1".to_string(),
                    incident_number: "42".to_string(),
                    severity_name: Some("Critical".to_string()),
                    severity_color: Some("#ef4444".to_string()),
                    state_name: Some("Resolved".to_string()),
                    state_color: Some("#10b981".to_string()),
                    note_markdown: None,
                    postmortem_markdown: None,
                    posted_at: None,
                    starts_at: None,
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: cf_payload.clone(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: Some(Uuid::new_v4()),
                    episode_id: None,
                    scheduled_maintenance_id: None,
                    announcement_id: None,
                },
                &[
                    "Incident on API Gateway, Checkout is Resolved",
                    "#10b981",
                    "EU region only",
                ],
            ),
            (
                SubscriberNotificationJobKind::EpisodeCreated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Regional Latency".to_string(),
                    description_markdown: "Multiple APIs slow".to_string(),
                    summary_markdown: "Multiple APIs slow".to_string(),
                    details_path: "/incidents/2".to_string(),
                    incident_number: String::new(),
                    severity_name: Some("Major".to_string()),
                    severity_color: Some("#f97316".to_string()),
                    state_name: Some("Investigating".to_string()),
                    state_color: Some("#f59e0b".to_string()),
                    note_markdown: None,
                    postmortem_markdown: None,
                    posted_at: None,
                    starts_at: None,
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: IncidentCustomFields::default(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: None,
                    episode_id: Some(Uuid::new_v4()),
                    scheduled_maintenance_id: None,
                    announcement_id: None,
                },
                &["Regional Latency", "Major", "#f97316", "Multiple APIs slow"],
            ),
            (
                SubscriberNotificationJobKind::EpisodeNoteCreated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Regional Latency".to_string(),
                    description_markdown: "Desc".to_string(),
                    summary_markdown: "Episode note body".to_string(),
                    details_path: "/incidents/2".to_string(),
                    incident_number: String::new(),
                    severity_name: Some("Major".to_string()),
                    severity_color: Some("#f97316".to_string()),
                    state_name: None,
                    state_color: None,
                    note_markdown: Some("Episode note body here".to_string()),
                    postmortem_markdown: None,
                    posted_at: Some(dt),
                    starts_at: None,
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: IncidentCustomFields::default(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: None,
                    episode_id: Some(Uuid::new_v4()),
                    scheduled_maintenance_id: None,
                    announcement_id: None,
                },
                &["Regional Latency", "Episode note body here"],
            ),
            (
                SubscriberNotificationJobKind::EpisodeNoteUpdated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Regional Latency".to_string(),
                    description_markdown: "Desc".to_string(),
                    summary_markdown: "Episode note updated".to_string(),
                    details_path: "/incidents/2".to_string(),
                    incident_number: String::new(),
                    severity_name: Some("Major".to_string()),
                    severity_color: Some("#f97316".to_string()),
                    state_name: None,
                    state_color: None,
                    note_markdown: Some("Episode updated note body".to_string()),
                    postmortem_markdown: None,
                    posted_at: Some(dt),
                    starts_at: None,
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: IncidentCustomFields::default(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: None,
                    episode_id: Some(Uuid::new_v4()),
                    scheduled_maintenance_id: None,
                    announcement_id: None,
                },
                &["Regional Latency", "Episode updated note body"],
            ),
            (
                SubscriberNotificationJobKind::EpisodeStateChanged,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Regional Latency".to_string(),
                    description_markdown: "Desc".to_string(),
                    summary_markdown: "Desc".to_string(),
                    details_path: "/incidents/2".to_string(),
                    incident_number: String::new(),
                    severity_name: Some("Major".to_string()),
                    severity_color: Some("#f97316".to_string()),
                    state_name: Some("Resolved".to_string()),
                    state_color: Some("#10b981".to_string()),
                    note_markdown: None,
                    postmortem_markdown: None,
                    posted_at: None,
                    starts_at: None,
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: IncidentCustomFields::default(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: None,
                    episode_id: Some(Uuid::new_v4()),
                    scheduled_maintenance_id: None,
                    announcement_id: None,
                },
                &["Incident on API Gateway, Checkout is Resolved", "#10b981"],
            ),
            (
                SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Cluster Upgrade".to_string(),
                    description_markdown: "Planned upgrade".to_string(),
                    summary_markdown: "Planned upgrade".to_string(),
                    details_path: "/scheduled-events/3".to_string(),
                    incident_number: String::new(),
                    severity_name: None,
                    severity_color: None,
                    state_name: Some("Scheduled".to_string()),
                    state_color: Some("#3b82f6".to_string()),
                    note_markdown: None,
                    postmortem_markdown: None,
                    posted_at: None,
                    starts_at: Some(dt),
                    ends_at: Some(dt + ChronoDuration::hours(2)),
                    incident_labels: Vec::new(),
                    incident_custom_fields: IncidentCustomFields::default(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: None,
                    episode_id: None,
                    scheduled_maintenance_id: Some(Uuid::new_v4()),
                    announcement_id: None,
                },
                &["Cluster Upgrade", "EST", "UTC", "Planned upgrade"],
            ),
            (
                SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Cluster Upgrade".to_string(),
                    description_markdown: "Planned upgrade".to_string(),
                    summary_markdown: "Maintenance note".to_string(),
                    details_path: "/scheduled-events/3".to_string(),
                    incident_number: String::new(),
                    severity_name: None,
                    severity_color: None,
                    state_name: Some("Ongoing".to_string()),
                    state_color: Some("#f59e0b".to_string()),
                    note_markdown: Some("Upgrade is 50% complete".to_string()),
                    postmortem_markdown: None,
                    posted_at: Some(dt),
                    starts_at: Some(dt),
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: IncidentCustomFields::default(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: None,
                    episode_id: None,
                    scheduled_maintenance_id: Some(Uuid::new_v4()),
                    announcement_id: None,
                },
                &["Cluster Upgrade", "Upgrade is 50% complete", "Ongoing"],
            ),
            (
                SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Cluster Upgrade".to_string(),
                    description_markdown: "Planned upgrade".to_string(),
                    summary_markdown: "Updated maintenance note".to_string(),
                    details_path: "/scheduled-events/3".to_string(),
                    incident_number: String::new(),
                    severity_name: None,
                    severity_color: None,
                    state_name: Some("Ongoing".to_string()),
                    state_color: Some("#f59e0b".to_string()),
                    note_markdown: Some("Upgrade is 90% complete".to_string()),
                    postmortem_markdown: None,
                    posted_at: Some(dt),
                    starts_at: Some(dt),
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: IncidentCustomFields::default(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: None,
                    episode_id: None,
                    scheduled_maintenance_id: Some(Uuid::new_v4()),
                    announcement_id: None,
                },
                &["Cluster Upgrade", "Upgrade is 90% complete"],
            ),
            (
                SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "Cluster Upgrade".to_string(),
                    description_markdown: "Planned upgrade".to_string(),
                    summary_markdown: "Planned upgrade".to_string(),
                    details_path: "/scheduled-events/3".to_string(),
                    incident_number: String::new(),
                    severity_name: None,
                    severity_color: None,
                    state_name: Some("Completed".to_string()),
                    state_color: Some("#10b981".to_string()),
                    note_markdown: None,
                    postmortem_markdown: None,
                    posted_at: None,
                    starts_at: Some(dt),
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: IncidentCustomFields::default(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: None,
                    episode_id: None,
                    scheduled_maintenance_id: Some(Uuid::new_v4()),
                    announcement_id: None,
                },
                &["Cluster Upgrade", "Completed", "#10b981"],
            ),
            (
                SubscriberNotificationJobKind::AnnouncementCreated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "New EU Region".to_string(),
                    description_markdown: "EU region is now live!".to_string(),
                    summary_markdown: "EU region is now live!".to_string(),
                    details_path: "/announcements/4".to_string(),
                    incident_number: String::new(),
                    severity_name: None,
                    severity_color: None,
                    state_name: None,
                    state_color: None,
                    note_markdown: None,
                    postmortem_markdown: None,
                    posted_at: None,
                    starts_at: None,
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: IncidentCustomFields::default(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: None,
                    episode_id: None,
                    scheduled_maintenance_id: None,
                    announcement_id: Some(Uuid::new_v4()),
                },
                &["New EU Region", "EU region is now live!"],
            ),
            (
                SubscriberNotificationJobKind::AnnouncementUpdated,
                EventNotificationPayload {
                    project_id: page.project_id,
                    title: "New EU Region".to_string(),
                    description_markdown: "Updated launch schedule".to_string(),
                    summary_markdown: "Updated launch schedule".to_string(),
                    details_path: "/announcements/4".to_string(),
                    incident_number: String::new(),
                    severity_name: None,
                    severity_color: None,
                    state_name: None,
                    state_color: None,
                    note_markdown: None,
                    postmortem_markdown: None,
                    posted_at: None,
                    starts_at: None,
                    ends_at: None,
                    incident_labels: Vec::new(),
                    incident_custom_fields: IncidentCustomFields::default(),
                    monitor_ids: Vec::new(),
                    incident_reaches: None,
                    explicit_page_ids: None,
                    already_notified_pages: HashSet::new(),
                    incident_id: None,
                    episode_id: None,
                    scheduled_maintenance_id: None,
                    announcement_id: Some(Uuid::new_v4()),
                },
                &["New EU Region", "Updated launch schedule"],
            ),
        ];

        assert_eq!(
            cases.len(),
            15,
            "all 15 Subscriber*.hbs templates must be tested"
        );
        for (kind, payload, expected_snippets) in cases {
            let (email_vars, plain_vars) = build_event_template_vars(
                kind,
                &page,
                &payload,
                &resources,
                "Acme Status",
                "https://status.acme.test/details",
                "https://status.acme.test/unsub",
                &en,
            );
            let html = render_email_template(
                kind.meta().default_hbs_template,
                &Value::Object(email_vars),
            )?;
            for snippet in expected_snippets {
                assert!(
                    html.contains(snippet),
                    "template {} missing expected snippet {snippet:?}:\n{html}",
                    kind.meta().default_hbs_template
                );
            }
            // Plain vars must never contain rendered HTML tags for SMS/Slack/Teams custom templates
            if let Some(note_plain) = plain_vars.get("note").and_then(Value::as_str) {
                assert!(
                    !note_plain.contains("<p>"),
                    "plain note var must not contain HTML for {kind:?}: {note_plain}"
                );
            }
            if let Some(desc_plain) = plain_vars
                .get("incidentDescription")
                .and_then(Value::as_str)
            {
                assert!(
                    !desc_plain.contains("<p>"),
                    "plain description var must not contain HTML for {kind:?}: {desc_plain}"
                );
            }
            // No raw RFC 3339 timestamps in scheduledAt
            if let Some(sched) = plain_vars.get("scheduledAt").and_then(Value::as_str) {
                assert!(
                    !sched.contains("+00:00"),
                    "scheduledAt must be formatted in subscriberTimezones, got {sched}"
                );
            }
        }
        Ok(())
    }

    /// A page in English whose subscribers read its dates in `zones`.
    fn page_dated_in(zones: &Value) -> LoadedStatusPage {
        LoadedStatusPage {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            name: "Acme Status".to_string(),
            is_public: true,
            url: "https://status.acme.test".to_string(),
            logo_url: String::new(),
            footer_text: String::new(),
            default_language: "en".to_string(),
            smtp_config_id: None,
            call_sms_config_id: None,
            send_subscriber_notifications: true,
            allow_choose_resources: false,
            allow_choose_event_types: false,
            allow_choose_categories: false,
            limit_to_private_users: false,
            allowed_email_domains: Vec::new(),
            subscriber_timezones: parse_subscriber_timezones(Some(zones)),
            only_show_scoped_incidents: false,
        }
    }

    /// A page's own report template is one text for all (#14698): its values are in the page's
    /// language, OneUptime's own report and its subject in the reader's.
    #[test]
    fn a_report_in_a_page_s_own_template_is_written_in_the_page_s_language(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let sent_at = Utc
            .with_ymd_and_hms(2026, 8, 1, 10, 0, 0)
            .single()
            .ok_or("no such time")?;
        let period =
            resolve_status_page_report_period(Some("Rolling"), None, Some(7), None, sent_at);
        let report = ComputedStatusPageReport {
            total_resources: 0,
            total_incidents: 0,
            has_uptime: false,
            average_uptime_percent: EMPTY_VALUE_MARK.to_string(),
            total_downtime_minutes: None,
            has_groups: false,
            resources: Vec::new(),
            groups: Vec::new(),
            group_metrics: HashMap::new(),
        };
        let page = page_dated_in(&json!([]));
        let in_german = |is_own_template: bool| {
            let (vars, subject) =
                report_email_words(&page, &period, &report, "de", is_own_template);
            (vars["report"]["reportPeriodName"].clone(), subject)
        };
        let subject = "[Bericht] Acme Status".to_string();
        assert_eq!(in_german(true), (json!("the last 7 days"), subject.clone()));
        assert_eq!(in_german(false), (json!("die letzten 7 Tage"), subject));
        Ok(())
    }

    /// A maintenance's dates (#14871): in OneUptime's own message in its reader's language, and
    /// its start in each of the page's time zones - or in Node's six when it chose none.
    #[test]
    fn a_maintenance_is_dated_in_the_reader_s_language_and_the_page_s_time_zones(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let starts_at = Utc
            .with_ymd_and_hms(2026, 12, 20, 2, 0, 0)
            .single()
            .ok_or("no such time")?;
        let event = EventNotificationPayload {
            project_id: Uuid::new_v4(),
            title: "Database upgrade".to_string(),
            description_markdown: String::new(),
            summary_markdown: String::new(),
            details_path: "/scheduled-events/1".to_string(),
            incident_number: String::new(),
            severity_name: None,
            severity_color: None,
            state_name: None,
            state_color: None,
            note_markdown: None,
            postmortem_markdown: None,
            posted_at: Some(starts_at),
            starts_at: Some(starts_at),
            ends_at: None,
            incident_labels: Vec::new(),
            incident_custom_fields: IncidentCustomFields::default(),
            monitor_ids: Vec::new(),
            incident_reaches: None,
            explicit_page_ids: None,
            already_notified_pages: HashSet::new(),
            incident_id: None,
            episode_id: None,
            scheduled_maintenance_id: Some(Uuid::new_v4()),
            announcement_id: None,
        };
        let kind = SubscriberNotificationJobKind::ScheduledMaintenanceCreated;
        let vars = |page: &LoadedStatusPage, event: &EventNotificationPayload, language: &str| {
            let translator = ServerTranslator::for_reader(Some(language));
            build_event_template_vars(kind, page, event, &[], "", "", "", &translator)
        };

        // A page that chose two zones, one of them twice, and one that is none.
        let two = page_dated_in(&json!([
            "America/New_York",
            "Asia/Tokyo",
            "Nowhere/Else",
            "Asia/Tokyo"
        ]));
        let (html, text) = vars(&two, &event, "de");
        assert_eq!(
            html["scheduledAt"],
            "19. Dez. 2026, 9:00 PM EST<br/>20. Dez. 2026, 11:00 AM JST"
        );
        assert_eq!(
            text["scheduledAt"],
            "19. Dez. 2026, 9:00 PM EST, 20. Dez. 2026, 11:00 AM JST"
        );
        assert_eq!(text["scheduledStartTime"], "20. Dez. 2026, 2:00 AM UTC");
        assert_eq!(text["scheduledEndTime"], "");
        assert_eq!(html["postedAt"], "20. Dez. 2026, 2:00 AM UTC");

        // One that chose none: Node's six.
        let none = page_dated_in(&json!([]));
        let (html, _) = vars(&none, &event, "en");
        assert_eq!(
            html["scheduledAt"],
            "Dec 20, 2026, 2:00 AM UTC<br/>Dec 20, 2026, 2:00 AM GMT<br/>\
             Dec 19, 2026, 9:00 PM EST<br/>Dec 19, 2026, 6:00 PM PST<br/>\
             Dec 20, 2026, 7:30 AM IST<br/>Dec 20, 2026, 1:00 PM AEDT"
        );

        // Slack and Teams say when it starts.
        let copy = build_localized_default_copy(
            kind,
            &two,
            &event,
            &[],
            "",
            "",
            &ServerTranslator::for_reader(Some("de")),
            false,
        );
        let line = "Geplanter Termin:* 20. Dez. 2026, 2:00 AM UTC";
        assert!(copy.slack_text.contains(line), "{}", copy.slack_text);
        let line = "Geplanter Termin:** 20. Dez. 2026, 2:00 AM UTC";
        assert!(
            copy.teams_markdown.contains(line),
            "{}",
            copy.teams_markdown
        );

        // So does an incident's date and time field, on a line of its own.
        let incident = EventNotificationPayload {
            incident_id: Some(Uuid::new_v4()),
            scheduled_maintenance_id: None,
            incident_custom_fields: IncidentCustomFields(vec![IncidentCustomField {
                name: "Next update".to_string(),
                variable_key: Some("nextUpdate".to_string()),
                field_type: Some("DateTime".to_string()),
                is_included: true,
                value: Some(json!("2026-12-20T02:00:00.000Z")),
            }]),
            ..event
        };
        let copy = build_localized_default_copy(
            SubscriberNotificationJobKind::IncidentCreated,
            &two,
            &incident,
            &[],
            "",
            "",
            &ServerTranslator::for_reader(Some("de")),
            false,
        );
        let dates = "Dec 19, 2026, 9:00 PM EST, Dec 20, 2026, 11:00 AM JST";
        let (slack, teams) = (
            format!("\n*Next update:* {dates}\n"),
            format!("\n**Next update:** {dates}\n"),
        );
        assert!(copy.slack_text.contains(&slack), "{}", copy.slack_text);
        assert!(
            copy.teams_markdown.contains(&teams),
            "{}",
            copy.teams_markdown
        );
        Ok(())
    }

    #[test]
    fn webhook_payloads_match_node_documented_contract_golden(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let page = LoadedStatusPage {
            id: Uuid::parse_str("11111111-1111-4111-8111-111111111111")?,
            project_id: Uuid::new_v4(),
            name: "Acme Status".to_string(),
            is_public: true,
            url: "https://status.acme.test".to_string(),
            logo_url: String::new(),
            footer_text: String::new(),
            default_language: "en".to_string(),
            smtp_config_id: None,
            call_sms_config_id: None,
            send_subscriber_notifications: true,
            allow_choose_resources: false,
            allow_choose_event_types: false,
            allow_choose_categories: false,
            limit_to_private_users: false,
            allowed_email_domains: Vec::new(),
            subscriber_timezones: vec!["UTC".to_string()],
            only_show_scoped_incidents: false,
        };
        let cf = IncidentCustomFields(vec![IncidentCustomField {
            name: "Region".to_string(),
            variable_key: Some("region".to_string()),
            field_type: Some("Text".to_string()),
            is_included: true,
            value: Some(json!("us-east-1")),
        }]);

        let inc_id = Uuid::parse_str("22222222-2222-4222-8222-222222222222")?;
        let inc_payload = EventNotificationPayload {
            project_id: page.project_id,
            title: "Checkout Outage".to_string(),
            description_markdown: "Checkout returns 500".to_string(),
            summary_markdown: "Checkout returns 500".to_string(),
            details_path: format!("/incidents/{inc_id}"),
            incident_number: "99".to_string(),
            severity_name: Some("Critical".to_string()),
            severity_color: Some("#ef4444".to_string()),
            state_name: Some("Investigating".to_string()),
            state_color: Some("#f59e0b".to_string()),
            note_markdown: None,
            postmortem_markdown: Some("Postmortem details".to_string()),
            posted_at: None,
            starts_at: None,
            ends_at: None,
            incident_labels: Vec::new(),
            incident_custom_fields: cf,
            monitor_ids: Vec::new(),
            incident_reaches: None,
            explicit_page_ids: None,
            already_notified_pages: HashSet::new(),
            incident_id: Some(inc_id),
            episode_id: None,
            scheduled_maintenance_id: None,
            announcement_id: None,
        };
        let wh = build_subscriber_webhook_payload(
            SubscriberNotificationJobKind::IncidentPostmortemPublished,
            &page,
            &inc_payload,
            "Checkout API",
            "https://status.acme.test/incidents/22222222-2222-4222-8222-222222222222",
            "https://status.acme.test/unsubscribe/sub-tok",
        );
        assert_eq!(wh["eventType"], "IncidentPostmortemPublished");
        assert_eq!(wh["data"]["incidentId"], inc_id.to_string());
        assert_eq!(wh["data"]["incidentNumber"], "99");
        assert_eq!(wh["data"]["incidentTitle"], "Checkout Outage");
        assert_eq!(wh["data"]["incidentDescription"], "Checkout returns 500");
        assert_eq!(wh["data"]["incidentSeverity"], "Critical");
        assert_eq!(wh["data"]["incidentState"], "Investigating");
        assert_eq!(wh["data"]["resourcesAffected"], "Checkout API");
        assert_eq!(wh["data"]["postmortemNote"], "Postmortem details");
        assert_eq!(
            wh["data"]["customFields"]["region"],
            json!({ "name": "Region", "type": "Text", "value": "us-east-1" })
        );
        assert_eq!(
            wh["data"]["detailsUrl"],
            "https://status.acme.test/incidents/22222222-2222-4222-8222-222222222222"
        );
        // Concise aliases preserved alongside Node's keys
        assert_eq!(wh["data"]["title"], "Checkout Outage");

        let ep_id = Uuid::parse_str("33333333-3333-4333-8333-333333333333")?;
        let ep_payload = EventNotificationPayload {
            incident_id: None,
            episode_id: Some(ep_id),
            ..inc_payload.clone()
        };
        let ep_wh = build_subscriber_webhook_payload(
            SubscriberNotificationJobKind::EpisodeCreated,
            &page,
            &ep_payload,
            "Checkout API",
            "https://status.acme.test/incidents/ep",
            "https://status.acme.test/unsub",
        );
        assert_eq!(ep_wh["data"]["episodeId"], ep_id.to_string());
        assert_eq!(ep_wh["data"]["episodeTitle"], "Checkout Outage");
        assert_eq!(ep_wh["data"]["episodeDescription"], "Checkout returns 500");
        assert_eq!(ep_wh["data"]["incidentSeverity"], "Critical");
        assert_eq!(ep_wh["data"]["incidentState"], "Investigating");
        assert_eq!(ep_wh["data"]["resourcesAffected"], "Checkout API");

        let sm_id = Uuid::parse_str("44444444-4444-4444-8444-444444444444")?;
        let dt = Utc
            .with_ymd_and_hms(2026, 12, 20, 2, 0, 0)
            .single()
            .ok_or("invalid dt")?;
        let sm_payload = EventNotificationPayload {
            incident_id: None,
            scheduled_maintenance_id: Some(sm_id),
            starts_at: Some(dt),
            ends_at: Some(dt + ChronoDuration::hours(1)),
            ..inc_payload
        };
        let sm_wh = build_subscriber_webhook_payload(
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
            &page,
            &sm_payload,
            "Checkout API",
            "https://status.acme.test/scheduled-events/sm",
            "https://status.acme.test/unsub",
        );
        assert_eq!(sm_wh["data"]["scheduledMaintenanceId"], sm_id.to_string());
        assert_eq!(
            sm_wh["data"]["scheduledMaintenanceTitle"],
            "Checkout Outage"
        );
        assert_eq!(
            sm_wh["data"]["scheduledMaintenanceDescription"],
            "Checkout returns 500"
        );
        assert_eq!(sm_wh["data"]["scheduledMaintenanceState"], "Investigating");
        assert_eq!(sm_wh["data"]["resourcesAffected"], "Checkout API");
        assert!(sm_wh["data"]["scheduledStartTime"]
            .as_str()
            .is_some_and(|s| s.contains("Dec 20, 2026")));
        Ok(())
    }

    #[test]
    fn report_period_and_dst_safe_schedule_match_node() -> Result<(), Box<dyn std::error::Error>> {
        // 1. DST spring-forward in America/New_York (2026-03-08 02:00 jumps to 03:00):
        // A daily 09:00 EST report on Mar 7 must land at 09:00 EDT on Mar 8 (13:00 UTC, NOT 14:00 UTC).
        let ny: Tz = "America/New_York".parse()?;
        let mar7_9am_est = ny
            .with_ymd_and_hms(2026, 3, 7, 9, 0, 0)
            .single()
            .ok_or("mar7")?
            .with_timezone(&Utc);
        let daily = json!({ "intervalType": "Day", "intervalCount": { "value": 1 } });
        let next = compute_next_report_date(
            mar7_9am_est,
            Some(&daily),
            Some("America/New_York"),
            mar7_9am_est,
        );
        let next_local = next.with_timezone(&ny);
        assert_eq!(next_local.month(), 3);
        assert_eq!(next_local.day(), 8);
        assert_eq!(
            next_local.hour(),
            9,
            "local wall-clock hour must stay 09:00 across DST"
        );
        assert_eq!(next_local.minute(), 0);

        // 2. PreviousCalendarPeriod monthly report sent on Aug 1 2026 02:00 UTC in America/New_York
        // is actually Jul 31 22:00 EDT -> previous full calendar month in NY is June 2026!
        // Sent on Aug 1 2026 10:00 UTC (Aug 1 06:00 EDT) -> previous full calendar month is July 2026!
        let aug1_morning_utc = Utc
            .with_ymd_and_hms(2026, 8, 1, 10, 0, 0)
            .single()
            .ok_or("aug1")?;
        let monthly = json!({ "intervalType": "Month", "intervalCount": { "value": 1 } });
        let period = resolve_status_page_report_period(
            Some("PreviousCalendarPeriod"),
            Some(&monthly),
            Some(30),
            Some("America/New_York"),
            aug1_morning_utc,
        );
        let english = period.texts(&ServerTranslator::for_reader(Some("en")));
        assert_eq!(english.period_name, "July 2026");
        assert_eq!(english.start_date, "Jul 1, 2026");
        assert_eq!(english.end_date, "Jul 31, 2026");
        assert_eq!(english.report_dates, "Jul 1, 2026 - Jul 31, 2026");
        assert_eq!(period.timezone, "America/New_York");

        // 3. Each period's name and dates in its reader's language + Slack mrkdwn conversion
        let rolling = resolve_status_page_report_period(
            Some("Rolling"),
            None,
            Some(7),
            Some("Europe/Paris"),
            aug1_morning_utc,
        );
        let calendar = |unit: &str, count: i64| {
            let interval = json!({ "intervalType": unit, "intervalCount": { "value": count } });
            resolve_status_page_report_period(
                Some("PreviousCalendarPeriod"),
                Some(&interval),
                None,
                Some("Europe/Paris"),
                aug1_morning_utc,
            )
        };
        let (week, year, quarter) = (
            calendar("Week", 1),
            calendar("Year", 1),
            calendar("Month", 3),
        );
        for (period, language, name, dates) in [
            (
                &rolling,
                "en",
                "the last 7 days",
                "7 days (Jul 25, 2026 - Aug 1, 2026)",
            ),
            (
                &rolling,
                "de",
                "die letzten 7 Tage",
                "7 Tage (25. Juli 2026 – 1. Aug. 2026)",
            ),
            (&period, "de", "Juli 2026", "1. Juli 2026 – 31. Juli 2026"),
            (&period, "ja", "2026年7月", "2026年7月1日～2026年7月31日"),
            (
                &week,
                "en",
                "the week of Jul 20, 2026",
                "Jul 20, 2026 - Jul 26, 2026",
            ),
            // A day of a report has the month's short name, as Node's "MMM D, YYYY" asked
            // Intl for: Persian's has no ezafe, where its long name, "ژانویهٔ", has one.
            (&year, "fa", "۲۰۲۵", "۱ ژانویه ۲۰۲۵ تا ۳۱ دسامبر ۲۰۲۵"),
            (
                &quarter,
                "en",
                "May 1, 2026 - Jul 31, 2026",
                "May 1, 2026 - Jul 31, 2026",
            ),
        ] {
            let texts = period.texts(&ServerTranslator::plain(Some(language)));
            assert_eq!(
                (texts.period_name.as_str(), texts.report_dates.as_str()),
                (name, dates),
                "{language}"
            );
        }
        assert_eq!(
            markdown_to_slack_mrkdwn("## Outage\nSee [status](https://status.acme.test) **now**."),
            "*Outage*\nSee <https://status.acme.test|status> *now*."
        );
        Ok(())
    }

    #[tokio::test]
    async fn live_pg_announcements_and_grouped_reports_with_monitor_groups_and_incidents(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let (pg_service, mail_service, sent_emails) = recording_mail_service(&pool);
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(128));
        let deps =
            ExecutorDeps::new(pool.clone(), pg_service, cache).with_mail_service(mail_service);
        let now = Utc::now();

        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Wave4 Report Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("w4-rep-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        // Two status pages: picked page (page_a) and unpicked page (page_b)
        let page_a = Uuid::new_v4();
        let page_b = Uuid::new_v4();
        for (pid, name) in [(page_a, "Primary Status"), (page_b, "Secondary Status")] {
            sqlx::query(
                r#"INSERT INTO "StatusPage"
                   ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage",
                    "enableEmailSubscribers", "sendSubscriberNotifications",
                    "showAnnouncementsOnStatusPage", "showIncidentsOnStatusPage",
                    "isReportEnabled", "sendNextReportBy", "reportDataInDays",
                    "reportPeriodType", "reportTimezone", "reportRecurringInterval")
                   VALUES ($1, 1, $2, $3, $4, TRUE, TRUE, TRUE, TRUE, TRUE,
                           TRUE, $5, 7, 'Rolling', 'UTC', '{"intervalType":"Week","intervalCount":{"value":1}}'::jsonb)"#,
            )
            .bind(pid)
            .bind(project_id)
            .bind(name)
            .bind(format!("sp-{}", pid.simple()))
            .bind(now - ChronoDuration::minutes(2))
            .execute(&pool)
            .await?;
        }

        // Subscribers on both pages
        let sub_a = Uuid::new_v4();
        let sub_b = Uuid::new_v4();
        for (sid, pid, email) in [
            (sub_a, page_a, "sub-a@wave4.test"),
            (sub_b, page_b, "sub-b@wave4.test"),
        ] {
            sqlx::query(
                r#"INSERT INTO "StatusPageSubscriber"
                   ("_id", "version", "projectId", "statusPageId", "subscriberEmail",
                    "isSubscriptionConfirmed", "isUnsubscribed",
                    "isSubscribedToAllResources", "isSubscribedToAllEventTypes")
                   VALUES ($1, 1, $2, $3, $4, TRUE, FALSE, TRUE, TRUE)"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(pid)
            .bind(email)
            .execute(&pool)
            .await?;
        }

        // 1. Announcement attached ONLY to page_a (via AnnouncementStatusPage."announcementId")
        let ann_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageAnnouncement"
               ("_id", "version", "projectId", "title", "description", "showAnnouncementAt",
                "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus")
               VALUES ($1, 1, $2, 'Q4 Upgrade Window', 'Details of Q4 upgrade', $3, TRUE, 'Pending')"#,
        )
        .bind(ann_id)
        .bind(project_id)
        .bind(now - ChronoDuration::minutes(5))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId")
               VALUES ($1, $2)"#,
        )
        .bind(ann_id)
        .bind(page_a)
        .execute(&pool)
        .await?;

        let ann_processed = run_subscriber_notification_job(
            &deps,
            &JobDeadline::none(),
            SubscriberNotificationJobKind::AnnouncementCreated,
        )
        .await?;
        assert_eq!(ann_processed, 1);
        let ann_status: String = sqlx::query_scalar(
            r#"SELECT "subscriberNotificationStatus" FROM "StatusPageAnnouncement" WHERE "_id" = $1"#,
        )
        .bind(ann_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            ann_status, "Success",
            "announcement must reach subscribers on picked status page (never Skipped)"
        );
        {
            let emails = sent_emails.lock().await;
            assert_eq!(emails.len(), 1, "only page_a subscriber should be emailed");
            assert_eq!(emails[0].0, "sub-a@wave4.test");
            assert!(emails[0].1.contains("Q4 Upgrade Window"), "{}", emails[0].1);
        }

        // 2. Grouped report with a MonitorGroup (2 monitors with overlapping downtime) + StatusPageGroup + Incident
        let mon_ok = Uuid::new_v4();
        let mon_down = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus"
               ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
               VALUES ($1, 1, $3, 'Operational', 'op', '#00ff00', TRUE, 1),
                      ($2, 1, $3, 'Offline', 'off', '#ff0000', FALSE, 2)"#,
        )
        .bind(mon_ok)
        .bind(mon_down)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageDownMonitorStatus" ("statusPageId", "monitorStatusId")
               VALUES ($1, $2)"#,
        )
        .bind(page_a)
        .bind(mon_down)
        .execute(&pool)
        .await?;

        let m1 = Uuid::new_v4();
        let m2 = Uuid::new_v4();
        for (mid, name) in [(m1, "Edge EU"), (m2, "Edge US")] {
            sqlx::query(
                r#"INSERT INTO "Monitor"
                   ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
                   VALUES ($1, 1, $2, $3, $4, 'Website', $5)"#,
            )
            .bind(mid)
            .bind(project_id)
            .bind(name)
            .bind(format!("m-{}", mid.simple()))
            .bind(mon_ok)
            .execute(&pool)
            .await?;
        }
        let mg_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Edge Fleet', $3)"#,
        )
        .bind(mg_id)
        .bind(project_id)
        .bind(format!("mg-{}", mg_id.simple()))
        .execute(&pool)
        .await?;
        for mid in [m1, m2] {
            sqlx::query(
                r#"INSERT INTO "MonitorGroupResource" ("_id", "version", "projectId", "monitorGroupId", "monitorId")
                   VALUES ($1, 1, $2, $3, $4)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(mg_id)
            .bind(mid)
            .execute(&pool)
            .await?;
        }

        // Overlapping downtime: m1 down [now-2h, now-1h], m2 down [now-90m, now-30m] -> union = 90m!
        let day_start = now - ChronoDuration::hours(24);
        for (mid, d_start, d_end) in [
            (
                m1,
                now - ChronoDuration::minutes(120),
                now - ChronoDuration::minutes(60),
            ),
            (
                m2,
                now - ChronoDuration::minutes(90),
                now - ChronoDuration::minutes(30),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "MonitorStatusTimeline"
                   ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6),
                          ($7, 1, $2, $3, $8, $6, $9),
                          ($10, 1, $2, $3, $4, $9, $11)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(mid)
            .bind(mon_ok)
            .bind(day_start)
            .bind(d_start)
            .bind(Uuid::new_v4())
            .bind(mon_down)
            .bind(d_end)
            .bind(Uuid::new_v4())
            .bind(now)
            .execute(&pool)
            .await?;
        }

        let sp_group = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageGroup"
               ("_id", "version", "projectId", "statusPageId", "name", "slug", "order")
               VALUES ($1, 1, $2, $3, 'Core Infrastructure', 'core-infra', 1)"#,
        )
        .bind(sp_group)
        .bind(project_id)
        .bind(page_a)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "StatusPageResource"
               ("_id", "version", "projectId", "statusPageId", "monitorGroupId",
                "statusPageGroupId", "displayName", "order")
               VALUES ($1, 1, $2, $3, $4, $5, 'Edge Fleet Resource', 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(page_a)
        .bind(mg_id)
        .bind(sp_group)
        .execute(&pool)
        .await?;

        // Visible incident affecting m1 during the period
        let inc_state = Uuid::new_v4();
        let inc_sev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order")
               VALUES ($1, 1, $2, 'Investigating', 'inv', '#ff0000', TRUE, 1)"#,
        )
        .bind(inc_state)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Major', 'maj', '#ff0000', 1)"#,
        )
        .bind(inc_sev)
        .bind(project_id)
        .execute(&pool)
        .await?;
        let inc_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident"
               ("_id", "version", "projectId", "title", "description", "slug",
                "currentIncidentStateId", "incidentSeverityId", "isVisibleOnStatusPage", "createdAt")
               VALUES ($1, 1, $2, 'Edge Blip', 'Brief blip', $3, $4, $5, TRUE, $6)"#,
        )
        .bind(inc_id)
        .bind(project_id)
        .bind(format!("inc-{}", inc_id.simple()))
        .bind(inc_state)
        .bind(inc_sev)
        .bind(now - ChronoDuration::hours(1))
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(inc_id)
            .bind(m1)
            .execute(&pool)
            .await?;

        let loaded = load_eligible_status_pages(
            &pool,
            "https://oneuptime.test",
            project_id,
            &[page_a],
            "isReportEnabled",
        )
        .await?;
        let period =
            resolve_status_page_report_period(Some("Rolling"), None, Some(7), Some("UTC"), now);
        let computed = build_status_page_report_data(&pool, &loaded[0], &period).await?;
        assert!(computed.has_groups, "report must detect StatusPageGroup");
        assert!(
            computed.has_uptime,
            "monitor group must be measured, not Not monitored"
        );
        assert_eq!(computed.total_incidents, 1);
        assert_eq!(computed.resources.len(), 1);
        assert_eq!(
            computed.resources[0].total_incident_count, 1,
            "per-resource incident count must count incidents on monitor group members"
        );
        // Merged downtime of [now-120m, now-60m] U [now-90m, now-30m] = 90 minutes = 1 hour, 30 minutes
        assert_eq!(computed.resources[0].downtime_minutes, Some(90));

        let tr = ServerTranslator::for_reader(Some("en"));
        let vars = computed.to_template_vars(&loaded[0], &period, &tr);
        assert_eq!(vars["report"]["hasGroups"], true);
        assert!(vars["report"]["reportDates"]
            .as_str()
            .is_some_and(|s| !s.is_empty()));
        let rows = vars["report"]["rows"]
            .as_array()
            .ok_or("missing report.rows")?;
        assert_eq!(rows.len(), 2, "1 group row + 1 nested resource row");
        assert_eq!(rows[0]["isGroup"], true);
        assert_eq!(rows[0]["name"], "Core Infrastructure");
        assert_eq!(rows[0]["totalIncidentCount"], 1);
        assert_eq!(rows[1]["isGroup"], false);
        assert_eq!(rows[1]["depth"], 1);
        assert_eq!(rows[1]["indentInPixels"], 16);

        // Its figures are in its reader's language (#14902), the page's, a group's and a
        // resource's.
        let german = ServerTranslator::for_reader(Some("de"));
        let written = computed.to_template_vars(&loaded[0], &period, &german);
        let report = &written["report"];
        assert_eq!(
            report["totalDowntimeInHoursAndMinutes"],
            "1\u{00a0}Stunde, 30\u{00a0}Minuten"
        );
        let english = vars["report"]["averageUptimePercent"].as_str();
        let percent = english.map(|text| text.replace('.', ",").replace('%', "\u{00a0}%"));
        assert_eq!(report["averageUptimePercent"].as_str(), percent.as_deref());
        for row in [&report["rows"][0], &report["rows"][1]] {
            assert_eq!(
                row["downtimeInHoursAndMinutes"],
                "1\u{00a0}Stunde, 30\u{00a0}Minuten"
            );
            assert!(
                row["uptimePercentAsString"]
                    .as_str()
                    .is_some_and(|text| text.contains(',') && text.ends_with("\u{00a0}%")),
                "{row}"
            );
        }

        let rendered =
            render_email_template("StatusPageSubscriberReport.hbs", &Value::Object(vars))?;
        assert!(rendered.contains("Breakdown by group"), "{rendered}");
        assert!(rendered.contains("Core Infrastructure"), "{rendered}");
        assert!(rendered.contains("Edge Fleet Resource"), "{rendered}");
        Ok(())
    }

    /// The addresses emailed since the log was last cleared, sorted, and the log cleared.
    async fn take_recipients(sent: &SentEmailLog) -> Vec<String> {
        let mut log = sent.lock().await;
        let mut to: Vec<String> = log.iter().map(|(to, _)| to.clone()).collect();
        log.clear();
        to.sort();
        to
    }

    /// A maintenance event, its notes and its state changes reach only the status pages picked on
    /// it, as Node's `getStatusPagesToSendNotification(event.statusPages)` did: with none picked,
    /// no page is told, though its monitors stand on pages.
    #[tokio::test]
    async fn live_pg_a_maintenance_event_reaches_only_the_pages_picked_on_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let now = Utc::now();
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Maintenance Scope Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("sm-scope-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        let operational = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus"
               ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
               VALUES ($1, 1, $2, 'Operational', 'op', '#00ff00', TRUE, 1)"#,
        )
        .bind(operational)
        .bind(project_id)
        .execute(&pool)
        .await?;
        let monitor = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor"
               ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, 'Checkout', $3, 'Website', $4)"#,
        )
        .bind(monitor)
        .bind(project_id)
        .bind(format!("m-{}", monitor.simple()))
        .bind(operational)
        .execute(&pool)
        .await?;
        let page = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPage"
               ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage",
                "enableEmailSubscribers", "sendSubscriberNotifications")
               VALUES ($1, 1, $2, 'Customers', $3, TRUE, TRUE, TRUE)"#,
        )
        .bind(page)
        .bind(project_id)
        .bind(format!("sp-{}", page.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageResource"
               ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
               VALUES ($1, 1, $2, $3, $4, 'Checkout', 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(page)
        .bind(monitor)
        .execute(&pool)
        .await?;
        let state = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState"
               ("_id", "version", "projectId", "name", "slug", "color", "isScheduledState", "order")
               VALUES ($1, 1, $2, 'Scheduled', 'sched', '#3b82f6', TRUE, 1)"#,
        )
        .bind(state)
        .bind(project_id)
        .execute(&pool)
        .await?;
        let event = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance"
               ("_id", "version", "projectId", "title", "description", "slug",
                "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "isVisibleOnStatusPage")
               VALUES ($1, 1, $2, 'Database upgrade', 'Kept off the status pages', $3,
                       $4, $5, $6, TRUE)"#,
        )
        .bind(event)
        .bind(project_id)
        .bind(format!("sm-{}", event.simple()))
        .bind(state)
        .bind(now + ChronoDuration::hours(4))
        .bind(now + ChronoDuration::hours(5))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
               VALUES ($1, $2)"#,
        )
        .bind(event)
        .bind(monitor)
        .execute(&pool)
        .await?;

        let kept_off = load_event_payload(
            &pool,
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
            event,
            project_id,
            now,
        )
        .await?;
        assert!(
            kept_off.is_none(),
            "no page picked: nobody is told, though the monitor stands on a page"
        );

        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId")
               VALUES ($1, $2)"#,
        )
        .bind(event)
        .bind(page)
        .execute(&pool)
        .await?;
        let picked = load_event_payload(
            &pool,
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
            event,
            project_id,
            now,
        )
        .await?
        .ok_or("the picked page is told")?;
        assert_eq!(picked.explicit_page_ids, Some(vec![page]));
        Ok(())
    }

    /// An episode reaches the status pages each of its incidents reaches through
    /// its own scope (Node's `IncidentStatusPageScope.resolvePagesForIncidents`):
    /// a scoped incident only the pages it is limited to that list its monitors,
    /// an unscoped one every page of its monitors but those showing only scoped
    /// incidents, a private one none. One scoped incident sends each address one
    /// email across the pages. The same holds for the episode's notes, their
    /// updates and its state changes.
    #[tokio::test]
    async fn live_pg_episode_notifications_reach_the_pages_each_member_incidents_scope_allows(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let (pg_service, mail_service, sent_emails) = recording_mail_service(&pool);
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(128));
        let deps =
            ExecutorDeps::new(pool.clone(), pg_service, cache).with_mail_service(mail_service);

        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Episode Scope Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("ep-scope-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        let operational = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus"
               ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
               VALUES ($1, 1, $2, 'Operational', 'op', '#00ff00', TRUE, 1)"#,
        )
        .bind(operational)
        .bind(project_id)
        .execute(&pool)
        .await?;
        let mut monitors = Vec::new();
        for name in ["Checkout", "Search", "Billing"] {
            let monitor = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Monitor"
                   ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
                   VALUES ($1, 1, $2, $3, $4, 'Website', $5)"#,
            )
            .bind(monitor)
            .bind(project_id)
            .bind(name)
            .bind(format!("m-{}", monitor.simple()))
            .bind(operational)
            .execute(&pool)
            .await?;
            monitors.push(monitor);
        }
        let (checkout, search, billing) = (monitors[0], monitors[1], monitors[2]);

        // Five pages, each listing one monitor: (name, monitor, only shows scoped incidents).
        let mut pages = HashMap::new();
        for (name, monitor, only_scoped) in [
            ("Alpha", checkout, false),
            ("Bravo", checkout, false),
            ("Charlie", search, true),
            ("Delta", search, false),
            ("Echo", billing, false),
        ] {
            let page = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "StatusPage"
                   ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage",
                    "enableEmailSubscribers", "sendSubscriberNotifications",
                    "showIncidentsOnStatusPage", "showEpisodesOnStatusPage",
                    "onlyShowScopedIncidents")
                   VALUES ($1, 1, $2, $3, $4, TRUE, TRUE, TRUE, TRUE, TRUE, $5)"#,
            )
            .bind(page)
            .bind(project_id)
            .bind(name)
            .bind(format!("sp-{}", page.simple()))
            .bind(only_scoped)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "StatusPageResource"
                   ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
                   VALUES ($1, 1, $2, $3, $4, $5, 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(page)
            .bind(monitor)
            .bind(format!("{name} service"))
            .execute(&pool)
            .await?;
            pages.insert(name, page);
        }
        // One address on Alpha and on Delta; one of its own on every page.
        for (page, email) in [
            ("Alpha", "shared@episode.test"),
            ("Alpha", "alpha@episode.test"),
            ("Bravo", "bravo@episode.test"),
            ("Charlie", "charlie@episode.test"),
            ("Delta", "shared@episode.test"),
            ("Delta", "delta@episode.test"),
            ("Echo", "echo@episode.test"),
        ] {
            sqlx::query(
                r#"INSERT INTO "StatusPageSubscriber"
                   ("_id", "version", "projectId", "statusPageId", "subscriberEmail",
                    "isSubscriptionConfirmed", "isUnsubscribed",
                    "isSubscribedToAllResources", "isSubscribedToAllEventTypes")
                   VALUES ($1, 1, $2, $3, $4, TRUE, FALSE, TRUE, TRUE)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(pages[page])
            .bind(email)
            .execute(&pool)
            .await?;
        }

        let state = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState"
               ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order")
               VALUES ($1, 1, $2, 'Investigating', 'inv', '#ff0000', TRUE, 1)"#,
        )
        .bind(state)
        .bind(project_id)
        .execute(&pool)
        .await?;
        let severity = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity"
               ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Major', 'major', '#ff0000', 1)"#,
        )
        .bind(severity)
        .bind(project_id)
        .execute(&pool)
        .await?;

        // Checkout's incident is limited to Alpha and Echo (Echo lists none of its
        // monitors); Search's is not limited; Billing's is private.
        let episode = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentEpisode"
               ("_id", "version", "projectId", "title", "description", "currentIncidentStateId",
                "incidentSeverityId", "isVisibleOnStatusPage",
                "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated",
                "subscriberNotificationStatusOnEpisodeCreated")
               VALUES ($1, 1, $2, 'Storefront degraded', 'Several services are slow.', $3, $4,
                       TRUE, TRUE, 'Pending')"#,
        )
        .bind(episode)
        .bind(project_id)
        .bind(state)
        .bind(severity)
        .execute(&pool)
        .await?;
        for (monitor, scoped_to, is_private) in [
            (checkout, Some(vec![pages["Alpha"], pages["Echo"]]), false),
            (search, None, false),
            (billing, None, true),
        ] {
            let incident = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Incident"
                   ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
                    "incidentSeverityId", "isVisibleOnStatusPage", "isPrivate",
                    "isScopedToStatusPages", "subscriberNotificationStatusOnIncidentCreated")
                   VALUES ($1, 1, $2, 'Member incident', $3, $4, $5, TRUE, $6, $7, 'Success')"#,
            )
            .bind(incident)
            .bind(project_id)
            .bind(format!("inc-{}", incident.simple()))
            .bind(state)
            .bind(severity)
            .bind(is_private)
            .bind(scoped_to.is_some())
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#,
            )
            .bind(incident)
            .bind(monitor)
            .execute(&pool)
            .await?;
            for page in scoped_to.unwrap_or_default() {
                sqlx::query(
                    r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ($1, $2)"#,
                )
                .bind(incident)
                .bind(page)
                .execute(&pool)
                .await?;
            }
            sqlx::query(
                r#"INSERT INTO "IncidentEpisodeMember"
                   ("_id", "version", "projectId", "incidentEpisodeId", "incidentId")
                   VALUES ($1, 1, $2, $3, $4)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(episode)
            .bind(incident)
            .execute(&pool)
            .await?;
        }

        // Alpha (Checkout's scope) and Delta (Search's): never Bravo, which the
        // scope leaves out, Charlie, which shows only scoped incidents, or Echo,
        // which lists no monitor of a public incident; shared@ once, from Alpha.
        let expected = vec![
            "alpha@episode.test".to_string(),
            "delta@episode.test".to_string(),
            "shared@episode.test".to_string(),
        ];

        run_subscriber_notification_job(
            &deps,
            &JobDeadline::none(),
            SubscriberNotificationJobKind::EpisodeCreated,
        )
        .await?;
        assert_eq!(
            take_recipients(&sent_emails).await,
            expected,
            "episode created"
        );
        let status: String = sqlx::query_scalar(
            r#"SELECT "subscriberNotificationStatusOnEpisodeCreated" FROM "IncidentEpisode" WHERE "_id" = $1"#,
        )
        .bind(episode)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status, "Success");

        let note = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentEpisodePublicNote"
               ("_id", "version", "projectId", "incidentEpisodeId", "note", "postedAt", "isPublished",
                "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                "subscriberNotificationStatusOnNoteCreated")
               VALUES ($1, 1, $2, $3, 'Checkout is back; search is still slow.', NOW(), TRUE, TRUE, 'Pending')"#,
        )
        .bind(note)
        .bind(project_id)
        .bind(episode)
        .execute(&pool)
        .await?;
        run_subscriber_notification_job(
            &deps,
            &JobDeadline::none(),
            SubscriberNotificationJobKind::EpisodeNoteCreated,
        )
        .await?;
        assert_eq!(take_recipients(&sent_emails).await, expected, "note posted");

        sqlx::query(
            r#"UPDATE "IncidentEpisodePublicNote"
               SET "subscriberNotificationStatusOnNoteUpdated" = 'Pending'
               WHERE "_id" = $1"#,
        )
        .bind(note)
        .execute(&pool)
        .await?;
        run_subscriber_notification_job(
            &deps,
            &JobDeadline::none(),
            SubscriberNotificationJobKind::EpisodeNoteUpdated,
        )
        .await?;
        assert_eq!(
            take_recipients(&sent_emails).await,
            expected,
            "note updated"
        );

        sqlx::query(
            r#"INSERT INTO "IncidentEpisodeStateTimeline"
               ("_id", "version", "projectId", "incidentEpisodeId", "incidentStateId",
                "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus")
               VALUES ($1, 1, $2, $3, $4, TRUE, 'Pending')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(episode)
        .bind(state)
        .execute(&pool)
        .await?;
        run_subscriber_notification_job(
            &deps,
            &JobDeadline::none(),
            SubscriberNotificationJobKind::EpisodeStateChanged,
        )
        .await?;
        assert_eq!(
            take_recipients(&sent_emails).await,
            expected,
            "state changed"
        );
        Ok(())
    }

    /// A count is typed, and may be any number: the job works out some time, and goes on.
    #[test]
    fn intervals_of_any_count_make_a_time() -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc
            .with_ymd_and_hms(2026, 12, 17, 10, 0, 0)
            .single()
            .ok_or("a time")?;
        for unit in ["Minute", "Hour", "Day", "Week", "Month", "Year"] {
            for count in [1_000_000_000, i64::from(i32::MAX), i64::MAX] {
                let interval = json!({ "intervalType": unit, "intervalCount": { "value": count } });
                // So long before the event, nobody is reminded.
                assert_eq!(
                    compute_next_reminder_time(now, Some(&json!([interval])), now),
                    None,
                    "{unit} {count}"
                );
                let next = compute_next_report_date(now, Some(&interval), Some("UTC"), now);
                assert!(next > now, "{unit} {count}: {next}");
                for period in [None, Some("Previous Calendar Period")] {
                    let shown = resolve_status_page_report_period(
                        period,
                        Some(&interval),
                        Some(i32::MAX),
                        Some("UTC"),
                        now,
                    );
                    assert!(shown.start_date <= shown.end_date, "{unit} {count}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn a_color_with_other_letters_in_it_is_shown_with_white_text() {
        for color in ["aéaaa", "#é12a1", "é1", "#ффф", "цвет"] {
            assert_eq!(contrast_text_color(color), "#ffffff", "{color}");
        }
        assert_eq!(contrast_text_color("#ffffff"), "#000000");
        assert_eq!(contrast_text_color("#fff"), "#000000");
        assert_eq!(contrast_text_color("#1e293b"), "#ffffff");
    }

    #[test]
    fn max_concurrent_sends_per_project_reads_env_and_defaults_to_two() {
        let empty = EnvSource::new();
        assert_eq!(max_concurrent_sends_per_project_from_env(&empty), 2);

        let mut custom = EnvSource::new();
        custom.set(
            SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT_ENV,
            "5",
        );
        assert_eq!(max_concurrent_sends_per_project_from_env(&custom), 5);

        let mut zero = EnvSource::new();
        zero.set(
            SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT_ENV,
            "0",
        );
        assert_eq!(max_concurrent_sends_per_project_from_env(&zero), 2);

        let mut bad = EnvSource::new();
        bad.set(
            SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT_ENV,
            "many",
        );
        assert_eq!(max_concurrent_sends_per_project_from_env(&bad), 2);
    }

    #[tokio::test]
    async fn project_send_slots_cap_one_project_while_letting_other_projects_proceed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        async fn verify_slots(semaphore: &Semaphore) -> Result<(), Box<dyn std::error::Error>> {
            let job_name = SubscriberNotificationJobKind::IncidentCreated.job_name();
            let project_a = Uuid::new_v4();
            let project_b = Uuid::new_v4();

            let ProjectSlotOutcome::Acquired(slot_a1) =
                take_project_slot(semaphore, job_name, project_a, 2).await
            else {
                return Err("first slot for project A must be acquired".into());
            };
            let ProjectSlotOutcome::Acquired(slot_a2) =
                take_project_slot(semaphore, job_name, project_a, 2).await
            else {
                return Err("second slot for project A must be acquired".into());
            };

            // Third concurrent send for project A sees project A busy.
            assert!(matches!(
                take_project_slot(semaphore, job_name, project_a, 2).await,
                ProjectSlotOutcome::Busy
            ));

            // Project B is unaffected by project A's full slots.
            let ProjectSlotOutcome::Acquired(slot_b1) =
                take_project_slot(semaphore, job_name, project_b, 2).await
            else {
                return Err("project B must not be blocked by project A".into());
            };

            // Releasing one slot for project A immediately opens a slot for project A again.
            release_project_slot(semaphore, slot_a1, job_name, project_a).await;
            let ProjectSlotOutcome::Acquired(slot_a3) =
                take_project_slot(semaphore, job_name, project_a, 2).await
            else {
                return Err("released slot for project A must be reusable".into());
            };

            release_project_slot(semaphore, slot_a2, job_name, project_a).await;
            release_project_slot(semaphore, slot_a3, job_name, project_a).await;
            release_project_slot(semaphore, slot_b1, job_name, project_b).await;
            Ok(())
        }

        let in_process = Semaphore::in_process();
        verify_slots(&in_process).await?;

        if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
            let valkey = ou_cache::ValkeyCacheBackend::connect(&url).await?;
            let distributed = Semaphore::from_backend(Some(&valkey));
            verify_slots(&distributed).await?;
        }
        Ok(())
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
