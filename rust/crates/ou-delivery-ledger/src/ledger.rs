//! The counts in the server's cache, in the Node release's keys and fields
//! (`NotificationDeliveryLedger`):
//!
//! - one hash an hour, its fields `"<minute>|<count's key>"`
//!   ([`LedgerKey::to_field`]): the last hour, by the minute, so a finding
//!   clears an hour after the failures stop;
//! - one hash an hour, its fields the count's key alone: the day;
//! - one sorted set a channel and settings, of the projects whose messages
//!   failed there, by when they last did: how many projects a failure
//!   affects. A project's id only, never its name.
//!
//! Every key is kept two days after its last count. A count is written by
//! [`record`], which never waits and never fails: one that cannot be written
//! is dropped and said at debug only - Valkey's own findings say when it is
//! down.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::future::try_join_all;
use ou_cache::{CacheBackend, CacheError, CacheScript, CacheStructures, ScriptAnswer};

use crate::{
    day_hours, hour_start_ms, minute_hours, reason, DeliveryChannel, DeliveryConfig, LedgerKey,
    DAY_MS, HOUR_MS, MINUTE_MS, NOTIFICATION_DELIVERY_CHANNELS,
};

const MINUTES_KEY_PREFIX: &str = "notification-delivery-minutes:";
const HOURS_KEY_PREFIX: &str = "notification-delivery-hours:";
const FAILED_PROJECTS_KEY_PREFIX: &str = "notification-delivery-failed-projects:";

/// How every key of the ledger starts.
pub const LEDGER_KEYS_START: [&str; 3] = [
    MINUTES_KEY_PREFIX,
    HOURS_KEY_PREFIX,
    FAILED_PROJECTS_KEY_PREFIX,
];

/// Two days: the last 24 hours are read, and their first hour's minutes
/// (`TTL_IN_SECONDS`).
const TTL: Duration = Duration::from_secs(48 * 60 * 60);

/// No count may take longer than this to write.
const WRITE_TIMEOUT: Duration = Duration::from_millis(1500);

/// Nor every count of the last day to read.
const READ_TIMEOUT: Duration = Duration::from_secs(3);

/// The longest a project's id is as the counts take it (`PROJECT_ID_TEXT`).
const MAX_PROJECT_ID_LENGTH: usize = 64;

/// Notes in the sorted set `KEYS[1]` that a message of project `ARGV[1]` failed at `ARGV[2]`,
/// and forgets those whose messages failed last before `ARGV[3]`. Every script here has one
/// key: on a cluster of Valkeys each of them is on a server of its own.
static NOTE_FAILED_PROJECT: CacheScript = CacheScript::new(
    "redis.call('ZADD', KEYS[1], ARGV[2], ARGV[1])
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', '(' .. ARGV[3])
redis.call('EXPIRE', KEYS[1], ARGV[4])
return 1",
    |own, input| {
        let key = input.key(1);
        own.zadd(key, input.score(2), input.arg(1))?;
        own.zrem_below(key, input.score(3))?;
        own.expire(key, input.seconds(4));
        Ok(ScriptAnswer::Integer(1))
    },
);

/// How many projects' messages failed since `ARGV[1]`, and since `ARGV[2]`.
static COUNT_FAILED_PROJECTS: CacheScript = CacheScript::new(
    "return {redis.call('ZCOUNT', KEYS[1], ARGV[1], '+inf'), redis.call('ZCOUNT', KEYS[1], ARGV[2], '+inf')}",
    |own, input| {
        let mut counts = Vec::with_capacity(2);
        for since in [input.score(1), input.score(2)] {
            let count = own.zcount_from(input.key(1), since)?;
            counts.push(ScriptAnswer::from(i64::try_from(count).unwrap_or(i64::MAX)));
        }
        Ok(ScriptAnswer::Array(counts))
    },
);

/// One message, or one on-call policy run, to count
/// (`NotificationDeliveryLedgerRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerRecord {
    pub key: LedgerKey,
    /// The project it was sent for: counted among the projects a failure
    /// affects, and kept nowhere else.
    pub project_id: Option<String>,
    /// When it happened; now when `None`.
    pub at: Option<DateTime<Utc>>,
}

/// A count of one minute: the last hour is read by the minute
/// (`NotificationDeliveryLedgerMinuteCount`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinuteCount {
    pub key: LedgerKey,
    pub minute_ms: i64,
    pub count: u64,
}

/// A count of one hour: the day is read by the hour
/// (`NotificationDeliveryLedgerHourCount`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HourCount {
    pub key: LedgerKey,
    pub hour_ms: i64,
    pub count: u64,
}

/// How many projects had a message fail on a channel, on the server's own
/// settings or on their own: in the last hour and the last 24 hours
/// (`NotificationDeliveryLedgerProjectsRead`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectsRead {
    pub channel: DeliveryChannel,
    pub config: DeliveryConfig,
    pub last_hour: u64,
    pub last_day: u64,
}

/// What one read of Valkey found (`NotificationDeliveryLedgerRead`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LedgerRead {
    /// The counts by the minute of the hour now is in, of the hour before it,
    /// and of the hour the last 24 hours start in.
    pub minutes: Vec<MinuteCount>,
    /// The counts by the hour of the last 24 hours, this hour's included.
    pub hours: Vec<HourCount>,
    pub projects: Vec<ProjectsRead>,
}

/// The counts in the server's cache, under the Node release's keys or a test's own.
#[derive(Clone)]
pub struct DeliveryLedger {
    cache: Arc<dyn CacheBackend>,
    prefix: String,
}

impl std::fmt::Debug for DeliveryLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeliveryLedger")
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

/// The ledger this process counts what it sends in, once the server installed
/// it ([`install`]): none in a test's composition, which leaves no count in the
/// Valkey the tests share.
static INSTALLED: OnceLock<DeliveryLedger> = OnceLock::new();

/// Installs the ledger this process counts what it sends in: once.
pub fn install(ledger: DeliveryLedger) {
    let _ = INSTALLED.set(ledger);
}

/// The ledger this process counts in, once installed.
pub fn installed() -> Option<&'static DeliveryLedger> {
    INSTALLED.get()
}

/// Counts one message without waiting (`NotificationDeliveryLedger.record`):
/// a send is never failed or slowed by its count. Nothing where no ledger is
/// installed, or outside a Tokio runtime.
pub fn record(record: LedgerRecord) {
    let Some(ledger) = INSTALLED.get() else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let ledger = ledger.clone();
    ou_runtime::requests::spawn_on(&runtime, async move {
        if let Err(err) = ledger.write(&record).await {
            tracing::debug!(
                "Could not count a notification for OneUptime Health > Delivery: {err}"
            );
        }
    });
}

/// A project's id as the counts take it: an id, never a name (`PROJECT_ID_TEXT`,
/// `/^[A-Za-z0-9-]{8,64}$/`).
fn is_project_id(text: &str) -> bool {
    (8..=MAX_PROJECT_ID_LENGTH).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A count as Valkey holds it: a whole number above zero, else none (`toCount`).
fn to_count(value: &str) -> u64 {
    match value.trim().parse::<f64>() {
        Ok(count) if count.is_finite() && count > 0.0 => count.floor() as u64,
        _ => 0,
    }
}

async fn bounded<T>(
    limit: Duration,
    command: impl std::future::Future<Output = Result<T, CacheError>>,
) -> Result<T, String> {
    match tokio::time::timeout(limit, command).await {
        Ok(answer) => answer.map_err(|err| err.to_string()),
        Err(_) => Err(format!(
            "Valkey did not answer within {} ms",
            limit.as_millis()
        )),
    }
}

impl DeliveryLedger {
    /// The counts in `cache`, under the Node release's keys.
    pub fn new(cache: impl CacheBackend + 'static) -> Self {
        Self {
            cache: Arc::new(cache),
            prefix: String::new(),
        }
    }

    /// The counts under keys that start with `prefix`: a test's own.
    pub fn with_prefix(mut self, prefix: &str) -> Self {
        self.prefix = prefix.to_string();
        self
    }

    /// The hash of the counts by the minute of the hour starting at `hour_ms`.
    pub fn minutes_key(&self, hour_ms: i64) -> String {
        format!("{}{MINUTES_KEY_PREFIX}{hour_ms}", self.prefix)
    }

    /// The hash of the counts of the hour starting at `hour_ms`.
    pub fn hours_key(&self, hour_ms: i64) -> String {
        format!("{}{HOURS_KEY_PREFIX}{hour_ms}", self.prefix)
    }

    /// The projects whose messages failed on `channel` with `config`.
    pub fn failed_projects_key(&self, channel: DeliveryChannel, config: DeliveryConfig) -> String {
        format!(
            "{}{FAILED_PROJECTS_KEY_PREFIX}{}:{}",
            self.prefix,
            channel.as_str(),
            config.as_str()
        )
    }

    /// Counts one message (`write`): by its minute and by its hour, and its
    /// project among those a failure affects. A reason is kept for a failure
    /// alone, and only one [`reason`] keeps; a field this release could not
    /// read back is never written.
    pub async fn write(&self, record: &LedgerRecord) -> Result<(), String> {
        let mut key = record.key.clone();
        if !key.outcome.is_failure() || !reason::is_kept(&key.reason) {
            key.reason = String::new();
        }
        let field = key.to_field();
        if LedgerKey::parse_field(&field).is_none() {
            return Ok(());
        }
        let at_ms = record.at.unwrap_or_else(Utc::now).timestamp_millis();
        let hour_ms = hour_start_ms(at_ms);
        let (minutes_key, hours_key) = (self.minutes_key(hour_ms), self.hours_key(hour_ms));
        let minute_ms = at_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
        let field_of_minute = format!("{minute_ms}|{field}");
        let failed_for = record
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|id| is_project_id(id) && key.outcome.is_failure());
        let note_project = async {
            let Some(project) = failed_for else {
                return Ok(());
            };
            let keys = vec![self.failed_projects_key(key.channel, key.config)];
            let args = vec![
                project.to_string(),
                at_ms.to_string(),
                (at_ms - DAY_MS).to_string(),
                TTL.as_secs().to_string(),
            ];
            self.cache
                .run_script(&NOTE_FAILED_PROJECT, keys, args)
                .await?;
            Ok(())
        };
        let counted = async {
            tokio::try_join!(
                self.cache
                    .hash_increment_with_expiry(&minutes_key, &field_of_minute, 1, TTL),
                self.cache
                    .hash_increment_with_expiry(&hours_key, &field, 1, TTL),
                note_project,
            )
        };
        bounded(WRITE_TIMEOUT, counted).await?;
        Ok(())
    }

    /// Every count of the last 24 hours, read at once (`read`): the
    /// minutes of the last hour and of the hour the day starts in, each of the
    /// last 24 hours, and how many projects' messages failed on each channel.
    /// An error when the cache cannot be read, so nothing is said of delivery.
    pub async fn read(&self, now: DateTime<Utc>) -> Result<LedgerRead, String> {
        let now_ms = now.timestamp_millis();
        let day_hours = day_hours(now_ms);
        let hashes = |keys: Vec<String>| {
            try_join_all(
                keys.into_iter()
                    .map(|key| async move { self.cache.hash_entries(&key).await }),
            )
        };
        let minutes = hashes(
            minute_hours(now_ms)
                .iter()
                .map(|hour| self.minutes_key(*hour))
                .collect(),
        );
        let hours = hashes(day_hours.iter().map(|hour| self.hours_key(*hour)).collect());
        let projects = NOTIFICATION_DELIVERY_CHANNELS
            .iter()
            .flat_map(|channel| DeliveryConfig::ALL.map(|config| (*channel, config)))
            .map(|(channel, config)| self.read_projects(channel, config, now_ms));
        let read = async { tokio::try_join!(minutes, hours, try_join_all(projects)) };
        let (minutes, hours, projects) = bounded(READ_TIMEOUT, read).await?;
        Ok(LedgerRead {
            minutes: minutes.iter().flat_map(to_minute_counts).collect(),
            hours: hours
                .iter()
                .zip(day_hours)
                .flat_map(|(hash, hour)| to_hour_counts(hash, hour))
                .collect(),
            projects,
        })
    }

    async fn read_projects(
        &self,
        channel: DeliveryChannel,
        config: DeliveryConfig,
        now_ms: i64,
    ) -> Result<ProjectsRead, CacheError> {
        let keys = vec![self.failed_projects_key(channel, config)];
        let since = vec![
            (now_ms - HOUR_MS).to_string(),
            (now_ms - DAY_MS).to_string(),
        ];
        let counts = self
            .cache
            .run_script(&COUNT_FAILED_PROJECTS, keys, since)
            .await?;
        let (last_hour, last_day): (u64, u64) = counts.convert()?;
        Ok(ProjectsRead {
            channel,
            config,
            last_hour,
            last_day,
        })
    }

    /// The counts by the minute of the hour `now` is in and of the hour
    /// before it, which hold the last hour.
    pub async fn read_last_hour(&self, now: DateTime<Utc>) -> Result<Vec<MinuteCount>, String> {
        let this_hour = hour_start_ms(now.timestamp_millis());
        let mut minutes = Vec::new();
        for hour_ms in [this_hour - HOUR_MS, this_hour] {
            let minutes_key = self.minutes_key(hour_ms);
            let entries = bounded(WRITE_TIMEOUT, self.cache.hash_entries(&minutes_key)).await?;
            minutes.extend(to_minute_counts(&entries));
        }
        Ok(minutes)
    }
}

/// A minutes hash's counts (`toMinuteCounts`): a field this release does not
/// write is left out, and so is one whose reason is not a code it keeps.
pub fn to_minute_counts(hash: &HashMap<String, String>) -> Vec<MinuteCount> {
    let mut counts: Vec<MinuteCount> = hash
        .iter()
        .filter_map(|(field, value)| {
            let (minute, rest) = field.split_once('|')?;
            if minute.is_empty() {
                return None;
            }
            let minute_ms = minute.parse::<i64>().ok()?;
            let key = LedgerKey::parse_field(rest)?;
            let count = to_count(value);
            (reason::is_kept(&key.reason) && count > 0).then_some(MinuteCount {
                key,
                minute_ms,
                count,
            })
        })
        .collect();
    counts.sort_by(|a, b| {
        a.minute_ms
            .cmp(&b.minute_ms)
            .then_with(|| a.key.to_field().cmp(&b.key.to_field()))
    });
    counts
}

/// An hours hash's counts (`toHourCounts`): a field this release does not
/// write is left out.
pub fn to_hour_counts(hash: &HashMap<String, String>, hour_ms: i64) -> Vec<HourCount> {
    let mut counts: Vec<HourCount> = hash
        .iter()
        .filter_map(|(field, value)| {
            let key = LedgerKey::parse_field(field)?;
            let count = to_count(value);
            (reason::is_kept(&key.reason) && count > 0).then_some(HourCount {
                key,
                hour_ms,
                count,
            })
        })
        .collect();
    counts.sort_by_key(|count| count.key.to_field());
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeliveryOutcome;

    #[test]
    fn a_project_is_taken_by_its_id_alone() {
        assert!(is_project_id("6f9619ff-8b86-d011-b42d-00c04fc964ff"));
        assert!(is_project_id("abcdefgh"));
        assert!(!is_project_id("short"));
        assert!(!is_project_id("Acme Corporation"));
        assert!(!is_project_id(&"a".repeat(65)));
    }

    #[test]
    fn a_count_is_a_whole_number_above_zero() {
        assert_eq!(to_count("3"), 3);
        assert_eq!(to_count("3.7"), 3);
        assert_eq!(to_count("0"), 0);
        assert_eq!(to_count("-2"), 0);
        assert_eq!(to_count("many"), 0);
    }

    #[test]
    fn a_hash_s_counts_leave_out_what_this_release_does_not_write() {
        let hash: HashMap<String, String> = [
            ("1000|sms|server|1|failed|twilio:21211", "2"),
            ("1000|sms|server|1|failed|twilio:500", "4"),
            ("1000|fax|server|1|failed|", "1"),
            ("|sms|server|1|failed|", "1"),
            ("1000|email|project|0|sent|", "0"),
            ("1060|email|project|0|sent|", "5"),
        ]
        .into_iter()
        .map(|(field, value)| (field.to_string(), value.to_string()))
        .collect();
        let counts = to_minute_counts(&hash);
        assert_eq!(counts.len(), 2, "{counts:?}");
        assert_eq!(counts[0].minute_ms, 1000);
        assert_eq!(counts[0].key.reason, "twilio:21211");
        assert_eq!(counts[0].count, 2);
        assert_eq!(counts[1].key.outcome, DeliveryOutcome::Sent);
        assert_eq!(counts[1].key.config, DeliveryConfig::Project);
        let hours: HashMap<String, String> = [
            ("call|server|1|answered|", "3"),
            ("call|server|1|answered", "3"),
        ]
        .into_iter()
        .map(|(field, value)| (field.to_string(), value.to_string()))
        .collect();
        let counts = to_hour_counts(&hours, 7_200_000);
        assert_eq!(counts.len(), 1);
        assert_eq!(counts[0].hour_ms, 7_200_000);
        assert_eq!(counts[0].key.outcome, DeliveryOutcome::Answered);
    }

    /// On a cluster of Valkeys a script is only given keys of one server.
    #[test]
    fn each_script_has_one_key() {
        for script in [&NOTE_FAILED_PROJECT, &COUNT_FAILED_PROJECTS] {
            assert!(script.lua().contains("KEYS[1]"));
            assert!(!script.lua().contains("KEYS[2]"), "{}", script.lua());
        }
    }

    #[tokio::test]
    async fn bounded_reports_timeout_when_command_exceeds_deadline() {
        let err = bounded(Duration::from_millis(5), async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok::<(), CacheError>(())
        })
        .await;
        assert!(
            matches!(err, Err(ref msg) if msg.contains("Valkey did not answer within 5 ms")),
            "expected timeout error, got {err:?}"
        );
    }
}
