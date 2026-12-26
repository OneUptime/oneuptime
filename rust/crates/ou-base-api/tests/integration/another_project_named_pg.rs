//! A request is made in one project: an API key's own, or the one of the `tenantid` header. A
//! script copied from the documentation, or one that is older than the project, names another in
//! its body, and its records are still made in, and read from, the request's project (#17043;
//! `OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use axum::body::Body;
use axum::Router;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{
    PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
/// Another customer's, with records of its own.
const ELSEWHERE: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
/// The project the API reference's examples name. No project has the ID.
const DOCUMENTED: &str = "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e";
const MEMBER: &str = "55555555-5555-4555-8555-555555555555";

/// Who asks: the headers of an API key, and those of a member signed in to the project.
type Caller = Vec<(&'static str, String)>;

fn server(pool: PgPool) -> TestResult<(Router, [Caller; 2])> {
    let resolver = InMemoryAuthResolver::new("another-project-named-secret");
    let project = PROJECT.to_string();
    let access = UserTenantAccessPermission {
        permissions: vec![UserPermission::allow("ProjectOwner")],
        is_sso_sign_in_awaited: false,
    };
    resolver.add_project(ProjectAuthState {
        project_id: project.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let key = Uuid::new_v4();
    let key_id = Uuid::new_v4().to_string();
    resolver.add_project_api_key(key, &project, key_id, "Deploys", access.clone(), false);
    resolver.set_user_global_permissions(
        MEMBER,
        UserGlobalAccessPermission {
            project_ids: vec![project.clone()],
            global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
        },
    );
    resolver.set_user_tenant_permissions(MEMBER, &project, access, Vec::new());
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: MEMBER.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool, None)),
        auth_resolver: Arc::new(resolver),
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    let member = vec![
        ("authorization", format!("Bearer {token}")),
        ("tenantid", project),
    ];
    Ok((app, [vec![("apikey", key.to_string())], member]))
}

async fn post(
    app: &Router,
    caller: &Caller,
    path: &str,
    body: &Value,
) -> TestResult<(StatusCode, Value)> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api{path}"))
        .header(header::CONTENT_TYPE, "application/json");
    for (name, value) in caller {
        request = request.header(*name, value);
    }
    let answer = app
        .clone()
        .oneshot(request.body(Body::from(serde_json::to_vec(body)?))?)
        .await?;
    let status = answer.status();
    let bytes = answer.into_body().collect().await?.to_bytes();
    let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, answer))
}

/// A record of `table` in `project`, with what the database asks for.
async fn stored(pool: &PgPool, table: &str, project: Uuid) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let descriptor = find_table(table).ok_or("no such table")?;
    let mut row = any_record(descriptor, id, project, |column| !column.nullable);
    // Nobody picks a value that is archived.
    if let Some(is_archived) = row.get_mut("isArchived") {
        *is_archived = json!(false);
    }
    store_record(pool, table, &row).await?;
    Ok(id)
}

/// `data` with the project the documentation names, by the column and by the relation over it.
fn as_documented(data: &Value, named: &str) -> Value {
    let mut data = data.as_object().cloned().unwrap_or_default();
    data.insert("projectId".to_string(), json!(named));
    data.insert("project".to_string(), json!("Example project"));
    json!({ "data": data })
}

#[tokio::test]
async fn a_request_is_answered_in_its_own_project_whatever_project_it_names() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for project in [PROJECT, ELSEWHERE] {
        let id = project.to_string();
        let row = json!({ "_id": id, "version": 1, "name": id, "slug": id });
        store_record(&pool, "Project", row.as_object().ok_or("row")?).await?;
    }
    let mut ours = HashMap::new();
    for table in ["MonitorStatus", "IncidentState", "IncidentSeverity"] {
        ours.insert(table, stored(&pool, table, PROJECT).await?);
    }
    for table in ["Label", "Monitor", "Incident"] {
        stored(&pool, table, ELSEWHERE).await?;
    }
    let (app, callers) = server(pool.clone())?;
    let elsewhere = ELSEWHERE.to_string();
    let named = [DOCUMENTED, elsewhere.as_str(), "my-project"];

    for (table, path, data) in [
        ("Label", "/label", json!({ "color": "#32a852" })),
        (
            "Monitor",
            "/monitor",
            json!({ "monitorType": "Manual", "currentMonitorStatusId": ours["MonitorStatus"] }),
        ),
        (
            "Incident",
            "/incident",
            json!({
                "title": "Checkout is down",
                "currentIncidentStateId": ours["IncidentState"],
                "incidentSeverityId": ours["IncidentSeverity"],
            }),
        ),
    ] {
        let mut made = 0;
        for (caller, who) in callers.iter().zip(["key", "member"]) {
            for project in named {
                let mut data = data.clone();
                if table != "Incident" {
                    data["name"] = json!(format!("{who} {project}"));
                }
                let body = as_documented(&data, project);
                let (status, answer) = post(&app, caller, path, &body).await?;
                assert_eq!(status, StatusCode::OK, "{who} {table} {project} {answer}");
                made += 1;
            }
        }
        let sql = format!(r#"SELECT "projectId", COUNT(*) FROM "{table}" GROUP BY 1 ORDER BY 1"#);
        let kept: Vec<(Uuid, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&pool)
            .await?;
        assert_eq!(kept, vec![(PROJECT, made), (ELSEWHERE, 1)], "{table}");

        // And read back by a request that names that project in its query.
        for caller in &callers {
            for project in named {
                let query = json!({ "projectId": project });
                let list = json!({ "query": query, "select": { "projectId": true }, "limit": 50 });
                let (status, answer) =
                    post(&app, caller, &format!("{path}/get-list"), &list).await?;
                assert_eq!(status, StatusCode::OK, "{table} {project} {answer}");
                assert_eq!(answer["count"], json!(made), "{table} {project} {answer}");
                let of: Vec<&Value> = (answer["data"].as_array().into_iter().flatten())
                    .map(|row| &row["projectId"]["value"])
                    .collect();
                assert_eq!(of, vec![&json!(PROJECT); made as usize]);

                let (_, answer) = post(
                    &app,
                    caller,
                    &format!("{path}/count"),
                    &json!({ "query": query }),
                )
                .await?;
                assert_eq!(answer["count"], json!(made), "{table} {project} {answer}");

                let grouped = json!({ "query": query, "groupBy": ["projectId"] });
                let (_, answer) =
                    post(&app, caller, &format!("{path}/count-by-group"), &grouped).await?;
                assert_eq!(answer["groups"][0]["count"], json!(made), "{answer}");
                assert_eq!(answer["groups"].as_array().map(Vec::len), Some(1));
            }
        }
    }
    Ok(())
}

/// A person adds their own phone number, which sends a code on the project's account: a number
/// for another project than the request's is asked for again, not added here.
#[tokio::test]
async fn what_a_person_adds_for_themselves_names_the_request_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (app, [_, member]) = server(pool.clone())?;
    let number = |project: Value| {
        let data = json!({ "phone": "+14155550123", "projectId": project });
        json!({ "data": data })
    };
    let other_project = [json!(DOCUMENTED), json!("my-project")];
    for project in other_project {
        let (status, answer) = post(&app, &member, "/user-sms", &number(project)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(
            answer["error"],
            "The project ID in the request body does not match the project in the 'tenantid' header."
        );
    }
    let count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "UserSMS""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0);

    // The request's own project, in any spelling, is not another one.
    let own = PROJECT.to_string();
    for project in [json!(own), json!(own.to_uppercase()), Value::Null] {
        let (_, answer) = post(&app, &member, "/user-sms", &number(project)).await?;
        let said = answer["error"].as_str().unwrap_or_default();
        assert!(!said.contains("does not match the project"), "{said}");
    }
    Ok(())
}
