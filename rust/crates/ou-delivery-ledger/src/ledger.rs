//! The counts in Valkey, in the Node release's keys and fields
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
use fred::interfaces::ClientLike;
use fred::types::{ClusterHash, CustomCommand, Value};
use ou_cache::ValkeyCacheBackend;

use crate::{
    day_hours, hour_start_ms, minute_hours, reason, DeliveryChannel, DeliveryConfig, LedgerKey,
    DAY_MS, HOUR_MS, MINUTE_MS, NOTIFICATION_DELIVERY_CHANNELS,
};

const MINUTES_KEY_PREFIX: &str = "notification-delivery-minutes:";
const HOURS_KEY_PREFIX: &str = "notification-delivery-hours:";
const FAILED_PROJECTS_KEY_PREFIX: &str = "notification-delivery-failed-projects:";

/// Two days: the last 24 hours are read, and their first hour's minutes
/// (`TTL_IN_SECONDS`).
const TTL_SECS: i64 = 48 * 60 * 60;

/// No count may take longer than this to write.
const WRITE_TIMEOUT: Duration = Duration::from_millis(1500);

/// Nor every count of the last day to read.
const READ_TIMEOUT: Duration = Duration::from_secs(3);

/// The longest a project's id is as the counts take it (`PROJECT_ID_TEXT`).
const MAX_PROJECT_ID_LENGTH: usize = 64;

/// A single-key Valkey command emitted by [`DeliveryLedger::write`]. Keeping every write
/// command single-key lets `fred` route each key to its own hash slot on Valkey Cluster
/// without `CROSSSLOT` errors.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WriteCommand {
    name: &'static str,
    args: Vec<String>,
}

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

/// The counts in Valkey, under the Node release's keys or a test's own.
#[derive(Debug, Clone)]
pub struct DeliveryLedger {
    valkey: Arc<ValkeyCacheBackend>,
    prefix: String,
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
    command: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    match tokio::time::timeout(limit, command).await {
        Ok(answer) => answer,
        Err(_) => Err(format!(
            "Valkey did not answer within {} ms",
            limit.as_millis()
        )),
    }
}

/// Builds the single-key Valkey commands for writing `record` under `prefix`. Returns `None`
/// if the formatted ledger field cannot be read back by this release.
fn build_write_commands(prefix: &str, record: &LedgerRecord) -> Option<Vec<WriteCommand>> {
    let at_ms = record.at.unwrap_or_else(Utc::now).timestamp_millis();
    let hour_ms = hour_start_ms(at_ms);
    let minute_ms = at_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
    let mut key = record.key.clone();
    if !key.outcome.is_failure() || !reason::is_kept(&key.reason) {
        key.reason = String::new();
    }
    let field = key.to_field();
    LedgerKey::parse_field(&field)?;

    let minutes_key = format!("{prefix}{MINUTES_KEY_PREFIX}{hour_ms}");
    let hours_key = format!("{prefix}{HOURS_KEY_PREFIX}{hour_ms}");
    let ttl = TTL_SECS.to_string();
    let mut commands = vec![
        WriteCommand {
            name: "HINCRBY",
            args: vec![
                minutes_key.clone(),
                format!("{minute_ms}|{field}"),
                "1".to_string(),
            ],
        },
        WriteCommand {
            name: "EXPIRE",
            args: vec![minutes_key, ttl.clone()],
        },
        WriteCommand {
            name: "HINCRBY",
            args: vec![hours_key.clone(), field, "1".to_string()],
        },
        WriteCommand {
            name: "EXPIRE",
            args: vec![hours_key, ttl.clone()],
        },
    ];

    let project = record
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|id| is_project_id(id) && key.outcome.is_failure());
    if let Some(project) = project {
        let failed_key = format!(
            "{prefix}{FAILED_PROJECTS_KEY_PREFIX}{}:{}",
            key.channel.as_str(),
            key.config.as_str()
        );
        commands.push(WriteCommand {
            name: "ZADD",
            args: vec![failed_key.clone(), at_ms.to_string(), project.to_string()],
        });
        commands.push(WriteCommand {
            name: "ZREMRANGEBYSCORE",
            args: vec![
                failed_key.clone(),
                "-inf".to_string(),
                (at_ms - DAY_MS).to_string(),
            ],
        });
        commands.push(WriteCommand {
            name: "EXPIRE",
            args: vec![failed_key, ttl],
        });
    }

    Some(commands)
}

impl DeliveryLedger {
    /// The counts in `valkey`, under the Node release's keys.
    pub fn new(valkey: Arc<ValkeyCacheBackend>) -> Self {
        Self {
            valkey,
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
    ///
    /// Every command is sent as a single-key command in a Valkey pipeline routed
    /// with [`ClusterHash::FirstKey`] so Valkey Cluster never rejects writes with
    /// `CROSSSLOT`.
    pub async fn write(&self, record: &LedgerRecord) -> Result<(), String> {
        let Some(commands) = build_write_commands(&self.prefix, record) else {
            return Ok(());
        };
        let client = self.valkey.client();
        bounded(WRITE_TIMEOUT, async {
            let pipeline = client.pipeline();
            for cmd in commands {
                pipeline
                    .custom::<(), _>(
                        CustomCommand::new_static(cmd.name, ClusterHash::FirstKey, false),
                        cmd.args,
                    )
                    .await
                    .map_err(|err| err.to_string())?;
            }
            for result in pipeline.try_all::<Value>().await {
                result.map_err(|err| err.to_string())?;
            }
            Ok(())
        })
        .await
    }

    /// Every count of the last 24 hours, read in one round trip (`read`): the
    /// minutes of the last hour and of the hour the day starts in, each of the
    /// last 24 hours, and how many projects' messages failed on each channel.
    /// An error when Valkey cannot be read, so nothing is said of delivery.
    pub async fn read(&self, now: DateTime<Utc>) -> Result<LedgerRead, String> {
        let now_ms = now.timestamp_millis();
        let minute_hours = minute_hours(now_ms);
        let day_hours = day_hours(now_ms);
        let project_keys: Vec<(DeliveryChannel, DeliveryConfig)> = NOTIFICATION_DELIVERY_CHANNELS
            .iter()
            .flat_map(|channel| DeliveryConfig::ALL.map(|config| (*channel, config)))
            .collect();
        let client = self.valkey.client();
        let answers = bounded(READ_TIMEOUT, async {
            let pipeline = client.pipeline();
            let hgetall = || CustomCommand::new_static("HGETALL", ClusterHash::FirstKey, false);
            let zcount = || CustomCommand::new_static("ZCOUNT", ClusterHash::FirstKey, false);
            for hour in &minute_hours {
                pipeline
                    .custom::<(), _>(hgetall(), vec![self.minutes_key(*hour)])
                    .await
                    .map_err(|err| err.to_string())?;
            }
            for hour in &day_hours {
                pipeline
                    .custom::<(), _>(hgetall(), vec![self.hours_key(*hour)])
                    .await
                    .map_err(|err| err.to_string())?;
            }
            for (channel, config) in &project_keys {
                let key = self.failed_projects_key(*channel, *config);
                for since in [now_ms - HOUR_MS, now_ms - DAY_MS] {
                    pipeline
                        .custom::<(), _>(
                            zcount(),
                            vec![key.clone(), since.to_string(), "+inf".to_string()],
                        )
                        .await
                        .map_err(|err| err.to_string())?;
                }
            }
            Ok(pipeline.try_all::<Value>().await)
        })
        .await?;
        let mut answers = answers.into_iter();
        let mut next_hash = || -> Result<HashMap<String, String>, String> {
            match answers.next() {
                Some(answer) => answer
                    .and_then(|value| value.convert::<HashMap<String, String>>())
                    .map_err(|err| err.to_string()),
                None => Err("Valkey answered fewer commands than it was sent".to_string()),
            }
        };
        let mut read = LedgerRead::default();
        for _ in &minute_hours {
            read.minutes.extend(to_minute_counts(&next_hash()?));
        }
        for hour in &day_hours {
            read.hours.extend(to_hour_counts(&next_hash()?, *hour));
        }
        let mut next_count = || -> Result<u64, String> {
            match answers.next() {
                Some(answer) => answer
                    .and_then(|value| value.convert::<i64>())
                    .map(|count| u64::try_from(count).unwrap_or(0))
                    .map_err(|err| err.to_string()),
                None => Err("Valkey answered fewer commands than it was sent".to_string()),
            }
        };
        for (channel, config) in project_keys {
            read.projects.push(ProjectsRead {
                channel,
                config,
                last_hour: next_count()?,
                last_day: next_count()?,
            });
        }
        Ok(read)
    }

    /// The counts by the minute of the hour `now` is in and of the hour
    /// before it, which hold the last hour.
    pub async fn read_last_hour(&self, now: DateTime<Utc>) -> Result<Vec<MinuteCount>, String> {
        let this_hour = hour_start_ms(now.timestamp_millis());
        let mut minutes = Vec::new();
        for hour_ms in [this_hour - HOUR_MS, this_hour] {
            let entries = bounded(WRITE_TIMEOUT, async {
                self.valkey
                    .hash_entries(&self.minutes_key(hour_ms))
                    .await
                    .map_err(|err| err.to_string())
            })
            .await?;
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

    #[test]
    fn write_commands_are_single_key_and_never_use_cross_slot_lua() {
        let at = DateTime::from_timestamp_millis(1_760_000_000_000).unwrap_or_else(Utc::now);
        let failure = LedgerRecord {
            key: LedgerKey {
                channel: DeliveryChannel::Sms,
                config: DeliveryConfig::Project,
                is_on_call_page: true,
                outcome: DeliveryOutcome::Failed,
                reason: "twilio:21211".to_string(),
            },
            project_id: Some("6f9619ff-8b86-d011-b42d-00c04fc964ff".to_string()),
            at: Some(at),
        };
        let cmds = build_write_commands("p:", &failure).unwrap_or_default();
        assert_eq!(cmds.len(), 7);
        let names: Vec<&str> = cmds.iter().map(|c| c.name).collect();
        assert_eq!(
            names,
            vec![
                "HINCRBY",
                "EXPIRE",
                "HINCRBY",
                "EXPIRE",
                "ZADD",
                "ZREMRANGEBYSCORE",
                "EXPIRE",
            ]
        );
        // Distinct keys (minutes, hours, failed-projects) are each updated by single-key commands.
        assert_ne!(cmds[0].args[0], cmds[2].args[0]);
        assert_ne!(cmds[0].args[0], cmds[4].args[0]);
        assert_ne!(cmds[2].args[0], cmds[4].args[0]);

        let success = LedgerRecord {
            key: LedgerKey {
                outcome: DeliveryOutcome::Sent,
                ..failure.key
            },
            project_id: failure.project_id,
            at: Some(at),
        };
        let success_cmds = build_write_commands("p:", &success).unwrap_or_default();
        assert_eq!(success_cmds.len(), 4);
        assert!(success_cmds
            .iter()
            .all(|c| matches!(c.name, "HINCRBY" | "EXPIRE")));
    }

    #[tokio::test]
    async fn bounded_reports_timeout_when_command_exceeds_deadline() {
        let err = bounded(Duration::from_millis(5), async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok::<(), String>(())
        })
        .await;
        assert!(
            matches!(err, Err(ref msg) if msg.contains("Valkey did not answer within 5 ms")),
            "expected timeout error, got {err:?}"
        );
    }
}
