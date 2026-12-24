//! Statements that every host of a cluster does (`ON CLUSTER`).
//!
//! ClickHouse keeps one for a host that is busy or away, which does it by itself as soon as it can.
//! So a late host is no failure: ClickHouse answers which ones are late. A host on which the
//! statement failed is one.

use super::is_read_statement;
use std::time::Duration;

const OUTPUT_MODE: &str = "distributed_ddl_output_mode";
const TASK_TIMEOUT: &str = "distributed_ddl_task_timeout";

/// How long ClickHouse waits for the hosts by itself, in seconds.
const USUAL_WAIT_SECS: u64 = 180;

/// How much sooner than the client that asked it, in seconds.
const SPARE_SECS: u64 = 10;

/// Whether every host of a cluster does `sql`.
fn is_on_cluster(sql: &str) -> bool {
    let is_insert = sql
        .trim_start()
        .get(..6)
        .is_some_and(|word| word.eq_ignore_ascii_case("INSERT"));
    !is_insert && !is_read_statement(sql) && sql.contains("ON CLUSTER ")
}

/// The HTTP settings a statement for every host of a cluster carries, but for those `named`
/// already: a late host is told, not refused, and ClickHouse answers before a client that waits
/// `request_timeout` gives up.
pub(super) fn on_cluster_settings<'a>(
    sql: &str,
    request_timeout: Duration,
    named: impl Iterator<Item = &'a str>,
) -> Vec<(&'static str, String)> {
    if !is_on_cluster(sql) {
        return Vec::new();
    }
    let mut settings = vec![(OUTPUT_MODE, "null_status_on_timeout".to_string())];
    let wait = request_timeout.as_secs().saturating_sub(SPARE_SECS);
    if wait < USUAL_WAIT_SECS {
        settings.push((TASK_TIMEOUT, wait.max(1).to_string()));
    }
    let named: Vec<&str> = named.collect();
    settings.retain(|(name, _)| !named.contains(name));
    settings
}

/// The hosts that had not done a statement yet when ClickHouse gave this `answer` to it.
pub(crate) fn late_hosts(answer: &str) -> Vec<&str> {
    let hosts = answer.lines().filter_map(|line| {
        // The host, its port, and the status, which is NULL for one that is late.
        let mut fields = line.split('\t');
        let host = fields.next()?;
        (fields.nth(1)? == r"\N").then_some(host)
    });
    hosts.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent_with(sql: &str, seconds: u64, named: &[&str]) -> Vec<(&'static str, String)> {
        on_cluster_settings(sql, Duration::from_secs(seconds), named.iter().copied())
    }

    #[test]
    fn a_statement_for_every_host_asks_which_are_late() {
        let late_is_told = [(OUTPUT_MODE, "null_status_on_timeout".to_string())];
        for sql in [
            "ALTER TABLE d.t ON CLUSTER 'c' UPDATE a = 1 WHERE 1",
            "CREATE TABLE d.t ON CLUSTER 'c' (a UInt8) ENGINE = Memory",
            "DROP VIEW IF EXISTS d.v ON CLUSTER 'c' SYNC",
            "RENAME TABLE d.a TO d.b ON CLUSTER 'c'",
            "TRUNCATE TABLE d.t ON CLUSTER 'c'",
            "DELETE FROM d.t ON CLUSTER 'c' WHERE a = 1",
        ] {
            assert_eq!(sent_with(sql, 600, &[]), late_is_told, "{sql}");
            // The wait ends before the client that waits for it.
            let mut short = late_is_told.to_vec();
            short.push((TASK_TIMEOUT, "48".to_string()));
            assert_eq!(sent_with(sql, 58, &[]), short, "{sql}");
            assert_eq!(sent_with(sql, 1, &[])[1].1, "1");
            // What the caller names is the caller's.
            assert_eq!(sent_with(sql, 58, &[TASK_TIMEOUT]), late_is_told);
            assert!(sent_with(sql, 58, &[TASK_TIMEOUT, OUTPUT_MODE]).is_empty());
        }
        for sql in [
            "ALTER TABLE d.t UPDATE a = 1 WHERE 1",
            "SELECT 'ON CLUSTER '",
            "INSERT INTO d.t VALUES ('ON CLUSTER ')",
        ] {
            assert!(sent_with(sql, 58, &[]).is_empty(), "{sql}");
        }
    }

    #[test]
    fn the_late_hosts_are_those_without_a_status() {
        let answer =
            "ch-1\t9000\t0\t\t2\t0\nch-2\t9000\t\\N\t\\N\t1\t0\nch-3\t9000\t\\N\t\\N\t1\t1\n";
        assert_eq!(late_hosts(answer), ["ch-2", "ch-3"]);
        assert!(late_hosts("ch-1\t9000\t0\t\t0\t0\n").is_empty());
        assert!(late_hosts("").is_empty());
    }
}
