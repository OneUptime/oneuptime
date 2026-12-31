//! Hooks for `BackupSetting` (`BackupSettingService`): the instance's backup settings, one row
//! that a master admin sets up.
//!
//! What is saved is what a backup can run with: a storage OneUptime does not know, a missing
//! credential, an address it never connects to or a time that is not one is refused when it is
//! saved, not at night.
//!
//! Credentials are written and never read back, not even by a master admin: one sent replaces
//! the stored one, an empty one keeps it, `null` removes it, and another storage starts from
//! none. A schedule that is saved, or backups turned back on, moves the next backup to the
//! schedule's next time.

mod destination;

use self::destination::{merge_secrets, read_object, storage_of, Destination};
use crate::js;
use async_trait::async_trait;
use chrono::{DateTime, Datelike, NaiveTime, Utc};
use ou_db_pg::{
    CreateBy, DbError, FindBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnFind,
    OnUpdate, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};

const REFUSED_MESSAGE: &str = "Only a master admin can set up the instance's backups.";
const EXISTS_MESSAGE: &str = "Backups are already set up. Edit the backup settings instead.";
const GONE_MESSAGE: &str = "The backup settings no longer exist.";

/// The columns the scheduler keeps (`BACKUP_SETTING_BOOKKEEPING_COLUMNS`).
const BOOKKEEPING_COLUMNS: [&str; 4] = [
    "nextBackupAt",
    "lastFailureNotifiedAt",
    "retryBackupAt",
    "nextDrillAt",
];

const DESTINATION_COLUMNS: [&str; 4] = [
    "destinationType",
    "destinationProvider",
    "config",
    "secrets",
];

/// A change to any of these moves the next backup.
const SCHEDULE_COLUMNS: [&str; 3] = ["frequency", "timeOfDay", "dayOfWeek"];

const FREQUENCIES: [&str; 5] = [
    "every-hour",
    "every-6-hours",
    "every-12-hours",
    "daily",
    "weekly",
];

/// 02:00 UTC: night in Europe and the Americas, when little changes.
const DEFAULT_TIME_OF_DAY: (i64, i64) = (2, 0);

const MIN_RETENTION_IN_DAYS: i64 = 1;
/// Ten years: longer than any retention a compliance rule asks for.
const MAX_RETENTION_IN_DAYS: i64 = 3650;

const HOUR_IN_MS: i64 = 60 * 60 * 1000;
const DAY_IN_MS: i64 = 24 * HOUR_IN_MS;

fn refused(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// `02:00` as its hour and minutes (`parseBackupTimeOfDay`): one or two digits for the hour and
/// two for the minutes.
fn parse_time_of_day(text: &str) -> Option<(i64, i64)> {
    let (hours, minutes) = js::trim(text).split_once(':')?;
    let is_digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    if !(1..=2).contains(&hours.len()) || minutes.len() != 2 {
        return None;
    }
    if !is_digits(hours) || !is_digits(minutes) {
        return None;
    }
    let (hours, minutes) = (hours.parse().ok()?, minutes.parse().ok()?);
    (hours <= 23 && minutes <= 59).then_some((hours, minutes))
}

/// When backups run, and how long they are kept (`BackupSchedule`).
struct Schedule {
    frequency: String,
    time_of_day: String,
    day_of_week: i64,
    retention_in_days: i64,
}

impl Schedule {
    /// The schedule a save keeps (`validateSchedule`), each part `read` by its column: one left
    /// out is the default, and one that is none is refused.
    fn checked<'a>(read: impl Fn(&str) -> Option<&'a Value>) -> Result<Self, DbError> {
        let given = |column: &str| read(column).filter(|value| !value.is_null());
        // A form's numbers may be text.
        let whole = |column: &str, default: i64| match given(column) {
            None => Some(default),
            Some(Value::String(text)) if js::trim(text).is_empty() => None,
            Some(value @ (Value::String(_) | Value::Number(_))) => {
                let number = js::to_number(value);
                (number.fract() == 0.0 && number.abs() < 1e9).then_some(number as i64)
            }
            Some(_) => None,
        };

        let frequency = given("frequency").map_or(Some("daily"), Value::as_str);
        let Some(frequency) = frequency.filter(|frequency| FREQUENCIES.contains(frequency)) else {
            return Err(refused(
                "Frequency must be one of: every-hour, every-6-hours, every-12-hours, daily or weekly.",
            ));
        };
        let time_of_day = match given("timeOfDay") {
            None => Some(DEFAULT_TIME_OF_DAY),
            Some(Value::String(text)) if text.is_empty() => Some(DEFAULT_TIME_OF_DAY),
            Some(time) => time.as_str().and_then(parse_time_of_day),
        };
        let Some((hours, minutes)) = time_of_day else {
            return Err(refused(
                "Time must be a time of day as HH:MM, from 00:00 to 23:59 (UTC).",
            ));
        };
        let Some(day_of_week) = whole("dayOfWeek", 0).filter(|day| (0..=6).contains(day)) else {
            return Err(refused(
                "Day must be a day of the week, from 0 (Sunday) to 6 (Saturday).",
            ));
        };
        let days = MIN_RETENTION_IN_DAYS..=MAX_RETENTION_IN_DAYS;
        let retention = whole("retentionInDays", 30).filter(|kept| days.contains(kept));
        let Some(retention_in_days) = retention else {
            return Err(refused(format!(
                "Keep backups for must be a whole number of days from {MIN_RETENTION_IN_DAYS} to {MAX_RETENTION_IN_DAYS}."
            )));
        };
        Ok(Self {
            frequency: frequency.to_string(),
            time_of_day: format!("{hours:02}:{minutes:02}"),
            day_of_week,
            retention_in_days,
        })
    }

    /// Its columns, as they are stored.
    fn columns(&self) -> [(&'static str, Value); 4] {
        [
            ("frequency", json!(self.frequency)),
            ("timeOfDay", json!(self.time_of_day)),
            ("dayOfWeek", json!(self.day_of_week)),
            ("retentionInDays", json!(self.retention_in_days)),
        ]
    }

    fn next_backup_at(&self) -> Value {
        let now = Utc::now();
        let next =
            compute_next_backup_at(now, &self.frequency, &self.time_of_day, self.day_of_week);
        json!(next.to_rfc3339())
    }
}

/// The first backup of a schedule after `now` (`getNextBackupAt`), in UTC: every hour at the
/// time's minutes; every 6 or 12 hours at the time and from it on (02:00: 02:00, 08:00, 14:00
/// and 20:00); daily at the time; weekly at the time on the day of the week (0 is Sunday). A
/// time that is none is 02:00, so a damaged setting never stops backups.
pub fn compute_next_backup_at(
    now: DateTime<Utc>,
    frequency: &str,
    time_of_day: &str,
    day_of_week: i64,
) -> DateTime<Utc> {
    let (hours, minutes) = parse_time_of_day(time_of_day).unwrap_or(DEFAULT_TIME_OF_DAY);
    let midnight = now.date_naive().and_time(NaiveTime::MIN).and_utc();
    let today = midnight.timestamp_millis() + (hours * 60 + minutes) * 60 * 1000;
    // One of the times it runs at, and how far apart they are.
    let (one, apart) = match frequency {
        "every-hour" => (today, HOUR_IN_MS),
        "every-6-hours" => (today, 6 * HOUR_IN_MS),
        "every-12-hours" => (today, 12 * HOUR_IN_MS),
        "weekly" => {
            let day = Some(day_of_week).filter(|day| (0..=6).contains(day));
            let days_since_sunday = i64::from(now.weekday().num_days_from_sunday());
            let days_ahead = day.unwrap_or(0) - days_since_sunday;
            (today + days_ahead * DAY_IN_MS, 7 * DAY_IN_MS)
        }
        _ => (today, DAY_IN_MS),
    };
    let passed = (now.timestamp_millis() - one).div_euclid(apart);
    DateTime::from_timestamp_millis(one + (passed + 1) * apart).unwrap_or(now)
}

fn check_writer(data: &PgRow, props: &InteractionProps) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    if !props.is_master_admin {
        return Err(DbError::NotAuthorized(REFUSED_MESSAGE.to_string()));
    }
    if touches(data, &BOOKKEEPING_COLUMNS) {
        return Err(refused(
            "When the next backup runs and when admins were last told of a failure are written by OneUptime.",
        ));
    }
    Ok(())
}

fn touches(data: &PgRow, columns: &[&str]) -> bool {
    columns.iter().any(|column| data.contains_key(*column))
}

/// Checks the destination `data` leaves, over the `stored` one, and puts it into `data` as it
/// is stored (`validateDestination`).
async fn check_destination(data: &mut PgRow, stored: &PgRow) -> Result<(), DbError> {
    let given = |column: &str| data.get(column).filter(|value| !value.is_null());
    let stored_type = stored.get("destinationType").unwrap_or(&Value::Null);
    let destination_type = given("destinationType").unwrap_or(stored_type);
    let storage = storage_of(destination_type)?;
    // What is stored for another storage is none of this one's.
    let same_storage = stored_type == storage.kind;
    let kept = |column: &str| stored.get(column).filter(|_| same_storage);
    let provider = data.get("destinationProvider");
    let config = data.get("config").or_else(|| kept("config"));
    let given_secrets = read_object(data.get("secrets"), "Credentials")?;
    let stored_secrets = read_object(kept("secrets"), "Credentials")?;
    let destination = Destination::checked(
        storage,
        provider.or_else(|| kept("destinationProvider")),
        &read_object(config, "Configuration")?,
        &merge_secrets(storage, stored_secrets, given_secrets.clone())?,
    )?;
    if same_storage {
        let was_at = read_object(kept("config"), "Configuration")?;
        crate::saved_credentials::BACKUP_SETTING
            .check_documents(
                (&was_at, destination.config()),
                (destination.secrets(), &given_secrets),
                |key| destination.secret_title(key),
            )
            .map_err(DbError::BadData)?;
    }
    destination.check_address_allowed().await?;
    destination.write_to(data);
    Ok(())
}

/// Model hooks for `BackupSetting`.
#[derive(Debug, Default, Clone, Copy)]
pub struct BackupSettingHooks;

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
        check_writer(&create_by.data, &create_by.props)?;
        let root = InteractionProps::root_no_hooks();
        let existing = ctx
            .service
            .count_by(ctx.table, Map::new(), None, &root, false)
            .await?;
        if existing.count > 0 {
            return Err(refused(EXISTS_MESSAGE));
        }

        let data = &mut create_by.data;
        check_destination(data, &Map::new()).await?;
        let schedule = Schedule::checked(|column| data.get(column))?;
        for (column, value) in schedule.columns() {
            data.insert(column.to_string(), value);
        }
        // Settings saved without saying so back up on the schedule: that is why they were saved.
        for column in ["isEnabled", "includesClickhouse"] {
            if data.get(column).is_none_or(Value::is_null) {
                data.insert(column.to_string(), json!(true));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    /// The next backup is OneUptime's to write, once the create is permitted.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &mut on_create.create_by.data;
        let next = Schedule::checked(|column| data.get(column))?.next_backup_at();
        data.insert("nextBackupAt".to_string(), next);
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_writer(&update_by.data, &update_by.props)?;
        let touches_destination = touches(&update_by.data, &DESTINATION_COLUMNS);
        // Turning the schedule back on starts it from now, not from a missed time.
        let turns_on = update_by.data.get("isEnabled") == Some(&json!(true));
        let moves_schedule = turns_on || touches(&update_by.data, &SCHEDULE_COLUMNS);
        let checks_schedule = moves_schedule || touches(&update_by.data, &["retentionInDays"]);
        if !touches_destination && !checks_schedule {
            return Ok(OnUpdate::new(update_by));
        }

        let select = ["_id", "retentionInDays"]
            .into_iter()
            .chain(DESTINATION_COLUMNS)
            .chain(SCHEDULE_COLUMNS)
            .map(|column| (column.to_string(), json!(true)))
            .collect();
        let found = ctx
            .service
            .find_one_row_and_hold_update_to_it(ctx.table, &mut update_by, &select)
            .await?;
        if found.writes_more {
            return Err(refused("Backup settings can only be updated by their ID."));
        }
        let stored = found.row.ok_or_else(|| refused(GONE_MESSAGE))?;

        let data = &mut update_by.data;
        if touches_destination {
            check_destination(data, &stored).await?;
        }
        if checks_schedule {
            let schedule = Schedule::checked(|column| {
                let sent = data.get(column).filter(|value| !value.is_null());
                sent.or_else(|| stored.get(column))
            })?;
            for (column, value) in schedule.columns() {
                if let Some(sent) = data.get_mut(column) {
                    *sent = value;
                }
            }
            if moves_schedule {
                // The weekly restore drill follows the new schedule: the scheduler sets its next
                // time (#12907).
                update_by.server_set_columns.extend([
                    ("nextBackupAt".to_string(), schedule.next_backup_at()),
                    ("nextDrillAt".to_string(), Value::Null),
                ]);
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(schedule: (&str, &str, i64), after: &str) -> Result<String, chrono::ParseError> {
        let (frequency, time_of_day, day_of_week) = schedule;
        let next = compute_next_backup_at(after.parse()?, frequency, time_of_day, day_of_week);
        Ok(next.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
    }

    /// Each moment asked from, and the one Node expects (`BackupSchedule.test.ts`): 2026-10-24
    /// is a Saturday.
    #[test]
    fn the_next_backup_is_the_schedules_first_time_after_now() -> Result<(), chrono::ParseError> {
        let daily = ("daily", "02:00", 0);
        let hourly = ("every-hour", "07:30", 0);
        let six = ("every-6-hours", "02:00", 0);
        let six_late = ("every-6-hours", "21:00", 0);
        let twelve = ("every-12-hours", "02:00", 0);
        for (schedule, after, expected) in [
            (daily, "2026-10-24T01:59:00Z", "2026-10-24T02:00:00.000Z"),
            (daily, "2026-10-24T02:00:00Z", "2026-10-25T02:00:00.000Z"),
            (
                daily,
                "2026-10-24T23:59:59.999Z",
                "2026-10-25T02:00:00.000Z",
            ),
            (daily, "2026-12-31T22:00:00Z", "2027-01-01T02:00:00.000Z"),
            (daily, "2028-02-28T05:00:00Z", "2028-02-29T02:00:00.000Z"),
            (hourly, "2026-10-24T00:10:00Z", "2026-10-24T00:30:00.000Z"),
            (hourly, "2026-10-24T10:30:00Z", "2026-10-24T11:30:00.000Z"),
            (hourly, "2026-10-24T23:45:00Z", "2026-10-25T00:30:00.000Z"),
            (six, "2026-10-24T01:00:00Z", "2026-10-24T02:00:00.000Z"),
            (six, "2026-10-24T08:00:00Z", "2026-10-24T14:00:00.000Z"),
            (six, "2026-10-24T09:00:00Z", "2026-10-24T14:00:00.000Z"),
            (six, "2026-10-24T20:00:00Z", "2026-10-25T02:00:00.000Z"),
            (six_late, "2026-10-24T01:00:00Z", "2026-10-24T03:00:00.000Z"),
            (six_late, "2026-10-24T16:00:00Z", "2026-10-24T21:00:00.000Z"),
            (twelve, "2026-10-24T00:00:00Z", "2026-10-24T02:00:00.000Z"),
            (twelve, "2026-10-24T03:00:00Z", "2026-10-24T14:00:00.000Z"),
            (twelve, "2026-10-24T14:00:00Z", "2026-10-25T02:00:00.000Z"),
            // A damaged setting never stops backups.
            (
                ("daily", "25:99", 0),
                "2026-10-24T12:00:00Z",
                "2026-10-25T02:00:00.000Z",
            ),
            (
                ("monthly", "02:00", 0),
                "2026-10-24T12:00:00Z",
                "2026-10-25T02:00:00.000Z",
            ),
        ] {
            assert_eq!(
                next(schedule, after)?,
                expected,
                "{schedule:?} from {after}"
            );
        }
        for (day_of_week, after, expected) in [
            (0, "2026-10-24T12:00:00Z", "2026-10-25T02:00:00.000Z"),
            (6, "2026-10-24T01:00:00Z", "2026-10-24T02:00:00.000Z"),
            (6, "2026-10-24T02:00:00Z", "2026-10-31T02:00:00.000Z"),
            (3, "2026-10-24T12:00:00Z", "2026-10-28T02:00:00.000Z"),
            (5, "2026-10-31T12:00:00Z", "2026-11-06T02:00:00.000Z"),
            (9, "2026-10-24T12:00:00Z", "2026-10-25T02:00:00.000Z"),
        ] {
            let weekly = ("weekly", "02:00", day_of_week);
            assert_eq!(next(weekly, after)?, expected, "{weekly:?} from {after}");
        }
        Ok(())
    }

    #[test]
    fn a_time_of_day_is_an_hour_and_two_digits_of_minutes() {
        for (text, time) in [
            ("02:00", Some((2, 0))),
            ("2:00", Some((2, 0))),
            ("23:59", Some((23, 59))),
            (" 14:30 ", Some((14, 30))),
            ("24:00", None),
            ("12:60", None),
            ("7:5", None),
            ("07:05:00", None),
            ("0700", None),
            ("-1:00", None),
            ("ab:cd", None),
            ("", None),
            (":00", None),
            ("123:00", None),
            ("12:5a", None),
        ] {
            assert_eq!(parse_time_of_day(text), time, "{text}");
        }
    }

    #[test]
    fn a_schedule_is_kept_as_it_is_stored_and_refused_with_the_field_named() {
        let kept = |schedule: Value| {
            let refused = |err: DbError| err.to_string();
            Schedule::checked(|column| schedule.get(column))
                .map(|schedule| json!(schedule.columns().map(|(_, value)| value)))
                .map_err(refused)
        };
        // What is left out is the default, and a form's numbers may be text.
        assert_eq!(kept(json!({})), Ok(json!(["daily", "02:00", 0, 30])));
        assert_eq!(
            kept(
                json!({ "frequency": "weekly", "timeOfDay": "7:05", "dayOfWeek": "3",
                         "retentionInDays": "14" })
            ),
            Ok(json!(["weekly", "07:05", 3, 14]))
        );
        assert_eq!(
            kept(json!({ "frequency": null, "timeOfDay": "", "dayOfWeek": 6.0 })),
            Ok(json!(["daily", "02:00", 6, 30]))
        );
        for (schedule, named) in [
            (
                json!({ "frequency": "monthly" }),
                "Frequency must be one of",
            ),
            (
                json!({ "timeOfDay": "25:00" }),
                "Time must be a time of day",
            ),
            (json!({ "timeOfDay": 7 }), "Time must be a time of day"),
            (json!({ "dayOfWeek": 7 }), "Day must be a day of the week"),
            (json!({ "dayOfWeek": 1.5 }), "Day must be a day of the week"),
            (json!({ "dayOfWeek": " " }), "Day must be a day of the week"),
            (
                json!({ "retentionInDays": 3651 }),
                "Keep backups for must be a whole number of days from 1 to 3650.",
            ),
            (json!({ "retentionInDays": "ten" }), "Keep backups for"),
        ] {
            let given = kept(schedule.clone());
            assert!(
                given.as_ref().is_err_and(|err| err.contains(named)),
                "{schedule}: {given:?}"
            );
        }
    }
}
