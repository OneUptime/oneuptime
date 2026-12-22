//! Audit Round 2 — Track 3 (`T3_PLATFORM_A`) comprehensive negative security, RBAC, and
//! cross-tenant isolation tests for all 6 Wave 1 P0 vulnerabilities (#16348, #16349, #16350,
//! #16351, #16352, #16353, #16468).

use crate::common::{self, send, send_json, TestResult};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_crypto::encrypt as encrypt_secret;
use ou_db_pg::{PlanType, UserPermission, UserTenantAccessPermission};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::public_dashboard::PROJECT_METRICS_DATA_SOURCE_ID;
use ou_domain_platform::state::{
    DataSourceExecutor, DataSourceQueryRequest, DataSourceQueryResult, DataSourceRecord,
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState,
};
use ou_domain_platform::testing::ensure_project;
use ou_domain_platform::video_call_oauth::{
    LiveVideoCallOAuthProvider, VideoCallAppCredentials, VideoCallOAuthConfig,
    VideoCallOAuthTokenStore,
};
use ou_domain_platform::{build_router, PlatformAuth};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

struct EnvVarGuard {
    key: &'static str,
    prev: Option<String>,
}

impl EnvVarGuard {
    fn set(key: &'static str, value: &str) -> Self {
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
    let config = PlatformConfig {
        is_billing_enabled: false,
        ..PlatformConfig::default()
    };
    let mut store = PgPlatformStore::new(pool, &config);
    if let Some(client) = ch {
        store = store.with_clickhouse(client);
    }
    Arc::new(PlatformDomainState::with_components(
        config,
        Arc::new(store),
        executor,
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ))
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
                }),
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
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let resolver = Arc::new(InMemoryAuthResolver::default());
    let (auth_a, tenant_a) = issue_user_headers(
        &resolver,
        user_a,
        project_a,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    let router = build_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));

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
    let router = build_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));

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
        .and_then(|s| s.split_whitespace().next())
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
    assert!(mm_dms
        .lock()
        .first()
        .is_some_and(|m| m.contains("/api/mattermost/auth/user?state=")));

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

    let router = build_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));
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

    let router = build_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));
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

    // 4. Form-encoded POST (CSRF Content-Type) is rejected with 400!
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
    assert_eq!(form_post.status, StatusCode::BAD_REQUEST);

    pool.close().await;
    Ok(())
}
