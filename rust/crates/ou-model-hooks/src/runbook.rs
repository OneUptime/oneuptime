//! Hooks for `Runbook` (Node's `RunbookService` + `RunbookScheduler.planNextRun`).
//!
//! - On create & update (before project reference checks):
//!   - validates `steps` (rejects raw secrets in SSH/Kubernetes secret fields, rejects
//!     removed `credentialId` references not already held by the row, rejects two steps with the
//!     same ID, and gives a step without an ID one);
//!   - validates and normalizes `scheduleCron` (<= 100 chars, valid 5-field cron expression
//!     that produces at least one run within 8 years) and `scheduleTimezone` (valid IANA
//!     timezone parsed with `ou_tz::Tz`, defaulting to `"UTC"` on create when a schedule
//!     is configured without a timezone);
//!   - validates `scheduleOverlapPolicy` (`"Skip"` | `"RunAfter"`) and
//!     `scheduleMissedRunPolicy` (`"RunOnce"` | `"Skip"`);
//!   - enforces that an enabled schedule (`isScheduleEnabled == true`, checking merged state
//!     with existing rows on update) has a non-empty valid `scheduleCron`.
//! - On `on_update_permitted`: clears `scheduleNextRunAt` and `scheduleQueuedRunAt` whenever
//!   an update actually changes any of `isEnabled`, `isScheduleEnabled`, `scheduleCron`, or
//!   `scheduleTimezone`.
//! - On `on_create_success` & `on_update_success`:
//!   - plans `scheduleNextRunAt` (via SQL CAS `WHERE "scheduleNextRunAt" IS NULL`) when the
//!     schedule is enabled and unplanned;
//!   - ensures an encrypted 43-character base64url `webhookSecretKey` exists whenever
//!     `isWebhookEnabled == true` (preserving any existing valid key).

use crate::cloud_cost_report::holds_any_of;
use crate::column_writers::{column_permissions, holds_column_permission, permission_titles};
use crate::js;
use crate::runbook_access::{reaches_runbook, takes_labels_away, RUNBOOK_RUN_GRANULAR_PERMISSIONS};
use crate::runbook_step_ids::settle_step_ids;
use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{
    DateTime, Datelike, Days, Duration as ChronoDuration, LocalResult, Offset, TimeZone, Utc,
};
use ou_db_pg::relation_id;
use ou_db_pg::{
    CreateBy, DatabaseRequestType, DbError, HookContext, InteractionProps, ModelHooks, OnCreate,
    OnUpdate, PgRow, UpdateBy,
};
use ou_http_kit::tls::is_certificate_pem;
use ou_tz::Tz;
use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

/// Default timezone used when a runbook schedule does not name one.
pub const DEFAULT_RUNBOOK_SCHEDULE_TIMEZONE: &str = "UTC";

/// Maximum permitted character length of `Runbook.scheduleCron`.
pub const RUNBOOK_SCHEDULE_MAX_CRON_LENGTH: usize = 100;

/// Columns whose change alters when a scheduled runbook runs next.
pub const RUNBOOK_SCHEDULE_TIMING_COLUMNS: &[&str] = &[
    "isEnabled",
    "isScheduleEnabled",
    "scheduleCron",
    "scheduleTimezone",
];

/// Refusal when turning a runbook schedule on without a cron expression.
pub const RUNBOOK_SCHEDULE_NEEDS_CRON_MESSAGE: &str =
    "Set when the runbook runs (Schedule Cron) before turning its schedule on.";

/// Number of random bytes used to mint a runbook webhook secret key (32 bytes -> 43 base64url chars).
pub const RUNBOOK_WEBHOOK_SECRET_KEY_BYTES: usize = 32;

/// Expected length of an encoded runbook webhook secret key.
pub const RUNBOOK_WEBHOOK_SECRET_KEY_LENGTH: usize = 43;

const STEP_SECRET_IN_STEP_MESSAGE: &str = "keeps a key, a password or a kubeconfig in the step itself, where everyone who may read this runbook could read it. Keep it in a secret runbook variable and pick that variable in the step.";

const STEP_NAMES_REMOVED_CREDENTIAL_MESSAGE: &str = "names a runbook credential, and runbook credentials were removed. An SSH or kubectl step signs in with a secret runbook variable: give the step a script and pick the variable (for SSH, the host, user and the variable holding its key or password; for kubectl, the variable holding its kubeconfig). On the runbook's Steps page, Turn into a script step does this for a step written with a credential.";

/// The names a cron expression may use for months, from January.
pub const MONTH_NAMES: &[&str] = &[
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
/// The names a cron expression may use for days of the week, from Sunday.
pub const DAY_NAMES: &[&str] = &["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// How far ahead a next run is searched: covers leap years even across non-leap century boundaries.
const MAX_DAYS_SEARCHED: u64 = 366 * 8 + 2;

const GLOBAL_VARIABLE_PREFIX: &str = "global.variables.";
const LOCAL_VARIABLE_PREFIX: &str = "local.variables.";
const LEGACY_RUNBOOK_SECRET_PREFIX: &str = "runbookSecrets.";
const RUNBOOK_VARIABLE_NAME_MAX_LENGTH: usize = 100;

/// Model hooks for `Runbook`.
#[derive(Clone, Default)]
pub struct RunbookHooks {
    postgres: Option<PgPool>,
}

impl std::fmt::Debug for RunbookHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunbookHooks")
            .field("postgres", &self.postgres.is_some())
            .finish()
    }
}

impl RunbookHooks {
    /// Creates `RunbookHooks` backed by an optional PostgreSQL pool for atomic `scheduleNextRunAt` CAS.
    pub fn new(postgres: Option<PgPool>) -> Self {
        Self { postgres }
    }

    async fn plan_next_run(&self, ctx: HookContext<'_>, runbook_id: Uuid) -> Result<(), DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("isEnabled".to_string(), Value::Bool(true)),
            ("isScheduleEnabled".to_string(), Value::Bool(true)),
            ("scheduleCron".to_string(), Value::Bool(true)),
            ("scheduleTimezone".to_string(), Value::Bool(true)),
            ("scheduleNextRunAt".to_string(), Value::Bool(true)),
        ]);
        let Some(runbook) = ctx
            .service
            .find_one_by_id(
                ctx.table,
                runbook_id,
                Some(&select),
                &InteractionProps::root_no_hooks(),
            )
            .await?
        else {
            return Ok(());
        };

        if runbook
            .get("scheduleNextRunAt")
            .is_some_and(|v| !v.is_null())
        {
            return Ok(());
        }
        if runbook.get("isEnabled") == Some(&Value::Bool(false))
            || runbook.get("isScheduleEnabled") != Some(&Value::Bool(true))
        {
            return Ok(());
        }
        let Some(cron_raw) = runbook
            .get("scheduleCron")
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(());
        };

        let normalized = normalize_runbook_schedule_cron(cron_raw);
        let Ok(parsed) = FiveFieldCron::parse(&normalized) else {
            return Ok(());
        };
        let tz = runbook
            .get("scheduleTimezone")
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|s| !s.is_empty())
            .and_then(parse_iana_timezone)
            .unwrap_or(Tz::UTC);

        let now = Utc::now();
        let Some(next_run) = parsed.next_run_in_tz(now, tz) else {
            return Ok(());
        };

        if let Some(pool) = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        {
            sqlx::query(
                r#"UPDATE "Runbook"
                   SET "scheduleNextRunAt" = $2,
                       "updatedAt" = $3
                   WHERE "_id" = $1
                     AND "scheduleNextRunAt" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(runbook_id)
            .bind(next_run)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|err| DbError::Database(err.to_string()))?;
            return Ok(());
        }

        let mut patch = Map::new();
        patch.insert(
            "scheduleNextRunAt".to_string(),
            Value::String(next_run.to_rfc3339()),
        );
        ctx.service
            .update_one_by_id(
                ctx.table,
                runbook_id,
                patch,
                None,
                &InteractionProps::root_no_hooks(),
            )
            .await?;
        Ok(())
    }
}

fn parse_iana_timezone(raw: &str) -> Option<Tz> {
    if let Ok(tz) = raw.parse::<Tz>() {
        return Some(tz);
    }
    ou_tz::TZ_VARIANTS
        .iter()
        .find(|zone| zone.name().eq_ignore_ascii_case(raw))
        .copied()
}

/// Returns `true` when `key` has the exact shape of a server-minted runbook webhook secret key
/// (`[A-Za-z0-9_-]{43}`).
pub fn is_webhook_secret_key_shape(key: &str) -> bool {
    key.len() == RUNBOOK_WEBHOOK_SECRET_KEY_LENGTH
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Generates a fresh 32-byte base64url (no padding) webhook secret key (43 characters).
pub fn generate_webhook_secret_key() -> String {
    let mut bytes = [0u8; RUNBOOK_WEBHOOK_SECRET_KEY_BYTES];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Ensures the runbook has a valid encrypted `webhookSecretKey` without overwriting an existing
/// valid key (`RunbookService.ensureWebhookSecretKey`).
async fn ensure_webhook_secret_key(ctx: HookContext<'_>, runbook_id: Uuid) -> Result<(), DbError> {
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("webhookSecretKey".to_string(), Value::Bool(true)),
    ]);
    let Some(runbook) = ctx
        .service
        .find_one_by_id(
            ctx.table,
            runbook_id,
            Some(&select),
            &InteractionProps::root_no_hooks(),
        )
        .await?
    else {
        return Ok(());
    };

    if runbook
        .get("webhookSecretKey")
        .and_then(Value::as_str)
        .is_some_and(is_webhook_secret_key_shape)
    {
        return Ok(());
    }

    let mut patch = Map::new();
    patch.insert(
        "webhookSecretKey".to_string(),
        Value::String(generate_webhook_secret_key()),
    );
    ctx.service
        .update_one_by_id(
            ctx.table,
            runbook_id,
            patch,
            None,
            &InteractionProps::root_no_hooks(),
        )
        .await?;
    Ok(())
}

/// Normalizes a cron expression so fields are separated by single ASCII spaces
/// (`normalizeRunbookScheduleCron`).
pub fn normalize_runbook_schedule_cron(cron: &str) -> String {
    js::trim(cron)
        .split(js::is_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parsed 5-field cron expression (`minute hour day_of_month month day_of_week`) with wall-clock
/// evaluation in an IANA timezone (`RunbookSchedule.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiveFieldCron {
    minutes: BTreeSet<u32>,
    hours: BTreeSet<u32>,
    days_of_month: BTreeSet<u32>,
    months: BTreeSet<u32>,
    days_of_week: BTreeSet<u32>,
    dom_is_wildcard: bool,
    dow_is_wildcard: bool,
}

impl FiveFieldCron {
    /// Parses a normalized 5-field cron expression.
    pub fn parse(expression: &str) -> Result<Self, String> {
        let normalized = normalize_runbook_schedule_cron(expression);
        let fields: Vec<&str> = normalized.split(' ').filter(|s| !s.is_empty()).collect();
        if fields.len() != 5 {
            return Err(format!(
                "A runbook schedule has five fields - minute, hour, day of month, month and day of week - and this one has {}. Runbooks run at most once a minute, so there is no seconds field.",
                fields.len()
            ));
        }

        let (minutes, _) = parse_cron_field(fields[0], 0, 59, "minute", None)?;
        let (hours, _) = parse_cron_field(fields[1], 0, 23, "hour", None)?;
        let (days_of_month, dom_is_wildcard) =
            parse_cron_field(fields[2], 1, 31, "day of month", None)?;
        let (months, _) = parse_cron_field(fields[3], 1, 12, "month", Some(MONTH_NAMES))?;
        let (raw_dow, dow_is_wildcard) =
            parse_cron_field(fields[4], 0, 7, "day of week", Some(DAY_NAMES))?;
        let days_of_week: BTreeSet<u32> = raw_dow
            .into_iter()
            .map(|v| if v == 7 { 0 } else { v })
            .collect();

        Ok(Self {
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
            dom_is_wildcard,
            dow_is_wildcard,
        })
    }

    fn matches_day(&self, day_of_month: u32, day_of_week: u32) -> bool {
        let dom_ok = self.days_of_month.contains(&day_of_month);
        let dow_ok = self.days_of_week.contains(&day_of_week);
        if !self.dom_is_wildcard && !self.dow_is_wildcard {
            dom_ok || dow_ok
        } else {
            dom_ok && dow_ok
        }
    }

    /// Computes the earliest UTC instant strictly after `after` matching this 5-field cron on
    /// `tz`'s wall clock (`getNextRunbookRun`).
    pub fn next_run_in_tz(&self, after: DateTime<Utc>, tz: Tz) -> Option<DateTime<Utc>> {
        let runs_every_hour = self.hours.len() == 24;
        let first_date = after
            .with_timezone(&tz)
            .date_naive()
            .checked_sub_days(Days::new(1))?;

        let mut best: Option<DateTime<Utc>> = None;

        for day_offset in 0..MAX_DAYS_SEARCHED {
            let Some(date) = first_date.checked_add_days(Days::new(day_offset)) else {
                break;
            };

            if let Some(best_utc) = best {
                if let Some(limit_date) = best_utc
                    .with_timezone(&tz)
                    .date_naive()
                    .checked_add_days(Days::new(1))
                {
                    if date > limit_date {
                        break;
                    }
                }
            }

            if !self.months.contains(&date.month())
                || !self.matches_day(date.day(), date.weekday().num_days_from_sunday())
            {
                continue;
            }

            for &hour in &self.hours {
                for &minute in &self.minutes {
                    let Some(naive) = date.and_hms_opt(hour, minute, 0) else {
                        continue;
                    };

                    let mut consider = |inst: DateTime<Utc>| {
                        if inst > after && best.is_none_or(|b| inst < b) {
                            best = Some(inst);
                        }
                    };

                    match tz.from_local_datetime(&naive) {
                        LocalResult::Single(dt) => consider(dt.with_timezone(&Utc)),
                        LocalResult::Ambiguous(earliest, latest) => {
                            consider(earliest.with_timezone(&Utc));
                            if runs_every_hour {
                                consider(latest.with_timezone(&Utc));
                            }
                        }
                        LocalResult::None => {
                            // Skipped by spring-forward: evaluate with the pre-jump offset so
                            // e.g. 02:30 in Berlin on spring-forward runs once at 03:30 CEST.
                            let day_before = naive
                                .checked_sub_signed(ChronoDuration::days(1))
                                .unwrap_or(naive);
                            let before = tz.offset_from_utc_datetime(&day_before).fix();
                            if let Some(utc_naive) = naive.checked_sub_offset(before) {
                                consider(DateTime::<Utc>::from_naive_utc_and_offset(
                                    utc_naive, Utc,
                                ));
                            }
                        }
                    }
                }
            }
        }

        best
    }
}

fn is_digits_only(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn parse_cron_value(
    raw: &str,
    min: u32,
    max: u32,
    field_name: &str,
    names: Option<&[&str]>,
) -> Result<u32, String> {
    let token = js::trim(raw).to_ascii_lowercase();
    let value = if is_digits_only(&token) {
        token.parse::<u32>().map_err(|_| {
            format!("Invalid {field_name} field: \"{raw}\" is out of range ({min}-{max}).")
        })?
    } else if let Some(names) = names {
        let prefix: String = token.chars().take(3).collect();
        let idx = names
            .iter()
            .position(|&name| name == prefix)
            .ok_or_else(|| {
                format!("Invalid {field_name} field: \"{raw}\" is not a recognized value.")
            })?;
        u32::try_from(idx)
            .ok()
            .and_then(|i| i.checked_add(min))
            .ok_or_else(|| {
                format!("Invalid {field_name} field: \"{raw}\" is not a recognized value.")
            })?
    } else {
        return Err(format!(
            "Invalid {field_name} field: \"{raw}\" is not a number."
        ));
    };

    if value < min || value > max {
        return Err(format!(
            "Invalid {field_name} field: \"{value}\" is out of range ({min}-{max})."
        ));
    }

    Ok(value)
}

/// The values between `min` and `max` a cron field names, and whether it is a bare `*`, or why it
/// cannot be read, naming it `field_name` (`CronTab.parseField`). `names` are the words it may use
/// for its values, from `min` up, known by their first three letters.
pub fn parse_cron_field(
    field: &str,
    min: u32,
    max: u32,
    field_name: &str,
    names: Option<&[&str]>,
) -> Result<(BTreeSet<u32>, bool), String> {
    let is_wildcard = field == "*";
    let mut values = BTreeSet::new();

    for raw_term in field.split(',') {
        let term = js::trim(raw_term);
        if term.is_empty() {
            return Err(format!(
                "Invalid {field_name} field: empty value in \"{field}\"."
            ));
        }

        let parts: Vec<&str> = term.split('/').collect();
        if parts.len() > 2 {
            return Err(format!(
                "Invalid {field_name} field: \"{term}\" has too many \"/\" separators."
            ));
        }
        let range_part = parts[0];
        let step_part = parts.get(1).copied();

        let step = match step_part {
            None => 1u32,
            Some(raw_step) => {
                if !is_digits_only(raw_step) {
                    return Err(format!(
                        "Invalid {field_name} field: step \"{raw_step}\" must be a positive number."
                    ));
                }
                // Digits alone, so one that is no `u32` is past every field's end.
                let parsed = raw_step.parse::<u32>().unwrap_or(u32::MAX);
                if parsed == 0 {
                    return Err(format!(
                        "Invalid {field_name} field: step must be greater than 0."
                    ));
                }
                parsed
            }
        };

        let (range_start, range_end) = if range_part == "*" {
            (min, max)
        } else if range_part.contains('-') {
            let bounds: Vec<&str> = range_part.split('-').collect();
            if bounds.len() != 2 {
                return Err(format!(
                    "Invalid {field_name} field: malformed range \"{range_part}\"."
                ));
            }
            let start = parse_cron_value(bounds[0], min, max, field_name, names)?;
            let end = parse_cron_value(bounds[1], min, max, field_name, names)?;
            if start > end {
                return Err(format!(
                    "Invalid {field_name} field: range start ({start}) is greater than range end ({end})."
                ));
            }
            (start, end)
        } else {
            let start = parse_cron_value(range_part, min, max, field_name, names)?;
            let end = if step_part.is_some() { max } else { start };
            (start, end)
        };

        let mut v = range_start;
        while v <= range_end {
            values.insert(v);
            match v.checked_add(step) {
                Some(next) => v = next,
                None => break,
            }
        }
    }

    if values.is_empty() {
        return Err(format!("Invalid {field_name} field: \"{field}\"."));
    }

    Ok((values, is_wildcard))
}

/// Validates a `scheduleCron` JSON value and returns its normalized 5-field expression
/// (`getRunbookScheduleCronError` + `normalizeRunbookScheduleCron`).
pub fn validate_and_normalize_cron(value: &Value) -> Result<String, DbError> {
    let Some(raw) = value.as_str() else {
        return Err(DbError::BadData(
            "Enter a cron expression, such as \"0 9 * * 1-5\" (09:00 on weekdays).".to_string(),
        ));
    };
    if js::trim(raw).is_empty() {
        return Err(DbError::BadData(
            "Enter a cron expression, such as \"0 9 * * 1-5\" (09:00 on weekdays).".to_string(),
        ));
    }
    if js::length(raw) > RUNBOOK_SCHEDULE_MAX_CRON_LENGTH {
        return Err(DbError::BadData(format!(
            "A cron expression is at most {RUNBOOK_SCHEDULE_MAX_CRON_LENGTH} characters long."
        )));
    }

    let normalized = normalize_runbook_schedule_cron(raw);
    let parsed = FiveFieldCron::parse(&normalized).map_err(DbError::BadData)?;

    let Some(anchor) = Utc.with_ymd_and_hms(2000, 1, 1, 0, 0, 0).single() else {
        return Err(DbError::Database(
            "Failed to construct schedule validation anchor.".to_string(),
        ));
    };
    if parsed.next_run_in_tz(anchor, Tz::UTC).is_none() {
        return Err(DbError::BadData(
            "This schedule never runs: no date matches it, such as the 31st of February."
                .to_string(),
        ));
    }

    Ok(normalized)
}

/// Validates trigger columns present in `data`, normalizing `scheduleCron` and `scheduleTimezone`
/// in place (`RunbookService.checkTriggerSettings`).
pub fn check_trigger_settings(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(cron_val) = data.get("scheduleCron").filter(|v| !v.is_null()).cloned() {
        let normalized = validate_and_normalize_cron(&cron_val)?;
        data.insert("scheduleCron".to_string(), Value::String(normalized));
    }

    if let Some(tz_val) = data
        .get("scheduleTimezone")
        .filter(|v| !v.is_null())
        .cloned()
    {
        let valid_trimmed = tz_val
            .as_str()
            .map(js::trim)
            .filter(|s| !s.is_empty() && parse_iana_timezone(s).is_some())
            .map(ToString::to_string);
        let Some(trimmed) = valid_trimmed else {
            return Err(DbError::BadData(format!(
                "\"{}\" is not a time zone. Use an IANA time zone, such as Europe/London or America/New_York.",
                js::to_string(&tz_val)
            )));
        };
        data.insert("scheduleTimezone".to_string(), Value::String(trimmed));
    }

    if let Some(overlap) = data.get("scheduleOverlapPolicy").filter(|v| !v.is_null()) {
        if !matches!(overlap.as_str(), Some("Skip" | "RunAfter")) {
            return Err(DbError::BadData(
                "What a schedule does while a run is still going must be \"Skip\" or \"RunAfter\"."
                    .to_string(),
            ));
        }
    }

    if let Some(missed) = data.get("scheduleMissedRunPolicy").filter(|v| !v.is_null()) {
        if !matches!(missed.as_str(), Some("RunOnce" | "Skip")) {
            return Err(DbError::BadData(
                "What a schedule does with runs OneUptime missed must be \"RunOnce\" or \"Skip\"."
                    .to_string(),
            ));
        }
    }

    Ok(())
}

fn has_cron(row: &PgRow) -> bool {
    row.get("scheduleCron")
        .and_then(Value::as_str)
        .is_some_and(|s| !js::trim(s).is_empty())
}

fn is_valid_variable_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= RUNBOOK_VARIABLE_NAME_MAX_LENGTH
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_single_variable_reference(text: &str) -> bool {
    let trimmed = js::trim(text);
    let Some(rest) = trimmed.strip_prefix("{{") else {
        return false;
    };
    let Some(inner) = rest.strip_suffix("}}") else {
        return false;
    };
    if inner.contains("{{") || inner.contains("}}") {
        return false;
    }
    let inner = js::trim(inner);
    let name = inner
        .strip_prefix(GLOBAL_VARIABLE_PREFIX)
        .or_else(|| inner.strip_prefix(LOCAL_VARIABLE_PREFIX))
        .or_else(|| inner.strip_prefix(LEGACY_RUNBOOK_SECRET_PREFIX));
    name.is_some_and(is_valid_variable_name)
}

fn step_display_name(step: &Map<String, Value>) -> String {
    if let Some(title) = step
        .get("title")
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("\"{}\"", js::slice(title, 80));
    }
    let ty = step
        .get("type")
        .map(js::to_string)
        .unwrap_or_else(|| "undefined".to_string());
    format!("of type {ty}")
}

/// The types a person gives a runbook's step (`RunbookStepType`, without the three of the
/// commands OneUptime AI sends itself).
pub const RUNBOOK_STEP_TYPES: &[&str] = &[
    "Manual",
    "JavaScript",
    "HttpRequest",
    "Bash",
    "SSH",
    "Kubernetes",
    "AI",
];

/// Why `steps` cannot be saved: a run could not carry one of them out. Node saved such a step
/// and failed it in every run. The type is read as the engine reads it, by either name.
fn get_unknown_step_refusal(steps: &Value) -> Option<String> {
    let items = match steps {
        Value::Null => return None,
        Value::Array(items) => items,
        _ => return Some("A runbook's steps are a list. Send a list of steps.".to_string()),
    };
    items.iter().enumerate().find_map(|(index, step)| {
        let number = index + 1;
        let Some(step) = step.as_object() else {
            return Some(format!(
                "Step {number} of this runbook is empty or is not a step. Give it a type and a title, or remove it."
            ));
        };
        let name = step
            .get("title")
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|title| !title.is_empty())
            .map_or_else(
                || format!("Step {number} of this runbook"),
                |title| format!("The step \"{}\"", js::slice(title, 80)),
            );
        let step_type = ["type", "stepType"]
            .into_iter()
            .filter_map(|field| step.get(field))
            .find(|step_type| !step_type.is_null());
        let problem = match step_type {
            None => "has no type".to_string(),
            Some(step_type) => {
                if RUNBOOK_STEP_TYPES
                    .iter()
                    .any(|known| step_type.as_str() == Some(*known))
                {
                    return None;
                }
                let step_type = js::to_string(step_type);
                format!(
                    "has the type \"{}\", which a runbook's step cannot have",
                    js::slice(&step_type, 80)
                )
            }
        };
        Some(format!(
            "{name} {problem}. A step's type is one of: {}.",
            RUNBOOK_STEP_TYPES.join(", ")
        ))
    })
}

fn get_step_secret_field_refusal(steps: &Value) -> Option<String> {
    let items = steps.as_array()?;
    for step in items {
        let Some(obj) = step.as_object() else {
            continue;
        };
        let Some(step_type) = obj.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(config) = obj.get("config").and_then(Value::as_object) else {
            continue;
        };
        let secret_fields: &[&str] = match step_type {
            "SSH" => &["signIn", "passphrase"],
            "Kubernetes" => &["kubeconfig"],
            _ => continue,
        };
        for field in secret_fields {
            let Some(val) = config.get(*field).filter(|v| !v.is_null()) else {
                continue;
            };
            let ok = val
                .as_str()
                .is_some_and(|s| js::trim(s).is_empty() || is_single_variable_reference(s));
            if !ok {
                return Some(format!(
                    "The step {} {STEP_SECRET_IN_STEP_MESSAGE}",
                    step_display_name(obj)
                ));
            }
        }
    }
    None
}

const HTTP_STEP_CA_CERTIFICATE_MAX_LENGTH: usize = 64 * 1024;
const PEM_CERT_BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const PEM_CERT_END: &str = "-----END CERTIFICATE-----";

fn contains_pem_private_key_header(text: &str) -> bool {
    let mut cursor = text;
    while let Some(pos) = cursor.find("-----BEGIN ") {
        let rest = &cursor[pos + "-----BEGIN ".len()..];
        if let Some(end) = rest.find("PRIVATE KEY-----") {
            let label = &rest[..end];
            if label
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ')
            {
                return true;
            }
        }
        cursor = rest;
    }
    false
}

fn contains_variable_reference(text: &str) -> bool {
    let mut cursor = text;
    while let Some(start) = cursor.find("{{") {
        let rest = &cursor[start + 2..];
        let Some(end) = rest.find("}}") else {
            break;
        };
        let candidate = &cursor[start..start + 2 + end + 2];
        if is_single_variable_reference(candidate) {
            return true;
        }
        cursor = &rest[end + 2..];
    }
    false
}

fn extract_pem_certificate_blocks(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(PEM_CERT_BEGIN) {
        let after_start = &rest[start..];
        let Some(end_rel) = after_start.find(PEM_CERT_END) else {
            break;
        };
        let end = end_rel + PEM_CERT_END.len();
        blocks.push(&after_start[..end]);
        rest = &after_start[end..];
    }
    blocks
}

/// Refuses HTTP request steps whose certificate settings cannot be saved safely (Node's
/// `getHttpStepCertificateSaveRefusal`, `HttpStepCaCertificate.ts`): always rejects private
/// keys in `caCertificate`, rejects non-boolean `allowSelfSignedCertificates`, and rejects
/// invalid/oversized/mixed-variable `caCertificate` values while certificate verification is on.
fn get_http_step_certificate_save_refusal(steps: &Value) -> Option<String> {
    let items = steps.as_array()?;
    for step in items {
        let Some(obj) = step.as_object() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("HttpRequest") {
            continue;
        }
        let Some(config) = obj.get("config").and_then(Value::as_object) else {
            continue;
        };
        let allow_self_signed = config.get("allowSelfSignedCertificates");
        if let Some(val) = allow_self_signed.filter(|v| !v.is_null()) {
            if !val.is_boolean() {
                return Some(format!(
                    "The step {} sets allowSelfSignedCertificates to something other than true or false. Set it to true to skip the server's certificate checks, or to false to keep them.",
                    step_display_name(obj)
                ));
            }
        }
        let skips_checks = allow_self_signed == Some(&Value::Bool(true));
        let Some(ca_val) = config.get("caCertificate").filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(ca_text) = ca_val.as_str() else {
            return Some(format!(
                "The step {} has a caCertificate that is not text. Set it to the CA's certificate in PEM, or leave it out.",
                step_display_name(obj)
            ));
        };
        if js::trim(ca_text).is_empty() || is_single_variable_reference(ca_text) {
            continue;
        }
        if contains_pem_private_key_header(ca_text) {
            return Some(format!(
                "The step {} has a private key in its CA certificate, where everyone who may read this runbook could read it. Paste only the certificate, and keep the key on the server.",
                step_display_name(obj)
            ));
        }
        if skips_checks {
            continue;
        }
        if ca_text.encode_utf16().count() > HTTP_STEP_CA_CERTIFICATE_MAX_LENGTH {
            return Some(format!(
                "The step {} has a CA certificate longer than 64 KB. Paste only the certificate of the CA that signed the server's certificate.",
                step_display_name(obj)
            ));
        }
        if contains_variable_reference(ca_text) {
            return Some(format!(
                "The step {} has a CA certificate that names a runbook variable beside other text. Write only the variable that holds the certificate, such as {{{{global.variables.INTERNAL_CA}}}}, or paste only the certificate.",
                step_display_name(obj)
            ));
        }
        let blocks = extract_pem_certificate_blocks(ca_text);
        if blocks.is_empty() || !blocks.iter().all(|b| is_certificate_pem(b)) {
            return Some(format!(
                "The step {} has a CA certificate that is not a certificate in PEM. Paste the CA's certificate, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----.",
                step_display_name(obj)
            ));
        }
    }
    None
}

fn get_step_credential_id(step: &Map<String, Value>) -> Option<String> {
    let step_type = step.get("type").and_then(Value::as_str)?;
    if !matches!(step_type, "SSH" | "Kubernetes") {
        return None;
    }
    let config = step.get("config").and_then(Value::as_object)?;
    let raw = config.get("credentialId")?;
    let id = relation_id::read(raw)?;
    let trimmed = js::trim(&id);
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn get_step_credential_ids(steps: &Value) -> Vec<String> {
    let Some(items) = steps.as_array() else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for step in items {
        let Some(obj) = step.as_object() else {
            continue;
        };
        if let Some(id) = get_step_credential_id(obj) {
            if seen.insert(id.to_ascii_lowercase()) {
                ids.push(id);
            }
        }
    }
    ids
}

fn get_removed_credential_refusal(steps: &Value, held_ids: &[HashSet<String>]) -> Option<String> {
    let items = steps.as_array()?;
    for step in items {
        let Some(obj) = step.as_object() else {
            continue;
        };
        let Some(id) = get_step_credential_id(obj) else {
            continue;
        };
        let normalized = id.to_ascii_lowercase();
        let already_held = !held_ids.is_empty() && held_ids.iter().all(|s| s.contains(&normalized));
        if !already_held {
            return Some(format!(
                "The step {} {STEP_NAMES_REMOVED_CREDENTIAL_MESSAGE}",
                step_display_name(obj)
            ));
        }
    }
    None
}

/// The step type whoever may create a runbook writes: a manual step runs nothing, a person ticks
/// it off (`RUNBOOK_STEP_TYPES_THAT_RUN_NOTHING`).
const STEP_TYPE_THAT_RUNS_NOTHING: &str = "Manual";

/// Whether one entry of `Runbook.steps` runs nothing (`isStepThatRunsNothing`): a manual step,
/// by every type field it carries - Node's `type`, and the engine's `stepType`.
fn is_step_that_runs_nothing(step: &Value) -> bool {
    let Some(step) = step.as_object() else {
        return false;
    };
    let types: Vec<&Value> = ["type", "stepType"]
        .iter()
        .filter_map(|key| step.get(*key))
        .collect();
    !types.is_empty()
        && types
            .iter()
            .all(|kind| kind.as_str() == Some(STEP_TYPE_THAT_RUNS_NOTHING))
}

/// Whether a value written to `Runbook.steps` holds a step that runs (`holdsStepThatRuns`): any
/// entry that is not a manual step. Nothing written and an empty list hold none; a value that is
/// not a list is read as holding one, as its steps cannot be read.
pub fn holds_step_that_runs(steps: Option<&Value>) -> bool {
    match steps {
        None | Some(Value::Null) => false,
        Some(Value::Array(items)) => items.iter().any(|step| !is_step_that_runs_nothing(step)),
        Some(_) => true,
    }
}

/// What a create that gives a runbook a step that runs is refused with (`getStepsThatRunRefusal`).
pub fn steps_that_run_refusal(permission_titles: &str) -> String {
    format!(
        "You may not write this runbook's JavaScript, HTTP request, Bash, SSH, kubectl or AI steps: they act for the project, on its Runners or from OneUptime, with the runbook secrets they name, so writing them takes permission to change runbooks. You need one of these permissions: {permission_titles}. Create the runbook with manual steps only, or ask someone who holds one of these permissions to add the others."
    )
}

/// What a refused set-up of a runbook's schedule or webhook says (`RUNBOOK_TRIGGER_REFUSED_MESSAGE`).
pub const RUNBOOK_TRIGGER_REFUSED_MESSAGE: &str = "You do not have permission to set up this runbook's schedule or webhook. They start runs of the runbook, so setting them up takes permission to run it as well as to edit it.";

/// Who may start a run of a runbook (`RUNBOOK_RUN_PERMISSIONS`, RunbookExecution's create list).
pub const RUNBOOK_RUN_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
];

/// The columns that set a runbook's triggers (`RUNBOOK_TRIGGER_COLUMNS`).
const RUNBOOK_TRIGGER_COLUMNS: &[&str] = &[
    "isScheduleEnabled",
    "scheduleCron",
    "scheduleTimezone",
    "scheduleOverlapPolicy",
    "scheduleMissedRunPolicy",
    "isWebhookEnabled",
];

/// The switches among them: a write that only turns these off starts nothing.
const RUNBOOK_TRIGGER_SWITCH_COLUMNS: &[&str] = &["isScheduleEnabled", "isWebhookEnabled"];

/// A new runbook's steps that run are written by those who may change its steps
/// (`RunbookService.assertMayWriteStepsThatRun`). `Runbook.steps`' create list is the table's,
/// Project Member and Create Runbook among it, so that whoever may create a runbook may give it
/// manual steps. A JavaScript, HTTP request, Bash, SSH, kubectl or AI step acts for the project on
/// its Runners or from OneUptime, with the secrets it names, so a create that writes one takes
/// what an update of the steps takes: the column's update list.
fn assert_may_write_steps_that_run(
    data: &PgRow,
    props: &InteractionProps,
    project_id: Option<&str>,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin || !holds_step_that_runs(data.get("steps")) {
        return Ok(());
    }
    if holds_column_permission(
        props,
        project_id,
        "Runbook",
        "steps",
        DatabaseRequestType::Update,
    ) {
        return Ok(());
    }
    Err(DbError::NotAuthorized(steps_that_run_refusal(
        &permission_titles(&column_permissions(
            "Runbook",
            "steps",
            DatabaseRequestType::Update,
        )),
    )))
}

/// Whether `data` turns one of the runbook's triggers on (`turnsATriggerOn`).
fn turns_a_trigger_on(data: &PgRow) -> bool {
    RUNBOOK_TRIGGER_SWITCH_COLUMNS
        .iter()
        .any(|column| data.get(*column) == Some(&Value::Bool(true)))
}

/// Whether `data` writes trigger columns other than turning switches off
/// (`getTriggerColumnsWritten` and not `onlyTurnsTriggersOff`).
fn sets_up_a_trigger(data: &PgRow) -> bool {
    let written: Vec<&str> = RUNBOOK_TRIGGER_COLUMNS
        .iter()
        .copied()
        .filter(|column| data.contains_key(*column))
        .collect();
    !written.is_empty()
        && !written.iter().all(|column| {
            RUNBOOK_TRIGGER_SWITCH_COLUMNS.contains(column)
                && data.get(*column) == Some(&Value::Bool(false))
        })
}

/// A schedule or a webhook starts runs of the runbook, so setting one up takes permission to run
/// runbooks in the project as well as to edit it (`RunbookTriggerAccess.assertMayRunTriggersIn`),
/// and no block that takes away the runbooks with a label `written` gives it.
fn assert_may_run_triggers_in(
    props: &InteractionProps,
    project_id: Option<&str>,
    written: &PgRow,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    match project_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(project_id)
            if holds_any_of(props, project_id, RUNBOOK_RUN_PERMISSIONS)
                && !takes_labels_away(props, project_id, written.get("labels")) =>
        {
            Ok(())
        }
        _ => Err(DbError::NotAuthorized(
            RUNBOOK_TRIGGER_REFUSED_MESSAGE.to_string(),
        )),
    }
}

/// An update that sets up a schedule or a webhook is held to runbooks the caller's permission to
/// run runbooks reaches (`RunbookTriggerAccess.assertMayRunTriggersOf`).
async fn assert_may_run_triggers_of(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if update_by.props.is_root || update_by.props.is_master_admin {
        return Ok(());
    }
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
    ]);
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    for row in &rows {
        let id = |column: &str| {
            row.get(column)
                .and_then(relation_id::read)
                .and_then(|id| Uuid::parse_str(&id).ok())
        };
        let is_reached = match (id("projectId"), id("_id")) {
            (Some(project), Some(runbook)) => {
                reaches_runbook(
                    ctx.service,
                    project,
                    runbook,
                    &update_by.props,
                    &RUNBOOK_RUN_GRANULAR_PERMISSIONS,
                )
                .await?
            }
            _ => false,
        };
        if !is_reached {
            return Err(DbError::NotAuthorized(
                RUNBOOK_TRIGGER_REFUSED_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

/// The project a create or an update is made in: the one it names, or the caller's.
fn project_of(data: &PgRow, props: &InteractionProps) -> Option<String> {
    data.get("projectId")
        .and_then(relation_id::read)
        .or_else(|| props.normalized_tenant_id())
}

#[async_trait]
impl ModelHooks for RunbookHooks {
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        let project_id = project_of(&create_by.data, &create_by.props);
        // Who may write a step that runs, before anything about the steps is read.
        assert_may_write_steps_that_run(&create_by.data, &create_by.props, project_id.as_deref())?;
        if let Some(steps) = create_by.data.get_mut("steps") {
            if let Some(refusal) = get_unknown_step_refusal(steps) {
                return Err(DbError::BadData(refusal));
            }
            if let Some(refusal) = get_step_secret_field_refusal(steps) {
                return Err(DbError::BadData(refusal));
            }
            if let Some(refusal) = get_http_step_certificate_save_refusal(steps) {
                return Err(DbError::BadData(refusal));
            }
            if let Some(refusal) = get_removed_credential_refusal(steps, &[]) {
                return Err(DbError::BadData(refusal));
            }
            if let Some(refusal) = settle_step_ids(steps) {
                return Err(DbError::BadData(refusal));
            }
        }

        check_trigger_settings(&mut create_by.data)?;

        let schedule_enabled = create_by.data.get("isScheduleEnabled") == Some(&Value::Bool(true));
        if schedule_enabled && !has_cron(&create_by.data) {
            return Err(DbError::BadData(
                RUNBOOK_SCHEDULE_NEEDS_CRON_MESSAGE.to_string(),
            ));
        }

        if (schedule_enabled || has_cron(&create_by.data))
            && create_by
                .data
                .get("scheduleTimezone")
                .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "scheduleTimezone".to_string(),
                Value::String(DEFAULT_RUNBOOK_SCHEDULE_TIMEZONE.to_string()),
            );
        }

        if turns_a_trigger_on(&create_by.data) {
            assert_may_run_triggers_in(&create_by.props, project_id.as_deref(), &create_by.data)?;
        }

        Ok(())
    }

    async fn check_update_before_references(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        // Unless it only turns triggers off, a change of a runbook's triggers takes permission
        // to start its runs (`RunbookService.checkTriggerUpdate`).
        if sets_up_a_trigger(&update_by.data) {
            assert_may_run_triggers_in(
                &update_by.props,
                update_by.props.normalized_tenant_id().as_deref(),
                &update_by.data,
            )?;
            assert_may_run_triggers_of(ctx, update_by).await?;
        }
        if let Some(steps) = update_by.data.get("steps").cloned() {
            if let Some(refusal) = get_unknown_step_refusal(&steps) {
                return Err(DbError::BadData(refusal));
            }
            if let Some(refusal) = get_step_secret_field_refusal(&steps) {
                return Err(DbError::BadData(refusal));
            }
            if let Some(refusal) = get_http_step_certificate_save_refusal(&steps) {
                return Err(DbError::BadData(refusal));
            }
            if !get_step_credential_ids(&steps).is_empty() {
                let select = Map::from_iter([
                    ("_id".to_string(), Value::Bool(true)),
                    ("steps".to_string(), Value::Bool(true)),
                ]);
                let rows = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
                    .await?;
                let held_ids: Vec<HashSet<String>> = rows
                    .iter()
                    .map(|row| {
                        row.get("steps")
                            .map(get_step_credential_ids)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|id| id.to_ascii_lowercase())
                            .collect()
                    })
                    .collect();
                if let Some(refusal) = get_removed_credential_refusal(&steps, &held_ids) {
                    return Err(DbError::BadData(refusal));
                }
            }
            if let Some(refusal) = update_by.data.get_mut("steps").and_then(settle_step_ids) {
                return Err(DbError::BadData(refusal));
            }
        }

        check_trigger_settings(&mut update_by.data)?;

        let turns_on_without_cron = update_by.data.get("isScheduleEnabled")
            == Some(&Value::Bool(true))
            && !has_cron(&update_by.data);
        let clears_cron = update_by
            .data
            .get("scheduleCron")
            .is_some_and(Value::is_null)
            && update_by.data.get("isScheduleEnabled") != Some(&Value::Bool(false));

        if turns_on_without_cron || clears_cron {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("isScheduleEnabled".to_string(), Value::Bool(true)),
                ("scheduleCron".to_string(), Value::Bool(true)),
            ]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
                .await?;
            let data_has_cron_key = update_by.data.contains_key("scheduleCron");
            let data_has_cron = has_cron(&update_by.data);
            for row in &rows {
                let effective_enabled = update_by
                    .data
                    .get("isScheduleEnabled")
                    .and_then(Value::as_bool)
                    .unwrap_or_else(|| {
                        row.get("isScheduleEnabled")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                    });
                let effective_has_cron = if data_has_cron_key {
                    data_has_cron
                } else {
                    has_cron(row)
                };
                if effective_enabled && !effective_has_cron {
                    return Err(DbError::BadData(
                        RUNBOOK_SCHEDULE_NEEDS_CRON_MESSAGE.to_string(),
                    ));
                }
            }
        }

        Ok(())
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let written_timing_cols: Vec<&str> = RUNBOOK_SCHEDULE_TIMING_COLUMNS
            .iter()
            .copied()
            .filter(|col| update_by.data.contains_key(*col))
            .collect();

        if written_timing_cols.is_empty() {
            return Ok(());
        }

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("isEnabled".to_string(), Value::Bool(true)),
            ("isScheduleEnabled".to_string(), Value::Bool(true)),
            ("scheduleCron".to_string(), Value::Bool(true)),
            ("scheduleTimezone".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;

        let moves = rows.iter().any(|row| {
            written_timing_cols.iter().any(|col| {
                let held = row.get(*col).unwrap_or(&Value::Null);
                let incoming = update_by.data.get(*col).unwrap_or(&Value::Null);
                held != incoming
            })
        });

        if moves {
            update_by
                .data
                .insert("scheduleNextRunAt".to_string(), Value::Null);
            update_by
                .data
                .insert("scheduleQueuedRunAt".to_string(), Value::Null);
        }

        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(runbook_id) = created
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        {
            if created.get("isScheduleEnabled") == Some(&Value::Bool(true)) {
                if let Err(err) = self.plan_next_run(ctx, runbook_id).await {
                    tracing::error!(
                        runbook_id = %runbook_id,
                        error = %err,
                        "RunbookHooks: could not plan scheduleNextRunAt for new runbook"
                    );
                }
            }

            if created.get("isWebhookEnabled") == Some(&Value::Bool(true)) {
                if let Err(err) = ensure_webhook_secret_key(ctx, runbook_id).await {
                    tracing::error!(
                        runbook_id = %runbook_id,
                        error = %err,
                        "RunbookHooks: could not generate webhookSecretKey for new runbook"
                    );
                }
            }
        }

        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let writes_timing = RUNBOOK_SCHEDULE_TIMING_COLUMNS
            .iter()
            .any(|col| on_update.update_by.data.contains_key(*col));
        let turns_webhook_on =
            on_update.update_by.data.get("isWebhookEnabled") == Some(&Value::Bool(true));

        if !writes_timing && !turns_webhook_on {
            return Ok(());
        }

        for &runbook_id in updated_ids {
            if writes_timing {
                if let Err(err) = self.plan_next_run(ctx, runbook_id).await {
                    tracing::error!(
                        runbook_id = %runbook_id,
                        error = %err,
                        "RunbookHooks: could not plan scheduleNextRunAt after update"
                    );
                }
            }

            if turns_webhook_on {
                if let Err(err) = ensure_webhook_secret_key(ctx, runbook_id).await {
                    tracing::error!(
                        runbook_id = %runbook_id,
                        error = %err,
                        "RunbookHooks: could not generate webhookSecretKey after update"
                    );
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn cron_validation_and_next_run_handles_dst_and_impossible_dates() -> TestResult {
        // Normalization & basic validity
        assert_eq!(
            validate_and_normalize_cron(&json!("  0   9 * *   mon-fri "))?,
            "0 9 * * mon-fri"
        );
        // 6-field expression refused
        assert!(validate_and_normalize_cron(&json!("0 * * * * *")).is_err());
        // Over 100 chars refused
        let too_long = format!("{} * * * *", "0,".repeat(60));
        assert!(validate_and_normalize_cron(&Value::String(too_long)).is_err());
        // Feb 31 never runs -> refused
        assert!(validate_and_normalize_cron(&json!("0 0 31 2 *")).is_err());
        // Feb 29 runs within 8 years -> accepted
        assert_eq!(
            validate_and_normalize_cron(&json!("0 0 29 2 *"))?,
            "0 0 29 2 *"
        );

        // Spring-forward in Europe/Berlin (2026-03-29 clocks skip 02:00 -> 03:00 CEST):
        // 02:30 runs once at 03:30 CEST (01:30 UTC).
        let cron = FiveFieldCron::parse("30 2 * * *")?;
        let berlin: Tz = "Europe/Berlin".parse()?;
        let after = Utc
            .with_ymd_and_hms(2026, 3, 29, 0, 0, 0)
            .single()
            .ok_or("anchor")?;
        let next = cron
            .next_run_in_tz(after, berlin)
            .ok_or("next spring-forward run")?;
        assert_eq!(
            next,
            Utc.with_ymd_and_hms(2026, 3, 29, 1, 30, 0)
                .single()
                .ok_or("expected spring-forward instant")?
        );

        // Fall-back in Europe/Berlin (2026-10-25 02:30 happens twice: 00:30 UTC & 01:30 UTC):
        // Fixed hour runs first pass only; every-hour runs both passes.
        let fixed_after = Utc
            .with_ymd_and_hms(2026, 10, 25, 0, 30, 0)
            .single()
            .ok_or("fall-back after")?;
        let next_fixed = cron
            .next_run_in_tz(fixed_after, berlin)
            .ok_or("next fixed fall-back run")?;
        // Skips second 02:30 on Oct 25, jumps to Oct 26 02:30 CET (01:30 UTC).
        assert_eq!(
            next_fixed,
            Utc.with_ymd_and_hms(2026, 10, 26, 1, 30, 0)
                .single()
                .ok_or("expected next day instant")?
        );

        let every_hour = FiveFieldCron::parse("30 * * * *")?;
        let next_hourly = every_hour
            .next_run_in_tz(fixed_after, berlin)
            .ok_or("next hourly fall-back run")?;
        // Runs at the second 02:30 on Oct 25 (01:30 UTC).
        assert_eq!(
            next_hourly,
            Utc.with_ymd_and_hms(2026, 10, 25, 1, 30, 0)
                .single()
                .ok_or("expected second pass instant")?
        );

        Ok(())
    }

    #[test]
    fn webhook_secret_key_shape_and_step_secret_checks() {
        let key = generate_webhook_secret_key();
        assert_eq!(key.len(), RUNBOOK_WEBHOOK_SECRET_KEY_LENGTH);
        assert!(is_webhook_secret_key_shape(&key));
        assert!(!is_webhook_secret_key_shape("too-short"));
        assert!(!is_webhook_secret_key_shape(&"=".repeat(43)));

        assert!(is_single_variable_reference("{{global.variables.SSH_KEY}}"));
        assert!(is_single_variable_reference(
            " {{ local.variables.TOKEN_1 }} "
        ));
        assert!(!is_single_variable_reference("raw-secret-password"));
        assert!(!is_single_variable_reference(
            "prefix {{global.variables.SSH_KEY}}"
        ));

        let bad_steps = json!([{
            "type": "SSH",
            "title": "Deploy",
            "config": { "signIn": "-----BEGIN PRIVATE KEY-----" }
        }]);
        assert!(get_step_secret_field_refusal(&bad_steps).is_some());

        let good_steps = json!([{
            "type": "SSH",
            "title": "Deploy",
            "config": { "signIn": "{{global.variables.DEPLOY_KEY}}" }
        }]);
        assert_eq!(get_step_secret_field_refusal(&good_steps), None);

        let cred_steps = json!([{
            "type": "Kubernetes",
            "title": "Rollout",
            "config": { "credentialId": Uuid::new_v4().to_string() }
        }]);
        assert!(get_removed_credential_refusal(&cred_steps, &[]).is_some());

        let unnamed_step = json!([{
            "type": "Kubernetes",
            "config": { "kubeconfig": "apiVersion: v1" }
        }]);
        assert!(get_step_secret_field_refusal(&unnamed_step)
            .as_deref()
            .is_some_and(|m| m.contains("of type Kubernetes")));

        let id1 = Uuid::new_v4().to_string();
        let dup_creds = json!([
            "skip-non-obj",
            { "type": "HTTP", "config": { "credentialId": id1 } },
            { "type": "SSH", "config": { "credentialId": id1 } },
            { "type": "Kubernetes", "config": { "credentialId": id1.to_uppercase() } }
        ]);
        assert_eq!(get_step_credential_ids(&dup_creds).len(), 1);
        let held = [HashSet::from([id1.to_ascii_lowercase()])];
        assert_eq!(get_removed_credential_refusal(&dup_creds, &held), None);
    }

    #[test]
    fn a_step_no_run_could_carry_out_is_refused_by_name() {
        let kinds = "Manual, JavaScript, HttpRequest, Bash, SSH, Kubernetes, AI";
        for step_type in RUNBOOK_STEP_TYPES {
            let steps = json!([{ "type": step_type }, { "stepType": step_type }]);
            assert_eq!(get_unknown_step_refusal(&steps), None);
        }
        for steps in [json!([]), Value::Null] {
            assert_eq!(get_unknown_step_refusal(&steps), None);
        }
        for (steps, refusal) in [
            (
                json!([{ "type": "Bash" }, { "type": "Kubectl", "title": " Restart " }]),
                format!("The step \"Restart\" has the type \"Kubectl\", which a runbook's step cannot have. A step's type is one of: {kinds}."),
            ),
            (
                json!([{ "type": "McpProxy" }]),
                format!("Step 1 of this runbook has the type \"McpProxy\", which a runbook's step cannot have. A step's type is one of: {kinds}."),
            ),
            (
                json!([{ "type": "httprequest", "title": "Ping" }]),
                format!("The step \"Ping\" has the type \"httprequest\", which a runbook's step cannot have. A step's type is one of: {kinds}."),
            ),
            (
                json!([{ "title": "Ping", "type": null }]),
                format!("The step \"Ping\" has no type. A step's type is one of: {kinds}."),
            ),
            (
                json!([{ "type": "Bash" }, null]),
                "Step 2 of this runbook is empty or is not a step. Give it a type and a title, or remove it.".to_string(),
            ),
            (
                json!({ "0": { "type": "Bash" } }),
                "A runbook's steps are a list. Send a list of steps.".to_string(),
            ),
        ] {
            assert_eq!(get_unknown_step_refusal(&steps), Some(refusal), "{steps}");
        }
    }

    #[test]
    fn http_step_certificate_save_validation_matches_node() {
        // Private keys are ALWAYS rejected, even when allowSelfSignedCertificates is true.
        let with_private_key = json!([{
            "type": "HttpRequest",
            "title": "Internal API",
            "config": {
                "allowSelfSignedCertificates": true,
                "caCertificate": "-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----"
            }
        }]);
        assert!(get_http_step_certificate_save_refusal(&with_private_key)
            .as_deref()
            .is_some_and(|m| m.contains("private key")));

        // Non-boolean allowSelfSignedCertificates is rejected.
        let string_bool = json!([{
            "type": "HttpRequest",
            "title": "Bad bool",
            "config": { "allowSelfSignedCertificates": "true" }
        }]);
        assert!(get_http_step_certificate_save_refusal(&string_bool)
            .as_deref()
            .is_some_and(|m| m.contains("allowSelfSignedCertificates")));

        // Single runbook variable reference is allowed.
        let var_ref = json!([{
            "type": "HttpRequest",
            "title": "Var CA",
            "config": { "caCertificate": "{{global.variables.INTERNAL_CA}}" }
        }]);
        assert_eq!(get_http_step_certificate_save_refusal(&var_ref), None);

        // Variable mixed with other text is rejected when checks are on.
        let mixed = json!([{
            "type": "HttpRequest",
            "title": "Mixed CA",
            "config": { "caCertificate": "prefix {{global.variables.INTERNAL_CA}}" }
        }]);
        assert!(get_http_step_certificate_save_refusal(&mixed)
            .as_deref()
            .is_some_and(|m| m.contains("beside other text")));

        // Invalid PEM text is rejected when checks are on, ignored when allowSelfSignedCertificates is true.
        let bad_pem = json!([{
            "type": "HttpRequest",
            "title": "Bad PEM",
            "config": { "caCertificate": "not a cert" }
        }]);
        assert!(get_http_step_certificate_save_refusal(&bad_pem)
            .as_deref()
            .is_some_and(|m| m.contains("not a certificate in PEM")));

        let bad_pem_skipped = json!([{
            "type": "HttpRequest",
            "title": "Skipped PEM",
            "config": { "allowSelfSignedCertificates": true, "caCertificate": "not a cert" }
        }]);
        assert_eq!(
            get_http_step_certificate_save_refusal(&bad_pem_skipped),
            None
        );

        // Non-string caCertificate is rejected.
        let non_text = json!([{
            "type": "HttpRequest",
            "title": "Number CA",
            "config": { "caCertificate": 123 }
        }]);
        assert!(get_http_step_certificate_save_refusal(&non_text)
            .as_deref()
            .is_some_and(|m| m.contains("not text")));
    }
}
