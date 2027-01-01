//! What a Database monitor read of its server.

use super::*;
use crate::criteria::words::compared::NumberStyle;
use crate::criteria::words::quoted::on_one_line;

const METRIC_PREFIX: &str = "oneuptime.monitor.database.";

/// The metrics of a Database monitor (`DatabaseMetricCatalog.ts`): each with its name, its unit
/// and the group its probe collects it with.
const METRICS: [(&str, &str, &str, &str); 41] = [
    ("uptime.seconds", "Uptime", "s", "Connections"),
    (
        "metric.groups.failed",
        "Metric Groups Failed",
        "",
        "Connections",
    ),
    ("connections.total", "Connections", "", "Connections"),
    (
        "connections.active",
        "Active Connections",
        "",
        "Connections",
    ),
    ("connections.max", "Maximum Connections", "", "Connections"),
    (
        "connections.used.percent",
        "Connections Used",
        "%",
        "Connections",
    ),
    (
        "connections.idle.in.transaction",
        "Idle In Transaction",
        "",
        "Connections",
    ),
    (
        "connections.aborted.total",
        "Aborted Connects",
        "",
        "Connections",
    ),
    ("transactions.total", "Transactions", "", "Throughput"),
    ("queries.total", "Queries", "", "Throughput"),
    ("queries.slow.total", "Slow Queries", "", "Throughput"),
    ("rollback.percent", "Rollback Ratio", "%", "Throughput"),
    (
        "query.longest.seconds",
        "Longest Running Query",
        "s",
        "Activity",
    ),
    (
        "transaction.longest.seconds",
        "Longest Open Transaction",
        "s",
        "Activity",
    ),
    (
        "transaction.open.count",
        "Open Transactions",
        "",
        "Activity",
    ),
    ("sessions.blocked", "Blocked Sessions", "", "Locks"),
    ("locks.waiting", "Lock Waits", "", "Locks"),
    ("deadlocks.total", "Deadlocks", "", "Locks"),
    ("table.locks.waited.total", "Table Lock Waits", "", "Locks"),
    ("cache.hit.percent", "Cache Hit Ratio", "%", "Throughput"),
    ("disk.reads.total", "Disk Reads", "", "Throughput"),
    ("disk.writes.total", "Disk Writes", "", "Throughput"),
    ("io.read.time.ms", "I/O Read Time", "ms", "Throughput"),
    ("io.write.time.ms", "I/O Write Time", "ms", "Throughput"),
    (
        "page.life.expectancy.seconds",
        "Page Life Expectancy",
        "s",
        "Throughput",
    ),
    (
        "memory.grants.pending",
        "Memory Grants Pending",
        "",
        "Throughput",
    ),
    ("size.bytes", "Database Size", "bytes", "Storage"),
    ("temp.bytes.total", "Temp Bytes Written", "bytes", "Storage"),
    ("temp.disk.tables.total", "Temp Disk Tables", "", "Storage"),
    ("log.space.used.percent", "Log Space Used", "%", "Storage"),
    ("tempdb.free.bytes", "TempDB Free Space", "bytes", "Storage"),
    ("replica.count", "Connected Replicas", "", "Replication"),
    (
        "replication.lag.seconds",
        "Replication Lag",
        "s",
        "Replication",
    ),
    (
        "replication.lag.bytes",
        "Replication Lag (Bytes)",
        "bytes",
        "Replication",
    ),
    ("is.in.recovery", "Is In Recovery", "", "Replication"),
    (
        "replication.slots.inactive",
        "Inactive Replication Slots",
        "",
        "Replication",
    ),
    (
        "transaction.id.used.percent",
        "Transaction ID Used",
        "%",
        "Maintenance",
    ),
    ("dead.tuples", "Dead Tuples", "", "Maintenance"),
    (
        "tables.never.autovacuumed",
        "Tables Never Autovacuumed",
        "",
        "Maintenance",
    ),
    (
        "checkpoints.requested.total",
        "Requested Checkpoints",
        "",
        "Maintenance",
    ),
    (
        "checkpoints.timed.total",
        "Timed Checkpoints",
        "",
        "Maintenance",
    ),
];

pub(super) fn is_online(judged: Judged<'_>) -> EvaluationText {
    let is_online = judged
        .at("/databaseMonitorResponse/isOnline")
        .or_else(|| judged.at("/isOnline"));
    if truthy(is_online) {
        return "The database was reachable.".into();
    }
    // The probe leaves the login out of what it says.
    let cause = judged
        .cause("/databaseMonitorResponse/connectionError")
        .or_else(|| judged.cause("/databaseMonitorResponse/failureCause"))
        .or_else(|| judged.cause("/failureCause"));
    match cause {
        Some(cause) => format!("The database was not reachable: {cause}").into(),
        None => "The database was not reachable.".into(),
    }
}

/// The metric a criteria asks about, as its owner chose it.
fn asked_metric(filter: &Map<String, Value>) -> Option<&str> {
    let metric = filter.get("databaseMonitorOptions")?.get("metricType")?;
    metric
        .as_str()
        .map(str::trim)
        .filter(|metric| !metric.is_empty())
}

/// Its name, its unit and its group.
fn known_metric(metric: &str) -> Option<(&'static str, &'static str, &'static str)> {
    let short = metric.strip_prefix(METRIC_PREFIX)?;
    let mut metrics = METRICS.iter();
    let (_, name, unit, group) = metrics.find(|(known, ..)| *known == short)?;
    Some((name, unit, group))
}

/// What the metric a criteria asks about is called.
pub(in crate::criteria) fn name_of(filter: &Map<String, Value>) -> Option<&'static str> {
    known_metric(asked_metric(filter)?).map(|(name, ..)| name)
}

/// How the values of the metric a criteria asks about are written.
pub(in crate::criteria) fn style_of(filter: &Map<String, Value>) -> NumberStyle<'static> {
    let unit = asked_metric(filter)
        .and_then(known_metric)
        .map(|(_, unit, _)| unit);
    NumberStyle {
        unit: unit.filter(|unit| !unit.is_empty()),
        metric_name: None,
    }
}

pub(super) fn metric(judged: Judged<'_>) -> EvaluationText {
    let Some(metric) = asked_metric(judged.filter) else {
        return "No database metric is configured on this criteria. Pick one from the metric \
                dropdown in the criteria editor."
            .into();
    };
    let Some((name, _, group)) = known_metric(metric) else {
        return format!("{metric} is not a metric the Database Health monitor collects.").into();
    };
    let value = judged.at("/databaseMonitorResponse/metrics");
    if let Some(value) = value.and_then(|metrics| metrics.get(metric)?.as_f64()) {
        let value = style_of(judged.filter).write(value);
        return format!("{name} was {value}.").into();
    }
    // Why it is missing tells what to do: a grant to run, or an engine that has no such counter.
    let mut groups = unavailable_groups(judged);
    let why = groups.find(|known| known.get("group").and_then(Value::as_str) == Some(group));
    let Some(why) = why else {
        return format!("{name} was not collected on this check.").into();
    };
    let text = |field: &str| why.get(field).and_then(Value::as_str).unwrap_or_default();
    let reason = match text("reason") {
        "MissingPermission" => "the monitoring login is missing a grant",
        "NotSupportedByEngine" => "the connected engine does not report it",
        "Timeout" => "its metric group timed out",
        _ => "its metric group could not be collected",
    };
    let remedy = match on_one_line(text("remediation")) {
        remedy if remedy.is_empty() => remedy,
        remedy => format!(" ({remedy})"),
    };
    format!("{name} was not collected on this check: {reason}{remedy}.").into()
}

/// The groups of metrics that the probe could not collect.
fn unavailable_groups(judged: Judged<'_>) -> impl Iterator<Item = &Value> {
    let groups = judged.at("/databaseMonitorResponse/unavailableGroups");
    groups.and_then(Value::as_array).into_iter().flatten()
}

pub(super) fn collection_error(judged: Judged<'_>) -> EvaluationText {
    let text = |group: &Value, field: &str| {
        let text = group.get(field).and_then(Value::as_str);
        why_it_failed(text.unwrap_or_default())
    };
    let issues: Vec<String> = unavailable_groups(judged)
        .map(|group| format!("{}: {}", text(group, "group"), text(group, "message")))
        .collect();
    if issues.is_empty() {
        "All metric groups were collected.".into()
    } else {
        format!("Collection issues: {}.", issues.join("; ")).into()
    }
}
