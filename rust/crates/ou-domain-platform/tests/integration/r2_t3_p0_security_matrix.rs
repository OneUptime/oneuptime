//! Audit Round 2 — Track 3 (`T3_PLATFORM_A`) comprehensive negative security, RBAC, and
//! cross-tenant isolation tests for all 6 Wave 1 P0 vulnerabilities (#16348, #16349, #16350,
//! #16351, #16352, #16353, #16468).

use crate::common::{self, send, send_json, TestResult};
use async_trait::async_trait;
use axum::http::{Method, StatusCode, Uri};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_crypto::encrypt as encrypt_secret;
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, RecordingAuditEmitter, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::calendar_feed_cache::CachedCalendarBody;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::public_dashboard::PROJECT_METRICS_DATA_SOURCE_ID;
use ou_domain_platform::state::{
    DataSourceExecutor, DataSourceQueryRequest, DataSourceQueryResult, DataSourceRecord,
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
};
use ou_domain_platform::testing::ensure_project;
use ou_domain_platform::video_call_oauth::{
    LiveVideoCallOAuthProvider, VideoCallAppCredentials, VideoCallOAuthConfig,
    VideoCallOAuthTokenStore,
};
use ou_domain_platform::{build_api_router, PlatformAuth};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

pub(crate) struct EnvVarGuard {
    key: &'static str,
    prev: Option<String>,
}

impl EnvVarGuard {
    pub(crate) fn set(key: &'static str, value: &str) -> Self {
        let prev = std::env::var(key).ok();
        std::env::set_var(key, value);
        Self { key, prev }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(ref prev) = self.prev {
            std::env::set_var(self.key, prev);
        } else {
            std::env::remove_var(self.key);
        }
    }
}

fn pg_state_with_executor(
    pool: sqlx::PgPool,
    ch: Option<ou_db_ch::ClickHouseClient>,
    executor: Arc<dyn DataSourceExecutor>,
) -> Arc<PlatformDomainState> {
    Arc::new(pg_parts_with_executor(pool, ch, executor))
}

fn pg_parts_with_executor(
    pool: sqlx::PgPool,
    ch: Option<ou_db_ch::ClickHouseClient>,
    executor: Arc<dyn DataSourceExecutor>,
) -> PlatformDomainState {
    let config = PlatformConfig {
        is_billing_enabled: false,
        ..PlatformConfig::default()
    };
    let mut store = PgPlatformStore::new(pool, &config);
    if let Some(client) = ch {
        store = store.with_clickhouse(client);
    }
    PlatformDomainState::with_components(
        config,
        Arc::new(store),
        executor,
        Arc::new(InMemoryOAuthProvider),
    )
}

fn issue_user_headers(
    resolver: &Arc<InMemoryAuthResolver>,
    user_id: Uuid,
    project_id: Uuid,
    perms: Vec<UserPermission>,
) -> TestResult<(String, String)> {
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok((format!("Bearer {jwt}"), project_id.to_string()))
}

fn issue_api_key_headers(
    resolver: &Arc<InMemoryAuthResolver>,
    project_id: Uuid,
    perms: Vec<UserPermission>,
) -> (String, String) {
    let key = Uuid::new_v4();
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.add_project_api_key(
        key,
        project_id.to_string(),
        Uuid::new_v4().to_string(),
        "Restricted Key",
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    (key.to_string(), project_id.to_string())
}

async fn insert_slo(pool: &sqlx::PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let slo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "projectId", "name", "description", "slug", "sliType",
               "targetPercentage", "currentSliPercentage",
               "errorBudgetRemainingPercentage", "errorBudgetRemainingSeconds",
               "currentBurnRate", "sloStatus", "windowType", "windowDays",
               "multiMonitorMode", "atRiskThresholdPercentage", "deploymentsAllowed",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, 'SLO desc', $4, 'Monitor Uptime',
               99.9, 99.95, 85.0, 2200, 0.4, 'Healthy', 'Rolling', 30,
               'Any Monitor Down', 20, true, 1, 'System', NOW(), NOW()
           )"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("slo-{}", slo_id.simple()))
    .execute(pool)
    .await?;
    Ok(slo_id)
}

async fn insert_label(pool: &sqlx::PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, '#3b82f6', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("lbl-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_schedule(pool: &sqlx::PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("sched-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

// ============================================================================
// #16348 (R2-T3-01): Public Dashboard PromQL Injection, SLO History, & Labels
// ============================================================================

#[tokio::test]
async fn r2_t3_01_public_dashboard_promql_injection_slo_disclosure_and_label_leak_blocked(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;

    let _public_slo_id = insert_slo(&pool, project_id, "Public API SLO").await?;
    let _private_slo_id = insert_slo(&pool, project_id, "Private Internal SLO").await?;

    let chart_id = Uuid::new_v4();
    let value_id = Uuid::new_v4();
    let gauge_id = Uuid::new_v4();
    let outside_id = Uuid::new_v4();
    let slo_chart_id = Uuid::new_v4();
    let dash_id = Uuid::new_v4();

    let view_config = json!({
        "variables": [
            {
                "id": "v-list",
                "name": "tier",
                "label": "Tier",
                "type": "Custom List",
                "customListValues": "gold, silver",
                "defaultValue": "gold"
            },
            {
                "id": "v-env",
                "name": "env",
                "label": "Environment",
                "type": "Telemetry Attribute",
                "attributeKey": "deployment.env",
                "defaultValue": "prod"
            },
            {
                "id": "v-slo",
                "name": "slo",
                "label": "Public SLO",
                "type": "Custom List",
                "customListValues": "Public API SLO",
                "defaultValue": "Public API SLO"
            }
        ],
        "components": [
            {
                "componentId": chart_id.to_string(),
                "componentType": "DataSourceChart",
                "arguments": {
                    "queries": [{
                        "dataSourceId": PROJECT_METRICS_DATA_SOURCE_ID,
                        "query": r#"http_requests{tier="{{tier}}", env="{{env}}"}"#,
                        "legend": "{{instance}} ({{job}})"
                    }]
                }
            },
            {
                "componentId": value_id.to_string(),
                "componentType": "DataSourceValue",
                "arguments": {
                    "query": {
                        "dataSourceId": PROJECT_METRICS_DATA_SOURCE_ID,
                        "query": r#"http_requests{env="{{env}}"}"#
                    }
                }
            },
            {
                "componentId": gauge_id.to_string(),
                "componentType": "DataSourceGauge",
                "arguments": {
                    "query": {
                        "dataSourceId": PROJECT_METRICS_DATA_SOURCE_ID,
                        "query": r#"cpu_usage{env="{{env}}"}"#
                    }
                }
            },
            {
                "componentId": outside_id.to_string(),
                "componentType": "DataSourceChart",
                "arguments": {
                    "queries": [{
                        "dataSourceId": PROJECT_METRICS_DATA_SOURCE_ID,
                        "query": r#"sum by ({{env}}) (http_requests)"#
                    }]
                }
            },
            {
                "componentId": slo_chart_id.to_string(),
                "componentType": "Slo",
                "arguments": {
                    "serviceLevelObjectiveVariableId": "v-slo",
                    "sloMetric": "Sli",
                    "displayType": "Chart"
                }
            }
        ]
    });

    sqlx::query(
        r#"INSERT INTO "Dashboard" (
               "_id", "projectId", "name", "slug", "isPublicDashboard", "isArchived",
               "enableMasterPassword", "requireSignIn", "dashboardViewConfig",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Public Sec Dash', $3, TRUE, FALSE, FALSE, FALSE, $4, 1, 'System', NOW(), NOW())"#,
    )
    .bind(dash_id)
    .bind(project_id)
    .bind(format!("pub-sec-{}", dash_id.simple()))
    .bind(&view_config)
    .execute(&pool)
    .await?;

    #[derive(Debug, Default)]
    struct RecordingPromQlExecutor {
        executed_queries: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl DataSourceExecutor for RecordingPromQlExecutor {
        async fn test_connection(&self, _source: &DataSourceRecord) -> Result<(), String> {
            Ok(())
        }

        async fn execute_query(
            &self,
            req: DataSourceQueryRequest<'_>,
        ) -> Result<DataSourceQueryResult, String> {
            self.executed_queries.lock().push(req.query.to_string());
            Ok(DataSourceQueryResult {
                result_kind: "TimeSeries".to_string(),
                result: json!({
                    "data": [{
                        "timestamp": req.start_date.to_rfc3339(),
                        "value": 42.0,
                        "attributes": {
                            "instance": "web-01",
                            "job": "edge",
                            "internal_secret": "do-not-leak",
                            "pod_ip": "10.0.0.99"
                        }
                    }]
                })
                .into(),
                narrowed_service_ids: None,
                narrowed_series_labels: None,
            })
        }
    }

    let executed = Arc::new(Mutex::new(Vec::new()));
    let executor = Arc::new(RecordingPromQlExecutor {
        executed_queries: Arc::clone(&executed),
    });
    let state = pg_state_with_executor(pool.clone(), None, executor);
    let router = common::router(state);
    let now = Utc::now();
    let start = (now - Duration::hours(1)).to_rfc3339();
    let end = now.to_rfc3339();

    // (a) Non-listed CustomList breakout attempt on /promql-query -> 400 and ZERO queries executed!
    let custom_list_attack = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/promql-query/{dash_id}"),
        &[],
        &json!({
            "componentId": chart_id.to_string(),
            "startDate": start,
            "endDate": end,
            "variables": [{ "id": "v-list", "selectedValue": r#"gold"} or secret_metric{x=""# }]
        }),
    )
    .await?;
    assert_eq!(custom_list_attack.status, StatusCode::BAD_REQUEST);
    assert!(executed.lock().is_empty());

    // (b) Free variable used OUTSIDE a matcher (`sum by ({{env}})`) cannot be overridden -> 400!
    let outside_attack = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/promql-query/{dash_id}"),
        &[],
        &json!({
            "componentId": outside_id.to_string(),
            "startDate": start,
            "endDate": end,
            "variables": [{ "id": "v-env", "selectedValue": "secret_label" }]
        }),
    )
    .await?;
    assert_eq!(outside_attack.status, StatusCode::BAD_REQUEST);
    assert!(executed.lock().is_empty());

    // (c) Inside a quoted matcher, `"` and `\` are escaped so matcher breakout is impossible!
    let escaped_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/promql-query/{dash_id}"),
        &[],
        &json!({
            "componentId": chart_id.to_string(),
            "startDate": start,
            "endDate": end,
            "variables": [{ "id": "v-env", "selectedValue": r#"prod\"} or secret_metric{x=\""# }]
        }),
    )
    .await?;
    assert_eq!(escaped_ok.status, StatusCode::OK);
    let ran_query = executed.lock().last().cloned().ok_or("expected query")?;
    assert_eq!(
        ran_query,
        r#"http_requests{tier="gold", env="prod\\\"} or secret_metric{x=\\\""}"#
    );

    // (d) Series label shaping: DataSourceChart keeps ONLY legend keys (`instance`, `job`).
    let chart_attrs = &escaped_ok.json()?["result"]["data"][0]["attributes"];
    assert_eq!(chart_attrs, &json!({ "instance": "web-01", "job": "edge" }));

    // DataSourceValue & DataSourceGauge strip ALL attributes.
    for cid in [value_id, gauge_id] {
        let resp = send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/promql-query/{dash_id}"),
            &[],
            &json!({
                "componentId": cid.to_string(),
                "startDate": start,
                "endDate": end
            }),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK);
        assert!(
            resp.json()?["result"]["data"][0]
                .get("attributes")
                .is_none(),
            "non-chart widget must strip all series attributes"
        );
    }

    // (e) SLO history: listed CustomList SLO succeeds, unlisted private project SLO -> 400!
    let slo_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/slo-history-aggregate/{dash_id}"),
        &[],
        &json!({
            "componentId": slo_chart_id.to_string(),
            "variables": [{ "id": "v-slo", "selectedValue": "Public API SLO" }],
            "aggregateBy": { "startTimestamp": start, "endTimestamp": end }
        }),
    )
    .await?;
    assert_eq!(slo_ok.status, StatusCode::OK);

    let slo_private_attack = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/slo-history-aggregate/{dash_id}"),
        &[],
        &json!({
            "componentId": slo_chart_id.to_string(),
            "variables": [{ "id": "v-slo", "selectedValue": "Private Internal SLO" }],
            "aggregateBy": { "startTimestamp": start, "endTimestamp": end }
        }),
    )
    .await?;
    assert_eq!(slo_private_attack.status, StatusCode::BAD_REQUEST);

    pool.close().await;
    Ok(())
}

// ============================================================================
// #16349 (R2-T3-02): /metrics-aggregate Service Scope, Resource Scope, Group-By & Bounds
// ============================================================================

#[tokio::test]
async fn r2_t3_02_public_dashboard_metrics_aggregate_enforces_service_resource_group_by_and_bounds(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, ch_client) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3"]).await?);

    let project_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;
    let public_svc = Uuid::new_v4();
    let private_svc = Uuid::new_v4();
    let dash_id = Uuid::new_v4();

    let view_config = json!({
        "variables": [
            {
                "id": "v-cluster",
                "name": "cluster",
                "type": "Telemetry Attribute",
                "attributeKey": "resource.k8s.cluster.name",
                "resourceScope": "KubernetesCluster"
            }
        ],
        "components": [
            {
                "componentId": Uuid::new_v4().to_string(),
                "componentType": "Chart",
                "arguments": {
                    "metricQueryConfig": {
                        "metricQueryData": {
                            "filterData": {
                                "metricName": "http.latency",
                                "telemetryServiceIds": [public_svc.to_string()],
                                "attributes": { "http.route": "/public" }
                            },
                            "groupByAttributeKeys": ["http.method"]
                        }
                    }
                }
            }
        ]
    });

    sqlx::query(
        r#"INSERT INTO "Dashboard" (
               "_id", "projectId", "name", "slug", "isPublicDashboard", "isArchived",
               "enableMasterPassword", "requireSignIn", "dashboardViewConfig",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Scoped Metrics', $3, TRUE, FALSE, FALSE, FALSE, $4, 1, 'System', NOW(), NOW())"#,
    )
    .bind(dash_id)
    .bind(project_id)
    .bind(format!("scoped-metrics-{}", dash_id.simple()))
    .bind(&view_config)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let ts = (now - Duration::minutes(5))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let ret = (now + Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.MetricItemV3 \
             (projectId, primaryEntityId, name, time, metricPointType, value, attributes, attributeKeys, retentionDate) VALUES \
             ('{project_id}', '{public_svc}', 'http.latency', '{ts}', 'Gauge', 10.0, {{'resource.k8s.cluster.name': 'prod-k8s', 'http.route': '/public', 'http.method': 'GET'}}, ['resource.k8s.cluster.name', 'http.route', 'http.method'], '{ret}'), \
             ('{project_id}', '{public_svc}', 'http.latency', '{ts}', 'Gauge', 20.0, {{'resource.k8s.cluster.name': 'prod-k8s', 'http.route': '/public', 'http.method': 'POST'}}, ['resource.k8s.cluster.name', 'http.route', 'http.method'], '{ret}'), \
             ('{project_id}', '{public_svc}', 'http.latency', '{ts}', 'Gauge', 777.0, {{'resource.host.name': 'bare-host', 'http.route': '/public', 'http.method': 'GET'}}, ['resource.host.name', 'http.route', 'http.method'], '{ret}'), \
             ('{project_id}', '{public_svc}', 'http.latency', '{ts}', 'Gauge', 888.0, {{'resource.k8s.cluster.name': 'prod-k8s', 'http.route': '/admin', 'http.method': 'GET'}}, ['resource.k8s.cluster.name', 'http.route', 'http.method'], '{ret}'), \
             ('{project_id}', '{private_svc}', 'http.latency', '{ts}', 'Gauge', 999.0, {{'resource.k8s.cluster.name': 'prod-k8s', 'http.route': '/public', 'http.method': 'GET'}}, ['resource.k8s.cluster.name', 'http.route', 'http.method'], '{ret}')",
            ch_client.database()
        ))
        .await?;

    let state = pg_state_with_executor(
        pool.clone(),
        Some(ch_client),
        Arc::new(InMemoryDataSourceExecutor::default()),
    );
    let router = common::router(state);
    let start_iso = (now - Duration::hours(1)).to_rfc3339();
    let end_iso = (now + Duration::minutes(5)).to_rfc3339();
    let uri = format!("/api/dashboard/metrics-aggregate/{dash_id}");

    // (a) Saved service scope (#6280): omitting primaryEntityId or naming private_svc -> 400!
    for bad_query in [
        json!({ "name": "http.latency" }),
        json!({ "name": "http.latency", "primaryEntityId": { "_type": "Includes", "value": [private_svc.to_string()] } }),
        json!({ "name": "http.latency", "primaryEntityId": { "_type": "Includes", "value": [public_svc.to_string(), private_svc.to_string()] } }),
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            &uri,
            &[],
            &json!({
                "aggregateBy": {
                    "query": bad_query,
                    "aggregationType": "Max",
                    "startTimestamp": start_iso,
                    "endTimestamp": end_iso
                }
            }),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    }

    // (b) Matching service + omitted resource scope & fixed filter -> ONLY public_svc + k8s + /public!
    // (c) Group-by parity: returns separate GET (10.0) and POST (20.0) buckets (excludes 777/888/999)!
    let grouped_ok = send_json(
        &router,
        Method::POST,
        &uri,
        &[],
        &json!({
            "aggregateBy": {
                "query": {
                    "name": "http.latency",
                    "primaryEntityId": { "_type": "Includes", "value": [public_svc.to_string()] }
                },
                "aggregationType": "Max",
                "groupByAttributeKeys": ["http.method"],
                "startTimestamp": start_iso,
                "endTimestamp": end_iso
            }
        }),
    )
    .await?;
    assert_eq!(grouped_ok.status, StatusCode::OK);
    let data = grouped_ok.json()?["data"]
        .as_array()
        .cloned()
        .ok_or("grouped data")?;
    assert_eq!(data.len(), 2, "expected GET and POST groups only: {data:?}");
    let mut vals: Vec<(String, f64)> = data
        .iter()
        .filter_map(|p| {
            let m = p["attributes"]["http.method"].as_str()?.to_string();
            let v = p["value"].as_f64()?;
            Some((m, v))
        })
        .collect();
    vals.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        vals,
        vec![("GET".to_string(), 10.0), ("POST".to_string(), 20.0)]
    );

    // Altering fixed widget filter (`/admin`) -> 400!
    let alter_fixed = send_json(
        &router,
        Method::POST,
        &uri,
        &[],
        &json!({
            "aggregateBy": {
                "query": {
                    "name": "http.latency",
                    "primaryEntityId": { "_type": "Includes", "value": [public_svc.to_string()] },
                    "attributes": { "http.route": "/admin" }
                },
                "startTimestamp": start_iso,
                "endTimestamp": end_iso
            }
        }),
    )
    .await?;
    assert_eq!(alter_fixed.status, StatusCode::BAD_REQUEST);

    // Foreign groupByAttributeKeys, groupBy: { attributes: true }, and invalid aggregateColumnName -> 400!
    for bad_agg in [
        json!({
            "query": { "name": "http.latency", "primaryEntityId": { "_type": "Includes", "value": [public_svc.to_string()] } },
            "groupByAttributeKeys": ["secret.user"],
            "startTimestamp": start_iso,
            "endTimestamp": end_iso
        }),
        json!({
            "query": { "name": "http.latency", "primaryEntityId": { "_type": "Includes", "value": [public_svc.to_string()] } },
            "groupBy": { "attributes": true },
            "startTimestamp": start_iso,
            "endTimestamp": end_iso
        }),
        json!({
            "query": { "name": "http.latency", "primaryEntityId": { "_type": "Includes", "value": [public_svc.to_string()] } },
            "aggregateColumnName": "attributes",
            "startTimestamp": start_iso,
            "endTimestamp": end_iso
        }),
        // (d) Unbounded time window (> 400d) & excessive bucket count (30d @ 1m) -> 400!
        json!({
            "query": { "name": "http.latency", "primaryEntityId": { "_type": "Includes", "value": [public_svc.to_string()] } },
            "startTimestamp": (now - Duration::days(500)).to_rfc3339(),
            "endTimestamp": end_iso
        }),
        json!({
            "query": { "name": "http.latency", "primaryEntityId": { "_type": "Includes", "value": [public_svc.to_string()] } },
            "aggregationInterval": "1m",
            "startTimestamp": (now - Duration::days(30)).to_rfc3339(),
            "endTimestamp": end_iso
        }),
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            &uri,
            &[],
            &json!({ "aggregateBy": bad_agg }),
        )
        .await?;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "expected 400 for {bad_agg}"
        );
    }

    pool.close().await;
    Ok(())
}

// ============================================================================
// #16350 (R2-T3-03): VideoCallConnectionAPI /test Cross-Tenant IDOR Prevention
// ============================================================================

#[tokio::test]
async fn r2_t3_03_video_call_connection_test_blocks_cross_tenant_idor() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    let user_a = Uuid::new_v4();
    ensure_project(&pool, project_a).await?;
    ensure_project(&pool, project_b).await?;

    let probe_calls = Arc::new(AtomicUsize::new(0));
    let probe_calls_hook = Arc::clone(&probe_calls);
    let mock_zoom = Router::new().route(
        "/v2/users/me",
        get(move || {
            let calls = Arc::clone(&probe_calls_hook);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, Json(json!({ "id": "victim-zoom" })))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mock_addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_zoom).await;
    });

    let loopback_policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".into())],
        ..SsrfPolicy::default()
    };
    let oauth_cfg = VideoCallOAuthConfig {
        zoom: Some(VideoCallAppCredentials {
            client_id: "zoom-cid".into(),
            client_secret: "zoom-csec".into(),
            tenant_id: None,
        }),
        zoom_api_base_url: format!("http://{mock_addr}/v2"),
        ssrf_policy: loopback_policy,
        ..VideoCallOAuthConfig::default()
    };
    let live_oauth = LiveVideoCallOAuthProvider::new(oauth_cfg);
    let config = PlatformConfig::default();
    let victim_conn_id = Uuid::new_v4();
    let future_exp = (Utc::now() + Duration::hours(1)).to_rfc3339();
    let victim_secrets = encrypt_secret(
        &json!({
            "accessToken": "victim-secret-tok",
            "refreshToken": "victim-rt",
            "accessTokenExpiresAt": future_exp,
        })
        .to_string(),
        &config.encryption_secret,
    );
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection" (
               "_id", "version", "projectId", "name", "provider", "authMethod",
               "connectedAccount", "secrets", "lastError"
           ) VALUES ($1, 1, $2, 'Victim Zoom', 'Zoom', 'OAuth', 'victim@b.test', $3, 'keep-me')"#,
    )
    .bind(victim_conn_id)
    .bind(project_b)
    .bind(&victim_secrets)
    .execute(&pool)
    .await?;

    let token_store =
        VideoCallOAuthTokenStore::new(live_oauth.clone(), &config.encryption_secret, None);
    // Direct store lookup with Project A's ID must fail for Project B's connection.
    assert!(token_store
        .get_access_token(&pool, victim_conn_id, Some(project_a), Utc::now())
        .await
        .is_err());

    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(live_oauth),
    ));
    let resolver = Arc::new(InMemoryAuthResolver::default());
    let (auth_a, tenant_a) = issue_user_headers(
        &resolver,
        user_a,
        project_a,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    let router = build_api_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));

    // Project A tries to test Project B's VideoCallConnection -> 404, 0 upstream calls, untouched lastError!
    let resp = send_json(
        &router,
        Method::POST,
        "/api/video-call-connection/test",
        &[
            ("authorization", auth_a.as_str()),
            ("tenantid", tenant_a.as_str()),
        ],
        &json!({ "videoCallConnectionId": victim_conn_id.to_string() }),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(probe_calls.load(Ordering::SeqCst), 0);

    let persisted_error: Option<String> =
        sqlx::query_scalar(r#"SELECT "lastError" FROM "VideoCallConnection" WHERE "_id" = $1"#)
            .bind(victim_conn_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(persisted_error.as_deref(), Some("keep-me"));

    pool.close().await;
    Ok(())
}

// ============================================================================
// #16351 (R2-T3-04): Matrix & Mattermost DM-Only Account Linking Security
// ============================================================================

#[tokio::test]
async fn r2_t3_04_matrix_and_mattermost_sign_in_links_are_dm_only_refuse_bots_rate_limit_and_check_membership(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let _allow_priv = EnvVarGuard::set("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true");
    let _allow_list = EnvVarGuard::set("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");

    let matrix_dms: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let matrix_dms_hook = Arc::clone(&matrix_dms);
    let mm_dms: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let mm_dms_hook = Arc::clone(&mm_dms);

    let bot_mm_id = "bbbbbbbbbbbbbbbbbbbbbbbbbb";
    let alice_mm_id = "aaaaaaaaaaaaaaaaaaaaaaaaaa";
    let other_bot_mm_id = "cccccccccccccccccccccccccc";

    let mock_app = Router::new()
        .route(
            "/_matrix/client/v3/account/whoami",
            get(|| async { Json(json!({ "user_id": "@bot:matrix.test" })) }),
        )
        .route(
            "/_matrix/client/v3/profile/{user_id}/displayname",
            get(|| async { Json(json!({ "displayname": "Alice" })) }),
        )
        .route(
            "/_matrix/client/v3/createRoom",
            post(|| async { Json(json!({ "room_id": "!room1:matrix.test" })) }),
        )
        .route(
            "/_matrix/client/v3/rooms/{room_id}/send/m.room.message/{txn_id}",
            put(move |Json(body): Json<Value>| {
                let sink = Arc::clone(&matrix_dms_hook);
                async move {
                    if let Some(m) = body.get("body").and_then(Value::as_str) {
                        sink.lock().push(m.to_owned());
                    }
                    Json(json!({ "event_id": "$e1" }))
                }
            }),
        )
        .route(
            "/api/v4/users/me",
            get(move || async move { Json(json!({ "id": bot_mm_id })) }),
        )
        .route(
            "/api/v4/users/me/teams",
            get(|| async {
                Json(json!([{ "id": "mm-team-1", "name": "ops", "display_name": "Ops" }]))
            }),
        )
        .route(
            "/api/v4/users/username/{username}",
            get(move |axum::extract::Path(uname): axum::extract::Path<String>| async move {
                if uname == "otherbot" {
                    Json(json!({ "id": other_bot_mm_id, "username": "otherbot", "is_bot": true }))
                } else {
                    Json(json!({ "id": alice_mm_id, "username": uname, "is_bot": false }))
                }
            }),
        )
        .route(
            "/api/v4/channels/direct",
            post(|| async { Json(json!({ "id": "mm-dm-chan" })) }),
        )
        .route(
            "/api/v4/posts",
            post(move |Json(body): Json<Value>| {
                let sink = Arc::clone(&mm_dms_hook);
                async move {
                    if let Some(m) = body.get("message").and_then(Value::as_str) {
                        sink.lock().push(m.to_owned());
                    }
                    Json(json!({ "id": "post-1" }))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mock_addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });
    let mock_base = format!("http://{mock_addr}");

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified")
           VALUES ($1, 1, 'alice@dm.test', $2, TRUE)"#,
    )
    .bind(user_id)
    .bind(format!("alice-dm-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Members', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("members-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let state = pg_state_with_executor(
        pool.clone(),
        None,
        Arc::new(InMemoryDataSourceExecutor::default()),
    );
    let resolver = Arc::new(InMemoryAuthResolver::default());
    let (auth, tenant) = issue_user_headers(
        &resolver,
        user_id,
        project_id,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    let hdrs = [
        ("authorization", auth.as_str()),
        ("tenantid", tenant.as_str()),
    ];
    let router = build_api_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));

    // Connect Matrix & Mattermost
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/matrix/connect",
            &hdrs,
            &json!({ "homeserverUrl": mock_base, "accessToken": "good-matrix" }),
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/mattermost/connect",
            &hdrs,
            &json!({ "serverUrl": mock_base, "accessToken": "good-mm", "teamId": "mm-team-1", "teamName": "Ops" }),
        )
        .await?
        .status,
        StatusCode::OK
    );

    // 1. Matrix refuses bot user ID (@bot:matrix.test) with 400 and 0 DMs.
    let bot_matrix = send_json(
        &router,
        Method::POST,
        "/api/matrix/sign-in-link",
        &hdrs,
        &json!({ "matrixUserId": "@bot:matrix.test" }),
    )
    .await?;
    assert_eq!(bot_matrix.status, StatusCode::BAD_REQUEST);
    assert!(matrix_dms.lock().is_empty());

    // 2. Matrix DM-only delivery + callback refuses removed project member!
    let mx_ok = send_json(
        &router,
        Method::POST,
        "/api/matrix/sign-in-link",
        &hdrs,
        &json!({ "matrixUserId": "@alice:matrix.test" }),
    )
    .await?;
    assert_eq!(mx_ok.status, StatusCode::OK);
    let mx_json = mx_ok.json()?;
    assert!(mx_json.get("signInUrl").is_none());
    assert!(mx_json.get("state").is_none());
    let cookie = mx_ok
        .header("set-cookie")
        .and_then(|s| s.split(';').next())
        .ok_or("set-cookie")?
        .to_string();
    let dm_body = matrix_dms.lock().last().cloned().ok_or("matrix dm")?;
    let state_param = dm_body
        .split("/api/matrix/auth/user?state=")
        .nth(1)
        .and_then(|s| s.split(')').next())
        .ok_or("state param")?
        .to_string();

    // Remove user from TeamMember before callback -> callback must redirect with error=not-a-member and save 0 links!
    sqlx::query(r#"DELETE FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2"#)
        .bind(project_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
    let cb_removed = send(
        &router,
        Method::GET,
        &format!("/api/matrix/auth/user?state={state_param}"),
        &[("cookie", cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(cb_removed.status, StatusCode::FOUND);
    assert!(
        cb_removed
            .header("location")
            .is_some_and(|loc| loc.contains("error=not-a-member")),
        "expected not-a-member redirect, got {:?}",
        cb_removed.header("location")
    );
    let saved_links: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "WorkspaceUserAuthToken" WHERE "projectId" = $1 AND "userId" = $2"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(saved_links, 0);

    // 3. Matrix rate limit: 4 more succeed (total 5), 6th returns 400!
    for _ in 0..4 {
        let r = send_json(
            &router,
            Method::POST,
            "/api/matrix/sign-in-link",
            &hdrs,
            &json!({ "matrixUserId": "@alice:matrix.test" }),
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
    }
    let mx_6th = send_json(
        &router,
        Method::POST,
        "/api/matrix/sign-in-link",
        &hdrs,
        &json!({ "matrixUserId": "@alice:matrix.test" }),
    )
    .await?;
    assert_eq!(mx_6th.status, StatusCode::BAD_REQUEST);

    // 4. Mattermost refuses bot account (is_bot: true) AND bot's own ID, with 0 DMs!
    let mm_bot_id_resp = send_json(
        &router,
        Method::POST,
        "/api/mattermost/sign-in-link",
        &hdrs,
        &json!({ "mattermostUserId": bot_mm_id }),
    )
    .await?;
    assert_eq!(mm_bot_id_resp.status, StatusCode::BAD_REQUEST);
    let mm_is_bot_resp = send_json(
        &router,
        Method::POST,
        "/api/mattermost/sign-in-link",
        &hdrs,
        &json!({ "username": "otherbot" }),
    )
    .await?;
    assert_eq!(mm_is_bot_resp.status, StatusCode::BAD_REQUEST);
    assert!(mm_dms.lock().is_empty());

    // 5. Mattermost DM-only delivery (5 allowed, 6th rate-limited 400) and NO signInUrl in response!
    for _ in 0..5 {
        let r = send_json(
            &router,
            Method::POST,
            "/api/mattermost/sign-in-link",
            &hdrs,
            &json!({ "username": "alice" }),
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
        let j = r.json()?;
        assert!(j.get("signInUrl").is_none());
        assert_eq!(j["username"], json!("alice"));
    }
    assert_eq!(mm_dms.lock().len(), 5);
    // Alice gave no name.
    let first_dm = mm_dms.lock().first().cloned().unwrap_or_default();
    assert!(
        first_dm.starts_with(
            "🔗 **Connect your Mattermost account to OneUptime**\n\n\
             alice@dm.test asked to connect this Mattermost account to their OneUptime account in the project Project. Buttons on OneUptime's messages will then act as them.\n\n\
             [Connect my account]("
        ),
        "{first_dm}"
    );
    assert!(first_dm.contains("/api/mattermost/auth/user?state="));

    let mm_6th = send_json(
        &router,
        Method::POST,
        "/api/mattermost/sign-in-link",
        &hdrs,
        &json!({ "username": "alice" }),
    )
    .await?;
    assert_eq!(mm_6th.status, StatusCode::BAD_REQUEST);

    pool.close().await;
    Ok(())
}

// ============================================================================
// #16352 (R2-T3-05): SLO Recommended Rules & Policy Tiers RBAC + Label Scoping
// ============================================================================

#[tokio::test]
async fn r2_t3_05_slo_recommended_rules_and_policy_routes_enforce_rbac_and_label_scoping(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;

    let label_a = insert_label(&pool, project_id, "Team A").await?;
    let label_b = insert_label(&pool, project_id, "Team B").await?;
    let slo_a = insert_slo(&pool, project_id, "SLO A").await?;
    let slo_b = insert_slo(&pool, project_id, "SLO B").await?;
    for (slo, lbl) in [(slo_a, label_a), (slo_b, label_b)] {
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveLabel" ("serviceLevelObjectiveId", "labelId")
               VALUES ($1, $2)"#,
        )
        .bind(slo)
        .bind(lbl)
        .execute(&pool)
        .await?;
    }

    let state = pg_state_with_executor(
        pool.clone(),
        None,
        Arc::new(InMemoryDataSourceExecutor::default()),
    );
    let resolver = Arc::new(InMemoryAuthResolver::default());
    let (viewer_auth, tenant) = issue_user_headers(
        &resolver,
        Uuid::new_v4(),
        project_id,
        vec![UserPermission::allow("Viewer")],
    )?;
    let (restricted_key, _) = issue_api_key_headers(
        &resolver,
        project_id,
        vec![UserPermission::allow("ReadIncident")],
    );
    let (label_a_slo_admin_auth, _) = issue_user_headers(
        &resolver,
        Uuid::new_v4(),
        project_id,
        vec![UserPermission::allow("SloAdmin").with_labels([label_a.to_string()])],
    )?;

    let router = build_api_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));
    let viewer_hdrs = [
        ("authorization", viewer_auth.as_str()),
        ("tenantid", tenant.as_str()),
    ];
    let key_hdrs = [
        ("apikey", restricted_key.as_str()),
        ("tenantid", tenant.as_str()),
    ];
    let label_a_hdrs = [
        ("authorization", label_a_slo_admin_auth.as_str()),
        ("tenantid", tenant.as_str()),
    ];

    // 1a. Viewer CAN preview recommended rules/policy on readable SLOs,
    //     but CANNOT add burn-rate rules or deployment-freezing policy tiers (single or bulk) -> 422!
    for path in [
        "/api/service-level-objective-burn-rate-rule/recommended-rules",
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy",
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            path,
            &viewer_hdrs,
            &json!({ "serviceLevelObjectiveId": slo_a }),
        )
        .await?;
        assert_eq!(
            resp.status,
            StatusCode::OK,
            "viewer should be allowed to preview on {path}"
        );
    }

    for (path, body) in [
        (
            "/api/service-level-objective-burn-rate-rule/recommended-rules/add",
            json!({ "serviceLevelObjectiveId": slo_a }),
        ),
        (
            "/api/service-level-objective-burn-rate-rule/recommended-rules/bulk/add",
            json!({ "serviceLevelObjectiveIds": [slo_a] }),
        ),
        (
            "/api/service-level-objective-error-budget-policy-tier/recommended-policy/add",
            json!({ "serviceLevelObjectiveId": slo_a }),
        ),
        (
            "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk/add",
            json!({ "serviceLevelObjectiveIds": [slo_a] }),
        ),
    ] {
        let resp = send_json(&router, Method::POST, path, &viewer_hdrs, &body).await?;
        assert_eq!(
            resp.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "viewer must be refused on {path}"
        );
    }

    // 2. Unrelated-scope API key (`ReadIncident` only) is refused (422) on ALL 8 endpoints!
    for (path, body) in [
        (
            "/api/service-level-objective-burn-rate-rule/recommended-rules",
            json!({ "serviceLevelObjectiveId": slo_a }),
        ),
        (
            "/api/service-level-objective-burn-rate-rule/recommended-rules/add",
            json!({ "serviceLevelObjectiveId": slo_a }),
        ),
        (
            "/api/service-level-objective-burn-rate-rule/recommended-rules/bulk",
            json!({ "serviceLevelObjectiveIds": [slo_a] }),
        ),
        (
            "/api/service-level-objective-burn-rate-rule/recommended-rules/bulk/add",
            json!({ "serviceLevelObjectiveIds": [slo_a] }),
        ),
        (
            "/api/service-level-objective-error-budget-policy-tier/recommended-policy",
            json!({ "serviceLevelObjectiveId": slo_a }),
        ),
        (
            "/api/service-level-objective-error-budget-policy-tier/recommended-policy/add",
            json!({ "serviceLevelObjectiveId": slo_a }),
        ),
        (
            "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk",
            json!({ "serviceLevelObjectiveIds": [slo_a] }),
        ),
        (
            "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk/add",
            json!({ "serviceLevelObjectiveIds": [slo_a] }),
        ),
    ] {
        let resp = send_json(&router, Method::POST, path, &key_hdrs, &body).await?;
        assert_eq!(
            resp.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "unrelated key must be refused on {path}"
        );
    }

    // 3. Label-A-only ProjectAdmin targeting SLO B (label B):
    //    - single-SLO routes return 404 NotFound
    //    - bulk routes succeed for SLO A and return status "Refused" for SLO B!
    for path in [
        "/api/service-level-objective-burn-rate-rule/recommended-rules",
        "/api/service-level-objective-burn-rate-rule/recommended-rules/add",
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy",
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/add",
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            path,
            &label_a_hdrs,
            &json!({ "serviceLevelObjectiveId": slo_b }),
        )
        .await?;
        assert_eq!(
            resp.status,
            StatusCode::NOT_FOUND,
            "out-of-label SLO must 404 on {path}"
        );
    }

    for (path, expected_a_status) in [
        (
            "/api/service-level-objective-burn-rate-rule/recommended-rules/bulk",
            "Missing",
        ),
        (
            "/api/service-level-objective-burn-rate-rule/recommended-rules/bulk/add",
            "Added",
        ),
        (
            "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk",
            "Missing",
        ),
        (
            "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk/add",
            "Added",
        ),
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            path,
            &label_a_hdrs,
            &json!({ "serviceLevelObjectiveIds": [slo_a, slo_b] }),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "{path}");
        let j = resp.json()?;
        assert_eq!(
            j["results"][0]["status"],
            json!(expected_a_status),
            "{path}"
        );
        assert_eq!(j["results"][1]["status"], json!("Refused"), "{path}");
    }

    // Confirm ZERO burn-rate rules and ZERO policy tiers were written on out-of-label slo_b.
    let slo_b_rules: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ServiceLevelObjectiveBurnRateRule" WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_b)
    .fetch_one(&pool)
    .await?;
    let slo_b_tiers: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ServiceLevelObjectiveErrorBudgetPolicyTier" WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_b)
    .fetch_one(&pool)
    .await?;
    assert_eq!(slo_b_rules, 0);
    assert_eq!(slo_b_tiers, 0);

    pool.close().await;
    Ok(())
}

// ============================================================================
// #16353 (R2-T3-06): Calendar Feeds RBAC, Label Scoping & Cross-Project Isolation
// ============================================================================

#[tokio::test]
async fn r2_t3_06_calendar_feeds_enforce_rbac_label_scoping_and_cross_project_isolation(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    ensure_project(&pool, project_a).await?;
    ensure_project(&pool, project_b).await?;

    let label_a = insert_label(&pool, project_a, "OnCall A").await?;
    let label_b = insert_label(&pool, project_a, "OnCall B").await?;
    let sched_a = insert_schedule(&pool, project_a, "Schedule A").await?;
    let sched_b = insert_schedule(&pool, project_a, "Schedule B").await?;
    let sched_other_project = insert_schedule(&pool, project_b, "Project B Schedule").await?;

    for (sched, lbl) in [(sched_a, label_a), (sched_b, label_b)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLabel" ("onCallDutyPolicyScheduleId", "labelId")
               VALUES ($1, $2)"#,
        )
        .bind(sched)
        .bind(lbl)
        .execute(&pool)
        .await?;
    }

    let state = pg_state_with_executor(
        pool.clone(),
        None,
        Arc::new(InMemoryDataSourceExecutor::default()),
    );
    let resolver = Arc::new(InMemoryAuthResolver::default());
    let (owner_a_auth, tenant_a) = issue_user_headers(
        &resolver,
        Uuid::new_v4(),
        project_a,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    let (viewer_a_auth, _) = issue_user_headers(
        &resolver,
        Uuid::new_v4(),
        project_a,
        vec![UserPermission::allow("Viewer")],
    )?;
    let (label_a_member_auth, _) = issue_user_headers(
        &resolver,
        Uuid::new_v4(),
        project_a,
        vec![UserPermission::allow("ProjectMember").with_labels([label_a.to_string()])],
    )?;

    let router = build_api_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));
    let owner_hdrs = [
        ("authorization", owner_a_auth.as_str()),
        ("tenantid", tenant_a.as_str()),
    ];
    let viewer_hdrs = [
        ("authorization", viewer_a_auth.as_str()),
        ("tenantid", tenant_a.as_str()),
    ];
    let label_a_hdrs = [
        ("authorization", label_a_member_auth.as_str()),
        ("tenantid", tenant_a.as_str()),
    ];

    // Owner publishes live feeds for Schedule B, Project On-Call, and Maintenance.
    for path in [
        format!("/api/on-call-calendar/schedule-feed/{sched_b}/publish"),
        "/api/on-call-calendar/project-feed/publish".to_string(),
        "/api/scheduled-maintenance-calendar/project-feed/publish".to_string(),
    ] {
        let r = send_json(&router, Method::POST, &path, &owner_hdrs, &json!({})).await?;
        assert_eq!(r.status, StatusCode::OK, "owner publish failed on {path}");
    }

    // 1. Read-only Viewer is refused (422) on ALL schedule/project/maintenance publish & rotate routes!
    for path in [
        format!("/api/on-call-calendar/schedule-feed/{sched_b}/publish"),
        format!("/api/on-call-calendar/schedule-feed/{sched_b}/rotate"),
        format!("/api/on-call-calendar/schedule-feed/{sched_a}/publish"),
        "/api/on-call-calendar/project-feed/publish".to_string(),
        "/api/on-call-calendar/project-feed/rotate".to_string(),
        "/api/scheduled-maintenance-calendar/project-feed/publish".to_string(),
        "/api/scheduled-maintenance-calendar/project-feed/rotate".to_string(),
    ] {
        let r = send_json(&router, Method::POST, &path, &viewer_hdrs, &json!({})).await?;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "viewer must be refused on {path}"
        );
    }

    // 2. Label-A-only member CANNOT read Schedule B's secret .ics link, and CANNOT publish/rotate it!
    let cur_b = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/schedule-feed/{sched_b}/current"),
        &label_a_hdrs,
        None,
    )
    .await?;
    assert_eq!(cur_b.status, StatusCode::OK);
    let cur_b_json = cur_b.json()?;
    assert_eq!(cur_b_json["exists"], json!(false));
    assert!(cur_b_json["urls"].is_null());

    for action in ["publish", "rotate"] {
        let r = send_json(
            &router,
            Method::POST,
            &format!("/api/on-call-calendar/schedule-feed/{sched_b}/{action}"),
            &label_a_hdrs,
            &json!({}),
        )
        .await?;
        assert_eq!(
            r.status,
            StatusCode::NOT_FOUND,
            "out-of-label schedule {action} must return 404"
        );
    }

    // Label-A-only member CAN publish their own Label-A schedule feed.
    let own_pub = send_json(
        &router,
        Method::POST,
        &format!("/api/on-call-calendar/schedule-feed/{sched_a}/publish"),
        &label_a_hdrs,
        &json!({}),
    )
    .await?;
    assert_eq!(own_pub.status, StatusCode::OK);

    // 3. Cross-project scheduleId (Project A owner targeting Project B's schedule) -> 404!
    for action in ["publish", "rotate"] {
        let cross = send_json(
            &router,
            Method::POST,
            &format!("/api/on-call-calendar/schedule-feed/{sched_other_project}/{action}"),
            &owner_hdrs,
            &json!({}),
        )
        .await?;
        assert_eq!(
            cross.status,
            StatusCode::NOT_FOUND,
            "cross-project schedule {action} must return 404"
        );
    }

    // 4. Form-encoded POST (CSRF Content-Type) is rejected with 415 Unsupported Media Type (A5-T3-12)!
    let form_post = send(
        &router,
        Method::POST,
        "/api/on-call-calendar/project-feed/publish",
        &[
            ("authorization", owner_a_auth.as_str()),
            ("tenantid", tenant_a.as_str()),
            ("content-type", "application/x-www-form-urlencoded"),
        ],
        Some(b"foo=bar".to_vec()),
    )
    .await?;
    assert_eq!(form_post.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    pool.close().await;
    Ok(())
}

// ============================================================================
// #16390 (R2-T3-09): SLO Recommended Wire Keys & OwnPolicy Preservation
// ============================================================================

#[tokio::test]
async fn r2_t3_09_slo_recommended_wire_keys_and_own_policy_preservation() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;

    // Seed two AlertSeverity rows (order 1 = Critical, order 3 = Low) so
    // recommended burn-rate rules pick the most/least severe names like Node.
    for (name, order, color) in [("Critical", 1i16, "#ef4444"), ("Low", 3i16, "#3b82f6")] {
        let sev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" (
                   "_id", "version", "projectId", "name", "slug", "color", "order", "isArchived",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, FALSE, NOW(), NOW())"#,
        )
        .bind(sev_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("sev-{}", sev_id.simple()))
        .bind(color)
        .bind(order)
        .execute(&pool)
        .await?;
    }

    let slo_single = insert_slo(&pool, project_id, "Single SLO").await?;
    let slo_empty = insert_slo(&pool, project_id, "Bulk Empty SLO").await?;
    let slo_partial = insert_slo(&pool, project_id, "Bulk Partial SLO").await?;
    let slo_own = insert_slo(&pool, project_id, "Bulk OwnPolicy SLO").await?;

    // Seed slo_partial with 1 recommended tier (Budget half spent @ 50%).
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveErrorBudgetPolicyTier" (
               "_id", "version", "projectId", "serviceLevelObjectiveId",
               "name", "thresholdPercentage", "whatWeDo", "isEnabled",
               "freezesDeployments", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Budget half spent', 50, 'Post a note in the team channel.', TRUE, FALSE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(slo_partial)
    .execute(&pool)
    .await?;

    // Seed slo_own with custom team tiers (must be classified OwnPolicy and never overwritten by bulk).
    for (name, threshold, freeze) in [("Team Warn", 30i32, false), ("Team Stop", 10i32, true)] {
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveErrorBudgetPolicyTier" (
                   "_id", "version", "projectId", "serviceLevelObjectiveId",
                   "name", "thresholdPercentage", "whatWeDo", "isEnabled",
                   "freezesDeployments", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, 'Custom team runbook', TRUE, $6, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(slo_own)
        .bind(name)
        .bind(threshold)
        .bind(freeze)
        .execute(&pool)
        .await?;
    }

    let state = pg_state_with_executor(
        pool.clone(),
        None,
        Arc::new(InMemoryDataSourceExecutor::default()),
    );
    let resolver = Arc::new(InMemoryAuthResolver::default());
    let (owner_auth, tenant) = issue_user_headers(
        &resolver,
        Uuid::new_v4(),
        project_id,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    let hdrs = [
        ("authorization", owner_auth.as_str()),
        ("tenantid", tenant.as_str()),
    ];
    let router = build_api_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));

    // 1. Single-SLO burn-rate rules preview -> exact Node wire key `{ "rules": [...] }`
    let preview_rules = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules",
        &hdrs,
        &json!({ "serviceLevelObjectiveId": slo_single }),
    )
    .await?;
    assert_eq!(preview_rules.status, StatusCode::OK);
    let preview_rules_json = preview_rules.json()?;
    assert!(
        preview_rules_json.get("missing").is_none(),
        "legacy key 'missing' must not be returned"
    );
    let rules_arr = preview_rules_json["rules"]
        .as_array()
        .ok_or("expected 'rules' array")?;
    assert_eq!(rules_arr.len(), 3);
    assert_eq!(rules_arr[0]["alertSeverityName"], json!("Critical"));
    assert_eq!(rules_arr[1]["alertSeverityName"], json!("Critical"));
    assert_eq!(rules_arr[2]["alertSeverityName"], json!("Low"));
    assert!(rules_arr[0].get("id").is_none());

    // 2. Single-SLO burn-rate rules add -> exact Node wire key `{ "rules": [...with id] }`
    let add_rules = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules/add",
        &hdrs,
        &json!({ "serviceLevelObjectiveId": slo_single }),
    )
    .await?;
    assert_eq!(add_rules.status, StatusCode::OK);
    let add_rules_json = add_rules.json()?;
    assert!(add_rules_json.get("addedCount").is_none());
    let added_rules = add_rules_json["rules"]
        .as_array()
        .ok_or("expected added 'rules' array")?;
    assert_eq!(added_rules.len(), 3);
    for rule in added_rules {
        let id = rule["id"].as_str().ok_or("expected rule id")?;
        assert!(Uuid::parse_str(id).is_ok(), "rule id must be valid UUID");
    }

    // Previewing again returns empty `rules: []`.
    let preview_after = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules",
        &hdrs,
        &json!({ "serviceLevelObjectiveId": slo_single }),
    )
    .await?;
    assert_eq!(preview_after.status, StatusCode::OK);
    assert_eq!(preview_after.json()?["rules"], json!([]));

    // 3. Single-SLO policy tiers preview -> exact Node wire key `{ "tiers": [...] }`
    let preview_pol = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy",
        &hdrs,
        &json!({ "serviceLevelObjectiveId": slo_single }),
    )
    .await?;
    assert_eq!(preview_pol.status, StatusCode::OK);
    let preview_pol_json = preview_pol.json()?;
    assert!(preview_pol_json.get("missing").is_none());
    let preview_tiers = preview_pol_json["tiers"]
        .as_array()
        .ok_or("expected 'tiers' array")?;
    assert_eq!(preview_tiers.len(), 3);
    assert!(preview_tiers[0].get("id").is_none());

    // 4. Single-SLO policy tiers add -> exact Node wire key `{ "tiers": [...with id] }`
    let add_pol = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/add",
        &hdrs,
        &json!({ "serviceLevelObjectiveId": slo_single }),
    )
    .await?;
    assert_eq!(add_pol.status, StatusCode::OK);
    let add_pol_json = add_pol.json()?;
    assert!(add_pol_json.get("addedCount").is_none());
    let added_tiers = add_pol_json["tiers"]
        .as_array()
        .ok_or("expected added 'tiers' array")?;
    assert_eq!(added_tiers.len(), 3);
    for tier in added_tiers {
        let id = tier["id"].as_str().ok_or("expected tier id")?;
        assert!(Uuid::parse_str(id).is_ok(), "tier id must be valid UUID");
    }

    // 5. Bulk policy preview classifies Missing (3), Missing (2), OwnPolicy (0), NothingMissing (0).
    let bulk_preview = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk",
        &hdrs,
        &json!({
            "serviceLevelObjectiveIds": [slo_empty, slo_partial, slo_own, slo_single]
        }),
    )
    .await?;
    assert_eq!(bulk_preview.status, StatusCode::OK);
    let bp = bulk_preview.json()?;
    let bp_res = bp["results"].as_array().ok_or("bulk preview results")?;
    assert_eq!(bp_res.len(), 4);
    assert_eq!(bp_res[0]["status"], json!("Missing"));
    assert_eq!(
        bp_res[0]["tiers"].as_array().map(Vec::len),
        Some(3),
        "empty SLO missing 3 recommended tiers"
    );
    assert_eq!(bp_res[1]["status"], json!("Missing"));
    assert_eq!(
        bp_res[1]["tiers"].as_array().map(Vec::len),
        Some(2),
        "partial SLO missing 2 recommended tiers"
    );
    assert_eq!(bp_res[2]["status"], json!("OwnPolicy"));
    assert_eq!(bp_res[2]["tiers"], json!([]));
    assert!(bp_res[2]["message"].is_null());
    assert_eq!(bp_res[3]["status"], json!("NothingMissing"));
    assert_eq!(bp_res[3]["tiers"], json!([]));

    // 6. Bulk policy add populates empty (3) & partial (2), and preserves OwnPolicy (0 inserted)!
    let bulk_add = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk/add",
        &hdrs,
        &json!({
            "serviceLevelObjectiveIds": [slo_empty, slo_partial, slo_own, slo_single]
        }),
    )
    .await?;
    assert_eq!(bulk_add.status, StatusCode::OK);
    let ba = bulk_add.json()?;
    let ba_res = ba["results"].as_array().ok_or("bulk add results")?;
    assert_eq!(ba_res.len(), 4);
    assert_eq!(ba_res[0]["status"], json!("Added"));
    assert_eq!(ba_res[0]["tiers"].as_array().map(Vec::len), Some(3));
    assert_eq!(ba_res[1]["status"], json!("Added"));
    assert_eq!(ba_res[1]["tiers"].as_array().map(Vec::len), Some(2));
    assert_eq!(ba_res[2]["status"], json!("OwnPolicy"));
    assert_eq!(ba_res[2]["tiers"], json!([]));
    assert_eq!(ba_res[3]["status"], json!("NothingMissing"));
    assert_eq!(ba_res[3]["tiers"], json!([]));

    // Verify in Postgres that slo_own still has ONLY its 2 custom team tiers.
    let own_names: Vec<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "ServiceLevelObjectiveErrorBudgetPolicyTier"
           WHERE "serviceLevelObjectiveId" = $1 AND "deletedAt" IS NULL
           ORDER BY "name" ASC"#,
    )
    .bind(slo_own)
    .fetch_all(&pool)
    .await?;
    assert_eq!(own_names, vec!["Team Stop", "Team Warn"]);

    pool.close().await;
    Ok(())
}

// ============================================================================
// #16393 (R2-T3-12): Calendar Feed /publish Preserves Token & /rotate 404s Unpublished
// ============================================================================

#[tokio::test]
async fn r2_t3_12_calendar_feeds_publish_preserves_token_and_rotate_404_when_unpublished(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;
    let sched_id = insert_schedule(&pool, project_id, "Primary On-Call").await?;

    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        },
    );
    let executor = Arc::new(InMemoryDataSourceExecutor::default());
    let state = Arc::new(
        pg_parts_with_executor(pool.clone(), None, executor).with_hooked_service(Arc::new(service)),
    );
    let resolver = Arc::new(InMemoryAuthResolver::default());
    let owner_id = Uuid::new_v4();
    let (owner_auth, tenant) = issue_user_headers(
        &resolver,
        owner_id,
        project_id,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    let hdrs = [
        ("authorization", owner_auth.as_str()),
        ("tenantid", tenant.as_str()),
    ];
    let router = build_api_router(
        Arc::clone(&state),
        PlatformAuth::new(resolver as Arc<dyn AuthResolver>),
    );

    let feed_routes: [(String, String, &'static str, &'static str, &'static str); 3] = [
        (
            format!("/api/on-call-calendar/schedule-feed/{sched_id}/publish"),
            format!("/api/on-call-calendar/schedule-feed/{sched_id}/rotate"),
            r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleCalendarFeed" WHERE "projectId" = $1"#,
            r#"UPDATE "OnCallDutyPolicyScheduleCalendarFeed" SET "isEnabled" = FALSE WHERE "projectId" = $1"#,
            "This schedule has no shared calendar feed yet. Publish one first.",
        ),
        (
            "/api/on-call-calendar/project-feed/publish".to_string(),
            "/api/on-call-calendar/project-feed/rotate".to_string(),
            r#"SELECT COUNT(*) FROM "ProjectOnCallCalendarFeed" WHERE "projectId" = $1"#,
            r#"UPDATE "ProjectOnCallCalendarFeed" SET "isEnabled" = FALSE WHERE "projectId" = $1"#,
            "This project has no shared calendar feed yet. Publish one first.",
        ),
        (
            "/api/scheduled-maintenance-calendar/project-feed/publish".to_string(),
            "/api/scheduled-maintenance-calendar/project-feed/rotate".to_string(),
            r#"SELECT COUNT(*) FROM "ScheduledMaintenanceCalendarFeed" WHERE "projectId" = $1"#,
            r#"UPDATE "ScheduledMaintenanceCalendarFeed" SET "isEnabled" = FALSE WHERE "projectId" = $1"#,
            "This project has no calendar link for scheduled maintenance yet. Publish one first.",
        ),
    ];

    for (kinds_before, (publish_path, rotate_path, count_sql, disable_sql, expected_404_msg)) in
        feed_routes.iter().enumerate()
    {
        // 1. Rotating before publishing MUST return 404 NotFound with Node's message and insert 0 rows!
        let rotate_unpublished =
            send_json(&router, Method::POST, rotate_path, &hdrs, &json!({})).await?;
        assert_eq!(
            rotate_unpublished.status,
            StatusCode::NOT_FOUND,
            "rotate before publish must 404 on {rotate_path}"
        );
        assert!(
            rotate_unpublished.text()?.contains(expected_404_msg),
            "unexpected 404 body on {rotate_path}"
        );
        let count_before: i64 = sqlx::query_scalar(*count_sql)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(count_before, 0, "unpublished rotate must not create a row");

        // 2. First /publish creates a live feed with a token URL.
        let pub1 = send_json(&router, Method::POST, publish_path, &hdrs, &json!({})).await?;
        assert_eq!(pub1.status, StatusCode::OK, "first publish {publish_path}");
        let pub1_json = pub1.json()?;
        assert_eq!(pub1_json["exists"], json!(true));
        assert_eq!(pub1_json["isEnabled"], json!(true));
        let url1 = pub1_json["urls"]["https"]
            .as_str()
            .ok_or("https url")?
            .to_string();
        let hint1 = pub1_json["tokenHint"]
            .as_str()
            .ok_or("tokenHint")?
            .to_string();
        // The audit log says who made this calendar readable without signing in.
        let published = audit.events();
        assert_eq!(published.len(), kinds_before + 1, "{publish_path}");
        let entry = published.last().ok_or("no entry")?;
        assert!(count_sql.contains(&format!("\"{}\"", entry.table_name)));
        assert_eq!(entry.operation, "create");
        assert_eq!(entry.tenant_id, Some(project_id.to_string()));
        assert_eq!(entry.user_id, Some(owner_id.to_string()));

        // 3. Second /publish MUST preserve the exact live token & URL (NOT rotate!).
        let pub2 = send_json(&router, Method::POST, publish_path, &hdrs, &json!({})).await?;
        assert_eq!(pub2.status, StatusCode::OK, "second publish {publish_path}");
        let pub2_json = pub2.json()?;
        assert_eq!(
            pub2_json["urls"]["https"].as_str(),
            Some(url1.as_str()),
            "calling /publish twice must preserve existing live token on {publish_path}"
        );
        assert_eq!(pub2_json["tokenHint"].as_str(), Some(hint1.as_str()));
        // It changed nothing, so there is no entry of it.
        assert_eq!(audit.events().len(), kinds_before + 1, "{publish_path}");
        assert_eq!(audit.updates().len(), 2 * kinds_before, "{publish_path}");

        // 4. Disable the feed in PG, prime calendar_feed_cache, then call /publish:
        //    must re-enable isEnabled=true, preserve the exact token/URL, AND purge cache!
        sqlx::query(*disable_sql)
            .bind(project_id)
            .execute(&pool)
            .await?;
        state
            .calendar_feed_cache
            .keep_body(
                "r2-t3-12-probe-publish",
                &CachedCalendarBody {
                    body: "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".to_string(),
                    etag: "\"v1\"".to_string(),
                    last_modified: Utc::now(),
                    truncated: false,
                },
            )
            .await;
        assert!(state
            .calendar_feed_cache
            .body("r2-t3-12-probe-publish")
            .await
            .is_some());

        let pub3 = send_json(&router, Method::POST, publish_path, &hdrs, &json!({})).await?;
        assert_eq!(pub3.status, StatusCode::OK, "re-enable {publish_path}");
        let pub3_json = pub3.json()?;
        assert_eq!(pub3_json["isEnabled"], json!(true));
        assert_eq!(
            pub3_json["urls"]["https"].as_str(),
            Some(url1.as_str()),
            "re-enabling via /publish must preserve live token on {publish_path}"
        );
        assert!(
            state
                .calendar_feed_cache
                .body("r2-t3-12-probe-publish")
                .await
                .is_none(),
            "/publish must purge calendar_feed_cache"
        );
        let told = audit.updates();
        assert_eq!(told.len(), 2 * kinds_before + 1, "{publish_path}: {told:?}");
        let turned_on = told.last().ok_or("no entry")?;
        assert_eq!(turned_on.event.record_id, entry.record_id);
        assert_eq!(turned_on.event.user_id, Some(owner_id.to_string()));
        assert_eq!(json!(turned_on.before), json!({ "isEnabled": false }));
        assert_eq!(json!(turned_on.after), json!({ "isEnabled": true }));

        // 5. /rotate on the now-published feed returns 200 OK with a NEW URL and purges cache!
        state
            .calendar_feed_cache
            .keep_body(
                "r2-t3-12-probe-rotate",
                &CachedCalendarBody {
                    body: "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".to_string(),
                    etag: "\"v2\"".to_string(),
                    last_modified: Utc::now(),
                    truncated: false,
                },
            )
            .await;
        let rot = send_json(&router, Method::POST, rotate_path, &hdrs, &json!({})).await?;
        assert_eq!(rot.status, StatusCode::OK, "rotate {rotate_path}");
        let rot_json = rot.json()?;
        let url_rot = rot_json["urls"]["https"]
            .as_str()
            .ok_or("rotated https url")?;
        assert_ne!(
            url_rot,
            url1.as_str(),
            "/rotate must mint a fresh token on {rotate_path}"
        );
        assert!(
            rot_json["previousTokenExpiresAt"].is_string(),
            "/rotate must record previousTokenExpiresAt grace period"
        );
        assert!(
            state
                .calendar_feed_cache
                .body("r2-t3-12-probe-rotate")
                .await
                .is_none(),
            "/rotate must purge calendar_feed_cache"
        );

        // 6. The audit log says who ended the old link, by its hint and never the link itself.
        let told = audit.updates();
        assert_eq!(told.len(), 2 * kinds_before + 2, "{rotate_path}: {told:?}");
        let told = told.last().ok_or("no entry")?;
        assert!(count_sql.contains(&format!("\"{}\"", told.event.table_name)));
        assert_eq!(told.event.tenant_id, Some(project_id.to_string()));
        assert_eq!(told.event.user_id, Some(owner_id.to_string()));
        assert_eq!(
            told.after.keys().collect::<Vec<_>>(),
            ["rotatedAt", "tokenHint"]
        );
        assert_eq!(told.before["tokenHint"], json!(hint1));
        assert_eq!(told.after["tokenHint"], rot_json["tokenHint"]);
        assert_eq!(told.include_columns, ["tokenHint", "rotatedAt"]);
        let everything = format!("{:?} {:?}", audit.events(), audit.updates());
        for link in [url1.as_str(), url_rot] {
            let secret = link.split(['/', '.']).max_by_key(|part| part.len());
            let secret = secret.filter(|part| part.len() > 20).ok_or("no secret")?;
            assert!(!everything.contains(secret));
        }
    }

    pool.close().await;
    Ok(())
}

// ============================================================================
// #16394 (R2-T3-13): Matrix Appservice Auth, Mattermost Path Encoding, DB Errors
// ============================================================================

#[tokio::test]
async fn r2_t3_13_workspaces_matrix_appservice_auth_mattermost_encoding_and_db_errors() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let _allow_priv = EnvVarGuard::set("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true");
    let _allow_list = EnvVarGuard::set("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");

    let recorded_uris: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_channels_uris = Arc::clone(&recorded_uris);
    let recorded_email_uris = Arc::clone(&recorded_uris);

    let mock_server = Router::new()
        .route(
            "/_matrix/client/v3/account/whoami",
            get(|| async { Json(json!({ "user_id": "@ou-bot:matrix.test" })) }),
        )
        .route(
            "/api/v4/users/me",
            get(|| async { Json(json!({ "id": "mm-bot-1" })) }),
        )
        .route(
            "/api/v4/users/me/teams",
            get(|| async {
                Json(json!([{
                    "id": "team/../admin?evil=1#frag",
                    "name": "tricky",
                    "display_name": "Tricky Team"
                }]))
            }),
        )
        .route(
            "/api/v4/teams/{team_id}/channels",
            get(move |uri: Uri| {
                let sink = Arc::clone(&recorded_channels_uris);
                async move {
                    sink.lock().push(uri.to_string());
                    Json(json!([{ "id": "ch-1", "display_name": "Alerts" }]))
                }
            }),
        )
        .route(
            "/api/v4/users/email/{email}",
            get(move |uri: Uri| {
                let sink = Arc::clone(&recorded_email_uris);
                async move {
                    sink.lock().push(uri.to_string());
                    Json(json!({
                        "id": "mm-alice-1",
                        "username": "alice_ops",
                        "email": "alice+ops/1?x=1#frag@acme.test"
                    }))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mock_addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_server).await;
    });
    let mock_base = format!("http://{mock_addr}");

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;
    let tricky_email = "alice+ops/1?x=1#frag@acme.test";
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified")
           VALUES ($1, 1, $2, $3, TRUE)"#,
    )
    .bind(user_id)
    .bind(tricky_email)
    .bind(format!("alice-mm-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    let r2_cfg = PlatformConfig {
        is_billing_enabled: false,
        ..PlatformConfig::default()
    };
    let r2_store = PgPlatformStore::new(pool.clone(), &r2_cfg);
    let r2_oauth = ou_domain_platform::video_call_oauth::LiveVideoCallOAuthProvider::new(
        ou_domain_platform::video_call_oauth::VideoCallOAuthConfig {
            zoom: Some(
                ou_domain_platform::video_call_oauth::VideoCallAppCredentials {
                    client_id: "zoom-r2-cid".into(),
                    client_secret: "zoom-r2-csec".into(),
                    tenant_id: None,
                },
            ),
            ..ou_domain_platform::video_call_oauth::VideoCallOAuthConfig::default()
        },
    );
    let state = Arc::new(PlatformDomainState::with_components(
        r2_cfg,
        Arc::new(r2_store),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(r2_oauth),
    ));
    let resolver = Arc::new(InMemoryAuthResolver::default());
    let (owner_auth, tenant) = issue_user_headers(
        &resolver,
        user_id,
        project_id,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    let hdrs = [
        ("authorization", owner_auth.as_str()),
        ("tenantid", tenant.as_str()),
    ];
    let router = build_api_router(
        Arc::clone(&state),
        PlatformAuth::new(resolver.clone() as Arc<dyn AuthResolver>),
    );

    // 1. Matrix appservice transaction before connect -> 403 M_FORBIDDEN.
    let txn_disconnected = send_json(
        &router,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/transactions/txn-0"),
        &[],
        &json!({ "events": [] }),
    )
    .await?;
    assert_eq!(txn_disconnected.status, StatusCode::FORBIDDEN);
    assert_eq!(txn_disconnected.json()?["errcode"], json!("M_FORBIDDEN"));

    // Connect Matrix WITHOUT appserviceHsToken -> 403 M_FORBIDDEN.
    let mx_no_hs = send_json(
        &router,
        Method::POST,
        "/api/matrix/connect",
        &hdrs,
        &json!({ "homeserverUrl": mock_base, "accessToken": "mx-bot-tok" }),
    )
    .await?;
    assert_eq!(mx_no_hs.status, StatusCode::OK);
    let txn_unconfigured = send_json(
        &router,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/transactions/txn-1"),
        &[("authorization", "Bearer any-token")],
        &json!({ "events": [] }),
    )
    .await?;
    assert_eq!(txn_unconfigured.status, StatusCode::FORBIDDEN);
    assert_eq!(txn_unconfigured.json()?["errcode"], json!("M_FORBIDDEN"));

    // Reconnect Matrix WITH appserviceHsToken.
    let hs_secret = "hs-secret-token-r2-t3-13";
    let mx_with_hs = send_json(
        &router,
        Method::POST,
        "/api/matrix/connect",
        &hdrs,
        &json!({
            "homeserverUrl": mock_base,
            "accessToken": "mx-bot-tok",
            "appserviceHsToken": hs_secret,
        }),
    )
    .await?;
    assert_eq!(mx_with_hs.status, StatusCode::OK);

    // Missing token -> 401 M_MISSING_TOKEN.
    let txn_missing = send_json(
        &router,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/_matrix/app/v1/transactions/txn-2"),
        &[],
        &json!({ "events": [] }),
    )
    .await?;
    assert_eq!(txn_missing.status, StatusCode::UNAUTHORIZED);
    assert_eq!(txn_missing.json()?["errcode"], json!("M_MISSING_TOKEN"));

    // Wrong token -> 401 M_UNKNOWN_TOKEN (A4-T3-18).
    let txn_wrong = send_json(
        &router,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/_matrix/app/v1/transactions/txn-2"),
        &[("authorization", "Bearer wrong-hs-token")],
        &json!({ "events": [] }),
    )
    .await?;
    assert_eq!(txn_wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(txn_wrong.json()?["errcode"], json!("M_UNKNOWN_TOKEN"));

    // Valid Bearer token -> 200 OK counting only valid non-bot room events; replay -> duplicate=true!
    let txn_payload = json!({
        "events": [
            { "type": "m.room.message", "room_id": "!warroom:matrix.test", "sender": "@alice:matrix.test" },
            { "type": "m.room.message", "room_id": "!warroom:matrix.test", "sender": "@ou-bot:matrix.test" }
        ]
    });
    let txn_ok = send_json(
        &router,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/_matrix/app/v1/transactions/txn-valid-1"),
        &[("authorization", &format!("Bearer {hs_secret}"))],
        &txn_payload,
    )
    .await?;
    assert_eq!(txn_ok.status, StatusCode::OK);
    assert_eq!(
        txn_ok.json()?,
        json!({ "processed": 1, "executed": 0, "duplicate": false })
    );

    let txn_dup = send_json(
        &router,
        Method::PUT,
        &format!(
            "/api/matrix/appservice/{project_id}/transactions/txn-valid-1?access_token={hs_secret}"
        ),
        &[],
        &txn_payload,
    )
    .await?;
    assert_eq!(txn_dup.status, StatusCode::OK);
    assert_eq!(
        txn_dup.json()?,
        json!({ "processed": 0, "executed": 0, "duplicate": true })
    );

    // 2. Mattermost path segment encoding prevents traversal/query injection on teamId and email.
    let tricky_team = "team/../admin?evil=1#frag";
    let mm_connect = send_json(
        &router,
        Method::POST,
        "/api/mattermost/connect",
        &hdrs,
        &json!({
            "serverUrl": mock_base,
            "accessToken": "mm-tok",
            "teamId": tricky_team,
            "teamName": "Tricky Team",
        }),
    )
    .await?;
    assert_eq!(mm_connect.status, StatusCode::OK);

    let mm_channels = send(
        &router,
        Method::GET,
        "/api/mattermost/channels",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(mm_channels.status, StatusCode::OK);
    assert_eq!(mm_channels.json()?["channels"][0]["id"], json!("ch-1"));

    let mm_suggestion = send(
        &router,
        Method::GET,
        "/api/mattermost/account-suggestion",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(mm_suggestion.status, StatusCode::OK);
    assert_eq!(mm_suggestion.json()?["username"], json!("alice_ops"));

    let uris = recorded_uris.lock().clone();
    assert_eq!(
        uris.len(),
        2,
        "expected 2 Mattermost upstream calls: {uris:?}"
    );
    assert_eq!(
        uris[0],
        "/api/v4/teams/team%2F%2E%2E%2Fadmin%3Fevil%3D1%23frag/channels?per_page=200"
    );
    assert_eq!(
        uris[1],
        "/api/v4/users/email/alice%2Bops%2F1%3Fx%3D1%23frag%40acme%2Etest"
    );

    // 3. DB error propagation: close the pool so every DB read/write fails with sqlx::Error::PoolClosed,
    //    and verify all workspace handlers return 500 Internal Server Error instead of swallowing errors!
    pool.close().await;

    for (method, path, body) in [
        (Method::GET, "/api/mattermost/connected-teams", None),
        (
            Method::PUT,
            "/api/mattermost/default-team",
            Some(json!({ "teamId": "team-1" })),
        ),
        (Method::GET, "/api/mattermost/channels", None),
        (
            Method::POST,
            "/api/mattermost/channels/test",
            Some(json!({ "channelId": "ch000000000000000000000001" })),
        ),
        (Method::GET, "/api/mattermost/account-suggestion", None),
        (Method::GET, "/api/microsoft-teams/channels?teamId=t1", None),
        (Method::GET, "/api/microsoft-teams/chats", None),
        (
            Method::POST,
            "/api/microsoft-teams/channels/test",
            Some(json!({ "teamId": "t1", "channelId": "c1" })),
        ),
        (
            Method::GET,
            "/api/video-call-connection/zoom-transcript-reconnect",
            None,
        ),
    ] {
        let resp = match body {
            Some(ref payload) => send_json(&router, method.clone(), path, &hdrs, payload).await?,
            None => send(&router, method.clone(), path, &hdrs, None).await?,
        };
        assert_eq!(
            resp.status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{method} {path} must return 500 on DB failure instead of swallowing error"
        );
    }

    let txn_db_err = send_json(
        &router,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/transactions/txn-db-err"),
        &[("authorization", &format!("Bearer {hs_secret}"))],
        &json!({ "events": [] }),
    )
    .await?;
    assert_eq!(
        txn_db_err.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "Matrix appservice transaction must return 500 on DB failure"
    );

    Ok(())
}

/// Regression for #21739 and #21740 on the live public dashboard HTTP routes:
/// - Saved empty filter rows (`""`, `Includes([])`) filter nothing on `/metrics-aggregate`
///   both alone and beside a second chart with a real value on the same key (#21739).
/// - Typing into an unrelated `Text` variable on the toolbar does not fail `/slo-history-aggregate`
///   for an SLO chart that follows its own toolbar variable (#21740).
#[tokio::test]
async fn public_dashboard_empty_filters_and_unrelated_text_variable_succeed() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, ch_client) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "MetricItemV3",
            "MetricItemAggMV1m",
            "MetricItemAggMV1m_mv",
            "SloHistory",
        ])
        .await?
    );

    let project_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;
    let slo_id = insert_slo(&pool, project_id, "Checkout Availability").await?;
    let dash_id = Uuid::new_v4();
    let slo_chart_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();

    let view_config = json!({
        "variables": [
            {
                "id": "v-slo",
                "name": "slo",
                "label": "SLO",
                "type": "Telemetry Attribute",
                "attributeKey": "slo.name"
            },
            {
                "id": "v-host",
                "name": "host",
                "label": "Host",
                "type": "Text",
                "selectedValue": "web-1"
            }
        ],
        "components": [
            {
                "componentId": Uuid::new_v4().to_string(),
                "componentType": "Chart",
                "arguments": {
                    "metricQueryConfig": {
                        "metricQueryData": {
                            "filterData": {
                                "metricName": "http.requests",
                                "attributes": { "http.method": "" }
                            }
                        }
                    }
                }
            },
            {
                "componentId": Uuid::new_v4().to_string(),
                "componentType": "Chart",
                "arguments": {
                    "metricQueryConfig": {
                        "metricQueryData": {
                            "filterData": {
                                "metricName": "events.delta",
                                "attributes": { "region": { "_type": "Includes", "value": [] } }
                            }
                        }
                    }
                }
            },
            {
                "componentId": Uuid::new_v4().to_string(),
                "componentType": "Chart",
                "arguments": {
                    "metricQueryConfig": {
                        "metricQueryData": {
                            "filterData": {
                                "metricName": "events.delta",
                                "attributes": { "region": "eu" }
                            }
                        }
                    }
                }
            },
            {
                "componentId": slo_chart_id.to_string(),
                "componentType": "Slo",
                "arguments": {
                    "displayType": "Chart",
                    "serviceLevelObjectiveVariableId": "v-slo",
                    "sloMetric": "Sli"
                }
            }
        ]
    });

    sqlx::query(
        r#"INSERT INTO "Dashboard" (
               "_id", "projectId", "name", "slug", "isPublicDashboard", "isArchived",
               "enableMasterPassword", "requireSignIn", "dashboardViewConfig",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Public Filters & SLO', $3, TRUE, FALSE, FALSE, FALSE, $4, 1, 'System', NOW(), NOW())"#,
    )
    .bind(dash_id)
    .bind(project_id)
    .bind(format!("pub-filters-slo-{}", dash_id.simple()))
    .bind(&view_config)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let ts = (now - Duration::minutes(5))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let ret = (now + Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.MetricItemV3 \
             (projectId, primaryEntityId, name, time, metricPointType, value, attributes, attributeKeys, retentionDate) VALUES \
             ('{project_id}', '{svc_id}', 'http.requests', '{ts}', 'Sum', 100.0, {{'http.method': 'GET'}}, ['http.method'], '{ret}'), \
             ('{project_id}', '{svc_id}', 'http.requests', '{ts}', 'Sum', 250.0, {{'http.method': 'POST'}}, ['http.method'], '{ret}'), \
             ('{project_id}', '{svc_id}', 'events.delta', '{ts}', 'Sum', 40.0, {{'region': 'eu'}}, ['region'], '{ret}'), \
             ('{project_id}', '{svc_id}', 'events.delta', '{ts}', 'Sum', 60.0, {{'region': 'us'}}, ['region'], '{ret}')",
            ch_client.database()
        ))
        .await?;

    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.SloHistory \
             (projectId, sloId, metricName, bucketStart, value, version, _id, createdAt) VALUES \
             ('{project_id}', '{slo_id}', 'sli.percent', '{ts}', 99.9, 1, '{}', '{ts}')",
            ch_client.database(),
            Uuid::new_v4()
        ))
        .await?;

    let state = pg_state_with_executor(
        pool.clone(),
        Some(ch_client),
        Arc::new(InMemoryDataSourceExecutor::default()),
    );
    let router = common::router(state);
    let start_iso = (now - Duration::hours(1)).to_rfc3339();
    let end_iso = (now + Duration::minutes(5)).to_rfc3339();
    let metrics_uri = format!("/api/dashboard/metrics-aggregate/{dash_id}");

    // 1. Single chart with blank `http.method: ""` returns all 350 requests (not 0).
    let http_resp = send_json(
        &router,
        Method::POST,
        &metrics_uri,
        &[],
        &json!({
            "aggregateBy": {
                "query": { "name": "http.requests" },
                "aggregationType": "Sum",
                "startTimestamp": start_iso,
                "endTimestamp": end_iso
            }
        }),
    )
    .await?;
    assert_eq!(
        http_resp.status,
        StatusCode::OK,
        "http.requests aggregate failed: {}",
        http_resp.text()?
    );
    let http_sum: f64 = http_resp.json()?["data"]
        .as_array()
        .ok_or("data array")?
        .iter()
        .filter_map(|row| row["value"].as_f64())
        .sum();
    assert!(
        (http_sum - 350.0).abs() < 0.01,
        "expected 350.0, got {http_sum}"
    );

    // 2. Chart A with empty `Includes([])` on `events.delta` returns 200 with all 100 (eu + us).
    let delta_all_resp = send_json(
        &router,
        Method::POST,
        &metrics_uri,
        &[],
        &json!({
            "aggregateBy": {
                "query": { "name": "events.delta" },
                "aggregationType": "Sum",
                "startTimestamp": start_iso,
                "endTimestamp": end_iso
            }
        }),
    )
    .await?;
    assert_eq!(
        delta_all_resp.status,
        StatusCode::OK,
        "events.delta unfiltered aggregate failed: {}",
        delta_all_resp.text()?
    );
    let delta_all_sum: f64 = delta_all_resp.json()?["data"]
        .as_array()
        .ok_or("data array")?
        .iter()
        .filter_map(|row| row["value"].as_f64())
        .sum();
    assert!(
        (delta_all_sum - 100.0).abs() < 0.01,
        "expected 100.0, got {delta_all_sum}"
    );

    // 3. Chart B with `region: "eu"` returns 200 with 40.
    let delta_eu_resp = send_json(
        &router,
        Method::POST,
        &metrics_uri,
        &[],
        &json!({
            "aggregateBy": {
                "query": { "name": "events.delta", "attributes": { "region": "eu" } },
                "aggregationType": "Sum",
                "startTimestamp": start_iso,
                "endTimestamp": end_iso
            }
        }),
    )
    .await?;
    assert_eq!(
        delta_eu_resp.status,
        StatusCode::OK,
        "events.delta region=eu aggregate failed: {}",
        delta_eu_resp.text()?
    );
    let delta_eu_sum: f64 = delta_eu_resp.json()?["data"]
        .as_array()
        .ok_or("data array")?
        .iter()
        .filter_map(|row| row["value"].as_f64())
        .sum();
    assert!(
        (delta_eu_sum - 40.0).abs() < 0.01,
        "expected 40.0, got {delta_eu_sum}"
    );

    // 4. SLO chart following `v-slo` returns 200 when visitor types "web-2" into Text var "Host".
    let slo_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/dashboard/slo-history-aggregate/{dash_id}"),
        &[],
        &json!({
            "componentId": slo_chart_id.to_string(),
            "variables": [
                { "id": "v-slo", "selectedValue": "Checkout Availability", "selectedValues": [] },
                { "id": "v-host", "selectedValue": "web-2", "selectedValues": [] }
            ],
            "aggregateBy": { "startTimestamp": start_iso, "endTimestamp": end_iso }
        }),
    )
    .await?;
    assert_eq!(
        slo_resp.status,
        StatusCode::OK,
        "typing into unrelated Text variable must not fail SLO history: {}",
        slo_resp.text()?
    );
    let slo_points = slo_resp.json()?["data"]
        .as_array()
        .cloned()
        .ok_or("slo data array")?;
    assert_eq!(slo_points.len(), 1, "expected 1 SLO history point");
    let slo_val = slo_points[0]["value"].as_f64().ok_or("slo value")?;
    assert!(
        (slo_val - 99.9).abs() < 0.01,
        "expected 99.9, got {slo_val}"
    );

    pool.close().await;
    Ok(())
}
