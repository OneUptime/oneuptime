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
//!    `sendNextReportBy` advancement (`chrono_tz::Tz`), uncapped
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
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{resolve_url_ips, ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use futures::stream::{self, StreamExt};
use ou_crypto::{decrypt_with_rotation, encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_http_kit::ssrf::{PinnedDnsResolver, SsrfPolicy};
use ou_markdown::email::render_email_markdown;
use ou_markdown::escape::safe_html_escape;
use ou_notifications::email_settings::EmailServer;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::slack::{is_valid_slack_incoming_webhook_url, SlackClient};
use ou_notifications::teams::{
    is_valid_teams_incoming_webhook_url, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use rand::RngCore;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 100;
const SUBSCRIBER_BATCH_SIZE: i64 = 1000;
const DEFAULT_SEND_CONCURRENCY: usize = 20;
const WEBHOOK_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(30);
const WEBHOOK_MAX_ATTEMPTS: usize = 3;
const EMAIL_ROLLUP_FLUSH_AFTER_MINUTES: i64 = 5;
const EMAIL_ROLLUP_EPOCH_MINUTES: i64 = 5;
const EMAIL_ROLLUP_MAX_ITEMS_PER_BATCH: i64 = 500;
const EMAIL_ROLLUP_MAX_ROWS_RENDERED: usize = 100;
const EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK: usize = 50;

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
    limit_to_private_users: bool,
    allowed_email_domains: Vec<String>,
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
    unsubscribe_token: String,
    is_added_by_team: bool,
    language: Option<String>,
}

#[derive(Debug, Clone)]
struct EventNotificationPayload {
    project_id: Uuid,
    title: String,
    subject: String,
    summary_markdown: String,
    details_path: String,
    state_name: Option<String>,
    state_color: Option<String>,
    extra_vars: Map<String, Value>,
    webhook_data: Map<String, Value>,
    monitor_ids: Vec<Uuid>,
    scoped_page_ids: Option<Vec<Uuid>>,
    is_scoped_incident: bool,
    explicit_page_ids: Option<Vec<Uuid>>,
    already_notified_pages: HashSet<String>,
    incident_id: Option<Uuid>,
    episode_id: Option<Uuid>,
    scheduled_maintenance_id: Option<Uuid>,
    announcement_id: Option<Uuid>,
}

/// Compiles a plain-text custom subscriber template (`{{ key }}`) without HTML escaping.
pub fn compile_plain_template(template: &str, vars: &Map<String, Value>) -> String {
    render_simple_placeholders(template, vars, false, &HashSet::new())
}

/// Compiles a custom email HTML body template (`{{ key }}`), HTML-escaping plain
/// values while inserting `safe_html_keys` verbatim (matching Node's
/// `compileEmailBodyTemplate`).
pub fn compile_email_body_template(
    template: &str,
    vars: &Map<String, Value>,
    safe_html_keys: &HashSet<&str>,
) -> String {
    render_simple_placeholders(template, vars, true, safe_html_keys)
}

fn render_simple_placeholders(
    template: &str,
    vars: &Map<String, Value>,
    escape_html: bool,
    safe_html_keys: &HashSet<&str>,
) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            out.push_str(&rest[open..]);
            return out;
        };
        let key = after_open[..close].trim();
        let val = lookup_var_path(vars, key);
        if let Some(val_str) = val {
            if escape_html && !safe_html_keys.contains(key) {
                out.push_str(&safe_html_escape(&val_str));
            } else {
                out.push_str(&val_str);
            }
        }
        rest = &after_open[close + 2..];
    }
    out.push_str(rest);
    out
}

fn lookup_var_path(vars: &Map<String, Value>, path: &str) -> Option<String> {
    if let Some(v) = vars.get(path) {
        return value_to_string(v);
    }
    let mut cursor: Option<&Value> = None;
    for (idx, part) in path.split('.').enumerate() {
        cursor = if idx == 0 {
            vars.get(part)
        } else {
            cursor.and_then(|v| v.get(part))
        };
    }
    cursor.and_then(value_to_string)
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

/// Runs one of the 15 event/update/note/timeline/postmortem/announcement/maintenance
/// status page subscriber notification jobs (`#14049`).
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

    let mut processed = 0u64;
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);

    for row in pending_rows {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let version: i32 = row.try_get("version").unwrap_or(1);
        let create_status: Option<String> = row.try_get("createStatus").ok().flatten();

        // Update-vs-Create coordination (Jobs #4, #8, #13, #16).
        if let Some(ref c_st) = create_status {
            if c_st == "InProgress" {
                // Leave Pending while original post is still sending.
                continue;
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
                processed = processed.saturating_add(1);
                continue;
            }
        }

        // Load event payload and verify publication/visibility gates BEFORE claiming.
        let payload_opt = match load_event_payload(&deps.pool, kind, id, project_id, now).await {
            Ok(Some(p)) => p,
            Ok(None) => {
                // Hidden, private, unpublished postmortem, future announcement, or zero monitors.
                let (should_wait, skip_msg) = check_wait_vs_skip(&deps.pool, kind, id, now).await;
                if should_wait {
                    continue;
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
                processed = processed.saturating_add(1);
                continue;
            }
            Err(err) => {
                tracing::warn!(job = ?kind, id = %id, "Failed to load subscriber event: {err}");
                continue;
            }
        };

        // Atomic hook-free CAS claim: Pending -> InProgress (preserving version).
        let claimed = claim_pending_row(&deps.pool, meta, id, version, now)
            .await
            .map_err(failed)?;
        if !claimed {
            continue;
        }

        let outcome = deliver_event_to_subscribers(deps, &dispatcher, kind, &payload_opt).await;

        let (final_status, final_msg) = match outcome {
            Ok(ref report) => {
                if report.total_failed > 0 {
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
        write_subscriber_notification_feed(&deps.pool, &payload_opt, final_status, &final_msg)
            .await;

        processed = processed.saturating_add(1);
    }

    Ok(processed)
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
        SubscriberNotificationJobKind::AnnouncementCreated => {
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
            .await
            .unwrap_or_default();
            if monitors.is_empty() {
                return Ok(None);
            }
            let is_scoped: bool = r.try_get("isScopedToStatusPages").unwrap_or(false);
            let scoped_pages = if is_scoped {
                let ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "statusPageId" FROM "IncidentStatusPage" WHERE "incidentId" = $1"#,
                )
                .bind(id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                Some(ids)
            } else {
                None
            };
            let title: String = r.try_get("title").unwrap_or_default();
            let description: String = r
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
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
                        .map_or_else(String::new, |n| format!("#{n}"))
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
            let subject = if kind == SubscriberNotificationJobKind::IncidentPostmortemPublished {
                format!("[Postmortem] {title}")
            } else {
                format!("[Incident] {title}")
            };

            let mut extra = Map::new();
            extra.insert("incidentTitle".to_string(), json!(title));
            extra.insert("incidentNumber".to_string(), json!(num_label));
            extra.insert(
                "incidentDescription".to_string(),
                json!(render_email_markdown(&description)),
            );
            extra.insert(
                "incidentPostmortem".to_string(),
                json!(render_email_markdown(
                    postmortem_note.as_deref().unwrap_or("")
                )),
            );
            if let Some(ref sn) = state_name {
                extra.insert("incidentState".to_string(), json!(sn));
            }
            if let Some(ref sc) = state_color {
                extra.insert("incidentStateColor".to_string(), json!(sc));
            }
            if let Some(ref sv) = sev_name {
                extra.insert("incidentSeverity".to_string(), json!(sv));
            }
            if let Some(ref svc) = sev_color {
                extra.insert("incidentSeverityColor".to_string(), json!(svc));
            }
            if let Ok(Some(Value::Object(cf))) = r.try_get::<Option<Value>, _>("customFields") {
                extra.insert("customFields".to_string(), Value::Object(cf.clone()));
                extra.insert(
                    "incident".to_string(),
                    json!({ "customFields": Value::Object(cf) }),
                );
            }

            let mut wh = Map::new();
            wh.insert("incidentId".to_string(), json!(id.to_string()));
            wh.insert("title".to_string(), json!(title));
            wh.insert("description".to_string(), json!(description));
            wh.insert("state".to_string(), json!(state_name));
            wh.insert("severity".to_string(), json!(sev_name));
            if let Some(pm) = postmortem_note {
                wh.insert("postmortemNote".to_string(), json!(pm));
            }

            Ok(Some(EventNotificationPayload {
                project_id,
                title,
                subject,
                summary_markdown: summary_md,
                details_path: format!("/incidents/{id}"),
                state_name,
                state_color,
                extra_vars: extra,
                webhook_data: wh,
                monitor_ids: monitors,
                scoped_page_ids: scoped_pages,
                is_scoped_incident: is_scoped,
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
                r#"SELECT n."incidentId", n."note",
                          ps."name" AS "postedStateName"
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
            let posted_state: Option<String> = r.try_get("postedStateName").ok().flatten();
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
            base.subject = if kind == SubscriberNotificationJobKind::IncidentNoteUpdated {
                format!("[Incident Note Updated] {}", base.title)
            } else {
                format!("[Incident Update] {}", base.title)
            };
            base.summary_markdown = note_md.clone();
            base.extra_vars.insert(
                "postedNote".to_string(),
                json!(render_email_markdown(&note_md)),
            );
            if let Some(ps) = posted_state {
                base.extra_vars
                    .insert("incidentState".to_string(), json!(ps));
            }
            base.webhook_data.insert("note".to_string(), json!(note_md));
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
            let state_label = st_name.clone().unwrap_or_else(|| "Updated".to_string());
            base.subject = format!("[Incident {state_label}] {}", base.title);
            base.state_name = st_name.clone();
            base.state_color = st_color.clone();
            base.extra_vars
                .insert("incidentState".to_string(), json!(state_label));
            if let Some(c) = st_color {
                base.extra_vars
                    .insert("incidentStateColor".to_string(), json!(c));
            }
            base.webhook_data
                .insert("state".to_string(), json!(st_name));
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
            let monitors: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT im."monitorId"
                   FROM "IncidentEpisodeMember" m
                   JOIN "Incident" i ON i."_id" = m."incidentId" AND i."deletedAt" IS NULL
                     AND COALESCE(i."isPrivate", FALSE) = FALSE
                   JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
                   WHERE m."incidentEpisodeId" = $1 AND m."deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            if monitors.is_empty() {
                return Ok(None);
            }
            let title: String = r.try_get("title").unwrap_or_default();
            let description: String = r
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let state_name: Option<String> = r.try_get("stateName").ok().flatten();
            let state_color: Option<String> = r.try_get("stateColor").ok().flatten();
            let sev_name: Option<String> = r.try_get("sevName").ok().flatten();
            let mut extra = Map::new();
            extra.insert("episodeTitle".to_string(), json!(title));
            extra.insert(
                "episodeDescription".to_string(),
                json!(render_email_markdown(&description)),
            );
            if let Some(ref sn) = state_name {
                extra.insert("episodeState".to_string(), json!(sn));
            }
            if let Some(ref sv) = sev_name {
                extra.insert("episodeSeverity".to_string(), json!(sv));
            }
            let mut wh = Map::new();
            wh.insert("episodeId".to_string(), json!(id.to_string()));
            wh.insert("title".to_string(), json!(title));
            wh.insert("description".to_string(), json!(description));
            wh.insert("state".to_string(), json!(state_name));
            Ok(Some(EventNotificationPayload {
                project_id,
                subject: format!("[Incident] {title}"),
                title,
                summary_markdown: description,
                details_path: format!("/incidents/{id}"),
                state_name,
                state_color,
                extra_vars: extra,
                webhook_data: wh,
                monitor_ids: monitors,
                scoped_page_ids: None,
                is_scoped_incident: false,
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
                r#"SELECT "incidentEpisodeId", "note"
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
            base.subject = if kind == SubscriberNotificationJobKind::EpisodeNoteUpdated {
                format!("[Episode Note Updated] {}", base.title)
            } else {
                format!("[Episode Update] {}", base.title)
            };
            base.summary_markdown = note_md.clone();
            base.extra_vars.insert(
                "postedNote".to_string(),
                json!(render_email_markdown(&note_md)),
            );
            base.webhook_data.insert("note".to_string(), json!(note_md));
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
            let label = st_name.clone().unwrap_or_else(|| "Updated".to_string());
            base.subject = format!("[Episode {label}] {}", base.title);
            base.state_name = st_name.clone();
            base.state_color = st_color;
            base.extra_vars
                .insert("episodeState".to_string(), json!(label));
            base.webhook_data
                .insert("state".to_string(), json!(st_name));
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
            .await
            .unwrap_or_default();
            let monitors: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "monitorId" FROM "ScheduledMaintenanceMonitor"
                   WHERE "scheduledMaintenanceId" = $1"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            if pages.is_empty() && monitors.is_empty() {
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
            let starts_str = starts_at.map(|dt| dt.to_rfc3339()).unwrap_or_default();
            let mut extra = Map::new();
            extra.insert("eventTitle".to_string(), json!(title));
            extra.insert(
                "eventDescription".to_string(),
                json!(render_email_markdown(&description)),
            );
            extra.insert("scheduledAt".to_string(), json!(starts_str));
            if let Some(ref sn) = state_name {
                extra.insert("eventState".to_string(), json!(sn));
            }
            let mut wh = Map::new();
            wh.insert("scheduledMaintenanceId".to_string(), json!(id.to_string()));
            wh.insert("title".to_string(), json!(title));
            wh.insert("description".to_string(), json!(description));
            wh.insert(
                "startsAt".to_string(),
                json!(starts_at.map(|d| d.to_rfc3339())),
            );
            wh.insert("endsAt".to_string(), json!(ends_at.map(|d| d.to_rfc3339())));
            wh.insert("state".to_string(), json!(state_name));
            Ok(Some(EventNotificationPayload {
                project_id,
                subject: format!("[Scheduled Maintenance] {title}"),
                title,
                summary_markdown: description,
                details_path: format!("/scheduled-events/{id}"),
                state_name,
                state_color,
                extra_vars: extra,
                webhook_data: wh,
                monitor_ids: monitors,
                scoped_page_ids: None,
                is_scoped_incident: false,
                explicit_page_ids: (!pages.is_empty()).then_some(pages),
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
                r#"SELECT n."scheduledMaintenanceId", n."note",
                          ps."name" AS "postedStateName"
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
            let posted_state: Option<String> = r.try_get("postedStateName").ok().flatten();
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
            base.subject = if kind == SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated
            {
                format!("[Scheduled Maintenance Note Updated] {}", base.title)
            } else {
                format!("[Scheduled Maintenance Update] {}", base.title)
            };
            base.summary_markdown = note_md.clone();
            base.extra_vars.insert(
                "postedNote".to_string(),
                json!(render_email_markdown(&note_md)),
            );
            if let Some(ps) = posted_state {
                base.extra_vars.insert("eventState".to_string(), json!(ps));
            }
            base.webhook_data.insert("note".to_string(), json!(note_md));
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
            let label = st_name.clone().unwrap_or_else(|| "Updated".to_string());
            base.subject = format!("[Scheduled Maintenance {label}] {}", base.title);
            base.state_name = st_name.clone();
            base.state_color = st_color;
            base.extra_vars
                .insert("eventState".to_string(), json!(label));
            base.webhook_data
                .insert("state".to_string(), json!(st_name));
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
            let monitors: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "monitorId" FROM "AnnouncementMonitor"
                   WHERE "announcementId" = $1"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await?;
            if pages.is_empty() && monitors.is_empty() {
                return Ok(None);
            }
            let title: String = r.try_get("title").unwrap_or_default();
            let description: String = r
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let subject = if kind == SubscriberNotificationJobKind::AnnouncementUpdated {
                format!("[Announcement Updated] {title}")
            } else {
                format!("[Announcement] {title}")
            };
            let mut extra = Map::new();
            extra.insert("announcementTitle".to_string(), json!(title));
            extra.insert(
                "announcementDescription".to_string(),
                json!(render_email_markdown(&description)),
            );
            let mut wh = Map::new();
            wh.insert("announcementId".to_string(), json!(id.to_string()));
            wh.insert("title".to_string(), json!(title));
            wh.insert("description".to_string(), json!(description));
            Ok(Some(EventNotificationPayload {
                project_id,
                title,
                subject,
                summary_markdown: description,
                details_path: format!("/announcements/{id}"),
                state_name: None,
                state_color: None,
                extra_vars: extra,
                webhook_data: wh,
                monitor_ids: monitors,
                scoped_page_ids: None,
                is_scoped_incident: false,
                explicit_page_ids: (!pages.is_empty()).then_some(pages),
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
}

async fn resolve_resources_by_page(
    pool: &PgPool,
    project_id: Uuid,
    monitor_ids: &[Uuid],
) -> HashMap<Uuid, Vec<(Uuid, String)>> {
    if monitor_ids.is_empty() {
        return HashMap::new();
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
    .await
    .unwrap_or_default();

    let mut by_page: HashMap<Uuid, Vec<(Uuid, String)>> = HashMap::new();
    for (page_id, res_id, display_name) in rows {
        by_page.entry(page_id).or_default().push((
            res_id,
            display_name.unwrap_or_else(|| "Resource".to_string()),
        ));
    }
    by_page
}

async fn load_eligible_status_pages(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    candidate_ids: &[Uuid],
    visibility_col: &str,
    exclude_only_scoped: bool,
) -> Vec<LoadedStatusPage> {
    if candidate_ids.is_empty() {
        return Vec::new();
    }
    // Check blocked project first.
    let project_blocked: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("isBlocked", FALSE) FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(false);
    if project_blocked {
        return Vec::new();
    }

    let scoped_pred = if exclude_only_scoped {
        r#"AND COALESCE("onlyShowScopedIncidents", FALSE) = FALSE"#
    } else {
        ""
    };
    let sql = format!(
        r#"SELECT "_id", "projectId", "name", "pageTitle",
                  COALESCE("isPublicStatusPage", TRUE) AS "isPublicStatusPage",
                  "logoFileId", "smtpConfigId", "callSmsConfigId",
                  COALESCE("sendSubscriberNotifications", TRUE) AS "sendSubscriberNotifications",
                  COALESCE("allowSubscribersToChooseResources", FALSE) AS "allowChooseResources",
                  COALESCE("allowSubscribersToChooseEventTypes", FALSE) AS "allowChooseEvents",
                  COALESCE("limitSubscribersToPrivateUsers", FALSE) AS "limitPrivate",
                  "allowedSubscriberEmailDomains",
                  COALESCE("defaultLanguage", 'en') AS "defaultLanguage",
                  COALESCE("enableCustomSubscriberEmailNotificationFooterText", FALSE) AS "customFooterOn",
                  "subscriberEmailNotificationFooterText"
           FROM "StatusPage"
           WHERE "_id" = ANY($1::uuid[])
             AND "projectId" = $2
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
             AND COALESCE("sendSubscriberNotifications", TRUE) = TRUE
             AND COALESCE("{visibility_col}", TRUE) = TRUE
             {scoped_pred}
           ORDER BY "name" ASC, "_id" ASC"#
    );

    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(candidate_ids)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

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
            limit_to_private_users: row.try_get("limitPrivate").unwrap_or(false),
            allowed_email_domains: parse_allowed_domains(allowed_raw.as_deref()),
        });
    }
    pages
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
) -> Vec<LoadedSubscriber> {
    let pool = &deps.pool;
    let encryption_secret = deps
        .env
        .get_non_empty("ENCRYPTION_SECRET")
        .unwrap_or_default();
    let previous_encryption_secret = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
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
        .await
        .unwrap_or_default();

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(sub_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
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
    out
}

async fn load_subscriber_resource_ids(
    pool: &PgPool,
    page_id: Uuid,
    subscriber_ids: &[Uuid],
) -> HashMap<Uuid, HashSet<Uuid>> {
    if subscriber_ids.is_empty() {
        return HashMap::new();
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
    .await
    .unwrap_or_default();

    let mut map: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (sub_id, res_id) in rows {
        map.entry(sub_id).or_default().insert(res_id);
    }
    map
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

async fn deliver_event_to_subscribers(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    kind: SubscriberNotificationJobKind,
    payload: &EventNotificationPayload,
) -> Result<DeliveryReport, String> {
    let meta = kind.meta();
    let resources_by_page =
        resolve_resources_by_page(&deps.pool, payload.project_id, &payload.monitor_ids).await;

    // Resolve candidate status page IDs according to event type & scoping rules.
    let candidate_page_ids: Vec<Uuid> = if let Some(ref explicit) = payload.explicit_page_ids {
        explicit.clone()
    } else if let Some(ref scoped) = payload.scoped_page_ids {
        // Scoped incident: intersection of monitor-reached pages and IncidentStatusPage.
        scoped
            .iter()
            .copied()
            .filter(|pid| resources_by_page.contains_key(pid))
            .collect()
    } else {
        resources_by_page.keys().copied().collect()
    };

    let exclude_only_scoped = !payload.is_scoped_incident
        && payload.explicit_page_ids.is_none()
        && matches!(
            kind,
            SubscriberNotificationJobKind::IncidentCreated
                | SubscriberNotificationJobKind::IncidentPostmortemPublished
                | SubscriberNotificationJobKind::IncidentNoteCreated
                | SubscriberNotificationJobKind::IncidentNoteUpdated
                | SubscriberNotificationJobKind::IncidentStateChanged
                | SubscriberNotificationJobKind::EpisodeCreated
                | SubscriberNotificationJobKind::EpisodeNoteCreated
                | SubscriberNotificationJobKind::EpisodeNoteUpdated
                | SubscriberNotificationJobKind::EpisodeStateChanged
        );

    let pages = load_eligible_status_pages(
        &deps.pool,
        &deps.public_base_url(),
        payload.project_id,
        &candidate_page_ids,
        meta.visibility_col,
        exclude_only_scoped,
    )
    .await;

    let mut report = DeliveryReport::default();
    let dedupe_emails: Arc<TokioMutex<HashSet<String>>> = Arc::new(TokioMutex::new(HashSet::new()));
    let dedupe_phones: Arc<TokioMutex<HashSet<String>>> = Arc::new(TokioMutex::new(HashSet::new()));
    let use_dedupe = payload.is_scoped_incident;

    let concurrency = deps
        .env
        .get_non_empty("SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_SEND_CONCURRENCY);

    let allow_private_team_webhooks = deps
        .env
        .get_non_empty("ALLOW_PRIVATE_NETWORK_WEBHOOKS")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");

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
        report.pages_attempted = report.pages_attempted.saturating_add(1);

        let page_resources = resources_by_page.get(&page.id).cloned().unwrap_or_default();
        let affected_res_ids: HashSet<Uuid> = page_resources.iter().map(|(id, _)| *id).collect();
        let resources_names: Vec<String> = page_resources.iter().map(|(_, n)| n.clone()).collect();
        let resources_html = if resources_names.is_empty() {
            "None".to_string()
        } else {
            resources_names
                .iter()
                .map(|n| safe_html_escape(n))
                .collect::<Vec<_>>()
                .join(", ")
        };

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

        let mut page_sent = 0u64;
        let mut page_failed = 0u64;
        let mut after_id: Option<Uuid> = None;

        loop {
            let batch = query_subscribers_batch(deps, page, after_id).await;
            if batch.is_empty() {
                break;
            }
            after_id = batch.last().map(|s| s.id);
            let sub_ids: Vec<Uuid> = batch.iter().map(|s| s.id).collect();
            let sub_res_map = if page.allow_choose_resources {
                load_subscriber_resource_ids(&deps.pool, page.id, &sub_ids).await
            } else {
                HashMap::new()
            };

            let eligible: Vec<LoadedSubscriber> = batch
                .into_iter()
                .filter(|sub| {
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

            let results: Vec<(u64, u64)> = stream::iter(eligible)
                .map(|sub| {
                    let dedupe_emails = Arc::clone(&dedupe_emails);
                    let dedupe_phones = Arc::clone(&dedupe_phones);
                    let custom_smtp_server = custom_smtp_server.clone();
                    let custom_email_tpl = custom_email_tpl.clone();
                    let custom_sms_tpl = custom_sms_tpl.clone();
                    let custom_slack_tpl = custom_slack_tpl.clone();
                    let custom_teams_tpl = custom_teams_tpl.clone();
                    let resources_html = resources_html.clone();
                    let details_url = details_url.clone();
                    let slack_client = slack_client.clone();
                    let teams_client = teams_client.clone();
                    async move {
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
                        let mut vars = payload.extra_vars.clone();
                        vars.insert("statusPageName".to_string(), json!(page.name));
                        vars.insert("statusPageUrl".to_string(), json!(page.url));
                        vars.insert("detailsUrl".to_string(), json!(details_url));
                        vars.insert("unsubscribeUrl".to_string(), json!(unsubscribe_url));
                        vars.insert("logoUrl".to_string(), json!(page.logo_url));
                        vars.insert(
                            "isPublicStatusPage".to_string(),
                            json!(if page.is_public { "true" } else { "false" }),
                        );
                        vars.insert("resourcesAffected".to_string(), json!(resources_html));
                        vars.insert(
                            "subscriberEmailNotificationFooterText".to_string(),
                            json!(page.footer_text),
                        );
                        vars.insert("preheader".to_string(), json!(payload.title));

                        let about = NotificationAbout {
                            project_id: Some(payload.project_id),
                            incident_id: payload.incident_id,
                            scheduled_maintenance_id: payload.scheduled_maintenance_id,
                            status_page_id: Some(page.id),
                            status_page_announcement_id: payload.announcement_id,
                            project_call_sms_config_id: page.call_sms_config_id,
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
                                        "incidentPostmortem",
                                        "episodeDescription",
                                        "eventDescription",
                                        "announcementDescription",
                                        "postedNote",
                                        "scheduledAt",
                                        "subscriberEmailNotificationFooterText",
                                    ]);
                                    let compiled_body = compile_email_body_template(
                                        &tpl.template_body,
                                        &vars,
                                        &safe_keys,
                                    );
                                    let compiled_subj = tpl
                                        .email_subject
                                        .as_deref()
                                        .map(|s| compile_plain_template(s, &vars))
                                        .unwrap_or_else(|| payload.subject.clone());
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
                                        subject: format!("{} - {}", page.name, payload.subject),
                                        is_subject_literal: true,
                                        template_type: Some(meta.default_hbs_template.to_string()),
                                        vars: vars.clone(),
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

                        // 2. SMS
                        if let Some(ref phone) = sub.phone {
                            let norm = normalize_phone_key(phone);
                            let proceed = if use_dedupe {
                                dedupe_phones.lock().await.insert(norm.clone())
                            } else {
                                true
                            };
                            if proceed {
                                let sms_body = if let Some(ref tpl) = custom_sms_tpl {
                                    compile_plain_template(&tpl.template_body, &vars)
                                } else {
                                    format!(
                                        "{}: {}. Details: {}. Unsub: {}",
                                        page.name, payload.subject, details_url, unsubscribe_url
                                    )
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
                            let mut data = payload.webhook_data.clone();
                            data.insert("detailsUrl".to_string(), json!(details_url));
                            let body = json!({
                                "eventType": meta.webhook_event_type,
                                "statusPageId": page.id.to_string(),
                                "statusPageName": page.name,
                                "statusPageUrl": page.url,
                                "unsubscribeUrl": unsubscribe_url,
                                "data": Value::Object(data),
                            });
                            let ssrf = if sub.is_added_by_team && allow_private_team_webhooks {
                                SsrfPolicy {
                                    allow_private_networks: true,
                                    ..SsrfPolicy::default()
                                }
                            } else {
                                SsrfPolicy::default()
                            };
                            if send_unsigned_subscriber_webhook(wh_url, &body, &ssrf).await {
                                sent += 1;
                            } else {
                                failed += 1;
                            }
                        }

                        // 4. Slack Incoming Webhook (never deduped)
                        if let Some(ref slack_url) = sub.slack_webhook {
                            let text = if let Some(ref tpl) = custom_slack_tpl {
                                compile_plain_template(&tpl.template_body, &vars)
                            } else {
                                format!(
                                    "*{}* — {}\n{}\n<{}|View details> | <{}|Unsubscribe>",
                                    page.name,
                                    payload.subject,
                                    payload.summary_markdown,
                                    details_url,
                                    unsubscribe_url
                                )
                            };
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
                            if ok {
                                sent += 1;
                            } else {
                                failed += 1;
                            }
                        }

                        // 5. Microsoft Teams Incoming Webhook (never deduped)
                        if let Some(ref teams_url) = sub.teams_webhook {
                            let md = if let Some(ref tpl) = custom_teams_tpl {
                                compile_plain_template(&tpl.template_body, &vars)
                            } else {
                                format!(
                                    "**{}** — {}\n\n{}\n\n[View details]({}) | [Unsubscribe]({})",
                                    page.name,
                                    payload.subject,
                                    payload.summary_markdown,
                                    details_url,
                                    unsubscribe_url
                                )
                            };
                            let ok = if is_valid_teams_incoming_webhook_url(teams_url) {
                                teams_client
                                    .send_incoming_webhook(teams_url, &payload.subject, &md)
                                    .await
                                    .is_ok()
                            } else {
                                false
                            };
                            if ok {
                                sent += 1;
                            } else {
                                failed += 1;
                            }
                        }

                        (sent, failed)
                    }
                })
                .buffer_unordered(concurrency)
                .collect()
                .await;

            for (s, f) in results {
                page_sent = page_sent.saturating_add(s);
                page_failed = page_failed.saturating_add(f);
            }

            if (sub_ids.len() as i64) < SUBSCRIBER_BATCH_SIZE {
                break;
            }
        }

        report.total_sent = report.total_sent.saturating_add(page_sent);
        report.total_failed = report.total_failed.saturating_add(page_failed);

        // Checkpoint completed page on Incident Created so retries resume cleanly.
        if kind == SubscriberNotificationJobKind::IncidentCreated && page_failed == 0 {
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
        let candidate = starts_at - delta;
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
        "Minute" | "Minutes" => Some(ChronoDuration::minutes(count)),
        "Hour" | "Hours" => Some(ChronoDuration::hours(count)),
        "Day" | "Days" => Some(ChronoDuration::days(count)),
        "Week" | "Weeks" => Some(ChronoDuration::weeks(count)),
        "Month" | "Months" => Some(ChronoDuration::days(count * 30)),
        "Year" | "Years" => Some(ChronoDuration::days(count * 365)),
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

        if let Ok(Some(mut payload)) = load_event_payload(
            &deps.pool,
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
            id,
            project_id,
            now,
        )
        .await
        {
            payload.subject = format!("[Reminder] {}", payload.subject);
            let delivery = deliver_event_to_subscribers(
                deps,
                &dispatcher,
                SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
                &payload,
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

/// Computes the next calendar-aware report send time strictly after `now` in `tz_name`.
pub fn compute_next_report_date(
    current: DateTime<Utc>,
    interval_json: Option<&Value>,
    tz_name: Option<&str>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let tz: Tz = tz_name
        .and_then(|s| s.trim().parse::<Tz>().ok())
        .unwrap_or(chrono_tz::UTC);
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

    let mut cursor = current.with_timezone(&tz);
    let now_tz = now.with_timezone(&tz);
    for _ in 0..1000 {
        if cursor > now_tz {
            return cursor.with_timezone(&Utc);
        }
        cursor = match interval_type {
            "Day" | "Days" => cursor + ChronoDuration::days(count),
            "Week" | "Weeks" => cursor + ChronoDuration::weeks(count),
            "Month" | "Months" => add_months_tz(cursor, i32::try_from(count).unwrap_or(1)),
            "Year" | "Years" => add_months_tz(cursor, i32::try_from(count * 12).unwrap_or(12)),
            _ => cursor + ChronoDuration::days(7),
        };
    }
    now + ChronoDuration::days(7)
}

fn add_months_tz(dt: DateTime<Tz>, months: i32) -> DateTime<Tz> {
    let total_months = (dt.year() * 12 + (dt.month0() as i32)) + months;
    let new_year = total_months.div_euclid(12);
    let new_month0 = total_months.rem_euclid(12) as u32;
    let max_day = days_in_month(new_year, new_month0 + 1);
    let new_day = dt.day().min(max_day);
    let naive = NaiveDate::from_ymd_opt(new_year, new_month0 + 1, new_day)
        .unwrap_or_else(|| dt.date_naive())
        .and_time(dt.time());
    dt.timezone()
        .from_local_datetime(&naive)
        .earliest()
        .unwrap_or(dt + ChronoDuration::days(i64::from(months) * 30))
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
                  sp."reportPeriodType", sp."reportTimezone"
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
    let mut processed = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let page_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let current_due: DateTime<Utc> = row.try_get("sendNextReportBy").unwrap_or(now);
        let interval: Option<Value> = row.try_get("reportRecurringInterval").ok().flatten();
        let data_in_days: i32 = row
            .try_get::<Option<i32>, _>("reportDataInDays")
            .ok()
            .flatten()
            .filter(|&d| d > 0)
            .unwrap_or(30);
        let tz_name: Option<String> = row.try_get("reportTimezone").ok().flatten();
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

        let pages = load_eligible_status_pages(
            &deps.pool,
            &base_url,
            project_id,
            &[page_id],
            "isReportEnabled",
            false,
        )
        .await;
        let Some(page) = pages.first() else {
            continue;
        };

        let start_at = now - ChronoDuration::days(i64::from(data_in_days));
        let report_vars = build_status_page_report_vars(&deps.pool, page, start_at, now).await;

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

        let mut after_id: Option<Uuid> = None;
        loop {
            let batch = query_subscribers_batch(deps, page, after_id).await;
            if batch.is_empty() {
                break;
            }
            after_id = batch.last().map(|s| s.id);
            let batch_len = batch.len() as i64;
            for sub in batch {
                let Some(ref to_email) = sub.email else {
                    continue;
                };
                let unsubscribe_url = format!(
                    "{}/unsubscribe/{}-{}",
                    page.url.trim_end_matches('/'),
                    sub.id.to_string().to_ascii_lowercase(),
                    sub.unsubscribe_token
                );
                let mut vars = report_vars.clone();
                vars.insert("unsubscribeUrl".to_string(), json!(unsubscribe_url));
                let default_subject = format!("{} - Status Report", page.name);
                let envelope = if let Some(ref tpl) = custom_tpl {
                    EmailEnvelope {
                        subject: tpl
                            .email_subject
                            .clone()
                            .unwrap_or_else(|| default_subject.clone()),
                        is_subject_literal: tpl.email_subject.is_none(),
                        template_type: None,
                        vars,
                        body: Some(tpl.template_body.clone()),
                        language: None,
                    }
                } else {
                    let lang = sub
                        .language
                        .clone()
                        .unwrap_or_else(|| page.default_language.clone());
                    EmailEnvelope {
                        subject: default_subject,
                        is_subject_literal: true,
                        template_type: Some("StatusPageSubscriberReport.hbs".to_string()),
                        vars,
                        body: None,
                        language: (lang != "en").then_some(lang),
                    }
                };
                let about = NotificationAbout {
                    project_id: Some(project_id),
                    status_page_id: Some(page_id),
                    ..NotificationAbout::default()
                };
                let _ = dispatcher
                    .send_email(to_email, envelope, &about, custom_smtp_server.clone())
                    .await;
            }
            if batch_len < SUBSCRIBER_BATCH_SIZE {
                break;
            }
        }
    }

    Ok(processed)
}

async fn build_status_page_report_vars(
    pool: &PgPool,
    page: &LoadedStatusPage,
    start_at: DateTime<Utc>,
    end_at: DateTime<Utc>,
) -> Map<String, Value> {
    let total_secs = (end_at - start_at).num_seconds().max(1) as f64;
    let downtime_status_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorStatusId" FROM "StatusPageDownMonitorStatus"
           WHERE "statusPageId" = $1"#,
    )
    .bind(page.id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let resource_rows: Vec<(Uuid, Option<String>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "_id", "displayName", "monitorId"
           FROM "StatusPageResource"
           WHERE "statusPageId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "_id" ASC"#,
    )
    .bind(page.id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut report_resources: Vec<Value> = Vec::new();
    let mut report_rows: Vec<Value> = Vec::new();
    let mut total_incident_count: i64 = 0;
    let mut uptime_sum: f64 = 0.0;
    let mut measured_count: usize = 0;
    let mut total_down_secs: f64 = 0.0;

    for (_res_id, display_name, monitor_id_opt) in &resource_rows {
        let name = display_name
            .clone()
            .unwrap_or_else(|| "Resource".to_string());
        let (uptime_str, downtime_str, not_monitored_text) =
            if let Some(monitor_id) = monitor_id_opt {
                let down_secs: f64 = if downtime_status_ids.is_empty() {
                    0.0
                } else {
                    sqlx::query_scalar::<_, Option<f64>>(
                        r#"SELECT COALESCE(SUM(
                           EXTRACT(EPOCH FROM (
                               LEAST(COALESCE("endsAt", $3), $3) - GREATEST("startsAt", $2)
                           ))
                       ), 0)::float8
                       FROM "MonitorStatusTimeline"
                       WHERE "monitorId" = $1
                         AND "deletedAt" IS NULL
                         AND "monitorStatusId" = ANY($4::uuid[])
                         AND "startsAt" < $3
                         AND COALESCE("endsAt", $3) > $2"#,
                    )
                    .bind(monitor_id)
                    .bind(start_at)
                    .bind(end_at)
                    .bind(&downtime_status_ids)
                    .fetch_one(pool)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(0.0)
                    .max(0.0)
                };
                let clamped_down = down_secs.min(total_secs);
                let up_pct = ((total_secs - clamped_down) / total_secs * 100.0).clamp(0.0, 100.0);
                uptime_sum += up_pct;
                measured_count += 1;
                total_down_secs += clamped_down;
                let down_mins = (clamped_down / 60.0).round() as i64;
                let hrs = down_mins / 60;
                let mins = down_mins % 60;
                (format!("{up_pct:.2}%"), format!("{hrs}h {mins}m"), None)
            } else {
                (
                    "\u{2014}".to_string(),
                    "\u{2014}".to_string(),
                    Some("Not monitored"),
                )
            };

        let mut item = Map::new();
        item.insert("isGroup".to_string(), json!(false));
        item.insert("name".to_string(), json!(name));
        item.insert("depth".to_string(), json!(0));
        item.insert("indentInPixels".to_string(), json!(0));
        item.insert("uptimePercentAsString".to_string(), json!(uptime_str));
        item.insert("downtimeInHoursAndMinutes".to_string(), json!(downtime_str));
        item.insert("totalIncidentCount".to_string(), json!(0));
        if let Some(txt) = not_monitored_text {
            item.insert("notMonitoredText".to_string(), json!(txt));
        }
        let item_val = Value::Object(item);
        report_resources.push(item_val.clone());
        report_rows.push(item_val);
    }

    let monitor_ids: Vec<Uuid> = resource_rows
        .iter()
        .filter_map(|(_, _, mid)| *mid)
        .collect();
    if !monitor_ids.is_empty() {
        total_incident_count = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(DISTINCT i."_id")
               FROM "Incident" i
               JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
               WHERE i."projectId" = $1
                 AND i."deletedAt" IS NULL
                 AND i."isVisibleOnStatusPage" = TRUE
                 AND COALESCE(i."isPrivate", FALSE) = FALSE
                 AND i."createdAt" >= $2
                 AND i."createdAt" <= $3
                 AND im."monitorId" = ANY($4::uuid[])"#,
        )
        .bind(page.project_id)
        .bind(start_at)
        .bind(end_at)
        .bind(&monitor_ids)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
    }

    let has_resources = !resource_rows.is_empty();
    let has_uptime = measured_count > 0;
    let avg_uptime_str = if has_uptime {
        format!("{:.2}%", uptime_sum / (measured_count as f64))
    } else {
        "\u{2014}".to_string()
    };
    let total_down_mins = (total_down_secs / 60.0).round() as i64;
    let total_downtime_str = format!("{}h {}m", total_down_mins / 60, total_down_mins % 60);
    let report_start_date = start_at.format("%b %-d, %Y").to_string();
    let report_end_date = end_at.format("%b %-d, %Y").to_string();
    let report_period_name = format!("{report_start_date} \u{2013} {report_end_date}");

    build_status_page_report_template_vars(
        page,
        &report_period_name,
        &report_start_date,
        &report_end_date,
        &avg_uptime_str,
        &total_downtime_str,
        total_incident_count,
        has_resources,
        has_uptime,
        report_resources,
        report_rows,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_status_page_report_template_vars(
    page: &LoadedStatusPage,
    report_period_name: &str,
    report_start_date: &str,
    report_end_date: &str,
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
    vars.insert("reportPeriod".to_string(), json!(report_period_name));
    vars.insert(
        "report".to_string(),
        json!({
            "reportPeriodName": report_period_name,
            "averageUptimePercent": average_uptime_percent,
            "reportStartDate": report_start_date,
            "reportEndDate": report_end_date,
            "reportTimezone": "UTC",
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

fn rollup_category_for_event(event_type: &str) -> &'static str {
    let lower = event_type.to_ascii_lowercase();
    if lower.contains("incident") {
        "Incidents"
    } else if lower.contains("alert") {
        "Alerts"
    } else if lower.contains("monitor") {
        "Monitors"
    } else if lower.contains("maintenance") {
        "Scheduled Maintenance"
    } else if lower.contains("on-call") || lower.contains("on call") || lower.contains("shift") {
        "On-Call"
    } else {
        "Notifications"
    }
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

    let category_counts = category_order
        .iter()
        .map(|cat| {
            let c = category_totals.get(cat).copied().unwrap_or(0);
            format!("{c} {cat}")
        })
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
                "sectionLabel": cat,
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

        let token: Option<String> = sqlx::query_scalar(
            r#"SELECT "unsubscribeToken" FROM "StatusPageSubscriber" WHERE "_id" = $1"#,
        )
        .bind(sub_good)
        .fetch_one(&pool)
        .await?;
        assert_eq!(token.as_deref().map(str::len), Some(64));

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
            limit_to_private_users: false,
            allowed_email_domains: Vec::new(),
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
            "Apr 1, 2026 \u{2013} Apr 8, 2026",
            "Apr 1, 2026",
            "Apr 8, 2026",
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
                "Incident Created".to_string(),
                "DB Latency Spike".to_string(),
                Some("https://oneuptime.test/dashboard/inc/1".to_string()),
            ),
            (
                "Alert Created".to_string(),
                "High CPU on node-1".to_string(),
                None,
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
        assert!(html.contains("1 Incidents"));
        assert!(html.contains("1 Alerts"));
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
}
