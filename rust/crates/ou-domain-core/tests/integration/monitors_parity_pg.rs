//! Live-PostgreSQL integration tests for Wave 2 monitor/group/template parity
//! (`#14075`, `#13942`, `#13889`): `series-open-records` with Incident/Alert RBAC,
//! `list-telemetry` from `MonitorProbe.lastMonitoringLog`, `cloud-resource-suggestions`
//! with `dualstack.` matching and `MonitorCloudResource` exclusion, `deleteTemplateWhenDone`
//! blocking references, and `uptime-summary` owned-scope check.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_db_pg::server_products::{
    product_off_message, OffProduct, ProductKey, ServerProductOffReason,
};
use ou_db_pg::{
    InteractionProps, PermissionScope, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::custom_domain_certificates::reach::DnsLookup;
use ou_domain_core::custom_domains::DnsLookupAnswer;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{
    build_router, CloudEndpointName, CoreDomainConfig, CoreDomainState, MonitorStore,
};
use ou_testkit::or_skip;
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{register_executors, ExecutorDeps, WorkerRuntime};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    jwt: &str,
    project_id: Uuid,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", format!("user-token={jwt}"))
        .header(HEADER_PROJECT_ID, project_id.to_string());
    let body = if let Some(payload) = body {
        req = req.header("content-type", "application/json");
        Body::from(serde_json::to_vec(&payload)?)
    } else {
        Body::empty()
    };
    let response = app.clone().oneshot(req.body(body)?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, json))
}

#[tokio::test]
async fn live_pg_monitor_parity_series_telemetry_cloud_suggestions_and_template_refs() -> TestResult
{
    let (_db, pool_owned) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool_owned;

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let status_up = Uuid::new_v4();
    let status_down = Uuid::new_v4();
    let mon_api = Uuid::new_v4();
    let mon_synth = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let tpl_id = Uuid::new_v4();
    let inc_state_open = Uuid::new_v4();
    let inc_state_resolved = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_open = Uuid::new_v4();
    let inc_private = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let alert_state_open = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_open = Uuid::new_v4();
    let cloud_match = Uuid::new_v4();
    let cloud_linked = Uuid::new_v4();
    let policy_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Parity Proj', 'parity-proj', 1, now(), now())"#,
    )
    .bind(project_id)
    .execute(pool)
    .await?;

    for (uid, email, name) in [
        (owner_id, "owner@parity.test", "Owner"),
        (member_id, "member@parity.test", "Member"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, now(), now())"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(format!("user-{uid}"))
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
           "isOperationalState", "isOfflineState", "priority", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $3, 'Operational', 'operational', '#2ecc71', true, false, 1, 1, now(), now()),
             ($2, $3, 'Offline', 'offline', '#e74c3c', false, true, 3, 1, now(), now())"#,
    )
    .bind(status_up)
    .bind(status_down)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", "slug",
           "monitorType", "monitoringInterval", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'HTTP Std', 'http-std', 'API', '*/5 * * * *', 1, now(), now())"#,
    )
    .bind(tpl_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let api_steps = json!({
        "monitorStepsInstanceArray": [
            { "monitorDestination": { "_type": "URL", "value": "https://api-alb.us-east-1.elb.amazonaws.com/health" } }
        ]
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
           "currentMonitorStatusId", "monitorSteps", "monitorTemplateId", "version",
           "createdAt", "updatedAt")
           VALUES
             ($1, $3, 'API Health', 'api-health', 'API', $4, $5, $6, 1, now(), now()),
             ($2, $3, 'Synth Flow', 'synth-flow', 'Synthetic Monitor', $4, '{}'::jsonb, NULL, 1, now(), now())"#,
    )
    .bind(mon_api)
    .bind(mon_synth)
    .bind(project_id)
    .bind(status_up)
    .bind(&api_steps)
    .bind(tpl_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "projectId", "key", "name", "slug", "probeVersion",
           "isGlobalProbe", "connectionStatus", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'pk-1', 'Probe 1', 'probe-1', '1.0.0', false, 'Connected', 1, now(), now())"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let log_json = json!({
        "step-1": { "monitoredAt": "2026-04-01T10:00:00.000Z", "responseTimeInMs": 42.5 }
    });
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("projectId", "probeId", "monitorId", "isEnabled",
           "lastPingAt", "lastCheckTimes", "lastMonitoringLog", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $2, $3, true, '2026-04-01T10:00:00Z'::timestamptz, NULL, $5, 1, now(), now()),
             ($1, $2, $4, true, '2026-04-01T10:01:00Z'::timestamptz, '{}'::jsonb, $5, 1, now(), now())"#,
    )
    .bind(project_id)
    .bind(probe_id)
    .bind(mon_api)
    .bind(mon_synth)
    .bind(&log_json)
    .execute(pool)
    .await?;

    // Incidents & Alerts for series-open-records.
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order",
           "isCreatedState", "isResolvedState", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $3, 'Investigating', 'investigating', '#e74c3c', 1, true, false, 1, now(), now()),
             ($2, $3, 'Resolved', 'resolved', '#2ecc71', 2, false, true, 1, now(), now())"#,
    )
    .bind(inc_state_open)
    .bind(inc_state_resolved)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order",
           "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical', '#e74c3c', 1, 1, now(), now())"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "incidentNumber",
           "currentIncidentStateId", "incidentSeverityId", "seriesFingerprint",
           "rolledUpSeriesFingerprints", "isPrivate", "version", "createdAt", "updatedAt")
           VALUES
             ($1, $4, 'Open public', 'open-pub', 101, $5, $7, 'fp-a', '["fp-b"]'::jsonb, false, 1, now(), now()),
             ($2, $4, 'Open private', 'open-priv', 102, $5, $7, 'fp-priv', NULL, true, 1, now(), now()),
             ($3, $4, 'Already resolved', 'resolved', 103, $6, $7, 'fp-a', NULL, false, 1, now(), now())"#,
    )
    .bind(inc_open)
    .bind(inc_private)
    .bind(inc_resolved)
    .bind(project_id)
    .bind(inc_state_open)
    .bind(inc_state_resolved)
    .bind(inc_sev)
    .execute(pool)
    .await?;

    for iid in [inc_open, inc_private, inc_resolved] {
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(iid)
            .bind(mon_api)
            .execute(pool)
            .await?;
    }

    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order",
           "isCreatedState", "isResolvedState", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Triggered', '#e74c3c', 1, true, false, 1, now(), now())"#,
    )
    .bind(alert_state_open)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order",
           "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'High', 'high', '#e67e22', 1, 1, now(), now())"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "alertNumber", "monitorId",
           "currentAlertStateId", "alertSeverityId", "seriesFingerprint", "version",
           "createdAt", "updatedAt")
           VALUES ($1, $2, 'CPU High', 77, $3, $4, $5, 'fp-alert', 1, now(), now())"#,
    )
    .bind(alert_open)
    .bind(project_id)
    .bind(mon_api)
    .bind(alert_state_open)
    .bind(alert_sev)
    .execute(pool)
    .await?;

    // CloudResource suggestions (dualstack. stripping + MonitorCloudResource exclusion).
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug", "resourceIdentifier",
           "cloudProvider", "cloudResourceType", "cloudEndpoints", "isArchived", "version",
           "createdAt", "updatedAt")
           VALUES
             ($1, $3, 'API ALB', 'api-alb', 'aws:alb:api-alb', 'AWS', 'aws_alb', '["dualstack.api-alb.us-east-1.elb.amazonaws.com"]'::jsonb, false, 1, now(), now()),
             ($2, $3, 'Already Linked', 'linked', 'aws:alb:linked', 'AWS', 'aws_alb', '["api-alb.us-east-1.elb.amazonaws.com"]'::jsonb, false, 1, now(), now())"#,
    )
    .bind(cloud_match)
    .bind(cloud_linked)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorCloudResource" ("monitorId", "cloudResourceId") VALUES ($1, $2)"#,
    )
    .bind(mon_api)
    .bind(cloud_linked)
    .execute(pool)
    .await?;

    // NetworkAlertPolicy referencing tpl_id blocks deleteTemplateWhenDone.
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy" ("_id", "projectId", "name", "monitorTemplateId",
           "isEnabled", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Core Switches Policy', $3, true, 1, now(), now())"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(tpl_id)
    .execute(pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("parity-pg-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (uid, perm) in [(owner_id, "ProjectOwner"), (member_id, "ProjectMember")] {
        resolver.set_user_global_permissions(
            uid.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            uid.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow(perm)],
            },
            Vec::new(),
        );
    }
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let member_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: member_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let store = Arc::new(PgCoreStore::new(pool.clone()));
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store,
    ));
    let app = build_router(state);

    // 1. series-open-records: public open incident + rolledUp fp matched; resolved excluded; private hidden from non-owner member!
    let (st, body) = send_json(
        &app,
        Method::POST,
        "/api/monitor/series-open-records",
        &member_jwt,
        project_id,
        Some(json!({
            "monitorId": mon_api,
            "kind": "Incident",
            "fingerprints": ["fp-a", "fp-b", "fp-priv"],
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    let recs = body["records"].as_array().ok_or("no records")?;
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0]["_id"], inc_open.to_string());
    assert_eq!(recs[0]["number"], 101);
    assert_eq!(recs[0]["fingerprints"], json!(["fp-a", "fp-b"]));

    // Alert open series
    let (st, body) = send_json(
        &app,
        Method::POST,
        "/api/monitor/series-open-records",
        &owner_jwt,
        project_id,
        Some(json!({
            "monitorId": mon_api,
            "kind": "Alert",
            "fingerprints": ["fp-alert"],
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    assert_eq!(body["records"][0]["_id"], alert_open.to_string());
    assert_eq!(body["records"][0]["number"], 77);

    // 2. list-telemetry: API monitor returns 42.5ms, Synthetic Monitor returns null responseTimeInMs.
    let (st, body) = send_json(
        &app,
        Method::POST,
        "/api/monitor/list-telemetry",
        &owner_jwt,
        project_id,
        Some(json!({ "monitorIds": [mon_api, mon_synth] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    assert_eq!(body["monitors"][0]["responseTimeInMs"], json!(42.5));
    assert!(body["monitors"][0]["lastCheckedAt"].is_string());
    assert_eq!(body["monitors"][1]["responseTimeInMs"], Value::Null);
    assert!(body["monitors"][1]["lastCheckedAt"].is_string());

    // 3. cloud-resource-suggestions: matches dualstack ALB, excludes already-linked MonitorCloudResource.
    let (st, body) = send_json(
        &app,
        Method::GET,
        &format!("/api/monitor/cloud-resource-suggestions/{mon_api}"),
        &owner_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    let suggestions = body["suggestions"].as_array().ok_or("no suggestions")?;
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0]["cloudResourceId"], cloud_match.to_string());
    assert_eq!(suggestions[0]["name"], "API ALB");

    // 4. deleteTemplateWhenDone blocked by NetworkAlertPolicy referencing tpl_id.
    let (st, body) = send_json(
        &app,
        Method::POST,
        "/api/monitor-template-change/start",
        &owner_jwt,
        project_id,
        Some(json!({
            "monitorTemplateId": tpl_id,
            "settings": { "kind": "unlink", "deleteTemplateWhenDone": true },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Core Switches Policy"),
        "expected policy name in refusal: {body}"
    );

    Ok(())
}

/// A monitor is offered the cloud resource that answers on the address it checks, however many
/// newer ones the project has and on whichever of the resource's addresses that is; not one that is
/// archived or deleted, nor another project's. Twenty are offered at most, by name.
#[tokio::test]
async fn a_cloud_resource_older_than_many_others_is_offered_by_its_address() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [shop, bank] = [(); 2].map(|()| Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Shop', 'shop', 1), ($2, 'Bank', 'bank', 1)"#,
    )
    .bind(shop)
    .bind(bank)
    .execute(&pool)
    .await?;
    let balancer = "shop-1234.us-east-1.elb.amazonaws.com";
    let both = json!([balancer, "2001:db8::5"]);
    for (project, name, endpoints, is_archived, is_deleted, how_many) in [
        (
            shop,
            "balancer",
            json!(["192.0.2.7", balancer]),
            false,
            false,
            1,
        ),
        (shop, "address", json!(["2001:db8::5"]), false, false, 1),
        (shop, "archived", both.clone(), true, false, 1),
        (shop, "deleted", both.clone(), false, true, 1),
        (bank, "theirs", both, false, false, 1),
        (shop, "newer", json!(["2001:db8::6"]), false, false, 1_100),
        (shop, "crowd", json!(["2001:db8::9"]), false, false, 25),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("projectId", "name", "slug", "resourceIdentifier",
                 "cloudProvider", "cloudResourceType", "cloudEndpoints", "isArchived", "deletedAt",
                 "createdAt", "version")
               SELECT $1, CASE WHEN $6 = 1 THEN $2 ELSE $2 || ' ' || lpad(i::text, 4, '0') END,
                 $2 || i, $2 || i, 'AWS', 'aws_alb', $3, $4,
                 CASE WHEN $5 THEN now() END, CASE WHEN $6 = 1 THEN now() - interval '5 years' ELSE now() END, 1
               FROM generate_series(1, $6) i"#,
        )
        .bind(project)
        .bind(name)
        .bind(endpoints)
        .bind(is_archived)
        .bind(is_deleted)
        .bind(how_many)
        .execute(&pool)
        .await?;
    }

    let store = PgCoreStore::new(pool);
    let one = |name: &str, endpoint| vec![(name.to_string(), endpoint)];
    let twenty = (1..=20).map(|i| (format!("crowd {i:04}"), "2001:db8::9"));
    for (name, offered) in [
        (balancer, one("balancer", balancer)),
        (
            "dualstack.shop-1234.us-east-1.elb.amazonaws.com",
            one("balancer", balancer),
        ),
        ("2001:db8::5", one("address", "2001:db8::5")),
        ("2001:db8::9", twenty.collect()),
        ("192.0.2.70", Vec::new()),
    ] {
        let names = [CloudEndpointName {
            name: name.to_string(),
            via: "shop.example.com".to_string(),
        }];
        let offers = store
            .suggest_cloud_resources_for_monitor(
                &shop.to_string(),
                &Uuid::new_v4().to_string(),
                &names,
                &InteractionProps::root(),
            )
            .await?;
        let offers: Vec<(String, &str)> = offers
            .iter()
            .map(|offer| (offer.name.clone(), offer.endpoint.as_str()))
            .collect();
        assert_eq!(offers, offered, "{name}");
    }
    Ok(())
}

/// The Monitors list says when a monitor was checked last by any of its enabled probes, and how
/// long the latest answer took that any of them got: a check without an answer takes away neither.
/// Both stand beside the checks, which are only read where a row was written without them.
#[tokio::test]
async fn the_list_shows_the_latest_check_and_the_latest_answer_of_all_probes() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, status) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Shop', 'shop', 1)"#)
        .bind(project)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#2ecc71', 1, 1)"#,
    )
    .bind(status)
    .bind(project)
    .execute(&pool)
    .await?;
    let at = |time: &str| format!("2026-12-25T{time}:00.000Z");
    let took = |time: &str, ms: Value| json!({ "monitoredAt": at(time), "responseTimeInMs": ms });
    let whole = |time: &str, ms: Value| {
        let moment = json!({ "_type": "DateTime", "value": at(time) });
        json!({ "monitoredAt": moment, "responseTimeInMs": ms, "responseBody": "a page" })
    };
    // Each probe: whether it is enabled, its last ping, what stands beside its checks, its checks.
    type Probe<'a> = (bool, &'a str, Value, Value);
    type Case<'a> = (
        &'a str,
        &'a str,
        Vec<Probe<'a>>,
        Option<&'a str>,
        Option<f64>,
    );
    let none = || Value::Null;
    let cases: [Case<'_>; 8] = [
        (
            "one of two got no answer",
            "Website",
            vec![
                (
                    true,
                    "10:00",
                    json!({ "a": took("10:00", json!(42.5)) }),
                    none(),
                ),
                (true, "10:05", json!({ "a": took("10:05", none()) }), none()),
            ],
            Some("10:05"),
            Some(42.5),
        ),
        (
            "one is off",
            "API",
            vec![
                (
                    false,
                    "11:00",
                    json!({ "a": took("11:00", json!(5)) }),
                    none(),
                ),
                (
                    true,
                    "10:00",
                    json!({ "a": took("10:00", json!(7)) }),
                    none(),
                ),
            ],
            Some("10:00"),
            Some(7.0),
        ),
        (
            "all are off",
            "Ping",
            vec![
                (
                    false,
                    "11:00",
                    json!({ "a": took("11:00", json!(5)) }),
                    none(),
                ),
                (
                    false,
                    "10:00",
                    json!({ "a": took("10:00", json!(7)) }),
                    none(),
                ),
            ],
            Some("11:00"),
            Some(5.0),
        ),
        (
            "written before",
            "Website",
            vec![(
                true,
                "09:00",
                none(),
                json!({ "a": whole("09:30", json!(9)), "b": 1 }),
            )],
            Some("09:30"),
            Some(9.0),
        ),
        (
            "not read from the check",
            "Website",
            vec![(
                true,
                "09:00",
                json!({ "a": took("09:00", json!(3)), "b": took("08:59", json!(4)) }),
                json!({ "a": whole("09:00", json!(8)) }),
            )],
            Some("09:00"),
            Some(3.0),
        ),
        (
            "a moment alone",
            "Website",
            vec![(true, "09:00", json!({ "a": at("09:10") }), none())],
            Some("09:10"),
            None,
        ),
        (
            "a flow of pages",
            "Synthetic Monitor",
            vec![(
                true,
                "09:00",
                none(),
                json!({ "a": whole("09:00", json!(8)) }),
            )],
            Some("09:00"),
            None,
        ),
        ("not checked yet", "Website", Vec::new(), None, None),
    ];
    let store = PgCoreStore::new(pool.clone());
    for (name, monitor_type, probes, checked, answered) in cases {
        let monitor = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
                 "currentMonitorStatusId", "version")
               VALUES ($1, $2, $3, $3, $4, $5, 1)"#,
        )
        .bind(monitor)
        .bind(project)
        .bind(name)
        .bind(monitor_type)
        .bind(status)
        .execute(&pool)
        .await?;
        for (is_enabled, pinged, beside, checks) in probes {
            let probe = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "version")
                   VALUES ($1, $2, $2, $2, '1.0.0', 1)"#,
            )
            .bind(probe)
            .bind(probe.to_string())
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "MonitorProbe" ("projectId", "monitorId", "probeId", "isEnabled",
                     "lastPingAt", "lastCheckTimes", "lastMonitoringLog", "version")
                   VALUES ($1, $2, $3, $4, $5::timestamptz, NULLIF($6, 'null'::jsonb),
                     NULLIF($7, 'null'::jsonb), 1)"#,
            )
            .bind(project)
            .bind(monitor)
            .bind(probe)
            .bind(is_enabled)
            .bind(at(pinged))
            .bind(beside)
            .bind(checks)
            .execute(&pool)
            .await?;
        }
        let shown = store
            .list_monitor_probe_telemetry(&project.to_string(), &[monitor.to_string()])
            .await?;
        let shown = shown.first().ok_or("a monitor that was asked for")?;
        let checked = match checked {
            Some(time) => Some(chrono::DateTime::parse_from_rfc3339(&at(time))?.timestamp_millis()),
            None => None,
        };
        assert_eq!(
            shown.last_checked_at_ms, checked,
            "{name}: when it was checked"
        );
        assert_eq!(
            shown.response_time_in_ms, answered,
            "{name}: how long the answer took"
        );
    }
    Ok(())
}

/// A DNS in which one name points to a load balancer, and one to the address of an instance.
#[derive(Debug)]
struct ShopDns;

fn dns_answer(value: Option<&str>) -> DnsLookupAnswer {
    DnsLookupAnswer {
        values: value.map(str::to_string).into_iter().collect(),
        failure: None,
        error_code: None,
    }
}

#[async_trait]
impl DnsLookup for ShopDns {
    async fn resolve_cname(&self, name: &str) -> DnsLookupAnswer {
        let balancer = "dualstack.shop-1234.us-east-1.elb.amazonaws.com.";
        dns_answer((name == "shop.example.com").then_some(balancer))
    }

    async fn resolve_addresses(&self, name: &str) -> DnsLookupAnswer {
        dns_answer((name == "files.example.com").then_some("203.0.113.9"))
    }
}

/// A monitor that checks names of the project's own is offered the cloud resources they point to,
/// each with the name that leads to it.
#[tokio::test]
async fn a_monitor_is_offered_the_cloud_resources_that_its_hosts_point_to() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [project, owner, up, monitor] = [(); 4].map(|()| Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Shop', 'shop', 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
           VALUES ($1, 'owner@example.com', 'Owner', 'owner', 1)"#,
    )
    .bind(owner)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
             "isOperationalState", "isOfflineState", "priority", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#2ecc71', true, false, 1, 1)"#,
    )
    .bind(up)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "monitorSteps", "version")
           VALUES ($1, $2, 'Shop', 'shop', 'Website', $3, $4, 1)"#,
    )
    .bind(monitor)
    .bind(project)
    .bind(up)
    .bind(json!({ "monitorStepsInstanceArray": [
        { "monitorDestination": { "_type": "URL", "value": "https://shop.example.com/cart" } },
        { "monitorDestination": { "_type": "URL", "value": "https://files.example.com" } },
    ] }))
    .execute(&pool)
    .await?;
    for (name, endpoint) in [
        ("Load balancer", "shop-1234.us-east-1.elb.amazonaws.com"),
        ("File server", "203.0.113.9"),
        ("Another server", "203.0.113.90"),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("projectId", "name", "slug", "resourceIdentifier",
                 "cloudProvider", "cloudResourceType", "cloudEndpoints", "isArchived", "version")
               VALUES ($1, $2, $2, $2, 'AWS', 'aws_alb', $3, false, 1)"#,
        )
        .bind(project)
        .bind(name)
        .bind(json!([endpoint]))
        .execute(&pool)
        .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new("parity-pg-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    // OneUptime Cloud leaves out addresses that are not public, as the one made up here.
    let self_hosted = CoreDomainConfig {
        billing_enabled: false,
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(
        self_hosted,
        resolver,
        Arc::new(PgCoreStore::new(pool)),
    );
    state.dns = Some(Arc::new(ShopDns));

    let uri = format!("/api/monitor/cloud-resource-suggestions/{monitor}");
    let app = build_router(Arc::new(state));
    let (status, body) = send_json(&app, Method::GET, &uri, &jwt, project, None).await?;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let offers = body["suggestions"].as_array().ok_or("no suggestions")?;
    let offers: Vec<Value> = offers
        .iter()
        .map(|offer| json!([offer["name"], offer["endpoint"], offer["via"]]))
        .collect();
    assert_eq!(
        offers,
        [
            json!(["File server", "203.0.113.9", "files.example.com"]),
            json!([
                "Load balancer",
                "shop-1234.us-east-1.elb.amazonaws.com",
                "shop.example.com"
            ]),
        ]
    );
    Ok(())
}

/// `POST /monitor/import/convert-query-with-ai` refuses while Monitors is
/// switched off on the server, as Node's `ServerProductRoutes.refuseWhileOff`
/// does, after the sign-in and before anything is converted; with Monitors
/// on, the alert rule's query is converted.
#[tokio::test]
async fn live_pg_monitor_query_conversion_waits_for_monitors_to_be_on() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let resolver = Arc::new(InMemoryAuthResolver::new("parity-pg-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let app_with = |server_products: &str| {
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            resolver.clone(),
            Arc::new(PgCoreStore::new(pool.clone())),
        );
        state.server_products_env = server_products.to_string();
        build_router(Arc::new(state))
    };
    let uri = "/api/monitor/import/convert-query-with-ai";
    let body = json!({ "language": "PromQL", "query": "up", "variableNames": ["job"] });

    let (status, refused) = send_json(
        &app_with("dashboards"),
        Method::POST,
        uri,
        &owner_jwt,
        project_id,
        Some(body.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(
        refused.get("message").or_else(|| refused.get("error")),
        Some(&json!(product_off_message(OffProduct {
            product: ProductKey::Monitors,
            reason: ServerProductOffReason::SwitchedOff,
        }))),
        "{refused}"
    );

    let (status, converted) = send_json(
        &app_with(""),
        Method::POST,
        uri,
        &owner_jwt,
        project_id,
        Some(body),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{converted}");
    assert_eq!(
        converted,
        json!({ "promQL": "up", "explanation": "The query as it was sent." })
    );
    Ok(())
}

/// Regression test for `#16543` (`R3-T2-01`):
/// A Staging-label-scoped `EditProjectMonitor` user cannot use `MonitorTemplateChangeAPI`
/// or `MonitorTemplate:RunTemplateChanges` to wipe/unlink a Production-labeled monitor or
/// leak Production monitor IDs/names through change views; `createdByUserId` is persisted,
/// API keys are rejected, `allLinkedToTemplate` filters via `PgService`, and the worker
/// executes every mutation under freshly loaded caller `PgService` props.
#[tokio::test]
async fn r3_t2_01_template_change_enforces_per_record_rbac_in_api_and_worker() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let staging_user_id = Uuid::new_v4();
    let label_staging = Uuid::new_v4();
    let label_prod = Uuid::new_v4();
    let status_up = Uuid::new_v4();
    let tpl_shared = Uuid::new_v4();
    let tpl_prod_only = Uuid::new_v4();
    let mon_staging = Uuid::new_v4();
    let mon_prod = Uuid::new_v4();
    let team_staging = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", name, slug, version) VALUES ($1, 'R3 T2-01', 'r3-t2-01', 1)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    for (uid, email, name, slug) in [
        (owner_id, "owner-t201@test.local", "Owner", "owner-t201"),
        (
            staging_user_id,
            "staging-t201@test.local",
            "Staging Engineer",
            "staging-t201",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", email, name, slug, version) VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    for (lid, name, slug) in [
        (label_staging, "Staging", "staging"),
        (label_prod, "Production", "production"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", name, slug, color, version)
               VALUES ($1, $2, $3, $4, '#3b82f6', 1)"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", name, slug, version)
           VALUES ($1, $2, 'Staging Team', 'staging-team', 1)"#,
    )
    .bind(team_staging)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", version)
           VALUES ($1, $2, $3, $4, true, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_staging)
    .bind(staging_user_id)
    .execute(&pool)
    .await?;
    for perm in [
        "ReadProjectMonitor",
        "EditProjectMonitor",
        "ReadMonitorTemplate",
        "DeleteMonitorTemplate",
    ] {
        let tp_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", permission, "isBlockPermission", scope, version)
               VALUES ($1, $2, $3, $4, false, 'Labels', 1)"#,
        )
        .bind(tp_id)
        .bind(project_id)
        .bind(team_staging)
        .bind(perm)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(tp_id)
        .bind(label_staging)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", name, slug, color, "isOperationalState", priority, version)
           VALUES ($1, $2, 'Operational', 'operational', '#22c55e', true, 1, 1)"#,
    )
    .bind(status_up)
    .bind(project_id)
    .execute(&pool)
    .await?;

    for (tid, name, slug, lid) in [
        (
            tpl_shared,
            "Shared API Template",
            "shared-api-tpl",
            label_staging,
        ),
        (
            tpl_prod_only,
            "Prod Only Template",
            "prod-only-tpl",
            label_prod,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", slug, "monitorType", "monitoringInterval", version)
               VALUES ($1, $2, $3, $4, 'API', '* * * * *', 1)"#,
        )
        .bind(tid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorTemplateLabel" ("monitorTemplateId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(tid)
        .bind(lid)
        .execute(&pool)
        .await?;
    }

    let steps_with_criteria = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-prod-alert",
                                    "name": "Production Outage",
                                    "createIncidents": true,
                                    "createAlerts": true
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });

    for (mid, name, slug, lid) in [
        (
            mon_staging,
            "Staging Checkout",
            "staging-checkout",
            label_staging,
        ),
        (mon_prod, "Prod Payments DB", "prod-payments-db", label_prod),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", name, slug, "monitorType", "currentMonitorStatusId", "monitorTemplateId", "monitorSteps", version)
               VALUES ($1, $2, $3, $4, 'API', $5, $6, $7, 1)"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(status_up)
        .bind(tpl_shared)
        .bind(&steps_with_criteria)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(mid)
            .bind(lid)
            .execute(&pool)
            .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new("r3-t2-01-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        staging_user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    let label_perm = |p: &str| {
        UserPermission::allow(p)
            .with_scope(PermissionScope::Labels)
            .with_labels(vec![label_staging.to_string()])
            .with_team(team_staging.to_string(), Some("Staging Team"))
    };
    resolver.set_user_tenant_permissions(
        staging_user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                label_perm("ReadProjectMonitor"),
                label_perm("EditProjectMonitor"),
                label_perm("ReadMonitorTemplate"),
                label_perm("DeleteMonitorTemplate"),
            ],
        },
        Vec::new(),
    );
    let owner_api_key = Uuid::new_v4();
    resolver.add_project_api_key(
        owner_api_key,
        project_id.to_string(),
        Uuid::new_v4().to_string(),
        "Owner Key",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectApiKey"),
            ],
        },
        false,
    );
    let staging_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: staging_user_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        Arc::new(PgCoreStore::new(pool.clone())),
    ));
    let app = build_router(state);

    // 1. API key is rejected on POST /monitor-template-change/start (human user required).
    let api_key_req = Request::builder()
        .method(Method::POST)
        .uri("/api/monitor-template-change/start")
        .header("apikey", owner_api_key.to_string())
        .header(HEADER_PROJECT_ID, project_id.to_string())
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&json!({
            "monitorTemplateId": tpl_shared,
            "monitorIds": [mon_staging],
            "settings": { "kind": "unlink" },
        }))?))?;
    let api_key_resp = app.clone().oneshot(api_key_req).await?;
    assert_eq!(api_key_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 2. allLinkedToTemplate=true filters out Prod monitor at start time via PgService.
    let (st, all_linked_body) = send_json(
        &app,
        Method::POST,
        "/api/monitor-template-change/start",
        &staging_jwt,
        project_id,
        Some(json!({
            "monitorTemplateId": tpl_shared,
            "allLinkedToTemplate": true,
            "settings": { "kind": "unlink", "clearTemplateSettings": false },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{all_linked_body}");
    let all_linked_id = Uuid::parse_str(
        all_linked_body["change"]["id"]
            .as_str()
            .ok_or("missing change id")?,
    )?;
    let (stored_ids, stored_creator): (Value, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "monitorIds", "createdByUserId" FROM "MonitorTemplateChange" WHERE "_id" = $1"#,
    )
    .bind(all_linked_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_creator, Some(staging_user_id));
    assert_eq!(
        stored_ids,
        json!([mon_staging.to_string()]),
        "allLinkedToTemplate must NOT include Production monitor"
    );
    // Mark first change Completed so it does not interfere with the explicit-IDs attack run.
    sqlx::query(r#"UPDATE "MonitorTemplateChange" SET status = 'Completed' WHERE "_id" = $1"#)
        .bind(all_linked_id)
        .execute(&pool)
        .await?;

    // 3. Exploit attempt: Staging user names Production monitor directly in `monitorIds` with
    //    `clearTemplateSettings: true` and `deleteTemplateWhenDone: true`.
    let (st, attack_body) = send_json(
        &app,
        Method::POST,
        "/api/monitor-template-change/start",
        &staging_jwt,
        project_id,
        Some(json!({
            "monitorTemplateId": tpl_shared,
            "monitorIds": [mon_staging, mon_prod],
            "settings": {
                "kind": "unlink",
                "clearTemplateSettings": true,
                "deleteTemplateWhenDone": true
            },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{attack_body}");
    let attack_change_id = Uuid::parse_str(
        attack_body["change"]["id"]
            .as_str()
            .ok_or("missing attack change id")?,
    )?;

    // Execute the real worker job `MonitorTemplate:RunTemplateChanges`.
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let worker_deps = ExecutorDeps::new(
        pool.clone(),
        pg_service,
        Arc::new(LocalCacheBackend::new(64)),
    );
    let (_stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, &worker_deps);
    let spec = find_job_spec("MonitorTemplate:RunTemplateChanges", false)
        .ok_or("missing RunTemplateChanges spec")?;
    let ctx = WorkerJobContext::new(
        "MonitorTemplate:RunTemplateChanges",
        spec.queue,
        json!({
            "jobName": "MonitorTemplate:RunTemplateChanges",
            "data": {
                "projectId": project_id.to_string(),
                "monitorTemplateChangeId": attack_change_id.to_string(),
            }
        }),
        JobDeadline::none(),
    );
    registry.resolve(spec).execute(spec, &ctx).await?;

    // Verify Staging monitor was unlinked, while Production monitor is 100% UNTOUCHED!
    let staging_tpl: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorTemplateId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(mon_staging)
            .fetch_one(&pool)
            .await?;
    assert_eq!(staging_tpl, None, "Staging monitor should be unlinked");

    let (prod_tpl, prod_steps): (Option<Uuid>, Option<Value>) = sqlx::query_as(
        r#"SELECT "monitorTemplateId", "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_prod)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        prod_tpl,
        Some(tpl_shared),
        "Production monitor must remain linked to template"
    );
    assert!(
        prod_steps
            .as_ref()
            .is_some_and(|v| v.to_string().contains("crit-prod-alert")),
        "Production monitor alerting criteria must remain intact: {prod_steps:?}"
    );

    // Template must NOT have been deleted while Production monitor is still linked.
    let tpl_still_present: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "MonitorTemplate" WHERE "_id" = $1 AND "deletedAt" IS NULL)"#,
    )
    .bind(tpl_shared)
    .fetch_one(&pool)
    .await?;
    assert!(tpl_still_present);

    // Worker result line for Production monitor reports permission refusal without leaking name.
    let worker_results: Value =
        sqlx::query_scalar(r#"SELECT results FROM "MonitorTemplateChange" WHERE "_id" = $1"#)
            .bind(attack_change_id)
            .fetch_one(&pool)
            .await?;
    let prod_line = worker_results["lines"]
        .as_array()
        .and_then(|arr| arr.iter().find(|l| l["monitorId"] == mon_prod.to_string()))
        .ok_or("missing production monitor line")?;
    assert_eq!(prod_line["outcome"], "skipped");
    assert!(
        prod_line["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("do not have access"),
        "expected permission refusal reason: {prod_line}"
    );
    assert!(
        prod_line.get("monitorName").is_none(),
        "must not leak unreadable Production monitor name: {prod_line}"
    );

    // 4. Read routes filter unreadable monitor lines and unreadable templates.
    let admin_change_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplateChange"
             ("_id", "projectId", "monitorTemplateId", "monitorTemplateName", "createdByUserId",
              status, settings, "monitorIds", results, progress, version)
           VALUES ($1, $2, $3, 'Shared API Template', $4, 'Running',
                   '{"kind":"link"}'::jsonb, $5, $6,
                   '{"total":2,"processed":2,"failed":2}'::jsonb, 1)"#,
    )
    .bind(admin_change_id)
    .bind(project_id)
    .bind(tpl_shared)
    .bind(owner_id)
    .bind(json!([mon_staging.to_string(), mon_prod.to_string()]))
    .bind(json!({
        "processedCount": 2,
        "lines": [
            { "monitorId": mon_staging.to_string(), "monitorName": "Staging Checkout", "outcome": "failed", "reason": "staging error" },
            { "monitorId": mon_prod.to_string(), "monitorName": "Prod Payments DB", "outcome": "failed", "reason": "secret prod error" }
        ]
    }))
    .execute(&pool)
    .await?;

    let prod_only_change_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplateChange"
             ("_id", "projectId", "monitorTemplateId", "monitorTemplateName", "createdByUserId",
              status, settings, "monitorIds", results, progress, version)
           VALUES ($1, $2, $3, 'Prod Only Template', $4, 'Running',
                   '{"kind":"link"}'::jsonb, $5, '{"processedCount":0,"lines":[]}'::jsonb,
                   '{"total":1,"processed":0}'::jsonb, 1)"#,
    )
    .bind(prod_only_change_id)
    .bind(project_id)
    .bind(tpl_prod_only)
    .bind(owner_id)
    .bind(json!([mon_prod.to_string()]))
    .execute(&pool)
    .await?;

    let (st, change_view) = send_json(
        &app,
        Method::GET,
        &format!("/api/monitor-template-change/change/{admin_change_id}"),
        &staging_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{change_view}");
    let view_text = change_view.to_string();
    assert!(view_text.contains(&mon_staging.to_string()));
    assert!(!view_text.contains(&mon_prod.to_string()), "{change_view}");
    assert!(!view_text.contains("Prod Payments DB"), "{change_view}");
    assert!(!view_text.contains("secret prod error"), "{change_view}");

    // Production-only template change is denied on GET /change/{id} and omitted from /project/active.
    let (st, _) = send_json(
        &app,
        Method::GET,
        &format!("/api/monitor-template-change/change/{prod_only_change_id}"),
        &staging_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, proj_active) = send_json(
        &app,
        Method::GET,
        "/api/monitor-template-change/project/active",
        &staging_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{proj_active}");
    let active_text = proj_active.to_string();
    assert!(!active_text.contains(&prod_only_change_id.to_string()));
    assert!(!active_text.contains(&mon_prod.to_string()));
    assert!(!active_text.contains("Prod Payments DB"));

    let (st, tpl_prod_active) = send_json(
        &app,
        Method::GET,
        &format!("/api/monitor-template-change/template/{tpl_prod_only}/active"),
        &staging_jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{tpl_prod_active}");
    assert_eq!(tpl_prod_active["changes"], json!([]));

    Ok(())
}

/// Regression test for `#16555` (`R3-T2-13`):
/// A user granted `PermissionScope::Owned` on `Monitor` / `MonitorGroup` / `MonitorTemplate`
/// succeeds on their own records across MonitorGroup, Monitor telemetry/coverage, and
/// MonitorTemplate sync routes while being refused / hidden from unowned records.
#[tokio::test]
async fn r3_t2_13_owned_scope_monitor_group_and_template_routes_on_postgres() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let status_up = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let m_owned = Uuid::new_v4();
    let m_other = Uuid::new_v4();
    let g_owned = Uuid::new_v4();
    let g_other = Uuid::new_v4();
    let tpl_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", name, slug, version) VALUES ($1, 'Owned Scope', 'owned-scope', 1)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", email, name, slug, version)
           VALUES ($1, 'owned@test.local', 'Owned User', 'owned-user', 1)"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", name, slug, version)
           VALUES ($1, $2, 'Owned Team', 'owned-team', 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", version)
           VALUES ($1, $2, $3, $4, true, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", name, slug, color, "isOperationalState", priority, version)
           VALUES ($1, $2, 'Operational', 'operational', '#22c55e', true, 1, 1)"#,
    )
    .bind(status_up)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "projectId", name, slug, key, "probeVersion", version)
           VALUES ($1, $2, 'EU Probe', 'eu-probe', 'probe-key-owned', '1.0.0', 1)"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", slug, "monitorType", "monitoringInterval", version)
           VALUES ($1, $2, 'Owned Tpl', 'owned-tpl', 'API', '*/5 * * * *', 1)"#,
    )
    .bind(tpl_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    for (mid, name, slug) in [
        (m_owned, "My Owned API", "my-owned-api"),
        (m_other, "Unowned API", "unowned-api"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", name, slug, "monitorType", "currentMonitorStatusId", "monitorTemplateId", "monitoringInterval", version)
               VALUES ($1, $2, $3, $4, 'API', $5, $6, '* * * * *', 1)"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(status_up)
        .bind(tpl_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("_id", "projectId", "monitorId", "probeId", "isEnabled", "lastPingAt", "lastMonitoringLog", version)
               VALUES ($1, $2, $3, $4, true, NOW(), $5, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mid)
        .bind(probe_id)
        .bind(json!({
            "step-1": {
                "monitoredAt": "2026-12-22T12:00:00.000Z",
                "responseTimeInMs": 42.0
            }
        }))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "MonitorOwnerUser" ("_id", "projectId", "monitorId", "userId", version)
           VALUES ($1, $2, $3, $4, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(m_owned)
    .bind(user_id)
    .execute(&pool)
    .await?;

    for (gid, name, slug, mid) in [
        (g_owned, "Owned Group", "owned-group", m_owned),
        (g_other, "Other Group", "other-group", m_other),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorGroup" ("_id", "projectId", name, slug, version)
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(gid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorGroupResource" ("_id", "projectId", "monitorGroupId", "monitorId", version)
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(gid)
        .bind(mid)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "MonitorGroupOwnerUser" ("_id", "projectId", "monitorGroupId", "userId", version)
           VALUES ($1, $2, $3, $4, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(g_owned)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("r3-t2-13-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    let owned_perm = |p: &str| {
        UserPermission::allow(p)
            .with_scope(PermissionScope::Owned)
            .with_team(team_id.to_string(), Some("Owned Team"))
    };
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                owned_perm("ReadProjectMonitor"),
                owned_perm("EditProjectMonitor"),
                owned_perm("ReadMonitorGroup"),
                owned_perm("ReadMonitorTemplate"),
                UserPermission::allow("ReadMonitorProbe"),
            ],
        },
        Vec::new(),
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        Arc::new(PgCoreStore::new(pool.clone())),
    )));

    // 1. MonitorGroup current-status & monitoring-summary: allowed on g_owned, refused on g_other.
    let (st, status_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/monitor-group/current-status/{g_owned}"),
        &jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{status_body}");
    assert_eq!(status_body["name"], "Operational");

    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/monitor-group/current-status/{g_other}"),
        &jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2. MonitorGroup turn-monitoring-off / turn-monitoring-on reaches owned monitor in g_owned.
    let (st, off_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/monitor-group/turn-monitoring-off/{g_owned}"),
        &jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{off_body}");
    assert_eq!(off_body["changedCount"], 1);
    let (st, on_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/monitor-group/turn-monitoring-on/{g_owned}"),
        &jwt,
        project_id,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{on_body}");
    assert_eq!(on_body["changedCount"], 1);

    // 3. POST /monitor/list-telemetry returns telemetry for m_owned and nulls for unowned m_other.
    let (st, tel_body) = send_json(
        &app,
        Method::POST,
        "/api/monitor/list-telemetry",
        &jwt,
        project_id,
        Some(json!({ "monitorIds": [m_owned, m_other] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{tel_body}");
    assert_eq!(tel_body["monitors"][0]["monitorId"], m_owned.to_string());
    assert!(tel_body["monitors"][0]["lastCheckedAt"].is_string());
    assert_eq!(tel_body["monitors"][0]["responseTimeInMs"], json!(42.0));
    assert_eq!(tel_body["monitors"][1]["monitorId"], m_other.to_string());
    assert!(tel_body["monitors"][1]["lastCheckedAt"].is_null());
    assert!(tel_body["monitors"][1]["responseTimeInMs"].is_null());

    // 4. POST /monitor-template/{tpl}/sync-to-monitor/{id}: succeeds for m_owned, refuses m_other.
    let (st, sync_one) = send_json(
        &app,
        Method::POST,
        &format!("/api/monitor-template/{tpl_id}/sync-to-monitor/{m_owned}"),
        &jwt,
        project_id,
        Some(json!({ "fields": ["monitoringInterval"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{sync_one}");

    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/monitor-template/{tpl_id}/sync-to-monitor/{m_other}"),
        &jwt,
        project_id,
        Some(json!({ "fields": ["monitoringInterval"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. POST /monitor-template/{tpl}/sync-to-linked-monitors syncs ONLY m_owned (1 of 2).
    let (st, sync_all) = send_json(
        &app,
        Method::POST,
        &format!("/api/monitor-template/{tpl_id}/sync-to-linked-monitors"),
        &jwt,
        project_id,
        Some(json!({ "fields": ["monitoringInterval"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{sync_all}");
    assert_eq!(sync_all["totalLinkedMonitors"], 2);
    assert_eq!(sync_all["syncedMonitors"], 1);
    let other_interval: Option<String> =
        sqlx::query_scalar(r#"SELECT "monitoringInterval" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(m_other)
            .fetch_one(&pool)
            .await?;
    assert_eq!(other_interval.as_deref(), Some("* * * * *"));

    Ok(())
}
