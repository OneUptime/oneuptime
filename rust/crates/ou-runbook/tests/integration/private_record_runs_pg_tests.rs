//! A run of a runbook linked to a private incident is started, moved along and cancelled only by
//! those who own the incident (Node's `RunbookPrivateRecordAccess` and the run route's
//! `checkNamedRecordsOf`): anyone else is told of the incident and of its run as of records that
//! do not exist, and neither changes. People are signed in from rows written as Node writes them.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_db_pg::refusal_message;
use ou_runbook::{
    build_router, PgRunbookStore, RunbookExecutionEngine, RunbookJobExecutor, RunbookServerState,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("runs-", "about-", "private-", "records");

/// A row of `table` holding `columns`, written as the database holds it: its id.
pub(super) async fn row(pool: &PgPool, table: &str, columns: Value) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let mut row = columns.as_object().cloned().unwrap_or_default();
    row.insert("_id".to_string(), json!(id));
    row.insert("version".to_string(), json!(1));
    let names: Vec<String> = row.keys().map(|column| format!("\"{column}\"")).collect();
    let names = names.join(", ");
    let sql = format!(
        r#"INSERT INTO "{table}" ({names}) SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(sqlx::types::Json(Value::Object(row)))
        .execute(pool)
        .await?;
    Ok(id)
}

/// A member of `project` signed in: their id and their session's token.
async fn member(pool: &PgPool, project: Uuid) -> TestResult<(Uuid, String)> {
    let name = Uuid::new_v4().to_string();
    let email = format!("{name}@example.com");
    let team = json!({ "projectId": project, "name": name, "slug": name });
    let team = row(pool, "Team", team).await?;
    let user = json!({ "name": "Someone", "email": email, "slug": name, "isMasterAdmin": false });
    let user = row(pool, "User", user).await?;
    let joined = json!({
        "projectId": project, "teamId": team, "userId": user, "hasAcceptedInvitation": true,
    });
    row(pool, "TeamMember", joined).await?;
    let grant = json!({
        "projectId": project, "teamId": team, "permission": "ProjectMember",
        "isBlockPermission": false, "scope": "All",
    });
    row(pool, "TeamPermission", grant).await?;
    let now = chrono::Utc::now();
    let session = json!({
        "userId": user, "refreshToken": name, "isRevoked": false,
        "refreshTokenExpiresAt": (now + chrono::Duration::days(1)).to_rfc3339(),
    });
    let session = row(pool, "UserSession", session).await?;
    let token = sign_session_token(
        SECRET,
        &SessionTokenFields {
            user_id: user.to_string(),
            email,
            name: "Someone".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: session.to_string(),
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        now.timestamp() - 1,
        900,
    );
    Ok((user, token))
}

/// What the runbook routes answer `token`'s `POST` of `path` in `project`: the status, and the
/// body.
async fn ask(
    app: &Router,
    project: Uuid,
    token: &str,
    path: &str,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/runbook/{path}"))
        .header("authorization", format!("Bearer {token}"))
        .header("tenantid", project.to_string())
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

/// The refusal an answer holds.
fn message(body: &Value) -> &str {
    ["error", "message"]
        .iter()
        .find_map(|key| body[*key].as_str())
        .unwrap_or_default()
}

/// A private incident of `project` that `owner` alone owns.
async fn private_incident(pool: &PgPool, project: Uuid, owner: Uuid) -> TestResult<Uuid> {
    let setting = |name: &str| {
        json!({
            "projectId": project, "name": name, "slug": name, "color": "#ff0000", "order": 1,
        })
    };
    let state = row(pool, "IncidentState", setting("created")).await?;
    let severity = row(pool, "IncidentSeverity", setting("high")).await?;
    let incident = json!({
        "projectId": project, "title": "Breach", "slug": "breach", "isPrivate": true,
        "currentIncidentStateId": state, "incidentSeverityId": severity,
    });
    let incident = row(pool, "Incident", incident).await?;
    let owns = json!({ "projectId": project, "incidentId": incident, "userId": owner });
    row(pool, "IncidentOwnerUser", owns).await?;
    Ok(incident)
}

#[tokio::test]
async fn a_run_about_a_private_incident_is_its_owners_to_start_move_along_and_cancel() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    let resolver = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        },
        SECRET.to_string(),
    );
    let store = Arc::new(PgRunbookStore::new(pool.clone()));
    let state = RunbookServerState::new(engine.clone())
        .with_pg_store(store.clone())
        .with_auth_resolver(Arc::new(resolver));
    // The worker that takes a run from PostgreSQL, runs it and writes it back.
    let worker = RunbookJobExecutor::with_pg_store(engine.clone(), store);
    let app = build_router(Arc::new(state));

    let project = row(&pool, "Project", json!({ "name": "Acme", "slug": "acme" })).await?;
    let (owner, owner_token) = member(&pool, project).await?;
    let (_, other_token) = member(&pool, project).await?;
    let incident = private_incident(&pool, project, owner).await?;
    let check = |id: &str, order: i32| json!({ "id": id, "name": id, "stepType": "Manual", "order": order });
    let runbook = json!({
        "projectId": project, "name": "Contain", "slug": "contain", "isEnabled": true,
        "steps": [check("first", 1), check("second", 2)],
    });
    let runbook = row(&pool, "Runbook", runbook).await?;
    let run = format!("run/{runbook}");
    let about_it = json!({ "incidentId": incident });

    // The incident is not there for somebody who does not own it, and nothing runs.
    let (status, body) = ask(&app, project, &other_token, &run, about_it.clone()).await?;
    let missing = [format!("Incident \"{incident}\"")];
    assert_eq!(
        (status, message(&body)),
        (
            StatusCode::BAD_REQUEST,
            refusal_message(Some("runbook execution"), &missing).as_str()
        )
    );
    let runs: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "RunbookExecution""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(runs, 0);
    // A run about nothing is theirs to start.
    let (status, body) = ask(&app, project, &other_token, &run, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Its owner starts one, and it waits at its first step.
    let (status, body) = ask(&app, project, &owner_token, &run, about_it).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let execution: Uuid = body["runbookExecutionId"]
        .as_str()
        .ok_or("no run id")?
        .parse()?;
    worker
        .execute_by_id(execution)
        .await
        .map_err(|error| error.to_string())?;

    // Nobody else moves it along or cancels it: to them there is no such run.
    let complete = format!("execution/{execution}/step/first/complete");
    let skip = format!("execution/{execution}/step/first/skip");
    let cancel = format!("execution/{execution}/cancel");
    for path in [&complete, &skip, &cancel] {
        let (status, body) = ask(&app, project, &other_token, path, json!({})).await?;
        assert_eq!(
            (status, message(&body)),
            (
                StatusCode::NOT_FOUND,
                "OneUptime could not find this runbook run. It may have been deleted."
            ),
            "{path}"
        );
    }
    for path in [&complete, &cancel] {
        let (status, body) = ask(&app, project, &owner_token, path, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    let left_in: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "RunbookExecution" WHERE "_id" = $1"#)
            .bind(execution)
            .fetch_one(&pool)
            .await?;
    assert_eq!(left_in, "Cancelled");
    Ok(())
}
