//! Which Runner a person may bind a Kubernetes cluster to
//! (`KubernetesClusterService.validateAiAccessBindingPairs`). The Dashboard offers none, but the
//! API and Terraform can still send one, and only the Runner that the Kubernetes agent chart
//! installed in the cluster itself reaches it.

use super::settings::{bound_runner, RUNNER_KEYS};
use crate::feed::{find_by_id, text_of};
use crate::runner::{is_kubernetes_agent_runner_of, is_kubernetes_agent_runner_row};
use ou_db_pg::{relation_id, CreateBy, DbError, PgRow, PgService};
use serde_json::Value;

/// The column of the name a cluster's agent and telemetry report.
pub(super) const IDENTIFIER: &str = "clusterIdentifier";

/// Refuses an update that binds one of the clusters in `rows` to a Runner that cannot reach it.
/// The Runner a cluster has already may be sent again.
pub(super) async fn check_update(
    service: &PgService,
    data: &PgRow,
    rows: &[PgRow],
) -> Result<(), DbError> {
    let Some(runner_id) = bound_runner(data) else {
        return Ok(());
    };
    let clusters = rows.iter().filter(|row| {
        let bound = row.get(RUNNER_KEYS[0]).and_then(relation_id::read);
        bound.is_none_or(|bound| !bound.eq_ignore_ascii_case(&runner_id))
    });
    let clusters: Vec<(Option<String>, &str)> = clusters
        .map(|row| {
            let project = row.get("projectId").and_then(relation_id::read);
            (project, text_of(row, IDENTIFIER).unwrap_or_default())
        })
        .collect();
    check(service, &runner_id, &clusters).await
}

/// Refuses to create a cluster that is bound to a Runner that cannot reach it.
pub(super) async fn check_create(service: &PgService, create_by: &CreateBy) -> Result<(), DbError> {
    let CreateBy { data, props, .. } = create_by;
    let Some(runner_id) = bound_runner(data) else {
        return Ok(());
    };
    let project = props
        .normalized_tenant_id()
        .or_else(|| data.get("projectId").and_then(relation_id::read));
    let identifier = text_of(data, IDENTIFIER).unwrap_or_default();
    check(service, &runner_id, &[(project, identifier)]).await
}

/// Refuses to bind `clusters`, each its project and its name, to the Runner `runner_id`. One that
/// is gone binds nothing, and one of another project is refused with the other references.
async fn check(
    service: &PgService,
    runner_id: &str,
    clusters: &[(Option<String>, &str)],
) -> Result<(), DbError> {
    if clusters.is_empty() {
        return Ok(());
    }
    let columns = ["name", "hostInfo", "projectId"];
    let Some(runner) = find_by_id(service, "Runner", runner_id, &columns).await? else {
        return Ok(());
    };
    let project = runner.get("projectId").and_then(relation_id::read);
    let name = text_of(&runner, "name").unwrap_or_default();
    let host_info = runner.get("hostInfo").unwrap_or(&Value::Null);
    let is_reached = clusters
        .iter()
        .filter(|(of, _)| *of == project)
        .all(|(_, identifier)| is_kubernetes_agent_runner_of(name, host_info, identifier));
    if is_reached {
        return Ok(());
    }
    let shown = if name.is_empty() { runner_id } else { name };
    Err(DbError::BadData(
        if is_kubernetes_agent_runner_row(Some(name), Some(host_info)) {
            format!("Runner \"{shown}\" is the in-cluster Runner the Kubernetes agent chart installed on another cluster. Its ServiceAccount reaches only the cluster its pod runs in, so it cannot run kubectl for this cluster. Leave the Runner empty to use this cluster's Kubernetes AI agent.")
        } else {
            format!("Runner \"{shown}\" runs outside this cluster, so it cannot run OneUptime AI's kubectl here: a Runner outside a cluster reached it only with a Kubernetes runbook credential, and runbook credentials were removed. Leave the Runner empty: OneUptime AI reaches the cluster through its Kubernetes AI agent, which the Kubernetes agent chart installs.")
        },
    ))
}
