//! Viewer-scoped Kubernetes cluster AI access payload for `POST /api/ai-investigation/incident`
//! and `POST /api/ai-investigation/alert` (Node's `AIInvestigationAPI.ts:getClusterAccessForPanel`
//! and `toPanelClusterAccess`, `A4-T8-10`).

use std::collections::HashSet;

use chrono::{SecondsFormat, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::auto_remediation::suggestion::Subject;
use crate::auto_remediation::target_access::{
    get_cluster_statuses_for_subject, ClusterAiAccessStatus, ClusterExecutorSummary, GapBlocks,
};

/// Stands in for a gap description when the viewer cannot read the Kubernetes cluster
/// (`RESTRICTED_GAP_DESCRIPTION`).
pub(crate) const RESTRICTED_GAP_DESCRIPTION: &str =
    "Someone who can view this Kubernetes cluster can see the details on its AI agent page (AI → Agent).";

/// Stands in for a cluster-level gap next step when the viewer cannot read the cluster
/// (`RESTRICTED_GAP_NEXT_STEP`).
pub(crate) const RESTRICTED_GAP_NEXT_STEP: &str =
    "Ask someone who can edit this Kubernetes cluster's AI access to fix it on the cluster's AI agent page (AI → Agent).";

/// Stands in for a project-level gap next step when the viewer cannot read the cluster
/// (`RESTRICTED_PROJECT_GAP_NEXT_STEP`).
pub(crate) const RESTRICTED_PROJECT_GAP_NEXT_STEP: &str =
    "Ask a Project Owner or Project Admin to change this in Project Settings (AI Features, AI Credits or LLM Providers).";

/// Next step shown for `ai_balance_insufficient` (`AI_BALANCE_INSUFFICIENT_NEXT_STEP`).
pub(crate) const AI_BALANCE_INSUFFICIENT_NEXT_STEP: &str =
    "A Project Owner or someone with Manage Billing can add AI credits in Project Settings → AI → AI Credits.";

const PROJECT_LEVEL_GAP_CODES: &[&str] = &[
    "project_ai_disabled",
    "project_auto_remediation_disabled",
    "project_ai_command_execution_disabled",
    "llm_provider_missing",
    "ai_balance_insufficient",
];

/// Returns the viewer-safe next step for a gap when the viewer cannot read the cluster
/// (`getRestrictedGapNextStep`).
pub(crate) fn restricted_gap_next_step(code: &str) -> &'static str {
    if code == "ai_balance_insufficient" {
        return AI_BALANCE_INSUFFICIENT_NEXT_STEP;
    }
    if PROJECT_LEVEL_GAP_CODES.contains(&code) {
        RESTRICTED_PROJECT_GAP_NEXT_STEP
    } else {
        RESTRICTED_GAP_NEXT_STEP
    }
}

fn gap_blocks_str(blocks: GapBlocks) -> &'static str {
    match blocks {
        GapBlocks::Investigation => "investigation",
        GapBlocks::Remediation => "remediation",
        GapBlocks::Both => "both",
    }
}

fn runner_summary_json(runner: &ClusterExecutorSummary) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_string(), json!(runner.id.to_string()));
    obj.insert("name".to_string(), json!(runner.name));
    obj.insert(
        "kind".to_string(),
        json!(if runner.is_legacy_runner {
            "runner"
        } else {
            "ai_agent"
        }),
    );
    obj.insert("isOnline".to_string(), json!(runner.is_online));
    obj.insert(
        "lastAliveAt".to_string(),
        match runner.last_alive_at {
            Some(at) => json!(at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            None => Value::Null,
        },
    );
    obj.insert(
        "canRunAiCommands".to_string(),
        json!(runner.takes_ai_commands),
    );
    if let Some(posture) = &runner.posture {
        obj.insert(
            "posture".to_string(),
            json!({
                "clusterIdentifier": posture.cluster_identifier,
                "inCluster": posture.in_cluster,
                "allowWrites": posture.allow_writes,
            }),
        );
    }
    Value::Object(obj)
}

/// Formats one cluster's AI access status for the investigation panel (`toPanelClusterAccess`):
/// every reader of the incident/alert receives the readiness summary; only viewers who may also
/// read the `KubernetesCluster` record receive runner, allowlist, and cluster identifier details.
pub(crate) fn to_panel_cluster_access(
    status: &ClusterAiAccessStatus,
    can_read_cluster: bool,
    evaluated_at: &str,
) -> Value {
    let gaps: Vec<Value> = status
        .gaps
        .iter()
        .map(|gap| {
            json!({
                "code": gap.code,
                "title": gap.title,
                "description": if can_read_cluster {
                    gap.description.as_str()
                } else {
                    RESTRICTED_GAP_DESCRIPTION
                },
                "nextStep": if can_read_cluster {
                    gap.next_step.as_str()
                } else {
                    restricted_gap_next_step(gap.code)
                },
                "blocks": gap_blocks_str(gap.blocks),
            })
        })
        .collect();

    let mut row = Map::new();
    row.insert(
        "clusterId".to_string(),
        json!(status.cluster_id.to_string()),
    );
    row.insert("clusterName".to_string(), json!(status.cluster_name));
    row.insert(
        "isInvestigationReady".to_string(),
        json!(status.is_investigation_ready),
    );
    row.insert(
        "remediationMode".to_string(),
        json!(status.remediation_mode.as_str()),
    );
    row.insert(
        "isRemediationReady".to_string(),
        json!(status.is_remediation_ready),
    );
    row.insert("gaps".to_string(), Value::Array(gaps));
    row.insert("evaluatedAt".to_string(), json!(evaluated_at));

    if !can_read_cluster {
        return Value::Object(row);
    }

    row.insert(
        "clusterIdentifier".to_string(),
        json!(status.cluster_identifier),
    );
    row.insert(
        "runner".to_string(),
        status
            .runner
            .as_ref()
            .map(runner_summary_json)
            .unwrap_or(Value::Null),
    );
    row.insert(
        "accessMethod".to_string(),
        if status.runner.is_some() {
            json!("in_cluster")
        } else {
            Value::Null
        },
    );
    row.insert(
        "kubectlAllowlist".to_string(),
        json!(status.kubectl_allowlist),
    );
    row.insert(
        "isInvestigationEnabled".to_string(),
        json!(status.is_investigation_enabled),
    );
    row.insert("lastVerifiedAt".to_string(), Value::Null);
    row.insert("lastError".to_string(), Value::Null);
    Value::Object(row)
}

/// Checks which of `cluster_ids` the viewer may read via `PgService` under `viewer_props`
/// (`getClusterIdsReadableByViewer`). Fails closed to an empty set on authorization or DB errors.
async fn cluster_ids_readable_by_viewer(
    service: &PgService,
    project_id: Uuid,
    cluster_ids: &[Uuid],
    viewer_props: &InteractionProps,
) -> HashSet<Uuid> {
    let Some(table) = find_table("KubernetesCluster") else {
        return HashSet::new();
    };
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));

    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({
            "_type": "Includes",
            "value": cluster_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        }),
    );
    query.insert("projectId".to_string(), json!(project_id.to_string()));

    match service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            u32::try_from(cluster_ids.len()).unwrap_or(100),
            viewer_props,
            false,
        )
        .await
    {
        Ok(found) => found
            .rows
            .into_iter()
            .filter_map(|row| {
                row.get("_id")
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::parse_str(id).ok())
            })
            .collect(),
        Err(DbError::NotAuthorized(_) | DbError::Forbidden(_)) => HashSet::new(),
        Err(error) => {
            tracing::error!(
                %project_id,
                "AI: could not check which clusters the viewer can read; showing cluster access summary only: {error}"
            );
            HashSet::new()
        }
    }
}

/// Resolves affected clusters' live AI access status for the investigation panel, filtered by
/// viewer cluster read permissions (`getClusterAccessForPanel`). Enrichment: lookup failures
/// return an empty list rather than failing the card.
pub(crate) async fn cluster_access_for_panel(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    subject: Subject,
    viewer_props: &InteractionProps,
) -> Vec<Value> {
    let statuses = match get_cluster_statuses_for_subject(pool, project_id, subject, None).await {
        Ok(statuses) => statuses,
        Err(error) => {
            tracing::error!(
                %project_id,
                "AI: could not resolve cluster access for the investigation panel: {error}"
            );
            return Vec::new();
        }
    };
    if statuses.is_empty() {
        return Vec::new();
    }

    let cluster_ids: Vec<Uuid> = statuses.iter().map(|s| s.cluster_id).collect();
    let readable =
        cluster_ids_readable_by_viewer(service, project_id, &cluster_ids, viewer_props).await;
    let evaluated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

    statuses
        .iter()
        .map(|status| {
            to_panel_cluster_access(status, readable.contains(&status.cluster_id), &evaluated_at)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_remediation::target_access::{
        AiAccessGap, KubernetesAgentPosture, TargetRemediationMode,
    };

    fn sample_status(legacy_runner: bool, with_runner: bool) -> ClusterAiAccessStatus {
        ClusterAiAccessStatus {
            cluster_id: Uuid::from_u128(42),
            cluster_name: "prod-eks".to_string(),
            cluster_identifier: "arn:aws:eks:us-east-1:123:cluster/prod".to_string(),
            runner: with_runner.then(|| ClusterExecutorSummary {
                id: Uuid::from_u128(99),
                name: if legacy_runner {
                    "Legacy Runner".to_string()
                } else {
                    "Kubernetes AI agent".to_string()
                },
                is_online: true,
                is_legacy_runner: legacy_runner,
                takes_ai_commands: true,
                is_in_its_cluster: true,
                posture: Some(KubernetesAgentPosture {
                    in_cluster: true,
                    allow_writes: false,
                    write_namespaces: Vec::new(),
                    pod_namespace: Some("oneuptime".to_string()),
                    allow_node_operations: false,
                    cluster_identifier: Some("prod-eks".to_string()),
                }),
                last_alive_at: Some(Utc::now()),
            }),
            kubectl_allowlist: vec!["kubectl rollout restart *".to_string()],
            is_investigation_enabled: true,
            remediation_mode: TargetRemediationMode::RequireApproval,
            gaps: vec![
                AiAccessGap {
                    code: "remediation_write_access_missing",
                    title: "Kubernetes AI agent is read-only".to_string(),
                    description: "Detailed cluster description with runner name".to_string(),
                    next_step: "Detailed cluster next step".to_string(),
                    blocks: GapBlocks::Remediation,
                },
                AiAccessGap {
                    code: "project_ai_disabled",
                    title: "AI is disabled".to_string(),
                    description: "Project AI off".to_string(),
                    next_step: "Turn on AI".to_string(),
                    blocks: GapBlocks::Both,
                },
                AiAccessGap {
                    code: "ai_balance_insufficient",
                    title: "Out of credits".to_string(),
                    description: "Credits empty".to_string(),
                    next_step: AI_BALANCE_INSUFFICIENT_NEXT_STEP.to_string(),
                    blocks: GapBlocks::Investigation,
                },
            ],
            is_investigation_ready: true,
            is_remediation_ready: false,
        }
    }

    #[test]
    fn to_panel_cluster_access_exposes_full_details_when_readable_and_redacts_when_not() {
        let full = to_panel_cluster_access(
            &sample_status(false, true),
            true,
            "2026-01-01T00:00:00.000Z",
        );
        assert_eq!(full["clusterName"], json!("prod-eks"));
        assert_eq!(
            full["clusterIdentifier"],
            json!("arn:aws:eks:us-east-1:123:cluster/prod")
        );
        assert_eq!(full["runner"]["kind"], json!("ai_agent"));
        assert_eq!(full["accessMethod"], json!("in_cluster"));
        assert_eq!(
            full["gaps"][0]["description"],
            json!("Detailed cluster description with runner name")
        );
        assert_eq!(full["gaps"][0]["blocks"], json!("remediation"));
        assert_eq!(full["gaps"][1]["blocks"], json!("both"));
        assert_eq!(full["gaps"][2]["blocks"], json!("investigation"));

        let legacy =
            to_panel_cluster_access(&sample_status(true, true), true, "2026-01-01T00:00:00.000Z");
        assert_eq!(legacy["runner"]["kind"], json!("runner"));

        let no_runner = to_panel_cluster_access(
            &sample_status(false, false),
            true,
            "2026-01-01T00:00:00.000Z",
        );
        assert_eq!(no_runner["runner"], Value::Null);
        assert_eq!(no_runner["accessMethod"], Value::Null);

        let restricted = to_panel_cluster_access(
            &sample_status(false, true),
            false,
            "2026-01-01T00:00:00.000Z",
        );
        assert_eq!(restricted["clusterName"], json!("prod-eks"));
        assert!(restricted.get("runner").is_none());
        assert!(restricted.get("clusterIdentifier").is_none());
        assert!(restricted.get("kubectlAllowlist").is_none());
        assert_eq!(
            restricted["gaps"][0]["description"],
            json!(RESTRICTED_GAP_DESCRIPTION)
        );
        assert_eq!(
            restricted["gaps"][0]["nextStep"],
            json!(RESTRICTED_GAP_NEXT_STEP)
        );
        assert_eq!(
            restricted["gaps"][1]["nextStep"],
            json!(RESTRICTED_PROJECT_GAP_NEXT_STEP)
        );
        assert_eq!(
            restricted["gaps"][2]["nextStep"],
            json!(AI_BALANCE_INSUFFICIENT_NEXT_STEP)
        );
    }
}
