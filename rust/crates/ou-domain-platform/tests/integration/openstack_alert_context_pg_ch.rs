//! Live PostgreSQL + ClickHouse integration tests for OpenStack alert & incident context (#15543):
//!
//! 1. Monitor opening an Alert and Incident on a hypervisor (`openstack_nova_vcpus_used`) writes
//!    the full `OpenStackAlertContext.toMarkdown` under `OPENSTACK_REACH_HEADING`:
//!    - project-by-project blast radius with `OpenStack project \`...\`` & `OpenStack domain \`...\`` markers,
//!    - Magnum clusters with a server on the host,
//!    - instances,
//!    - cross-product reach (`Host ...: this machine`, guest host, Kubernetes cluster/node, Service),
//!    - busiest instances ranked from ClickHouse `MetricItemV3`,
//!    - AND `AlertOwnerRule` / `IncidentOwnerRule` matching `OpenStack project \`...\`` in `description`
//!      assign the matching owner!
//! 2. Stopped `nova-compute` with RabbitMQ down (`ControlPlane`) leads with `**Probably caused by:**`
//!    before `**What this affects:**`.
//! 3. Region-wide API monitors (`openstack_nova_up` -> region; `openstack_identity_up` -> whole cloud)
//!    read Postgres JSONB `_type`/`value` `monitorSteps` and format the region/cloud headings.
//! 4. Check monitors (`openstack_check_lifecycle_phase_success`) read `OpenStackCloudCheck.lifecycleRecords`
//!    and safely escape untrusted Markdown in fault messages.
//! 5. Status page reads (`POST /api/status-page/incidents/:id`, `POST /api/status-page/overview/:id`,
//!    `PgPlatformStore::get_status_page_content`) AND status page subscriber emails
//!    (`Incident:SendNotificationToSubscribers`) show the description without the parts that the server
//!    added for the team, so host and tenant names never leak outside it.
use crate::common;
use crate::common::{send, TestResult};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::monitor_status_hooks::register_monitor_status_hooks;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_markdown::OPENSTACK_REACH_HEADING;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_monitor::evaluator::{
    EvaluationError, MonitorStatusWriter, PgMonitorEvaluator, StatusChange, StatusWrite,
};
use ou_monitor::records::MonitorRecords;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_telemetry::correlation::{entity_key, EntityType};
use ou_testkit::or_skip;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::status_page_subscribers::{
    run_subscriber_notification_job, SubscriberNotificationJobKind,
};
use ou_workers::executors::support::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

const SECRET: &str = "openstack-alert-context-test-secret";

#[derive(Debug, Default)]
struct Statuses {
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

#[derive(Debug, Default)]
struct RecordingMailTransport {
    sent: Arc<TokioMutex<Vec<EmailMessage>>>,
}

#[async_trait]
impl MailTransport for RecordingMailTransport {
    fn provider_name(&self) -> &'static str {
        "recording-test"
    }

    async fn send_mail(&self, msg: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.lock().await.push(msg.clone());
        Ok(Some("mock-msg-id".to_string()))
    }
}

#[derive(Debug)]
struct RecordingMailTransports {
    sent: Arc<TokioMutex<Vec<EmailMessage>>>,
}

#[async_trait]
impl MailTransports for RecordingMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(RecordingMailTransport {
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(RecordingMailTransport {
            sent: Arc::clone(&self.sent),
        })
    }
}

struct Harness {
    pool: PgPool,
    service: Arc<PgService>,
    project_id: Uuid,
    cloud_id: Uuid,
    operational: Uuid,
    incident_severity: Uuid,
    alert_severity: Uuid,
    owner_user: Uuid,
    evaluator: PgMonitorEvaluator,
}

async fn setup_harness_on(
    pool: PgPool,
    clickhouse: Option<ClickHouseClient>,
) -> TestResult<Harness> {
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
    register_monitor_status_hooks(
        &mut hooks,
        Arc::new(LocalCacheBackend::new(1_000)),
        ou_model_hooks::DashboardUrl::new(false, "localhost"),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));

    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let owner_user = Uuid::new_v4();
    let operational = Uuid::new_v4();
    let incident_severity = Uuid::new_v4();
    let alert_severity = Uuid::new_v4();
    let cloud_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'OpenStack Cloud Ops', $2)"#,
    )
    .bind(project_id)
    .bind(format!("os-ops-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Payments SRE', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("team-{}", team_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified")
           VALUES ($1, 1, $2, 'Payments Owner', $3, TRUE)"#,
    )
    .bind(owner_user)
    .bind(format!("owner-{}@acme.test", owner_user.simple()))
    .bind(format!("user-{}", owner_user.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(owner_user)
    .execute(&pool)
    .await?;

    for (name, order, created, resolved) in
        [("Created", 1i16, true, false), ("Resolved", 2, false, true)]
    {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, FALSE, $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}-{}", name.to_lowercase(), Uuid::new_v4().simple()))
        .bind(order)
        .bind(created)
        .bind(resolved)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ef4444', $4, $5, FALSE, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(order)
        .bind(created)
        .bind(resolved)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev 1', $3, '#dc2626', 1)"#,
    )
    .bind(incident_severity)
    .bind(project_id)
    .bind(format!("sev-{}", incident_severity.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#dc2626', 1)"#,
    )
    .bind(alert_severity)
    .bind(project_id)
    .bind(format!("asev-{}", alert_severity.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', $3, '#22c55e', 1, TRUE)"#,
    )
    .bind(operational)
    .bind(project_id)
    .bind(format!("op-{}", operational.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "otelCollectorStatus", "version")
           VALUES ($1, $2, 'east-cloud', $3, 'connected', 1)"#,
    )
    .bind(cloud_id)
    .bind(project_id)
    .bind(format!("cloud-{}", cloud_id.simple()))
    .execute(&pool)
    .await?;

    // Owner rules matching the exact `OpenStack project `p1`` marker in descriptions!
    let incident_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRule"
           ("_id", "version", "projectId", "name", "isEnabled", "notifyOwners", "incidentDescriptionPattern")
           VALUES ($1, 1, $2, 'Payments OpenStack Project', TRUE, TRUE, 'OpenStack project `p1`')"#,
    )
    .bind(incident_rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRuleOwnerUser" ("incidentOwnerRuleId", "userId")
           VALUES ($1, $2)"#,
    )
    .bind(incident_rule_id)
    .bind(owner_user)
    .execute(&pool)
    .await?;

    let alert_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertOwnerRule"
           ("_id", "version", "projectId", "name", "isEnabled", "notifyOwners", "alertDescriptionPattern")
           VALUES ($1, 1, $2, 'Payments OpenStack Project', TRUE, TRUE, 'OpenStack project `p1`')"#,
    )
    .bind(alert_rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOwnerRuleOwnerUser" ("alertOwnerRuleId", "userId")
           VALUES ($1, $2)"#,
    )
    .bind(alert_rule_id)
    .bind(owner_user)
    .execute(&pool)
    .await?;

    let records = MonitorRecords::new(pool.clone(), Arc::clone(&service), &EnvSource::new());
    let statuses = Arc::new(Statuses::default());
    *statuses.current.lock() = Some(operational.to_string());
    let mut evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        statuses,
        records,
        Arc::new(LocalCacheBackend::new(1_000)),
    );
    if let Some(ch) = clickhouse {
        evaluator = evaluator.with_clickhouse(ch);
    }

    Ok(Harness {
        pool,
        service,
        project_id,
        cloud_id,
        operational,
        incident_severity,
        alert_severity,
        owner_user,
        evaluator,
    })
}

#[allow(clippy::too_many_arguments)]
async fn seed_openstack_resource(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    kind: &str,
    external_id: &str,
    name: &str,
    region: &str,
    hypervisor: Option<&str>,
    os_project_id: Option<&str>,
    status: Option<&str>,
    facts: Value,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "OpenStackResource"
           ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
            "regionName", "hypervisorName", "openStackProjectId", "status", "facts", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cloud_id)
    .bind(kind)
    .bind(external_id)
    .bind(name)
    .bind(region)
    .bind(hypervisor)
    .bind(os_project_id)
    .bind(status)
    .bind(facts)
    .execute(pool)
    .await?;
    Ok(())
}

/// Builds a real Postgres JSONB `MonitorSteps` (`_type` / `value`) for an OpenStack monitor.
fn openstack_monitor_steps(
    cloud_name: &str,
    metric_name: &str,
    incident_severity: Uuid,
    alert_severity: Uuid,
    description: &str,
) -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "s1",
                    "openstackMonitor": {
                        "cloudIdentifier": cloud_name,
                        "metricViewConfig": {
                            "queryConfigs": [{
                                "metricAliasData": { "metricVariable": "a" },
                                "metricQueryData": {
                                    "filterData": {
                                        "metricName": metric_name,
                                    }
                                }
                            }]
                        }
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "breached",
                                    "name": "Breached",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": false,
                                    "createIncidents": true,
                                    "createAlerts": true,
                                    "incidents": [{
                                        "id": "inc-tpl-1",
                                        "title": "OpenStack part issue",
                                        "description": description,
                                        "showIncidentOnStatusPage": true,
                                        "incidentSeverityId": { "_type": "ObjectID", "value": incident_severity.to_string() }
                                    }],
                                    "alerts": [{
                                        "id": "alert-tpl-1",
                                        "title": "OpenStack part alert",
                                        "description": description,
                                        "alertSeverityId": { "_type": "ObjectID", "value": alert_severity.to_string() }
                                    }],
                                    "filters": [{
                                        "checkOn": "Metric Value",
                                        "filterType": "Greater Than",
                                        "value": 0,
                                        "metricMonitorOptions": { "metricAlias": "a", "metricAggregationType": "Avg" }
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    })
}

async fn insert_monitor(h: &Harness, name: &str, steps: &Value) -> TestResult<Uuid> {
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor"
           ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, $3, $4, 'OpenStack', $5, $6)"#,
    )
    .bind(monitor_id)
    .bind(h.project_id)
    .bind(name)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(h.operational)
    .bind(steps)
    .execute(&h.pool)
    .await?;
    Ok(monitor_id)
}

fn telemetry_response_with_series(series_labels: Value) -> Value {
    json!({
        "metricResult": [{ "alias": "a", "data": [{ "value": 95.0 }] }],
        "seriesBreakdown": [{
            "fingerprint": "fp-series-1",
            "labels": series_labels,
            "metricResult": [{ "alias": "a", "data": [{ "value": 95.0 }] }]
        }]
    })
}

fn metric_row(
    project_id: Uuid,
    name: &str,
    value: f64,
    attributes: Value,
    at: DateTime<Utc>,
) -> Value {
    let keys: Vec<String> = attributes
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": "",
        "primaryEntityType": "OpenStackCloud",
        "name": name,
        "metricPointType": "Gauge",
        "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "timeUnixNano": u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "attributes": attributes,
        "attributeKeys": keys,
        "value": value,
        "retentionDate": (at + Duration::days(30)).format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

async fn insert_ch_metrics(clickhouse: &ClickHouseClient, rows: &[Value]) -> TestResult {
    let body = rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", body.as_bytes())
        .await?;
    Ok(())
}

#[tokio::test]
async fn hypervisor_monitor_writes_full_context_matches_owner_rules_and_hides_from_status_pages(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch_guard, ch) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let h = setup_harness_on(pool, Some(ch.clone())).await?;

    // OpenStack inventory: 1 hypervisor, 2 projects, 4 instances (1 Magnum worker, 1 K8s node,
    // 1 guest host running a service, 1 CPU burner), 1 Heat stack, 1 Magnum cluster.
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "Hypervisor",
        "RegionOne/compute-1",
        "compute-1",
        "RegionOne",
        Some("compute-1"),
        None,
        Some("up"),
        json!({}),
    )
    .await?;
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "Project",
        "p1",
        "ou-payments",
        "RegionOne",
        None,
        None,
        None,
        json!({ "domainId": "default" }),
    )
    .await?;
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "Project",
        "p2",
        "ou-research",
        "RegionOne",
        None,
        None,
        None,
        json!({}),
    )
    .await?;

    let burner_id = "11111111-1111-4111-8111-111111111111";
    let web_id = "22222222-2222-4222-8222-222222222222";
    let k8s_vm_id = "33333333-3333-4333-8333-333333333333";
    let magnum_vm_id = "44444444-4444-4444-8444-444444444444";

    for (ext_id, name, os_proj, facts) in [
        (burner_id, "burner", "p1", json!({})),
        (web_id, "web-1", "p1", json!({})),
        (k8s_vm_id, "k8s-node-vm", "p2", json!({})),
        (magnum_vm_id, "prod-k8s-stack-node-0", "p2", json!({})),
    ] {
        seed_openstack_resource(
            &h.pool,
            h.project_id,
            h.cloud_id,
            "Instance",
            ext_id,
            name,
            "RegionOne",
            Some("compute-1"),
            Some(os_proj),
            Some("ACTIVE"),
            facts,
        )
        .await?;
    }

    // Heat stack & Magnum cluster owning magnum_vm_id.
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "Stack",
        "stack-1",
        "prod-k8s-stack",
        "RegionOne",
        None,
        Some("p2"),
        Some("CREATE_COMPLETE"),
        json!({}),
    )
    .await?;
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "ContainerCluster",
        "cluster-1",
        "prod-magnum",
        "RegionOne",
        None,
        Some("p2"),
        Some("CREATE_COMPLETE"),
        json!({ "stackId": "stack-1" }),
    )
    .await?;

    // Cross-product reach: hypervisor Host, guest Host (matching web_id), Kubernetes cluster+node
    // (matching k8s_vm_id), and a Service hosted-on the guest Host!
    let hv_host_id = Uuid::new_v4();
    let guest_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "openStackCloudId")
           VALUES ($1, 1, $2, 'compute-1', 'compute-1', 'compute-1', $3)"#,
    )
    .bind(hv_host_id)
    .bind(h.project_id)
    .bind(h.cloud_id)
    .execute(&h.pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostId", "openStackCloudId")
           VALUES ($1, 1, $2, 'web-guest', 'web-guest', 'web-guest.internal', $3, $4)"#,
    )
    .bind(guest_host_id)
    .bind(h.project_id)
    .bind(web_id)
    .bind(h.cloud_id)
    .execute(&h.pool)
    .await?;

    let k8s_cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'prod-k8s', 'prod-k8s', 'prod-k8s')"#,
    )
    .bind(k8s_cluster_id)
    .bind(h.project_id)
    .execute(&h.pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "KubernetesResource"
           ("_id", "version", "projectId", "kubernetesClusterId", "kind", "namespaceKey", "name", "spec", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'Node', '', 'k8s-node-1', $4, NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(h.project_id)
    .bind(k8s_cluster_id)
    .bind(json!({ "providerID": format!("openstack:///{k8s_vm_id}") }))
    .execute(&h.pool)
    .await?;

    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout-api', 'checkout-api')"#,
    )
    .bind(service_id)
    .bind(h.project_id)
    .execute(&h.pool)
    .await?;

    let guest_host_key = {
        let mut attrs = BTreeMap::new();
        attrs.insert("host.name".to_string(), "web-guest.internal".to_string());
        entity_key(&h.project_id.to_string(), EntityType::Host, &attrs)
    };
    let svc_key = {
        let mut attrs = BTreeMap::new();
        attrs.insert("service.name".to_string(), "checkout-api".to_string());
        entity_key(&h.project_id.to_string(), EntityType::Service, &attrs)
    };
    sqlx::query(
        r#"INSERT INTO "InventoryItem"
           ("_id", "version", "projectId", "entityType", "entityKey", "displayName",
            "identifyingAttributes", "resourceType", "resourceId", "lastSeenAt")
           VALUES ($1, 1, $2, 'service', $3, 'checkout-api', $4, 'Service', $5, NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(h.project_id)
    .bind(&svc_key)
    .bind(json!({ "service.name": "checkout-api" }))
    .bind(service_id)
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "InventoryItemRelationship"
           ("_id", "version", "projectId", "fromEntityKey", "toEntityKey", "relationshipType", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, 'hosted-on', NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(h.project_id)
    .bind(&svc_key)
    .bind(&guest_host_key)
    .execute(&h.pool)
    .await?;

    // ClickHouse MetricItemV3 rows for busiest instances on compute-1.
    let now = Utc::now();
    insert_ch_metrics(
        &ch,
        &[
            metric_row(
                h.project_id,
                "openstack.instance.cpu.usage",
                3.91,
                json!({
                    "resource.openstack.cloud.name": "east-cloud",
                    "hostname": "compute-1",
                    "openstack.instance.id": burner_id,
                }),
                now - Duration::minutes(2),
            ),
            metric_row(
                h.project_id,
                "openstack.instance.cpu.contention",
                22.4,
                json!({
                    "resource.openstack.cloud.name": "east-cloud",
                    "hostname": "compute-1",
                    "openstack.instance.id": burner_id,
                }),
                now - Duration::minutes(2),
            ),
            metric_row(
                h.project_id,
                "openstack.instance.cpu.usage",
                0.42,
                json!({
                    "resource.openstack.cloud.name": "east-cloud",
                    "hostname": "compute-1",
                    "openstack.instance.id": web_id,
                }),
                now - Duration::minutes(2),
            ),
        ],
    )
    .await?;

    // Evaluate a hypervisor usage monitor (`openstack.hypervisor.instances.cpu.utilization`).
    let steps = openstack_monitor_steps(
        "east-cloud",
        "openstack.hypervisor.instances.cpu.utilization",
        h.incident_severity,
        h.alert_severity,
        "Hypervisor CPU is high.",
    );
    let monitor_id = insert_monitor(&h, "Hypervisor vCPUs", &steps).await?;
    let response = telemetry_response_with_series(json!({
        "resource.openstack.cloud.name": "east-cloud",
        "openstack.region.name": "RegionOne",
        "hostname": "compute-1",
    }));
    let eval = h
        .evaluator
        .evaluate_telemetry_response(monitor_id, Some("s1"), &response, now)
        .await?;
    assert_eq!(eval.incidents_opened.len(), 1, "{eval:?}");
    assert_eq!(eval.alerts_opened.len(), 1, "{eval:?}");
    let incident_id = eval.incidents_opened[0];
    let alert_id = eval.alerts_opened[0];

    let incident_desc: String =
        sqlx::query_scalar(r#"SELECT "description" FROM "Incident" WHERE "_id" = $1"#)
            .bind(incident_id)
            .fetch_one(&h.pool)
            .await?;
    let alert_desc: String =
        sqlx::query_scalar(r#"SELECT "description" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_id)
            .fetch_one(&h.pool)
            .await?;

    for desc in [&incident_desc, &alert_desc] {
        let which = "Hypervisor CPU is high.\n\n**Affected resource**\n- **Host:** `compute-1`\n";
        assert!(desc.starts_with(which), "{desc}");
        assert!(desc.contains(OPENSTACK_REACH_HEADING), "{desc}");
        assert!(
            desc.contains("**What this affects:** 4 instances in 2 projects."),
            "{desc}"
        );
        assert!(
            desc.contains(
                "ou-payments: 2 instances (OpenStack project `p1`, OpenStack domain `default`)"
            ),
            "{desc}"
        );
        assert!(
            desc.contains("ou-research: 2 instances (OpenStack project `p2`)"),
            "{desc}"
        );
        assert!(
            desc.contains("**Kubernetes clusters with a server on it:** prod-magnum."),
            "{desc}"
        );
        assert!(desc.contains("**Instances:**"), "{desc}");
        assert!(desc.contains("burner"), "{desc}");
        assert!(desc.contains("web-1"), "{desc}");
        assert!(desc.contains("**Beyond the cloud:**"), "{desc}");
        assert!(desc.contains("Host compute-1: this machine"), "{desc}");
        assert!(desc.contains("Host web-guest"), "{desc}");
        assert!(
            desc.contains("Kubernetes cluster prod-k8s: 1 node"),
            "{desc}"
        );
        assert!(
            desc.contains("Kubernetes node k8s-node-1 in prod-k8s"),
            "{desc}"
        );
        assert!(desc.contains("Service checkout-api"), "{desc}");
        assert!(desc.contains("**Using the most of it:**"), "{desc}");
        assert!(
            desc.contains(&format!(
                "burner: 3.9 CPU threads, waiting 22% of its time (OpenStack instance `{burner_id}`)"
            )),
            "{desc}"
        );
        // burner (3.9 cores) must come before web-1 (0.4 cores).
        let burner_pos = desc.find("burner: 3.9 CPU threads");
        let web_pos = desc.find("web-1: 0.4 CPU threads");
        assert!(
            burner_pos < web_pos,
            "burner should rank before web-1:\n{desc}"
        );
    }

    // Owner rules matching `OpenStack project `p1`` in description MUST have matched both!
    let inc_owners: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "IncidentOwnerUser" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .fetch_all(&h.pool)
    .await?;
    assert!(
        inc_owners.contains(&h.owner_user),
        "IncidentOwnerRule matching OpenStack project marker should assign owner: {inc_owners:?}"
    );
    let alert_owners: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "AlertOwnerUser" WHERE "alertId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .fetch_all(&h.pool)
    .await?;
    assert!(
        alert_owners.contains(&h.owner_user),
        "AlertOwnerRule matching OpenStack project marker should assign owner: {alert_owners:?}"
    );

    // Privacy check: publish this monitor on a public StatusPage and verify BOTH public status
    // page reads AND subscriber notification emails strip every part that the server added:
    // the resource, the first commands, and what the failure reaches with every tenant's name!
    let status_page_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage"
           ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage",
            "showIncidentsOnStatusPage", "enableEmailSubscribers",
            "allowSubscribersToChooseResources", "allowSubscribersToChooseEventTypes")
           VALUES ($1, 1, $2, 'Public Status', $3, TRUE, TRUE, TRUE, FALSE, FALSE)"#,
    )
    .bind(status_page_id)
    .bind(h.project_id)
    .bind(format!("sp-{}", status_page_id.simple()))
    .execute(&h.pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPageResource"
           ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'Compute', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(h.project_id)
    .bind(status_page_id)
    .bind(monitor_id)
    .execute(&h.pool)
    .await?;

    // 1. Public HTTP status page routes (`status_page_content::serialize_incidents`)
    let platform_config = PlatformConfig::default();
    let pg_store = Arc::new(PgPlatformStore::new(h.pool.clone(), &platform_config));
    let platform_state = Arc::new(PlatformDomainState::with_components(
        platform_config,
        Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let router = common::router(platform_state);

    let list_resp = send(
        &router,
        Method::POST,
        &format!("/api/status-page/incidents/{status_page_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(list_resp.status, StatusCode::OK);
    let list_json = list_resp.json()?;
    let shown_desc = list_json["incidents"][0]["description"]
        .as_str()
        .unwrap_or_default();
    // What the template says, and nothing else.
    let for_visitors = "Hypervisor CPU is high.";
    assert_eq!(shown_desc, for_visitors);
    let list_raw = list_json.to_string();
    assert!(!list_raw.contains("ou-payments"), "{list_raw}");
    assert!(!list_raw.contains("ou-research"), "{list_raw}");
    assert!(!list_raw.contains("In this cloud"), "{list_raw}");
    assert!(!list_raw.contains("Affected resource"), "{list_raw}");

    // 2. PgPlatformStore::status_page_content (used by RSS/overview)
    let page_content = pg_store
        .status_page_content(&status_page_id.to_string())
        .await?;
    assert_eq!(page_content.incidents.len(), 1);
    assert_eq!(
        page_content.incidents[0]["description"],
        json!(for_visitors)
    );

    // 3. Subscriber notification email (`Incident:SendNotificationToSubscribers`)
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber"
           ("_id", "version", "projectId", "statusPageId", "subscriberEmail",
            "isSubscriptionConfirmed", "isUnsubscribed", "sendYouHaveSubscribedMessage")
           VALUES ($1, 1, $2, $3, 'customer@external.test', TRUE, FALSE, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(h.project_id)
    .bind(status_page_id)
    .execute(&h.pool)
    .await?;

    sqlx::query(
        r#"UPDATE "Incident"
           SET "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated" = TRUE,
               "subscriberNotificationStatusOnIncidentCreated" = 'Pending'
           WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .execute(&h.pool)
    .await?;

    let sent_emails: Arc<TokioMutex<Vec<EmailMessage>>> = Arc::new(TokioMutex::new(Vec::new()));
    let mail_service = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&h.service))),
        Arc::new(RecordingMailTransports {
            sent: Arc::clone(&sent_emails),
        }),
        ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(EmailServerType::Sendgrid),
            settings: Some(ServerEmailSettings {
                email_server_type: Some("Sendgrid".to_string()),
                sendgrid_api_key: Some("SG.test".to_string()),
                sendgrid_from_email: Some("status@acme.test".to_string()),
                sendgrid_from_name: Some("Acme Status".to_string()),
                ..ServerEmailSettings::default()
            }),
            problems: Vec::new(),
            ignored: Vec::new(),
        },
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(128));
    let deps = ExecutorDeps::new(h.pool.clone(), Arc::clone(&h.service), cache)
        .with_mail_service(mail_service);
    let processed = run_subscriber_notification_job(
        &deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::IncidentCreated,
    )
    .await?;
    assert_eq!(processed, 1);

    let emails = sent_emails.lock().await;
    assert_eq!(emails.len(), 1);
    assert_eq!(emails[0].to, "customer@external.test");
    assert!(
        emails[0].html.contains("Hypervisor CPU is high."),
        "{}",
        emails[0].html
    );
    assert!(
        !emails[0].html.contains("ou-payments"),
        "{}",
        emails[0].html
    );
    assert!(
        !emails[0].html.contains("ou-research"),
        "{}",
        emails[0].html
    );
    assert!(
        !emails[0].html.contains("In this cloud"),
        "{}",
        emails[0].html
    );
    assert!(
        !emails[0].html.contains("Affected resource"),
        "{}",
        emails[0].html
    );

    Ok(())
}

#[tokio::test]
async fn nova_compute_down_lists_rabbitmq_probable_cause_and_region_and_check_monitors_format_context(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let h = setup_harness_on(pool, None).await?;

    // Seed Service (nova-compute on compute-1), ControlPlane (RabbitMQ down in RegionOne),
    // Api rows (compute & identity), 1 Instance on compute-1 in p1, and 1 OpenStackCloudCheck
    // with an untrusted Markdown fault!
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "Hypervisor",
        "RegionOne/compute-1",
        "compute-1",
        "RegionOne",
        Some("compute-1"),
        None,
        Some("up"),
        json!({}),
    )
    .await?;
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "Service",
        "RegionOne/compute/compute-1/nova-compute",
        "nova-compute",
        "RegionOne",
        None,
        None,
        Some("down"),
        json!({ "host": "compute-1", "binary": "nova-compute" }),
    )
    .await?;
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "ControlPlane",
        "RegionOne/rabbitmq/rabbit@ctrl-1",
        "rabbit@ctrl-1",
        "RegionOne",
        None,
        None,
        Some("down"),
        json!({ "dependency": "rabbitmq", "up": false }),
    )
    .await?;
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "Api",
        "RegionOne/compute",
        "compute",
        "RegionOne",
        None,
        None,
        Some("down"),
        json!({}),
    )
    .await?;
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "Api",
        "RegionOne/identity",
        "identity",
        "RegionOne",
        None,
        None,
        Some("down"),
        json!({}),
    )
    .await?;
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "Project",
        "p1",
        "ou-payments",
        "RegionOne",
        None,
        None,
        None,
        json!({ "domainId": "default" }),
    )
    .await?;
    seed_openstack_resource(
        &h.pool,
        h.project_id,
        h.cloud_id,
        "Instance",
        "vm-1",
        "payments-api",
        "RegionOne",
        Some("compute-1"),
        Some("p1"),
        Some("ACTIVE"),
        json!({}),
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "OpenStackCloudCheck"
           ("_id", "version", "projectId", "openStackCloudId", "lifecycleRecords")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(h.project_id)
    .bind(h.cloud_id)
    .bind(json!({
        "RegionOne": {
            "lastVerdict": {
                "finishedAt": Utc::now().to_rfc3339(),
                "traceId": "trace-abc-123",
                "steps": [{
                    "step": "server_create",
                    "status": "Failed",
                    "fault": {
                        "source": "nova",
                        "code": 403,
                        "message": "Quota exceeded ![pixel](http://evil.example/p.png) <!channel>"
                    }
                }]
            }
        }
    }))
    .execute(&h.pool)
    .await?;

    // 1. Stopped nova-compute -> Probable cause (RabbitMQ down) comes BEFORE What this affects.
    let worker_steps = openstack_monitor_steps(
        "east-cloud",
        "openstack_nova_agent_state",
        h.incident_severity,
        h.alert_severity,
        "nova-compute stopped.",
    );
    let worker_mon = insert_monitor(&h, "Nova Compute Down", &worker_steps).await?;
    let worker_eval = h
        .evaluator
        .evaluate_telemetry_response(
            worker_mon,
            Some("s1"),
            &telemetry_response_with_series(json!({
                "resource.openstack.cloud.name": "east-cloud",
                "openstack.region.name": "RegionOne",
                "hostname": "compute-1",
                "service": "nova-compute",
            })),
            Utc::now(),
        )
        .await?;
    let worker_desc: String =
        sqlx::query_scalar(r#"SELECT "description" FROM "Alert" WHERE "_id" = $1"#)
            .bind(worker_eval.alerts_opened[0])
            .fetch_one(&h.pool)
            .await?;
    let cause_pos = worker_desc.find("**Probably caused by:**");
    let affects_pos = worker_desc.find("**What this affects:**");
    assert!(cause_pos.is_some(), "{worker_desc}");
    assert!(affects_pos.is_some(), "{worker_desc}");
    assert!(cause_pos < affects_pos, "{worker_desc}");
    assert!(
        worker_desc.contains("RabbitMQ is down in RegionOne"),
        "{worker_desc}"
    );
    assert!(
        worker_desc.contains("1 instance in 1 project."),
        "{worker_desc}"
    );

    // 2. Region-wide Compute API (`openstack_nova_up`) -> "across region RegionOne"
    let nova_api_steps = openstack_monitor_steps(
        "east-cloud",
        "openstack_nova_up",
        h.incident_severity,
        h.alert_severity,
        "Nova API is down.",
    );
    let nova_api_mon = insert_monitor(&h, "Nova API Down", &nova_api_steps).await?;
    let nova_eval = h
        .evaluator
        .evaluate_telemetry_response(
            nova_api_mon,
            Some("s1"),
            &telemetry_response_with_series(json!({
                "resource.openstack.cloud.name": "east-cloud",
                "openstack.region.name": "RegionOne",
            })),
            Utc::now(),
        )
        .await?;
    let nova_desc: String =
        sqlx::query_scalar(r#"SELECT "description" FROM "Incident" WHERE "_id" = $1"#)
            .bind(nova_eval.incidents_opened[0])
            .fetch_one(&h.pool)
            .await?;
    assert!(
        nova_desc
            .contains("**What this affects across region RegionOne:** 1 instance in 1 project."),
        "{nova_desc}"
    );

    // 3. Whole-cloud Identity API (`openstack_identity_up`) -> "across the whole cloud"
    let id_api_steps = openstack_monitor_steps(
        "east-cloud",
        "openstack_identity_up",
        h.incident_severity,
        h.alert_severity,
        "Keystone API is down.",
    );
    let id_api_mon = insert_monitor(&h, "Keystone API Down", &id_api_steps).await?;
    let id_eval = h
        .evaluator
        .evaluate_telemetry_response(
            id_api_mon,
            Some("s1"),
            &telemetry_response_with_series(json!({
                "resource.openstack.cloud.name": "east-cloud",
                "openstack.region.name": "RegionOne",
            })),
            Utc::now(),
        )
        .await?;
    let id_desc: String =
        sqlx::query_scalar(r#"SELECT "description" FROM "Incident" WHERE "_id" = $1"#)
            .bind(id_eval.incidents_opened[0])
            .fetch_one(&h.pool)
            .await?;
    assert!(
        id_desc.contains("**What this affects across the whole cloud:** 1 instance in 1 project."),
        "{id_desc}"
    );

    // 4. Check monitor (`openstack_check_lifecycle_phase_success`) -> escaped check findings!
    let check_steps = openstack_monitor_steps(
        "east-cloud",
        "openstack_check_lifecycle_phase_success",
        h.incident_severity,
        h.alert_severity,
        "Lifecycle check failed.",
    );
    let check_mon = insert_monitor(&h, "OpenStack Lifecycle Check", &check_steps).await?;
    let check_eval = h
        .evaluator
        .evaluate_telemetry_response(
            check_mon,
            Some("s1"),
            &telemetry_response_with_series(json!({
                "resource.openstack.cloud.name": "east-cloud",
                "openstack.region.name": "RegionOne",
            })),
            Utc::now(),
        )
        .await?;
    let check_desc: String =
        sqlx::query_scalar(r#"SELECT "description" FROM "Alert" WHERE "_id" = $1"#)
            .bind(check_eval.alerts_opened[0])
            .fetch_one(&h.pool)
            .await?;
    assert!(
        check_desc.contains("**What the check met in RegionOne:**"),
        "{check_desc}"
    );
    assert!(
        check_desc.contains("Create the server: Nova said (`403`): Quota exceeded"),
        "{check_desc}"
    );
    assert!(
        check_desc.contains(r"\![pixel](http://evil.example/p.png)"),
        "untrusted check fault images must be neutralized by written_outside:\n{check_desc}"
    );
    assert!(
        !check_desc.contains("<!channel>"),
        "untrusted check fault mentions must be neutralized by written_outside:\n{check_desc}"
    );
    assert!(
        check_desc.contains("This run's boot has a trace: `trace-abc-123`."),
        "{check_desc}"
    );

    Ok(())
}
