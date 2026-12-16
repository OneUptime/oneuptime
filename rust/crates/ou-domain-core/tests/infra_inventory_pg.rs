//! The inventories of clusters, vCenters, pools and fleets on the test
//! Postgres (#14440, #14411): each summary counts the rows of its record's
//! inventory with the keys the Dashboard reads, only for a record of the
//! caller's project that they may read; a Proxmox node that stopped reporting
//! is removed and no other; a host's collection is tried again by writing
//! what Node wrote, for whoever may change the host.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// A project with an owner, a viewer (who may read but not change) and a
/// member whose one permission reads none of these records, and another
/// project.
struct Harness {
    pool: PgPool,
    app: Router,
    project: Uuid,
    other_project: Uuid,
    owner: String,
    viewer: String,
    stranger: String,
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
        for permission in ["ProjectOwner", "Viewer", "ReadIncident"] {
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
        let stranger = tokens.pop().ok_or("no stranger")?;
        let viewer = tokens.pop().ok_or("no viewer")?;
        let owner = tokens.pop().ok_or("no owner")?;
        let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
        let state = CoreDomainState::with_refusing_providers(
            CoreDomainConfig::default(),
            Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
            store,
            Arc::new(LocalCacheBackend::new(1024)),
            &EnvSource::new(),
        );
        Ok(Self {
            pool,
            app: build_router(Arc::new(state)),
            project,
            other_project,
            owner,
            viewer,
            stranger,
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
    /// list of `(column, SQL value)`.
    async fn rows(&self, table: &str, fk: &str, owner: Uuid, rows: &[&[(&str, &str)]]) -> Res<()> {
        for row in rows {
            let mut columns = vec![
                "version".to_string(),
                r#""projectId""#.to_string(),
                format!(r#""{fk}""#),
                r#""lastSeenAt""#.to_string(),
            ];
            let mut values = vec![
                "1".to_string(),
                "$1".to_string(),
                "$2".to_string(),
                "NOW()".to_string(),
            ];
            for (column, value) in row.iter() {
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
    ];
    for (prefix, id, summary) in expected {
        let uri = format!("/api/{prefix}/inventory-summary/{id}");
        for token in [&h.owner, &h.viewer] {
            let (status, body) = h.post(&uri, token, json!({})).await?;
            assert_eq!(status, StatusCode::OK, "{prefix}: {body}");
            assert_eq!(body, summary, "{prefix}");
        }
        let (status, body) = h.post(&uri, &h.stranger, json!({})).await?;
        assert_refused_reading(status, &body);
    }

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
async fn a_clusters_findings_parts_and_compliance_say_they_are_not_served() -> TestResult {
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
    for (view, body, message) in [
        (
            "needs-attention",
            json!({}),
            "Reading what needs attention in a Kubernetes cluster is not served by this OneUptime server yet.",
        ),
        (
            "part",
            part.clone(),
            "Reading a Kubernetes object with its pods and findings is not served by this OneUptime server yet.",
        ),
        (
            "compliance",
            json!({}),
            "Scoring a Kubernetes cluster's compliance is not served by this OneUptime server yet.",
        ),
    ] {
        let (status, reply) = h
            .post(&format!("/api/kubernetes-resource/{view}/{cluster}"), &h.viewer, body.clone())
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{view}: {reply}");
        assert_eq!(reply["message"], message, "{view}");
        let (status, reply) = h
            .post(&format!("/api/kubernetes-resource/{view}/{elsewhere}"), &h.owner, body)
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{view}: {reply}");
        assert_eq!(reply["message"], "Kubernetes Cluster not found", "{view}");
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
    let collected = |probe: Uuid| {
        vec![
            ("hostIdentifier", format!("'db-{probe}'")),
            ("collectorFailedConfigHash", "'abc123'".to_string()),
            ("collectionMethod", "'Probe'".to_string()),
            ("collectionProbeId", format!("'{probe}'")),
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

    // A host whose probe is another project's: what the caller may write is
    // written (its error cleared, due now), never a retry through that probe.
    let (status, reply) = h
        .post(
            &format!("/api/host/{host_with_their_probe}/retry-probe-collection"),
            &h.owner,
            json!({}),
        )
        .await?;
    assert_eq!((status, reply), (StatusCode::OK, json!({})));
    assert_eq!(
        state(host_with_their_probe).await?,
        json!({
            "hash": "abc123",
            "status": "Error",
            "code": null,
            "message": null,
            "due": true,
            "unclaimed": false,
            "unclaimedBy": false,
            "settingsVersion": 3,
        })
    );
    Ok(())
}
