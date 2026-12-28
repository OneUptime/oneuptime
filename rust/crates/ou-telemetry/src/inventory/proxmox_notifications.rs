//! What Proxmox VE's own notifications say of a cluster: how the last backup of each guest went,
//! and when the cluster last sent one (`Common/Utils/Proxmox/ProxmoxNotifications.ts`).
//!
//! They arrive as log records, through the webhook target that a cluster's setup guide creates.
//! The message of a backup job has a table with a row for each guest of the job.

use super::container_host::{parse_id, InventoryWriteError};
use super::snapshot::{int4, int8};
use super::UPSERT_BATCH_SIZE;
use chrono::{DateTime, Utc};
use ou_config::js;
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::BTreeMap;

/// What makes a log record a notification: its type.
pub(crate) const TYPE_ATTRIBUTE: &str = "pve.notification.type";

/// The type that a backup job's result has.
const BACKUP_JOB: &str = "vzdump";

/// The most guests that are read of one job, more than a cluster has.
const MAX_GUESTS_OF_A_JOB: usize = 10_000;

/// How the backup of a guest went.
#[derive(Debug, Clone, PartialEq)]
struct GuestBackup {
    /// Unique in a cluster.
    vmid: i32,
    /// False also for a guest that the job never got to: there is no backup of it.
    is_good: bool,
    seconds: Option<i32>,
    bytes: Option<i64>,
}

/// The last backup of a guest, of those a request tells of.
#[derive(Debug, Clone, PartialEq)]
struct LastBackup {
    backup: GuestBackup,
    finished_at: DateTime<Utc>,
    last_good_at: Option<DateTime<Utc>>,
}

/// What a cluster's notifications say.
#[derive(Debug, Default)]
struct ClusterNotifications {
    newest_at: Option<DateTime<Utc>>,
    /// By VMID.
    backups: BTreeMap<i32, LastBackup>,
}

impl ClusterNotifications {
    /// Reads one of them. A job's is sent when the job ends.
    fn observe(&mut self, notification_type: &str, message: &str, sent_at: DateTime<Utc>) {
        self.newest_at = self.newest_at.max(Some(sent_at));
        if notification_type != BACKUP_JOB {
            return;
        }
        for backup in guests_of_a_job(message) {
            let good_at = backup.is_good.then_some(sent_at);
            let last = self
                .backups
                .entry(backup.vmid)
                .or_insert_with(|| LastBackup {
                    backup: backup.clone(),
                    finished_at: sent_at,
                    last_good_at: good_at,
                });
            last.last_good_at = last.last_good_at.max(good_at);
            if sent_at >= last.finished_at {
                last.finished_at = sent_at;
                last.backup = backup;
            }
        }
    }
}

/// The notifications of a request, by cluster row id.
#[derive(Debug, Default)]
pub(super) struct ProxmoxNotifications(BTreeMap<String, ClusterNotifications>);

impl ProxmoxNotifications {
    /// Reads a log record of a cluster, if it is a notification. `sent_at` is the time it says;
    /// a cluster whose clock runs ahead would keep every later result out, so none is later than
    /// now.
    pub(super) fn observe(
        &mut self,
        cluster_id: &str,
        attributes: &BTreeMap<String, String>,
        message: &str,
        sent_at: DateTime<Utc>,
    ) {
        if let Some(notification_type) = type_of(attributes) {
            self.0.entry(cluster_id.to_string()).or_default().observe(
                notification_type,
                message,
                sent_at.min(Utc::now()),
            );
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Writes how the backups went, and when each cluster last sent a notification. Never fails:
    /// a failure is logged.
    pub(super) async fn flush(self, pool: &PgPool, project_id: &str) {
        for (cluster_id, notifications) in self.0 {
            if let Err(error) =
                record_backups(pool, project_id, &cluster_id, notifications.backups).await
            {
                tracing::warn!(
                    "How the backups of Proxmox cluster {cluster_id} went could not be stored: {error}"
                );
            }
            if let Some(sent_at) = notifications.newest_at {
                if let Err(error) = record_notification(pool, &cluster_id, sent_at).await {
                    tracing::warn!(
                        "When Proxmox cluster {cluster_id} last sent a notification could not be stored: {error}"
                    );
                }
            }
        }
    }
}

/// The type of a notification; none for any other log record.
pub(crate) fn type_of(attributes: &BTreeMap<String, String>) -> Option<&str> {
    attributes
        .get(TYPE_ATTRIBUTE)
        .map(|text| js::trim(text))
        .filter(|text| !text.is_empty())
}

/// The guests in the table below `Details`, with a line of `=` under it, in a job's message. None
/// where a job failed before it came to a guest.
fn guests_of_a_job(message: &str) -> Vec<GuestBackup> {
    let mut lines = message.split('\n').map(js::trim).peekable();
    let is_rule = |line: &&str| !line.is_empty() && line.bytes().all(|byte| byte == b'=');
    while let Some(line) = lines.next() {
        if line == "Details" && lines.next_if(is_rule).is_some() {
            break;
        }
    }
    let labels = lines.find(|line| !line.is_empty()).unwrap_or_default();
    if !labels.starts_with("VMID") {
        return Vec::new();
    }
    lines
        .take_while(|line| !line.is_empty() && !line.starts_with("Total "))
        .filter_map(guest_of_a_row)
        .take(MAX_GUESTS_OF_A_JOB)
        .collect()
}

/// A row: VMID, name, status, the time it took, its size and its file. The name can have spaces.
fn guest_of_a_row(row: &str) -> Option<GuestBackup> {
    let words: Vec<&str> = row.split(' ').filter(|word| !word.is_empty()).collect();
    let vmid = int4(whole(words.first()?)).filter(|vmid| *vmid > 0)?;
    let after_the_name = words.get(2..)?;
    let status = after_the_name
        .iter()
        .position(|word| matches!(*word, "ok" | "err" | "todo"))?;
    let (is_good, rest) = match &after_the_name[status..] {
        [status, rest @ ..] => (*status == "ok", rest),
        [] => return None,
    };
    let size = rest
        .windows(2)
        .position(|pair| matches!(pair, [amount, unit] if bytes_of(amount, unit).is_some()));
    let (time, bytes) = match size {
        Some(at) => (&rest[..at], bytes_of(rest[at], rest[at + 1])),
        None => (rest.get(..1).unwrap_or_default(), None),
    };
    Some(GuestBackup {
        vmid,
        is_good,
        seconds: int4(seconds_of(time).map(f64::round)),
        bytes: int8(bytes.map(f64::round)),
    })
}

/// `1h 1m 40s` in seconds; none for what is no time.
fn seconds_of(words: &[&str]) -> Option<f64> {
    let parts: Option<Vec<f64>> = words.iter().map(|word| part_of_a_time(word)).collect();
    parts
        .filter(|parts| !parts.is_empty())
        .map(|parts| parts.iter().sum())
}

/// `3m`, `32s` or `<0.1s`, in seconds.
fn part_of_a_time(word: &str) -> Option<f64> {
    let word = word.strip_prefix('<').unwrap_or(word);
    let (amount, unit) = word.split_at_checked(word.len().checked_sub(1)?)?;
    let seconds = match unit {
        "y" => 365 * 24 * 3600,
        "M" => 30 * 24 * 3600,
        "w" => 7 * 24 * 3600,
        "d" => 24 * 3600,
        "h" => 3600,
        "m" => 60,
        "s" => 1,
        _ => return None,
    };
    Some(decimal(amount)? * f64::from(seconds))
}

/// `18.4` and `GiB` in bytes.
fn bytes_of(amount: &str, unit: &str) -> Option<f64> {
    let (base, power) = match unit {
        "B" => (1, 1),
        "KiB" => (1024, 1),
        "MiB" => (1024, 2),
        "GiB" => (1024, 3),
        "TiB" => (1024, 4),
        "PiB" => (1024, 5),
        "EiB" => (1024, 6),
        "KB" => (1000, 1),
        "MB" => (1000, 2),
        "GB" => (1000, 3),
        "TB" => (1000, 4),
        "PB" => (1000, 5),
        _ => return None,
    };
    Some(decimal(amount)? * f64::from(base).powi(power))
}

/// A number written with digits alone.
fn whole(word: &str) -> Option<f64> {
    decimal(word).filter(|_| !word.contains('.'))
}

/// A number written with digits and at most one point among them.
fn decimal(word: &str) -> Option<f64> {
    let is_digits =
        |digits: &str| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    let (whole, fraction) = word.split_once('.').unwrap_or((word, "0"));
    if !is_digits(whole) || !is_digits(fraction) {
        return None;
    }
    word.parse().ok().filter(|number: &f64| number.is_finite())
}

/// `ProxmoxResourceService.recordBackupResults`: only forward. A notification that arrives late
/// replaces no newer result, and a failure leaves the time of the last good backup as it is. A
/// guest that is not in the inventory yet is left out: the next job names it again.
async fn record_backups(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    backups: BTreeMap<i32, LastBackup>,
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let cluster = parse_id(cluster_id)?;
    let backups: Vec<LastBackup> = backups.into_values().collect();
    for backups in backups.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"UPDATE "ProxmoxResource" AS p SET
              "lastBackupStatus" = CASE WHEN p."lastBackupAt" > v."finishedAt"
                THEN p."lastBackupStatus" ELSE v."status" END,
              "lastBackupBytes" = CASE WHEN p."lastBackupAt" > v."finishedAt"
                THEN p."lastBackupBytes" ELSE v."bytes" END,
              "lastBackupDurationSeconds" = CASE WHEN p."lastBackupAt" > v."finishedAt"
                THEN p."lastBackupDurationSeconds" ELSE v."seconds" END,
              "lastBackupAt" = GREATEST(p."lastBackupAt", v."finishedAt"),
              "lastSuccessfulBackupAt" = GREATEST(p."lastSuccessfulBackupAt", v."goodAt"),
              "updatedAt" = now()
            FROM ("#,
        );
        query.push_values(backups, |mut row, last| {
            row.push_bind(last.backup.vmid)
                .push_bind(if last.backup.is_good { "ok" } else { "failed" })
                .push_bind(last.finished_at)
                .push_bind(last.backup.bytes)
                .push_bind(last.backup.seconds)
                .push_bind(last.last_good_at);
        });
        query
            .push(
                r#") AS v("vmid", "status", "finishedAt", "bytes", "seconds", "goodAt")
              WHERE p."kind" = 'Guest' AND p."vmid" = v."vmid" AND p."deletedAt" IS NULL
                AND p."projectId" = "#,
            )
            .push_bind(project)
            .push(r#" AND p."proxmoxClusterId" = "#)
            .push_bind(cluster);
        query.build().execute(pool).await?;
    }
    Ok(())
}

/// `ProxmoxClusterService.recordNotificationReceived`: only forward too.
async fn record_notification(
    pool: &PgPool,
    cluster_id: &str,
    sent_at: DateTime<Utc>,
) -> Result<(), InventoryWriteError> {
    sqlx::query(
        r#"UPDATE "ProxmoxCluster" SET "lastNotificationAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL
             AND ("lastNotificationAt" IS NULL OR "lastNotificationAt" < $2)"#,
    )
    .bind(parse_id(cluster_id)?)
    .bind(sent_at)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use flate2::read::GzDecoder;
    use serde_json::{json, Value};
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    /// Messages of backup jobs, and what Node wrote of each guest: VMID, result, seconds, bytes.
    const OF_NODE: &[u8] = include_bytes!("../../tests/fixtures/node_proxmox_backups.json.gz");

    fn as_node_wrote(guest: &GuestBackup) -> Value {
        let result = if guest.is_good { "ok" } else { "failed" };
        let bytes = guest.bytes.map(|bytes| bytes.to_string());
        json!([guest.vmid, result, guest.seconds, bytes])
    }

    #[test]
    fn a_job_s_guests_are_the_ones_node_read() -> TestResult {
        let cases: Vec<(String, Vec<Value>)> = serde_json::from_reader(GzDecoder::new(OF_NODE))?;
        assert!(cases.len() > 300);
        let mut guests = 0;
        for (message, of_node) in &cases {
            let read = guests_of_a_job(message);
            let read: Vec<Value> = read.iter().map(as_node_wrote).collect();
            assert_eq!(&read, of_node, "{message}");
            guests += read.len();
        }
        assert!(guests > 500);
        Ok(())
    }

    /// A number that a column does not hold lost the results of all guests of the cluster.
    #[test]
    fn a_number_that_a_column_does_not_hold_is_left_out() {
        let message = "Details\n=======\nVMID    Name    Status    Time    Size    Filename\n\
            100    a    ok    9999999999s    1 B    f\n\
            9999999999    b    ok    1s    1 B    f\n\
            101    c    ok    1s    99999999999 EiB    f\n\nTotal size: 1 B";
        let guests = guests_of_a_job(message);
        let guests: Vec<Value> = guests.iter().map(as_node_wrote).collect();
        assert_eq!(
            guests,
            [json!([100, "ok", null, "1"]), json!([101, "ok", 1, null])]
        );
    }

    #[test]
    fn a_message_of_any_length_is_read_in_a_time_in_line_with_it() {
        let words = "1 ".repeat(2_000_000);
        let lines = "Details\n".repeat(1_000_000);
        let head = "Details\n=======\nVMID    Name    Status";
        let row = format!("{head}\n100 name ok {words}\n");
        assert_eq!(guests_of_a_job(&row).len(), 1);
        assert!(guests_of_a_job(&lines).is_empty());
        let rows = "100    a    ok    1s    1 B    f\n".repeat(MAX_GUESTS_OF_A_JOB + 5);
        let guests = guests_of_a_job(&format!("{head}\n{rows}"));
        assert_eq!(guests.len(), MAX_GUESTS_OF_A_JOB);
    }

    #[test]
    fn the_last_backup_of_a_guest_is_the_newest_and_the_last_good_one_stays() -> TestResult {
        let message = |result: &str| {
            format!("Details\n=======\nVMID    Name    Status\n100    a    {result}    1s    1 B")
        };
        let at = |hour| {
            let at = Utc.with_ymd_and_hms(2026, 11, 1, hour, 0, 0);
            at.single().ok_or("no such time")
        };
        let mut cluster = ClusterNotifications::default();
        for (result, hour) in [("ok", 2), ("err", 4), ("ok", 1), ("todo", 3)] {
            cluster.observe(BACKUP_JOB, &message(result), at(hour)?);
        }
        cluster.observe("fencing", &message("ok"), at(5)?);
        assert_eq!(cluster.newest_at, Some(at(5)?));
        let last = cluster.backups.get(&100).ok_or("no guest 100")?;
        assert!(!last.backup.is_good);
        assert_eq!(last.finished_at, at(4)?);
        assert_eq!(last.last_good_at, Some(at(2)?));
        Ok(())
    }
}
