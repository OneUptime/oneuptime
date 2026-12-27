//! Wave 4 data models (on-call duty policies, schedules, escalations, readiness, paging ladders).

use crate::escalation::TestedKind;
use crate::schedule_math::{HolidayDates, LayerConfig, RestrictionTimes, UserOverrideRecord};
use chrono::{DateTime, Duration, Utc};
use ou_workers::external_calendars::CalendarReadFailure;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

// ============================================================================
// Wave 4 Data Models
// ============================================================================

/// On-call duty policy record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallPolicyRecord {
    /// Policy UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Policy display name.
    pub name: String,
    /// Whether to repeat policy if no one acknowledges.
    pub repeat_policy_if_no_one_acknowledges: bool,
    /// Number of additional passes when repeating.
    pub repeat_policy_if_no_one_acknowledges_no_of_times: u32,
    /// Owner team IDs.
    pub owner_team_ids: Vec<String>,
}

/// A policy whose levels page whoever is on call in a schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagingPolicy {
    /// Policy UUID.
    pub id: String,
    /// Policy display name.
    pub name: String,
}

/// Which on-call rule table holds the rule (`IncidentOnCallRule`, `AlertOnCallRule`,
/// `IncidentEpisodeOnCallRule`, `AlertEpisodeOnCallRule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OnCallRuleKind {
    /// `IncidentOnCallRule`
    Incident,
    /// `AlertOnCallRule`
    Alert,
    /// `IncidentEpisodeOnCallRule`
    IncidentEpisode,
    /// `AlertEpisodeOnCallRule`
    AlertEpisode,
}

impl OnCallRuleKind {
    /// Maps a triggered record kind to its on-call rule kind (`None` for test pages).
    pub const fn from_record_kind(kind: crate::escalation::TriggeredRecordKind) -> Option<Self> {
        match kind {
            crate::escalation::TriggeredRecordKind::Incident => Some(Self::Incident),
            crate::escalation::TriggeredRecordKind::Alert => Some(Self::Alert),
            crate::escalation::TriggeredRecordKind::IncidentEpisode => Some(Self::IncidentEpisode),
            crate::escalation::TriggeredRecordKind::AlertEpisode => Some(Self::AlertEpisode),
            crate::escalation::TriggeredRecordKind::TestPage => None,
        }
    }
}

/// When an on-call rule pages (`OnCallRuleWhenToPage` on `OnCallRuleBaseModel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnCallRuleWhenToPage {
    /// Page as soon as a record matches the rule.
    #[serde(rename = "Right Away")]
    RightAway,
    /// Hold until the rule's working hours (skipping holidays in its holiday calendar).
    #[serde(rename = "Working Hours")]
    WorkingHours,
    /// Hold while OneUptime AI investigates.
    #[serde(rename = "After OneUptime AI")]
    AfterOneUptimeAi,
}

/// One on-call rule (`IncidentOnCallRule`, `AlertOnCallRule`, `IncidentEpisodeOnCallRule`,
/// `AlertEpisodeOnCallRule`), where Node keeps working hours, working-hours timezone, and
/// working-hours holiday calendar (#14086).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallRuleRecord {
    /// Rule UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Which rule table this row belongs to.
    pub kind: OnCallRuleKind,
    /// Rule display name.
    pub name: String,
    /// Whether the rule is enabled.
    pub is_enabled: bool,
    /// When the rule pages (`Right Away`, `Working Hours`, `After OneUptime AI`).
    pub when_to_page: OnCallRuleWhenToPage,
    /// Working hours restriction (when `when_to_page == WorkingHours`).
    pub working_hours: Option<RestrictionTimes>,
    /// Working hours IANA timezone (when `when_to_page == WorkingHours`).
    pub working_hours_timezone: Option<String>,
    /// Optional holiday calendar ID whose holidays are excluded from working hours.
    pub working_hours_holiday_calendar_id: Option<String>,
    /// Optional AI hold duration in minutes (when `when_to_page == AfterOneUptimeAi`).
    pub ai_hold_time_in_minutes: Option<u32>,
    /// On-call duty policy IDs executed by this rule.
    pub on_call_duty_policy_ids: Vec<String>,
}

/// One escalation rule (level) belonging to an on-call duty policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EscalationRuleRecord {
    /// Rule UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Parent policy UUID.
    pub on_call_duty_policy_id: String,
    /// Display name.
    pub name: String,
    /// Ordering (ascending, 1-based; gaps & duplicates tolerated via `(order, id)` sort).
    pub order: i32,
    /// Minutes to wait before escalating to next level.
    pub escalate_after_in_minutes: i64,
    /// Direct user UUIDs paged on this level.
    pub user_ids: Vec<String>,
    /// Team UUIDs paged on this level.
    pub team_ids: Vec<String>,
    /// Schedule UUIDs paged on this level (on-call person).
    pub schedule_ids: Vec<String>,
    /// Schedule UUIDs whose "next in rotation" backup is paged on this level.
    pub next_in_rotation_schedule_ids: Vec<String>,
}

/// On-call schedule record with layers, owners, labels, and cached roster fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallScheduleRecord {
    /// Schedule UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Schedule name.
    pub name: String,
    /// Optional IANA timezone.
    pub timezone: Option<String>,
    /// Layers (in priority order; `order` ascending, lower wins).
    pub layers: Vec<StoredScheduleLayer>,
    /// Owner team UUIDs (`OnCallDutyPolicyScheduleOwnerTeam`).
    pub owner_team_ids: Vec<String>,
    /// Owner user UUIDs (`OnCallDutyPolicyScheduleOwnerUser`).
    #[serde(default)]
    pub owner_user_ids: Vec<String>,
    /// Attached label UUIDs (`OnCallDutyPolicyScheduleLabel`).
    #[serde(default)]
    pub label_ids: Vec<String>,
    /// Whether schedule covers only its layers' active hours (off-hours wait).
    pub covers_only_active_hours: bool,
    /// Cached off-hours end timestamp if currently in off hours.
    pub roster_off_hours_until: Option<DateTime<Utc>>,
    /// Cached user currently on call (`OnCallDutyPolicySchedule.currentUserIdOnRoster`).
    #[serde(default)]
    pub current_user_id_on_roster: Option<String>,
    /// Cached next user on call (`OnCallDutyPolicySchedule.nextUserIdOnRoster`).
    #[serde(default)]
    pub next_user_id_on_roster: Option<String>,
    /// Monotonically incremented on shift config changes (`shiftConfigVersion`).
    #[serde(default)]
    pub shift_config_version: i64,
}

/// One stored schedule layer plus its `layerUser` rows.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredScheduleLayer {
    /// Layer UUID.
    pub id: String,
    /// Layer display name.
    pub name: String,
    /// Layer priority order (1 = highest).
    pub order: i32,
    /// Rotation & restriction configuration.
    pub config: LayerConfig,
    /// Assigned users as `(layer_user_id, user_id, order)`.
    pub layer_users: Vec<StoredScheduleLayerUser>,
    /// Optional linked holiday calendar UUID.
    pub holiday_calendar_id: Option<String>,
}

/// One `OnCallDutyPolicyScheduleLayerUser` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredScheduleLayerUser {
    /// Row UUID (`layerUserId`).
    pub id: String,
    /// User UUID.
    pub user_id: String,
    /// Turn order (1-based).
    pub order: i32,
}

/// Stored user override entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredUserOverride {
    /// Override UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Underlying override scheduling record.
    pub record: UserOverrideRecord,
}

/// Stored on-call time log stint (`OnCallDutyPolicyTimeLog`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallTimeLogRecord {
    /// Row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// User UUID.
    pub user_id: String,
    /// Optional policy UUID.
    pub on_call_duty_policy_id: Option<String>,
    /// Stint start.
    pub starts_at: DateTime<Utc>,
    /// Stint end (`None` if currently ongoing).
    pub ends_at: Option<DateTime<Utc>>,
}

/// Masked notification method shown in On-Call Readiness.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessMethodRecord {
    /// Method row UUID.
    pub method_id: String,
    /// Method type (`"Email"`, `"SMS"`, `"Call"`, `"Push"`, `"WhatsApp"`, `"Slack"`, `"Webhook"`).
    pub method_type: String,
    /// Pre-masked identifier (never raw phone/email/webhook).
    pub masked_identifier: String,
    /// Whether verified.
    pub is_verified: bool,
    /// Whether added by admin.
    pub is_added_by_admin: bool,
    /// Whether usable unverified.
    pub is_usable_unverified: bool,
    /// Whether recent pages failed delivery.
    pub is_undelivered: bool,
}

/// Coverage cell in On-Call Readiness.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessCoverageCellRecord {
    /// Rule type (e.g. `"WhenUserIsAssignedToIncident"`).
    pub rule_type: String,
    /// Optional severity UUID.
    pub severity_id: Option<String>,
    /// Optional severity display name.
    pub severity_name: Option<String>,
    /// Whether user has a rule for this cell.
    pub has_rule: bool,
    /// Whether user explicitly opted out.
    pub is_opt_out: bool,
}

/// Stored user profile & readiness metadata.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserReadinessProfile {
    /// User UUID.
    pub user_id: String,
    /// Project UUID.
    pub project_id: String,
    /// User full name.
    pub user_name: String,
    /// User login email.
    pub user_email: String,
    /// User profile picture file UUID (`User.profilePictureId`).
    #[serde(default)]
    pub user_profile_picture_id: Option<String>,
    /// User preferred IANA timezone.
    pub timezone: Option<String>,
    /// Notification methods (already masked).
    pub methods: Vec<ReadinessMethodRecord>,
    /// Coverage grid cells.
    pub coverage: Vec<ReadinessCoverageCellRecord>,
    /// Teams the user belongs to in this project.
    pub team_ids: Vec<String>,
    /// Last time a setup reminder was sent to this user (for throttling).
    pub last_setup_reminder_sent_at: Option<DateTime<Utc>>,
}

/// What of a project, and of the server, On-Call Readiness answers turn on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectReadinessSettings {
    /// Whether pages with no matching rule fall back to verified methods
    /// (`NOT Project.disableOnCallNotificationFallback`).
    pub is_fallback_enabled: bool,
    /// Whether the project asks on-call responders for a verified phone method
    /// (`Project.requirePhoneMethodForOnCall`).
    pub require_phone_method_for_on_call: bool,
    /// Whether the project sends SMS (`Project.enableSmsNotifications`), calls, WhatsApp and
    /// Telegram messages: a method on a channel that is off reaches nobody.
    pub enable_sms_notifications: bool,
    pub enable_call_notifications: bool,
    pub enable_whatsapp_notifications: bool,
    pub enable_telegram_notifications: bool,
    /// Whether push notifications are off for the whole server
    /// (`GlobalConfig.disablePushNotifications`).
    pub is_push_turned_off_on_server: bool,
}

impl Default for ProjectReadinessSettings {
    fn default() -> Self {
        Self {
            is_fallback_enabled: true,
            require_phone_method_for_on_call: false,
            enable_sms_notifications: true,
            enable_call_notifications: true,
            enable_whatsapp_notifications: true,
            enable_telegram_notifications: true,
            is_push_turned_off_on_server: false,
        }
    }
}

/// Stored team metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamRecord {
    /// Team UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Team name.
    pub name: String,
    /// Accepted member user UUIDs.
    pub member_user_ids: Vec<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// Paging ladder step definition (`POST /paging-ladder/apply`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagingLadderStep {
    /// Delay in minutes from page start.
    pub start_after_minutes: u32,
    /// Notification method type (`"Push"`, `"SMS"`, `"Call"`, `"Email"`, etc.).
    pub method_type: String,
    /// Optional specific method row UUID.
    pub method_id: Option<String>,
}

/// Rich paging ladder step saved via `POST /paging-ladder/apply` or `apply-default`,
/// preserving push alert level and repeat cadence (`PagingLadder.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagingLadderSaveStep {
    /// Delay in minutes from page start (`notifyAfterMinutes`).
    pub start_after_minutes: u32,
    /// Notification channel (`"Push"`, `"SMS"`, `"Call"`, `"Email"`, etc.).
    pub method_type: String,
    /// Optional specific method row UUID (`None` means every usable method of `method_type`).
    pub method_id: Option<String>,
    /// Push notification level (`"Critical"` | `"Standard"`) for Push steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_notification_level: Option<String>,
    /// Repeat cadence in minutes for Push steps (`0` / `None` = no repeat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_every_minutes: Option<u32>,
}

impl PagingLadderSaveStep {
    /// Converts to the plain [`PagingLadderStep`] representation.
    pub fn to_plain(&self) -> PagingLadderStep {
        PagingLadderStep {
            start_after_minutes: self.start_after_minutes,
            method_type: self.method_type.clone(),
            method_id: self.method_id.clone(),
        }
    }
}

/// One customized grid card preserved by `POST /paging-ladder/apply` (`keepCards`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagingLadderKeepCard {
    /// Notification rule type (`"When incident on-call policy is executed"`, etc.).
    pub rule_type: String,
    /// Incident or alert severity UUID.
    pub severity_id: String,
}

impl From<PagingLadderStep> for PagingLadderSaveStep {
    fn from(step: PagingLadderStep) -> Self {
        Self {
            start_after_minutes: step.start_after_minutes,
            method_type: step.method_type,
            method_id: step.method_id,
            push_notification_level: None,
            repeat_every_minutes: None,
        }
    }
}

/// One rule that saving a ladder wrote, as the audit log is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PagingLadderRuleChange {
    /// A new rule.
    Created {
        /// Rule UUID.
        rule_id: String,
    },
    /// A rule changed in place.
    Updated {
        /// Rule UUID.
        rule_id: String,
        /// The columns it changed, as they were.
        before: Map<String, Value>,
        /// The same columns, as they are now.
        after: Map<String, Value>,
    },
    /// A rule that is gone.
    Deleted {
        /// Rule UUID.
        rule_id: String,
        /// Its row, as it was.
        rule: Map<String, Value>,
    },
}

/// Row counts answered by `POST /paging-ladder/apply` (`PagingLadderSaveResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagingLadderSaveResult {
    /// Number of new rule rows inserted.
    pub created_count: usize,
    /// Number of existing rule rows modified.
    pub updated_count: usize,
    /// Number of old rule rows removed.
    pub deleted_count: usize,
    /// Number of existing rule rows kept unchanged.
    pub unchanged_count: usize,
    /// Each rule that was written.
    #[serde(skip)]
    pub changes: Vec<PagingLadderRuleChange>,
}

impl PagingLadderSaveResult {
    /// Total rules changed (created + updated + deleted).
    pub fn changed_rule_count(&self) -> usize {
        self.created_count + self.updated_count + self.deleted_count
    }

    /// What happened to the rules as a whole (`"Create"`, `"Delete"` or `"Update"`); `None` where
    /// none changed.
    pub fn action(&self) -> Option<&'static str> {
        match (self.created_count, self.updated_count, self.deleted_count) {
            (0, 0, 0) => None,
            (_, 0, 0) => Some("Create"),
            (0, 0, _) => Some("Delete"),
            _ => Some("Update"),
        }
    }
}

/// Holiday calendar record (`HolidayCalendarAPI`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HolidayCalendarRecord {
    /// Calendar UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Display name.
    pub name: String,
    /// Optional external iCalendar URL.
    pub calendar_url: Option<String>,
    /// Host portion of URL (safe to expose).
    pub calendar_host: Option<String>,
    /// Stored holiday date ranges.
    pub holidays: Vec<HolidayDates>,
    /// Last successful read timestamp.
    pub last_read_at: Option<DateTime<Utc>>,
    /// When the last read of the link began: another can be asked for half a minute later.
    pub last_read_attempt_at: Option<DateTime<Utc>>,
    /// Last read error message.
    pub last_read_error: Option<String>,
    /// Last HTTP status from remote calendar link.
    pub last_read_http_status: Option<u16>,
    /// Scheduled next read timestamp.
    pub next_read_at: Option<DateTime<Utc>>,
}

/// How long a read of a holiday calendar's link has the calendar to itself: past it, a reader
/// that died lets another read it.
pub(crate) const HOLIDAY_CALENDAR_READ_LEASE: Duration = Duration::minutes(5);

/// How long after a read of a holiday calendar began it can be asked for again.
pub(crate) const HOLIDAY_CALENDAR_READ_COOLDOWN: Duration = Duration::seconds(30);

/// What a read of a holiday calendar's link came to.
#[derive(Debug, Clone)]
pub struct HolidayCalendarRead {
    /// When it ended.
    pub at: DateTime<Utc>,
    /// When the link is read again.
    pub next_read_at: DateTime<Utc>,
    /// The holidays the link gave, or why it could not be read.
    pub outcome: Result<Vec<HolidayDates>, CalendarReadFailure>,
}

impl HolidayCalendarRecord {
    /// Claims the calendar for a read that begins `at`; `None` where one began a moment ago.
    #[cfg(any(test, feature = "testing"))]
    pub(super) fn claim(&mut self, at: DateTime<Utc>) -> Option<Self> {
        let last = self.last_read_attempt_at;
        if last.is_some_and(|last| at - last < HOLIDAY_CALENDAR_READ_COOLDOWN) {
            return None;
        }
        self.last_read_attempt_at = Some(at);
        self.next_read_at = Some(at + HOLIDAY_CALENDAR_READ_LEASE);
        Some(self.clone())
    }

    /// Keeps what the read that claimed the calendar as `claimed` came to; `false` where the
    /// calendar has another link by now, or another read claimed it since.
    #[cfg(any(test, feature = "testing"))]
    pub(super) fn keep_read(&mut self, claimed: &Self, read: HolidayCalendarRead) -> bool {
        if self.calendar_url.is_none()
            || self.calendar_url != claimed.calendar_url
            || self.last_read_attempt_at != claimed.last_read_attempt_at
        {
            return false;
        }
        match read.outcome {
            Ok(holidays) => {
                self.holidays = holidays;
                self.last_read_at = Some(read.at);
                self.last_read_error = None;
                self.last_read_http_status = None;
            }
            Err(failure) => {
                self.last_read_error = Some(failure.error.as_str().to_string());
                self.last_read_http_status = failure.http_status;
            }
        }
        self.next_read_at = Some(read.next_read_at);
        true
    }
}

/// Fire drill history record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FireDrillRecord {
    /// Drill UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Monitor UUID.
    pub monitor_id: String,
    /// Failure event key rehearsed.
    pub event_key: String,
    /// The name its criteria had; empty when it was not kept.
    #[serde(default)]
    pub criteria_name: String,
    /// For the incident that an alert incident rule declares, how long its alert stays open
    /// first.
    #[serde(default)]
    pub declared_after_minutes: Option<i64>,
    /// User who started the drill.
    pub started_by_user_id: String,
    /// Start timestamp.
    pub started_at: DateTime<Utc>,
    /// Execution log IDs per policy.
    pub execution_log_ids: Vec<String>,
}

/// One method that a test page of a person goes to: by a rule of theirs, or picked by the
/// fallback (`OnCallTestPagePreviewMethod`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestPagePreviewRuleMethod {
    /// Canonical channel name (`"Push"`, `"Email"`, `"SMS"`, `"Call"`, etc.).
    pub channel: String,
    /// Where it goes: its address, number or name. Only the person themselves is shown it.
    pub address: String,
    /// Configured `notifyAfterMinutes` delay on the rule.
    pub notify_after_minutes: i32,
    /// Whether the underlying personal method is verified or usable unverified.
    pub is_verified: bool,
}

/// How a page of one kind and severity reaches one person, read for a test page's preview.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestPageUserPagingRules {
    /// Whether the person has at least one non-opt-out rule for the requested `(recordKind, severityId)`.
    pub has_rule: bool,
    /// Whether the person explicitly opted out for the requested `(recordKind, severityId)`.
    pub is_opted_out: bool,
    /// Methods matched by those rules, ordered by `(notifyAfterMinutes ASC, createdAt ASC)`.
    pub methods: Vec<TestPagePreviewRuleMethod>,
    /// What the fallback picks of their methods, for a page that no rule can send
    /// (`getFallbackRules`): nothing for somebody who opted out.
    pub fallback: Vec<TestPagePreviewRuleMethod>,
    /// The channels they have a method a page may use on, also the ones that the project has
    /// off: none for somebody who opted out.
    pub verified_channels: Vec<String>,
}

impl TestPageUserPagingRules {
    /// What a store that keeps no rules of its own, as tests have one, knows of a person: the
    /// coverage and the methods that their readiness has. A rule stands for every method.
    pub(crate) fn of_readiness(
        profile: &UserReadinessProfile,
        kind: TestedKind,
        severity_id: Option<&str>,
    ) -> Self {
        let mut cells: Vec<&ReadinessCoverageCellRecord> = profile
            .coverage
            .iter()
            .filter(|cell| {
                cell.rule_type.eq_ignore_ascii_case(kind.rule_type())
                    && severity_id.is_none_or(|severity| {
                        cell.severity_id
                            .as_deref()
                            .is_some_and(|id| id.eq_ignore_ascii_case(severity))
                    })
            })
            .collect();
        if cells.is_empty() && severity_id.is_none() {
            cells = profile.coverage.iter().collect();
        }
        let methods: Vec<TestPagePreviewRuleMethod> = profile
            .methods
            .iter()
            .map(|method| TestPagePreviewRuleMethod {
                channel: method.method_type.clone(),
                address: method.masked_identifier.clone(),
                notify_after_minutes: 0,
                is_verified: method.is_verified || method.is_usable_unverified,
            })
            .collect();
        let fallback: Vec<TestPagePreviewRuleMethod> = methods
            .iter()
            .filter(|method| method.is_verified)
            .cloned()
            .collect();
        let has_rule = cells.iter().any(|cell| cell.has_rule);
        Self {
            has_rule,
            is_opted_out: !cells.is_empty() && cells.iter().all(|cell| cell.is_opt_out),
            methods: if has_rule { methods } else { Vec::new() },
            verified_channels: fallback
                .iter()
                .map(|method| method.channel.clone())
                .collect(),
            fallback,
        }
    }
}
