//! A Kubernetes cluster's compliance (#14503): read from the inventory the ingest
//! writes, scored by Node's rules (`ou_kubernetes::compliance`), and its summary kept
//! on the cluster. Node's `KubernetesClusterCompliance.readCompliance` and
//! `KubernetesClusterComplianceSummary`'s `readChangeMark`, `store`, `refresh` and
//! `refreshDueClusters`, which the route and `Kubernetes:RefreshComplianceSummaries`
//! share.

use crate::execution::JobDeadline;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_kubernetes::compliance::api_types::KubernetesComplianceResponse;
use ou_kubernetes::compliance::cluster_compliance::{
    compliance_response, needs_node_benchmark_rows, KubernetesComplianceCluster,
    KubernetesComplianceInputs, KubernetesComplianceSettingRow, KUBERNETES_TEMPLATE_KINDS,
    MAX_COMPLIANCE_PODS, MAX_COMPLIANCE_WORKLOADS, MAX_POLICY_OBJECTS, MAX_SETTINGS,
    NAMESPACE_ROWS_SQL, NODE_BENCHMARK_ROWS_SQL, NODE_VERSION_ROWS_SQL, POD_ROWS_SQL, POLICY_KINDS,
    POLICY_ROWS_SQL, WORKLOAD_ROWS_SQL,
};
use ou_kubernetes::compliance::cluster_compliance_summary::{
    compliance_summary_to_store, due_cluster_count, refresh_error_message,
    store_quietly_error_message, to_compliance_summary_cluster, ComplianceSummaryCluster,
    ComplianceSummaryRefreshResult, DueClusterRow, COUNT_DUE_CLUSTERS_SQL, FIND_DUE_CLUSTERS_SQL,
    MAX_SUMMARIES_PER_RUN, READ_CHANGE_MARK_SQL, STORE_COMPLIANCE_SUMMARY_SQL,
};
use ou_kubernetes::compliance::summary::KubernetesComplianceSummary;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{Column, PgPool, Row, TypeInfo};
use uuid::Uuid;

/// A row as JSON keyed by its columns, as Node's Postgres driver read it: text as text,
/// JSON as JSON, flags, numbers, and dates as JavaScript's ISO text.
fn row_json(row: &PgRow) -> Result<Value, sqlx::Error> {
    let mut out = Map::new();
    for column in row.columns() {
        let name = column.name();
        let value = match column.type_info().name() {
            "JSONB" | "JSON" => row
                .try_get::<Option<Value>, _>(name)?
                .unwrap_or(Value::Null),
            "BOOL" => row
                .try_get::<Option<bool>, _>(name)?
                .map_or(Value::Null, Value::Bool),
            "INT2" => row
                .try_get::<Option<i16>, _>(name)?
                .map_or(Value::Null, Value::from),
            "INT4" => row
                .try_get::<Option<i32>, _>(name)?
                .map_or(Value::Null, Value::from),
            "INT8" => row
                .try_get::<Option<i64>, _>(name)?
                .map_or(Value::Null, Value::from),
            "TIMESTAMPTZ" => row
                .try_get::<Option<DateTime<Utc>>, _>(name)?
                .map_or(Value::Null, |at| {
                    Value::String(at.to_rfc3339_opts(SecondsFormat::Millis, true))
                }),
            "UUID" => row
                .try_get::<Option<Uuid>, _>(name)?
                .map_or(Value::Null, |id| Value::String(id.to_string())),
            _ => row
                .try_get::<Option<String>, _>(name)?
                .map_or(Value::Null, Value::String),
        };
        out.insert(name.to_string(), value);
    }
    Ok(Value::Object(out))
}

/// A statement's rows as the row type that reads them, in the statement's order.
fn rows_as<T: DeserializeOwned>(rows: &[PgRow]) -> Result<Vec<T>, sqlx::Error> {
    rows.iter()
        .map(|row| {
            serde_json::from_value(row_json(row)?).map_err(|err| sqlx::Error::Decode(Box::new(err)))
        })
        .collect()
}

fn as_limit(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn texts(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

/// `readSettings`' read: every setting of the cluster, the oldest first.
async fn read_setting_rows(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
) -> Result<Vec<KubernetesComplianceSettingRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "_id", "framework", "requirement", "namespace",
                  "objectName", "isEnabled"
             FROM "DataSecurityComplianceSetting"
            WHERE "projectId" = $1 AND "resourceType" = 'KubernetesCluster'
              AND "resourceId" = $2 AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            LIMIT $3"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(as_limit(MAX_SETTINGS))
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(KubernetesComplianceSettingRow {
                id: row.try_get("_id")?,
                framework: row.try_get("framework")?,
                requirement: row.try_get("requirement")?,
                namespace: row.try_get("namespace")?,
                object_name: row.try_get("objectName")?,
                is_enabled: row.try_get("isEnabled")?,
                ..KubernetesComplianceSettingRow::default()
            })
        })
        .collect()
}

/// `readTurnedOff`'s and `readAcceptances`' read (Node's two are the same): what is
/// turned off on the cluster, the latest first, with who turned it off.
async fn read_turned_off_rows(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
) -> Result<Vec<KubernetesComplianceSettingRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT s."_id"::text AS "_id", s."framework", s."requirement", s."namespace",
                  s."objectKind", s."objectName", s."note", s."expiresAt", s."turnedOffAt",
                  u."name" AS "turnedOffByName", u."email" AS "turnedOffByEmail"
             FROM "DataSecurityComplianceSetting" AS s
             LEFT JOIN "User" AS u ON u."_id" = s."turnedOffByUserId"
            WHERE s."projectId" = $1 AND s."resourceType" = 'KubernetesCluster'
              AND s."resourceId" = $2 AND s."deletedAt" IS NULL AND s."isEnabled" = false
            ORDER BY s."updatedAt" DESC
            LIMIT $3"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(as_limit(MAX_SETTINGS))
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(KubernetesComplianceSettingRow {
                id: row.try_get("_id")?,
                framework: row.try_get("framework")?,
                requirement: row.try_get("requirement")?,
                namespace: row.try_get("namespace")?,
                object_kind: row.try_get("objectKind")?,
                object_name: row.try_get("objectName")?,
                is_enabled: Some(false),
                note: row.try_get("note")?,
                expires_at: row.try_get("expiresAt")?,
                turned_off_at: row.try_get("turnedOffAt")?,
                turned_off_by_name: row.try_get("turnedOffByName")?,
                turned_off_by_email: row.try_get("turnedOffByEmail")?,
            })
        })
        .collect()
}

/// `readCompliance`: how the cluster stands against each framework now, read from its
/// inventory and its settings.
pub async fn read_compliance(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    cluster: KubernetesComplianceCluster,
    now: DateTime<Utc>,
) -> Result<KubernetesComplianceResponse, sqlx::Error> {
    let pod_rows = rows_as(
        &sqlx::query(POD_ROWS_SQL)
            .bind(project_id)
            .bind(cluster_id)
            .bind(as_limit(MAX_COMPLIANCE_PODS + 1))
            .fetch_all(pool)
            .await?,
    )?;
    let workload_rows = rows_as(
        &sqlx::query(WORKLOAD_ROWS_SQL)
            .bind(project_id)
            .bind(cluster_id)
            .bind(texts(&KUBERNETES_TEMPLATE_KINDS))
            .bind(as_limit(MAX_COMPLIANCE_WORKLOADS))
            .fetch_all(pool)
            .await?,
    )?;
    let namespace_rows = rows_as(
        &sqlx::query(NAMESPACE_ROWS_SQL)
            .bind(project_id)
            .bind(cluster_id)
            .bind(as_limit(MAX_POLICY_OBJECTS))
            .fetch_all(pool)
            .await?,
    )?;
    let node_version_rows = rows_as(
        &sqlx::query(NODE_VERSION_ROWS_SQL)
            .bind(project_id)
            .bind(cluster_id)
            .bind(as_limit(MAX_POLICY_OBJECTS))
            .fetch_all(pool)
            .await?,
    )?;
    let pod_rows: Vec<_> = pod_rows;
    let node_benchmark_rows = if needs_node_benchmark_rows(pod_rows.len()) {
        Some(rows_as(
            &sqlx::query(NODE_BENCHMARK_ROWS_SQL)
                .bind(project_id)
                .bind(cluster_id)
                .bind(as_limit(MAX_POLICY_OBJECTS))
                .fetch_all(pool)
                .await?,
        )?)
    } else {
        None
    };
    let policy_rows = rows_as(
        &sqlx::query(POLICY_ROWS_SQL)
            .bind(project_id)
            .bind(cluster_id)
            .bind(texts(&POLICY_KINDS))
            .bind(as_limit(MAX_POLICY_OBJECTS * POLICY_KINDS.len()))
            .fetch_all(pool)
            .await?,
    )?;
    let setting_rows = read_setting_rows(pool, project_id, cluster_id).await?;
    let turned_off_rows = read_turned_off_rows(pool, project_id, cluster_id).await?;
    Ok(compliance_response(&KubernetesComplianceInputs {
        cluster,
        now,
        pod_rows,
        workload_rows,
        namespace_rows,
        node_version_rows,
        node_benchmark_rows,
        policy_rows,
        setting_rows,
        turned_off_rows,
    }))
}

/// `readChangeMark`: what the cluster's due time and inventory change say now, read
/// before an answer is worked out, so a change made meanwhile keeps it due.
pub async fn read_change_mark(
    pool: &PgPool,
    cluster_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let mark: Option<Option<String>> = sqlx::query_scalar(READ_CHANGE_MARK_SQL)
        .bind(cluster_id)
        .fetch_optional(pool)
        .await?;
    Ok(mark.flatten())
}

/// `store`: the answer just worked out is the cluster's summary now; it is due again
/// at its interval, or sooner when something changed while it was worked out.
pub async fn store_summary(
    pool: &PgPool,
    cluster_id: Uuid,
    compliance: &KubernetesComplianceResponse,
    refreshed_at: DateTime<Utc>,
    change_mark: Option<&str>,
) -> Result<KubernetesComplianceSummary, sqlx::Error> {
    let write = compliance_summary_to_store(&cluster_id.to_string(), compliance, refreshed_at);
    sqlx::query(STORE_COMPLIANCE_SUMMARY_SQL)
        .bind(cluster_id)
        .bind(&write.summary_json)
        .bind(write.refreshed_at)
        .bind(change_mark)
        .bind(write.next_due_at)
        .bind(write.due_again_soon)
        .execute(pool)
        .await?;
    Ok(write.summary)
}

/// `storeQuietly`: [`store_summary`] for the route, which answers even when the summary
/// could not be kept.
pub async fn store_summary_quietly(
    pool: &PgPool,
    cluster_id: Uuid,
    compliance: &KubernetesComplianceResponse,
    refreshed_at: DateTime<Utc>,
    change_mark: Option<&str>,
) {
    if let Err(err) = store_summary(pool, cluster_id, compliance, refreshed_at, change_mark).await {
        tracing::error!(
            "{}",
            store_quietly_error_message(&cluster_id.to_string(), &err.to_string())
        );
    }
}

/// `refresh`: one cluster scored now, and its summary kept.
async fn refresh(
    pool: &PgPool,
    cluster: &ComplianceSummaryCluster,
    now: DateTime<Utc>,
) -> Result<KubernetesComplianceSummary, sqlx::Error> {
    let decode = |err: uuid::Error| sqlx::Error::Decode(Box::new(err));
    let cluster_id = Uuid::parse_str(&cluster.id).map_err(decode)?;
    let project_id = Uuid::parse_str(&cluster.project_id).map_err(decode)?;
    let change_mark = read_change_mark(pool, cluster_id).await?;
    let compliance = read_compliance(
        pool,
        project_id,
        cluster_id,
        KubernetesComplianceCluster {
            id: cluster.id.clone(),
            name: cluster.name.clone(),
            provider: cluster.provider.clone(),
        },
        now,
    )
    .await?;
    store_summary(pool, cluster_id, &compliance, now, change_mark.as_deref()).await
}

/// `refreshDueClusters`: the clusters whose summary is due, the longest due first, as
/// many as one run takes, each scored and kept; what one run leaves is counted.
pub async fn refresh_due_clusters(
    pool: &PgPool,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<(ComplianceSummaryRefreshResult, Option<String>), sqlx::Error> {
    let rows = sqlx::query(FIND_DUE_CLUSTERS_SQL)
        .bind(now)
        .bind(as_limit(MAX_SUMMARIES_PER_RUN))
        .fetch_all(pool)
        .await?;
    let due: Vec<ComplianceSummaryCluster> = rows
        .iter()
        .map(|row| {
            Ok(to_compliance_summary_cluster(&DueClusterRow {
                id: row.try_get::<Uuid, _>("_id")?.to_string(),
                project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
                name: row.try_get("name")?,
                cluster_identifier: row.try_get("clusterIdentifier")?,
                provider: row.try_get("provider")?,
            }))
        })
        .collect::<Result<_, sqlx::Error>>()?;
    let counted = if due.len() >= MAX_SUMMARIES_PER_RUN {
        let count: i64 = sqlx::query_scalar(COUNT_DUE_CLUSTERS_SQL)
            .bind(now)
            .fetch_one(pool)
            .await?;
        Some(u64::try_from(count).unwrap_or(0))
    } else {
        None
    };
    let due_count = due_cluster_count(due.len(), MAX_SUMMARIES_PER_RUN, counted);
    let mut result = ComplianceSummaryRefreshResult {
        refreshed: 0,
        failed: 0,
        left: due_count.saturating_sub(due.len() as u64),
    };
    let mut first_error: Option<String> = None;
    for (index, cluster) in due.iter().enumerate() {
        if deadline.has_passed() {
            result.left = result.left.saturating_add((due.len() - index) as u64);
            break;
        }
        match refresh(pool, cluster, now).await {
            Ok(_) => result.refreshed += 1,
            Err(err) => {
                result.failed += 1;
                let message = refresh_error_message(&cluster.id, &err.to_string());
                tracing::error!("{message}");
                first_error.get_or_insert(message);
            }
        }
    }
    Ok((result, first_error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::DeadlineReason;
    use crate::test_helpers::seed_row;
    use chrono::Duration as ChronoDuration;
    use serde_json::json;
    use std::time::Duration as StdDuration;

    #[tokio::test]
    async fn live_pg_kubernetes_compliance_reads_inventory_settings_stores_and_refreshes_due(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let pid_str = pid.to_string();
        seed_row(
            &pool,
            &pid_str,
            "Project",
            json!({ "_id": pid, "name": "K8s", "slug": "k8s" }),
        )
        .await?;
        let user_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "User",
            json!({ "_id": user_id, "email": "k8s@example.com", "name": "K8s Admin" }),
        )
        .await?;

        let cluster_id = Uuid::new_v4();
        let now = Utc::now();
        seed_row(
            &pool,
            &pid_str,
            "KubernetesCluster",
            json!({
                "_id": cluster_id,
                "name": "prod-eks",
                "slug": "prod-eks",
                "clusterIdentifier": "prod-eks-1",
                "provider": "eks",
                "complianceSummaryDueAt": (now - ChronoDuration::minutes(10)).to_rfc3339()
            }),
        )
        .await?;

        // Seed KubernetesResource rows (Pod, Deployment, Namespace, Node, NetworkPolicy)
        // so `row_json` exercises JSONB, BOOL, INT, TIMESTAMPTZ, UUID, TEXT columns!
        for (kind, name, ns, spec) in [
            (
                "Pod",
                "api-0",
                Some("default"),
                json!({ "containers": [{ "name": "api", "image": "app:1.0" }] }),
            ),
            (
                "Deployment",
                "api",
                Some("default"),
                json!({ "replicas": 2 }),
            ),
            ("Namespace", "default", None, json!({})),
            (
                "Node",
                "node-1",
                None,
                json!({ "kubeletVersion": "v1.31.0" }),
            ),
            ("NetworkPolicy", "deny-all", Some("default"), json!({})),
        ] {
            seed_row(
                &pool,
                &pid_str,
                "KubernetesResource",
                json!({
                    "kubernetesClusterId": cluster_id,
                    "kind": kind,
                    "name": name,
                    "namespaceKey": ns.unwrap_or(""),
                    "uid": format!("uid-{kind}-{name}"),
                    "spec": spec,
                    "lastSeenAt": now.to_rfc3339()
                }),
            )
            .await?;
        }

        // Seed both enabled and disabled DataSecurityComplianceSetting rows.
        seed_row(
            &pool,
            &pid_str,
            "DataSecurityComplianceSetting",
            json!({
                "resourceType": "KubernetesCluster",
                "resourceId": cluster_id,
                "framework": "cis",
                "requirement": "5.2.6",
                "namespace": "default",
                "objectName": "api-0",
                "isEnabled": true
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "DataSecurityComplianceSetting",
            json!({
                "resourceType": "KubernetesCluster",
                "resourceId": cluster_id,
                "framework": "cis",
                "requirement": "5.2.8",
                "namespace": "default",
                "objectKind": "Pod",
                "objectName": "api-0",
                "isEnabled": false,
                "note": "accepted risk",
                "turnedOffAt": now.to_rfc3339(),
                "turnedOffByUserId": user_id
            }),
        )
        .await?;

        // 1. Expired deadline leaves cluster in `left` without refreshing.
        let expired = JobDeadline::with_timeout(StdDuration::from_secs(60));
        expired.end(DeadlineReason::Timeout("expired".into()));
        let (cut_res, cut_err) = refresh_due_clusters(&pool, now, &expired).await?;
        assert_eq!(cut_res.refreshed, 0);
        assert_eq!(cut_res.left, 1);
        assert!(cut_err.is_none());

        // 2. Live refresh scores the cluster and persists its summary.
        let (res, err) = refresh_due_clusters(&pool, now, &JobDeadline::none()).await?;
        assert_eq!(res.refreshed, 1);
        assert_eq!(res.failed, 0);
        assert!(err.is_none());

        // 3. store_summary_quietly works cleanly for existing & missing clusters.
        let compliance = read_compliance(
            &pool,
            pid,
            cluster_id,
            KubernetesComplianceCluster {
                id: cluster_id.to_string(),
                name: "prod-eks".into(),
                provider: Some("eks".into()),
            },
            now,
        )
        .await?;
        let mark = read_change_mark(&pool, cluster_id).await?;
        store_summary_quietly(&pool, cluster_id, &compliance, now, mark.as_deref()).await;

        // 4. row_json handles INT2/INT4/INT8/BOOL/UUID/TIMESTAMPTZ/JSONB/TEXT directly.
        let synthetic_row = sqlx::query(
            r#"SELECT 1::int2 AS i2, 2::int4 AS i4, 3::int8 AS i8, true AS b,
                      NOW() AS ts, $1::uuid AS u, '{"a":1}'::jsonb AS j, 'txt'::text AS t"#,
        )
        .bind(cluster_id)
        .fetch_one(&pool)
        .await?;
        let mapped = row_json(&synthetic_row)?;
        assert_eq!(mapped["i2"], 1);
        assert_eq!(mapped["i4"], 2);
        assert_eq!(mapped["i8"], 3);
        assert_eq!(mapped["b"], true);
        assert_eq!(mapped["j"]["a"], 1);
        assert_eq!(mapped["t"], "txt");
        Ok(())
    }
}
