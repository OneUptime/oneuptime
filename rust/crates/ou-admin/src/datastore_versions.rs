//! The datastores' versions, as OneUptime Health says them (#14998, table 3;
//! the Node release's `datastoreVersionFindings`, `DatastoreVersionHealth`
//! and `Datastore/SupportedVersions`, #12893).
//!
//! Docker Compose and the chart run a PostgreSQL that stops getting fixes on
//! a day its project publishes, and a PostgreSQL, ClickHouse or Valkey of
//! your own can run any version. Each one that answers is asked the version
//! it runs - `SHOW server_version`, `SELECT version()` and `INFO`'s
//! `valkey_version` - and it is compared with the versions OneUptime runs on
//! (the catalogue's `datastoreVersions`):
//!
//! - to fix, when it is older than the oldest OneUptime runs on;
//! - worth a look, from `END_OF_LIFE_WARNING_MONTHS` before the day its
//!   project stops fixing it, and after;
//! - worth knowing, when it is newer than the newest OneUptime is tested on.
//!
//! A Redis in Valkey's place says no Valkey version, and is said nothing
//! of, as any cache that speaks its protocol works. Nor is a datastore that
//! does not answer, or does not say its version: its own finding covers it.
//! These are read beside the checks, as Node read them: none of them is a
//! check of its own.

use std::cmp::Ordering;

use chrono::{Datelike, NaiveDate, Utc};
use ou_config::setup::InstallKind;
use ou_db_ch::ClickHouseClient;
use serde::Deserialize;

use crate::health_catalogue::{catalogue, finding, DatastoreSupport, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// Older than the oldest OneUptime runs on (`DatastoreVersionUnsupported`).
pub const DATASTORE_VERSION_UNSUPPORTED: &str = "datastore-version-unsupported";
/// At or near its end of life (`DatastoreVersionEndOfLife`).
pub const DATASTORE_VERSION_END_OF_LIFE: &str = "datastore-version-end-of-life";
/// Newer than the newest OneUptime is tested on (`DatastoreVersionUntested`).
pub const DATASTORE_VERSION_UNTESTED: &str = "datastore-version-untested";

/// A version as a datastore wrote it, cut to a length worth keeping
/// (`MAX_VERSION_LENGTH`).
const MAX_VERSION_LENGTH: usize = 100;

/// The datastores, as the words name them (`Datastore`).
const POSTGRESQL: &str = "PostgreSQL";
const CLICKHOUSE: &str = "ClickHouse";
const VALKEY: &str = "Valkey";

/// What the datastores say they run, as OneUptime Health read them
/// (`InstallationHealthDatastoreVersions`): `None` for one that does not
/// answer, or does not say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatastoreVersions {
    /// `SHOW server_version`: `"15.10 (Debian 15.10-1.pgdg120+1)"`.
    pub postgres: Option<String>,
    /// `SELECT version()`: `"26.8.80.15"`.
    pub clickhouse: Option<String>,
    /// `INFO`'s `valkey_version`: `"9.1.0"`. None from a Redis.
    pub valkey: Option<String>,
    /// The day they were read: end of life is counted from it.
    pub read_on: NaiveDate,
}

/// What OneUptime Health says of a datastore's version (`DatastoreVersionVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatastoreVersionVerdict {
    /// Older than the oldest OneUptime runs on.
    Unsupported,
    /// At or near the day its project stops fixing it.
    EndOfLife,
    /// Newer than the newest OneUptime is tested on.
    Untested,
}

/// One datastore's version, and what OneUptime Health says of it
/// (`DatastoreVersionReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatastoreVersionReading {
    /// As the words name it: `PostgreSQL`, `ClickHouse`, `Valkey`.
    pub name: String,
    /// What it says of it.
    pub verdict: DatastoreVersionVerdict,
    /// As it compares: `"15"`, `"26.8"`.
    pub version: String,
    /// The oldest OneUptime runs on.
    pub minimum: String,
    /// The newest OneUptime is tested on.
    pub newest_tested: String,
    /// What to move to.
    pub recommended: String,
    /// For an end of life: the day, as an ISO date.
    pub end_of_life: Option<String>,
    /// Whether that day has come.
    pub is_past_end_of_life: bool,
}

/// A version as written, trimmed and cut, or nothing (`asVersion`).
fn as_version(value: Option<&str>) -> Option<String> {
    let version = value?.trim();
    (!version.is_empty()).then(|| version.chars().take(MAX_VERSION_LENGTH).collect())
}

/// The numbers a version starts with, or `None` when it starts with none:
/// `"15.10 (Debian 15.10-1.pgdg120+1)"` is `[15, 10]` (`parse`).
fn numbers_of(version: &str) -> Option<Vec<u64>> {
    let rest = version.trim_start();
    let rest = rest.strip_prefix('v').unwrap_or(rest);
    let mut numbers = Vec::new();
    let mut digits = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else if c == '.' && !digits.is_empty() && chars.peek().is_some_and(char::is_ascii_digit) {
            numbers.push(digits.parse().ok()?);
            digits.clear();
        } else {
            break;
        }
    }
    if digits.is_empty() {
        return None;
    }
    numbers.push(digits.parse().ok()?);
    Some(numbers)
}

/// Below `Less` when `left` is older, `Equal` when the same (`compare`).
fn compare(left: &str, right: &str) -> Ordering {
    let left = numbers_of(left).unwrap_or_default();
    let right = numbers_of(right).unwrap_or_default();
    let length = left.len().max(right.len());
    (0..length)
        .map(|index| {
            let a = left.get(index).copied().unwrap_or(0);
            let b = right.get(index).copied().unwrap_or(0);
            a.cmp(&b)
        })
        .find(|ordering| *ordering != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

/// The versions of `datastore` OneUptime runs on (`getSupport`).
fn support_of(datastore: &str) -> Option<&'static DatastoreSupport> {
    catalogue()
        .datastore_versions
        .iter()
        .find(|support| support.datastore == datastore)
}

/// A version as it compares for `support`: its first `precision` numbers,
/// `"15"` or `"26.8"`; `None` when it is no version (`getComparable`).
fn comparable(support: &DatastoreSupport, version: &str) -> Option<String> {
    let numbers = numbers_of(version)?;
    if numbers.len() < support.precision {
        return None;
    }
    Some(
        numbers[..support.precision]
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join("."),
    )
}

/// From when a version with this end of life is worth moving off: `months`
/// before it, as an ISO date; a day the month has not is its last
/// (`getEndOfLifeWarningDate`).
fn end_of_life_warning_date(end_of_life: &str, months: u32) -> Option<NaiveDate> {
    let date = NaiveDate::parse_from_str(end_of_life, "%Y-%m-%d").ok()?;
    let months_since_year_zero =
        i64::from(date.year()) * 12 + i64::from(date.month0()) - i64::from(months);
    let year = i32::try_from(months_since_year_zero.div_euclid(12)).ok()?;
    let month = u32::try_from(months_since_year_zero.rem_euclid(12)).ok()? + 1;
    let last_day = (28..=31)
        .rev()
        .find(|day| NaiveDate::from_ymd_opt(year, month, *day).is_some())?;
    NaiveDate::from_ymd_opt(year, month, date.day().min(last_day))
}

/// One datastore's version against what OneUptime runs on; `None` when it
/// is fine (`DatastoreVersionHealthUtil.read`).
pub fn read_version(
    datastore: &str,
    version: Option<&str>,
    read_on: NaiveDate,
) -> Option<DatastoreVersionReading> {
    let support = support_of(datastore)?;
    let version = comparable(support, version?)?;
    let reading = |verdict, end_of_life: Option<String>, is_past| DatastoreVersionReading {
        name: datastore.to_string(),
        verdict,
        version: version.clone(),
        minimum: support.minimum.clone(),
        newest_tested: support.newest_tested.clone(),
        recommended: support.recommended.clone(),
        end_of_life,
        is_past_end_of_life: is_past,
    };
    if compare(&version, &support.minimum) == Ordering::Less {
        return Some(reading(DatastoreVersionVerdict::Unsupported, None, false));
    }
    let end_of_life = support
        .end_of_life
        .iter()
        .find(|entry| compare(&entry.version, &version) == Ordering::Equal);
    if let Some(entry) = end_of_life {
        let months = catalogue().limits.end_of_life_warning_months;
        let warning = end_of_life_warning_date(&entry.date, months);
        let day = NaiveDate::parse_from_str(&entry.date, "%Y-%m-%d").ok();
        if let (Some(warning), Some(day)) = (warning, day) {
            if read_on >= warning {
                return Some(reading(
                    DatastoreVersionVerdict::EndOfLife,
                    Some(entry.date.clone()),
                    read_on >= day,
                ));
            }
        }
    }
    if compare(&version, &support.newest_tested) == Ordering::Greater {
        return Some(reading(DatastoreVersionVerdict::Untested, None, false));
    }
    None
}

/// Each datastore's version that is worth a word, PostgreSQL, ClickHouse,
/// then Valkey (`getReadings`).
pub fn readings(versions: &DatastoreVersions) -> Vec<DatastoreVersionReading> {
    [
        (POSTGRESQL, versions.postgres.as_deref()),
        (CLICKHOUSE, versions.clickhouse.as_deref()),
        (VALKEY, versions.valkey.as_deref()),
    ]
    .into_iter()
    .filter_map(|(datastore, version)| read_version(datastore, version, versions.read_on))
    .collect()
}

/// The datastores' versions against those OneUptime runs on, one finding a
/// datastore (`datastoreVersionFindings`): older than the oldest is
/// something to fix; at its end of life, or within its warning months of
/// it, worth a look; newer than the newest tested, worth knowing.
pub fn datastore_version_findings(
    versions: &DatastoreVersions,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    readings(versions)
        .into_iter()
        .map(|reading| {
            let (id, level) = match reading.verdict {
                DatastoreVersionVerdict::Unsupported => {
                    (DATASTORE_VERSION_UNSUPPORTED, InstallationHealthLevel::Fix)
                }
                DatastoreVersionVerdict::EndOfLife => {
                    (DATASTORE_VERSION_END_OF_LIFE, InstallationHealthLevel::Warn)
                }
                DatastoreVersionVerdict::Untested => {
                    (DATASTORE_VERSION_UNTESTED, InstallationHealthLevel::Info)
                }
            };
            let mut built = finding(id, level, install_kind)
                .value("datastore", reading.name.clone())
                .value("version", reading.version.clone())
                .value("minimum", reading.minimum.clone())
                .value("tested", reading.newest_tested.clone())
                .value("recommended", reading.recommended.clone())
                .guide_path(catalogue.guide("datastoreSupportedVersions"));
            if reading.is_past_end_of_life {
                built = built.words(catalogue.word("datastoreVersion.endOfLifeAfter"));
            }
            // The end of life's own fix names PostgreSQL's ways to move;
            // another datastore's is moved as the upgrade guide says.
            if id == DATASTORE_VERSION_END_OF_LIFE && reading.name != POSTGRESQL {
                built = built.fix(catalogue.word("datastoreVersion.unsupportedFix"));
            }
            if let Some(date) = &reading.end_of_life {
                built = built.value("date", date.clone());
            }
            let mut found = built.build();
            found.id = format!("{id}-{}", reading.name.to_lowercase());
            found
        })
        .collect()
}

/// `INFO`'s `valkey_version`, or nothing: a Redis in Valkey's place says none.
pub fn valkey_version_of(info: &str) -> Option<String> {
    let line = info
        .lines()
        .find_map(|line| line.trim_end().strip_prefix("valkey_version:"))?;
    as_version(Some(line))
}

#[derive(Debug, Deserialize)]
struct ClickHouseVersion {
    version: String,
}

/// What ClickHouse says it runs, or nothing when it does not say.
pub async fn read_clickhouse_version(client: &ClickHouseClient) -> Option<String> {
    match client
        .query_readonly_json_rows::<ClickHouseVersion>("SELECT version() AS version", 5)
        .await
    {
        Ok(rows) => as_version(rows.first().map(|row| row.version.as_str())),
        Err(err) => {
            tracing::debug!(error = %err, "OneUptime Health could not read ClickHouse's version.");
            None
        }
    }
}

/// The versions, as read on `read_on` (today when `None`): PostgreSQL's from
/// its ping's answer, ClickHouse's asked now, Valkey's from the `INFO` its
/// health was read from, each `None` where it was not read.
pub fn versions_of(
    postgres: Option<&str>,
    clickhouse: Option<&str>,
    valkey: Option<&str>,
    read_on: Option<NaiveDate>,
) -> DatastoreVersions {
    DatastoreVersions {
        postgres: as_version(postgres),
        clickhouse: as_version(clickhouse),
        valkey: as_version(valkey),
        read_on: read_on.unwrap_or_else(|| Utc::now().date_naive()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap_or_default()
    }

    fn versions(
        postgres: &str,
        clickhouse: &str,
        valkey: &str,
        read_on: &str,
    ) -> DatastoreVersions {
        DatastoreVersions {
            postgres: as_version(Some(postgres)),
            clickhouse: as_version(Some(clickhouse)),
            valkey: as_version(Some(valkey)),
            read_on: day(read_on),
        }
    }

    #[test]
    fn a_version_is_compared_by_the_numbers_it_starts_with() {
        assert_eq!(
            numbers_of("15.10 (Debian 15.10-1.pgdg120+1)"),
            Some(vec![15, 10])
        );
        assert_eq!(numbers_of("v9.1.0"), Some(vec![9, 1, 0]));
        assert_eq!(numbers_of("26.7.38.18"), Some(vec![26, 7, 38, 18]));
        assert_eq!(numbers_of("17."), Some(vec![17]));
        assert_eq!(numbers_of("PostgreSQL 15"), None);
        assert_eq!(compare("26.7", "26.10"), Ordering::Less);
        assert_eq!(compare("9.1", "9.1.0"), Ordering::Equal);
        let postgres = support_of(POSTGRESQL);
        assert_eq!(
            postgres.and_then(|support| comparable(support, "15.10 (Debian)")),
            Some("15".to_string())
        );
        let clickhouse = support_of(CLICKHOUSE);
        assert_eq!(
            clickhouse.and_then(|support| comparable(support, "26")),
            None
        );
    }

    #[test]
    fn an_end_of_life_is_worth_a_look_six_months_before_it() {
        assert_eq!(
            end_of_life_warning_date("2027-11-11", 6),
            Some(day("2027-05-11"))
        );
        // A day the month has not is its last.
        assert_eq!(
            end_of_life_warning_date("2027-08-31", 6),
            Some(day("2027-02-28"))
        );
        assert_eq!(
            end_of_life_warning_date("2027-03-15", 6),
            Some(day("2026-09-15"))
        );
    }

    #[test]
    fn the_versions_oneuptime_runs_on_are_said_nothing_of() {
        let fine = versions("17.2", "26.8.80.15", "9.1.5", "2026-12-18");
        assert_eq!(
            datastore_version_findings(&fine, InstallKind::DockerCompose),
            vec![]
        );
        // A Redis says no Valkey version; a datastore that does not answer none either.
        let unread = DatastoreVersions {
            postgres: None,
            clickhouse: None,
            valkey: valkey_version_of("redis_version:7.0.0\r\n"),
            read_on: day("2026-12-18"),
        };
        assert_eq!(unread.valkey, None);
        assert_eq!(readings(&unread), vec![]);
        assert_eq!(
            valkey_version_of("# Server\r\nredis_version:7.2.4\r\nvalkey_version:9.1.5\r\n"),
            Some("9.1.5".to_string())
        );
    }

    #[test]
    fn an_older_version_is_to_fix_and_a_newer_one_worth_knowing() {
        let found = datastore_version_findings(
            &versions("14.9", "25.3.1.1", "9.2.0", "2026-01-01"),
            InstallKind::DockerCompose,
        );
        let said: Vec<(&str, InstallationHealthLevel, &str)> = found
            .iter()
            .map(|finding| {
                (
                    finding.id.as_str(),
                    finding.level,
                    finding.sentence.as_str(),
                )
            })
            .collect();
        assert_eq!(
            said,
            vec![
                (
                    "datastore-version-unsupported-postgresql",
                    InstallationHealthLevel::Fix,
                    "PostgreSQL 14 is older than 15, the oldest version OneUptime runs on. 17 is the version to move to."
                ),
                (
                    "datastore-version-unsupported-clickhouse",
                    InstallationHealthLevel::Fix,
                    "ClickHouse 25.3 is older than 26.7, the oldest version OneUptime runs on. 26.8 is the version to move to."
                ),
                (
                    "datastore-version-untested-valkey",
                    InstallationHealthLevel::Info,
                    "Valkey 9.2 is newer than 9.1, the newest version OneUptime is tested on."
                ),
            ]
        );
        assert_eq!(
            found
                .first()
                .and_then(|finding| finding.fix_sentence.as_deref()),
            Some("Back up, then move PostgreSQL as the upgrade guide describes.")
        );
        assert_eq!(
            found.get(2).and_then(|finding| finding.fix_sentence.as_deref()),
            Some("Nothing to do while OneUptime works as it should. If something fails, run Valkey 9.1.")
        );
        assert!(found.iter().all(|finding| finding.guide_path.as_deref()
            == Some("/docs/installation/upgrading#supported-versions")));
    }

    /// ClickHouse fixes 26.7 no longer (#22080), and somebody who runs one of
    /// their own may still have it: OneUptime runs on it.
    #[test]
    fn a_clickhouse_that_gets_no_fixes_any_more_is_worth_a_look_with_the_guide_as_the_way_to_move(
    ) -> Result<(), String> {
        for install_kind in [InstallKind::DockerCompose, InstallKind::Kubernetes] {
            let found = datastore_version_findings(
                &versions("17.2", "26.7.38.18", "9.1", "2026-12-29"),
                install_kind,
            );
            assert_eq!(found.len(), 1);
            let found = found.first().ok_or("a finding")?;
            assert_eq!(found.id, "datastore-version-end-of-life-clickhouse");
            assert_eq!(found.level, InstallationHealthLevel::Warn);
            assert_eq!(
                found.sentence,
                "ClickHouse 26.7 reached end of life on 2026-10-24, and gets no fixes, security fixes included. 26.8 is the version to move to."
            );
            assert_eq!(
                found.fix_sentence.as_deref(),
                Some("Back up, then move ClickHouse as the upgrade guide describes.")
            );
        }
        assert_eq!(
            readings(&versions("17.2", "26.8.80.15", "9.1", "2026-12-29")),
            vec![]
        );
        Ok(())
    }

    #[test]
    fn a_postgresql_near_or_past_its_end_of_life_is_worth_a_look_with_the_installs_way_to_move(
    ) -> Result<(), String> {
        let near = datastore_version_findings(
            &versions(
                "15.10 (Debian 15.10-1.pgdg120+1)",
                "26.8",
                "9.1",
                "2027-06-01",
            ),
            InstallKind::DockerCompose,
        );
        assert_eq!(near.len(), 1);
        let near = near.first().ok_or("a finding")?;
        assert_eq!(near.id, "datastore-version-end-of-life-postgresql");
        assert_eq!(near.level, InstallationHealthLevel::Warn);
        assert_eq!(
            near.sentence,
            "PostgreSQL 15 reaches end of life on 2027-11-11, after which it gets no fixes, security fixes included. 17 is the version to move to."
        );
        assert_eq!(
            near.fix_sentence.as_deref(),
            Some("Back up, then run npm run upgrade-postgres, or upgrade a database of your own as its provider describes.")
        );
        let past = datastore_version_findings(
            &versions("15.10", "26.8", "9.1", "2027-11-11"),
            InstallKind::Kubernetes,
        );
        assert_eq!(
            past.first().map(|finding| finding.sentence.as_str()),
            Some("PostgreSQL 15 reached end of life on 2027-11-11, and gets no fixes, security fixes included. 17 is the version to move to.")
        );
        assert!(past
            .first()
            .and_then(|finding| finding.fix_sentence.as_deref())
            .is_some_and(|fix| fix.starts_with("Move the chart's PostgreSQL to CloudNativePG")));
        // Before its warning months, nothing.
        assert_eq!(
            readings(&versions("15.10", "26.8", "9.1", "2027-05-10")),
            vec![]
        );
        Ok(())
    }
}
