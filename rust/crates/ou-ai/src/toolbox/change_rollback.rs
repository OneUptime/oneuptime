//! The rollback of a recorded Kubernetes deploy (`roll_back_change`) on
//! [`PgClickHouseToolExecutor`] (`#16084`).

use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::insight_scan::change_rollback::{
    build_kubernetes_rollback_command_plan, find_later_change_of_deployment,
    read_cluster_remediation_status, read_kubernetes_rollback_target,
    KubernetesRollbackCommandPlanResult, KubernetesRollbackResolution, MAX_LATER_CHANGES_READ,
};
use crate::recent_changes::{ChangeFields, RecordedChange};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

pub(super) fn parse_ch_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(naive.and_utc());
        }
    }
    None
}

fn parse_recorded_change(row: &Value) -> Option<RecordedChange> {
    let id = row.get("_id").and_then(Value::as_str)?.trim().to_string();
    let time = row
        .get("time")
        .and_then(Value::as_str)
        .and_then(parse_ch_timestamp)?;
    let event_type = row
        .get("eventType")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let service_id = row
        .get("primaryEntityId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let attrs = row
        .get("attributes")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let fields = ChangeFields::read(&attrs);
    Some(RecordedChange {
        id,
        time,
        event_type,
        title,
        service_id,
        fields,
    })
}

impl PgClickHouseToolExecutor {
    /// Real `roll_back_change` wired to ClickHouse `ChangeEventV1` and
    /// `crate::insight_scan::change_rollback` (`#16084`). Never synthesizes `--change-id=...`.
    pub(super) async fn tool_roll_back_change(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(change_id) = arg_str(args, "changeId") else {
            return Err("changeId is required.".to_string());
        };
        let reason = arg_str(args, "reason");
        let escaped_id = ch_escape(change_id);
        let query = ChSelectQuery::new(
            "_id, time, eventType, title, primaryEntityId, attributes",
            "ChangeEventV1",
            vec![format!("_id = '{escaped_id}'")],
            "LIMIT 1",
        );
        let rows = self.run_ch_select(&query).await?;
        let Some(first_row) = rows.first() else {
            return Err(format!(
                "Nothing was rolled back: change \"{change_id}\" was not found in this project."
            ));
        };
        let Some(change) = parse_recorded_change(first_row) else {
            return Err(format!(
                "Nothing was rolled back: change \"{change_id}\" could not be parsed."
            ));
        };

        let target = match read_kubernetes_rollback_target(&change) {
            KubernetesRollbackResolution::Target(target) => *target,
            KubernetesRollbackResolution::Refusal(refusal) => {
                return Err(format!("Nothing was rolled back: {refusal}"));
            }
        };

        // Refuse if a later non-failed/non-cancelled change touched the same Deployment.
        let since_iso = change.time.to_rfc3339();
        let later_query = ChSelectQuery::new(
            "_id, time, eventType, title, primaryEntityId, attributes",
            "ChangeEventV1",
            vec![
                format!(
                    "time > parseDateTime64BestEffort('{}', 9, 'UTC')",
                    ch_escape(&since_iso)
                ),
                target.changes_of_deployment(),
            ],
            format!("ORDER BY time ASC LIMIT {MAX_LATER_CHANGES_READ}"),
        );
        let later_rows = self.run_ch_select(&later_query).await?;
        let later_changes: Vec<RecordedChange> = later_rows
            .iter()
            .filter_map(parse_recorded_change)
            .collect();
        if let Some(later) = find_later_change_of_deployment(&target, &later_changes) {
            return Err(format!(
                "Nothing was rolled back: Deployment {}/{} had a later change \"{}\" at {}. Rolling back \"{}\" would undo that later change.",
                target.namespace,
                target.deployment_name,
                later.title,
                later.time.to_rfc3339(),
                change_id
            ));
        }

        let cluster_id = Uuid::parse_str(&target.kubernetes_cluster_id).map_err(|_| {
            "Nothing was rolled back: this change does not name a valid cluster ID.".to_string()
        })?;
        let cluster = read_cluster_remediation_status(
            &self.pool,
            None,
            self.caller.project_id,
            cluster_id,
            Utc::now(),
        )
        .await
        .map_err(|e| format!("Could not check cluster remediation readiness: {e}"))?;
        let Some(cluster) = cluster else {
            return Err(format!(
                "Nothing was rolled back: cluster {} is not connected for Kubernetes remediation.",
                target.kubernetes_cluster_id
            ));
        };
        if !cluster.is_remediation_ready {
            return Err(format!(
                "Nothing was rolled back: cluster \"{}\" is not ready for Kubernetes remediation.",
                cluster.cluster_name
            ));
        }

        match build_kubernetes_rollback_command_plan(&target, &cluster, reason, None) {
            KubernetesRollbackCommandPlanResult::Plan {
                plan,
                command,
                rationale,
                expected_effect,
            } => Ok(json_outcome(
                json!({
                    "status": "planned",
                    "changeId": target.change.id,
                    "clusterId": cluster.cluster_id,
                    "clusterName": cluster.cluster_name,
                    "namespace": target.namespace,
                    "deploymentName": target.deployment_name,
                    "command": command,
                    "rationale": rationale,
                    "expectedEffect": expected_effect,
                    "policyVerdict": "RequiresApproval",
                    "commandPlan": plan,
                }),
                1,
            )),
            KubernetesRollbackCommandPlanResult::Refusal(refusal) => {
                Err(format!("Nothing was rolled back: {refusal}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ch_timestamp_and_recorded_change_handle_formats_and_invalid_inputs() {
        assert!(parse_ch_timestamp("").is_none());
        assert!(parse_ch_timestamp("not-a-date").is_none());
        assert!(parse_ch_timestamp("2026-01-15T10:20:30Z").is_some());
        assert!(parse_ch_timestamp("2026-01-15 10:20:30.123").is_some());
        assert!(parse_ch_timestamp("2026-01-15 10:20:30").is_some());
        assert!(parse_ch_timestamp("2026-01-15T10:20:30").is_some());

        let svc_id = Uuid::new_v4();
        let valid = json!({
            "_id": "chg-1",
            "time": "2026-01-15 10:20:30.500",
            "eventType": "deploy",
            "title": "Deploy v2",
            "primaryEntityId": svc_id.to_string(),
            "attributes": { "k8s.deployment.name": "api" }
        });
        let parsed = parse_recorded_change(&valid);
        assert!(parsed.is_some());
        assert!(parse_recorded_change(&json!({ "_id": "chg-2", "time": "bad" })).is_none());
    }
}
