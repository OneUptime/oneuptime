//! "Your on-call shift on Payments starts in 1 hour.": Node's `OnCallShiftReminderRunner`.
//!
//! [`run_shift_reminder_sweep`] is the five-minute sweep of `OnCallDutySchedule:SendShiftReminders`
//! (`runSweep`). It reads the lead times every person chose (`UserOnCallShiftReminder`), works
//! out the next `[now, now + longest lead + 30 min]` of every schedule they can hold a shift on
//! (their own layers, and the layers of the people they cover for), across every layer and
//! override ([`crate::policy_runs::shift_materializer`]), and reminds each person once for each
//! shift and lead whose "start minus lead" moment fell inside this sweep's window, through
//! their own notification settings ("Before user's on-call shift starts"): email, text, call,
//! push, WhatsApp and the chat channels.
//!
//! - The window runs from the last completed sweep (a watermark kept in Valkey, at most 30
//!   minutes back) to now: a late or skipped sweep is caught up by the next one, a long outage
//!   never floods, and nobody is reminded of a shift that already started.
//! - Each reminder goes out once, through a ledger (`UserOnCallShiftReminderLog`, unique per
//!   person, schedule, shift start, lead and kind): a row is claimed before the send and
//!   stamped after it. A send that fails gives its claim back so the next sweep sends it
//!   again; a claim left unstamped for 10 minutes belonged to a worker that stopped, and is
//!   claimed again.
//! - A sweep with a failure, or stopped by its deadline, holds the watermark where it was, so
//!   the next sweep covers the same window again: what was sent comes back "already sent".
//! - A schedule no policy pages from reminds nobody: it pages nobody.
//! - Each reminder names the policies that page its reader ([`shifts_to_remind_of`]). A policy with
//!   overrides of its own pages whom those put on call: whoever is away on all of them hears
//!   nothing, and whoever covers on one of them hears of that one.
//!
//! [`propagate_shift_config_change`] is what a change of who is on call tells besides the
//! roster (`propagateShiftConfigChange`): the schedules' shift version moves on, and
//! [`run_change_pass`] (`runChangePass`) sends one catch-up to whoever now holds a shift that
//! starts inside one of their leads and was never reminded of it, and one notice ("User's
//! upcoming on-call shift is reassigned") to whoever was reminded of a shift that is no longer
//! theirs, naming who covers it.

use crate::node_dates::clock_is_twelve_hour;
use crate::policy_runs::schedule_handoff::{cover_shift_link, join_names};
use crate::policy_runs::shift_materializer::{
    candidate_schedule_ids_for_users, materialize_for_schedules, people_in_project, Materialized,
    MaterializedSchedule, MaterializedShift, ShiftPerson, ShiftPolicy,
};
use crate::state::{DomainError, OnCallStore};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::CacheBackend;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::whatsapp_templates::{build_whatsapp_template_message, WhatsAppTemplateId};
use ou_runtime::app_metrics::notification::{count_shift_reminder, ShiftReminderOutcome};
use ou_runtime::job_failures::one_failed;
use ou_tz::Tz;
use ou_workers::notices_on_their_way;
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, UserWhatsAppPayload,
};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// The notification setting a reminder is sent under
/// (`NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS`).
pub const EVENT_BEFORE_SHIFT_STARTS: &str = "Before user's on-call shift starts";

/// Where the watermark of the last completed sweep is kept (Node's `GlobalCache` namespace
/// `OnCallShiftReminders`, key `watermark`).
pub const WATERMARK_KEY: &str = "OnCallShiftReminders-watermark";

/// How long the watermark is kept.
const WATERMARK_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
/// How far back a sweep reaches at most (`SHIFT_REMINDER_MAX_LOOKBACK_MINUTES`).
const MAX_LOOKBACK_MINUTES: i64 = 30;
/// An unstamped claim older than this belonged to a worker that stopped
/// (`SHIFT_REMINDER_RECLAIM_AFTER_MINUTES`).
const RECLAIM_AFTER_MINUTES: i64 = 10;
/// How far past the longest lead the shifts are worked out (`SHIFT_REMINDER_WINDOW_PADDING_MINUTES`).
pub(crate) const WINDOW_PADDING_MINUTES: i64 = 30;
/// How late a sweep may be and still say the lead ("starts in 1 hour") rather than what is
/// left (`SHIFT_REMINDER_LEAD_TEXT_TOLERANCE_MINUTES`).
pub(crate) const LEAD_TEXT_TOLERANCE_MINUTES: i64 = 5;

/// What one reminder ledger row is (`UserOnCallShiftReminderLogKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LedgerKind {
    /// A reminder a lead before the shift.
    Reminder,
    /// A late reminder, after a change gave somebody a shift inside one of their leads.
    CatchUp,
    /// A notice that a shift they were reminded of is no longer theirs.
    Reassigned,
}

impl LedgerKind {
    /// The kind as Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reminder => "reminder",
            Self::CatchUp => "catch-up",
            Self::Reassigned => "reassigned",
        }
    }

    fn from_value(value: &str) -> Option<Self> {
        [Self::Reminder, Self::CatchUp, Self::Reassigned]
            .into_iter()
            .find(|kind| kind.as_str() == value)
    }
}

/// A row of the ledger (`UserOnCallShiftReminderLog`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LedgerRow {
    pub(crate) id: Uuid,
    pub(crate) user_id: Uuid,
    pub(crate) schedule_id: Uuid,
    /// The shift's start, to the minute.
    pub(crate) shift_starts_at: DateTime<Utc>,
    pub(crate) minutes_before_shift: i32,
    pub(crate) kind: LedgerKind,
    pub(crate) claimed_at: DateTime<Utc>,
    pub(crate) sent_at: Option<DateTime<Utc>>,
}

impl LedgerRow {
    /// Whether this row is about `shift`. A schedule may change hands at any second, and the
    /// ledger keeps the minute.
    fn is_of(&self, shift: &MaterializedShift) -> bool {
        self.schedule_id == shift.schedule_id
            && self.shift_starts_at == truncate_to_minute(shift.start)
    }
}

/// The rows a pass read, and the ones it claimed since (`Ledger`).
#[derive(Debug, Default)]
pub(crate) struct Ledger {
    pub(crate) rows: Vec<LedgerRow>,
    /// Every row this pass knows: read, or claimed by it. A row for the same shift that is
    /// not among them was written by another pass meanwhile.
    pub(crate) known_ids: HashSet<Uuid>,
}

impl Ledger {
    pub(crate) fn new(rows: Vec<LedgerRow>) -> Self {
        let known_ids = rows.iter().map(|row| row.id).collect();
        Self { rows, known_ids }
    }

    pub(crate) fn find(&self, key: &ClaimKey) -> Option<&LedgerRow> {
        self.rows.iter().find(|row| {
            row.user_id == key.user_id
                && row.schedule_id == key.schedule_id
                && row.shift_starts_at == key.shift_starts_at
                && row.minutes_before_shift == key.minutes_before_shift
                && row.kind == key.kind
        })
    }

    pub(crate) fn forget(&mut self, id: Uuid) {
        self.rows.retain(|row| row.id != id);
    }
}

/// What a ledger row is unique by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClaimKey {
    pub(crate) user_id: Uuid,
    pub(crate) schedule_id: Uuid,
    pub(crate) shift_starts_at: DateTime<Utc>,
    pub(crate) minutes_before_shift: i32,
    pub(crate) kind: LedgerKind,
}

/// How a claim went (`ClaimResult.outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Claim {
    /// This pass holds a new row.
    Claimed(Uuid),
    /// This pass holds a row a stopped worker left.
    Reclaimed(Uuid),
    /// It went out already.
    AlreadySent,
    /// Another worker holds it.
    InFlight,
    /// Another worker wrote it first.
    Collision,
}

/// What the sweep and the change pass need.
pub struct ShiftReminderDeps<'a> {
    /// The database.
    pub pool: &'a PgPool,
    /// The on-call store, for the schedules' layers and overrides.
    pub oncall_store: &'a dyn OnCallStore,
    /// How a person is told, through their notification settings.
    pub notifications: &'a UserNotificationService,
    /// The server's address (`https://host`), for the links the messages carry.
    pub public_base_url: &'a str,
    /// Where the sweep's watermark is kept (Valkey).
    pub cache: Option<&'a dyn CacheBackend>,
}

impl std::fmt::Debug for ShiftReminderDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShiftReminderDeps")
            .field("public_base_url", &self.public_base_url)
            .finish_non_exhaustive()
    }
}

/// What one sweep did (`ShiftReminderSweepStats`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SweepStats {
    /// Projects with somebody who chose a reminder.
    pub projects: u64,
    /// Reminders sent.
    pub sent: u64,
    /// Reminders not sent because the shift started already.
    pub skipped_late: u64,
    /// Reminders sent before (or covered by a catch-up).
    pub skipped_already_sent: u64,
    /// Reminders another worker is sending.
    pub skipped_in_flight: u64,
    /// Reminders not sent because no policy pages the schedule.
    pub skipped_no_policy: u64,
    /// Reminders another worker claimed first.
    pub claim_collisions: u64,
    /// Sends that failed, given back for the next sweep.
    pub send_failures: u64,
    /// Projects or people whose sweep failed.
    pub errors: u64,
    /// Whether the deadline stopped the sweep before its last project.
    pub stopped_at_deadline: bool,
    /// Where the watermark was left.
    pub watermark_written_at: Option<DateTime<Utc>>,
}

fn db_err(err: sqlx::Error) -> DomainError {
    DomainError::Internal(err.to_string())
}

/// `date`, to the minute (`UserOnCallShiftReminderLogService.truncateToMinute`).
pub(crate) fn truncate_to_minute(date: DateTime<Utc>) -> DateTime<Utc> {
    let ms = date.timestamp_millis().div_euclid(60_000) * 60_000;
    DateTime::from_timestamp_millis(ms).unwrap_or(date)
}

/// The start of this sweep's window: the last completed sweep, but never more than 30
/// minutes ago, and never after `now` (`computeLookbackFrom`).
pub fn compute_lookback_from(
    now: DateTime<Utc>,
    watermark: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    let floor = now - Duration::minutes(MAX_LOOKBACK_MINUTES);
    match watermark {
        None => floor,
        Some(watermark) => floor.max(watermark.min(now)),
    }
}

/// Whether a shift starting at `start` is due for `lead` in the window `(lookback_from + lead,
/// now + lead]` (`isDue`).
pub fn is_due(
    start: DateTime<Utc>,
    lead: i32,
    now: DateTime<Utc>,
    lookback_from: DateTime<Utc>,
) -> bool {
    let lead = Duration::minutes(i64::from(lead));
    start > lookback_from + lead && start <= now + lead
}

/// "1 hour", "1 hour 30 minutes", "2 weeks", "15 minutes" (`describeMinutes`).
pub fn describe_minutes(minutes: f64) -> String {
    let whole = minutes.round();
    if whole <= 0.0 || !whole.is_finite() {
        return "less than a minute".to_string();
    }
    #[allow(clippy::cast_possible_truncation)]
    let mut remaining = whole as i64;
    let mut parts: Vec<String> = Vec::new();
    for (name, size) in [
        ("week", 7 * 24 * 60),
        ("day", 24 * 60),
        ("hour", 60),
        ("minute", 1),
    ] {
        let count = remaining / size;
        if count > 0 {
            parts.push(format!(
                "{count} {name}{}",
                if count == 1 { "" } else { "s" }
            ));
            remaining -= count * size;
        }
    }
    parts.truncate(2);
    parts.join(" ")
}

fn minutes_between(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let ms = (to - from).num_milliseconds() as f64;
    ms / 60_000.0
}

/// The "starts in ..." of a reminder: the lead, when the sweep is at most one tick behind it,
/// what is really left otherwise (`describeRemaining`).
pub fn describe_remaining(lead: i32, start: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let remaining = minutes_between(now, start);
    let lead_minutes = f64::from(lead);
    #[allow(clippy::cast_precision_loss)]
    let tolerance = LEAD_TEXT_TOLERANCE_MINUTES as f64;
    if remaining <= lead_minutes && lead_minutes - remaining <= tolerance {
        return describe_minutes(lead_minutes);
    }
    describe_minutes(remaining)
}

/// The zone a person reads a reminder in: theirs, else the schedule's, else UTC, by its own name
/// (`resolveTimezone`).
pub fn resolve_timezone(user_timezone: Option<&str>, schedule_timezone: Option<&str>) -> String {
    [user_timezone, schedule_timezone]
        .into_iter()
        .flatten()
        .find_map(|zone| zone.parse::<Tz>().ok())
        .map_or("UTC", Tz::name)
        .to_string()
}

/// "Thu 3 Sep 18:00 Europe/Berlin", or "Thu 3 Sep 6:00 PM Europe/Berlin" on a 12-hour clock
/// (`formatInstant`).
pub fn format_instant(date: DateTime<Utc>, timezone: &str, twelve_hour: bool) -> String {
    let zone: Tz = timezone.parse().unwrap_or(ou_tz::UTC);
    let local = date.with_timezone(&zone);
    let text = if twelve_hour {
        local.format("%a %-d %b %-I:%M %p")
    } else {
        local.format("%a %-d %b %H:%M")
    };
    format!("{text} {timezone}")
}

/// The distinct policies' names, in name order, joined with ", " (`describePolicyNames`).
pub fn describe_policy_names(policies: &[ShiftPolicy]) -> String {
    let mut seen = HashSet::new();
    let mut distinct: Vec<&ShiftPolicy> = policies
        .iter()
        .filter(|policy| seen.insert(policy.policy_id))
        .collect();
    distinct.sort_by(|a, b| a.policy_name.cmp(&b.policy_name));
    distinct
        .iter()
        .map(|policy| policy.policy_name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The schedule on the Dashboard (`OnCallCalendarFeedUtil.getScheduleUrl`).
pub fn schedule_link(public_base_url: &str, project_id: Uuid, schedule_id: Uuid) -> String {
    format!(
        "{}/dashboard/{project_id}/on-call-duty/schedules/{schedule_id}",
        public_base_url.trim_end_matches('/')
    )
}

/// The words of one reminder or notice (`ShiftReminderMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShiftReminderMessage {
    /// The email's subject.
    pub subject: String,
    /// What the call says.
    pub text: String,
    /// What the text message says.
    pub sms_text: String,
    /// The push notification's title.
    pub push_title: String,
    /// The push notification's body.
    pub push_body: String,
    /// The email template's variables.
    pub vars: Vec<(&'static str, String)>,
    /// The email template.
    pub template: &'static str,
    /// The notification setting it is sent under.
    pub event_type: &'static str,
}

impl ShiftReminderMessage {
    fn var(&self, name: &str) -> &str {
        self.vars
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
            .unwrap_or_default()
    }
}

/// Who the person on a shift covers for, when somebody else was on the rotation.
fn covering_for(shift: &MaterializedShift) -> Option<&str> {
    shift
        .override_of
        .as_ref()
        .filter(|cover| !cover.original_user_id.eq_ignore_ascii_case(&shift.user_id))
        .map(|cover| cover.original_user_name.as_str())
}

/// How a reader reads a moment: their zone and their clock.
#[derive(Debug, Clone)]
pub(crate) struct Reader {
    pub(crate) timezone: String,
    pub(crate) twelve_hour: bool,
}

impl Reader {
    /// `person`'s zone, else `schedule_timezone`'s, on the clock they chose (24-hour else).
    pub(crate) fn of(person: Option<&ShiftPerson>, schedule_timezone: Option<&str>) -> Self {
        Self {
            timezone: resolve_timezone(
                person.and_then(|person| person.timezone.as_deref()),
                schedule_timezone,
            ),
            twelve_hour: person
                .and_then(|person| person.clock_format.as_deref())
                .and_then(clock_is_twelve_hour)
                .unwrap_or(false),
        }
    }

    pub(crate) fn instant(&self, date: DateTime<Utc>) -> String {
        format_instant(date, &self.timezone, self.twelve_hour)
    }
}

/// The words of a shift's reminder, or of its catch-up (`buildReminderMessage`,
/// `buildCatchUpMessage`): `lead` for a reminder, `None` for a catch-up.
pub(crate) fn shift_message(
    shift: &MaterializedShift,
    lead: Option<i32>,
    now: DateTime<Utc>,
    reader: &Reader,
    public_base_url: &str,
) -> ShiftReminderMessage {
    let when = reader.instant(shift.start);
    let ends = reader.instant(shift.end);
    let remaining = match lead {
        Some(lead) => describe_remaining(lead, shift.start, now),
        None => describe_minutes(minutes_between(now, shift.start)),
    };
    let policy_names = describe_policy_names(&shift.policies);
    let covering = covering_for(shift);
    let covering_clause = covering
        .map(|name| format!(" (you are covering for {name})"))
        .unwrap_or_default();
    let (opening, email_opening, subject) = match lead {
        Some(_) => (
            "Your on-call shift",
            "Your on-call shift",
            format!("On-call in {remaining}: {}", shift.schedule_name),
        ),
        None => (
            "Heads up: your on-call shift",
            "Heads up: your on-call shift",
            format!("Heads up: on-call in {remaining}: {}", shift.schedule_name),
        ),
    };
    let sentence = format!(
        "{opening} on {} for {policy_names} starts in {remaining} ({when}){covering_clause}.",
        shift.schedule_name
    );
    let description = format!(
        "{email_opening} on {} starts in {remaining} ({when}){covering_clause}.",
        shift.schedule_name
    );
    let view_link = schedule_link(public_base_url, shift.project_id, shift.schedule_id);
    // Overrides do not chain: only a person's own shift gets a Get Cover link.
    let get_cover_link = if covering.is_none() && shift.end > shift.start {
        cover_shift_link(
            public_base_url,
            shift.project_id,
            shift.schedule_id,
            Some(shift.start),
            Some(shift.end),
        )
    } else {
        String::new()
    };
    let lead_text = match lead {
        Some(lead) => describe_minutes(f64::from(lead)),
        None => remaining.clone(),
    };
    let push_body = match lead {
        Some(_) => format!(
            "Your on-call shift on {} starts in {remaining} ({when}).",
            shift.schedule_name
        ),
        None => format!(
            "Your on-call shift on {} starts in {remaining} ({when}){covering_clause}.",
            shift.schedule_name
        ),
    };
    ShiftReminderMessage {
        subject,
        text: format!(
            "This is a message from OneUptime. {sentence} To change these reminders go to User Settings in the OneUptime Dashboard."
        ),
        sms_text: build_notification_sms(&sentence),
        push_title: "On-call shift reminder".to_string(),
        push_body,
        vars: vec![
            ("scheduleName", shift.schedule_name.clone()),
            ("policyNames", policy_names),
            ("leadText", lead_text),
            ("remainingText", remaining),
            ("startsAt", when),
            ("endsAt", ends),
            ("timezone", reader.timezone.clone()),
            ("description", description),
            ("coveringFor", covering.unwrap_or_default().to_string()),
            ("scheduleViewLink", view_link),
            ("getCoverLink", get_cover_link),
        ],
        template: "UserOnCallShiftReminder.hbs",
        event_type: EVENT_BEFORE_SHIFT_STARTS,
    }
}

/// The request that tells `user_id` `message` through their notification settings
/// (`deliver`): the first policy's first rule is the one its logs name.
pub(crate) fn notification_request(
    project_id: Uuid,
    user_id: Uuid,
    schedule_id: Uuid,
    policies: &[ShiftPolicy],
    message: &ShiftReminderMessage,
) -> SendUserNotificationRequest {
    let mut vars = Map::new();
    for (name, value) in &message.vars {
        vars.insert((*name).to_string(), Value::String(value.clone()));
    }
    let view_link = message.var("scheduleViewLink").to_string();
    // A reminder goes out on WhatsApp through the approved "you are next on-call" template;
    // a reassignment, which no approved template says, not at all (`buildWhatsAppMessage`).
    let whatsapp = (message.event_type == EVENT_BEFORE_SHIFT_STARTS).then(|| {
        let built = build_whatsapp_template_message(
            WhatsAppTemplateId::OnCallUserIsNextNotification,
            [
                (
                    "on_call_policy_name",
                    message.var("policyNames").to_string(),
                ),
                ("schedule_name", message.var("scheduleName").to_string()),
                ("schedule_link", view_link.clone()),
            ],
        );
        UserWhatsAppPayload {
            template_key: built.template_key,
            body_template: built.body_template,
            var_order: built.ordered_param_names,
            vars: built.variables,
            preview_text: built.preview_text,
        }
    });
    let first = policies.first();
    SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: message.event_type.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: message.subject.clone(),
            // A schedule's name is a person's text: never read as template syntax.
            is_subject_literal: true,
            template_type: Some(message.template.to_string()),
            vars,
            body: None,
            language: None,
        },
        sms_message: message.sms_text.clone(),
        call_message: format!("{} Good bye.", message.text),
        push_title: message.push_title.clone(),
        push_body: message.push_body.clone(),
        push_url: (!view_link.is_empty()).then_some(view_link),
        whatsapp,
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            on_call_duty_policy_id: first.map(|policy| policy.policy_id),
            on_call_duty_policy_escalation_rule_id: first.and_then(|policy| policy.rule_id),
            on_call_duty_policy_schedule_id: Some(schedule_id),
            ..NotificationAbout::default()
        },
    }
}

/// The ledger rows of `project_id` for shifts from `from` on, of `user_ids` and `schedule_ids`
/// when given (`loadLedgerRows`). A shift that starts later in the minute of `from` is kept
/// under that minute, so it is read too.
pub(crate) async fn load_ledger_rows(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: Option<&[Uuid]>,
    schedule_ids: Option<&[Uuid]>,
    from: DateTime<Utc>,
) -> Result<Vec<LedgerRow>, DomainError> {
    if user_ids.is_some_and(<[Uuid]>::is_empty) || schedule_ids.is_some_and(<[Uuid]>::is_empty) {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "userId", "onCallDutyPolicyScheduleId", "shiftStartsAt",
                  "minutesBeforeShift", "kind", "claimedAt", "sentAt"
           FROM "UserOnCallShiftReminderLog"
           WHERE "projectId" = $1 AND "shiftStartsAt" >= $2 AND "deletedAt" IS NULL
             AND ($3::uuid[] IS NULL OR "userId" = ANY($3))
             AND ($4::uuid[] IS NULL OR "onCallDutyPolicyScheduleId" = ANY($4))"#,
    )
    .bind(project_id)
    .bind(truncate_to_minute(from))
    .bind(user_ids)
    .bind(schedule_ids)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut ledger = Vec::with_capacity(rows.len());
    for row in rows {
        let kind: String = row.try_get("kind").map_err(db_err)?;
        let Some(kind) = LedgerKind::from_value(&kind) else {
            continue;
        };
        let shift_starts_at: DateTime<Utc> = row.try_get("shiftStartsAt").map_err(db_err)?;
        ledger.push(LedgerRow {
            id: row.try_get("_id").map_err(db_err)?,
            user_id: row.try_get("userId").map_err(db_err)?,
            schedule_id: row.try_get("onCallDutyPolicyScheduleId").map_err(db_err)?,
            shift_starts_at: truncate_to_minute(shift_starts_at),
            minutes_before_shift: row
                .try_get::<Option<i32>, _>("minutesBeforeShift")
                .map_err(db_err)?
                .unwrap_or(0),
            kind,
            claimed_at: row
                .try_get::<Option<DateTime<Utc>>, _>("claimedAt")
                .map_err(db_err)?
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
            sent_at: row.try_get("sentAt").map_err(db_err)?,
        });
    }
    Ok(ledger)
}

/// Claims the ledger row of `key` (`claim`): a new row, unstamped; or the row a stopped worker
/// left, by a conditional update only one worker wins.
pub(crate) async fn claim(
    pool: &PgPool,
    project_id: Uuid,
    key: ClaimKey,
    ledger: &mut Ledger,
    now: DateTime<Utc>,
) -> Result<Claim, DomainError> {
    if let Some(existing) = ledger.find(&key).cloned() {
        if existing.sent_at.is_some() {
            return Ok(Claim::AlreadySent);
        }
        let reclaim_before = now - Duration::minutes(RECLAIM_AFTER_MINUTES);
        if existing.claimed_at > reclaim_before {
            return Ok(Claim::InFlight);
        }
        let updated = sqlx::query(
            r#"UPDATE "UserOnCallShiftReminderLog" SET "claimedAt" = $2, "updatedAt" = $2
               WHERE "_id" = $1 AND "sentAt" IS NULL AND "claimedAt" <= $3"#,
        )
        .bind(existing.id)
        .bind(now)
        .bind(reclaim_before)
        .execute(pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if updated != 1 {
            return Ok(Claim::InFlight);
        }
        if let Some(row) = ledger.rows.iter_mut().find(|row| row.id == existing.id) {
            row.claimed_at = now;
        }
        return Ok(Claim::Reclaimed(existing.id));
    }
    let id = Uuid::now_v7();
    let inserted: Option<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "UserOnCallShiftReminderLog"
               ("_id", "version", "projectId", "userId", "onCallDutyPolicyScheduleId",
                "shiftStartsAt", "minutesBeforeShift", "kind", "claimedAt", "sentAt",
                "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, NULL, 'System', $8, $8)
           ON CONFLICT DO NOTHING
           RETURNING "_id""#,
    )
    .bind(id)
    .bind(project_id)
    .bind(key.user_id)
    .bind(key.schedule_id)
    .bind(key.shift_starts_at)
    .bind(key.minutes_before_shift)
    .bind(key.kind.as_str())
    .bind(now)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    if inserted.is_none() {
        return Ok(Claim::Collision);
    }
    ledger.rows.push(LedgerRow {
        id,
        user_id: key.user_id,
        schedule_id: key.schedule_id,
        shift_starts_at: key.shift_starts_at,
        minutes_before_shift: key.minutes_before_shift,
        kind: key.kind,
        claimed_at: now,
        sent_at: None,
    });
    ledger.known_ids.insert(id);
    Ok(Claim::Claimed(id))
}

/// Deletes a claim (`deleteLedgerRow`), as Node does: the row goes.
pub(crate) async fn delete_ledger_row(pool: &PgPool, id: Uuid) -> Result<(), DomainError> {
    sqlx::query(r#"DELETE FROM "UserOnCallShiftReminderLog" WHERE "_id" = $1"#)
        .bind(id)
        .execute(pool)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Gives a claim back and forgets it, best-effort (`releaseClaim`).
async fn release_claim(pool: &PgPool, id: Uuid, ledger: &mut Ledger) {
    if let Err(err) = delete_ledger_row(pool, id).await {
        tracing::error!(claim_id = %id, error = %err, "Could not release a shift reminder claim; it can be claimed again after 10 minutes");
    }
    ledger.forget(id);
}

/// Whether another pass, deciding from its own snapshot at the same moment, already notifies
/// the person of the same shift (`yieldToConcurrentSibling`): its reminder or catch-up row
/// that this pass did not read or write. The older claim wins - ties by id - and the loser
/// gives its claim back and says nothing. A failed read never holds a reminder back.
pub(crate) async fn yield_to_concurrent_sibling(
    pool: &PgPool,
    project_id: Uuid,
    key: &ClaimKey,
    claim_id: Uuid,
    claimed_at: DateTime<Utc>,
    ledger: &mut Ledger,
) -> bool {
    let rows = match load_ledger_rows(
        pool,
        project_id,
        Some(&[key.user_id]),
        Some(&[key.schedule_id]),
        key.shift_starts_at,
    )
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(claim_id = %claim_id, error = %err, "Could not read the shift reminder ledger again after claiming; sending anyway");
            return false;
        }
    };
    let mine = claim_id.to_string();
    let winner = rows.iter().any(|row| {
        let id = row.id.to_string();
        if row.id == claim_id
            || ledger.known_ids.contains(&row.id)
            || row.shift_starts_at != key.shift_starts_at
            || !matches!(row.kind, LedgerKind::Reminder | LedgerKind::CatchUp)
        {
            return false;
        }
        row.claimed_at < claimed_at || (row.claimed_at == claimed_at && id < mine)
    });
    if winner {
        release_claim(pool, claim_id, ledger).await;
    }
    winner
}

/// Hands `message` to every method of `user_id`'s notification settings and stamps the claim
/// (`deliver`): no run that is cut off does one without the other. When the settings cannot be
/// read the claim is given back, so the next sweep sends it. Whether it was handed over.
pub(crate) async fn deliver(
    deps: &ShiftReminderDeps<'_>,
    claim_id: Uuid,
    project_id: Uuid,
    user_id: Uuid,
    schedule_id: Uuid,
    policies: &[ShiftPolicy],
    message: &ShiftReminderMessage,
) -> bool {
    let request = notification_request(project_id, user_id, schedule_id, policies, message);
    let delivering = hand_over(
        deps.pool.clone(),
        deps.notifications.clone(),
        claim_id,
        request,
    );
    notices_on_their_way::to_its_end(delivering)
        .await
        .unwrap_or(false)
}

async fn hand_over(
    pool: PgPool,
    notifications: UserNotificationService,
    claim_id: Uuid,
    request: SendUserNotificationRequest,
) -> bool {
    let (project_id, user_id) = (request.project_id, request.user_id);
    let event_type = request.event_type.as_str();
    match notifications.start_user_notification(&request).await {
        Ok(notice) => {
            if !notice.setting_found() {
                count_shift_reminder(ShiftReminderOutcome::MissingSettings);
                tracing::warn!(
                    user_id = %user_id,
                    project_id = %project_id,
                    event_type,
                    "This person has no notification setting for this event, so nothing is delivered; have them save their notification settings again"
                );
            }
        }
        Err(err) => {
            tracing::error!(user_id = %user_id, event_type, error = %err, "Sending an on-call shift message failed; giving its claim back so the next sweep sends it");
            if let Err(err) = delete_ledger_row(&pool, claim_id).await {
                tracing::error!(claim_id = %claim_id, error = %err, "Could not release a shift reminder claim; it can be claimed again after 10 minutes");
            }
            return false;
        }
    }
    // The message is out: a failed stamp is logged, not thrown.
    if let Err(err) = sqlx::query(
        r#"UPDATE "UserOnCallShiftReminderLog" SET "sentAt" = $2, "updatedAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(claim_id)
    .bind(Utc::now())
    .execute(&pool)
    .await
    {
        tracing::error!(claim_id = %claim_id, error = %err, "An on-call shift message was delivered, but its claim could not be stamped as sent");
    }
    true
}

/// One person's lead times in one project, longest first (`UserReminderPlan`).
#[derive(Debug, Clone)]
pub(crate) struct UserPlan {
    pub(crate) user_id: Uuid,
    pub(crate) leads: Vec<i32>,
}

/// The people of one project who chose reminders (`ProjectReminderPlan`).
#[derive(Debug, Clone)]
pub(crate) struct ProjectPlan {
    pub(crate) project_id: Uuid,
    pub(crate) users: Vec<UserPlan>,
    pub(crate) max_lead: i32,
}

/// The plans of every project, in the order their reminders were read
/// (`buildProjectPlans`): a lead that is not a positive number is left out.
pub(crate) fn build_project_plans(reminders: &[(Uuid, Uuid, Option<f64>)]) -> Vec<ProjectPlan> {
    let mut plans: Vec<ProjectPlan> = Vec::new();
    for (project_id, user_id, minutes) in reminders {
        let Some(minutes) = minutes.filter(|minutes| minutes.is_finite() && *minutes > 0.0) else {
            continue;
        };
        #[allow(clippy::cast_possible_truncation)]
        let lead = minutes.round().min(f64::from(i32::MAX)) as i32;
        let index = match plans.iter().position(|plan| plan.project_id == *project_id) {
            Some(index) => index,
            None => {
                plans.push(ProjectPlan {
                    project_id: *project_id,
                    users: Vec::new(),
                    max_lead: 0,
                });
                plans.len() - 1
            }
        };
        let Some(plan) = plans.get_mut(index) else {
            continue;
        };
        let user_index = match plan.users.iter().position(|user| user.user_id == *user_id) {
            Some(user_index) => user_index,
            None => {
                plan.users.push(UserPlan {
                    user_id: *user_id,
                    leads: Vec::new(),
                });
                plan.users.len() - 1
            }
        };
        if let Some(user) = plan.users.get_mut(user_index) {
            if !user.leads.contains(&lead) {
                user.leads.push(lead);
                user.leads.sort_by(|a, b| b.cmp(a));
            }
        }
        plan.max_lead = plan.max_lead.max(lead);
    }
    plans
}

async fn read_watermark(cache: Option<&dyn CacheBackend>) -> Option<DateTime<Utc>> {
    let cache = cache?;
    match cache.get(WATERMARK_KEY).await {
        Ok(Some(value)) => DateTime::parse_from_rfc3339(value.trim())
            .ok()
            .map(|date| date.with_timezone(&Utc)),
        Ok(None) => None,
        Err(err) => {
            tracing::warn!(error = %err, "Could not read the shift reminders' watermark; looking 30 minutes back");
            None
        }
    }
}

async fn write_watermark(cache: Option<&dyn CacheBackend>, at: DateTime<Utc>) {
    let Some(cache) = cache else {
        return;
    };
    if let Err(err) = cache
        .set(
            WATERMARK_KEY,
            at.to_rfc3339_opts(SecondsFormat::Millis, true),
            WATERMARK_TTL,
        )
        .await
    {
        tracing::warn!(error = %err, "Could not write the shift reminders' watermark; the next sweep looks 30 minutes back");
    }
}

/// Runs `OnCallDutySchedule:SendShiftReminders` once (Node's `runSweep`): every reminder due in
/// `(lookback_from + lead, now + lead]`, claimed and sent once. A project or person whose
/// sweep fails is logged and the others go on; the watermark then stays where it was, as it
/// does when `has_passed` stops the sweep between two projects.
pub async fn run_shift_reminder_sweep(
    deps: &ShiftReminderDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<SweepStats, DomainError> {
    let watermark = read_watermark(deps.cache).await;
    let lookback_from = compute_lookback_from(now, watermark);
    let mut stats = SweepStats::default();

    let reminders: Vec<(Uuid, Uuid, Option<f64>)> = sqlx::query_as(
        r#"SELECT "projectId", "userId", "minutesBeforeShift"::double precision
           FROM "UserOnCallShiftReminder"
           WHERE "deletedAt" IS NULL AND "projectId" IS NOT NULL AND "userId" IS NOT NULL
           ORDER BY "_id" ASC"#,
    )
    .fetch_all(deps.pool)
    .await
    .map_err(db_err)?;
    let plans = build_project_plans(&reminders);
    stats.projects = u64::try_from(plans.len()).unwrap_or(u64::MAX);

    for plan in &plans {
        // Between projects, never inside one.
        if has_passed() {
            stats.stopped_at_deadline = true;
            break;
        }
        if let Err(err) = sweep_project(deps, plan, now, lookback_from, &mut stats).await {
            stats.errors = stats.errors.saturating_add(1);
            tracing::error!(project_id = %plan.project_id, error = %err, "OnCallDutySchedule:SendShiftReminders: failed to sweep a project");
            one_failed("projects", &err);
        }
    }

    let written_at = if stats.errors > 0 || stats.stopped_at_deadline {
        tracing::warn!(lookback_from = %lookback_from, "OnCallDutySchedule:SendShiftReminders: holding the watermark so the next sweep covers this window again");
        lookback_from
    } else {
        now
    };
    write_watermark(deps.cache, written_at).await;
    stats.watermark_written_at = Some(written_at);
    Ok(stats)
}

async fn sweep_project(
    deps: &ShiftReminderDeps<'_>,
    plan: &ProjectPlan,
    now: DateTime<Utc>,
    lookback_from: DateTime<Utc>,
    stats: &mut SweepStats,
) -> Result<(), DomainError> {
    let window_end = now + Duration::minutes(i64::from(plan.max_lead) + WINDOW_PADDING_MINUTES);
    let user_ids: Vec<Uuid> = plan.users.iter().map(|user| user.user_id).collect();
    let candidates =
        candidate_schedule_ids_for_users(deps.pool, plan.project_id, &user_ids, now, window_end)
            .await?;
    let mut schedule_ids: Vec<Uuid> = Vec::new();
    for user_id in &user_ids {
        for schedule_id in candidates.get(user_id).into_iter().flatten() {
            if !schedule_ids.contains(schedule_id) {
                schedule_ids.push(*schedule_id);
            }
        }
    }
    if schedule_ids.is_empty() {
        return Ok(());
    }
    let materialized =
        materialize_for_schedules(deps.pool, deps.oncall_store, &schedule_ids, now, window_end)
            .await?;
    for schedule in materialized.schedules.iter().filter(|s| s.truncated) {
        tracing::warn!(schedule_id = %schedule.schedule_id, "OnCallDutySchedule:SendShiftReminders: a schedule hit the simulation cap; its reminders may be incomplete this sweep");
    }
    let mut ledger = Ledger::new(
        load_ledger_rows(deps.pool, plan.project_id, Some(&user_ids), None, now).await?,
    );
    let shifts = shifts_to_remind_of(&materialized);
    let mut sweep = ShiftSweepContext {
        project_id: plan.project_id,
        shifts: &shifts,
        people: &materialized.people,
        now,
        lookback_from,
        ledger: &mut ledger,
        stats,
    };
    for user in &plan.users {
        if let Err(err) = sweep_user(deps, user, &mut sweep).await {
            sweep.stats.errors = sweep.stats.errors.saturating_add(1);
            tracing::error!(project_id = %plan.project_id, user_id = %user.user_id, error = %err, "OnCallDutySchedule:SendShiftReminders: failed to remind a person");
            one_failed("people", &err);
        }
    }
    Ok(())
}

struct ShiftSweepContext<'a> {
    project_id: Uuid,
    shifts: &'a [MaterializedShift],
    people: &'a HashMap<String, ShiftPerson>,
    now: DateTime<Utc>,
    lookback_from: DateTime<Utc>,
    ledger: &'a mut Ledger,
    stats: &'a mut SweepStats,
}

async fn sweep_user(
    deps: &ShiftReminderDeps<'_>,
    user: &UserPlan,
    ctx: &mut ShiftSweepContext<'_>,
) -> Result<(), DomainError> {
    let user_key = user.user_id.to_string();
    let shifts = ctx.shifts;
    for shift in shifts.iter().filter(|shift| shift.user_id == user_key) {
        for lead in &user.leads {
            if !is_due(shift.start, *lead, ctx.now, ctx.lookback_from) {
                continue;
            }
            // Never "starts in 15 minutes" after it started.
            if shift.start <= ctx.now {
                ctx.stats.skipped_late = ctx.stats.skipped_late.saturating_add(1);
                count_shift_reminder(ShiftReminderOutcome::SkippedLate);
                continue;
            }
            // A schedule no policy pages from pages nobody.
            if shift.policies.is_empty() {
                ctx.stats.skipped_no_policy = ctx.stats.skipped_no_policy.saturating_add(1);
                count_shift_reminder(ShiftReminderOutcome::SkippedNoPolicy);
                continue;
            }
            send_regular_reminder(deps, user.user_id, shift, *lead, ctx).await?;
        }
    }
    Ok(())
}

async fn send_regular_reminder(
    deps: &ShiftReminderDeps<'_>,
    user_id: Uuid,
    shift: &MaterializedShift,
    lead: i32,
    ctx: &mut ShiftSweepContext<'_>,
) -> Result<(), DomainError> {
    let ShiftSweepContext {
        project_id,
        people,
        now,
        ledger,
        stats,
        ..
    } = ctx;
    let project_id = *project_id;
    let people = *people;
    let now = *now;
    let shift_starts_at = truncate_to_minute(shift.start);
    // A catch-up claimed at or after this lead's moment (less the tolerance) already was
    // this lead's reminder.
    let covered_from =
        shift_starts_at - Duration::minutes(i64::from(lead) + LEAD_TEXT_TOLERANCE_MINUTES);
    let covered_by_catch_up = ledger.rows.iter().any(|row| {
        row.kind == LedgerKind::CatchUp
            && row.user_id == user_id
            && row.schedule_id == shift.schedule_id
            && row.shift_starts_at == shift_starts_at
            && row.claimed_at >= covered_from
    });
    if covered_by_catch_up {
        stats.skipped_already_sent = stats.skipped_already_sent.saturating_add(1);
        count_shift_reminder(ShiftReminderOutcome::SkippedAlreadySent);
        return Ok(());
    }
    let key = ClaimKey {
        user_id,
        schedule_id: shift.schedule_id,
        shift_starts_at,
        minutes_before_shift: lead,
        kind: LedgerKind::Reminder,
    };
    let claim_id = match claim(deps.pool, project_id, key, ledger, now).await? {
        Claim::Claimed(id) => id,
        // A claim a stopped worker left, taken over (`reclaimed`).
        Claim::Reclaimed(id) => {
            count_shift_reminder(ShiftReminderOutcome::ClaimRetry);
            id
        }
        Claim::AlreadySent => {
            stats.skipped_already_sent = stats.skipped_already_sent.saturating_add(1);
            count_shift_reminder(ShiftReminderOutcome::SkippedAlreadySent);
            return Ok(());
        }
        Claim::InFlight => {
            stats.skipped_in_flight = stats.skipped_in_flight.saturating_add(1);
            count_shift_reminder(ShiftReminderOutcome::SkippedInFlight);
            return Ok(());
        }
        Claim::Collision => {
            stats.claim_collisions = stats.claim_collisions.saturating_add(1);
            count_shift_reminder(ShiftReminderOutcome::ClaimCollision);
            return Ok(());
        }
    };
    if yield_to_concurrent_sibling(deps.pool, project_id, &key, claim_id, now, ledger).await {
        stats.claim_collisions = stats.claim_collisions.saturating_add(1);
        count_shift_reminder(ShiftReminderOutcome::ClaimCollision);
        return Ok(());
    }
    let reader = Reader::of(
        people.get(&user_id.to_string()),
        shift.schedule_timezone.as_deref(),
    );
    let message = shift_message(shift, Some(lead), now, &reader, deps.public_base_url);
    if deliver(
        deps,
        claim_id,
        project_id,
        user_id,
        shift.schedule_id,
        &shift.policies,
        &message,
    )
    .await
    {
        stats.sent = stats.sent.saturating_add(1);
        count_shift_reminder(ShiftReminderOutcome::Sent);
    } else {
        stats.send_failures = stats.send_failures.saturating_add(1);
        count_shift_reminder(ShiftReminderOutcome::SendFailed);
    }
    Ok(())
}

/// The notification setting a notice that a shift is no longer theirs is sent under
/// (`NotificationSettingEventType.SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED`).
pub const EVENT_SHIFT_REASSIGNED: &str = "User's upcoming on-call shift is reassigned";

/// The words of a notice that a shift somebody was reminded of is no longer theirs
/// (`buildReassignedMessage`): "Your on-call shift on Payments at Thu 3 Sep 18:00
/// Europe/Berlin is now covered by Bob."
pub(crate) fn reassigned_message(
    schedule_name: &str,
    project_id: Uuid,
    schedule_id: Uuid,
    shift_starts_at: DateTime<Utc>,
    covered_by: &str,
    reader: &Reader,
    public_base_url: &str,
) -> ShiftReminderMessage {
    let when = reader.instant(shift_starts_at);
    let outcome = if covered_by.is_empty() {
        "is no longer assigned to you".to_string()
    } else {
        format!("is now covered by {covered_by}")
    };
    let sentence = format!("Your on-call shift on {schedule_name} at {when} {outcome}.");
    ShiftReminderMessage {
        subject: format!("Your on-call shift on {schedule_name} {outcome}"),
        text: format!(
            "This is a message from OneUptime. {sentence} To change these notices go to User Settings in the OneUptime Dashboard."
        ),
        sms_text: build_notification_sms(&sentence),
        push_title: "On-call shift reassigned".to_string(),
        push_body: sentence.clone(),
        vars: vec![
            ("scheduleName", schedule_name.to_string()),
            ("startsAt", when),
            ("timezone", reader.timezone.clone()),
            ("coveredBy", covered_by.to_string()),
            ("description", sentence),
            (
                "scheduleViewLink",
                schedule_link(public_base_url, project_id, schedule_id),
            ),
        ],
        template: "UserOnCallShiftReassigned.hbs",
        event_type: EVENT_SHIFT_REASSIGNED,
    }
}

/// A change of who is on call when (`OnCallShiftChangeEvent`): the schedules to look at
/// again, and the people the change names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShiftChange {
    /// The project, when the change knows it.
    pub project_id: Option<Uuid>,
    /// The schedules it changed.
    pub schedule_ids: Vec<Uuid>,
    /// The people it names.
    pub user_ids: Vec<Uuid>,
}

/// What one change pass did (`ShiftReminderChangePassStats`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangePassStats {
    /// The people looked at.
    pub users: u64,
    /// Catch-ups sent.
    pub catch_ups_sent: u64,
    /// Reassigned notices sent.
    pub reassigned_sent: u64,
    /// Claims another worker made first.
    pub claim_collisions: u64,
    /// Sends that failed.
    pub send_failures: u64,
    /// Failures.
    pub errors: u64,
    /// Why the pass ended early, when it did.
    pub skipped_reason: Option<&'static str>,
}

/// The shifts that people are reminded of, by start: one for each person, schedule and minute, with
/// the policies that page them from then on. A policy with overrides of its own pages whom those put
/// on call, every other one whom the roster has. On a schedule that no policy pages, they are the
/// roster's.
fn shifts_to_remind_of(materialized: &Materialized) -> Vec<MaterializedShift> {
    let on_roster = materialized
        .shifts
        .iter()
        .filter(|shift| shift.policy_variant_of.is_none())
        .filter_map(|shift| {
            let mut policies = shift.policies.clone();
            policies.retain(|policy| {
                let key = (shift.schedule_id, policy.policy_id);
                !materialized.by_policy.contains_key(&key)
            });
            // Each of them pages whom its own overrides say.
            if policies.is_empty() && !shift.policies.is_empty() {
                return None;
            }
            Some(MaterializedShift {
                policies,
                ..shift.clone()
            })
        });
    let of_policies = materialized.by_policy.values().flatten().cloned();
    let mut shifts: BTreeMap<(DateTime<Utc>, Uuid, String), MaterializedShift> = BTreeMap::new();
    for shift in on_roster.chain(of_policies) {
        let start = truncate_to_minute(shift.start);
        match shifts.entry((start, shift.schedule_id, shift.user_id.clone())) {
            Entry::Vacant(entry) => {
                entry.insert(shift);
            }
            Entry::Occupied(mut entry) => {
                let theirs = entry.get_mut();
                theirs.end = theirs.end.max(shift.end);
                theirs.policies.extend(shift.policies);
                // They have the turn themselves for one of the policies: it can be covered.
                if shift.override_of.is_none() {
                    theirs.override_of = None;
                }
            }
        }
    }
    shifts.into_values().collect()
}

fn dedupe(ids: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

/// Looks again at the schedules and people a change names (Node's `runChangePass`): sends
/// one catch-up to whoever now holds a shift that starts inside one of their leads and was
/// never reminded of it (a late override, an edited rotation), and one "reassigned" notice
/// to whoever was reminded of a shift that is no longer theirs. Never fails: what goes wrong
/// is logged.
pub async fn run_change_pass(
    deps: &ShiftReminderDeps<'_>,
    change: &ShiftChange,
    now: DateTime<Utc>,
) -> ChangePassStats {
    let mut stats = ChangePassStats::default();
    if let Err(err) = change_pass(deps, change, now, &mut stats).await {
        stats.errors = stats.errors.saturating_add(1);
        tracing::error!(error = %err, "shift-reminders: a change pass failed");
    }
    stats
}

async fn change_pass(
    deps: &ShiftReminderDeps<'_>,
    change: &ShiftChange,
    now: DateTime<Utc>,
    stats: &mut ChangePassStats,
) -> Result<(), DomainError> {
    let event_schedules = dedupe(change.schedule_ids.iter().copied());
    let project_id = match change.project_id {
        Some(project_id) => Some(project_id),
        None if event_schedules.is_empty() => None,
        None => sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "projectId" FROM "OnCallDutyPolicySchedule"
               WHERE "_id" = ANY($1) AND "projectId" IS NOT NULL LIMIT 1"#,
        )
        .bind(&event_schedules)
        .fetch_optional(deps.pool)
        .await
        .map_err(db_err)?,
    };
    let Some(project_id) = project_id else {
        stats.skipped_reason = Some("no-project");
        return Ok(());
    };

    // Everyone the change names, and everyone reminded of a shift still ahead on its
    // schedules: they may need a notice the change did not name them for.
    let schedule_rows = if event_schedules.is_empty() {
        Vec::new()
    } else {
        load_ledger_rows(deps.pool, project_id, None, Some(&event_schedules), now).await?
    };
    let user_ids = dedupe(
        change
            .user_ids
            .iter()
            .copied()
            .chain(schedule_rows.iter().map(|row| row.user_id)),
    );
    if user_ids.is_empty() {
        stats.skipped_reason = Some("no-users");
        return Ok(());
    }
    let reminders: Vec<(Uuid, Uuid, Option<f64>)> = sqlx::query_as(
        r#"SELECT "projectId", "userId", "minutesBeforeShift"::double precision
           FROM "UserOnCallShiftReminder"
           WHERE "projectId" = $1 AND "userId" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .bind(&user_ids)
    .fetch_all(deps.pool)
    .await
    .map_err(db_err)?;
    let plan = build_project_plans(&reminders)
        .into_iter()
        .find(|plan| plan.project_id == project_id);
    let mut ledger =
        Ledger::new(load_ledger_rows(deps.pool, project_id, Some(&user_ids), None, now).await?);
    if plan.is_none() && ledger.rows.is_empty() {
        stats.skipped_reason = Some("nothing-to-do");
        return Ok(());
    }

    // Far enough for the longest lead, and for the farthest shift anyone was reminded of.
    let mut window_minutes = plan.as_ref().map_or(0, |plan| i64::from(plan.max_lead));
    for row in &ledger.rows {
        let ahead = (row.shift_starts_at - now).num_milliseconds();
        window_minutes =
            window_minutes.max(ahead.div_euclid(60_000) + i64::from(ahead.rem_euclid(60_000) > 0));
    }
    let window_end = now + Duration::minutes(window_minutes + WINDOW_PADDING_MINUTES);

    let mut schedule_ids = event_schedules.clone();
    schedule_ids.extend(ledger.rows.iter().map(|row| row.schedule_id));
    if let Some(plan) = &plan {
        let planned: Vec<Uuid> = plan.users.iter().map(|user| user.user_id).collect();
        let candidates =
            candidate_schedule_ids_for_users(deps.pool, project_id, &planned, now, window_end)
                .await?;
        for user_id in &planned {
            schedule_ids.extend(candidates.get(user_id).into_iter().flatten().copied());
        }
    }
    let schedule_ids = dedupe(schedule_ids);
    if schedule_ids.is_empty() {
        stats.skipped_reason = Some("no-schedules");
        return Ok(());
    }
    let materialized =
        materialize_for_schedules(deps.pool, deps.oncall_store, &schedule_ids, now, window_end)
            .await?;

    // Whoever a notice goes to but no schedule names any more - just taken out of a layer -
    // still reads it in their own zone.
    let mut people = materialized.people.clone();
    let missing: Vec<Uuid> = user_ids
        .iter()
        .filter(|user_id| !people.contains_key(&user_id.to_string()))
        .filter(|user_id| ledger.rows.iter().any(|row| row.user_id == **user_id))
        .copied()
        .collect();
    if !missing.is_empty() {
        match people_in_project(deps.pool, project_id, &missing).await {
            Ok(found) => people.extend(found),
            Err(err) => {
                tracing::warn!(error = %err, "shift-reminders: could not read the people a notice goes to; it reads in the schedule's zone");
            }
        }
    }

    stats.users = u64::try_from(user_ids.len()).unwrap_or(u64::MAX);
    let shifts = shifts_to_remind_of(&materialized);
    for user_id in &user_ids {
        let user_key = user_id.to_string();
        let held: Vec<&MaterializedShift> = shifts
            .iter()
            .filter(|shift| shift.user_id == user_key && shift.start > now)
            .collect();
        let outcome = async {
            let mut pass = ShiftChangeContext {
                project_id,
                held: &held,
                shifts: &shifts,
                schedules: &materialized.schedules,
                people: &people,
                now,
                ledger: &mut ledger,
                stats,
            };
            if let Some(user) = plan
                .as_ref()
                .and_then(|plan| plan.users.iter().find(|user| user.user_id == *user_id))
            {
                send_catch_ups(deps, user, &mut pass).await?;
            }
            send_reassigned_notices(deps, *user_id, &mut pass).await
        }
        .await;
        if let Err(err) = outcome {
            stats.errors = stats.errors.saturating_add(1);
            tracing::error!(user_id = %user_id, project_id = %project_id, error = %err, "shift-reminders: the change pass failed for a person");
        }
    }
    Ok(())
}

struct ShiftChangeContext<'a> {
    project_id: Uuid,
    /// Those of the person's that are still to come.
    held: &'a [&'a MaterializedShift],
    /// Everybody's.
    shifts: &'a [MaterializedShift],
    schedules: &'a [MaterializedSchedule],
    people: &'a HashMap<String, ShiftPerson>,
    now: DateTime<Utc>,
    ledger: &'a mut Ledger,
    stats: &'a mut ChangePassStats,
}

async fn send_catch_ups(
    deps: &ShiftReminderDeps<'_>,
    user: &UserPlan,
    ctx: &mut ShiftChangeContext<'_>,
) -> Result<(), DomainError> {
    let ShiftChangeContext {
        project_id,
        held,
        people,
        now,
        ledger,
        stats,
        ..
    } = ctx;
    let project_id = *project_id;
    let held = *held;
    let people = *people;
    let now = *now;
    for shift in held {
        if shift.policies.is_empty() {
            continue;
        }
        let remaining = shift.start - now;
        let Some(lead) = user
            .leads
            .iter()
            .copied()
            .filter(|lead| remaining <= Duration::minutes(i64::from(*lead)))
            .max()
        else {
            continue;
        };
        let of_this_shift = |row: &&LedgerRow| row.user_id == user.user_id && row.is_of(shift);
        // Told already - unless a later notice took the shift away again.
        let told: Vec<&LedgerRow> = ledger
            .rows
            .iter()
            .filter(of_this_shift)
            .filter(|row| matches!(row.kind, LedgerKind::Reminder | LedgerKind::CatchUp))
            .collect();
        let latest_told = told
            .iter()
            .map(|row| row.claimed_at)
            .max()
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
        let reassigned = ledger
            .rows
            .iter()
            .filter(of_this_shift)
            .find(|row| row.kind == LedgerKind::Reassigned)
            .cloned();
        let taken_back_later = reassigned
            .as_ref()
            .is_some_and(|row| row.claimed_at >= latest_told);
        if !told.is_empty() && !taken_back_later {
            continue;
        }
        let key = ClaimKey {
            user_id: user.user_id,
            schedule_id: shift.schedule_id,
            shift_starts_at: truncate_to_minute(shift.start),
            minutes_before_shift: lead,
            kind: LedgerKind::CatchUp,
        };
        let claim_id = match claim(deps.pool, project_id, key, ledger, now).await? {
            Claim::Claimed(id) | Claim::Reclaimed(id) => id,
            Claim::Collision => {
                stats.claim_collisions = stats.claim_collisions.saturating_add(1);
                continue;
            }
            Claim::AlreadySent | Claim::InFlight => continue,
        };
        if yield_to_concurrent_sibling(deps.pool, project_id, &key, claim_id, now, ledger).await {
            stats.claim_collisions = stats.claim_collisions.saturating_add(1);
            count_shift_reminder(ShiftReminderOutcome::ClaimCollision);
            continue;
        }
        let reader = Reader::of(
            people.get(&user.user_id.to_string()),
            shift.schedule_timezone.as_deref(),
        );
        let message = shift_message(shift, None, now, &reader, deps.public_base_url);
        if !deliver(
            deps,
            claim_id,
            project_id,
            user.user_id,
            shift.schedule_id,
            &shift.policies,
            &message,
        )
        .await
        {
            stats.send_failures = stats.send_failures.saturating_add(1);
            continue;
        }
        stats.catch_ups_sent = stats.catch_ups_sent.saturating_add(1);
        count_shift_reminder(ShiftReminderOutcome::CatchUpSent);
        // The shift is theirs again: a later change gives a fresh notice.
        if let Some(row) = reassigned.filter(|_| taken_back_later) {
            delete_ledger_row(deps.pool, row.id).await?;
            ledger.forget(row.id);
        }
    }
    Ok(())
}

async fn send_reassigned_notices(
    deps: &ShiftReminderDeps<'_>,
    user_id: Uuid,
    ctx: &mut ShiftChangeContext<'_>,
) -> Result<(), DomainError> {
    let ShiftChangeContext {
        project_id,
        held,
        shifts,
        schedules,
        people,
        now,
        ledger,
        stats,
    } = ctx;
    let project_id = *project_id;
    let (held, shifts, schedules) = (*held, *shifts, *schedules);
    let people = *people;
    let now = *now;
    // One notice for each shift, however many leads it was reminded at.
    let mut seen = HashSet::new();
    let reminded: Vec<LedgerRow> = ledger
        .rows
        .iter()
        .filter(|row| {
            row.user_id == user_id
                && matches!(row.kind, LedgerKind::Reminder | LedgerKind::CatchUp)
                && row.shift_starts_at > now
        })
        .cloned()
        .collect();
    for row in reminded {
        if !seen.insert((row.schedule_id, row.shift_starts_at)) {
            continue;
        }
        // Not worked out this pass, or not reliably: nothing can be said of it.
        let Some(schedule) = schedules
            .iter()
            .find(|schedule| schedule.schedule_id == row.schedule_id && !schedule.truncated)
        else {
            continue;
        };
        if held.iter().any(|shift| row.is_of(shift)) {
            continue;
        }
        let latest_told = ledger
            .rows
            .iter()
            .filter(|other| {
                other.user_id == user_id
                    && other.schedule_id == row.schedule_id
                    && other.shift_starts_at == row.shift_starts_at
                    && matches!(other.kind, LedgerKind::Reminder | LedgerKind::CatchUp)
            })
            .map(|other| other.claimed_at)
            .max()
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
        let key = ClaimKey {
            user_id,
            schedule_id: row.schedule_id,
            shift_starts_at: row.shift_starts_at,
            minutes_before_shift: 0,
            kind: LedgerKind::Reassigned,
        };
        if ledger
            .find(&key)
            .is_some_and(|notice| notice.claimed_at >= latest_told)
        {
            continue;
        }
        let claim_id = match claim(deps.pool, project_id, key, ledger, now).await? {
            Claim::Claimed(id) | Claim::Reclaimed(id) => id,
            Claim::Collision => {
                stats.claim_collisions = stats.claim_collisions.saturating_add(1);
                continue;
            }
            Claim::AlreadySent | Claim::InFlight => continue,
        };
        // One for all policies, or somebody else on each.
        let covers: Vec<String> = shifts
            .iter()
            .filter(|shift| row.is_of(shift) && shift.user_id != user_id.to_string())
            .map(|shift| shift.user_name.clone())
            .collect();
        let reader = Reader::of(
            people.get(&user_id.to_string()),
            schedule.schedule_timezone.as_deref(),
        );
        let message = reassigned_message(
            &schedule.schedule_name,
            schedule.project_id,
            schedule.schedule_id,
            row.shift_starts_at,
            &join_names(&covers),
            &reader,
            deps.public_base_url,
        );
        if !deliver(
            deps,
            claim_id,
            project_id,
            user_id,
            schedule.schedule_id,
            &schedule.attached_policies,
            &message,
        )
        .await
        {
            stats.send_failures = stats.send_failures.saturating_add(1);
            continue;
        }
        stats.reassigned_sent = stats.reassigned_sent.saturating_add(1);
        count_shift_reminder(ShiftReminderOutcome::ReassignedSent);
    }
    Ok(())
}

/// Moves the shift version of `schedule_ids` on (Node's `bumpShiftConfigVersion`), which renews
/// the on-call calendar feeds: a feed's body is kept for 300 s, and each schedule's shifts over
/// a feed's window for an hour, under the schedule's `shiftConfigVersion`, so the next poll of
/// every feed showing the schedule renders it again and works its shifts out anew, and a
/// calendar app sees by the version that the events changed. Nothing kept needs clearing. Never
/// fails: what goes wrong is logged.
pub(crate) async fn renew_calendar_feeds(pool: &PgPool, schedule_ids: &[Uuid]) {
    if schedule_ids.is_empty() {
        return;
    }
    if let Err(err) = sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1
           WHERE "_id" = ANY($1)"#,
    )
    .bind(schedule_ids)
    .execute(pool)
    .await
    {
        tracing::error!(error = %err, "Could not move on the shift version of on-call schedules (best-effort)");
    }
}

/// What a change of who is on call tells besides the roster (Node's
/// `propagateShiftConfigChange`): the calendar feeds that show the schedules are made again
/// (`renew_calendar_feeds`), and the reminders look again at their people and at `user_ids`
/// ([`run_change_pass`]). Never fails: what goes wrong is logged.
pub async fn propagate_shift_config_change(
    deps: &ShiftReminderDeps<'_>,
    schedule_ids: &[Uuid],
    project_id: Option<Uuid>,
    user_ids: &[Uuid],
    now: DateTime<Utc>,
) -> ChangePassStats {
    let schedule_ids = dedupe(schedule_ids.iter().copied());
    renew_calendar_feeds(deps.pool, &schedule_ids).await;
    let mut people = user_ids.to_vec();
    if !schedule_ids.is_empty() {
        match sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "userId" FROM "OnCallDutyPolicyScheduleLayerUser"
               WHERE "onCallDutyPolicyScheduleId" = ANY($1) AND "deletedAt" IS NULL
                 AND "userId" IS NOT NULL"#,
        )
        .bind(&schedule_ids)
        .fetch_all(deps.pool)
        .await
        {
            Ok(members) => people.extend(members),
            Err(err) => {
                tracing::error!(error = %err, "Could not read the people of on-call schedules for their reminders (best-effort)");
            }
        }
    }
    run_change_pass(
        deps,
        &ShiftChange {
            project_id,
            schedule_ids,
            user_ids: dedupe(people),
        },
        now,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hour: u32, minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 9, 3, hour, minute, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn minutes_read_as_node_writes_them() {
        assert_eq!(describe_minutes(60.0), "1 hour");
        assert_eq!(describe_minutes(90.0), "1 hour 30 minutes");
        assert_eq!(describe_minutes(15.0), "15 minutes");
        assert_eq!(describe_minutes(20160.0), "2 weeks");
        assert_eq!(describe_minutes(1441.0), "1 day 1 minute");
        assert_eq!(describe_minutes(10141.0), "1 week 1 hour");
        assert_eq!(describe_minutes(0.4), "less than a minute");
        assert_eq!(describe_minutes(-3.0), "less than a minute");
    }

    #[test]
    fn a_late_sweep_says_what_is_left() {
        // On time, or at most five minutes late: the lead.
        assert_eq!(describe_remaining(60, at(18, 0), at(17, 0)), "1 hour");
        assert_eq!(describe_remaining(60, at(18, 0), at(17, 4)), "1 hour");
        // Later than that: what is left.
        assert_eq!(describe_remaining(60, at(18, 0), at(17, 30)), "30 minutes");
    }

    #[test]
    fn the_window_runs_from_the_last_sweep_but_never_further_than_half_an_hour() {
        let now = at(12, 0);
        assert_eq!(compute_lookback_from(now, None), at(11, 30));
        assert_eq!(compute_lookback_from(now, Some(at(11, 55))), at(11, 55));
        assert_eq!(compute_lookback_from(now, Some(at(9, 0))), at(11, 30));
        assert_eq!(compute_lookback_from(now, Some(at(13, 0))), now);
        assert!(is_due(at(13, 0), 60, now, at(11, 55)));
        assert!(!is_due(at(13, 1), 60, now, at(11, 55)));
        assert!(!is_due(at(12, 55), 60, now, at(11, 55)));
    }

    #[test]
    fn a_moment_reads_in_the_readers_zone_and_clock() {
        let moment = at(16, 0);
        assert_eq!(
            format_instant(moment, "Europe/Berlin", false),
            "Thu 3 Sep 18:00 Europe/Berlin"
        );
        assert_eq!(
            format_instant(moment, "Europe/Berlin", true),
            "Thu 3 Sep 6:00 PM Europe/Berlin"
        );
        assert_eq!(
            resolve_timezone(Some("Not/AZone"), Some("Asia/Kolkata")),
            "Asia/Kolkata"
        );
        assert_eq!(
            resolve_timezone(Some("europe/berlin"), None),
            "Europe/Berlin"
        );
        assert_eq!(resolve_timezone(None, None), "UTC");
    }

    #[test]
    fn plans_keep_each_persons_leads_longest_first() {
        let (project, ana, bob) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let plans = build_project_plans(&[
            (project, ana, Some(15.0)),
            (project, ana, Some(60.0)),
            (project, ana, Some(60.0)),
            (project, bob, Some(0.0)),
            (project, bob, None),
            (project, bob, Some(1440.4)),
        ]);
        assert_eq!(plans.len(), 1);
        let plan = &plans[0];
        assert_eq!(plan.max_lead, 1440);
        assert_eq!(plan.users[0].leads, vec![60, 15]);
        assert_eq!(plan.users[1].leads, vec![1440]);
    }
}
