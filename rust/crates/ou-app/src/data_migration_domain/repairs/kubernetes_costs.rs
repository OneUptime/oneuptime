//! What Kubernetes clusters cost, which an earlier build stored again each time it was sent.

use super::{change_rows, clickhouse_of};
use ou_db_ch::statement::quote_clickhouse_in_list;
use ou_telemetry::correlation::{entity_key, EntityType};
use ou_workers::ExecutorDeps;
use serde::Deserialize;
use std::collections::BTreeMap;

/// The costs an earlier build stored: the key it gave their cluster, which nothing else has.
const COSTS_UNDER_A_KEY_OF_THEIR_OWN: &str = "startsWith(k8sClusterEntityKey, 'k8s-cluster:')";
/// What an amount in the table of costs is of.
const COST_OF: &str = "projectId, kubernetesClusterId, windowStart, namespace, controllerKind, controllerName, podName, containerName";
/// The request it came with: that build gave all rows of one the same time.
const COST_SENT_WITH: &str = "createdAt, shipmentId, shipmentChunk";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClusterOfCosts {
    project_id: String,
    cluster_name: String,
    k8s_cluster_entity_key: String,
}

/// An earlier build stored an hour of a Kubernetes cluster's costs each time its agent sent it,
/// and each later reading of it as an hour more. Of those rows the ones of the latest request
/// stay, under the key the cluster's other telemetry is found by, and none where the Node
/// release has stored the hour.
pub(super) async fn count_once(deps: &ExecutorDeps) -> Result<(), String> {
    let clickhouse = clickhouse_of(deps)?.reading_from_primary();
    let table = format!("{}.KubernetesCostAllocationV1", clickhouse.database());
    let clusters: Vec<ClusterOfCosts> = clickhouse
        .query_json_rows(&format!(
            "SELECT DISTINCT projectId, clusterName, k8sClusterEntityKey FROM {table} WHERE {COSTS_UNDER_A_KEY_OF_THEIR_OWN}"
        ))
        .await
        .map_err(|error| error.to_string())?;
    if clusters.is_empty() {
        return Ok(());
    }
    let sent_again = format!(
        "DELETE WHERE {COSTS_UNDER_A_KEY_OF_THEIR_OWN} AND ({COST_OF}, {COST_SENT_WITH}) NOT IN (
             SELECT {COST_OF}, (argMax(({COST_SENT_WITH}), (NOT {COSTS_UNDER_A_KEY_OF_THEIR_OWN}, {COST_SENT_WITH})) AS latest).1, latest.2, latest.3
             FROM {table} GROUP BY {COST_OF})"
    );
    change_rows(deps, "KubernetesCostAllocationV1", &sent_again).await?;
    let (former, keys): (Vec<String>, Vec<String>) = clusters
        .into_iter()
        .map(|cluster| {
            let name = BTreeMap::from([("k8s.cluster.name".to_string(), cluster.cluster_name)]);
            let key = entity_key(&cluster.project_id, EntityType::KubernetesCluster, &name);
            (cluster.k8s_cluster_entity_key, key)
        })
        .unzip();
    let keyed_as_all = format!(
        "UPDATE k8sClusterEntityKey = transform(k8sClusterEntityKey, [{}], [{}], k8sClusterEntityKey) WHERE {COSTS_UNDER_A_KEY_OF_THEIR_OWN}",
        quote_clickhouse_in_list(&former),
        quote_clickhouse_in_list(&keys)
    );
    change_rows(deps, "KubernetesCostAllocationV1", &keyed_as_all).await?;
    tracing::info!(
        clusters = former.len(),
        "Costs of Kubernetes clusters that were stored more than once are counted once."
    );
    Ok(())
}
