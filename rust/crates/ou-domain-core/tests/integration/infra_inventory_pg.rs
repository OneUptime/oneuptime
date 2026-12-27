//! The inventories of clusters, vCenters, pools and fleets on the test
//! Postgres (#14440, #14411): each summary counts the rows of its record's
//! inventory with the keys the Dashboard reads, only for a record of the
//! caller's project that they may read, and the record's own row says the same;
//! a Proxmox node that stopped reporting is removed and no other; a host's
//! collection is tried again at once, for whoever may change the host; a host
//! and the cloud VM it is are linked as Node linked them.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::probe_pending_work;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_telemetry::inventory::counts::{
    refresh_counts, InventoryCounts, CEPH_CLUSTER_COUNTS, DOCKER_SWARM_CLUSTER_COUNTS,
    IOT_FLEET_COUNTS, PROXMOX_CLUSTER_COUNTS, VMWARE_VCENTER_COUNTS,
};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// A project with an owner, a viewer (who may read but not change), a
/// member whose one permission reads none of these records and members who
/// may read only hosts or only cloud resources, and another project.
struct Harness {
    pool: PgPool,
    cache: Arc<LocalCacheBackend>,
    app: Router,
    project: Uuid,
    other_project: Uuid,
    owner: String,
    viewer: String,
    stranger: String,
    host_reader: String,
    cloud_reader: String,
}

impl Harness {
    async fn new(pool: PgPool) -> Res<Self> {
        let project = Uuid::new_v4();
        let other_project = Uuid::new_v4();
        for (id, name) in [(project, "Inventory"), (other_project, "Elsewhere")] {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)"#,
            )
            .bind(id)
            .bind(name)
            .bind(format!("{}-{id}", name.to_lowercase()))
            .execute(&pool)
            .await?;
        }
        let resolver = Arc::new(InMemoryAuthResolver::new("infra-inventory-secret"));
        for id in [project, other_project] {
            resolver.add_project(ProjectAuthState {
                project_id: id.to_string(),
                is_blocked: false,
                current_plan: Some(PlanType::Enterprise),
                is_subscription_unpaid: false,
                requires_sso: false,
            });
        }
        let mut tokens = Vec::new();
        for permission in [
            "ProjectOwner",
            "Viewer",
            "ReadIncident",
            "ReadHost",
            "ReadCloudResource",
        ] {
            let user = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#,
            )
            .bind(user)
            .bind(format!("{user}@inventory.test"))
            .bind(permission)
            .bind(format!("user-{user}"))
            .execute(&pool)
            .await?;
            resolver.set_user_global_permissions(
                user.to_string(),
                UserGlobalAccessPermission {
                    project_ids: vec![project.to_string()],
                    global_permissions: vec!["User".to_string()],
                },
            );
            resolver.set_user_tenant_permissions(
                user.to_string(),
                project.to_string(),
                UserTenantAccessPermission {
                    is_sso_sign_in_awaited: false,
                    permissions: vec![UserPermission::allow(permission)],
                },
                Vec::new(),
            );
            tokens.push(resolver.sign_user_jwt(&UserSessionClaims {
                user_id: user.to_string(),
                is_master_admin: false,
                session_id: None,
                exp: None,
            })?);
        }
        let cloud_reader = tokens.pop().ok_or("no cloud reader")?;
        let host_reader = tokens.pop().ok_or("no host reader")?;
        let stranger = tokens.pop().ok_or("no stranger")?;
        let viewer = tokens.pop().ok_or("no viewer")?;
        let owner = tokens.pop().ok_or("no owner")?;
        let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
        let cache = Arc::new(LocalCacheBackend::new(1024));
        let state = CoreDomainState::with_refusing_providers(
            CoreDomainConfig::default(),
            Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
            store,
            Arc::clone(&cache),
            &EnvSource::new(),
        );
        Ok(Self {
            pool,
            cache,
            app: build_router(Arc::new(state)),
            project,
            other_project,
            owner,
            viewer,
            stranger,
            host_reader,
            cloud_reader,
        })
    }

    async fn post(&self, uri: &str, token: &str, body: Value) -> Res<(StatusCode, Value)> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("cookie", format!("user-token={token}"))
            .header(HEADER_PROJECT_ID, self.project.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json))
    }

    /// A record of `table` in `project`, with the columns it needs.
    async fn record(&self, table: &str, project: Uuid, extra: &[(&str, &str)]) -> Res<Uuid> {
        let id = Uuid::new_v4();
        let mut columns = vec![
            r#""_id""#.to_string(),
            "version".to_string(),
            r#""projectId""#.to_string(),
            "name".to_string(),
            "slug".to_string(),
        ];
        let mut values = vec![
            "$1".to_string(),
            "1".to_string(),
            "$2".to_string(),
            format!("'{table} {}'", &id.to_string()[..8]),
            format!("'{}'", id),
        ];
        for (column, value) in extra {
            columns.push(format!(r#""{column}""#));
            values.push((*value).to_string());
        }
        let sql = format!(
            r#"INSERT INTO "{table}" ({}) VALUES ({})"#,
            columns.join(", "),
            values.join(", ")
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(project)
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    /// Rows of an inventory `table` under `owner` (its `fk` column): each a
    /// list of `(column, SQL value)`, seen now when it does not say when.
    async fn rows(&self, table: &str, fk: &str, owner: Uuid, rows: &[&[(&str, &str)]]) -> Res<()> {
        for row in rows {
            let mut columns = vec![
                "version".to_string(),
                r#""projectId""#.to_string(),
                format!(r#""{fk}""#),
            ];
            let mut values = vec!["1".to_string(), "$1".to_string(), "$2".to_string()];
            let now = ("lastSeenAt", "NOW()");
            let says_when = row.iter().any(|(column, _)| *column == now.0);
            for (column, value) in row.iter().chain((!says_when).then_some(&now)) {
                columns.push(format!(r#""{column}""#));
                values.push((*value).to_string());
            }
            let sql = format!(
                r#"INSERT INTO "{table}" ({}) VALUES ({})"#,
                columns.join(", "),
                values.join(", ")
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(self.project)
                .bind(owner)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }
}

/// The refusal a member is given for records their permissions read none of.
fn assert_refused_reading(status: StatusCode, body: &Value) {
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let message = body["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("You do not have permission"),
        "{message}"
    );
}

#[tokio::test]
async fn a_clusters_inventory_summary_counts_its_objects_as_node_did() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = Harness::new(pool).await?;
    let cluster = h
        .record(
            "KubernetesCluster",
            h.project,
            &[("clusterIdentifier", "'prod'")],
        )
        .await?;
    let other_cluster = h
        .record(
            "KubernetesCluster",
            h.project,
            &[("clusterIdentifier", "'dev'")],
        )
        .await?;
    let crash = r#"'{"containerStatuses":[{"name":"app","state":"waiting","reason":"CrashLoopBackOff"}]}'::jsonb"#;
    let init_error = r#"'{"initContainerStatuses":[{"name":"migrate","state":"terminated","reason":"Error"}]}'::jsonb"#;
    let fk = "kubernetesClusterId";
    h.rows(
        "KubernetesResource",
        fk,
        cluster,
        &[
            &[
                ("kind", "'Node'"),
                ("name", "'n1'"),
                ("isReady", "TRUE"),
                ("hasMemoryPressure", "TRUE"),
            ],
            &[
                ("kind", "'Node'"),
                ("name", "'n2'"),
                ("isReady", "FALSE"),
                ("hasDiskPressure", "TRUE"),
            ],
            &[
                ("kind", "'Node'"),
                ("name", "'n3'"),
                ("hasPidPressure", "TRUE"),
            ],
            &[("kind", "'Namespace'"), ("name", "'shop'")],
            &[("kind", "'Namespace'"), ("name", "'data'")],
            &[
                ("kind", "'Pod'"),
                ("name", "'run'"),
                ("phase", "'Running'"),
                ("containerCount", "2"),
            ],
            &[
                ("kind", "'Pod'"),
                ("name", "'crash'"),
                ("phase", "'Running'"),
                ("healthSeverity", "'critical'"),
                ("status", crash),
                ("containerCount", "1"),
            ],
            &[
                ("kind", "'Pod'"),
                ("name", "'init'"),
                ("phase", "'Pending'"),
                ("healthSeverity", "'critical'"),
                ("status", init_error),
            ],
            &[
                ("kind", "'Pod'"),
                ("name", "'failed'"),
                ("phase", "'Failed'"),
                ("healthSeverity", "'critical'"),
                ("status", crash),
            ],
            &[("kind", "'Pod'"), ("name", "'no-phase'")],
            &[
                ("kind", "'Pod'"),
                ("name", "'unknown'"),
                ("phase", "'Unknown'"),
            ],
            &[
                ("kind", "'Pod'"),
                ("name", "'done'"),
                ("phase", "'Succeeded'"),
            ],
            &[
                ("kind", "'Pod'"),
                ("name", "'deleted'"),
                ("phase", "'Running'"),
                ("deletedAt", "NOW()"),
                ("containerCount", "5"),
            ],
            &[("kind", "'Deployment'"), ("name", "'web'")],
            &[("kind", "'PersistentVolumeClaim'"), ("name", "'data-0'")],
            &[("kind", "'PersistentVolume'"), ("name", "'pv-0'")],
            &[("kind", "'HorizontalPodAutoscaler'"), ("name", "'web'")],
            &[("kind", "'ClusterOperator'"), ("name", "'dns'")],
        ],
    )
    .await?;
    h.rows(
        "KubernetesResource",
        fk,
        other_cluster,
        &[&[
            ("kind", "'Pod'"),
            ("name", "'elsewhere'"),
            ("phase", "'Running'"),
            ("containerCount", "9"),
        ]],
    )
    .await?;

    let uri = format!("/api/kubernetes-resource/inventory-summary/{cluster}");
    let (status, summary) = h.post(&uri, &h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(
        summary,
        json!({
            "countsByKind": {
                "ClusterOperator": 1,
                "Deployment": 1,
                "HorizontalPodAutoscaler": 1,
                "Namespace": 2,
                "Node": 3,
                "PersistentVolume": 1,
                "PersistentVolumeClaim": 1,
                "Pod": 7,
            },
            "podPhaseCounts": { "running": 2, "pending": 1, "failed": 1, "succeeded": 1, "unknown": 2 },
            "podStatusCounts": {
                "running": 1,
                "pending": 0,
                "failed": 1,
                "succeeded": 1,
                "unknown": 1,
                "cannotRun": [
                    { "reason": "CrashLoopBackOff", "count": 1 },
                    { "reason": "Init:Error", "count": 1 },
                ],
            },
            "nodeReadyCounts": { "ready": 1, "notReady": 1 },
            "nodePressureCounts": { "memoryPressure": 1, "diskPressure": 1, "pidPressure": 1 },
            "pvcCount": 1,
            "pvCount": 1,
            "nodeCount": 3,
            "podCount": 7,
            "namespaceCount": 2,
            "deploymentCount": 1,
            "statefulSetCount": 0,
            "daemonSetCount": 0,
            "jobCount": 0,
            "cronJobCount": 0,
            "hpaCount": 1,
            "vpaCount": 0,
            "deploymentConfigCount": 0,
            "routeCount": 0,
            "serviceCount": 0,
            "clusterOperatorCount": 1,
            "containerCount": 3,
        })
    );

    // A viewer reads it too; an id in capitals is the same cluster.
    let upper = cluster.to_string().to_uppercase();
    let (status, read) = h
        .post(
            &format!("/api/kubernetes-resource/inventory-summary/{upper}"),
            &h.viewer,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read, summary);

    // A cluster of another project, or none, is not found; a member whose
    // permissions read no cluster is refused.
    let elsewhere = h
        .record(
            "KubernetesCluster",
            h.other_project,
            &[("clusterIdentifier", "'theirs'")],
        )
        .await?;
    for id in [elsewhere, Uuid::new_v4()] {
        let (status, body) = h
            .post(
                &format!("/api/kubernetes-resource/inventory-summary/{id}"),
                &h.owner,
                json!({}),
            )
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["message"], "Kubernetes Cluster not found");
    }
    let (status, body) = h.post(&uri, &h.stranger, json!({})).await?;
    assert_refused_reading(status, &body);
    Ok(())
}

#[tokio::test]
async fn the_latest_pod_readings_add_up_per_namespace_and_owner() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = Harness::new(pool).await?;
    let cluster = h
        .record(
            "KubernetesCluster",
            h.project,
            &[("clusterIdentifier", "'prod'")],
        )
        .await?;
    let other_cluster = h
        .record(
            "KubernetesCluster",
            h.project,
            &[("clusterIdentifier", "'dev'")],
        )
        .await?;
    let fresh = "NOW()";
    let stale = "NOW() - INTERVAL '20 minutes'";
    let fk = "kubernetesClusterId";
    h.rows(
        "KubernetesResource",
        fk,
        cluster,
        &[
            &[
                ("kind", "'Pod'"),
                ("name", "'web-1'"),
                ("namespaceKey", "'shop'"),
                ("metricsUpdatedAt", fresh),
                ("latestCpuPercent", "12.5"),
                ("latestMemoryBytes", "3221225472"),
                ("latestMemoryPercent", "40.25"),
                ("controllerDeploymentName", "'web'"),
            ],
            &[
                ("kind", "'Pod'"),
                ("name", "'web-2'"),
                ("namespaceKey", "'shop'"),
                ("metricsUpdatedAt", fresh),
                ("latestCpuPercent", "7.5"),
                ("latestMemoryBytes", "1073741824"),
                ("latestMemoryPercent", "9.75"),
                ("controllerDeploymentName", "'web'"),
            ],
            &[
                ("kind", "'Pod'"),
                ("name", "'db-0'"),
                ("namespaceKey", "'data'"),
                ("metricsUpdatedAt", fresh),
                ("latestCpuPercent", "1"),
                ("latestMemoryBytes", "1000"),
                ("latestMemoryPercent", "1"),
                (
                    "ownerReferences",
                    r#"'{"items":[{"kind":"StatefulSet","name":"db"}]}'::jsonb"#,
                ),
            ],
            &[
                ("kind", "'Pod'"),
                ("name", "'db-old'"),
                ("namespaceKey", "'data'"),
                ("metricsUpdatedAt", stale),
                ("latestCpuPercent", "99"),
                ("latestMemoryBytes", "99"),
                ("latestMemoryPercent", "99"),
                (
                    "ownerReferences",
                    r#"'{"items":[{"kind":"StatefulSet","name":"db"}]}'::jsonb"#,
                ),
            ],
            &[
                ("kind", "'Pod'"),
                ("name", "'legacy-1'"),
                ("namespaceKey", "'legacy'"),
                ("metricsUpdatedAt", fresh),
                ("latestCpuPercent", "2"),
                ("latestMemoryBytes", "2000"),
                ("latestMemoryPercent", "2"),
                ("labels", r#"'{"deploymentconfig":"old-app"}'::jsonb"#),
                ("ownerReferences", r#"'{"items":"not a list"}'::jsonb"#),
            ],
            &[
                ("kind", "'Pod'"),
                ("name", "'gone'"),
                ("namespaceKey", "'shop'"),
                ("metricsUpdatedAt", fresh),
                ("latestCpuPercent", "50"),
                ("latestMemoryBytes", "50"),
                ("latestMemoryPercent", "50"),
                ("controllerDeploymentName", "'web'"),
                ("deletedAt", "NOW()"),
            ],
            &[
                ("kind", "'Node'"),
                ("name", "'n1'"),
                ("metricsUpdatedAt", fresh),
                ("latestCpuPercent", "70"),
            ],
        ],
    )
    .await?;
    h.rows(
        "KubernetesResource",
        fk,
        other_cluster,
        &[&[
            ("kind", "'Pod'"),
            ("name", "'web-9'"),
            ("namespaceKey", "'shop'"),
            ("metricsUpdatedAt", fresh),
            ("latestCpuPercent", "33"),
            ("controllerDeploymentName", "'web'"),
        ]],
    )
    .await?;

    let reading = |cpu: Value, memory: &str, percent: Value| json!({ "cpuPercent": cpu, "memoryBytes": memory, "memoryPercent": percent });
    let (status, by_namespace) = h
        .post(
            &format!("/api/kubernetes-resource/latest-pod-metrics-by-namespace/{cluster}"),
            &h.viewer,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{by_namespace}");
    assert_eq!(
        by_namespace,
        json!({ "aggregates": {
            "shop": reading(json!(20), "4294967296", json!(50)),
            "data": reading(json!(1), "1000", json!(1)),
            "legacy": reading(json!(2), "2000", json!(2)),
        } })
    );

    for (kind, expected) in [
        (
            "Deployment",
            json!({ "shop/web": reading(json!(20), "4294967296", json!(50)) }),
        ),
        (
            "StatefulSet",
            json!({ "data/db": reading(json!(1), "1000", json!(1)) }),
        ),
        (
            "DeploymentConfig",
            json!({ "legacy/old-app": reading(json!(2), "2000", json!(2)) }),
        ),
        ("Job", json!({})),
    ] {
        let (status, body) = h
            .post(
                &format!("/api/kubernetes-resource/latest-pod-metrics-by-owner/{cluster}/{kind}"),
                &h.owner,
                json!({}),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{kind}: {body}");
        assert_eq!(body, json!({ "aggregates": expected }), "{kind}");
    }

    // An owner kind outside Node's list is refused before the cluster is
    // looked for.
    let (status, body) = h
        .post(
            &format!(
                "/api/kubernetes-resource/latest-pod-metrics-by-owner/{}/Secret",
                Uuid::new_v4()
            ),
            &h.owner,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], "Unsupported owner kind: Secret");
    let (status, body) = h
        .post(
            &format!("/api/kubernetes-resource/latest-pod-metrics-by-namespace/{cluster}"),
            &h.stranger,
            json!({}),
        )
        .await?;
    assert_refused_reading(status, &body);
    Ok(())
}

/// A record that counts what it holds: its route, what counts it, its table, and what the summary
/// calls each column of its row, as `(column, key)`.
type CountedRecord<'a> = (
    &'a str,
    &'a InventoryCounts,
    &'a str,
    &'a [(&'a str, &'a str)],
);

/// How much a record's own row says that it holds, which the lists, the API and the MCP tools show,
/// is what the summary of its page says: `(route, id, summary)`.
async fn assert_the_rows_say_the_same(
    h: &Harness,
    summaries: &[(&str, Uuid, Value)],
) -> TestResult {
    let records: [CountedRecord<'_>; 5] = [
        (
            "docker-swarm-resource",
            &DOCKER_SWARM_CLUSTER_COUNTS,
            "DockerSwarmCluster",
            &[
                ("nodeCount", "nodeCount"),
                ("readyNodeCount", "nodeReadyCount"),
                ("serviceCount", "serviceCount"),
                ("taskCount", "taskCount"),
                ("runningTaskCount", "taskRunningCount"),
                ("stackCount", "stackCount"),
                ("networkCount", "networkCount"),
            ],
        ),
        (
            "proxmox-resource",
            &PROXMOX_CLUSTER_COUNTS,
            "ProxmoxCluster",
            &[
                ("nodeCount", "nodeCount"),
                ("onlineNodeCount", "nodeOnlineCount"),
                ("guestCount", "guestCount"),
                ("storageCount", "storageCount"),
            ],
        ),
        (
            "vmware-resource",
            &VMWARE_VCENTER_COUNTS,
            "VMwareVCenter",
            &[
                ("datacenterCount", "datacenterCount"),
                ("clusterCount", "clusterCount"),
                ("hostCount", "hostCount"),
                ("vmCount", "virtualMachineCount"),
                ("poweredOnVmCount", "poweredOnVirtualMachineCount"),
                ("datastoreCount", "datastoreCount"),
                ("resourcePoolCount", "resourcePoolCount"),
            ],
        ),
        (
            "ceph-resource",
            &CEPH_CLUSTER_COUNTS,
            "CephCluster",
            &[
                ("monCount", "monCount"),
                ("osdCount", "osdCount"),
                ("osdUpCount", "osdUpCount"),
                ("osdInCount", "osdInCount"),
                ("poolCount", "poolCount"),
            ],
        ),
        (
            "iot-device",
            &IOT_FLEET_COUNTS,
            "IoTFleet",
            &[
                ("deviceCount", "deviceCount"),
                ("onlineDeviceCount", "onlineDeviceCount"),
            ],
        ),
    ];
    for (route, counts, table, columns) in records {
        let (_, id, summary) = summaries
            .iter()
            .find(|(of, _, _)| *of == route)
            .ok_or("no summary of this record")?;
        refresh_counts(&h.pool, counts, &[*id]).await?;
        let sql = format!(r#"SELECT to_jsonb(o) FROM "{table}" AS o WHERE "_id" = $1"#);
        let row: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(&h.pool)
            .await?;
        for (column, key) in columns {
            assert_eq!(row[*column], summary[*key], "{table}.{column}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_platform_summaries_count_their_inventories_with_the_dashboards_keys() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = Harness::new(pool).await?;

    let swarm = h.record("DockerSwarmCluster", h.project, &[]).await?;
    h.rows(
        "DockerSwarmResource",
        "dockerSwarmClusterId",
        swarm,
        &[
            &[
                ("kind", "'Node'"),
                ("externalId", "'n1'"),
                ("isReady", "TRUE"),
            ],
            &[
                ("kind", "'Node'"),
                ("externalId", "'n2'"),
                ("isReady", "FALSE"),
            ],
            &[("kind", "'Service'"), ("externalId", "'s1'")],
            &[("kind", "'Service'"), ("externalId", "'s2'")],
            &[
                ("kind", "'Task'"),
                ("externalId", "'t1'"),
                ("isReady", "TRUE"),
            ],
            &[("kind", "'Task'"), ("externalId", "'t2'")],
            // One that was replaced: the swarm's pages do not list it.
            &[
                ("kind", "'Task'"),
                ("externalId", "'t0'"),
                ("isReady", "TRUE"),
                ("lastSeenAt", "NOW() - INTERVAL '5 minutes'"),
            ],
            &[("kind", "'Stack'"), ("externalId", "'shop'")],
            &[("kind", "'Network'"), ("externalId", "'ingress'")],
            &[("kind", "'Secret'"), ("externalId", "'token'")],
            &[("kind", "'Config'"), ("externalId", "'nginx'")],
            &[("kind", "'Volume'"), ("externalId", "'data'")],
            &[
                ("kind", "'Volume'"),
                ("externalId", "'old'"),
                ("deletedAt", "NOW()"),
            ],
        ],
    )
    .await?;

    let proxmox = h.record("ProxmoxCluster", h.project, &[]).await?;
    h.rows(
        "ProxmoxResource",
        "proxmoxClusterId",
        proxmox,
        &[
            &[
                ("kind", "'Node'"),
                ("externalId", "'node/pve-1'"),
                ("isUp", "TRUE"),
            ],
            &[
                ("kind", "'Node'"),
                ("externalId", "'node/pve-2'"),
                ("isUp", "FALSE"),
            ],
            &[
                ("kind", "'Guest'"),
                ("externalId", "'qemu/100'"),
                ("isUp", "TRUE"),
            ],
            &[
                ("kind", "'Guest'"),
                ("externalId", "'qemu/101'"),
                ("isUp", "FALSE"),
            ],
            &[("kind", "'Guest'"), ("externalId", "'lxc/200'")],
            &[("kind", "'Storage'"), ("externalId", "'storage/local'")],
        ],
    )
    .await?;

    let vcenter = h.record("VMwareVCenter", h.project, &[]).await?;
    h.rows(
        "VMwareResource",
        "vmwareVCenterId",
        vcenter,
        &[
            &[("kind", "'Datacenter'"), ("externalId", "'dc'")],
            &[("kind", "'Cluster'"), ("externalId", "'c'")],
            &[("kind", "'Host'"), ("externalId", "'h1'")],
            &[("kind", "'Host'"), ("externalId", "'h2'")],
            &[
                ("kind", "'VirtualMachine'"),
                ("externalId", "'vm1'"),
                ("isPoweredOn", "TRUE"),
            ],
            &[
                ("kind", "'VirtualMachine'"),
                ("externalId", "'vm2'"),
                ("isPoweredOn", "FALSE"),
            ],
            &[
                ("kind", "'VirtualMachine'"),
                ("externalId", "'tmpl'"),
                ("isTemplate", "TRUE"),
            ],
            &[("kind", "'Datastore'"), ("externalId", "'ds'")],
            &[("kind", "'ResourcePool'"), ("externalId", "'rp'")],
        ],
    )
    .await?;

    let ceph = h.record("CephCluster", h.project, &[]).await?;
    h.rows(
        "CephResource",
        "cephClusterId",
        ceph,
        &[
            &[
                ("kind", "'Osd'"),
                ("externalId", "'osd.0'"),
                ("isUp", "TRUE"),
                ("isIn", "TRUE"),
            ],
            &[
                ("kind", "'Osd'"),
                ("externalId", "'osd.1'"),
                ("isUp", "TRUE"),
                ("isIn", "FALSE"),
            ],
            &[
                ("kind", "'Osd'"),
                ("externalId", "'osd.2'"),
                ("isUp", "FALSE"),
            ],
            &[("kind", "'Pool'"), ("externalId", "'rbd'")],
            &[("kind", "'Pool'"), ("externalId", "'cephfs'")],
            &[
                ("kind", "'Mon'"),
                ("externalId", "'a'"),
                ("inQuorum", "TRUE"),
            ],
            &[
                ("kind", "'Mon'"),
                ("externalId", "'b'"),
                ("inQuorum", "TRUE"),
            ],
            &[
                ("kind", "'Mon'"),
                ("externalId", "'c'"),
                ("inQuorum", "FALSE"),
            ],
            &[("kind", "'Mgr'"), ("externalId", "'x'")],
            &[("kind", "'Mds'"), ("externalId", "'y'")],
            &[("kind", "'Rgw'"), ("externalId", "'z'")],
        ],
    )
    .await?;

    let pool_id = h
        .record("XcpNgPool", h.project, &[("poolIdentifier", "'xcp'")])
        .await?;
    h.rows(
        "XcpNgResource",
        "xcpNgPoolId",
        pool_id,
        &[
            &[
                ("kind", "'Host'"),
                ("externalId", "'h1'"),
                ("isUp", "TRUE"),
                ("isEnabled", "TRUE"),
            ],
            &[
                ("kind", "'Host'"),
                ("externalId", "'h2'"),
                ("isUp", "FALSE"),
                ("isEnabled", "FALSE"),
            ],
            &[("kind", "'VM'"), ("externalId", "'vm1'"), ("isUp", "TRUE")],
            &[("kind", "'VM'"), ("externalId", "'vm2'"), ("isUp", "FALSE")],
            &[
                ("kind", "'VM'"),
                ("externalId", "'dom0'"),
                ("isUp", "TRUE"),
                ("isControlDomain", "TRUE"),
            ],
            &[
                ("kind", "'StorageRepository'"),
                ("externalId", "'sr1'"),
                ("contentType", "'user'"),
                ("maxDiskBytes", "1000"),
                ("latestDiskBytes", "400"),
            ],
            &[
                ("kind", "'StorageRepository'"),
                ("externalId", "'iso'"),
                ("contentType", "'iso'"),
                ("maxDiskBytes", "500"),
                ("latestDiskBytes", "500"),
            ],
            &[
                ("kind", "'StorageRepository'"),
                ("externalId", "'empty'"),
                ("maxDiskBytes", "0"),
                ("latestDiskBytes", "0"),
            ],
            &[("kind", "'VDI'"), ("externalId", "'d1'")],
            &[("kind", "'VDI'"), ("externalId", "'d2'")],
        ],
    )
    .await?;

    let fleet = h.record("IoTFleet", h.project, &[]).await?;
    h.rows(
        "IoTDevice",
        "iotFleetId",
        fleet,
        &[
            &[
                ("kind", "'Sensor'"),
                ("externalId", "'s1'"),
                ("isUp", "TRUE"),
            ],
            &[
                ("kind", "'Sensor'"),
                ("externalId", "'s2'"),
                ("isUp", "TRUE"),
            ],
            &[
                ("kind", "'Sensor'"),
                ("externalId", "'s3'"),
                ("isUp", "FALSE"),
            ],
            &[
                ("kind", "'Gateway'"),
                ("externalId", "'g1'"),
                ("isUp", "TRUE"),
            ],
        ],
    )
    .await?;

    let array = h.record("StorageArray", h.project, &[]).await?;
    let part = |kind, name, status| {
        let quoted = |text: &str| format!("'{text}'");
        [quoted(kind), quoted(name), quoted(status)]
    };
    // A failed drive is in the row of its bay and in its own: one part.
    let parts = [
        part("Hardware", "CH0.BAY3", "critical"),
        part("Drive", "ch0.bay3", "Failed"),
        part("Drive", "CH0.BAY4", "missing"),
        part("Drive", "CH0.BAY5", "unrecognized"),
        part("Drive", "CH0.BAY6", "healthy"),
        part("Hardware", "CH0.PWR0", "unknown"),
        part("Controller", "CT0", "not ready"),
        part("Controller", "CT1", "ready"),
        part("Volume", "vol-1", "unhealthy"),
        part("Bucket", "logs", "ok"),
    ];
    for [kind, name, status] in &parts {
        let row = [
            ("kind", kind.as_str()),
            ("externalId", name.as_str()),
            ("status", status.as_str()),
        ];
        h.rows("StorageArrayResource", "storageArrayId", array, &[&row])
            .await?;
    }

    let expected = [
        (
            "docker-swarm-resource",
            swarm,
            json!({
                "countsByKind": {
                    "Config": 1, "Network": 1, "Node": 2, "Secret": 1, "Service": 2,
                    "Stack": 1, "Task": 2, "Volume": 1,
                },
                "nodeCount": 2,
                "serviceCount": 2,
                "taskCount": 2,
                "stackCount": 1,
                "networkCount": 1,
                "secretCount": 1,
                "configCount": 1,
                "volumeCount": 1,
                "nodeReadyCount": 1,
                "taskRunningCount": 1,
            }),
        ),
        (
            "proxmox-resource",
            proxmox,
            json!({
                "countsByKind": { "Guest": 3, "Node": 2, "Storage": 1 },
                "nodeCount": 2,
                "guestCount": 3,
                "storageCount": 1,
                "nodeOnlineCount": 1,
                "guestRunningCount": 1,
            }),
        ),
        (
            "vmware-resource",
            vcenter,
            json!({
                "countsByKind": {
                    "Cluster": 1, "Datacenter": 1, "Datastore": 1, "Host": 2,
                    "ResourcePool": 1, "VirtualMachine": 3,
                },
                "datacenterCount": 1,
                "clusterCount": 1,
                "hostCount": 2,
                "virtualMachineCount": 2,
                "poweredOnVirtualMachineCount": 1,
                "virtualMachineTemplateCount": 1,
                "datastoreCount": 1,
                "resourcePoolCount": 1,
            }),
        ),
        (
            "ceph-resource",
            ceph,
            json!({
                "countsByKind": { "Mds": 1, "Mgr": 1, "Mon": 3, "Osd": 3, "Pool": 2, "Rgw": 1 },
                "osdCount": 3,
                "poolCount": 2,
                "monCount": 3,
                "mgrCount": 1,
                "mdsCount": 1,
                "rgwCount": 1,
                "osdUpCount": 2,
                "osdInCount": 1,
                "monInQuorumCount": 2,
            }),
        ),
        (
            "xcp-ng-resource",
            pool_id,
            json!({
                "hostCount": 2,
                "runningHostCount": 1,
                "disabledHostCount": 1,
                "vmCount": 2,
                "runningVmCount": 1,
                "storageRepositoryCount": 3,
                "vdiCount": 2,
                "storageCapacityBytes": 1000,
                "storageUsedBytes": 400,
            }),
        ),
        (
            "iot-device",
            fleet,
            json!({
                "countsByKind": { "Gateway": 1, "Sensor": 3 },
                "deviceCount": 4,
                "onlineDeviceCount": 3,
            }),
        ),
        (
            "storage-array-resource",
            array,
            json!({
                "countsByKind": {
                    "Bucket": 1, "Controller": 2, "Drive": 4, "Hardware": 2, "Volume": 1,
                },
                "volumeCount": 1,
                "hostCount": 0,
                "podCount": 0,
                "hardwareCount": 2,
                "driveCount": 4,
                "controllerCount": 2,
                "networkInterfaceCount": 0,
                "directoryCount": 0,
                "fileSystemCount": 0,
                "bucketCount": 1,
                "unhealthyHardwareCount": 5,
            }),
        ),
    ];
    for (prefix, id, summary) in &expected {
        let uri = format!("/api/{prefix}/inventory-summary/{id}");
        for token in [&h.owner, &h.viewer] {
            let (status, body) = h.post(&uri, token, json!({})).await?;
            assert_eq!(status, StatusCode::OK, "{prefix}: {body}");
            assert_eq!(&body, summary, "{prefix}");
        }
        let (status, body) = h.post(&uri, &h.stranger, json!({})).await?;
        assert_refused_reading(status, &body);
    }
    assert_the_rows_say_the_same(&h, &expected).await?;

    // Another project's record is not found, with each platform's words.
    for (prefix, table, extra, not_found) in [
        ("docker-swarm-resource", "DockerSwarmCluster", None, "Docker Swarm Cluster not found"),
        ("proxmox-resource", "ProxmoxCluster", None, "Proxmox Cluster not found"),
        ("vmware-resource", "VMwareVCenter", None, "vCenter not found"),
        ("ceph-resource", "CephCluster", None, "Ceph Cluster not found"),
        (
            "xcp-ng-resource",
            "XcpNgPool",
            Some(("poolIdentifier", "'theirs'")),
            "No XCP-ng pool with this ID is in this project. Check the ID, and that you can see the pool.",
        ),
        ("iot-device", "IoTFleet", None, "IoT Fleet not found"),
        (
            "storage-array-resource",
            "StorageArray",
            None,
            "Storage Array not found",
        ),
    ] {
        let extra: Vec<(&str, &str)> = extra.into_iter().collect();
        let theirs = h.record(table, h.other_project, &extra).await?;
        let (status, body) = h
            .post(&format!("/api/{prefix}/inventory-summary/{theirs}"), &h.owner, json!({}))
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{prefix}: {body}");
        assert_eq!(body["message"], not_found, "{prefix}");
    }
    Ok(())
}

#[tokio::test]
async fn every_kubernetes_view_checks_the_cluster_and_what_it_is_asked() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = Harness::new(pool).await?;
    let cluster = h
        .record(
            "KubernetesCluster",
            h.project,
            &[("clusterIdentifier", "'prod'")],
        )
        .await?;
    let elsewhere = h
        .record(
            "KubernetesCluster",
            h.other_project,
            &[("clusterIdentifier", "'theirs'")],
        )
        .await?;
    let part = json!({ "kind": "Deployment", "name": "web", "namespace": "shop" });
    for (view, body) in [
        ("needs-attention", json!({})),
        ("part", part.clone()),
        ("compliance", json!({})),
    ] {
        let (status, reply) = h
            .post(
                &format!("/api/kubernetes-resource/{view}/{elsewhere}"),
                &h.owner,
                body.clone(),
            )
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{view}: {reply}");
        assert_eq!(reply["message"], "Kubernetes Cluster not found", "{view}");
        let (status, reply) = h
            .post(
                &format!("/api/kubernetes-resource/{view}/{cluster}"),
                &h.stranger,
                body,
            )
            .await?;
        assert_refused_reading(status, &reply);
    }
    for (body, message) in [
        (
            json!({ "kind": "Secret", "name": "token" }),
            "Unsupported kind",
        ),
        (json!({ "kind": "Pod", "name": "" }), "Name is required"),
        (
            json!({ "kind": "Pod", "name": "x".repeat(501) }),
            "Name is required",
        ),
        (
            json!({ "kind": "Pod", "name": "web", "namespace": "n".repeat(101) }),
            "Invalid namespace",
        ),
    ] {
        let (status, reply) = h
            .post(
                &format!("/api/kubernetes-resource/part/{cluster}"),
                &h.owner,
                body,
            )
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        assert_eq!(reply["message"], message);
    }
    Ok(())
}

/// A framework of a compliance answer, or of a cluster's stored summary.
fn framework<'a>(answer: &'a Value, name: &str) -> Res<&'a Value> {
    Ok(answer["frameworks"]
        .as_array()
        .and_then(|frameworks| {
            frameworks
                .iter()
                .find(|framework| framework["framework"] == name)
        })
        .ok_or_else(|| format!("no {name} in {answer}"))?)
}

/// `complianceSummary`, `complianceSummaryRefreshedAt` and `complianceSummaryDueAt`.
type StoredSummary = (
    Option<Value>,
    Option<chrono::DateTime<chrono::Utc>>,
    chrono::DateTime<chrono::Utc>,
);

async fn stored_summary(h: &Harness, cluster: Uuid) -> Res<StoredSummary> {
    Ok(sqlx::query_as(
        r#"SELECT "complianceSummary", "complianceSummaryRefreshedAt", "complianceSummaryDueAt"
           FROM "KubernetesCluster" WHERE "_id" = $1"#,
    )
    .bind(cluster)
    .fetch_one(&h.pool)
    .await?)
}

#[tokio::test]
async fn a_clusters_compliance_is_scored_from_its_inventory_and_kept_as_its_summary() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = Harness::new(pool).await?;
    let cluster = h
        .record(
            "KubernetesCluster",
            h.project,
            &[("clusterIdentifier", "'prod'"), ("provider", "'EKS'")],
        )
        .await?;
    // A privileged pod of the Deployment `api`, a namespace that enforces nothing, and
    // the node they run on.
    let security = ou_kubernetes::pod_security::read_pod_security(
        &ou_kubernetes::plain::Plain::from_json(&json!({
            "serviceAccountName": "api",
            "containers": [{ "name": "app", "securityContext": { "privileged": true } }],
        })),
        &serde_json::Map::new(),
    );
    k8s_row(
        &h,
        cluster,
        K8sRow {
            phase: Some("Running"),
            labels: Some(json!({ "pod-template-hash": "7d9f8b6c5" })),
            owners: Some(json!({ "items": [
                { "kind": "ReplicaSet", "name": "api-7d9f8b6c5", "uid": "rs-1" }
            ] })),
            spec: Some(json!({
                "nodeName": "node-1",
                "serviceAccountName": "api",
                "containers": [{ "name": "app", "image": "registry.example.com/api:1.4.2" }],
                "security": security,
            })),
            ..K8sRow::new("Pod", "payments", "api-7d9f8b6c5-x2k9z")
        },
    )
    .await?;
    k8s_row(&h, cluster, K8sRow::new("Namespace", "", "payments")).await?;
    k8s_row(
        &h,
        cluster,
        K8sRow {
            status: Some(json!({ "nodeInfo": { "kubeletVersion": "v1.31.4-eks-1234567" } })),
            ..K8sRow::new("Node", "", "node-1")
        },
    )
    .await?;

    let uri = format!("/api/kubernetes-resource/compliance/{cluster}");
    let asked_at = chrono::Utc::now();
    let (status, answer) = h.post(&uri, &h.viewer, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["clusterId"], cluster.to_string());
    assert_eq!(answer["kubernetesVersion"], "1.31");
    assert_eq!(answer["provider"], "EKS");
    assert_eq!(answer["isManagedControlPlane"], true);
    assert_eq!(answer["podCount"], 1);
    assert_eq!(answer["podsRead"], 1);
    assert_eq!(answer["isTruncated"], false);
    assert_eq!(
        answer["namespaces"],
        json!([{ "name": "payments", "podCount": 1, "enforce": null, "audit": null, "warn": null }])
    );
    let names: Vec<&str> = answer["frameworks"]
        .as_array()
        .ok_or("frameworks")?
        .iter()
        .filter_map(|framework| framework["framework"].as_str())
        .collect();
    assert_eq!(names.len(), 4, "{names:?}");
    // The privileged container fails the Baseline standard, as its Deployment.
    let baseline = framework(&answer, "PSS Baseline")?;
    let failing: Vec<&Value> = baseline["requirements"]
        .as_array()
        .ok_or("requirements")?
        .iter()
        .filter(|control| control["status"] == "Failing")
        .collect();
    assert_eq!(failing.len(), 1, "{failing:?}");
    let finding = &failing[0]["findings"][0];
    assert_eq!(finding["object"]["kind"], "Deployment", "{finding}");
    assert_eq!(finding["object"]["namespace"], "payments");
    assert_eq!(finding["object"]["name"], "api");
    assert_eq!(baseline["turnedOff"], json!([]));

    // The answer is the cluster's summary now, due again hours from now.
    let (summary, refreshed_at, due_at) = stored_summary(&h, cluster).await?;
    let summary = summary.ok_or("no summary was kept")?;
    assert!(refreshed_at.is_some_and(|at| at >= asked_at - chrono::Duration::seconds(5)));
    assert!(due_at > asked_at + chrono::Duration::hours(4), "{due_at}");
    assert_eq!(summary["podCount"], 1);
    let kept = framework(&summary, "PSS Baseline")?;
    assert_eq!(kept["score"], baseline["score"]);
    assert_eq!(
        kept["failingControls"].as_array().map(Vec::len),
        Some(1),
        "{kept}"
    );

    // Baseline turned off for the cluster: the answer says so, with who and why, and the
    // summary follows at once.
    let who = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, 'Ada', $3, 1)"#,
    )
    .bind(who)
    .bind(format!("{who}@inventory.test"))
    .bind(format!("user-{who}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityComplianceSetting"
             (version, "projectId", "resourceType", "resourceId", framework, "isEnabled", note,
              "turnedOffByUserId", "turnedOffAt")
           VALUES (1, $1, 'KubernetesCluster', $2, 'PSS Baseline', false, 'A lab cluster', $3, NOW())"#,
    )
    .bind(h.project)
    .bind(cluster)
    .bind(who)
    .execute(&h.pool)
    .await?;
    let (status, answer) = h.post(&uri, &h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let baseline = framework(&answer, "PSS Baseline")?;
    let turned_off = &baseline["turnedOff"][0];
    assert_eq!(turned_off["requirement"], Value::Null);
    assert_eq!(turned_off["note"], "A lab cluster");
    assert_eq!(turned_off["turnedOffBy"], "Ada");
    assert_eq!(turned_off["resource"]["id"], cluster.to_string());
    let (summary, _, _) = stored_summary(&h, cluster).await?;
    let summary = summary.ok_or("no summary")?;
    assert_eq!(framework(&summary, "PSS Baseline")?["isTurnedOff"], true);
    Ok(())
}

/// The nodes of a cluster, by `externalId`.
async fn proxmox_nodes(h: &Harness, cluster: Uuid) -> Res<Vec<String>> {
    let rows = sqlx::query(
        r#"SELECT "externalId" FROM "ProxmoxResource"
           WHERE "proxmoxClusterId" = $1 AND "kind" = 'Node' ORDER BY "externalId""#,
    )
    .bind(cluster)
    .fetch_all(&h.pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| row.try_get::<String, _>("externalId"))
        .collect::<Result<_, _>>()?)
}

#[tokio::test]
async fn a_proxmox_node_that_stopped_reporting_is_removed_and_no_other() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = Harness::new(pool).await?;
    let cluster = h.record("ProxmoxCluster", h.project, &[]).await?;
    h.rows(
        "ProxmoxResource",
        "proxmoxClusterId",
        cluster,
        &[
            &[
                ("kind", "'Node'"),
                ("externalId", "'node/pve-1'"),
                ("isUp", "FALSE"),
                ("isNativePush", "TRUE"),
            ],
            &[
                ("kind", "'Node'"),
                ("externalId", "'node/pve-2'"),
                ("isUp", "TRUE"),
                ("isNativePush", "TRUE"),
            ],
            &[
                ("kind", "'Node'"),
                ("externalId", "'node/pve-3'"),
                ("isUp", "FALSE"),
                ("isNativePush", "FALSE"),
            ],
            &[
                ("kind", "'Guest'"),
                ("externalId", "'node/pve-4'"),
                ("isUp", "FALSE"),
                ("isNativePush", "TRUE"),
            ],
        ],
    )
    .await?;
    let uri = format!("/api/proxmox-resource/remove-node/{cluster}");
    let all = vec!["node/pve-1", "node/pve-2", "node/pve-3"];

    // A viewer may read the cluster, not edit it: told as for no cluster.
    let (status, reply) = h
        .post(&uri, &h.viewer, json!({ "nodeName": "pve-1" }))
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    assert_eq!(
        reply["message"],
        "Proxmox Cluster not found, or you do not have permission to edit it. Removing a node needs permission to edit its cluster."
    );
    assert_eq!(proxmox_nodes(&h, cluster).await?, all);

    for (name, status, message) in [
        (
            "pve-2",
            StatusCode::BAD_REQUEST,
            "Only a node that has stopped reporting can be removed. A node that is still reporting would come back on its next report.",
        ),
        (
            "pve-3",
            StatusCode::BAD_REQUEST,
            "Only a node that reports over Proxmox VE's built-in metric push can be removed here. With the Proxmox Agent, a node leaves OneUptime on its own once the cluster no longer lists it.",
        ),
        (
            "pve-4",
            StatusCode::NOT_FOUND,
            "This node is not in the cluster's inventory. It may already have been removed.",
        ),
        ("a/b", StatusCode::BAD_REQUEST, "Node name must not contain a slash"),
        ("  ", StatusCode::BAD_REQUEST, "Node name is required"),
    ] {
        let (got, reply) = h.post(&uri, &h.owner, json!({ "nodeName": name })).await?;
        assert_eq!((got, reply["message"].clone()), (status, json!(message)), "{name}");
    }
    assert_eq!(proxmox_nodes(&h, cluster).await?, all);

    let (status, reply) = h
        .post(&uri, &h.owner, json!({ "nodeName": " pve-1 " }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply, json!({ "removed": true }));
    assert_eq!(
        proxmox_nodes(&h, cluster).await?,
        vec!["node/pve-2", "node/pve-3"]
    );
    // The cluster's own row says at once how many are left.
    let counts: (i32, i32) = sqlx::query_as(
        r#"SELECT "nodeCount", "onlineNodeCount" FROM "ProxmoxCluster" WHERE "_id" = $1"#,
    )
    .bind(cluster)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(counts, (2, 1));

    // Removed already; and another project's cluster is not one to edit.
    let (status, reply) = h
        .post(&uri, &h.owner, json!({ "nodeName": "pve-1" }))
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    let theirs = h.record("ProxmoxCluster", h.other_project, &[]).await?;
    let (status, reply) = h
        .post(
            &format!("/api/proxmox-resource/remove-node/{theirs}"),
            &h.owner,
            json!({ "nodeName": "pve-1" }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    assert_eq!(
        reply["message"],
        "Proxmox Cluster not found, or you do not have permission to edit it. Removing a node needs permission to edit its cluster."
    );
    Ok(())
}

#[tokio::test]
async fn a_hosts_collection_is_tried_again_by_whoever_may_change_it() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = Harness::new(pool).await?;
    let probe = Uuid::new_v4();
    let their_probe = Uuid::new_v4();
    for (id, project) in [(probe, h.project), (their_probe, h.other_project)] {
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", version, key, name, slug, "probeVersion", "projectId")
               VALUES ($1, 1, $2, 'Probe', $2, '1.0.0', $3)"#,
        )
        .bind(id)
        .bind(format!("probe-{id}"))
        .bind(project)
        .execute(&h.pool)
        .await?;
    }
    let profile = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "HostCredentialProfile"
             ("_id", version, "projectId", name, protocol, "authMethod")
           VALUES ($1, 1, $2, 'Databases', 'SSH', 'Password')"#,
    )
    .bind(profile)
    .bind(h.project)
    .execute(&h.pool)
    .await?;
    let collected = |probe: Uuid| {
        vec![
            ("hostIdentifier", format!("'db-{probe}'")),
            ("collectorFailedConfigHash", "'abc123'".to_string()),
            ("collectionMethod", "'Probe'".to_string()),
            ("collectionProbeId", format!("'{probe}'")),
            ("collectionProtocol", "'SSH'".to_string()),
            ("collectionAddress", "'db.example.com'".to_string()),
            ("collectionPort", "22".to_string()),
            ("hostCredentialProfileId", format!("'{profile}'")),
            ("collectionStatus", "'Error'".to_string()),
            ("collectionErrorCode", "'AuthFailed'".to_string()),
            ("collectionErrorMessage", "'Permission denied'".to_string()),
            ("nextCollectionAt", "NOW() + INTERVAL '1 hour'".to_string()),
            ("collectionClaimedAt", "NOW()".to_string()),
            ("collectionClaimedByProbeId", format!("'{probe}'")),
            ("collectionSettingsVersion", "3".to_string()),
        ]
    };
    let ours = collected(probe);
    let ours: Vec<(&str, &str)> = ours.iter().map(|(c, v)| (*c, v.as_str())).collect();
    let host = h.record("Host", h.project, &ours).await?;
    let wrong = collected(their_probe);
    let wrong: Vec<(&str, &str)> = wrong.iter().map(|(c, v)| (*c, v.as_str())).collect();
    let host_with_their_probe = h.record("Host", h.project, &wrong).await?;
    let theirs = h
        .record("Host", h.other_project, &[("hostIdentifier", "'theirs'")])
        .await?;

    let state = |host: Uuid| {
        let pool = h.pool.clone();
        async move {
            let row = sqlx::query(
                r#"SELECT "collectorFailedConfigHash", "collectionStatus", "collectionErrorCode",
                          "collectionErrorMessage", "nextCollectionAt" <= NOW() AS "due",
                          "collectionClaimedAt" IS NULL AS "unclaimed",
                          "collectionClaimedByProbeId" IS NULL AS "unclaimedBy",
                          "collectionSettingsVersion"
                   FROM "Host" WHERE "_id" = $1"#,
            )
            .bind(host)
            .fetch_one(&pool)
            .await?;
            Ok::<Value, sqlx::Error>(json!({
                "hash": row.try_get::<Option<String>, _>("collectorFailedConfigHash")?,
                "status": row.try_get::<Option<String>, _>("collectionStatus")?,
                "code": row.try_get::<Option<String>, _>("collectionErrorCode")?,
                "message": row.try_get::<Option<String>, _>("collectionErrorMessage")?,
                "due": row.try_get::<Option<bool>, _>("due")?,
                "unclaimed": row.try_get::<Option<bool>, _>("unclaimed")?,
                "unclaimedBy": row.try_get::<Option<bool>, _>("unclaimedBy")?,
                "settingsVersion": row.try_get::<i32, _>("collectionSettingsVersion")?,
            }))
        }
    };
    let untouched = json!({
        "hash": "abc123",
        "status": "Error",
        "code": "AuthFailed",
        "message": "Permission denied",
        "due": false,
        "unclaimed": false,
        "unclaimedBy": false,
        "settingsVersion": 3,
    });

    // A viewer may read the host, not change it.
    for route in ["try-collector-config-again", "retry-probe-collection"] {
        let (status, reply) = h
            .post(&format!("/api/host/{host}/{route}"), &h.viewer, json!({}))
            .await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{route}: {reply}");
        assert_eq!(
            reply["message"],
            "You do not have permission to update this host."
        );
        let (status, reply) = h
            .post(&format!("/api/host/{theirs}/{route}"), &h.owner, json!({}))
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {reply}");
        assert_eq!(reply["message"], "Host not found.");
    }
    assert_eq!(state(host).await?, untouched);

    let (status, reply) = h
        .post(
            &format!("/api/host/{host}/try-collector-config-again"),
            &h.owner,
            json!({}),
        )
        .await?;
    assert_eq!((status, reply), (StatusCode::OK, json!({})));
    let mut expected = untouched.clone();
    expected["hash"] = Value::Null;
    assert_eq!(state(host).await?, expected);

    let (status, reply) = h
        .post(
            &format!("/api/host/{host}/retry-probe-collection"),
            &h.owner,
            json!({}),
        )
        .await?;
    assert_eq!((status, reply), (StatusCode::OK, json!({})));
    assert_eq!(
        state(host).await?,
        json!({
            "hash": null,
            "status": "Pending",
            "code": null,
            "message": null,
            "due": true,
            "unclaimed": true,
            "unclaimedBy": true,
            "settingsVersion": 4,
        })
    );

    // Its probe is told within seconds, not at its next look for work.
    let hint = probe_pending_work::key_for(&probe.to_string());
    let hint = h.cache.get(&hint).await?.ok_or("the probe was not told")?;
    let hint: Value = serde_json::from_str(&hint)?;
    assert_eq!(hint["flags"]["hostCollection"], true, "{hint}");

    // One that its probe may not collect, or that no probe does, is left as it is, and the
    // answer says why.
    let own_collector = [
        ("hostIdentifier", "'web'"),
        ("collectionSettingsVersion", "3"),
    ];
    let host_with_collector = h.record("Host", h.project, &own_collector).await?;
    for (refused, why) in [
        (
            host_with_their_probe,
            "This probe belongs to another project. Pick one of this project's probes.",
        ),
        (
            host_with_collector,
            "No probe collects this host: its own collector sends its data. Choose a probe for it first.",
        ),
    ] {
        let before = state(refused).await?;
        let route = format!("/api/host/{refused}/retry-probe-collection");
        let (status, reply) = h.post(&route, &h.owner, json!({})).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        assert_eq!(reply["message"], why);
        assert_eq!(state(refused).await?, before);
    }
    assert_eq!(state(host_with_their_probe).await?, untouched);
    Ok(())
}

/// SEEN: when the agent saw the objects below (2026-11-01T12:00:00Z), which the rules
/// measure against.
const K8S_SEEN_MS: i64 = 1_793_534_400_000;

fn k8s_at(minutes_ago: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis(K8S_SEEN_MS - minutes_ago * 60_000).unwrap_or_default()
}

fn k8s_iso(minutes_ago: i64) -> String {
    k8s_at(minutes_ago)
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// One inventory row, as the ingest stores it.
struct K8sRow<'a> {
    kind: &'a str,
    namespace: &'a str,
    name: &'a str,
    phase: Option<&'a str>,
    flags: [Option<bool>; 4],
    labels: Option<Value>,
    owners: Option<Value>,
    spec: Option<Value>,
    status: Option<Value>,
    severity: Option<&'a str>,
    created_minutes_ago: i64,
}

impl<'a> K8sRow<'a> {
    fn new(kind: &'a str, namespace: &'a str, name: &'a str) -> Self {
        Self {
            kind,
            namespace,
            name,
            phase: None,
            flags: [None; 4],
            labels: None,
            owners: Some(json!({ "items": [] })),
            spec: Some(json!({})),
            status: Some(json!({})),
            severity: None,
            created_minutes_ago: 600,
        }
    }
}

async fn k8s_row(h: &Harness, cluster: Uuid, row: K8sRow<'_>) -> Res<Uuid> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesResource"
             ("version", "projectId", "kubernetesClusterId", "kind", "namespaceKey", "name",
              "phase", "isReady", "hasMemoryPressure", "hasDiskPressure", "hasPidPressure",
              "labels", "ownerReferences", "spec", "status", "lastSeenAt",
              "resourceCreationTimestamp", "healthSeverity", "latestCpuPercent",
              "latestMemoryBytes", "metricsUpdatedAt")
           VALUES (1, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                   12.5, 268435456, $15)
           RETURNING "_id""#,
    )
    .bind(h.project)
    .bind(cluster)
    .bind(row.kind)
    .bind(row.namespace)
    .bind(row.name)
    .bind(row.phase)
    .bind(row.flags[0])
    .bind(row.flags[1])
    .bind(row.flags[2])
    .bind(row.flags[3])
    .bind(row.labels)
    .bind(row.owners)
    .bind(row.spec)
    .bind(row.status)
    .bind(k8s_at(0))
    .bind(k8s_at(row.created_minutes_ago))
    .bind(row.severity)
    .fetch_one(&h.pool)
    .await?;
    Ok(id)
}

fn crash_looping_pod<'a>(name: &'a str, replica_set: &'a str) -> K8sRow<'a> {
    K8sRow {
        phase: Some("Running"),
        labels: Some(json!({ "pod-template-hash": "7d9f8b6c5" })),
        owners: Some(json!({ "items": [
            { "kind": "ReplicaSet", "name": replica_set, "uid": format!("ReplicaSet-{replica_set}") }
        ] })),
        spec: Some(json!({ "nodeName": "node-1", "containers": [] })),
        status: Some(json!({
            "phase": "Running",
            "conditions": [{
                "type": "Ready", "status": "False", "reason": "", "message": "",
                "lastTransitionTime": k8s_iso(30),
            }],
            "containerStatuses": [{
                "name": "app", "ready": false, "restartCount": 7, "state": "waiting",
                "reason": "CrashLoopBackOff", "image": "registry.example.com/app:1.4.2",
                "message": "back-off restarting failed container",
                "lastTerminationReason": "OOMKilled", "lastTerminationExitCode": 137,
                "lastTerminatedAt": k8s_iso(2),
            }],
            "initContainerStatuses": [],
        })),
        severity: Some("critical"),
        ..K8sRow::new("Pod", "payments", name)
    }
}

#[tokio::test]
async fn a_clusters_needs_attention_and_an_objects_page_are_worked_out_from_its_inventory(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = Harness::new(pool).await?;
    let cluster = h
        .record(
            "KubernetesCluster",
            h.project,
            &[("clusterIdentifier", "'prod'")],
        )
        .await?;

    // A Deployment one of whose three pods cannot run, a node under memory
    // pressure, a claim that lost its volume and the pod that mounts it.
    k8s_row(
        &h,
        cluster,
        K8sRow {
            spec: Some(json!({ "replicas": 3 })),
            status: Some(json!({ "availableReplicas": 1, "conditions": [] })),
            ..K8sRow::new("Deployment", "payments", "checkout")
        },
    )
    .await?;
    let crashing = k8s_row(
        &h,
        cluster,
        crash_looping_pod("checkout-7d9f8b6c5-aaaaa", "checkout-7d9f8b6c5"),
    )
    .await?;
    // A neighbour whose name starts the same: never one of checkout's pods.
    k8s_row(
        &h,
        cluster,
        K8sRow {
            labels: Some(json!({ "pod-template-hash": "5c4b3a2d1" })),
            owners: Some(json!({ "items": [
                { "kind": "ReplicaSet", "name": "checkout-v2-5c4b3a2d1", "uid": "rs-v2" }
            ] })),
            spec: Some(json!({ "nodeName": "node-1", "containers": [] })),
            status: Some(json!({ "phase": "Running", "conditions": [], "containerStatuses": [] })),
            phase: Some("Running"),
            ..K8sRow::new("Pod", "payments", "checkout-v2-5c4b3a2d1-bbbbb")
        },
    )
    .await?;
    k8s_row(
        &h,
        cluster,
        K8sRow {
            flags: [Some(true), Some(true), Some(false), Some(false)],
            status: Some(json!({ "conditions": [] })),
            severity: Some("warning"),
            created_minutes_ago: 60 * 24 * 30,
            ..K8sRow::new("Node", "", "node-2")
        },
    )
    .await?;
    k8s_row(
        &h,
        cluster,
        K8sRow {
            phase: Some("Lost"),
            status: Some(json!({ "phase": "Lost" })),
            severity: Some("critical"),
            ..K8sRow::new("PersistentVolumeClaim", "payments", "data-db-0")
        },
    )
    .await?;
    k8s_row(
        &h,
        cluster,
        K8sRow {
            phase: Some("Pending"),
            spec: Some(json!({ "nodeName": "node-1", "containers": [], "volumes": [
                { "name": "data", "type": "persistentVolumeClaim", "source": "data-db-0" }
            ] })),
            status: Some(json!({ "phase": "Pending", "conditions": [] })),
            ..K8sRow::new("Pod", "payments", "db-0")
        },
    )
    .await?;
    k8s_row(&h, cluster, K8sRow::new("Namespace", "", "payments")).await?;

    // Needs attention: Node's findings for these rows, the worst first, the pod
    // folded into its Deployment, the claim with the pod that mounts it.
    let (status, reply) = h
        .post(
            &format!("/api/kubernetes-resource/needs-attention/{cluster}"),
            &h.viewer,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["isTruncated"], json!(false));
    let findings = reply["findings"].as_array().ok_or("no findings")?;
    let deployment = findings
        .iter()
        .find(|finding| finding["key"] == "Deployment:payments/checkout")
        .ok_or("the Deployment is not listed")?;
    assert_eq!(
        deployment,
        &json!({
            "key": "Deployment:payments/checkout",
            "kind": "Deployment",
            "namespace": "payments",
            "name": "checkout",
            "severity": "critical",
            "reasons": [
                {
                    "text": "{{available}} of {{desired}} available",
                    "values": { "available": "1", "desired": "3" },
                },
                { "text": "{{reason}}", "values": { "reason": "CrashLoopBackOff" } },
                { "text": "Last restart: {{reason}}", "values": { "reason": "OOMKilled" } },
            ],
            "message": "back-off restarting failed container",
            "podCount": 1,
        })
    );
    let node = findings
        .iter()
        .find(|finding| finding["key"] == "Node:node-2")
        .ok_or("the node is not listed")?;
    assert_eq!(node["severity"], "warning");
    assert_eq!(node["reasons"], json!([{ "text": "Memory pressure" }]));
    let claim = findings
        .iter()
        .find(|finding| finding["key"] == "PersistentVolumeClaim:payments/data-db-0")
        .ok_or("the claim is not listed")?;
    assert_eq!(claim["severity"], "critical");
    assert_eq!(claim["pod"], "db-0", "{claim}");
    assert!(
        !findings.iter().any(
            |finding| finding["kind"] == "Pod" && finding["name"] == "checkout-7d9f8b6c5-aaaaa"
        ),
        "a workload's pod is folded into it"
    );
    let severities: Vec<&str> = findings
        .iter()
        .filter_map(|finding| finding["severity"].as_str())
        .collect();
    let first_warning = severities.iter().position(|s| *s == "warning");
    let last_critical = severities.iter().rposition(|s| *s == "critical");
    assert!(
        matches!((first_warning, last_critical), (Some(w), Some(c)) if c < w),
        "critical findings come first: {severities:?}"
    );

    // A Deployment's page: its pods, and never its neighbour's.
    let (status, reply) = h
        .post(
            &format!("/api/kubernetes-resource/part/{cluster}"),
            &h.viewer,
            json!({ "kind": "Deployment", "name": "checkout", "namespace": "payments" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["part"]["name"], "checkout");
    assert_eq!(reply["part"]["kind"], "Deployment");
    let pods = reply["pods"].as_array().ok_or("no pods")?;
    assert_eq!(pods.len(), 1, "{reply}");
    let pod = &pods[0];
    // A row as Node's Postgres driver handed it on.
    assert_eq!(pod["_id"], json!(crashing.to_string()));
    assert_eq!(pod["name"], "checkout-7d9f8b6c5-aaaaa");
    assert_eq!(pod["latestCpuPercent"], "12.5");
    assert_eq!(pod["latestMemoryBytes"], "268435456");
    assert_eq!(pod["lastSeenAt"], json!(k8s_iso(0)));
    assert_eq!(pod["latestVolumeCapacityBytes"], Value::Null);
    assert_eq!(
        pod["ownerReferences"]["items"][0]["name"],
        "checkout-7d9f8b6c5"
    );
    assert_eq!(reply["jobs"], json!([]));
    assert_eq!(reply["objects"], json!([]));
    assert_eq!(reply["isPodsTruncated"], json!(false));

    // A node's page: the pods scheduled on it.
    let (status, reply) = h
        .post(
            &format!("/api/kubernetes-resource/part/{cluster}"),
            &h.viewer,
            json!({ "kind": "Node", "name": "node-1" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply["part"],
        Value::Null,
        "the cluster holds no node-1 row"
    );
    assert_eq!(reply["pods"], json!([]));

    // A namespace's page: what in it needs attention.
    let (status, reply) = h
        .post(
            &format!("/api/kubernetes-resource/part/{cluster}"),
            &h.viewer,
            json!({ "kind": "Namespace", "name": "payments" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["part"]["name"], "payments");
    let pod_names: Vec<&str> = reply["pods"]
        .as_array()
        .ok_or("no pods")?
        .iter()
        .filter_map(|pod| pod["name"].as_str())
        .collect();
    assert_eq!(pod_names, vec!["checkout-7d9f8b6c5-aaaaa"]);
    let object_keys: Vec<String> = reply["objects"]
        .as_array()
        .ok_or("no objects")?
        .iter()
        .map(|object| format!("{}:{}", object["kind"], object["name"]).replace('"', ""))
        .collect();
    assert_eq!(
        object_keys,
        vec!["PersistentVolumeClaim:data-db-0", "Deployment:checkout"],
        "the flagged claim first, then the workloads a pod folds into"
    );

    // An object the cluster does not hold.
    let (status, reply) = h
        .post(
            &format!("/api/kubernetes-resource/part/{cluster}"),
            &h.viewer,
            json!({ "kind": "StatefulSet", "name": "missing", "namespace": "payments" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply,
        json!({ "part": null, "pods": [], "jobs": [], "objects": [], "isPodsTruncated": false })
    );
    Ok(())
}

#[tokio::test]
async fn a_cronjobs_page_lists_its_jobs_and_their_pods() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = Harness::new(pool).await?;
    let cluster = h
        .record(
            "KubernetesCluster",
            h.project,
            &[("clusterIdentifier", "'prod'")],
        )
        .await?;
    k8s_row(&h, cluster, K8sRow::new("CronJob", "ops", "nightly")).await?;
    for (job, created) in [("nightly-29000000", 120), ("nightly-29001440", 60)] {
        k8s_row(
            &h,
            cluster,
            K8sRow {
                owners: Some(
                    json!({ "items": [{ "kind": "CronJob", "name": "nightly", "uid": "cj" }] }),
                ),
                created_minutes_ago: created,
                ..K8sRow::new("Job", "ops", job)
            },
        )
        .await?;
        let pod = format!("{job}-abcde");
        k8s_row(
            &h,
            cluster,
            K8sRow {
                owners: Some(json!({ "items": [{ "kind": "Job", "name": job, "uid": job }] })),
                ..K8sRow::new("Pod", "ops", &pod)
            },
        )
        .await?;
    }
    // Another CronJob's run, whose name starts the same.
    k8s_row(
        &h,
        cluster,
        K8sRow {
            owners: Some(
                json!({ "items": [{ "kind": "Job", "name": "nightly-report-1", "uid": "x" }] }),
            ),
            ..K8sRow::new("Pod", "ops", "nightly-report-1-zzzzz")
        },
    )
    .await?;

    let (status, reply) = h
        .post(
            &format!("/api/kubernetes-resource/part/{cluster}"),
            &h.viewer,
            json!({ "kind": "CronJob", "name": "nightly", "namespace": "ops" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let jobs: Vec<&str> = reply["jobs"]
        .as_array()
        .ok_or("no jobs")?
        .iter()
        .filter_map(|job| job["name"].as_str())
        .collect();
    assert_eq!(
        jobs,
        vec!["nightly-29001440", "nightly-29000000"],
        "newest first"
    );
    let mut pods: Vec<&str> = reply["pods"]
        .as_array()
        .ok_or("no pods")?
        .iter()
        .filter_map(|pod| pod["name"].as_str())
        .collect();
    pods.sort_unstable();
    assert_eq!(
        pods,
        vec!["nightly-29000000-abcde", "nightly-29001440-abcde"]
    );
    Ok(())
}

/// A host and the cloud VM it is are linked as Node's `CloudHostLinks` linked
/// them, under the keys the Dashboard reads (`CloudHostMachineJSON`,
/// `CloudVmHostJSON`): only where provider, account, Region and instance ID
/// agree, and nothing else claims them. Each side is read as the caller, the
/// other side's table asked for only once a link is found (#15071).
#[tokio::test]
async fn a_host_and_the_cloud_vm_it_is_are_linked_as_node_linked_them() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = Harness::new(pool).await?;
    let arn = "'arn:aws:ec2:us-east-1:123456789012:instance/i-0abc123456def7890'";
    let ec2 = [
        ("hostId", "'i-0abc123456def7890'"),
        ("cloudProvider", "'aws'"),
        ("cloudAccountId", "'123456789012'"),
        ("cloudRegion", "'us-east-1'"),
    ];
    let host = h
        .record(
            "Host",
            h.project,
            &[&[("hostIdentifier", "'web-1.internal'")][..], &ec2[..]].concat(),
        )
        .await?;
    let vm = h
        .record(
            "CloudResource",
            h.project,
            &[
                ("resourceIdentifier", arn),
                ("providerResourceId", arn),
                ("cloudProvider", "'AWS'"),
                ("cloudResourceType", "'AWS::EC2::Instance'"),
                ("cloudAccountId", "'123456789012'"),
                ("cloudRegion", "'us-east-1'"),
            ],
        )
        .await?;
    let gce_host = h
        .record(
            "Host",
            h.project,
            &[
                ("hostIdentifier", "'batch-1'"),
                ("hostId", "'4567890123456789012'"),
                ("cloudProvider", "'gcp'"),
                ("cloudAccountId", "'My-Project'"),
                ("cloudRegion", "'europe-west1'"),
            ],
        )
        .await?;
    let gce_vm = h
        .record(
            "CloudResource",
            h.project,
            &[
                ("resourceIdentifier", "'batch-1'"),
                ("cloudProvider", "'gcp'"),
                ("cloudResourceType", "'gce_instance'"),
                ("cloudAccountId", "'my-project'"),
                ("cloudRegion", "'europe-west1'"),
                (
                    "telemetryAttributes",
                    r#"'{"resource.instance_id": "4567890123456789012"}'::jsonb"#,
                ),
            ],
        )
        .await?;
    let azure_host = h
        .record(
            "Host",
            h.project,
            &[
                ("hostIdentifier", "'vm-1'"),
                ("hostId", "'0f8fad5b-d9cb-469f-a165-70867728950e'"),
                ("cloudProvider", "'azure'"),
                ("cloudAccountId", "'SUB-1'"),
                ("cloudRegion", "'East US'"),
            ],
        )
        .await?;
    let azure_vm = h
        .record(
            "CloudResource",
            h.project,
            &[
                ("resourceIdentifier", "'vm-1'"),
                ("cloudProvider", "'azure'"),
                ("cloudResourceType", "'Microsoft.Compute/virtualMachines'"),
                ("cloudAccountId", "'sub-1'"),
                ("cloudRegion", "'eastus'"),
                (
                    "cloudProperties",
                    r#"'{"vmId": "0F8FAD5B-D9CB-469F-A165-70867728950E"}'::jsonb"#,
                ),
            ],
        )
        .await?;
    let plain = h
        .record("Host", h.project, &[("hostIdentifier", "'db-1.internal'")])
        .await?;
    let volume = h
        .record(
            "CloudResource",
            h.project,
            &[
                ("resourceIdentifier", "'vol-1'"),
                (
                    "providerResourceId",
                    "'arn:aws:ec2:us-east-1:123456789012:volume/vol-0abc123456def7890'",
                ),
                ("cloudProvider", "'aws'"),
                ("cloudResourceType", "'AWS::EC2::Volume'"),
                ("cloudAccountId", "'123456789012'"),
                ("cloudRegion", "'us-east-1'"),
            ],
        )
        .await?;
    let name = |table: &str, id: Uuid| format!("{table} {}", &id.to_string()[..8]);
    let machine_of = |id: Uuid| format!("/api/host/{id}/cloud-machine");
    let host_of = |id: Uuid| format!("/api/host/of-cloud-resource/{id}");

    let (status, body) = h.post(&machine_of(host), &h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "machine": {
            "cloudResourceId": vm.to_string(),
            "name": name("CloudResource", vm),
            "provider": "aws",
            "type": "AWS::EC2::Instance",
            "accountId": "123456789012",
            "region": "us-east-1",
            "instanceId": "i-0abc123456def7890",
        } })
    );
    let (status, body) = h.post(&host_of(vm), &h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "host": {
            "hostId": host.to_string(),
            "name": name("Host", host),
            "hostIdentifier": "web-1.internal",
        } })
    );
    // Compute Engine keeps the ID in the instance's telemetry, Azure in its
    // inventory, written either way.
    for (host, vm, instance) in [
        (gce_host, gce_vm, "4567890123456789012"),
        (azure_host, azure_vm, "0f8fad5b-d9cb-469f-a165-70867728950e"),
    ] {
        let (status, body) = h.post(&machine_of(host), &h.owner, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["machine"]["cloudResourceId"], vm.to_string(), "{body}");
        assert_eq!(body["machine"]["instanceId"], instance, "{body}");
        let (status, body) = h.post(&host_of(vm), &h.owner, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["host"]["hostId"], host.to_string(), "{body}");
    }
    // A host on no cloud, and a resource no host can be, are linked to nothing.
    let reply = h.post(&machine_of(plain), &h.owner, json!({})).await?;
    assert_eq!(reply, (StatusCode::OK, json!({ "machine": null })));
    let reply = h.post(&host_of(volume), &h.owner, json!({})).await?;
    assert_eq!(reply, (StatusCode::OK, json!({ "host": null })));

    // Read as the caller: who may read hosts and no cloud resources is told a
    // host on no cloud is none, and refused the VM a host is; who may read
    // cloud resources and no hosts is told a resource no host can be has
    // none, and refused the host a VM is.
    let reply = h
        .post(&machine_of(plain), &h.host_reader, json!({}))
        .await?;
    assert_eq!(reply, (StatusCode::OK, json!({ "machine": null })));
    let (status, body) = h.post(&machine_of(host), &h.host_reader, json!({})).await?;
    assert_refused_reading(status, &body);
    let (status, body) = h.post(&host_of(vm), &h.host_reader, json!({})).await?;
    assert_refused_reading(status, &body);
    let reply = h.post(&host_of(volume), &h.cloud_reader, json!({})).await?;
    assert_eq!(reply, (StatusCode::OK, json!({ "host": null })));
    let (status, body) = h.post(&host_of(vm), &h.cloud_reader, json!({})).await?;
    assert_refused_reading(status, &body);
    let (status, body) = h
        .post(&machine_of(host), &h.cloud_reader, json!({}))
        .await?;
    assert_refused_reading(status, &body);

    // The same machine in another project is none of the caller's: its host
    // has no machine and its VM no host, as Node's reads in the caller's
    // project found none, and the link here stands.
    let their_host = h
        .record(
            "Host",
            h.other_project,
            &[&[("hostIdentifier", "'web-1.internal'")][..], &ec2[..]].concat(),
        )
        .await?;
    let their_vm = h
        .record(
            "CloudResource",
            h.other_project,
            &[
                ("resourceIdentifier", arn),
                ("providerResourceId", arn),
                ("cloudProvider", "'aws'"),
                ("cloudResourceType", "'AWS::EC2::Instance'"),
                ("cloudAccountId", "'123456789012'"),
                ("cloudRegion", "'us-east-1'"),
            ],
        )
        .await?;
    let reply = h.post(&machine_of(their_host), &h.owner, json!({})).await?;
    assert_eq!(reply, (StatusCode::OK, json!({ "machine": null })));
    let reply = h.post(&host_of(their_vm), &h.owner, json!({})).await?;
    assert_eq!(reply, (StatusCode::OK, json!({ "host": null })));
    let (status, body) = h.post(&machine_of(host), &h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["machine"]["cloudResourceId"], vm.to_string(), "{body}");
    let (status, body) = h.post(&host_of(vm), &h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["host"]["hostId"], host.to_string(), "{body}");

    // A second host claiming the same machine (a cloned image) links nothing,
    // either way.
    h.record(
        "Host",
        h.project,
        &[
            &[("hostIdentifier", "'web-1-clone.internal'")][..],
            &ec2[..],
        ]
        .concat(),
    )
    .await?;
    let reply = h.post(&machine_of(host), &h.owner, json!({})).await?;
    assert_eq!(reply, (StatusCode::OK, json!({ "machine": null })));
    let reply = h.post(&host_of(vm), &h.owner, json!({})).await?;
    assert_eq!(reply, (StatusCode::OK, json!({ "host": null })));
    Ok(())
}
