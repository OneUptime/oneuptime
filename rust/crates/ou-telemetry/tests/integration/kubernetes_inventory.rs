//! Live PostgreSQL tests of the Kubernetes inventory written from telemetry (#14502):
//! the k8sobjects receiver's records, sent through the OTLP logs ingest, write
//! `KubernetesResource` and `KubernetesContainer` rows (an object only seen again is
//! touched, a changed one rewritten, a deleted one removed), and the kubelet's metrics,
//! sent through the OTLP metrics ingest, write each row's latest readings.

use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::WalConfig;
use ou_telemetry::auth::{
    AuthorizedIngest, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::inventory::kubernetes::store::{full_snapshot_due_after, inventory_key};
use ou_telemetry::otlp_codec::{
    AnyValue, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord, OtlpLogsRequest, OtlpMetric,
    OtlpMetricData, OtlpMetricsRequest, OtlpResource, ResourceLogs, ResourceMetrics, ScopeLogs,
    ScopeMetrics,
};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tempfile::tempdir;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CLUSTER: &str = "inventory-test-cluster";

fn kv(key: &str, value: AnyValue) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value,
    }
}

fn text(value: &str) -> AnyValue {
    AnyValue::String(value.to_string())
}

/// A JSON object as the k8sobjects receiver sends it: a kvlist body.
fn any(value: &Value) -> AnyValue {
    match value {
        Value::Null => AnyValue::Empty,
        Value::Bool(flag) => AnyValue::Bool(*flag),
        Value::Number(number) => number.as_i64().map_or_else(
            || AnyValue::Double(number.as_f64().unwrap_or(0.0)),
            AnyValue::Int,
        ),
        Value::String(value) => AnyValue::String(value.clone()),
        Value::Array(items) => AnyValue::Array(items.iter().map(any).collect()),
        Value::Object(map) => {
            AnyValue::KvList(map.iter().map(|(key, value)| kv(key, any(value))).collect())
        }
    }
}

fn test_auth(project_id: &str) -> AuthorizedIngest {
    AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            ingestion_key_id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            key_type: TelemetryIngestionKeyType::Server,
            pinned_service_name: None,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: ou_telemetry::auth::BatchCount::default(),
    }
}

async fn seed_project(pool: &PgPool) -> Result<String, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4().to_string();
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1::uuid, NOW(), NOW(), 1, 'Kubernetes inventory', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("k8s-inventory-{}", &project_id[..8]))
    .execute(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(project_id)
}

fn make_ingest_service(
    pool: PgPool,
    wal_dir: &std::path::Path,
) -> Result<OtlpIngestService, Box<dyn std::error::Error>> {
    let store = Arc::new(PgTelemetryServiceStore::new(pool));
    let resolver = Arc::new(TelemetryServiceResolver::new(
        store,
        Arc::new(LocalCacheBackend::new(4096)),
    ));
    let wal_writer = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(wal_dir),
    ))?);
    Ok(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer,
        encryption_secret: "k8s-inventory-test-secret".to_string(),
        max_wire_bytes: 50 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: resolver,
    })
}

fn nanos(at: DateTime<Utc>) -> u64 {
    u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0)
}

/// The k8sobjects receiver's records: `(resource type, body, time)`.
fn object_logs(records: Vec<(&str, Value, DateTime<Utc>)>) -> OtlpLogsRequest {
    OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: vec![kv("k8s.cluster.name", text(CLUSTER))],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: None,
                log_records: records
                    .into_iter()
                    .map(|(resource_type, body, at)| OtlpLogRecord {
                        time_unix_nano: nanos(at),
                        severity_number: 9,
                        severity_text: "INFO".to_string(),
                        body: Some(any(&body)),
                        attributes: vec![kv("k8s.resource.name", text(resource_type))],
                        ..Default::default()
                    })
                    .collect(),
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

fn pod(resource_version: &str, uid: &str, labels: Value) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {
            "name": "web-0",
            "namespace": "shop",
            "uid": uid,
            "resourceVersion": resource_version,
            "creationTimestamp": "2026-01-01T00:00:00Z",
            "labels": labels,
            "annotations": {
                "team": "payments",
                "kubectl.kubernetes.io/last-applied-configuration": "{\"kind\":\"Pod\"}"
            },
            "ownerReferences": [
                {"apiVersion": "apps/v1", "kind": "StatefulSet", "name": "web", "uid": "sts-1", "controller": true}
            ]
        },
        "spec": {
            "nodeName": "node-a",
            "containers": [{
                "name": "app",
                "image": "shop/web:1.2",
                "resources": {"limits": {"memory": "256Mi", "cpu": "500m"}}
            }]
        },
        "status": {
            "phase": "Running",
            "conditions": [{"type": "Ready", "status": "True"}],
            "containerStatuses": [{
                "name": "app",
                "ready": true,
                "restartCount": 3,
                "image": "shop/web:1.2",
                "state": {"running": {"startedAt": "2026-01-01T00:00:05Z"}}
            }]
        }
    })
}

fn node() -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Node",
        "metadata": {"name": "node-a", "uid": "node-uid-1", "resourceVersion": "7"},
        "status": {
            "conditions": [
                {"type": "Ready", "status": "True"},
                {"type": "MemoryPressure", "status": "True"},
                {"type": "DiskPressure", "status": "False"}
            ]
        }
    })
}

fn claim(name: &str, owner_pod: Option<&str>) -> Value {
    let owners = owner_pod.map_or_else(
        || json!([]),
        |pod| json!([{"apiVersion": "v1", "kind": "Pod", "name": pod, "uid": "pod-uid-1"}]),
    );
    json!({
        "apiVersion": "v1",
        "kind": "PersistentVolumeClaim",
        "metadata": {
            "name": name,
            "namespace": "shop",
            "uid": format!("{name}-uid"),
            "resourceVersion": "3",
            "ownerReferences": owners
        },
        "spec": {"accessModes": ["ReadWriteOnce"], "resources": {"requests": {"storage": "10Gi"}}},
        "status": {"phase": "Bound"}
    })
}

fn watch(event: &str, object: Value) -> Value {
    json!({"type": event, "object": object})
}

async fn cluster_id(pool: &PgPool, project_id: &str) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "KubernetesCluster"
            WHERE "projectId" = $1::uuid AND "clusterIdentifier" = $2"#,
    )
    .bind(project_id)
    .bind(CLUSTER)
    .fetch_one(pool)
    .await
}

async fn resource_row(
    pool: &PgPool,
    project_id: &str,
    kind: &str,
    name: &str,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    sqlx::query(
        r#"SELECT "uid", "phase", "isReady", "hasMemoryPressure", "hasDiskPressure",
                  "hasPidPressure", "containerCount", "labels", "annotations",
                  "ownerReferences", "spec", "status", "resourceVersion",
                  "lastSeenAt", "snapshotWrittenAt", "specChangedAt", "updatedAt",
                  "resourceCreationTimestamp", "specFingerprint", "statusFingerprint",
                  "latestCpuPercent"::float8 AS "cpu", "latestMemoryBytes",
                  "latestMemoryPercent"::float8 AS "memoryPercent", "metricsUpdatedAt",
                  "latestVolumeCapacityBytes", "latestVolumeAvailableBytes",
                  "latestVolumeInodes", "latestVolumeInodesFree", "latestVolumeMeasuredAt",
                  "latestVolumeUsedBaselineBytes", "latestVolumeUsedBaselineAt",
                  "latestImageFsCapacityBytes", "latestImageFsAvailableBytes"
             FROM "KubernetesResource"
            WHERE "projectId" = $1::uuid AND "kind" = $2 AND "name" = $3"#,
    )
    .bind(project_id)
    .bind(kind)
    .bind(name)
    .fetch_optional(pool)
    .await
}

fn millis(row: &sqlx::postgres::PgRow, column: &str) -> i64 {
    row.try_get::<Option<DateTime<Utc>>, _>(column)
        .ok()
        .flatten()
        .map_or(0, |at| at.timestamp_millis())
}

#[tokio::test]
async fn live_k8sobjects_records_write_touch_rewrite_and_delete_the_inventory() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let wal_dir = tempdir()?;
    let svc = make_ingest_service(pool.clone(), wal_dir.path())?;
    let auth = test_auth(&project_id);

    // Times inside one of the pod's hours, so its second snapshot is only a touch.
    let key = inventory_key("Pod", "shop", "web-0");
    let hour_start = full_snapshot_due_after(&key, Utc::now() - Duration::hours(2));
    let first = hour_start + Duration::minutes(5);
    let again = first + Duration::minutes(1);
    let changed = first + Duration::minutes(2);

    svc.ingest_typed_logs(
        &auth,
        &object_logs(vec![
            (
                "pods",
                pod("100", "pod-uid-1", json!({"app": "web"})),
                first,
            ),
            ("Nodes", node(), first),
            ("persistentvolumeclaims", claim("data-web-0", None), first),
            // Not an inventoried type: no row.
            (
                "events",
                json!({"kind": "Event", "metadata": {"name": "x"}}),
                first,
            ),
        ]),
        None,
    )
    .await?;

    let cluster = cluster_id(&pool, &project_id).await?;
    let row = resource_row(&pool, &project_id, "Pod", "web-0")
        .await?
        .ok_or("the pod's row was not written")?;
    assert_eq!(
        row.try_get::<Option<String>, _>("uid")?.as_deref(),
        Some("pod-uid-1")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("phase")?.as_deref(),
        Some("Running")
    );
    // Node kept `isReady` for nodes and OpenShift objects only, never for a pod.
    assert_eq!(row.try_get::<Option<bool>, _>("isReady")?, None);
    assert_eq!(row.try_get::<Option<i32>, _>("containerCount")?, Some(1));
    assert_eq!(
        row.try_get::<Option<String>, _>("resourceVersion")?
            .as_deref(),
        Some("100")
    );
    assert_eq!(
        row.try_get::<Option<Value>, _>("labels")?,
        Some(json!({"app": "web"}))
    );
    // kubectl's copy of the object is not kept.
    assert_eq!(
        row.try_get::<Option<Value>, _>("annotations")?,
        Some(json!({"team": "payments"}))
    );
    assert_eq!(
        row.try_get::<Option<Value>, _>("ownerReferences")?
            .and_then(|owners| owners.pointer("/items/0/kind").cloned()),
        Some(json!("StatefulSet"))
    );
    assert_eq!(millis(&row, "lastSeenAt"), first.timestamp_millis());
    assert_eq!(millis(&row, "snapshotWrittenAt"), first.timestamp_millis());
    assert_eq!(
        millis(&row, "resourceCreationTimestamp"),
        DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")?.timestamp_millis()
    );
    assert!(row
        .try_get::<Option<String>, _>("specFingerprint")?
        .is_some());
    assert!(row
        .try_get::<Option<String>, _>("statusFingerprint")?
        .is_some());
    let first_spec_changed = millis(&row, "specChangedAt");
    let first_updated = millis(&row, "updatedAt");

    let node_row = resource_row(&pool, &project_id, "Node", "node-a")
        .await?
        .ok_or("the node's row was not written")?;
    assert_eq!(
        node_row.try_get::<Option<bool>, _>("hasMemoryPressure")?,
        Some(true)
    );
    assert_eq!(
        node_row.try_get::<Option<bool>, _>("hasDiskPressure")?,
        Some(false)
    );
    assert_eq!(
        node_row.try_get::<Option<bool>, _>("hasPidPressure")?,
        Some(false)
    );
    assert!(
        resource_row(&pool, &project_id, "PersistentVolumeClaim", "data-web-0")
            .await?
            .is_some()
    );
    let kinds: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "KubernetesResource" WHERE "projectId" = $1::uuid"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(kinds, 3, "an Event is no inventory row");

    let container = sqlx::query(
        r#"SELECT "image", "state", "isReady", "restartCount", "memoryLimitBytes", "lastSeenAt"
             FROM "KubernetesContainer"
            WHERE "projectId" = $1::uuid AND "kubernetesClusterId" = $2::uuid
              AND "podNamespaceKey" = 'shop' AND "podName" = 'web-0' AND "name" = 'app'"#,
    )
    .bind(&project_id)
    .bind(&cluster)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        container.try_get::<Option<String>, _>("image")?.as_deref(),
        Some("shop/web:1.2")
    );
    assert_eq!(
        container.try_get::<Option<String>, _>("state")?.as_deref(),
        Some("running")
    );
    assert_eq!(container.try_get::<Option<bool>, _>("isReady")?, Some(true));
    assert_eq!(
        container.try_get::<Option<i32>, _>("restartCount")?,
        Some(3)
    );
    assert_eq!(
        container.try_get::<Option<i64>, _>("memoryLimitBytes")?,
        Some(268_435_456)
    );

    // A new object marks the cluster's inventory changed, its compliance due.
    let cluster_row = sqlx::query(
        r#"SELECT "inventoryChangedAt", "complianceSummaryDueAt" FROM "KubernetesCluster"
            WHERE "_id" = $1::uuid"#,
    )
    .bind(&cluster)
    .fetch_one(&pool)
    .await?;
    assert!(cluster_row
        .try_get::<Option<DateTime<Utc>>, _>("inventoryChangedAt")?
        .is_some());
    assert!(cluster_row
        .try_get::<Option<DateTime<Utc>>, _>("complianceSummaryDueAt")?
        .is_some());

    // The same version seen again: only lastSeenAt moves.
    svc.ingest_typed_logs(
        &auth,
        &object_logs(vec![(
            "pods",
            pod("100", "pod-uid-1", json!({"app": "web"})),
            again,
        )]),
        None,
    )
    .await?;
    let row = resource_row(&pool, &project_id, "Pod", "web-0")
        .await?
        .ok_or("the pod's row went")?;
    assert_eq!(millis(&row, "lastSeenAt"), again.timestamp_millis());
    assert_eq!(
        millis(&row, "snapshotWrittenAt"),
        first.timestamp_millis(),
        "an unchanged object is touched, not written in full"
    );
    assert_eq!(millis(&row, "updatedAt"), first_updated);
    assert_eq!(millis(&row, "specChangedAt"), first_spec_changed);

    // A new version with new labels: written in full, its declaration changed.
    svc.ingest_typed_logs(
        &auth,
        &object_logs(vec![(
            "pods",
            pod("101", "pod-uid-1", json!({"app": "web", "tier": "front"})),
            changed,
        )]),
        None,
    )
    .await?;
    let row = resource_row(&pool, &project_id, "Pod", "web-0")
        .await?
        .ok_or("the pod's row went")?;
    assert_eq!(
        row.try_get::<Option<Value>, _>("labels")?,
        Some(json!({"app": "web", "tier": "front"}))
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("resourceVersion")?
            .as_deref(),
        Some("101")
    );
    assert_eq!(
        millis(&row, "snapshotWrittenAt"),
        changed.timestamp_millis()
    );
    assert!(millis(&row, "specChangedAt") > first_spec_changed);

    // An older snapshot arriving late never undoes a newer one.
    svc.ingest_typed_logs(
        &auth,
        &object_logs(vec![(
            "pods",
            pod("99", "pod-uid-1", json!({"app": "old"})),
            first - Duration::minutes(1),
        )]),
        None,
    )
    .await?;
    let row = resource_row(&pool, &project_id, "Pod", "web-0")
        .await?
        .ok_or("the pod's row went")?;
    assert_eq!(millis(&row, "lastSeenAt"), changed.timestamp_millis());
    assert_eq!(
        row.try_get::<Option<String>, _>("resourceVersion")?
            .as_deref(),
        Some("101")
    );

    // A watch's DELETED of another object under the name leaves the row.
    svc.ingest_typed_logs(
        &auth,
        &object_logs(vec![(
            "pods",
            watch("DELETED", pod("102", "another-uid", json!({}))),
            changed,
        )]),
        None,
    )
    .await?;
    assert!(resource_row(&pool, &project_id, "Pod", "web-0")
        .await?
        .is_some());

    // Its own DELETED removes the row and its containers.
    sqlx::query(
        r#"UPDATE "KubernetesCluster" SET "inventoryChangedAt" = NULL WHERE "_id" = $1::uuid"#,
    )
    .bind(&cluster)
    .execute(&pool)
    .await?;
    svc.ingest_typed_logs(
        &auth,
        &object_logs(vec![(
            "pods",
            watch("DELETED", pod("102", "pod-uid-1", json!({}))),
            changed,
        )]),
        None,
    )
    .await?;
    assert!(resource_row(&pool, &project_id, "Pod", "web-0")
        .await?
        .is_none());
    let containers: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "KubernetesContainer" WHERE "projectId" = $1::uuid"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(containers, 0, "a deleted pod's containers go with it");
    let changed_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "inventoryChangedAt" FROM "KubernetesCluster" WHERE "_id" = $1::uuid"#,
    )
    .bind(&cluster)
    .fetch_one(&pool)
    .await?;
    assert!(
        changed_at.is_some(),
        "a deleted object marks the inventory changed"
    );
    Ok(())
}

/// How many nodes, pods and namespaces the cluster's own row says it holds.
async fn counts(pool: &PgPool, cluster: &str) -> Result<Vec<Option<i32>>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT ARRAY["nodeCount", "podCount", "namespaceCount"] FROM "KubernetesCluster"
            WHERE "_id" = $1::uuid"#,
    )
    .bind(cluster)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn a_clusters_own_row_says_how_many_nodes_pods_and_namespaces_it_holds() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let wal_dir = tempdir()?;
    let svc = make_ingest_service(pool.clone(), wal_dir.path())?;
    let auth = test_auth(&project_id);

    // Two minutes of one hour of each object, so that its second snapshot is only a touch.
    let keys = [
        inventory_key("Node", "", "node-a"),
        inventory_key("Pod", "shop", "web-0"),
        inventory_key("Pod", "shop", "web-1"),
        inventory_key("Namespace", "", "shop"),
    ];
    let first = (0..60)
        .map(|minutes| Utc::now() - Duration::minutes(180 + minutes))
        .find(|first| {
            let again = *first + Duration::minutes(1);
            keys.iter()
                .all(|key| full_snapshot_due_after(key, again) <= *first)
        })
        .ok_or("no two minutes of one hour")?;
    let web_1 = |version: &str| {
        let mut object = pod(version, "pod-uid-2", json!({}));
        object["metadata"]["name"] = json!("web-1");
        object
    };
    let namespace = |name: &str| {
        json!({
            "apiVersion": "v1",
            "kind": "Namespace",
            "metadata": {"name": name, "uid": format!("{name}-uid"), "resourceVersion": "5"},
            "status": {"phase": "Active"}
        })
    };
    let snapshot = |at: DateTime<Utc>| {
        object_logs(vec![
            ("nodes", node(), at),
            ("pods", pod("100", "pod-uid-1", json!({})), at),
            ("pods", web_1("101"), at),
            ("persistentvolumeclaims", claim("data-web-0", None), at),
            ("namespaces", namespace("shop"), at),
        ])
    };
    svc.ingest_typed_logs(&auth, &snapshot(first), None).await?;
    let cluster = cluster_id(&pool, &project_id).await?;
    assert_eq!(counts(&pool, &cluster).await?, [Some(1), Some(2), Some(1)]);

    // A snapshot that says the same writes nothing: whatever the row says, stays.
    sqlx::query(r#"UPDATE "KubernetesCluster" SET "podCount" = 99 WHERE "_id" = $1::uuid"#)
        .bind(&cluster)
        .execute(&pool)
        .await?;
    let again = first + Duration::minutes(1);
    svc.ingest_typed_logs(&auth, &snapshot(again), None).await?;
    assert_eq!(counts(&pool, &cluster).await?, [Some(1), Some(99), Some(1)]);

    // A pod goes, then a namespace comes.
    let gone = watch("DELETED", web_1("102"));
    svc.ingest_typed_logs(&auth, &object_logs(vec![("pods", gone, again)]), None)
        .await?;
    assert_eq!(counts(&pool, &cluster).await?, [Some(1), Some(1), Some(1)]);
    let come = object_logs(vec![("namespaces", namespace("payments"), again)]);
    svc.ingest_typed_logs(&auth, &come, None).await?;
    assert_eq!(counts(&pool, &cluster).await?, [Some(1), Some(1), Some(2)]);

    // A cluster in which nothing changes: its counts are right within the hour.
    sqlx::query(r#"UPDATE "KubernetesCluster" SET "podCount" = 0 WHERE "_id" = $1::uuid"#)
        .bind(&cluster)
        .execute(&pool)
        .await?;
    let an_hour_later = object_logs(vec![("nodes", node(), again + Duration::minutes(60))]);
    svc.ingest_typed_logs(&auth, &an_hour_later, None).await?;
    assert_eq!(counts(&pool, &cluster).await?, [Some(1), Some(1), Some(2)]);
    Ok(())
}

fn gauge(name: &str, unit: &str, value: NumberValue, at: DateTime<Utc>) -> OtlpMetric {
    OtlpMetric {
        name: name.to_string(),
        description: String::new(),
        unit: unit.to_string(),
        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
            time_unix_nano: nanos(at),
            value: Some(value),
            ..NumberDataPoint::default()
        }]),
    }
}

fn resource_metrics(attributes: &[(&str, &str)], metrics: Vec<OtlpMetric>) -> ResourceMetrics {
    let mut all = vec![kv("k8s.cluster.name", text(CLUSTER))];
    all.extend(attributes.iter().map(|(key, value)| kv(key, text(value))));
    ResourceMetrics {
        resource: Some(OtlpResource {
            attributes: all,
            dropped_attributes_count: 0,
        }),
        scope_metrics: vec![ScopeMetrics {
            scope: None,
            metrics,
            schema_url: String::new(),
        }],
        schema_url: String::new(),
    }
}

const GIB: i64 = 1024 * 1024 * 1024;

#[tokio::test]
async fn live_kubelet_metrics_write_the_inventorys_latest_readings() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let wal_dir = tempdir()?;
    let svc = make_ingest_service(pool.clone(), wal_dir.path())?;
    let auth = test_auth(&project_id);
    let seen = Utc::now() - Duration::minutes(10);

    svc.ingest_typed_logs(
        &auth,
        &object_logs(vec![
            ("pods", pod("100", "pod-uid-1", json!({"app": "web"})), seen),
            ("nodes", node(), seen),
            ("persistentvolumeclaims", claim("data-web-0", None), seen),
            // The claim of web-0's generic ephemeral volume `scratch`.
            (
                "persistentvolumeclaims",
                claim("web-0-scratch", Some("web-0")),
                seen,
            ),
        ]),
        None,
    )
    .await?;

    let at = Utc::now() - Duration::minutes(1);
    let node_attributes = [("k8s.node.name", "node-a")];
    let pod_attributes = [
        ("k8s.node.name", "node-a"),
        ("k8s.namespace.name", "shop"),
        ("k8s.pod.name", "web-0"),
        ("k8s.deployment.name", "web"),
    ];
    let container_attributes = [
        ("k8s.node.name", "node-a"),
        ("k8s.namespace.name", "shop"),
        ("k8s.pod.name", "web-0"),
        ("k8s.container.name", "app"),
    ];
    let request = OtlpMetricsRequest {
        resource_metrics: vec![
            resource_metrics(
                &node_attributes,
                vec![
                    gauge(
                        "k8s.node.allocatable_cpu",
                        "{cpu}",
                        NumberValue::Double(4.0),
                        at,
                    ),
                    gauge(
                        "k8s.node.allocatable_memory",
                        "By",
                        NumberValue::Int(8 * GIB),
                        at,
                    ),
                    gauge(
                        "k8s.node.cpu.utilization",
                        "1",
                        NumberValue::Double(1.0),
                        at,
                    ),
                    gauge("k8s.node.memory.usage", "By", NumberValue::Int(2 * GIB), at),
                    gauge(
                        "k8s.node.filesystem.capacity",
                        "By",
                        NumberValue::Int(100 * GIB),
                        at,
                    ),
                    gauge(
                        "k8s.node.filesystem.available",
                        "By",
                        NumberValue::Int(40 * GIB),
                        at,
                    ),
                    gauge(
                        "container.filesystem.capacity",
                        "By",
                        NumberValue::Int(200 * GIB),
                        at,
                    ),
                    gauge(
                        "container.filesystem.available",
                        "By",
                        NumberValue::Int(150 * GIB),
                        at,
                    ),
                ],
            ),
            resource_metrics(
                &pod_attributes,
                vec![
                    gauge("k8s.pod.cpu.utilization", "1", NumberValue::Double(0.5), at),
                    gauge("k8s.pod.memory.usage", "By", NumberValue::Int(GIB), at),
                ],
            ),
            resource_metrics(
                &container_attributes,
                vec![
                    gauge(
                        "container.cpu.utilization",
                        "1",
                        NumberValue::Double(0.25),
                        at,
                    ),
                    gauge(
                        "container.memory.usage",
                        "By",
                        NumberValue::Int(GIB / 2),
                        at,
                    ),
                ],
            ),
            resource_metrics(
                &[
                    ("k8s.namespace.name", "shop"),
                    ("k8s.pod.name", "web-0"),
                    ("k8s.volume.name", "data"),
                    ("k8s.volume.type", "persistentVolumeClaim"),
                    ("k8s.persistentvolumeclaim.name", "data-web-0"),
                ],
                vec![
                    gauge("k8s.volume.capacity", "By", NumberValue::Int(10 * GIB), at),
                    gauge("k8s.volume.available", "By", NumberValue::Int(4 * GIB), at),
                    gauge("k8s.volume.inodes", "1", NumberValue::Int(1_000), at),
                    gauge("k8s.volume.inodes.free", "1", NumberValue::Int(600), at),
                ],
            ),
            // An untyped volume named by no claim: the pod's own claim is looked up.
            resource_metrics(
                &[
                    ("k8s.namespace.name", "shop"),
                    ("k8s.pod.name", "web-0"),
                    ("k8s.volume.name", "scratch"),
                ],
                vec![gauge(
                    "k8s.volume.capacity",
                    "By",
                    NumberValue::Int(GIB),
                    at,
                )],
            ),
        ],
    };
    svc.ingest_typed_metrics(&auth, &request, None).await?;

    let node_row = resource_row(&pool, &project_id, "Node", "node-a")
        .await?
        .ok_or("no node row")?;
    assert_eq!(node_row.try_get::<Option<f64>, _>("cpu")?, Some(25.0));
    assert_eq!(
        node_row.try_get::<Option<i64>, _>("latestMemoryBytes")?,
        Some(2 * GIB)
    );
    assert_eq!(
        node_row.try_get::<Option<f64>, _>("memoryPercent")?,
        Some(25.0)
    );
    assert_eq!(millis(&node_row, "metricsUpdatedAt"), at.timestamp_millis());
    assert_eq!(
        node_row.try_get::<Option<i64>, _>("latestVolumeCapacityBytes")?,
        Some(100 * GIB)
    );
    assert_eq!(
        node_row.try_get::<Option<i64>, _>("latestVolumeAvailableBytes")?,
        Some(40 * GIB)
    );
    // The image disk differs from the root disk: it is a disk of its own.
    assert_eq!(
        node_row.try_get::<Option<i64>, _>("latestImageFsCapacityBytes")?,
        Some(200 * GIB)
    );
    assert_eq!(
        node_row.try_get::<Option<i64>, _>("latestImageFsAvailableBytes")?,
        Some(150 * GIB)
    );

    let pod_row = resource_row(&pool, &project_id, "Pod", "web-0")
        .await?
        .ok_or("no pod row")?;
    assert_eq!(pod_row.try_get::<Option<f64>, _>("cpu")?, Some(12.5));
    assert_eq!(
        pod_row.try_get::<Option<i64>, _>("latestMemoryBytes")?,
        Some(GIB)
    );
    assert_eq!(
        pod_row.try_get::<Option<f64>, _>("memoryPercent")?,
        Some(12.5)
    );
    let deployment: Option<String> = sqlx::query_scalar(
        r#"SELECT "controllerDeploymentName" FROM "KubernetesResource"
            WHERE "projectId" = $1::uuid AND "kind" = 'Pod' AND "name" = 'web-0'"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(deployment.as_deref(), Some("web"));

    let container = sqlx::query(
        r#"SELECT "latestCpuPercent"::float8 AS "cpu", "latestMemoryBytes", "metricsUpdatedAt"
             FROM "KubernetesContainer"
            WHERE "projectId" = $1::uuid AND "podName" = 'web-0' AND "name" = 'app'"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(container.try_get::<Option<f64>, _>("cpu")?, Some(6.25));
    assert_eq!(
        container.try_get::<Option<i64>, _>("latestMemoryBytes")?,
        Some(GIB / 2)
    );

    let claim_row = resource_row(&pool, &project_id, "PersistentVolumeClaim", "data-web-0")
        .await?
        .ok_or("no claim row")?;
    assert_eq!(
        claim_row.try_get::<Option<i64>, _>("latestVolumeCapacityBytes")?,
        Some(10 * GIB)
    );
    assert_eq!(
        claim_row.try_get::<Option<i64>, _>("latestVolumeAvailableBytes")?,
        Some(4 * GIB)
    );
    assert_eq!(
        claim_row.try_get::<Option<i64>, _>("latestVolumeInodes")?,
        Some(1_000)
    );
    assert_eq!(
        claim_row.try_get::<Option<i64>, _>("latestVolumeInodesFree")?,
        Some(600)
    );
    assert_eq!(
        millis(&claim_row, "latestVolumeMeasuredAt"),
        at.timestamp_millis()
    );
    // The first reading starts the fill baseline: its used bytes, then.
    assert_eq!(
        claim_row.try_get::<Option<i64>, _>("latestVolumeUsedBaselineBytes")?,
        Some(6 * GIB)
    );
    assert_eq!(
        millis(&claim_row, "latestVolumeUsedBaselineAt"),
        at.timestamp_millis()
    );

    let scratch = resource_row(&pool, &project_id, "PersistentVolumeClaim", "web-0-scratch")
        .await?
        .ok_or("no ephemeral claim row")?;
    assert_eq!(
        scratch.try_get::<Option<i64>, _>("latestVolumeCapacityBytes")?,
        Some(GIB),
        "an ephemeral volume's usage is written to the claim its pod owns"
    );

    // An older reading arriving late never replaces a newer one.
    let late = OtlpMetricsRequest {
        resource_metrics: vec![resource_metrics(
            &pod_attributes,
            vec![gauge(
                "k8s.pod.memory.usage",
                "By",
                NumberValue::Int(3 * GIB),
                at - Duration::minutes(5),
            )],
        )],
    };
    svc.ingest_typed_metrics(&auth, &late, None).await?;
    let pod_row = resource_row(&pool, &project_id, "Pod", "web-0")
        .await?
        .ok_or("no pod row")?;
    assert_eq!(
        pod_row.try_get::<Option<i64>, _>("latestMemoryBytes")?,
        Some(GIB)
    );
    Ok(())
}

#[tokio::test]
async fn volume_disk_pressure_refreshes_health_severity_and_preserves_or_clears_across_snapshots(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let dir = tempfile::tempdir()?;
    let svc = make_ingest_service(pool.clone(), dir.path())?;
    let auth = test_auth(&project_id);
    let t1 = Utc::now() - Duration::minutes(5);
    let t2 = t1 + Duration::minutes(2);
    let t3 = t1 + Duration::minutes(4);

    let mut pvc = claim("data-full", None);
    pvc["metadata"]["uid"] = json!("pvc-uid-old");
    svc.ingest_typed_logs(
        &auth,
        &object_logs(vec![("persistentvolumeclaims", pvc.clone(), t1)]),
        None,
    )
    .await?;

    let read_severity = || async {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "healthSeverity" FROM "KubernetesResource"
                WHERE "projectId" = $1::uuid AND "kind" = 'PersistentVolumeClaim' AND "name" = 'data-full'"#,
        )
        .bind(&project_id)
        .fetch_one(&pool)
        .await
    };
    assert_eq!(read_severity().await?, None);

    // 95% full volume pushes stored healthSeverity from NULL to "critical" via refresh_health_severity.
    let full = OtlpMetricsRequest {
        resource_metrics: vec![resource_metrics(
            &[
                ("k8s.namespace.name", "shop"),
                ("k8s.pod.name", "web-0"),
                ("k8s.volume.name", "data"),
                ("k8s.volume.type", "persistentVolumeClaim"),
                ("k8s.persistentvolumeclaim.name", "data-full"),
            ],
            vec![
                gauge("k8s.volume.capacity", "By", NumberValue::Int(10 * GIB), t1),
                gauge("k8s.volume.available", "By", NumberValue::Int(GIB / 2), t1),
            ],
        )],
    };
    svc.ingest_typed_metrics(&auth, &full, None).await?;
    assert_eq!(read_severity().await?.as_deref(), Some("critical"));

    // A later k8sobjects snapshot for the same UID keeps the disk-pressure severity via with_stored_disk_verdicts.
    pvc["metadata"]["resourceVersion"] = json!("4");
    svc.ingest_typed_logs(
        &auth,
        &object_logs(vec![("persistentvolumeclaims", pvc.clone(), t2)]),
        None,
    )
    .await?;
    assert_eq!(read_severity().await?.as_deref(), Some("critical"));

    // A recreated PVC under the same name with a new UID must not inherit the old disk-pressure severity.
    pvc["metadata"]["uid"] = json!("pvc-uid-new");
    pvc["metadata"]["resourceVersion"] = json!("5");
    svc.ingest_typed_logs(
        &auth,
        &object_logs(vec![("persistentvolumeclaims", pvc, t3)]),
        None,
    )
    .await?;
    assert_eq!(read_severity().await?, None);
    Ok(())
}
