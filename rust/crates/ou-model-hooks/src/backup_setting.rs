//! Hooks for `BackupSetting` (Node's `BackupSettingService`).
//!
//! - Strips `secrets` from `select`, `query`, and returned rows for non-root callers.
//! - Requires `is_root || is_master_admin` for create and update (`NotAuthorized`).
//! - Rejects non-root writes to server bookkeeping columns (`nextBackupAt`, `lastFailureNotifiedAt`,
//!   `retryBackupAt`, `nextDrillAt`).
//! - Enforces singleton constraint (`count > 0` => `BadData` on create).
//! - Validates `destinationType`, `frequency`, `timeOfDay` (`HH:MM`), `dayOfWeek` (`0..=6`), and
//!   `retentionInDays` (`1..=3650`).
//! - Defaults `isEnabled = true` and `includesClickhouse = true`, computes `nextBackupAt`, and
//!   clears `nextDrillAt` whenever schedule, destination, or enablement changes.

use crate::js;
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveTime, TimeZone, Timelike, Utc};
use ou_db_pg::{
    CreateBy, DbError, FindBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnFind,
    OnUpdate, PgRow, UpdateBy,
};
use serde_json::{Map, Value};

const BOOKKEEPING_COLUMNS: &[&str] = &[
    "nextBackupAt",
    "lastFailureNotifiedAt",
    "retryBackupAt",
    "nextDrillAt",
];

const VALID_FREQUENCIES: &[&str] = &[
    "every-hour",
    "every-6-hours",
    "every-12-hours",
    "daily",
    "weekly",
];

const VALID_DESTINATION_TYPES: &[&str] = &[
    "s3",
    "s3-compatible",
    "google-cloud-storage",
    "azure-blob-storage",
];

const SCHEDULE_OR_DEST_COLUMNS: &[&str] = &[
    "isEnabled",
    "isDrillEnabled",
    "frequency",
    "timeOfDay",
    "dayOfWeek",
    "destinationType",
    "destinationProvider",
    "config",
    "secrets",
];

const MIN_RETENTION_DAYS: i64 = 1;
const MAX_RETENTION_DAYS: i64 = 3650;

/// Model hooks for `BackupSetting`.
#[derive(Debug, Default, Clone, Copy)]
pub struct BackupSettingHooks;

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn require_admin_or_root(props: &InteractionProps) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        Ok(())
    } else {
        Err(DbError::NotAuthorized(
            "Only master administrators can manage backup settings.".to_string(),
        ))
    }
}

fn reject_bookkeeping_writes(data: &PgRow, props: &InteractionProps) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    for col in BOOKKEEPING_COLUMNS {
        if data.contains_key(*col) {
            return Err(DbError::BadData(format!(
                "BackupSetting column '{col}' is managed by the server and cannot be set directly."
            )));
        }
    }
    Ok(())
}

fn validate_destination_type(val: &Value) -> Result<String, DbError> {
    let Some(s) = val.as_str() else {
        return Err(DbError::BadData(
            "destinationType must be a valid backup destination type.".to_string(),
        ));
    };
    let trimmed = js::trim(s);
    if !VALID_DESTINATION_TYPES.contains(&trimmed) {
        return Err(DbError::BadData(format!(
            "Invalid backup destinationType '{trimmed}'. Valid types are: {}.",
            VALID_DESTINATION_TYPES.join(", ")
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_frequency(val: &Value) -> Result<String, DbError> {
    let Some(s) = val.as_str() else {
        return Err(DbError::BadData(
            "frequency must be a valid backup schedule frequency.".to_string(),
        ));
    };
    let trimmed = js::trim(s);
    if !VALID_FREQUENCIES.contains(&trimmed) {
        return Err(DbError::BadData(format!(
            "Invalid backup frequency '{trimmed}'. Valid values are: {}.",
            VALID_FREQUENCIES.join(", ")
        )));
    }
    Ok(trimmed.to_string())
}

/// Parses `"HH:MM"` with `00 <= HH <= 23` and `00 <= MM <= 59`.
fn parse_time_of_day(raw: &str) -> Result<(u32, u32), DbError> {
    let trimmed = js::trim(raw);
    let bytes = trimmed.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return Err(DbError::BadData(
            "timeOfDay must be formatted as HH:MM in 24-hour time (00:00 to 23:59).".to_string(),
        ));
    }
    let hour: u32 = trimmed[0..2].parse().map_err(|_| {
        DbError::BadData(
            "timeOfDay must be formatted as HH:MM in 24-hour time (00:00 to 23:59).".to_string(),
        )
    })?;
    let minute: u32 = trimmed[3..5].parse().map_err(|_| {
        DbError::BadData(
            "timeOfDay must be formatted as HH:MM in 24-hour time (00:00 to 23:59).".to_string(),
        )
    })?;
    if hour > 23 || minute > 59 {
        return Err(DbError::BadData(
            "timeOfDay must be between 00:00 and 23:59.".to_string(),
        ));
    }
    Ok((hour, minute))
}

fn validate_time_of_day(val: &Value) -> Result<String, DbError> {
    let Some(s) = val.as_str() else {
        return Err(DbError::BadData(
            "timeOfDay must be a string in HH:MM format.".to_string(),
        ));
    };
    let (h, m) = parse_time_of_day(s)?;
    Ok(format!("{h:02}:{m:02}"))
}

fn parse_whole_i64(field: &str, val: &Value) -> Result<i64, DbError> {
    match val {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64
                {
                    Ok(f as i64)
                } else {
                    Err(DbError::BadData(format!("{field} must be a whole number.")))
                }
            } else {
                Err(DbError::BadData(format!("{field} must be a whole number.")))
            }
        }
        _ => Err(DbError::BadData(format!("{field} must be a whole number."))),
    }
}

fn validate_day_of_week(val: &Value) -> Result<i64, DbError> {
    let day = parse_whole_i64("dayOfWeek", val)?;
    if !(0..=6).contains(&day) {
        return Err(DbError::BadData(
            "dayOfWeek must be an integer between 0 (Sunday) and 6 (Saturday).".to_string(),
        ));
    }
    Ok(day)
}

fn validate_retention_days(val: &Value) -> Result<i64, DbError> {
    let days = parse_whole_i64("retentionInDays", val)?;
    if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&days) {
        return Err(DbError::BadData(format!(
            "retentionInDays must be between {MIN_RETENTION_DAYS} and {MAX_RETENTION_DAYS}."
        )));
    }
    Ok(days)
}

/// Computes the next UTC backup timestamp strictly after `now` for the given schedule.
pub fn compute_next_backup_at(
    now: DateTime<Utc>,
    frequency: &str,
    time_of_day: &str,
    day_of_week: i64,
) -> DateTime<Utc> {
    let (hour, minute) = parse_time_of_day(time_of_day).unwrap_or((2, 0));

    match frequency {
        "every-hour" => {
            let candidate = Utc
                .with_ymd_and_hms(now.year(), now.month(), now.day(), now.hour(), minute, 0)
                .single()
                .unwrap_or(now);
            if candidate > now {
                candidate
            } else {
                candidate + ChronoDuration::hours(1)
            }
        }
        "every-6-hours" => next_interval_hour(now, 6, minute),
        "every-12-hours" => next_interval_hour(now, 12, minute),
        "weekly" => {
            let target_wd = day_of_week.clamp(0, 6) as u32; // 0 = Sun .. 6 = Sat
            let current_wd = now.weekday().num_days_from_sunday();
            let days_ahead = (target_wd + 7 - current_wd) % 7;
            let time = NaiveTime::from_hms_opt(hour, minute, 0).unwrap_or(NaiveTime::MIN);
            let date = now.date_naive() + ChronoDuration::days(i64::from(days_ahead));
            let candidate = Utc.from_utc_datetime(&date.and_time(time));
            if candidate > now {
                candidate
            } else {
                candidate + ChronoDuration::days(7)
            }
        }
        _ => {
            // "daily"
            let time = NaiveTime::from_hms_opt(hour, minute, 0).unwrap_or(NaiveTime::MIN);
            let candidate = Utc.from_utc_datetime(&now.date_naive().and_time(time));
            if candidate > now {
                candidate
            } else {
                candidate + ChronoDuration::days(1)
            }
        }
    }
}

fn next_interval_hour(now: DateTime<Utc>, step_hours: u32, minute: u32) -> DateTime<Utc> {
    let base_hour = (now.hour() / step_hours) * step_hours;
    let candidate = Utc
        .with_ymd_and_hms(now.year(), now.month(), now.day(), base_hour, minute, 0)
        .single()
        .unwrap_or(now);
    if candidate > now {
        candidate
    } else {
        candidate + ChronoDuration::hours(i64::from(step_hours))
    }
}

#[async_trait]
impl ModelHooks for BackupSettingHooks {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if !find_by.props.is_root {
            if let Some(select) = find_by.select.as_mut() {
                select.remove("secrets");
            }
            find_by.query.remove("secrets");
        }
        Ok(OnFind::new(find_by))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        if !on_find.find_by.props.is_root {
            for row in &mut rows {
                row.remove("secrets");
            }
        }
        Ok(rows)
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        require_admin_or_root(&create_by.props)?;
        reject_bookkeeping_writes(&create_by.data, &create_by.props)?;

        let existing = ctx
            .service
            .count_by(ctx.table, Map::new(), None, &root_no_hooks(), false)
            .await?
            .count;
        if existing > 0 {
            return Err(DbError::BadData(
                "Backup settings already exist. Update the existing configuration instead."
                    .to_string(),
            ));
        }

        let Some(dest_val) = create_by.data.get("destinationType").cloned() else {
            return Err(DbError::BadData(
                "destinationType is required when creating backup settings.".to_string(),
            ));
        };
        let dest = validate_destination_type(&dest_val)?;
        create_by
            .data
            .insert("destinationType".to_string(), Value::String(dest));

        let frequency = match create_by.data.get("frequency").cloned() {
            Some(v) if !v.is_null() => validate_frequency(&v)?,
            _ => "daily".to_string(),
        };
        create_by
            .data
            .insert("frequency".to_string(), Value::String(frequency));

        let time_of_day = match create_by.data.get("timeOfDay").cloned() {
            Some(v) if !v.is_null() => validate_time_of_day(&v)?,
            _ => "02:00".to_string(),
        };
        create_by
            .data
            .insert("timeOfDay".to_string(), Value::String(time_of_day));

        let day_of_week = match create_by.data.get("dayOfWeek").cloned() {
            Some(v) if !v.is_null() => validate_day_of_week(&v)?,
            _ => 0,
        };
        create_by
            .data
            .insert("dayOfWeek".to_string(), Value::from(day_of_week));

        let retention = match create_by.data.get("retentionInDays").cloned() {
            Some(v) if !v.is_null() => validate_retention_days(&v)?,
            _ => 30,
        };
        create_by
            .data
            .insert("retentionInDays".to_string(), Value::from(retention));

        if !create_by.data.contains_key("isEnabled")
            || create_by.data.get("isEnabled").is_some_and(Value::is_null)
        {
            create_by
                .data
                .insert("isEnabled".to_string(), Value::Bool(true));
        }

        if !create_by.data.contains_key("includesClickhouse")
            || create_by
                .data
                .get("includesClickhouse")
                .is_some_and(Value::is_null)
        {
            create_by
                .data
                .insert("includesClickhouse".to_string(), Value::Bool(true));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &mut on_create.create_by.data;
        if data.contains_key("nextBackupAt") && on_create.create_by.props.is_root {
            return Ok(());
        }
        let is_enabled = data
            .get("isEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if is_enabled {
            let frequency = data
                .get("frequency")
                .and_then(Value::as_str)
                .unwrap_or("daily");
            let time_of_day = data
                .get("timeOfDay")
                .and_then(Value::as_str)
                .unwrap_or("02:00");
            let day_of_week = data.get("dayOfWeek").and_then(Value::as_i64).unwrap_or(0);
            let next = compute_next_backup_at(Utc::now(), frequency, time_of_day, day_of_week);
            data.insert("nextBackupAt".to_string(), Value::String(next.to_rfc3339()));
        } else {
            data.insert("nextBackupAt".to_string(), Value::Null);
        }
        Ok(())
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        require_admin_or_root(&update_by.props)?;
        reject_bookkeeping_writes(&update_by.data, &update_by.props)?;

        if let Some(val) = update_by.data.get("destinationType").cloned() {
            let dest = validate_destination_type(&val)?;
            update_by
                .data
                .insert("destinationType".to_string(), Value::String(dest));
        }
        if let Some(val) = update_by.data.get("frequency").cloned() {
            let freq = validate_frequency(&val)?;
            update_by
                .data
                .insert("frequency".to_string(), Value::String(freq));
        }
        if let Some(val) = update_by.data.get("timeOfDay").cloned() {
            let tod = validate_time_of_day(&val)?;
            update_by
                .data
                .insert("timeOfDay".to_string(), Value::String(tod));
        }
        if let Some(val) = update_by.data.get("dayOfWeek").cloned() {
            let dow = validate_day_of_week(&val)?;
            update_by
                .data
                .insert("dayOfWeek".to_string(), Value::from(dow));
        }
        if let Some(val) = update_by.data.get("retentionInDays").cloned() {
            let days = validate_retention_days(&val)?;
            update_by
                .data
                .insert("retentionInDays".to_string(), Value::from(days));
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let touches_schedule_or_dest = SCHEDULE_OR_DEST_COLUMNS
            .iter()
            .any(|col| update_by.data.contains_key(*col));
        if !touches_schedule_or_dest {
            return Ok(());
        }

        let select = Map::from_iter([
            ("isEnabled".to_string(), Value::Bool(true)),
            ("frequency".to_string(), Value::Bool(true)),
            ("timeOfDay".to_string(), Value::Bool(true)),
            ("dayOfWeek".to_string(), Value::Bool(true)),
        ]);
        let found = ctx
            .service
            .find_by(
                ctx.table,
                update_by.query.clone(),
                Some(&select),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await?;
        let existing = found.rows.first();

        let is_enabled = update_by
            .data
            .get("isEnabled")
            .and_then(Value::as_bool)
            .or_else(|| {
                existing
                    .and_then(|r| r.get("isEnabled"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(true);
        let frequency = update_by
            .data
            .get("frequency")
            .and_then(Value::as_str)
            .or_else(|| {
                existing
                    .and_then(|r| r.get("frequency"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("daily")
            .to_string();
        let time_of_day = update_by
            .data
            .get("timeOfDay")
            .and_then(Value::as_str)
            .or_else(|| {
                existing
                    .and_then(|r| r.get("timeOfDay"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("02:00")
            .to_string();
        let day_of_week = update_by
            .data
            .get("dayOfWeek")
            .and_then(Value::as_i64)
            .or_else(|| {
                existing
                    .and_then(|r| r.get("dayOfWeek"))
                    .and_then(Value::as_i64)
            })
            .unwrap_or(0);

        if !(update_by.props.is_root && update_by.data.contains_key("nextBackupAt")) {
            if is_enabled {
                let next =
                    compute_next_backup_at(Utc::now(), &frequency, &time_of_day, day_of_week);
                update_by
                    .data
                    .insert("nextBackupAt".to_string(), Value::String(next.to_rfc3339()));
            } else {
                update_by
                    .data
                    .insert("nextBackupAt".to_string(), Value::Null);
            }
        }

        if !(update_by.props.is_root && update_by.data.contains_key("nextDrillAt")) {
            update_by
                .data
                .insert("nextDrillAt".to_string(), Value::Null);
        }

        Ok(())
    }
}
