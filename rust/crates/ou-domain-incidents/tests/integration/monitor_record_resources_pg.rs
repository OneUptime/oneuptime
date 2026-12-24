//! The incidents and alerts a monitor opens, created as the server creates them - its check
//! through the evaluator and `MonitorRecords`, with every hook an incident and an alert have -
//! on live PostgreSQL (#15422): each is linked to the host, the Kubernetes cluster, the Docker or
//! Podman host and the services the monitor's configuration names (Node's
//! `resolveResourceContextForMonitor`), and to every other kind of resource Node linked, so the
//! owner rules that inherit from them make their owners the record's owners and tell them. Setup
//! Health reads the same of the monitor, and says the same.

use async_trait::async_trait;
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::who_is_told::record_rules::InheritSource;
use ou_domain_incidents::who_is_told::resources::ResourcesRead;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_monitor::evaluator::{
    EvaluationError, MonitorStatusWriter, PgMonitorEvaluator, StatusChange, StatusWrite,
};
use ou_monitor::record_text::MonitorIdentity;
use ou_monitor::records::{
    criteria_of_steps, DependencySuppression, MonitorRecordResources, MonitorRecords, Opening,
    RecordKind,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "monitor-record-resources-secret";

async fn exec(pool: &PgPool, sql: &str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

/// The service every incident and alert is created through, with every hook the server
/// registers on them: the project's owner, label and privacy rules among them.
fn hooked_service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_encryption_secret(SECRET),
    )?;
    ou_domain_core::monitor_status_hooks::register_monitor_status_hooks(
        &mut hooks,
        Arc::new(LocalCacheBackend::new(1_000)),
        ou_model_hooks::DashboardUrl::new(false, "localhost"),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

/// A monitor's status, kept here: no criteria of these monitors changes it.
#[derive(Debug, Default)]
pub(super) struct Statuses {
    current: Mutex<Option<String>>,
}

#[async_trait]
impl MonitorStatusWriter for Statuses {
    async fn current_status(&self, _monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(self.current.lock().clone())
    }

    async fn last_status(&self, _monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(self.current.lock().clone())
    }

    async fn change_status(&self, change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        *self.current.lock() = Some(change.monitor_status_id);
        Ok(StatusWrite::Written)
    }
}

/// A project with an owner rule of each record kind that inherits the owners of every resource
/// a rule can inherit from and tells them, and what its monitors' records are created with.
struct Project {
    pool: PgPool,
    id: Uuid,
    team: Uuid,
    operational: Uuid,
    incident_severity: Uuid,
    alert_severity: Uuid,
    records: MonitorRecords,
    evaluator: PgMonitorEvaluator,
}

async fn project(pool: PgPool) -> TestResult<Project> {
    let (id, team, operational) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (incident_severity, alert_severity) = (Uuid::new_v4(), Uuid::new_v4());
    exec(
        &pool,
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', 'acme-' || $1::text, NOW(), NOW())"#,
        &[id],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Owners', 'owners-' || $1::text, NOW(), NOW())"#,
        &[team, id],
    )
    .await?;
    for (name, order, created, resolved) in
        [("Created", 1i16, true, false), ("Resolved", 2, false, true)]
    {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, FALSE, $7, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), Uuid::new_v4().simple()))
        .bind(order)
        .bind(created)
        .bind(resolved)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, '#ef4444', $4, $5, FALSE, $6, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(name)
        .bind(order)
        .bind(created)
        .bind(resolved)
        .execute(&pool)
        .await?;
    }
    for table in ["IncidentSeverity", "AlertSeverity"] {
        let severity = if table == "IncidentSeverity" {
            incident_severity
        } else {
            alert_severity
        };
        exec(
            &pool,
            &format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1, NOW(), NOW())"#
            ),
            &[severity, id],
        )
        .await?;
    }
    exec(
        &pool,
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Operational', 'operational-' || $1::text, '#22c55e', 1, TRUE, NOW(), NOW())"#,
        &[operational, id],
    )
    .await?;
    for table in ["IncidentOwnerRule", "AlertOwnerRule"] {
        exec(
            &pool,
            &format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "isEnabled", "notifyOwners",
                       "inheritOwnersFromHosts", "inheritOwnersFromKubernetesClusters",
                       "inheritOwnersFromDockerHosts", "inheritOwnersFromPodmanHosts",
                       "inheritOwnersFromServices", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, 'Resource owners', TRUE, TRUE, TRUE, TRUE, TRUE, TRUE, TRUE, NOW(), NOW())"#
            ),
            &[Uuid::new_v4(), id],
        )
        .await?;
    }
    let service = Arc::new(hooked_service(&pool)?);
    let records = MonitorRecords::new(pool.clone(), service, &EnvSource::new());
    let statuses = Arc::new(Statuses::default());
    *statuses.current.lock() = Some(operational.to_string());
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        statuses,
        records.clone(),
        Arc::new(LocalCacheBackend::new(1_000)),
    );
    Ok(Project {
        pool,
        id,
        team,
        operational,
        incident_severity,
        alert_severity,
        records,
        evaluator,
    })
}

impl Project {
    /// A member of the project, who can own what it has.
    async fn member(&self, name: &str) -> TestResult<Uuid> {
        let user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
        )
        .bind(user)
        .bind(format!("{}@acme.test", user.simple()))
        .bind(name)
        .bind(format!("user-{}", user.simple()))
        .execute(&self.pool)
        .await?;
        exec(
            &self.pool,
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
            &[Uuid::new_v4(), self.id, self.team, user],
        )
        .await?;
        Ok(user)
    }

    /// A resource of `table` in `project`, named `name`, with an identifier column when it has
    /// one.
    async fn resource_in(
        &self,
        project: Uuid,
        table: &str,
        name: &str,
        identifier: Option<(&str, &str)>,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let (column, placeholder) = match identifier {
            Some((column, _)) => (format!(r#", "{column}""#), ", $5"),
            None => (String::new(), ""),
        };
        let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt"{column})
               VALUES ($1, $2, $3, $4, 1, NOW(), NOW(){placeholder})"#
        )))
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("{}-{}", table.to_lowercase(), id.simple()));
        if let Some((_, value)) = identifier {
            query = query.bind(value);
        }
        query.execute(&self.pool).await?;
        Ok(id)
    }

    async fn resource(
        &self,
        table: &str,
        name: &str,
        identifier: Option<(&str, &str)>,
    ) -> TestResult<Uuid> {
        self.resource_in(self.id, table, name, identifier).await
    }

    /// `user` owns the resource, as its Owners tab writes it.
    async fn own(&self, table: &str, column: &str, resource: Uuid, user: Uuid) -> TestResult {
        exec(
            &self.pool,
            &format!(
                r#"INSERT INTO "{table}" ("_id", "projectId", "{column}", "userId", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#
            ),
            &[Uuid::new_v4(), self.id, resource, user],
        )
        .await
    }

    /// The steps of a monitor of one step holding `config`, whose one criteria opens an incident
    /// and an alert when `filter` is met.
    fn steps(&self, config: Value, filter: Value) -> Value {
        let mut step = config.as_object().cloned().unwrap_or_default();
        step.insert("id".to_string(), json!("s1"));
        step.insert(
            "monitorCriteria".to_string(),
            json!({
                "_type": "MonitorCriteria",
                "value": { "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "breached",
                        "name": "Breached",
                        "filterCondition": "All",
                        "changeMonitorStatus": false,
                        "createIncidents": true,
                        "createAlerts": true,
                        "incidents": [{
                            "id": "incident-1",
                            "title": "Something is wrong",
                            "description": "A filter was met.",
                            "incidentSeverityId": { "_type": "ObjectID", "value": self.incident_severity.to_string() }
                        }],
                        "alerts": [{
                            "id": "alert-1",
                            "title": "Something is wrong",
                            "description": "A filter was met.",
                            "alertSeverityId": { "_type": "ObjectID", "value": self.alert_severity.to_string() }
                        }],
                        "filters": [filter]
                    }
                }] }
            }),
        );
        json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }] }
        })
    }

    /// A monitor of `monitor_type` with these steps.
    async fn monitor(&self, name: &str, monitor_type: &str, steps: &Value) -> TestResult<Uuid> {
        let monitor = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, NOW(), NOW())"#,
        )
        .bind(monitor)
        .bind(self.id)
        .bind(name)
        .bind(format!("monitor-{}", monitor.simple()))
        .bind(monitor_type)
        .bind(self.operational)
        .bind(steps)
        .execute(&self.pool)
        .await?;
        Ok(monitor)
    }

    /// What one evaluation of the monitor's telemetry opens: its incidents and its alerts.
    async fn evaluate(&self, monitor: Uuid, response: Value) -> TestResult<(Uuid, Uuid)> {
        let evaluation = self
            .evaluator
            .evaluate_telemetry_response(monitor, Some("s1"), &response, Utc::now())
            .await?;
        assert_eq!(
            (
                evaluation.incidents_opened.len(),
                evaluation.alerts_opened.len()
            ),
            (1, 1),
            "{evaluation:?}"
        );
        Ok((evaluation.incidents_opened[0], evaluation.alerts_opened[0]))
    }

    /// The resources of `table` a record is linked to (`IncidentHost`, `AlertService`, ...).
    async fn linked(
        &self,
        table: &str,
        record_column: &str,
        column: &str,
        record: Uuid,
    ) -> TestResult<Vec<Uuid>> {
        let mut linked: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{column}" FROM "{table}" WHERE "{record_column}" = $1"#
        )))
        .bind(record)
        .fetch_all(&self.pool)
        .await?;
        linked.sort();
        Ok(linked)
    }

    /// The incident's or alert's resources of a kind: its join table's rows.
    async fn about(&self, kind: RecordKind, record: Uuid, resource: &str) -> TestResult<Vec<Uuid>> {
        let (prefix, record_column) = match kind {
            RecordKind::Incident => ("Incident", "incidentId"),
            RecordKind::Alert => ("Alert", "alertId"),
        };
        let column = format!("{}{}Id", resource[..1].to_lowercase(), &resource[1..]);
        self.linked(
            &format!("{prefix}{resource}"),
            record_column,
            &column,
            record,
        )
        .await
    }

    /// Who owns the incident or alert, and whether each is still to be told
    /// (`isOwnerNotified` false: the owner notification job tells them).
    async fn owners(&self, kind: RecordKind, record: Uuid) -> TestResult<Vec<(Uuid, bool)>> {
        let (table, column) = match kind {
            RecordKind::Incident => ("IncidentOwnerUser", "incidentId"),
            RecordKind::Alert => ("AlertOwnerUser", "alertId"),
        };
        let mut owners: Vec<(Uuid, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "userId", NOT COALESCE("isOwnerNotified", FALSE)
               FROM "{table}" WHERE "{column}" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(record)
        .fetch_all(&self.pool)
        .await?;
        owners.sort();
        Ok(owners)
    }

    /// What Setup Health reads a record of the monitor is about, of a kind a rule inherits from.
    async fn setup_health_says(
        &self,
        monitor: Uuid,
        monitor_type: &str,
        steps: &Value,
        source: InheritSource,
    ) -> Vec<Uuid> {
        let about = ResourcesRead::default()
            .of(
                &self.pool,
                self.id,
                &monitor.to_string(),
                monitor_type,
                Some(steps),
            )
            .await;
        let mut ids: Vec<Uuid> = about
            .ids(source)
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        ids.sort();
        ids
    }
}

/// A metric reading above the threshold of [`above_ninety`].
fn hot_metric() -> Value {
    json!({ "metricResult": [{ "data": [{ "value": 95.0 }] }] })
}

/// A metric criteria filter met by [`hot_metric`].
fn above_ninety() -> Value {
    json!({ "checkOn": "Metric Value", "filterType": "Greater Than", "value": 90 })
}

/// A metric view of one query, filtered by `attributes`.
fn metric_view(attributes: Value) -> Value {
    json!({
        "queryConfigs": [{
            "metricAliasData": { "metricVariable": "a" },
            "metricQueryData": { "filterData": { "metricName": "cpu", "attributes": attributes } }
        }],
        "formulaConfigs": []
    })
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}

#[tokio::test]
async fn an_incident_and_an_alert_of_a_host_monitor_are_about_its_host_and_tell_its_owners(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let hana = project.member("Hana Host").await?;
    let host = project
        .resource("Host", "Web", Some(("hostIdentifier", "web-01")))
        .await?;
    project.own("HostOwnerUser", "hostId", host, hana).await?;
    // Another project's host of that name is never this monitor's.
    let elsewhere = Uuid::new_v4();
    exec(
        &project.pool,
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Elsewhere', 'elsewhere-' || $1::text, NOW(), NOW())"#,
        &[elsewhere],
    )
    .await?;
    let other_host = project
        .resource_in(elsewhere, "Host", "Web", Some(("hostIdentifier", "web-01")))
        .await?;

    // The step names the host as a person typed it, in another case, ungrouped: no series says
    // which host it is.
    let steps = project.steps(
        json!({ "hostMonitor": {
            "hostIdentifier": "Web-01",
            "metricViewConfig": metric_view(json!({}))
        } }),
        above_ninety(),
    );
    let monitor = project.monitor("Web CPU", "Host", &steps).await?;
    let (incident, alert) = project.evaluate(monitor, hot_metric()).await?;

    for (kind, record) in [(RecordKind::Incident, incident), (RecordKind::Alert, alert)] {
        let hosts = project.about(kind, record, "Host").await?;
        assert_eq!(hosts, [host], "{kind:?}");
        assert!(!hosts.contains(&other_host));
        // The owner rule that inherits from hosts made Hana its owner, to be told.
        assert_eq!(
            project.owners(kind, record).await?,
            [(hana, true)],
            "{kind:?}"
        );
    }
    // Setup Health says the host's owners own it: the host the record is about.
    assert_eq!(
        project
            .setup_health_says(monitor, "Host", &steps, InheritSource::Hosts)
            .await,
        [host]
    );
    Ok(())
}

#[tokio::test]
async fn a_kubernetes_monitor_s_records_are_about_its_cluster_by_the_name_it_has_now() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let kai = project.member("Kai Kube").await?;
    let cluster = project
        .resource(
            "KubernetesCluster",
            "East",
            Some(("clusterIdentifier", "prod-east")),
        )
        .await?;
    project
        .own(
            "KubernetesClusterOwnerUser",
            "kubernetesClusterId",
            cluster,
            kai,
        )
        .await?;

    // Bound to the cluster when it was called prod-old: it is the cluster it watches now.
    let steps = project.steps(
        json!({ "kubernetesMonitor": {
            "clusterIdentifier": "prod-old",
            "resourceId": cluster.to_string(),
            "metricViewConfig": metric_view(json!({}))
        } }),
        above_ninety(),
    );
    let monitor = project.monitor("East pods", "Kubernetes", &steps).await?;
    let (incident, alert) = project.evaluate(monitor, hot_metric()).await?;

    for (kind, record) in [(RecordKind::Incident, incident), (RecordKind::Alert, alert)] {
        assert_eq!(
            project.about(kind, record, "KubernetesCluster").await?,
            [cluster],
            "{kind:?}"
        );
        assert_eq!(
            project.owners(kind, record).await?,
            [(kai, true)],
            "{kind:?}"
        );
    }
    assert_eq!(
        project
            .setup_health_says(
                monitor,
                "Kubernetes",
                &steps,
                InheritSource::KubernetesClusters
            )
            .await,
        [cluster]
    );
    Ok(())
}

#[tokio::test]
async fn a_docker_or_podman_monitor_s_records_are_about_its_container_host_never_a_host(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    // A Host and a container host of the same name: the agent stamps the container runtime's
    // host as `host.name` too.
    let hal = project.member("Hal Host").await?;
    let host = project
        .resource("Host", "Box", Some(("hostIdentifier", "box-01")))
        .await?;
    project.own("HostOwnerUser", "hostId", host, hal).await?;
    for (monitor_type, table, column, config, source) in [
        (
            "Docker",
            "DockerHost",
            "dockerHostId",
            "dockerMonitor",
            InheritSource::DockerHosts,
        ),
        (
            "Podman",
            "PodmanHost",
            "podmanHostId",
            "podmanMonitor",
            InheritSource::PodmanHosts,
        ),
    ] {
        let owner = project.member(&format!("{monitor_type} owner")).await?;
        let container_host = project
            .resource(table, "Box", Some(("hostIdentifier", "box-01")))
            .await?;
        project
            .own(&format!("{table}OwnerUser"), column, container_host, owner)
            .await?;
        let steps = project.steps(
            json!({ config: {
                "hostIdentifier": "box-01",
                "metricViewConfig": metric_view(json!({ "resource.host.name": "box-01" }))
            } }),
            above_ninety(),
        );
        let monitor = project
            .monitor(&format!("{monitor_type} box"), monitor_type, &steps)
            .await?;
        let (incident, alert) = project.evaluate(monitor, hot_metric()).await?;
        for (kind, record) in [(RecordKind::Incident, incident), (RecordKind::Alert, alert)] {
            assert_eq!(
                project.about(kind, record, table).await?,
                [container_host],
                "{monitor_type} {kind:?}"
            );
            assert!(
                project.about(kind, record, "Host").await?.is_empty(),
                "{monitor_type} {kind:?}"
            );
            assert_eq!(
                project.owners(kind, record).await?,
                [(owner, true)],
                "{monitor_type} {kind:?}"
            );
        }
        assert_eq!(
            project
                .setup_health_says(monitor, monitor_type, &steps, source)
                .await,
            [container_host]
        );
        assert!(project
            .setup_health_says(monitor, monitor_type, &steps, InheritSource::Hosts)
            .await
            .is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn a_logs_or_metrics_monitor_s_records_are_about_the_services_and_cluster_it_names(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let (sam, kai) = (
        project.member("Sam Service").await?,
        project.member("Kai Kube").await?,
    );
    let checkout = project.resource("Service", "checkout-api", None).await?;
    let payments = project.resource("Service", "payments-api", None).await?;
    project
        .own("ServiceOwnerUser", "serviceId", checkout, sam)
        .await?;
    let cluster = project
        .resource(
            "KubernetesCluster",
            "East",
            Some(("clusterIdentifier", "prod-east")),
        )
        .await?;
    project
        .own(
            "KubernetesClusterOwnerUser",
            "kubernetesClusterId",
            cluster,
            kai,
        )
        .await?;

    // A Logs monitor of one telemetry service, scoped to a cluster's logs by its filter.
    let steps = project.steps(
        json!({ "logMonitor": {
            "telemetryServiceIds": [{ "_type": "ObjectID", "value": checkout.to_string() }],
            "attributes": { "resource.k8s.cluster.name": "prod-east" },
            "lastXSecondsOfLogs": 60
        } }),
        json!({ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 }),
    );
    let monitor = project.monitor("Checkout errors", "Logs", &steps).await?;
    let (incident, alert) = project.evaluate(monitor, json!({ "logCount": 3 })).await?;
    for (kind, record) in [(RecordKind::Incident, incident), (RecordKind::Alert, alert)] {
        assert_eq!(
            project.about(kind, record, "Service").await?,
            [checkout],
            "{kind:?}"
        );
        assert_eq!(
            project.about(kind, record, "KubernetesCluster").await?,
            [cluster],
            "{kind:?}"
        );
        assert_eq!(
            project.owners(kind, record).await?,
            sorted(vec![sam, kai])
                .into_iter()
                .map(|owner| (owner, true))
                .collect::<Vec<_>>(),
            "{kind:?}"
        );
    }
    assert_eq!(
        project
            .setup_health_says(monitor, "Logs", &steps, InheritSource::Services)
            .await,
        [checkout]
    );

    // A metric monitor scoped to a service by its filter, the name in another case.
    let steps = project.steps(
        json!({ "metricMonitor": {
            "metricViewConfig": metric_view(json!({ "oneuptime.service.name": "PAYMENTS-API" }))
        } }),
        above_ninety(),
    );
    let monitor = project
        .monitor("Payments latency", "Metrics", &steps)
        .await?;
    let (incident, alert) = project.evaluate(monitor, hot_metric()).await?;
    for (kind, record) in [(RecordKind::Incident, incident), (RecordKind::Alert, alert)] {
        assert_eq!(
            project.about(kind, record, "Service").await?,
            [payments],
            "{kind:?}"
        );
        // Nobody owns that service: nobody is made an owner.
        assert!(project.owners(kind, record).await?.is_empty(), "{kind:?}");
    }
    assert_eq!(
        project
            .setup_health_says(monitor, "Metrics", &steps, InheritSource::Services)
            .await,
        [payments]
    );
    Ok(())
}

#[tokio::test]
async fn every_other_kind_a_monitor_names_is_linked_as_node_linked_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    for (monitor_type, config, field, table, column, name_column) in [
        (
            "Proxmox",
            "proxmoxMonitor",
            "clusterIdentifier",
            "ProxmoxCluster",
            "proxmoxClusterId",
            None,
        ),
        (
            "OpenStack",
            "openstackMonitor",
            "cloudIdentifier",
            "OpenStackCloud",
            "openStackCloudId",
            None,
        ),
        (
            "VMware",
            "vmwareMonitor",
            "vcenterIdentifier",
            "VMwareVCenter",
            "vmwareVCenterId",
            None,
        ),
        (
            "XCP-ng",
            "xcpNgMonitor",
            "poolIdentifier",
            "XcpNgPool",
            "xcpNgPoolId",
            Some("poolIdentifier"),
        ),
        (
            "Ceph",
            "cephMonitor",
            "clusterIdentifier",
            "CephCluster",
            "cephClusterId",
            None,
        ),
        (
            "Storage Array",
            "storageArrayMonitor",
            "arrayIdentifier",
            "StorageArray",
            "storageArrayId",
            None,
        ),
        (
            "Docker Swarm",
            "dockerSwarmMonitor",
            "clusterIdentifier",
            "DockerSwarmCluster",
            "dockerSwarmClusterId",
            None,
        ),
        (
            "IoT Device",
            "iotMonitor",
            "fleetIdentifier",
            "IoTFleet",
            "iotFleetId",
            None,
        ),
    ] {
        // Matched on its name, or an XCP-ng pool on its XAPI UUID, in any case.
        let resource = match name_column {
            Some(column) => {
                project
                    .resource(table, "Production", Some((column, "pool-0a1b")))
                    .await?
            }
            None => project.resource(table, "prod-a", None).await?,
        };
        let identifier = if name_column.is_some() {
            "POOL-0A1B"
        } else {
            "Prod-A"
        };
        let steps = project.steps(
            json!({ config: { field: identifier, "metricViewConfig": metric_view(json!({})) } }),
            above_ninety(),
        );
        let monitor = project.monitor(monitor_type, monitor_type, &steps).await?;
        let (incident, alert) = project.evaluate(monitor, hot_metric()).await?;
        assert_eq!(
            project
                .linked(&format!("Incident{table}"), "incidentId", column, incident)
                .await?,
            [resource],
            "{monitor_type}"
        );
        assert_eq!(
            project
                .linked(&format!("Alert{table}"), "alertId", column, alert)
                .await?,
            [resource],
            "{monitor_type}"
        );
    }

    // A database a metric query names by the endpoint it listens on, and a cloud resource its
    // event scope names.
    let database = Uuid::new_v4();
    exec(
        &project.pool,
        r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug", "databaseIdentifier", "dbSystem", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Orders', 'orders-' || $1::text, 'postgresql|orders-db.prod:5432', 'postgresql', NOW(), NOW())"#,
        &[database, project.id],
    )
    .await?;
    exec(
        &project.pool,
        r#"INSERT INTO "DatabaseServerEndpoint" ("_id", "version", "projectId", "databaseServerId", "endpoint", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'orders-db.prod:5432', NOW(), NOW())"#,
        &[Uuid::new_v4(), project.id, database],
    )
    .await?;
    let cloud = Uuid::new_v4();
    exec(
        &project.pool,
        r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "resourceIdentifier", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'orders-vm', 'orders-vm-' || $1::text, 'i-0abc', NOW(), NOW())"#,
        &[cloud, project.id],
    )
    .await?;
    let steps = project.steps(
        json!({ "metricMonitor": { "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "eventScope": { "cloudResourceId": cloud.to_string() },
                "metricQueryData": { "filterData": {
                    "metricName": "postgresql.backends",
                    "attributes": { "server.address": "Orders-DB.prod" }
                } }
            }],
            "formulaConfigs": []
        } } }),
        above_ninety(),
    );
    let monitor = project
        .monitor("Orders backends", "Metrics", &steps)
        .await?;
    let (incident, alert) = project.evaluate(monitor, hot_metric()).await?;
    for (kind, record) in [(RecordKind::Incident, incident), (RecordKind::Alert, alert)] {
        assert_eq!(
            project.about(kind, record, "DatabaseServer").await?,
            [database],
            "{kind:?}"
        );
        assert_eq!(
            project.about(kind, record, "CloudResource").await?,
            [cloud],
            "{kind:?}"
        );
    }
    Ok(())
}

/// A network device in the project.
async fn network_device(project: &Project, name: &str, monitor: Option<Uuid>) -> TestResult<Uuid> {
    let device = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "monitorId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, NOW(), NOW())"#,
    )
    .bind(device)
    .bind(project.id)
    .bind(name)
    .bind(format!("device-{}", device.simple()))
    .bind(format!("{name}.acme.test"))
    .bind(monitor)
    .execute(&project.pool)
    .await?;
    Ok(device)
}

/// What one met criteria of a monitor opens, created through `MonitorRecords` as the
/// evaluator creates it.
async fn open(
    project: &Project,
    kind: RecordKind,
    monitor: Uuid,
    monitor_type: &str,
    steps: &Value,
    resources: &MonitorRecordResources<'_>,
) -> TestResult<Vec<Uuid>> {
    let identity = MonitorIdentity {
        id: monitor.to_string(),
        name: Some("Core switch".to_string()),
        description: None,
        slug: None,
        monitor_type: monitor_type.to_string(),
    };
    let criteria: Vec<&Map<String, Value>> = criteria_of_steps(steps);
    let check = json!({ "monitorId": monitor.to_string(), "monitorStepId": "s1" });
    let opening = Opening {
        monitor: &identity,
        monitor_id: monitor,
        project_id: project.id,
        criteria: criteria.first().ok_or("a criteria")?,
        root_cause: "The device is down.",
        check: &check,
        resources,
    };
    Ok(project
        .records
        .open_for_criteria_with_evidence(
            kind,
            opening,
            &[],
            &DependencySuppression::default(),
            None,
            None,
            None,
            None,
        )
        .await)
}

#[tokio::test]
async fn a_monitor_s_records_are_about_the_network_devices_it_reports_on_and_owned_as_node_owns_them(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let (nora, otto) = (
        project.member("Nora Network").await?,
        project.member("Otto Other").await?,
    );

    // A Network Device monitor watches the device its step names, whose owners own its records.
    let watched = network_device(&project, "core-switch", None).await?;
    project
        .own("NetworkDeviceOwnerUser", "networkDeviceId", watched, nora)
        .await?;
    let steps = project.steps(
        json!({ "networkDeviceMonitor": { "networkDeviceId": watched.to_string().to_uppercase() } }),
        json!({ "checkOn": "SNMP Device Is Online", "filterType": "False" }),
    );
    let monitor = project
        .monitor("Core switch", "Network Device", &steps)
        .await?;
    let resources = MonitorRecordResources::for_evaluation(Some(&steps));
    for kind in [RecordKind::Incident, RecordKind::Alert] {
        let opened = open(
            &project,
            kind,
            monitor,
            "Network Device",
            &steps,
            &resources,
        )
        .await?;
        assert_eq!(opened.len(), 1, "{kind:?}");
        assert_eq!(
            project.about(kind, opened[0], "NetworkDevice").await?,
            [watched],
            "{kind:?}"
        );
        assert_eq!(
            project.owners(kind, opened[0]).await?,
            [(nora, true)],
            "{kind:?}"
        );
    }

    // A Ping monitor of a device - tied to it, made for another, and bound to a third - reports on
    // all three, and is owned by none of their owners: only a step's device is.
    let (tied, made_for) = (
        network_device(&project, "edge-router", None).await?,
        network_device(&project, "core-firewall", None).await?,
    );
    project
        .own("NetworkDeviceOwnerUser", "networkDeviceId", tied, otto)
        .await?;
    let ping_steps = project.steps(
        json!({}),
        json!({ "checkOn": "Is Online", "filterType": "False" }),
    );
    let ping = project.monitor("Edge ping", "Ping", &ping_steps).await?;
    exec(
        &project.pool,
        r#"UPDATE "Monitor" SET "networkDeviceId" = $2, "autoProvisionedNetworkDeviceId" = $3 WHERE "_id" = $1"#,
        &[ping, tied, made_for],
    )
    .await?;
    let bound = network_device(&project, "lab-switch", Some(ping)).await?;
    let resources = MonitorRecordResources::for_evaluation(Some(&ping_steps));
    let opened = open(
        &project,
        RecordKind::Incident,
        ping,
        "Ping",
        &ping_steps,
        &resources,
    )
    .await?;
    assert_eq!(opened.len(), 1);
    assert_eq!(
        project
            .about(RecordKind::Incident, opened[0], "NetworkDevice")
            .await?,
        sorted(vec![tied, made_for, bound])
    );
    assert!(project
        .owners(RecordKind::Incident, opened[0])
        .await?
        .is_empty());

    // What it was linked to by hand is what it is about too, and its owners are told.
    let hana = project.member("Hana Host").await?;
    let host = project
        .resource("Host", "Web", Some(("hostIdentifier", "web-01")))
        .await?;
    project.own("HostOwnerUser", "hostId", host, hana).await?;
    exec(
        &project.pool,
        r#"INSERT INTO "MonitorHost" ("monitorId", "hostId") VALUES ($1, $2)"#,
        &[ping, host],
    )
    .await?;
    let resources = MonitorRecordResources::for_evaluation(Some(&ping_steps));
    let opened = open(
        &project,
        RecordKind::Alert,
        ping,
        "Ping",
        &ping_steps,
        &resources,
    )
    .await?;
    assert_eq!(opened.len(), 1);
    assert_eq!(
        project.about(RecordKind::Alert, opened[0], "Host").await?,
        [host]
    );
    assert_eq!(
        project.owners(RecordKind::Alert, opened[0]).await?,
        [(hana, true)]
    );
    assert_eq!(
        project
            .setup_health_says(ping, "Ping", &ping_steps, InheritSource::Hosts)
            .await,
        [host]
    );
    Ok(())
}

// ------------------------------------------- the rules on an OpenStack project or domain (#15514)

impl Project {
    /// A row of the OpenStack cloud's inventory, in `RegionOne`.
    async fn open_stack_row(
        &self,
        cloud: Uuid,
        (kind, external_id, name): (&str, &str, &str),
        hypervisor: Option<&str>,
        (open_stack_project, facts): (Option<&str>, Value),
    ) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "OpenStackResource"
               ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
                "regionName", "hypervisorName", "openStackProjectId", "facts", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'RegionOne', $7, $8, $9, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.id)
        .bind(cloud)
        .bind(kind)
        .bind(external_id)
        .bind(name)
        .bind(hypervisor)
        .bind(open_stack_project)
        .bind(facts)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// An enabled rule of the cloud of `kind` (`Label`, `Owner`) named `name`, on `scope` (a
    /// Keystone project, a domain), made `minutes_ago`, which adds `added` - labels, or people
    /// and teams - and tells them as `notify` says.
    async fn open_stack_rule(
        &self,
        (kind, name, minutes_ago): (&str, &str, i32),
        (project, domain, cloud_name_pattern): (Option<&str>, Option<&str>, Option<&str>),
        added: &[(&str, Uuid)],
        notify: bool,
    ) -> TestResult {
        let rule = Uuid::new_v4();
        let notify_column = if kind == "Owner" {
            r#", "notifyOwners""#
        } else {
            ""
        };
        let notify_value = if kind == "Owner" { ", $8" } else { "" };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OpenStackCloud{kind}Rule" ("_id", "version", "projectId", "name",
                   "isEnabled", "openStackProjectId", "openStackDomainId",
                   "openStackCloudNamePattern", "createdAt", "updatedAt"{notify_column})
               VALUES ($1, 1, $2, $3, TRUE, $4, $5, $6, NOW() - make_interval(mins => $7),
                       NOW(){notify_value})"#
        )))
        .bind(rule)
        .bind(self.id)
        .bind(name)
        .bind(project)
        .bind(domain)
        .bind(cloud_name_pattern)
        .bind(minutes_ago)
        .bind(notify)
        .execute(&self.pool)
        .await?;
        for (column, id) in added {
            let (join, rule_column) = match (kind, *column) {
                ("Label", _) => (
                    "OpenStackCloudLabelRuleLabelToAdd",
                    "openStackCloudLabelRuleId",
                ),
                (_, "userId") => (
                    "OpenStackCloudOwnerRuleOwnerUser",
                    "openStackCloudOwnerRuleId",
                ),
                _ => (
                    "OpenStackCloudOwnerRuleOwnerTeam",
                    "openStackCloudOwnerRuleId",
                ),
            };
            exec(
                &self.pool,
                &format!(r#"INSERT INTO "{join}" ("{rule_column}", "{column}") VALUES ($1, $2)"#),
                &[rule, *id],
            )
            .await?;
        }
        Ok(())
    }

    /// What the record's feed says of the events of `event_type`.
    async fn said(
        &self,
        kind: RecordKind,
        record: Uuid,
        event_type: &str,
    ) -> TestResult<Vec<String>> {
        let (feed, column, type_column) = match kind {
            RecordKind::Incident => ("IncidentFeed", "incidentId", "incidentFeedEventType"),
            RecordKind::Alert => ("AlertFeed", "alertId", "alertFeedEventType"),
        };
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "feedInfoInMarkdown" FROM "{feed}"
               WHERE "{column}" = $1 AND "{type_column}" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt""#
        )))
        .bind(record)
        .bind(event_type)
        .fetch_all(&self.pool)
        .await?)
    }
}

#[tokio::test]
async fn the_rules_on_an_openstack_project_or_domain_add_to_what_a_monitor_opens_on_its_parts(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let ana = project.member("Ana").await?;
    // Zed was in a rule before he left the project.
    let zed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, 'zed@acme.test', 'Zed', $2, TRUE, NOW(), NOW())"#,
    )
    .bind(zed)
    .bind(format!("user-{}", zed.simple()))
    .execute(&project.pool)
    .await?;
    let ops = project.resource("Team", "Ops", None).await?;
    let (shop, elsewhere) = (Uuid::new_v4(), Uuid::new_v4());
    for (label, name) in [(shop, "Shop"), (elsewhere, "Elsewhere")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#6366f1', NOW(), NOW())"#,
        )
        .bind(label)
        .bind(project.id)
        .bind(name)
        .bind(format!("label-{}", label.simple()))
        .execute(&project.pool)
        .await?;
    }
    // The cloud east: a host where web (p1, of domain d1) runs an instance.
    let cloud = Uuid::new_v4();
    exec(
        &project.pool,
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "otelCollectorStatus", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'east', 'east-' || $1::text, 'connected', 1, NOW(), NOW())"#,
        &[cloud, project.id],
    )
    .await?;
    let none = (None, json!({}));
    project
        .open_stack_row(
            cloud,
            ("Hypervisor", "RegionOne/compute-1", "compute-1"),
            Some("compute-1"),
            none.clone(),
        )
        .await?;
    project
        .open_stack_row(
            cloud,
            ("Instance", "vm-1", "vm-1"),
            Some("compute-1"),
            (Some("p1"), json!({})),
        )
        .await?;
    project
        .open_stack_row(
            cloud,
            ("Project", "p1", "web"),
            None,
            (None, json!({ "domainId": "d1" })),
        )
        .await?;
    // The rules: on web, on its domain, on a project the host holds nothing of, on a cloud that
    // is not this one, and one that owns whole clouds.
    project
        .open_stack_rule(
            ("Label", "Shop labels", 5),
            (Some("p1"), None, None),
            &[("labelId", shop)],
            true,
        )
        .await?;
    project
        .open_stack_rule(
            ("Label", "Batch labels", 5),
            (Some("p2"), None, None),
            &[("labelId", elsewhere)],
            true,
        )
        .await?;
    project
        .open_stack_rule(
            ("Owner", "Engineering owners", 4),
            (None, Some("d1"), None),
            &[("userId", ana), ("teamId", ops)],
            true,
        )
        .await?;
    project
        .open_stack_rule(
            ("Owner", "Web quiet owners", 3),
            (Some("p1"), Some("d1"), None),
            &[("userId", zed)],
            false,
        )
        .await?;
    project
        .open_stack_rule(
            ("Owner", "West owners", 2),
            (None, Some("d1"), Some("^west$")),
            &[("userId", zed)],
            true,
        )
        .await?;
    project
        .open_stack_rule(
            ("Owner", "Cloud owners", 1),
            (None, None, None),
            &[("userId", zed)],
            true,
        )
        .await?;

    let steps = project.steps(json!({ "openStackMonitor": {} }), above_ninety());
    let monitor = project.monitor("Hypervisors", "OpenStack", &steps).await?;
    let identity = MonitorIdentity {
        id: monitor.to_string(),
        name: Some("Hypervisors".to_string()),
        description: None,
        slug: None,
        monitor_type: "OpenStack".to_string(),
    };
    let criteria: Vec<&Map<String, Value>> = criteria_of_steps(&steps);
    let check = json!({ "monitorId": monitor.to_string(), "monitorStepId": "s1" });
    let resources = MonitorRecordResources::for_evaluation(Some(&steps));
    let labels: Map<String, Value> = json!({
        "resource.openstack.cloud.name": "east",
        "openstack.region.name": "RegionOne",
        "hostname": "compute-1",
    })
    .as_object()
    .cloned()
    .unwrap_or_default();

    for (kind, noun) in [
        (RecordKind::Incident, "incident"),
        (RecordKind::Alert, "alert"),
    ] {
        let opening = Opening {
            monitor: &identity,
            monitor_id: monitor,
            project_id: project.id,
            criteria: criteria.first().ok_or("a criteria")?,
            root_cause: "compute-1 stopped reporting",
            check: &check,
            resources: &resources,
        };
        let opened = project
            .records
            .open_for_criteria_with_series(
                kind,
                opening,
                &[],
                &DependencySuppression::default(),
                Some("compute-1"),
                Some(&labels),
                None,
            )
            .await;
        let record = *opened.first().ok_or("the monitor opens its record")?;

        // Web's label, on it as it was created; nothing of the project the host does not hold.
        assert_eq!(
            project.about(kind, record, "Label").await?,
            [shop],
            "{kind:?}"
        );
        // The domain's owners, told; Zed, who left, not added; nobody of the rules that do not
        // reach web, or own the cloud.
        assert_eq!(
            project.owners(kind, record).await?,
            [(ana, true)],
            "{kind:?}"
        );
        let (team_table, column) = match kind {
            RecordKind::Incident => ("IncidentOwnerTeam", "incidentId"),
            RecordKind::Alert => ("AlertOwnerTeam", "alertId"),
        };
        assert_eq!(
            project.linked(team_table, column, "teamId", record).await?,
            [ops],
            "{kind:?}"
        );
        // And the feed says which rules did it, and which of it is each rule's own.
        assert_eq!(
            project.said(kind, record, "LabelRuleExecuted").await?,
            [format!(
                "🏷️ **OpenStack Label Rule executed:** **Shop labels**\n\nAdded the following label to the {noun}:\n- Shop"
            )],
            "{kind:?}"
        );
        assert_eq!(
            project.said(kind, record, "OwnerRuleExecuted").await?,
            [format!(
                "🛡️ **OpenStack Owner Rules executed:** **Web quiet owners**, **Engineering owners**\n\nAssigned the following owners to the {noun}:\n- 👤 Ana\n- 👥 Ops\n\nDid not assign the following owner to the {noun}:\n- 👤 Zed, who is not a member of this project\n\nWhich of this is each rule's own:\n- Web quiet owners: web, 1 instance\n- Engineering owners: web, 1 instance"
            )],
            "{kind:?}"
        );
    }
    Ok(())
}

/// A monitor pages by itself for a record whose on-call policies nothing started: not for an
/// alert whose grouping rule pages for its episode instead (#16916).
#[tokio::test]
async fn a_monitor_does_not_page_for_an_alert_its_rule_keeps_quiet() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let policy = Uuid::new_v4();
    exec(
        &project.pool,
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Checkout team', 'checkout-team', NOW(), NOW())"#,
        &[policy, project.id],
    )
    .await?;
    exec(
        &project.pool,
        r#"INSERT INTO "AlertGroupingRule" ("_id", "version", "projectId", "name", "priority", "isEnabled",
               "suppressAlertNotifications", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Checkout storm', 1, TRUE, TRUE, NOW(), NOW())"#,
        &[Uuid::new_v4(), project.id],
    )
    .await?;
    let mut steps = project.steps(
        json!({ "hostMonitor": {
            "hostIdentifier": "web-01",
            "metricViewConfig": metric_view(json!({}))
        } }),
        above_ninety(),
    );
    let step = &mut steps["value"]["monitorStepsInstanceArray"][0]["value"];
    let criteria =
        &mut step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"];
    for records in ["incidents", "alerts"] {
        criteria[records][0]["onCallPolicyIds"] =
            json!([{ "_type": "ObjectID", "value": policy.to_string() }]);
    }
    let monitor = project.monitor("Checkout", "Host", &steps).await?;
    let (incident, alert) = project.evaluate(monitor, hot_metric()).await?;

    for (column, record, runs) in [
        ("triggeredByIncidentId", incident, 1i64),
        ("triggeredByAlertId", alert, 0),
    ] {
        let ran: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "{column}" = $1"#
        )))
        .bind(record)
        .fetch_one(&project.pool)
        .await?;
        assert_eq!(ran, runs, "{column}");
    }
    Ok(())
}
