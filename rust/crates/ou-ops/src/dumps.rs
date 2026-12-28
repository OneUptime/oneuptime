//! The dumps a backup folder holds, named, dated, sized, kept and pruned as
//! backup.sh and restore.sh do it (Scripts/Install/BackupDumps.sh).

use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};

use crate::console::Console;
use crate::runner::{Command, Runner};

/// What a scheduled backup leaves free on the disk at most (2 GiB).
pub const RESERVE_BYTES: u64 = 2_147_483_648;

/// A dump's name, as backup.sh names it:
/// `db-2026-12-12T0930Z-v18.7.0.backup`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatedName {
    /// `db` or `before-restore`.
    pub prefix: String,
    /// `2026-12-12T0930`.
    pub stamp: String,
    /// The day of the month, `12`.
    pub day: String,
    /// The OneUptime that made it, or `unknown`.
    pub version: String,
}

fn all_digits(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_digit())
}

/// BackupDumps.sh's BACKUP_DUMP_DATED_NAME.
pub fn dated_name(name: &str) -> Option<DatedName> {
    let rest = name.strip_suffix(".backup")?;
    let (prefix, rest) = ["db-", "before-restore-"].iter().find_map(|prefix| {
        rest.strip_prefix(prefix)
            .map(|rest| (prefix.trim_end_matches('-'), rest))
    })?;
    let (stamp, version) = rest.split_once("Z-v")?;
    let bytes = stamp.as_bytes();
    let shaped = stamp.len() == 15
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && [&stamp[..4], &stamp[5..7], &stamp[8..10], &stamp[11..15]]
            .iter()
            .all(|part| all_digits(part));
    let version_ok = version
        .bytes()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-'));
    (shaped && version_ok).then(|| DatedName {
        prefix: prefix.to_string(),
        stamp: stamp.to_string(),
        day: stamp[8..10].to_string(),
        version: version.to_string(),
    })
}

/// BACKUP_DUMP_DAY_NAME: `db-01.backup` to `db-31.backup`, the day of the month.
pub fn day_name(name: &str) -> Option<String> {
    let day = name.strip_prefix("db-")?.strip_suffix(".backup")?;
    let number: u32 = day
        .parse()
        .ok()
        .filter(|_| day.len() == 2 && all_digits(day))?;
    (1..=31).contains(&number).then(|| day.to_string())
}

/// `backup_dump_name`: `db-<stamp>Z-v<version>.backup`.
pub fn dump_name(stamp: &str, version: &str, prefix: &str) -> String {
    let version = if version.is_empty() {
        "unknown"
    } else {
        version
    };
    format!("{prefix}-{stamp}Z-v{version}.backup")
}

/// `backup_dump_now`: `2026-12-12T0930`.
pub fn stamp_of(time: DateTime<Utc>) -> String {
    time.format("%Y-%m-%dT%H%M").to_string()
}

/// Whether backup.sh made a dump of this name, which it may delete.
pub fn is_named_by_backup(name: &str) -> bool {
    dated_name(name).is_some_and(|dated| dated.prefix == "db") || day_name(name).is_some()
}

/// The day of the month a dump's name says.
pub fn day_of_month(name: &str) -> Option<String> {
    dated_name(name)
        .map(|dated| dated.day)
        .or_else(|| day_name(name))
}

/// `backup_dump_clickhouse_folder`: `clickhouse-2026-12-12T0930Z-v18.7.0`.
pub fn clickhouse_folder(name: &str) -> String {
    let stem = name.strip_prefix("db-").unwrap_or(name);
    format!(
        "clickhouse-{}",
        stem.strip_suffix(".backup").unwrap_or(stem)
    )
}

/// The OneUptime version a dump's name says, if it says one.
pub fn version_of(name: &str) -> Option<String> {
    dated_name(name)
        .map(|dated| dated.version)
        .filter(|version| version != "unknown")
}

/// `backup_dump_release_of`: "18.7.0" of "18.7.0-rc1", if numbers and dots.
pub fn release_of(version: &str) -> Option<String> {
    let core = version.split('-').next().unwrap_or_default();
    let parts: Vec<&str> = core.split('.').collect();
    let numbers = parts.len() > 1
        && parts
            .iter()
            .all(|part| (1..=9).contains(&part.len()) && all_digits(part));
    numbers.then(|| core.to_string())
}

/// `backup_dump_version_is_newer`: whether release `a` is newer than `b`.
pub fn version_is_newer(a: &str, b: &str) -> bool {
    let (Some(a), Some(b)) = (release_of(a), release_of(b)) else {
        return false;
    };
    let parse = |text: &str| -> Vec<u64> {
        text.split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(&a), parse(&b));
    for index in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(index).copied().unwrap_or(0),
            b.get(index).copied().unwrap_or(0),
        );
        if x != y {
            return x > y;
        }
    }
    false
}

/// `backup_dump_days_from_civil`: days since 1970-01-01.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn number(text: &str) -> i64 {
    text.parse().unwrap_or(0)
}

/// `backup_dump_day_of`: the day of a `2026-12-12T0930` stamp.
pub fn day_of(stamp: &str) -> i64 {
    days_from_civil(
        number(stamp.get(..4).unwrap_or("0")),
        number(stamp.get(5..7).unwrap_or("0")),
        number(stamp.get(8..10).unwrap_or("0")),
    )
}

/// `backup_dump_minutes_of`: minutes since the epoch of a stamp.
pub fn minutes_of(stamp: &str) -> i64 {
    day_of(stamp) * 1440
        + number(stamp.get(11..13).unwrap_or("0")) * 60
        + number(stamp.get(13..15).unwrap_or("0"))
}

/// The time a file was last written, as a stamp.
fn modified_stamp(path: &Path) -> String {
    let modified = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map(DateTime::<Utc>::from)
        .unwrap_or_default();
    stamp_of(modified)
}

/// `backup_dump_made_at`: when a dump was made, from its name, else its file.
pub fn made_at(folder: &Path, name: &str) -> String {
    dated_name(name).map_or_else(|| modified_stamp(&folder.join(name)), |dated| dated.stamp)
}

/// `backup_dumps_newest_first`: the dumps of a folder, newest first.
pub fn newest_first(folder: &Path) -> Vec<String> {
    let mut dumps: Vec<(i64, String)> = names_in(folder)
        .into_iter()
        .filter(|name| {
            name.starts_with("db-")
                && name.ends_with(".backup")
                && !name.chars().any(char::is_whitespace)
        })
        .filter(|name| {
            fs::metadata(folder.join(name)).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
        })
        .map(|name| (minutes_of(&made_at(folder, &name)), name))
        .collect();
    dumps.sort_by(|a, b| b.cmp(a));
    dumps.into_iter().map(|(_, name)| name).collect()
}

/// The names in a folder, in byte order, as a shell's glob lists them.
pub fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// `backup_dump_human_size`: "512 bytes", "1.5 MB".
pub fn human_size(bytes: u64) -> String {
    let units = ["bytes", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < 4 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} bytes")
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

/// `backup_dump_human_age`: "3 hours old".
pub fn human_age(minutes: i64) -> String {
    if minutes < 0 {
        return "dated later than now: check this server's clock".to_string();
    }
    if minutes < 1 {
        return "less than a minute old".to_string();
    }
    let (count, unit) = if minutes < 60 {
        (minutes, "minute")
    } else if minutes < 48 * 60 {
        (minutes / 60, "hour")
    } else {
        (minutes / 1440, "day")
    };
    if count == 1 {
        format!("1 {unit} old")
    } else {
        format!("{count} {unit}s old")
    }
}

/// `backup_dump_describe`: "2026-12-12 09:30 UTC, 3 hours old, 1.5 MB, made by OneUptime 18.7.0".
pub fn describe(folder: &Path, name: &str, now: DateTime<Utc>) -> String {
    let made = made_at(folder, name);
    let age = minutes_of(&stamp_of(now)) - minutes_of(&made);
    let made_by = version_of(name).map_or_else(
        || "its name does not say which OneUptime made it".to_string(),
        |version| format!("made by OneUptime {version}"),
    );
    let size = fs::metadata(folder.join(name))
        .map(|meta| meta.len())
        .unwrap_or(0);
    format!(
        "{} {}:{} UTC, {}, {}, {made_by}",
        made.get(..10).unwrap_or_default(),
        made.get(11..13).unwrap_or_default(),
        made.get(13..15).unwrap_or_default(),
        human_age(age),
        human_size(size)
    )
}

/// `df -Pk`'s second line: (total, free) bytes of the disk `folder` is on.
pub fn disk_space(runner: &dyn Runner, folder: &Path) -> Option<(u64, u64)> {
    let df = runner.run(&Command::new(
        "df",
        [
            "-Pk".to_string(),
            "--".to_string(),
            folder.display().to_string(),
        ],
    ));
    let line = df.stdout.split('\n').nth(1)?;
    let fields: Vec<&str> = line.split_whitespace().collect();
    let total: u64 = fields.get(1)?.parse().ok()?;
    let free: u64 = fields.get(3)?.parse().ok()?;
    Some((total * 1024, free * 1024))
}

/// `backup_dumps_reserve_bytes`: a tenth of the disk, at most 2 GiB.
pub fn reserve_bytes(runner: &dyn Runner, folder: &Path) -> u64 {
    disk_space(runner, folder).map_or(0, |(total, _)| (total / 10).min(RESERVE_BYTES))
}

/// `backup_dumps_have_room`: `Err` with why, when the next dump may not fit.
pub fn have_room(
    runner: &dyn Runner,
    folder: &Path,
    reserve: u64,
    estimate: Option<u64>,
) -> Result<(), String> {
    let Some((_, free)) = disk_space(runner, folder) else {
        return Ok(());
    };
    let newest = newest_first(folder).into_iter().next();
    let (size, needed) = match &newest {
        Some(name) => {
            let size = fs::metadata(folder.join(name))
                .map(|meta| meta.len())
                .unwrap_or(0);
            (size, size + size / 5)
        }
        None => (estimate.unwrap_or(0), estimate.unwrap_or(0)),
    };
    if free >= needed + reserve {
        return Ok(());
    }
    let place = folder.display();
    let (free, size_text, needed_text, reserve_text) = (
        human_size(free),
        human_size(size),
        human_size(needed),
        human_size(reserve),
    );
    Err(match (&newest, reserve, size) {
        (Some(newest), 0, _) => format!("{place} has {free} free, and the last dump, {newest}, is {size_text}, so the next one needs about {needed_text}: its size and a fifth more, so that it does not fill the disk."),
        (Some(newest), _, _) => format!("{place} has {free} free, and the last dump, {newest}, is {size_text}, so the next one needs about {needed_text}: its size and a fifth more, and a scheduled backup leaves {reserve_text} free on the disk besides, so that it never fills the disk the database lives on."),
        (None, _, 1..) => format!("{place} has {free} free, and the database is {size_text}, which its first dump could need, and a scheduled backup leaves {reserve_text} free on the disk besides, so that it never fills the disk the database lives on. Once npm run backup has made a dump here, scheduled backups go by its size instead."),
        (None, _, 0) => format!("{place} has {free} free, and a scheduled backup leaves {reserve_text} free on the disk besides its dump, so that it never fills the disk the database lives on."),
    })
}

/// `backup_dumps_prune`: the dumps backup.sh made more than `days` days
/// before `kept`, and their ClickHouse exports, deleted. `forget` is given
/// each dump's ClickHouse folder before that goes: a native backup it records
/// is deleted too.
pub fn prune(
    folder: &Path,
    days: i64,
    kept: &str,
    forget: &dyn Fn(&Path, &mut Console<'_>),
    console: &mut Console<'_>,
) {
    let cutoff = day_of(&made_at(folder, kept)) - days;
    let names = names_in(folder);
    let of_kind = |ending: &str| {
        names
            .iter()
            .filter(|name| name.starts_with("db-") && name.ends_with(ending))
            .cloned()
            .collect::<Vec<_>>()
    };
    let mut candidates = of_kind(".backup");
    candidates.extend(of_kind(".backup.partial"));
    for name in candidates {
        let path = folder.join(&name);
        let dump = name.strip_suffix(".partial").unwrap_or(&name).to_string();
        if !path.is_file() || name == kept || !is_named_by_backup(&dump) {
            continue;
        }
        let made = if name == dump {
            made_at(folder, &name)
        } else {
            modified_stamp(&path)
        };
        if day_of(&made) > cutoff {
            continue;
        }
        if fs::remove_file(&path).is_err() {
            console.say(&format!("Could not delete {name}, from more than BACKUP_KEEP_DAYS ({days}) days before this backup."));
            continue;
        }
        console.say(&format!(
            "Deleted {name}: from more than BACKUP_KEEP_DAYS ({days}) days before this backup."
        ));
        if name != dump {
            continue;
        }
        let export = clickhouse_folder(&dump);
        let export_path = folder.join(&export);
        forget(&export_path, console);
        if export_path.is_dir() {
            console.say(&match fs::remove_dir_all(&export_path) {
                Ok(()) => format!("Deleted {export}, its ClickHouse export."),
                Err(_) => format!("Could not delete {export}, its ClickHouse export."),
            });
        }
        let _ = fs::remove_dir_all(folder.join(format!("{export}.partial")));
    }
}

/// `backup_dumps_installed_version`'s cleaning: the characters a name takes, 40 at most.
pub fn clean_version(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        .take(40)
        .collect()
}

/// The version in a package.json's first `"version": "..."` line.
pub fn package_version(contents: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let rest = line
            .trim_start()
            .strip_prefix("\"version\"")?
            .trim_start()
            .strip_prefix(':')?
            .trim_start()
            .strip_prefix('"')?;
        rest.split_once('"').map(|(version, _)| version.to_string())
    })
}
