//! What backups are named, when they run, and the words both use (Node's
//! `Common/Types/Backup/BackupSchedule.ts` and `BackupManifest.ts`).

use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Utc};
use ou_config::js;
use serde_json::{Map, Value};
use std::fmt;
use uuid::Uuid;

/// Node `BACKUP_MANIFEST_SCHEMA_VERSION`.
pub const BACKUP_MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Node `BACKUP_MANIFEST_FILE_NAME`.
pub const BACKUP_MANIFEST_FILE_NAME: &str = "manifest.json";
/// Node `BACKUP_POSTGRES_FILE_NAME`.
pub const BACKUP_POSTGRES_FILE_NAME: &str = "postgres.dump";
/// Node `BACKUP_CLICKHOUSE_FOLDER_NAME`.
pub const BACKUP_CLICKHOUSE_FOLDER_NAME: &str = "clickhouse/";
/// Node `BACKUP_POSTGRES_FORMAT`.
pub const BACKUP_POSTGRES_FORMAT: &str = "pg_dump-custom";
/// Node `BACKUP_DEFAULT_FOLDER`.
pub const BACKUP_DEFAULT_FOLDER: &str = "oneuptime/backups/";
/// Node `GOOGLE_CLOUD_STORAGE_S3_ENDPOINT`.
pub const GOOGLE_CLOUD_STORAGE_S3_ENDPOINT: &str = "https://storage.googleapis.com";
/// Node `STALE_RUN_AFTER_IN_MS` in seconds (`3` minutes).
pub const BACKUP_STALE_RUN_SECS: i64 = 180;
/// Node `BACKUP_RETRY_DELAY_IN_MS` in seconds (`10` minutes).
pub const BACKUP_RETRY_DELAY_SECS: i64 = 600;
/// How long nothing may be added to what a stopped backup wrote before it is deleted, in hours.
/// It may be written still: by ClickHouse, which goes on after a restart, or by another server,
/// whose database this one's is a copy of.
pub(crate) const BACKUP_LEFT_OVER_QUIET_HOURS: i64 = 6;
/// Node `BACKUP_LICENSE_REQUIRED_MESSAGE`.
pub const BACKUP_LICENSE_REQUIRED_MESSAGE: &str =
    "Backups need an Enterprise license that includes backups. Restoring and deleting backups still work.";

/// A setting's text, when it has any.
pub(crate) fn cfg_str<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// An error's words, as they are: what `.map_err(said)` keeps of it.
pub(crate) fn said(err: impl fmt::Display) -> String {
    err.to_string()
}

/// The folder backups go to, as an object key starts (Node's `BackupSettingsUtil.getFolder`): the
/// setting without slashes around it and one after it, or the default folder where it names none.
pub fn normalize_backup_folder(raw: Option<&str>) -> String {
    match js::trim(raw.unwrap_or_default()).trim_matches('/') {
        "" => BACKUP_DEFAULT_FOLDER.to_string(),
        folder => format!("{folder}/"),
    }
}

// ============================================================================
// Schedule & Naming Helpers (BackupSchedule.ts & BackupManifest.ts)
// ============================================================================

/// Parses `"HH:MM"` (24-hour UTC) into `(hour, minute)` (`parseBackupTimeOfDay`).
pub fn parse_backup_time_of_day(value: Option<&str>) -> Option<(u32, u32)> {
    let raw = value?.trim();
    let (h_str, m_str) = raw.split_once(':')?;
    if h_str.is_empty()
        || h_str.len() > 2
        || m_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hours: u32 = h_str.parse().ok()?;
    let minutes: u32 = m_str.parse().ok()?;
    (hours <= 23 && minutes <= 59).then_some((hours, minutes))
}

/// Computes the next UTC backup timestamp strictly after `after` matching Node's `getNextBackupAt`.
pub fn compute_next_backup_at(
    frequency: Option<&str>,
    time_of_day: Option<&str>,
    day_of_week: Option<i32>,
    after: DateTime<Utc>,
) -> DateTime<Utc> {
    let (hours, minutes) = parse_backup_time_of_day(time_of_day).unwrap_or((2, 0));
    let day_start = Utc
        .with_ymd_and_hms(after.year(), after.month(), after.day(), 0, 0, 0)
        .single()
        .unwrap_or(after);
    let anchor = day_start
        + ChronoDuration::hours(i64::from(hours))
        + ChronoDuration::minutes(i64::from(minutes));
    let freq = frequency.unwrap_or("daily").trim();
    let interval_hours: Option<i64> = match freq {
        "every-hour" | "hourly" => Some(1),
        "every-6-hours" | "6h" => Some(6),
        "every-12-hours" | "12h" => Some(12),
        _ => None,
    };
    if let Some(h) = interval_hours {
        let interval_secs = h * 3600;
        let diff_secs = (after - anchor).num_seconds();
        let steps = diff_secs.div_euclid(interval_secs) + 1;
        return anchor + ChronoDuration::seconds(steps * interval_secs);
    }
    if freq == "weekly" {
        let target_dow = day_of_week.filter(|d| (0..=6).contains(d)).unwrap_or(0);
        let after_dow = i32::try_from(after.weekday().num_days_from_sunday()).unwrap_or(0);
        let days_ahead = i64::from((target_dow - after_dow + 7) % 7);
        let mut candidate = anchor + ChronoDuration::days(days_ahead);
        if candidate <= after {
            candidate += ChronoDuration::days(7);
        }
        return candidate;
    }
    if anchor <= after {
        anchor + ChronoDuration::days(1)
    } else {
        anchor
    }
}

/// Computes the next weekly restore drill timestamp strictly after `after` (`getNextRestoreDrillAt`).
pub fn compute_next_drill_at(
    time_of_day: Option<&str>,
    day_of_week: Option<i32>,
    after: DateTime<Utc>,
) -> DateTime<Utc> {
    compute_next_backup_at(Some("weekly"), time_of_day, day_of_week, after)
}

/// Formats Node's backup folder name: `YYYYMMDDTHHMMSSZ-<first8hex>` (`getBackupName`).
pub fn format_backup_name(started_at: DateTime<Utc>, run_id: Uuid) -> String {
    let stamp = started_at.format("%Y%m%dT%H%M%SZ");
    let id_hex: String = run_id.simple().to_string().chars().take(8).collect();
    format!("{stamp}-{id_hex}")
}

/// Returns `true` iff `value` matches `YYYYMMDDTHHMMSSZ-<8 lowercase alnum>` (`isBackupName`).
pub fn is_backup_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 25 || bytes[8] != b'T' || bytes[15] != b'Z' || bytes[16] != b'-' {
        return false;
    }
    bytes[..15]
        .iter()
        .enumerate()
        .all(|(i, &b)| i == 8 || b.is_ascii_digit())
        && bytes[17..]
            .iter()
            .all(|&b| b.is_ascii_digit() || b.is_ascii_lowercase())
}

/// Escapes a ClickHouse single-quoted string literal.
pub fn clickhouse_string(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{escaped}'")
}

/// Quotes a ClickHouse database or cluster identifier with backticks.
pub fn clickhouse_identifier(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('`', "\\`");
    format!("`{escaped}`")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap_or_default()
    }

    #[test]
    fn a_time_of_day_is_hours_and_minutes() {
        assert_eq!(parse_backup_time_of_day(Some("02:30")), Some((2, 30)));
        assert_eq!(parse_backup_time_of_day(Some("24:00")), None);
        assert_eq!(parse_backup_time_of_day(Some("2:5")), None);
        assert_eq!(parse_backup_time_of_day(Some("bad")), None);
        assert_eq!(parse_backup_time_of_day(None), None);
    }

    #[test]
    fn the_next_backup_is_the_schedules_next_after_now() {
        // 10 May 2026 is a Sunday: day 0.
        let now = at("2026-05-10T10:15:00Z");
        for (frequency, time_of_day, day_of_week, next) in [
            ("every-hour", "02:30", None, "2026-05-10T10:30:00Z"),
            ("every-6-hours", "02:00", None, "2026-05-10T14:00:00Z"),
            ("every-12-hours", "02:00", None, "2026-05-10T14:00:00Z"),
            ("daily", "15:00", None, "2026-05-10T15:00:00Z"),
            ("daily", "02:00", None, "2026-05-11T02:00:00Z"),
            ("weekly", "02:00", Some(0), "2026-05-17T02:00:00Z"),
            ("weekly", "02:00", Some(3), "2026-05-13T02:00:00Z"),
        ] {
            let found =
                compute_next_backup_at(Some(frequency), Some(time_of_day), day_of_week, now);
            assert_eq!(found, at(next), "{frequency} at {time_of_day}");
        }
        assert_eq!(
            compute_next_drill_at(Some("15:00"), Some(0), now),
            at("2026-05-10T15:00:00Z")
        );
    }

    #[test]
    fn a_backup_is_named_for_when_it_started_and_its_run() {
        let id = Uuid::parse_str("3f2a9c1b-0000-4000-8000-000000000001").unwrap_or_default();
        let name = format_backup_name(at("2026-05-10T10:15:00Z"), id);
        assert_eq!(name, "20260510T101500Z-3f2a9c1b");
        assert!(is_backup_name(&name));
        assert!(!is_backup_name("short"));
        assert!(!is_backup_name("20260510X101500Z-3f2a9c1b"));
    }

    #[test]
    fn a_folder_starts_at_the_bucket_and_ends_with_a_slash() {
        assert_eq!(normalize_backup_folder(None), BACKUP_DEFAULT_FOLDER);
        assert_eq!(normalize_backup_folder(Some("/custom/dir")), "custom/dir/");
        assert_eq!(normalize_backup_folder(Some("custom/dir/")), "custom/dir/");
    }

    #[test]
    fn clickhouse_reads_names_and_texts_as_they_are() {
        assert_eq!(clickhouse_string("a'b\\c"), "'a\\'b\\\\c'");
        assert_eq!(clickhouse_identifier("one`db"), "`one\\`db`");
    }
}
