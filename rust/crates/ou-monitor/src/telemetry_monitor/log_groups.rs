//! The groups of a log monitor with "Group By": how many logs each of them has, and, for a monitor
//! that names the log that resolves a group, which of them have recovered.

use super::groups::{left_out, of_all, GroupedMonitor, MAX_GROUPS};
use super::{json_u64, TelemetryMonitorEvaluator};
use crate::evaluator::EvaluationError;
use crate::grouping::compute_series_fingerprint;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

/// What a log monitor with "Group By" asks.
pub(super) struct GroupedLogs<'a> {
    pub(super) of: GroupedMonitor<'a>,
    /// Which logs of the window are counted.
    pub(super) counted: String,
    /// Which logs of the window say that their group has recovered. `None` for a monitor whose
    /// groups have when they log nothing that is counted.
    pub(super) resolving: Option<String>,
    /// The end of the window.
    pub(super) at: DateTime<Utc>,
}

impl GroupedLogs<'_> {
    /// The statement that counts the logs of each group, the busiest first. `first` is what its
    /// order begins with.
    fn statement(&self, first: &str) -> String {
        let (columns, aliases) = (self.of.columns(), self.of.aliases());
        let counted = &self.counted;
        let Some(resolving) = &self.resolving else {
            return format!(
                "SELECT count() AS groupCount, sum(count()) OVER () AS totalCount, \
                 count() OVER () AS totalGroupCount, {columns} \
                 FROM LogItemV3 WHERE {counted} GROUP BY {aliases} \
                 ORDER BY {first}groupCount DESC, {aliases} LIMIT {MAX_GROUPS}"
            );
        };
        // Those that have recovered close what is open for them, and open nothing: they do not
        // take the place of one that fails.
        format!(
            "SELECT countIf(__isProblem = 1) AS groupCount, \
             if(maxIf(time, __isProblem = 0) > maxIf(time, __isProblem = 1), 1, 0) AS isResolved, \
             sum(groupCount) OVER (PARTITION BY isResolved) AS totalCount, \
             count() OVER (PARTITION BY isResolved) AS totalGroupCount, {aliases} \
             FROM (SELECT time, 1 AS __isProblem, {columns} FROM LogItemV3 WHERE {counted} \
             UNION ALL \
             SELECT time, 0 AS __isProblem, {columns} FROM LogItemV3 WHERE {resolving}) \
             GROUP BY {aliases} \
             ORDER BY isResolved ASC, {first}groupCount DESC, {aliases} \
             LIMIT {MAX_GROUPS} BY isResolved"
        )
    }
}

fn is_resolved(row: &Value) -> bool {
    json_u64(row.get("isResolved")) == Some(1)
}

impl TelemetryMonitorEvaluator {
    /// Counts the logs of each group of a log monitor.
    pub(super) async fn count_log_groups(
        &self,
        asked: &GroupedLogs<'_>,
    ) -> Result<Value, EvaluationError> {
        let statement = |first: &str| asked.statement(first);
        let found = self.read_groups(&asked.of, statement).await?;
        let (mut groups, mut resolved) = (Vec::new(), Vec::new());
        for row in &found.rows {
            let labels = asked.of.labels(&asked.of.values_of(row));
            let fingerprint = compute_series_fingerprint(&labels);
            if is_resolved(row) {
                resolved.push(json!({ "fingerprint": fingerprint, "labels": labels }));
                continue;
            }
            let count = json_u64(row.get("groupCount")).unwrap_or(0);
            groups.push(json!({
                "fingerprint": fingerprint,
                "labels": labels,
                "count": count,
                "logCount": count,
            }));
        }
        // The logs of all groups that have not recovered, also of those that are not listed.
        let any = found.rows.iter().find(|row| !is_resolved(row));
        let left_out = left_out(of_all(any, "totalGroupCount"), &groups, found.not_named);
        let mut check = Map::from_iter([
            ("logCount".to_string(), json!(of_all(any, "totalCount"))),
            ("groupBreakdown".to_string(), Value::Array(groups)),
            ("evaluatedAt".to_string(), json!(asked.at.to_rfc3339())),
        ]);
        if asked.resolving.is_some() {
            check.insert("resolvedGroups".to_string(), Value::Array(resolved));
            check.insert("hasResolvedByAttributes".to_string(), json!(true));
        }
        left_out.write_in(&mut check);
        Ok(Value::Object(check))
    }
}
