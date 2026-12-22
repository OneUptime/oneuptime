//! A project's telemetry usage is read from `TelemetryUsageBilling` through
//! `/api/telemetry-usage/*` (#14411), as Node's `TelemetryUsageAPI` read
//! it, on a live PostgreSQL: by day, by signal - the exceptions of Traces
//! apart - and by resource, named as the reader may read it, its cost only
//! for who reads billing; and every project's, for the instance admin.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn get(
    app: &axum::Router,
    uri: &str,
    jwt: Option<&str>,
    project_id: Option<Uuid>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder().uri(uri);
    if let Some(project_id) = project_id {
        request = request.header(HEADER_PROJECT_ID, project_id.to_string());
    }
    if let Some(jwt) = jwt {
        request = request.header("cookie", format!("user-token={jwt}"));
    }
    let response = app.clone().oneshot(request.body(Body::empty())?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, json))
}

/// One usage row: `(project, entity, entity type, product, day, GB,
/// exceptions' GB, cost, retention, deleted)`.
type UsageRow<'a> = (
    Uuid,
    Uuid,
    &'a str,
    &'a str,
    &'a str,
    &'a str,
    Option<&'a str>,
    &'a str,
    Option<i32>,
    bool,
);

async fn insert_usage(pool: &sqlx::PgPool, row: UsageRow<'_>) -> TestResult {
    let (project, entity, kind, product, day, gb, exceptions, cost, retention, deleted) = row;
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling"
           ("_id", version, "projectId", day, "productType", "dataIngestedInGB",
            "exceptionDataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider",
            "primaryEntityId", "primaryEntityType", "retainTelemetryDataForDays",
            "createdAt", "updatedAt", "deletedAt")
           VALUES ($1, 1, $2, $3, $4, $5::numeric, $6::numeric, $7::numeric, false,
                   $8, $9, $10, ($3 || ' 12:00:00+00')::timestamptz, now(),
                   CASE WHEN $11 THEN now() ELSE NULL END)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(day)
    .bind(product)
    .bind(gb)
    .bind(exceptions)
    .bind(cost)
    .bind(entity)
    .bind(kind)
    .bind(retention)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn telemetry_usage_is_read_by_day_signal_and_resource_for_who_may_read_it() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let (usage, zeta, gone) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, name, deleted) in [
        (usage, "Usage Proj", false),
        (zeta, "Zeta Proj", false),
        (gone, "Gone Proj", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt", "deletedAt")
               VALUES ($1, $2, $3, 1, now(), now(), CASE WHEN $4 THEN now() ELSE NULL END)"#,
        )
        .bind(id)
        .bind(name)
        .bind(format!("project-{id}"))
        .bind(deleted)
        .execute(&pool)
        .await?;
    }
    let (service, host, app_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "projectId", name, slug, version) VALUES ($1, $2, 'checkout', $3, 1)"#,
    )
    .bind(service)
    .bind(usage)
    .bind(format!("checkout-{service}"))
    .execute(&pool)
    .await?;
    // A host with no name is named by its identifier.
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", name, slug, "hostIdentifier", version) VALUES ($1, $2, '  ', $3, 'db-1', 1)"#,
    )
    .bind(host)
    .bind(usage)
    .bind(format!("host-{host}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "projectId", name, slug, "appIdentifier", version) VALUES ($1, $2, 'web-app', $3, 'web-app', 1)"#,
    )
    .bind(app_id)
    .bind(usage)
    .bind(format!("web-app-{app_id}"))
    .execute(&pool)
    .await?;

    let (d1, d2) = ("2026-03-01", "2026-03-02");
    for row in [
        // Traces, a quarter of their bytes exceptions.
        (
            usage,
            service,
            "OpenTelemetry",
            "Traces",
            d1,
            "2.0",
            Some("0.5"),
            "0.25",
            Some(15),
            false,
        ),
        (
            usage,
            service,
            "OpenTelemetry",
            "Logs",
            d2,
            "1.0",
            None,
            "0.125",
            Some(30),
            false,
        ),
        (
            usage,
            host,
            "Host",
            "Metrics",
            d1,
            "0.25",
            None,
            "0.0625",
            Some(7),
            false,
        ),
        // The unattributed bucket: its id is the project's.
        (
            usage, usage, "Unknown", "Logs", d2, "0.125", None, "0", None, false,
        ),
        (
            usage,
            app_id,
            "RealUserMonitor",
            "Session Replay",
            d2,
            "0.5",
            None,
            "0.03125",
            Some(45),
            false,
        ),
        // Before and after the range, deleted, and not a usage product.
        (
            usage,
            service,
            "OpenTelemetry",
            "Traces",
            "2026-02-27",
            "64",
            None,
            "8",
            Some(15),
            false,
        ),
        (
            usage,
            service,
            "OpenTelemetry",
            "Traces",
            "2026-03-05",
            "32",
            None,
            "4",
            Some(15),
            false,
        ),
        (
            usage,
            service,
            "OpenTelemetry",
            "Traces",
            d1,
            "100",
            None,
            "10",
            Some(15),
            true,
        ),
        (
            usage,
            service,
            "OpenTelemetry",
            "Active Monitoring",
            d1,
            "4",
            None,
            "1",
            None,
            false,
        ),
        // Other projects: one counted, one deleted.
        (
            zeta,
            Uuid::new_v4(),
            "Host",
            "Metrics",
            d1,
            "8",
            None,
            "1",
            Some(30),
            false,
        ),
        (
            gone,
            Uuid::new_v4(),
            "Host",
            "Metrics",
            d1,
            "16",
            None,
            "2",
            Some(30),
            false,
        ),
    ] {
        insert_usage(&pool, row).await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new("telemetry-usage-pg-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: usage.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let label = Uuid::new_v4().to_string();
    let people = [
        ("owner", vec![UserPermission::allow("ProjectOwner")]),
        ("member", vec![UserPermission::allow("ProjectMember")]),
        ("telemetry", vec![UserPermission::allow("TelemetryViewer")]),
        (
            "labelled",
            vec![UserPermission::allow("Viewer").with_labels([label.clone()])],
        ),
        (
            "blocked",
            vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block("ProjectMember").with_labels([label.clone()]),
            ],
        ),
    ];
    let mut jwts = std::collections::HashMap::new();
    for (who, permissions) in people {
        let id = Uuid::new_v4().to_string();
        resolver.set_user_global_permissions(
            id.clone(),
            UserGlobalAccessPermission {
                project_ids: vec![usage.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            id.clone(),
            usage.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions,
            },
            Vec::new(),
        );
        jwts.insert(
            who,
            resolver.sign_user_jwt(&UserSessionClaims {
                user_id: id,
                is_master_admin: false,
                session_id: None,
                exp: None,
            })?,
        );
    }
    for (who, is_master_admin) in [("outsider", false), ("admin", true)] {
        jwts.insert(
            who,
            resolver.sign_user_jwt(&UserSessionClaims {
                user_id: Uuid::new_v4().to_string(),
                is_master_admin,
                session_id: None,
                exp: None,
            })?,
        );
    }
    let jwt = |who: &str| jwts.get(who).cloned().unwrap_or_default();
    let with_billing = |billing_enabled: bool| {
        build_router(Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                billing_enabled,
                ..CoreDomainConfig::default()
            },
            resolver.clone(),
            Arc::new(PgCoreStore::new(pool.clone())),
        )))
    };
    let app = with_billing(true);
    let range = format!("startDay={d1}&endDay={d2}");
    let project_uri = format!("/api/telemetry-usage/project?{range}");

    // The owner reads it all, and what it cost.
    let (status, body) = get(&app, &project_uri, Some(&jwt("owner")), Some(usage)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let usage_id = usage.to_string();
    assert_eq!(
        body,
        json!({
            "startDay": d1,
            "endDay": d2,
            "isCostIncluded": true,
            "total": { "dataIngestedInGB": 3.875, "totalCostInUSD": 0.46875 },
            "byProduct": {
                "Traces": { "dataIngestedInGB": 1.5, "totalCostInUSD": 0.1875 },
                "Exceptions": { "dataIngestedInGB": 0.5, "totalCostInUSD": 0.0625 },
                "Logs": { "dataIngestedInGB": 1.125, "totalCostInUSD": 0.125 },
                "Metrics": { "dataIngestedInGB": 0.25, "totalCostInUSD": 0.0625 },
                "Session Replay": { "dataIngestedInGB": 0.5, "totalCostInUSD": 0.03125 }
            },
            "days": [
                {
                    "day": d1,
                    "byProduct": {
                        "Traces": { "dataIngestedInGB": 1.5, "totalCostInUSD": 0.1875 },
                        "Exceptions": { "dataIngestedInGB": 0.5, "totalCostInUSD": 0.0625 },
                        "Metrics": { "dataIngestedInGB": 0.25, "totalCostInUSD": 0.0625 }
                    },
                    "total": { "dataIngestedInGB": 2.25, "totalCostInUSD": 0.3125 }
                },
                {
                    "day": d2,
                    "byProduct": {
                        "Logs": { "dataIngestedInGB": 1.125, "totalCostInUSD": 0.125 },
                        "Session Replay": { "dataIngestedInGB": 0.5, "totalCostInUSD": 0.03125 }
                    },
                    "total": { "dataIngestedInGB": 1.625, "totalCostInUSD": 0.15625 }
                }
            ],
            "resources": [
                {
                    "primaryEntityId": service.to_string(),
                    "primaryEntityType": "OpenTelemetry",
                    "name": "checkout",
                    "byProduct": {
                        "Traces": { "dataIngestedInGB": 1.5, "totalCostInUSD": 0.1875 },
                        "Exceptions": { "dataIngestedInGB": 0.5, "totalCostInUSD": 0.0625 },
                        "Logs": { "dataIngestedInGB": 1, "totalCostInUSD": 0.125 }
                    },
                    "total": { "dataIngestedInGB": 3, "totalCostInUSD": 0.375 },
                    "retentionInDays": 30,
                    "sessionReplayRetentionInDays": null
                },
                {
                    "primaryEntityId": app_id.to_string(),
                    "primaryEntityType": "RealUserMonitor",
                    "name": "web-app",
                    "byProduct": {
                        "Session Replay": { "dataIngestedInGB": 0.5, "totalCostInUSD": 0.03125 }
                    },
                    "total": { "dataIngestedInGB": 0.5, "totalCostInUSD": 0.03125 },
                    "retentionInDays": null,
                    "sessionReplayRetentionInDays": 45
                },
                {
                    "primaryEntityId": host.to_string(),
                    "primaryEntityType": "Host",
                    "name": "db-1",
                    "byProduct": { "Metrics": { "dataIngestedInGB": 0.25, "totalCostInUSD": 0.0625 } },
                    "total": { "dataIngestedInGB": 0.25, "totalCostInUSD": 0.0625 },
                    "retentionInDays": 7,
                    "sessionReplayRetentionInDays": null
                },
                {
                    "primaryEntityId": usage_id,
                    "primaryEntityType": "Unknown",
                    "name": null,
                    "byProduct": { "Logs": { "dataIngestedInGB": 0.125, "totalCostInUSD": 0 } },
                    "total": { "dataIngestedInGB": 0.125, "totalCostInUSD": 0 },
                    "retentionInDays": null,
                    "sessionReplayRetentionInDays": null
                }
            ],
            "latestDay": "2026-03-05"
        })
    );

    // A member reads how much, not what it cost; a server without billing
    // tells nobody a cost.
    let (status, body) = get(&app, &project_uri, Some(&jwt("member")), Some(usage)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["isCostIncluded"], json!(false));
    assert_eq!(body["total"], json!({ "dataIngestedInGB": 3.875 }));
    assert_eq!(body["resources"][0]["name"], json!("checkout"));
    let (status, body) = get(
        &with_billing(false),
        &project_uri,
        Some(&jwt("owner")),
        Some(usage),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["isCostIncluded"], json!(false));
    assert_eq!(
        body["byProduct"]["Exceptions"],
        json!({ "dataIngestedInGB": 0.5 })
    );

    // A Telemetry role reads the usage, but not the services and hosts it
    // came from: those stay unnamed.
    let (status, body) = get(&app, &project_uri, Some(&jwt("telemetry")), Some(usage)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], json!({ "dataIngestedInGB": 3.875 }));
    let names: Vec<&Value> = body["resources"]
        .as_array()
        .map(|resources| resources.iter().map(|resource| &resource["name"]).collect())
        .unwrap_or_default();
    assert_eq!(names, vec![&Value::Null; 4]);

    // A grant limited to labels, or a block on labels, does not read it.
    for who in ["labelled", "blocked"] {
        let (status, body) = get(&app, &project_uri, Some(&jwt(who)), Some(usage)).await?;
        assert_eq!(status.as_u16(), 422, "{who}: {body}");
        assert_eq!(
            body["message"],
            json!("You need a role that reads this project's telemetry across the whole project (Project Owner, Project Admin, Project Member, Viewer or a Telemetry role), or a billing role, to see its telemetry usage."),
            "{who}"
        );
    }
    let (status, body) = get(&app, &project_uri, Some(&jwt("outsider")), Some(usage)).await?;
    assert_eq!(status.as_u16(), 422, "{body}");
    assert_eq!(
        body["message"],
        json!("You are not authorized to access this project's data.")
    );
    let (status, _) = get(&app, &project_uri, None, Some(usage)).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = get(
        &app,
        &format!("/api/telemetry-usage/project?startDay={d2}&endDay={d1}"),
        Some(&jwt("owner")),
        Some(usage),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], json!("startDay must not be after endDay."));

    // The instance admin reads every project, heaviest first, the deleted
    // one left out.
    let admin = jwt("admin");
    let list = |query: &str| format!("/api/telemetry-usage/admin/projects?{range}{query}");
    let (status, body) = get(&app, &list(""), Some(&admin), None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], json!(2));
    assert_eq!(body["skip"], json!(0));
    assert_eq!(body["limit"], json!(50));
    assert_eq!(body["isCostIncluded"], json!(true));
    assert_eq!(
        body["total"],
        json!({ "dataIngestedInGB": 11.875, "totalCostInUSD": 1.46875 })
    );
    assert_eq!(
        body["byProduct"]["Metrics"],
        json!({ "dataIngestedInGB": 8.25, "totalCostInUSD": 1.0625 })
    );
    let order = |body: &Value| -> Vec<String> {
        body["projects"]
            .as_array()
            .map(|projects| {
                projects
                    .iter()
                    .filter_map(|project| project["projectName"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    assert_eq!(order(&body), vec!["Zeta Proj", "Usage Proj"]);
    assert_eq!(
        body["projects"][0],
        json!({
            "projectId": zeta.to_string(),
            "projectName": "Zeta Proj",
            "byProduct": { "Metrics": { "dataIngestedInGB": 8, "totalCostInUSD": 1 } },
            "total": { "dataIngestedInGB": 8, "totalCostInUSD": 1 }
        })
    );
    let (_, body) = get(&app, &list("&sortBy=name"), Some(&admin), None).await?;
    assert_eq!(order(&body), vec!["Usage Proj", "Zeta Proj"]);
    let (_, body) = get(
        &app,
        &list("&sortBy=Metrics&sortOrder=asc"),
        Some(&admin),
        None,
    )
    .await?;
    assert_eq!(order(&body), vec!["Usage Proj", "Zeta Proj"]);
    let (_, body) = get(&app, &list("&skip=1&limit=1"), Some(&admin), None).await?;
    assert_eq!(order(&body), vec!["Usage Proj"]);
    assert_eq!(
        (body["count"].clone(), body["skip"].clone()),
        (json!(2), json!(1))
    );
    for (query, message) in [
        ("&sortBy=Active%20Monitoring", "sortBy must be total, name or one of the signals (Logs, Metrics, Traces, Exceptions, Profiles, Session Replay, Security Events)."),
        ("&sortOrder=up", "sortOrder must be asc or desc."),
        ("&limit=0", "limit must be from 1 to 500."),
        ("&skip=-1", "skip must be a whole number."),
    ] {
        let (status, body) = get(&app, &list(query), Some(&admin), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(body["message"], json!(message), "{query}");
    }

    // One project, as the instance admin reads it: every resource named.
    let one = |project: &str| format!("/api/telemetry-usage/admin/projects/{project}?{range}");
    let (status, body) = get(&app, &one(&usage_id), Some(&admin), None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["total"],
        json!({ "dataIngestedInGB": 3.875, "totalCostInUSD": 0.46875 })
    );
    assert_eq!(body["resources"][2]["name"], json!("db-1"));
    for (project, status_code, message) in [
        (Uuid::new_v4().to_string(), 404, "Project not found."),
        (gone.to_string(), 404, "Project not found."),
        (
            "not-a-project".to_string(),
            400,
            "projectId must be a project's ID.",
        ),
    ] {
        let (status, body) = get(&app, &one(&project), Some(&admin), None).await?;
        assert_eq!(status.as_u16(), status_code, "{project}: {body}");
        assert_eq!(body["message"], json!(message), "{project}");
    }

    // Only the instance admin.
    let (status, body) = get(&app, &list(""), Some(&jwt("owner")), None).await?;
    assert_eq!(status.as_u16(), 422, "{body}");
    assert_eq!(
        body["message"],
        json!("Unauthorized: Only master admins can perform this action.")
    );
    Ok(())
}
