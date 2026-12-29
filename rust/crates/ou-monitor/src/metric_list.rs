//! The project's list of metrics (`MetricType`), which the Metrics page and every metric picker
//! read: each metric that a check or the poll of a device stores is entered in it, with what it
//! is and its unit (`TelemetryUtil.indexMetricNameServiceNameMap`).

use crate::monitor_metrics::{names, MonitorMetricPoint};
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::PgService;
use ou_telemetry::metric_catalog::{
    index_metric_name_service_name_map, with_jitter, MetricTypeEntry,
    METRIC_TYPE_FENCE_L1_MAX_ENTRIES, METRIC_TYPE_FENCE_TTL_SECONDS,
};
use ou_telemetry::ttl_cache::TtlCache;
use parking_lot::Mutex;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A metric's name, what it is, and its unit. The pages look a translation up by the English
/// description, so its words stay as they are.
type Listed = (&'static str, &'static str, &'static str);

/// What the checks of monitors store.
#[rustfmt::skip]
const OF_MONITORS: &[Listed] = &[
    (names::ONLINE, "Is Online status for monitor", ""),
    (names::RESPONSE_TIME, "Response Time (in ms) of this monitor", "ms"),
    (names::RESPONSE_STATUS_CODE, "Response Status Code for this monitor", "Status Code"),
    (names::EXECUTION_TIME, "Execution Time (in ms) of this monitor", "ms"),
    (names::HTTP_DNS_LOOKUP_TIME, "DNS lookup time for this monitor", "ms"),
    (names::HTTP_TCP_CONNECT_TIME, "TCP connect time for this monitor", "ms"),
    (names::HTTP_TLS_HANDSHAKE_TIME, "TLS handshake time for this monitor", "ms"),
    (names::HTTP_TIME_TO_FIRST_BYTE, "Time to first byte for this monitor", "ms"),
    (names::HTTP_DOWNLOAD_TIME, "Response download time for this monitor", "ms"),
    (names::PORT_DNS_LOOKUP_TIME, "DNS lookup time for this Port monitor", "ms"),
    (names::PORT_TCP_CONNECT_TIME, "TCP connect time for this Port monitor", "ms"),
    (names::PING_PACKET_LOSS_PERCENT, "Packet Loss (in %) for this monitor", "%"),
    (names::PING_JITTER, "Jitter (in ms) for this monitor", "ms"),
    (names::PING_REACHABLE, "Whether the device answered its probe's ping (1 yes, 0 no)", ""),
    (names::PING_ROUND_TRIP_TIME, "ICMP Response Time (in ms) of the device's ping", "ms"),
    (names::SSL_CERT_EXPIRES_IN_DAYS, "How many whole days the SSL certificate the probe was served has left before it expires. It drops by one a day, and jumps up when the certificate is renewed.", "days"),
    (names::NTP_CLOCK_OFFSET, "NTP Clock Offset (in ms) of this time server", "ms"),
    (names::NTP_STRATUM, "NTP Stratum of this time server", ""),
    (names::NTP_SYNCHRONIZED, "NTP Is Synchronized status of this time server", ""),
    (names::NTP_ROOT_DISPERSION, "NTP Root Dispersion (in ms) of this time server", "ms"),
    (names::CPU_USAGE_PERCENT, "CPU Usage (in %) of Server/VM", "%"),
    (names::CPU_TIME_USER_PERCENT, "CPU time spent in user space", "%"),
    (names::CPU_TIME_SYSTEM_PERCENT, "CPU time spent in kernel space", "%"),
    (names::CPU_TIME_IOWAIT_PERCENT, "CPU time spent waiting on I/O", "%"),
    (names::CPU_TIME_IDLE_PERCENT, "CPU time spent idle", "%"),
    (names::CPU_TIME_STEAL_PERCENT, "CPU time stolen by the hypervisor", "%"),
    (names::MEMORY_USAGE_PERCENT, "Memory Usage (in %) of Server/VM", "%"),
    (names::MEMORY_SWAP_USAGE_PERCENT, "Swap memory usage percentage", "%"),
    (names::MEMORY_AVAILABLE_BYTES, "Memory available to new allocations", "bytes"),
    (names::DISK_USAGE_PERCENT, "Disk Usage (in %) of Server/VM", "%"),
    (names::DISK_IO_READ_BYTES_TOTAL, "Total bytes read from disk since boot", "bytes"),
    (names::DISK_IO_WRITE_BYTES_TOTAL, "Total bytes written to disk since boot", "bytes"),
    (names::DISK_IO_READ_OPS_TOTAL, "Total disk read operations since boot", "ops"),
    (names::DISK_IO_WRITE_OPS_TOTAL, "Total disk write operations since boot", "ops"),
    (names::LOAD_AVG_1MIN, "1-minute load average", ""),
    (names::LOAD_AVG_5MIN, "5-minute load average", ""),
    (names::LOAD_AVG_15MIN, "15-minute load average", ""),
    (names::NETWORK_BYTES_RECEIVED_TOTAL, "Network bytes received since boot (per-interface)", "bytes"),
    (names::NETWORK_BYTES_SENT_TOTAL, "Network bytes sent since boot (per-interface)", "bytes"),
    (names::NETWORK_PACKETS_RECEIVED_TOTAL, "Network packets received since boot (per-interface)", "packets"),
    (names::NETWORK_PACKETS_SENT_TOTAL, "Network packets sent since boot (per-interface)", "packets"),
    (names::NETWORK_ERRORS_IN, "Network receive errors since boot (per-interface)", "errors"),
    (names::NETWORK_ERRORS_OUT, "Network transmit errors since boot (per-interface)", "errors"),
    (names::NETWORK_CONNECTIONS_ESTABLISHED, "Count of ESTABLISHED network connections", "connections"),
    (names::NETWORK_CONNECTIONS_LISTEN, "Count of LISTENing network sockets", "connections"),
    (names::HOST_UPTIME_SECONDS, "Host uptime in seconds", "seconds"),
    (names::PROCESS_COUNT_TOTAL, "Total running processes on the server", "processes"),
    (names::SNMP_INTERFACE_OPER_STATUS, "SNMP interface operational status (1 up, 0 down)", ""),
    (names::SNMP_INTERFACE_IN_BPS, "SNMP interface inbound bandwidth", "bps"),
    (names::SNMP_INTERFACE_OUT_BPS, "SNMP interface outbound bandwidth", "bps"),
    (names::SNMP_INTERFACE_UTILIZATION, "SNMP interface utilization", "%"),
    (names::SNMP_INTERFACE_ERRORS, "SNMP interface errors per second", "errors/s"),
    (names::SNMP_OID_VALUE, "Value of a polled SNMP OID", ""),
    (names::PROBES_CONNECTED, "How many of the probes this monitor watches are connected", "probes"),
    (names::PROBES_DISCONNECTED, "How many of the probes this monitor watches are disconnected", "probes"),
    (names::PROBES_BEHIND, "How many of the probes this monitor watches are behind", "probes"),
    ("oneuptime.monitor.database.uptime.seconds", "Seconds since the database server started. A sudden drop means the server restarted - often the real story behind a burst of connection errors.", "s"),
    ("oneuptime.monitor.database.metric.groups.failed", "How many collection groups failed on the last check, usually because the monitoring login is missing a grant or an engine feature is off. Alert on this to catch lost visibility - a partial failure never takes the monitor offline.", ""),
    ("oneuptime.monitor.database.connections.total", "Client connections currently open to the server. Compare against the maximum to see how much headroom is left.", ""),
    ("oneuptime.monitor.database.connections.active", "Connections actually executing a statement right now, as opposed to sitting idle. Sustained growth here is the earliest sign of saturation.", ""),
    ("oneuptime.monitor.database.connections.max", "The server's configured connection ceiling. SQL Server leaves this unlimited by default, so it is not reported there.", ""),
    ("oneuptime.monitor.database.connections.used.percent", "Open connections as a percentage of the configured ceiling. The single best connection-exhaustion alert: page at 90%, warn at 75%.", "%"),
    ("oneuptime.monitor.database.connections.idle.in.transaction", "PostgreSQL backends holding an open transaction while doing nothing. These pin the xmin horizon, block vacuum, and quietly cause table bloat.", ""),
    ("oneuptime.monitor.database.connections.aborted.total", "Cumulative failed connection attempts since server start. A rising rate points at bad credentials, TLS problems, or a client pool misconfiguration.", ""),
    ("oneuptime.monitor.database.transactions.total", "Cumulative committed plus rolled-back transactions. Difference two points in time to get transactions per second.", ""),
    ("oneuptime.monitor.database.queries.total", "Cumulative statements (MySQL) or batch requests (SQL Server) executed since server start. Difference it to get throughput.", ""),
    ("oneuptime.monitor.database.queries.slow.total", "Cumulative statements that exceeded MySQL's long_query_time. Requires the slow query log threshold to be set meaningfully.", ""),
    ("oneuptime.monitor.database.rollback.percent", "Share of transactions since the previous check that rolled back rather than committed. A step change usually means the application started throwing where it used to succeed.", "%"),
    ("oneuptime.monitor.database.query.longest.seconds", "Age of the oldest statement currently executing. Catches a runaway report holding resources long before it shows up as a timeout somewhere else.", "s"),
    ("oneuptime.monitor.database.transaction.longest.seconds", "Age of the oldest open transaction. Long transactions block vacuum on PostgreSQL and grow the log on MySQL and SQL Server.", "s"),
    ("oneuptime.monitor.database.transaction.open.count", "Transactions currently open against the InnoDB engine.", ""),
    ("oneuptime.monitor.database.sessions.blocked", "Sessions waiting on a lock held by another session. Anything sustained above zero is a user-visible stall.", ""),
    ("oneuptime.monitor.database.locks.waiting", "Lock requests that have not been granted yet. Rises before blocked sessions does, so it makes a good early warning.", ""),
    ("oneuptime.monitor.database.deadlocks.total", "Cumulative deadlocks detected and broken by the server. Stock MySQL exposes no deadlock counter, so this is PostgreSQL and SQL Server only.", ""),
    ("oneuptime.monitor.database.table.locks.waited.total", "Cumulative table-level lock requests that had to wait. Typically points at MyISAM tables or explicit LOCK TABLES usage.", ""),
    ("oneuptime.monitor.database.cache.hit.percent", "Share of block reads since the previous check served from the buffer cache instead of disk. A sustained fall means the working set no longer fits in memory.", "%"),
    ("oneuptime.monitor.database.disk.reads.total", "Cumulative reads that had to go to disk rather than the cache. Difference it to get read rate.", ""),
    ("oneuptime.monitor.database.disk.writes.total", "Cumulative physical writes issued by the storage engine.", ""),
    ("oneuptime.monitor.database.io.read.time.ms", "Cumulative milliseconds spent waiting on read I/O. PostgreSQL only reports this when track_io_timing is on; the series is simply absent otherwise.", "ms"),
    ("oneuptime.monitor.database.io.write.time.ms", "Cumulative milliseconds spent waiting on write I/O. Same track_io_timing caveat as read time on PostgreSQL.", "ms"),
    ("oneuptime.monitor.database.page.life.expectancy.seconds", "How long SQL Server expects a page to stay in the buffer pool. Falling PLE is the classic memory-pressure signal.", "s"),
    ("oneuptime.monitor.database.memory.grants.pending", "Queries waiting for a memory grant before they can run. Anything above zero means queries are queueing on memory.", ""),
    ("oneuptime.monitor.database.size.bytes", "On-disk size of the monitored database. Chart it over weeks to turn capacity planning into arithmetic.", "bytes"),
    ("oneuptime.monitor.database.temp.bytes.total", "Cumulative bytes PostgreSQL spilled to temporary files because work_mem was too small for a sort or hash.", "bytes"),
    ("oneuptime.monitor.database.temp.disk.tables.total", "Cumulative internal temporary tables MySQL had to materialize on disk instead of in memory.", ""),
    ("oneuptime.monitor.database.log.space.used.percent", "Percentage of the SQL Server transaction log in use. A log that fills stops all writes, so this is worth paging on.", "%"),
    ("oneuptime.monitor.database.tempdb.free.bytes", "Unallocated space left in tempdb. Running tempdb dry takes down every session that needs a spill or a version store.", "bytes"),
    ("oneuptime.monitor.database.replica.count", "Replicas currently streaming from this server. Alert on a drop to catch a replica that detached silently.", ""),
    ("oneuptime.monitor.database.replication.lag.seconds", "How far behind the replica is, in seconds. Reported from whichever side of the replication link this monitor is connected to. SQL Server availability groups do not publish a delay in seconds - use Replication Lag (Bytes) there.", "s"),
    ("oneuptime.monitor.database.replication.lag.bytes", "Bytes of WAL sent but not yet replayed, or the SQL Server send and redo queue. Survives an idle primary, where lag in seconds reads as zero.", "bytes"),
    ("oneuptime.monitor.database.is.in.recovery", "1 when this PostgreSQL server is a standby, 0 when it is a primary. Alert on a change to catch an unplanned failover.", ""),
    ("oneuptime.monitor.database.replication.slots.inactive", "PostgreSQL replication slots with no consumer attached. Each one pins WAL forever and will eventually fill the disk.", ""),
    ("oneuptime.monitor.database.transaction.id.used.percent", "How far the oldest unfrozen transaction ID has advanced toward wraparound. PostgreSQL shuts down writes if this ever reaches 100%, which makes it the most important PostgreSQL metric almost nobody watches.", "%"),
    ("oneuptime.monitor.database.dead.tuples", "Dead rows waiting to be reclaimed by vacuum across user tables. Growth without a matching vacuum means bloat and worsening plans.", ""),
    ("oneuptime.monitor.database.tables.never.autovacuumed", "User tables that have dead rows but have never been autovacuumed - usually a sign autovacuum is starved or disabled for them.", ""),
    ("oneuptime.monitor.database.checkpoints.requested.total", "Cumulative checkpoints forced by WAL volume rather than by the timer. A high ratio against timed checkpoints means max_wal_size is too small.", ""),
    ("oneuptime.monitor.database.checkpoints.timed.total", "Cumulative checkpoints triggered on schedule. The healthy counterpart to requested checkpoints.", ""),
];

/// What the polls of network devices store, where it is not what a monitor's check stores.
#[rustfmt::skip]
const OF_NETWORK_DEVICES: &[Listed] = &[
    (names::ONLINE, "Reachability of this network device by ping or SNMP (1 up, 0 down)", ""),
    (names::RESPONSE_TIME, "SNMP walk time of this network device (absent when the poll ran no walk)", "ms"),
    (names::PING_ROUND_TRIP_TIME, "Ping round-trip time to this network device", "ms"),
    (names::PING_PACKET_LOSS_PERCENT, "Ping packet loss to this network device", "%"),
    (names::PING_JITTER, "Ping jitter to this network device", "ms"),
    (names::SNMP_INTERFACE_FC_PER_SECOND, "Fibre Channel counters per second of a SAN switch port (CRC errors, link failures, discards, credit loss)", "/s"),
    (names::SNMP_TRANSCEIVER_RX_POWER, "Transceiver rx power of a network device port (SFP, SFP+, QSFP)", "dBm"),
    (names::SNMP_TRANSCEIVER_TX_POWER, "Transceiver tx power of a network device port (SFP, SFP+, QSFP)", "dBm"),
    (names::SNMP_TRANSCEIVER_TEMPERATURE, "Transceiver temperature of a network device port (SFP, SFP+, QSFP)", "°C"),
    (names::SNMP_TRANSCEIVER_VOLTAGE, "Transceiver supply voltage of a network device port (SFP, SFP+, QSFP)", "V"),
    (names::SNMP_TRANSCEIVER_BIAS_CURRENT, "Transceiver bias current of a network device port (SFP, SFP+, QSFP)", "mA"),
    // A cell has its column's unit, and the columns of a table have many.
    (names::SNMP_TABLE_VALUE, "Value of a walked SNMP table cell", ""),
];

/// Enters the metrics that checks and polls store in their projects' lists.
#[derive(Clone)]
pub(crate) struct MetricList {
    pool: PgPool,
    service: Arc<PgService>,
    valkey: Option<ValkeyCacheBackend>,
    /// What was entered lately, so that a check with no new metric asks PostgreSQL nothing.
    entered: Arc<Mutex<TtlCache<()>>>,
}

impl MetricList {
    pub(crate) fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        Self {
            pool,
            service,
            valkey: None,
            entered: Arc::new(Mutex::new(TtlCache::new(METRIC_TYPE_FENCE_L1_MAX_ENTRIES))),
        }
    }

    /// Shares what was entered lately with the other servers.
    pub(crate) fn with_valkey(mut self, valkey: ValkeyCacheBackend) -> Self {
        self.valkey = Some(valkey);
        self
    }

    /// Enters the metrics of `points`, which one check or one poll stored. One that cannot be
    /// entered is logged, and a later check tries again.
    pub(crate) async fn enter(&self, points: &[MonitorMetricPoint]) {
        let Some(first) = points.first() else {
            return;
        };
        let project_id = first.project_id.to_string();
        // A monitor and a device say the same name in words of their own.
        let key = |entry: &MetricTypeEntry| {
            format!("{project_id}:{}:{}", first.primary_entity_type, entry.name)
        };
        let mut entries = entries_of(points);
        {
            let mut entered = self.entered.lock();
            entries.retain(|entry| entered.get(&key(entry), Instant::now()).is_none());
        }
        if entries.is_empty() {
            return;
        }
        index_metric_name_service_name_map(
            &self.pool,
            &self.service,
            self.valkey.as_ref(),
            &project_id,
            &entries,
        )
        .await;
        let mut entered = self.entered.lock();
        for entry in &entries {
            let kept_for = Duration::from_secs(with_jitter(METRIC_TYPE_FENCE_TTL_SECONDS));
            entered.set(&key(entry), (), kept_for, Instant::now());
        }
    }
}

/// The metrics of `points`, each once. The fingerprint of a DNS answer is none: it is there for
/// the next check to compare, not for a chart.
fn entries_of(points: &[MonitorMetricPoint]) -> Vec<MetricTypeEntry> {
    let by_name: BTreeMap<&str, &MonitorMetricPoint> = points
        .iter()
        .map(|point| (point.name.as_str(), point))
        .collect();
    by_name
        .into_iter()
        .filter_map(|(name, point)| {
            let (description, unit) = description_and_unit(name, point.primary_entity_type)?;
            Some(MetricTypeEntry {
                name: name.to_string(),
                description: Some(description),
                unit: Some(unit),
                ..MetricTypeEntry::default()
            })
        })
        .collect()
}

fn description_and_unit(name: &str, stored_for: &str) -> Option<(String, String)> {
    if let Some(captured) = name.strip_prefix(names::CUSTOM_METRIC_PREFIX) {
        return Some((format!("Custom metric: {captured}"), String::new()));
    }
    let of_devices = OF_NETWORK_DEVICES
        .iter()
        .filter(|_| stored_for == "NetworkDevice");
    let (_, description, unit) = of_devices
        .chain(OF_MONITORS)
        .find(|listed| listed.0 == name)?;
    Some((description.to_string(), unit.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor_metrics::extract_monitor_metric_points;
    use crate::network_device_walk::{build_walk_metric_points, WalkMetricPointsInput};
    use chrono::{DateTime, Utc};
    use serde_json::{json, Value};
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What the server of release 18.8.0 enters for a check of each kind of monitor, and for a
    /// poll of a network device.
    const NODE: &str = include_str!("../tests/fixtures/node_metric_list.json");

    /// The list as the recording has it: each name with its description and its unit.
    fn list_of(points: &[MonitorMetricPoint]) -> Value {
        let listed = entries_of(points).into_iter().map(|entry| {
            let says = json!({ "description": entry.description, "unit": entry.unit });
            (entry.name, says)
        });
        Value::Object(listed.collect())
    }

    #[test]
    fn a_check_of_every_kind_of_monitor_enters_what_node_enters() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let now: DateTime<Utc> = "2026-10-07T10:00:00Z".parse()?;
        let checks = node["monitors"].as_array().ok_or("no checks")?;
        for recorded in checks {
            let kind = recorded["monitorType"].as_str().ok_or("no type")?;
            let points = extract_monitor_metric_points(
                kind,
                Uuid::nil(),
                Uuid::nil(),
                Some("Example"),
                Some(Uuid::nil()),
                Some("Example"),
                None,
                &recorded["check"],
                now,
                30,
                &[],
            );
            let mut list = recorded["list"].clone();
            // How long a query took is stored here, where Node only judged it.
            if kind == "SQL Query" {
                let says = "Execution Time (in ms) of this monitor";
                list[names::EXECUTION_TIME] = json!({ "description": says, "unit": "ms" });
            }
            assert_eq!(list_of(&points), list, "{kind}");
        }
        assert_eq!(checks.len(), 21);
        Ok(())
    }

    #[test]
    fn a_poll_of_a_network_device_enters_what_node_enters() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let recorded = &node["networkDevice"];
        let points = build_walk_metric_points(&WalkMetricPointsInput {
            project_id: Uuid::nil(),
            device_id: Uuid::nil(),
            device_name: "switch-1",
            site: None,
            probe_id: Uuid::nil(),
            is_online: true,
            report: &recorded["poll"],
            time: "2026-10-07T10:00:00Z".parse()?,
            retention_days: 30,
        });
        // Node has the unit of the last cell a poll read for the cells of every table.
        let mut list = recorded["list"].clone();
        list[names::SNMP_TABLE_VALUE]["unit"] = json!("");
        assert_eq!(list_of(&points), list);
        Ok(())
    }
}
