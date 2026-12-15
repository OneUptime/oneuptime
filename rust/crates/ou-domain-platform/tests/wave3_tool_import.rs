//! Comprehensive integration and live-PostgreSQL tests for #14136
//! (`LiveImporterClient`: all 10 API adapters, Uptime Kuma upload parser,
//! SSRF egress guard, secret redaction, and PostgreSQL import + `ToolImportRecord`
//! idempotent deduplication).

mod common;

use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use common::{send_json, user_headers, TestResult};
use ou_domain_platform::live_tool_import::{json_nesting_depth, LiveImporterClient};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    ImporterClient, InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider,
    PlatformConfig, PlatformDomainState, PlatformStore, ToolImportSource,
};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

fn hdr(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

async fn start_mock_tools_server() -> TestResult<(String, tokio::task::JoinHandle<()>)> {
    let app = Router::new()
        // ---- OpsGenie ----
        .route(
            "/opsgenie/v2/account",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") != "GenieKey og-key-secret" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({"message": "bad og-key-secret"})));
                }
                (StatusCode::OK, Json(json!({"data": {"name": "Acme Opsgenie"}})))
            }),
        )
        .route(
            "/opsgenie/v2/users",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") != "GenieKey og-key-secret" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({"message": "denied"})));
                }
                (
                    StatusCode::OK,
                    Json(json!({"data": [{"id": "og-u1", "username": "alice@acme.test", "fullName": "Alice"}]})),
                )
            }),
        )
        .route(
            "/opsgenie/v2/teams",
            get(|| async {
                Json(json!({"data": [{"id": "og-t1", "name": "Core Platform", "description": "Infra"}]}))
            }),
        )
        .route(
            "/opsgenie/v2/schedules",
            get(|| async {
                Json(json!({"data": [{
                    "id": "og-s1",
                    "name": "Primary On-Call",
                    "timezone": "UTC",
                    "rotations": [{"name": "Day Shift", "type": "weekly"}, {"name": "Night Shift", "type": "daily"}]
                }]}))
            }),
        )
        .route(
            "/opsgenie/v2/escalations",
            get(|| async {
                Json(json!({"data": [{"id": "og-e1", "name": "Tier 1 Escalation"}]}))
            }),
        )
        .route(
            "/opsgenie/v1/services",
            get(|| async {
                Json(json!({"data": [{"id": "og-svc1", "name": "Billing API"}]}))
            }),
        )
        // ---- PagerDuty ----
        .route(
            "/pagerduty/users",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") != "Token token=pd-key-secret"
                    || !hdr(&h, "accept").contains("pagerduty")
                {
                    return (StatusCode::UNAUTHORIZED, Json(json!({"error": "bad auth"})));
                }
                (
                    StatusCode::OK,
                    Json(json!({"users": [{"id": "PD_U1", "name": "Bob", "email": "bob@acme.test"}]})),
                )
            }),
        )
        .route(
            "/pagerduty/teams",
            get(|| async { Json(json!({"teams": [{"id": "PD_T1", "name": "SRE"}]})) }),
        )
        .route(
            "/pagerduty/schedules",
            get(|| async {
                Json(json!({"schedules": [{"id": "PD_S1", "name": "SRE Primary", "time_zone": "UTC"}]}))
            }),
        )
        .route(
            "/pagerduty/escalation_policies",
            get(|| async {
                Json(json!({"escalation_policies": [{"id": "PD_E1", "name": "SRE Policy", "num_loops": 2}]}))
            }),
        )
        .route(
            "/pagerduty/services",
            get(|| async {
                Json(json!({"services": [{"id": "PD_SVC1", "name": "Checkout"}]}))
            }),
        )
        // ---- Incident.io ----
        .route(
            "/incidentio/v1/identity",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") != "Bearer inc-key-secret" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                (StatusCode::OK, Json(json!({"identity": {"name": "Acme Incident.io"}})))
            }),
        )
        .route(
            "/incidentio/v2/users",
            get(|| async {
                Json(json!({"users": [{"id": "inc-u1", "name": "Cara", "email": "cara@acme.test"}]}))
            }),
        )
        .route(
            "/incidentio/v3/teams",
            get(|| async { Json(json!({"teams": [{"id": "inc-t1", "name": "Payments"}]})) }),
        )
        .route(
            "/incidentio/v2/schedules",
            get(|| async { Json(json!({"schedules": [{"id": "inc-s1", "name": "Payments On-Call"}]})) }),
        )
        .route(
            "/incidentio/v2/escalation_paths",
            get(|| async { Json(json!({"escalation_paths": [{"id": "inc-p1", "name": "Payments Path"}]})) }),
        )
        .route(
            "/incidentio/v1/severities",
            get(|| async { Json(json!({"severities": [{"id": "sev-1", "name": "SEV1"}]})) }),
        )
        .route(
            "/incidentio/v1/incident_statuses",
            get(|| async { Json(json!({"incident_statuses": [{"id": "st-1", "name": "Investigating"}]})) }),
        )
        .route(
            "/incidentio/v2/incident_roles",
            get(|| async { Json(json!({"incident_roles": [{"id": "role-1", "name": "Lead"}]})) }),
        )
        .route(
            "/incidentio/v2/custom_fields",
            get(|| async { Json(json!({"custom_fields": [{"id": "cf-1", "name": "Region"}]})) }),
        )
        .route(
            "/incidentio/v3/catalog_types",
            get(|| async { Json(json!({"catalog_types": [{"id": "ct-svc", "name": "Service"}]})) }),
        )
        .route(
            "/incidentio/v3/catalog_entries",
            get(|| async { Json(json!({"catalog_entries": [{"id": "ce-1", "name": "Auth Service"}]})) }),
        )
        // ---- Splunk On-Call ----
        .route(
            "/splunk/api-public/v2/user",
            get(|h: HeaderMap| async move {
                if hdr(&h, "x-vo-api-id") != "vo-id-1" || hdr(&h, "x-vo-api-key") != "vo-key-secret" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                (
                    StatusCode::OK,
                    Json(json!({"users": [{"username": "dave", "email": "dave@acme.test", "firstName": "Dave", "lastName": "Ops"}]})),
                )
            }),
        )
        .route(
            "/splunk/api-public/v1/team",
            get(|| async { Json(json!([{"slug": "team-net", "name": "Networking"}])) }),
        )
        .route(
            "/splunk/api-public/v2/team/team-net/rotations",
            get(|| async { Json(json!({"rotations": [{"rotationGroupSlug": "rot-1", "label": "Net Primary"}]})) }),
        )
        .route(
            "/splunk/api-public/v1/policies",
            get(|| async { Json(json!({"policies": [{"policy": {"slug": "pol-1", "name": "Net Policy"}}]})) }),
        )
        // ---- Grafana OnCall ----
        .route(
            "/grafana/api/v1/users/",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") != "graf-token-secret" {
                    return (StatusCode::FORBIDDEN, Json(json!({"detail": "Invalid token."})));
                }
                (
                    StatusCode::OK,
                    Json(json!({"results": [{"id": "g-u1", "username": "eve", "email": "eve@acme.test"}]})),
                )
            }),
        )
        .route(
            "/grafana/api/v1/teams/",
            get(|| async { Json(json!({"results": [{"id": "g-t1", "name": "Observability"}]})) }),
        )
        .route(
            "/grafana/api/v1/schedules/",
            get(|| async { Json(json!({"results": [{"id": "g-s1", "name": "Obs Schedule"}]})) }),
        )
        .route(
            "/grafana/api/v1/escalation_chains/",
            get(|| async { Json(json!({"results": [{"id": "g-c1", "name": "Obs Chain"}]})) }),
        )
        // ---- UptimeRobot ----
        .route(
            "/uptimerobot/v3/user/me",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") != "Bearer ur-key-secret" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                (StatusCode::OK, Json(json!({"email": "ops@acme.test"})))
            }),
        )
        .route(
            "/uptimerobot/v3/monitors",
            get(|| async {
                Json(json!({"data": [
                    {"id": 101, "friendlyName": "Marketing Site", "type": "HTTP", "url": "https://acme.test", "status": "UP"},
                    {"id": 102, "friendlyName": "Edge Ping", "type": "PING", "url": "1.1.1.1", "status": "PAUSED"}
                ]}))
            }),
        )
        .route(
            "/uptimerobot/v3/psps",
            get(|| async { Json(json!({"data": [{"id": 201, "name": "Acme Public Status"}]})) }),
        )
        // ---- Atlassian Statuspage ----
        .route(
            "/statuspage/v1/pages",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") != "OAuth sp-key-secret" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                (
                    StatusCode::OK,
                    Json(json!([{"id": "sp-page-1", "name": "Acme Cloud Status", "page_description": "Live status"}])),
                )
            }),
        )
        .route(
            "/statuspage/v1/pages/sp-page-1/components",
            get(|| async {
                Json(json!([
                    {"id": "comp-1", "name": "REST API", "description": "Core API", "group": false},
                    {"id": "grp-1", "name": "Group Only", "group": true}
                ]))
            }),
        )
        .route(
            "/statuspage/v1/pages/sp-page-1/subscribers",
            get(|| async {
                Json(json!([{"id": "sub-1", "email": "customer@example.com"}]))
            }),
        )
        // ---- Better Stack ----
        .route(
            "/betterstack/api/v2/monitors",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") != "Bearer bs-key-secret" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                (
                    StatusCode::OK,
                    Json(json!({"data": [{"id": "bs-m1", "attributes": {"pronounceable_name": "App Web", "url": "https://app.acme.test", "monitor_type": "status", "team_name": "Acme BS"}}]})),
                )
            }),
        )
        .route(
            "/betterstack/api/v2/heartbeats",
            get(|| async {
                Json(json!({"data": [{"id": "bs-h1", "attributes": {"name": "Nightly Cron"}}]}))
            }),
        )
        .route(
            "/betterstack/api/v2/status-pages",
            get(|| async {
                Json(json!({"data": [{"id": "bs-sp1", "attributes": {"company_name": "BS Status"}}]}))
            }),
        )
        .route(
            "/betterstack/api/v2/status-pages/bs-sp1/resources",
            get(|| async {
                Json(json!({"data": [{"id": "bs-r1", "attributes": {"public_name": "App Web", "resource_id": "bs-m1"}}]}))
            }),
        )
        .route(
            "/betterstack/api/v2/status-pages/bs-sp1/subscribers",
            get(|| async {
                Json(json!({"data": [{"id": "bs-sub1", "attributes": {"email": "bs-sub@example.com"}}]}))
            }),
        )
        // ---- Pingdom ----
        .route(
            "/pingdom/api/3.1/checks",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") != "Bearer ping-key-secret" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                (
                    StatusCode::OK,
                    Json(json!({"checks": [
                        {"id": 501, "name": "Docs HTTPS", "hostname": "docs.acme.test", "type": "http", "paused": false},
                        {"id": 502, "name": "SMTP Port", "hostname": "mail.acme.test", "type": "tcp", "paused": true}
                    ]})),
                )
            }),
        )
        // ---- StatusCake ----
        .route(
            "/statuscake/v1/uptime",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") != "Bearer sc-key-secret" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                }
                (
                    StatusCode::OK,
                    Json(json!({"data": [{"id": "sc-1", "name": "Landing", "website_url": "https://acme.test", "test_type": "HTTP", "paused": false}]})),
                )
            }),
        )
        .route(
            "/statuscake/v1/ssl",
            get(|| async {
                Json(json!({"data": [{"id": "sc-ssl-1", "website_url": "https://acme.test"}]}))
            }),
        )
        .route(
            "/statuscake/v1/heartbeat",
            get(|| async {
                Json(json!({"data": [{"id": "sc-hb-1", "name": "Backup Heartbeat"}]}))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle))
}

fn local_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    }
}

#[tokio::test]
async fn all_11_tool_import_adapters_read_and_normalize_resources() -> TestResult {
    let (base, task) = start_mock_tools_server().await?;

    let client = LiveImporterClient::new(None, local_ssrf_policy())
        .with_base_url_override(ToolImportSource::OpsGenie, format!("{base}/opsgenie"))
        .with_base_url_override(ToolImportSource::PagerDuty, format!("{base}/pagerduty"))
        .with_base_url_override(ToolImportSource::IncidentIo, format!("{base}/incidentio"))
        .with_base_url_override(ToolImportSource::SplunkOnCall, format!("{base}/splunk"))
        .with_base_url_override(ToolImportSource::UptimeRobot, format!("{base}/uptimerobot"))
        .with_base_url_override(
            ToolImportSource::AtlassianStatuspage,
            format!("{base}/statuspage"),
        )
        .with_base_url_override(ToolImportSource::BetterStack, format!("{base}/betterstack"))
        .with_base_url_override(ToolImportSource::Pingdom, format!("{base}/pingdom"))
        .with_base_url_override(ToolImportSource::StatusCake, format!("{base}/statuscake"));

    // 1. OpsGenie
    let og = client
        .read_from_api(
            ToolImportSource::OpsGenie,
            Some("US"),
            "og-key-secret",
            None,
            None,
        )
        .await?;
    assert_eq!(og.account_name, "Acme Opsgenie");
    assert_eq!(og.total_items, 5);

    // 2. PagerDuty
    let pd = client
        .read_from_api(
            ToolImportSource::PagerDuty,
            Some("EU"),
            "pd-key-secret",
            None,
            None,
        )
        .await?;
    assert_eq!(pd.total_items, 5);

    // 3. Incident.io
    let inc = client
        .read_from_api(
            ToolImportSource::IncidentIo,
            None,
            "inc-key-secret",
            None,
            None,
        )
        .await?;
    assert_eq!(inc.account_name, "Acme Incident.io");
    assert_eq!(inc.total_items, 9);

    // 4. Splunk On-Call (missing apiKeyId refused; valid credentials succeed)
    assert!(client
        .read_from_api(
            ToolImportSource::SplunkOnCall,
            None,
            "vo-key-secret",
            None,
            None
        )
        .await
        .is_err());
    let splunk = client
        .read_from_api(
            ToolImportSource::SplunkOnCall,
            None,
            "vo-key-secret",
            Some("vo-id-1"),
            None,
        )
        .await?;
    assert_eq!(splunk.total_items, 4);

    // 5. Grafana OnCall (user-supplied apiUrl; SSRF blocks loopback under strict policy!)
    let strict = LiveImporterClient::new(None, SsrfPolicy::default());
    let blocked = strict
        .read_from_api(
            ToolImportSource::GrafanaOnCall,
            None,
            "graf-token-secret",
            None,
            Some(&format!("{base}/grafana")),
        )
        .await;
    assert!(blocked.is_err());
    assert!(blocked.err().unwrap_or_default().contains("egress guard"));

    let graf = client
        .read_from_api(
            ToolImportSource::GrafanaOnCall,
            None,
            "graf-token-secret",
            None,
            Some(&format!("{base}/grafana")),
        )
        .await?;
    assert_eq!(graf.total_items, 4);

    // 6. UptimeRobot
    let ur = client
        .read_from_api(
            ToolImportSource::UptimeRobot,
            None,
            "ur-key-secret",
            None,
            None,
        )
        .await?;
    assert_eq!(ur.account_name, "ops@acme.test");
    assert_eq!(ur.total_items, 3);

    // 7. Atlassian Statuspage
    let sp = client
        .read_from_api(
            ToolImportSource::AtlassianStatuspage,
            None,
            "sp-key-secret",
            None,
            None,
        )
        .await?;
    assert_eq!(sp.account_name, "Acme Cloud Status");
    assert_eq!(sp.total_items, 3); // 1 component monitor + 1 status page + 1 subscriber

    // 8. Better Stack
    let bs = client
        .read_from_api(
            ToolImportSource::BetterStack,
            None,
            "bs-key-secret",
            None,
            None,
        )
        .await?;
    assert_eq!(bs.account_name, "Acme BS");
    assert_eq!(bs.total_items, 4); // 1 monitor + 1 heartbeat + 1 status page + 1 subscriber

    // 9. Pingdom
    let ping = client
        .read_from_api(
            ToolImportSource::Pingdom,
            None,
            "ping-key-secret",
            None,
            None,
        )
        .await?;
    assert_eq!(ping.total_items, 2);

    // 10. StatusCake
    let sc = client
        .read_from_api(
            ToolImportSource::StatusCake,
            None,
            "sc-key-secret",
            None,
            None,
        )
        .await?;
    assert_eq!(sc.total_items, 3); // 1 uptime + 1 ssl + 1 heartbeat

    // 11. Uptime Kuma upload parser (skips groups, strips passwords, emits SSL monitor, depth check)
    let kuma_backup = json!({
        "version": "1.23.0",
        "monitorList": [
            {"id": 1, "name": "Prod Folder", "type": "group"},
            {
                "id": 2,
                "name": "API Health",
                "type": "http",
                "url": "https://api.acme.test/health",
                "expiryNotification": true,
                "basic_auth_user": "admin",
                "basic_auth_pass": "top-secret-kuma-pass",
                "active": true
            },
            {"id": 3, "name": "Edge Ping", "type": "ping", "hostname": "1.1.1.1", "active": false},
            {"id": 4, "name": "Inverted", "type": "http", "url": "https://inv.test", "upsideDown": true}
        ]
    })
    .to_string();
    let kuma = client
        .read_from_upload(
            ToolImportSource::UptimeKuma,
            "kuma-backup.json",
            &kuma_backup,
        )
        .await?;
    assert_eq!(kuma.account_name, "kuma-backup.json");
    assert_eq!(kuma.total_items, 4); // API Health + API Health SSL + Edge Ping + Inverted (Manual)
    assert!(
        !kuma.preview.to_string().contains("top-secret-kuma-pass"),
        "backup secrets must never enter preview"
    );

    // Deeply nested untrusted JSON is rejected.
    let deep = format!("{}{}", "[".repeat(40), "]".repeat(40));
    assert!(json_nesting_depth(&deep) > 32);
    assert!(client
        .read_from_upload(ToolImportSource::UptimeKuma, "deep.json", &deep)
        .await
        .is_err());

    // Invalid API key error never leaks the key.
    let bad_err = client
        .read_from_api(
            ToolImportSource::OpsGenie,
            Some("US"),
            "wrong-secret-key-999",
            None,
            None,
        )
        .await
        .err()
        .ok_or("expected 401")?;
    assert!(!bad_err.contains("wrong-secret-key-999"));

    task.abort();
    Ok(())
}

#[tokio::test]
async fn tool_import_end_to_end_persists_records_and_deduplicates_on_live_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (base, task) = start_mock_tools_server().await?;

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let project_id_str = project_id.to_string();
    let user_id_str = user_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'ImportCo', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("importco-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, 'imp@acme.test', $2, true, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("imp-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    let importer = LiveImporterClient::new(Some(pool.clone()), local_ssrf_policy())
        .with_base_url_override(ToolImportSource::OpsGenie, format!("{base}/opsgenie"))
        .with_base_url_override(
            ToolImportSource::AtlassianStatuspage,
            format!("{base}/statuspage"),
        );

    let config = PlatformConfig::default();
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        pg_store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
        Arc::new(importer),
    ));
    let router = common::router(state);
    let owner = user_headers(&user_id_str, &project_id_str);

    // ---- 1. OpsGenie read -> start -> creates Team, Schedule+2 Layers, Policy, Service ----
    let read_resp = send_json(
        &router,
        Method::POST,
        "/api/tool-import/read",
        &owner,
        &json!({
            "source": "OpsGenie",
            "region": "US",
            "apiKey": "og-key-secret"
        }),
    )
    .await?;
    assert_eq!(read_resp.status, StatusCode::OK, "{}", read_resp.text()?);
    let run1 = read_resp.json()?;
    assert_eq!(run1["status"], "ReadyToReview");
    assert_eq!(run1["accountName"], "Acme Opsgenie");
    let run1_id = run1["id"].as_str().ok_or("run1 id")?.to_string();

    // Verify write-only API key was purged from ToolImportRun in PG.
    let stored_key: Option<String> =
        sqlx::query_scalar(r#"SELECT "apiKey" FROM "ToolImportRun" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&run1_id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored_key, None);

    let start1 = send_json(
        &router,
        Method::POST,
        &format!("/api/tool-import/run/{run1_id}/start"),
        &owner,
        &json!({
            "selectedKeys": [
                "team:og-t1",
                "oncallschedule:og-s1",
                "oncallpolicy:og-e1",
                "service:og-svc1"
            ]
        }),
    )
    .await?;
    assert_eq!(start1.status, StatusCode::OK, "{}", start1.text()?);
    let start1_json = start1.json()?;
    assert_eq!(start1_json["status"], "Completed");
    assert_eq!(start1_json["counts"]["created"], 4);
    assert_eq!(start1_json["counts"]["skipped"], 0);
    assert_eq!(start1_json["counts"]["failed"], 0);

    // Verify real PG tables were populated!
    let team_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Team" WHERE "projectId" = $1 AND "name" = 'Core Platform'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(team_cnt, 1);

    let layer_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleLayer" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        layer_cnt, 2,
        "expected Day Shift + Night Shift schedule layers"
    );

    let pol_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicy" WHERE "projectId" = $1 AND "name" = 'Tier 1 Escalation'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pol_cnt, 1);

    let svc_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Service" WHERE "projectId" = $1 AND "name" = 'Billing API'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(svc_cnt, 1);

    let dedup_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "projectId" = $1 AND "source" = 'OpsGenie'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(dedup_cnt, 4);

    // ---- 2. Re-importing the exact same OpsGenie items skips all 4 via ToolImportRecord ----
    let read2 = send_json(
        &router,
        Method::POST,
        "/api/tool-import/read",
        &owner,
        &json!({ "source": "OpsGenie", "region": "US", "apiKey": "og-key-secret" }),
    )
    .await?
    .json()?;
    let run2_id = read2["id"].as_str().ok_or("run2 id")?.to_string();
    let start2 = send_json(
        &router,
        Method::POST,
        &format!("/api/tool-import/run/{run2_id}/start"),
        &owner,
        &json!({
            "selectedKeys": [
                "team:og-t1",
                "oncallschedule:og-s1",
                "oncallpolicy:og-e1",
                "service:og-svc1"
            ]
        }),
    )
    .await?
    .json()?;
    assert_eq!(start2["status"], "Completed");
    assert_eq!(start2["counts"]["created"], 0);
    assert_eq!(start2["counts"]["skipped"], 4);

    // ---- 3. Atlassian Statuspage import creates Monitor, StatusPage, StatusPageResource, Subscriber ----
    let sp_read = send_json(
        &router,
        Method::POST,
        "/api/tool-import/read",
        &owner,
        &json!({ "source": "AtlassianStatuspage", "apiKey": "sp-key-secret" }),
    )
    .await?
    .json()?;
    let sp_run_id = sp_read["id"].as_str().ok_or("sp run id")?.to_string();
    let sp_keys: Vec<String> = sp_read["preview"]["items"]
        .as_array()
        .ok_or("sp preview items")?
        .iter()
        .filter_map(|it| {
            it.get("key")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    assert_eq!(sp_keys.len(), 3);

    let sp_start = send_json(
        &router,
        Method::POST,
        &format!("/api/tool-import/run/{sp_run_id}/start"),
        &owner,
        &json!({ "selectedKeys": sp_keys }),
    )
    .await?
    .json()?;
    assert_eq!(sp_start["status"], "Completed");
    assert_eq!(sp_start["counts"]["created"], 3);
    assert_eq!(sp_start["counts"]["failed"], 0);

    let res_row = sqlx::query(
        r#"SELECT "displayName", "monitorId"
           FROM "StatusPageResource"
           WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(res_row.try_get::<String, _>("displayName")?, "REST API");
    assert!(
        res_row.try_get::<Option<Uuid>, _>("monitorId")?.is_some(),
        "StatusPageResource should be linked to the imported Monitor"
    );

    let sub_email: Option<String> = sqlx::query_scalar(
        r#"SELECT "subscriberEmail" FROM "StatusPageSubscriber" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sub_email.as_deref(), Some("customer@example.com"));

    // ---- 4. Uptime Kuma upload -> import creates Website + SSL Certificate monitors ----
    let kuma_upload = send_json(
        &router,
        Method::POST,
        "/api/tool-import/upload",
        &owner,
        &json!({
            "source": "UptimeKuma",
            "fileName": "export.json",
            "content": json!({
                "monitorList": [{
                    "id": 9,
                    "name": "Portal",
                    "type": "http",
                    "url": "https://portal.acme.test",
                    "expiryNotification": true,
                    "active": true
                }]
            }).to_string()
        }),
    )
    .await?
    .json()?;
    assert_eq!(kuma_upload["status"], "ReadyToReview");
    let kuma_run_id = kuma_upload["id"].as_str().ok_or("kuma run id")?.to_string();
    let kuma_start = send_json(
        &router,
        Method::POST,
        &format!("/api/tool-import/run/{kuma_run_id}/start"),
        &owner,
        &json!({ "selectedKeys": ["monitor:9", "monitor:9-ssl"] }),
    )
    .await?
    .json()?;
    assert_eq!(kuma_start["status"], "Completed");
    assert_eq!(kuma_start["counts"]["created"], 2);

    let ssl_mon_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Monitor" WHERE "projectId" = $1 AND "monitorType" = 'SSL Certificate'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ssl_mon_cnt, 1);

    task.abort();
    Ok(())
}
