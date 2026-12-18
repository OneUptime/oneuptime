//! A runbook is run, and its runs moved along, only by those whose grant to run it reaches it
//! (Node's `RunbookRunAccess`, #14674): a Runbook Member limited to some labels runs the
//! runbooks of those labels alone; a block on a label keeps a runbook of that label from a role
//! that otherwise reaches every runbook; a granular grant to run runbooks reaches every runbook
//! of the project. People are signed in from rows written as Node writes them.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_runbook::{
    build_router, PgRunbookStore, RunbookExecutionEngine, RunbookJobExecutor, RunbookServerState,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("runs-", "of-", "labelled-", "runbooks");
const RUN_REFUSED: &str = "You do not have permission to start runbook executions in this project.";
const ADVANCE_REFUSED: &str =
    "You do not have permission to change runbook executions in this project.";

/// A row of `table` holding `columns`, written as the database holds it: its id.
async fn row(pool: &PgPool, table: &str, columns: Value) -> TestResult<Uuid> {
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

/// A grant of a team: a permission, allowed or blocked, on `labels` or on every record.
struct Grant<'a> {
    permission: &'a str,
    is_block: bool,
    labels: &'a [Uuid],
}

/// A member of `project` signed in, whose team holds `grants`: their session's token.
async fn member(pool: &PgPool, project: Uuid, grants: &[Grant<'_>]) -> TestResult<String> {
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
    for grant in grants {
        let permission = json!({
            "projectId": project, "teamId": team, "permission": grant.permission,
            "isBlockPermission": grant.is_block, "scope": "All",
        });
        let permission = row(pool, "TeamPermission", permission).await?;
        for label in grant.labels {
            sqlx::query(
                r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
            )
            .bind(permission)
            .bind(label)
            .execute(pool)
            .await?;
        }
    }
    let now = chrono::Utc::now();
    let session = json!({
        "userId": user, "refreshToken": name, "isRevoked": false,
        "refreshTokenExpiresAt": (now + chrono::Duration::days(1)).to_rfc3339(),
    });
    let session = row(pool, "UserSession", session).await?;
    Ok(sign_session_token(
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
    ))
}

/// What the runbook routes answer `token`'s `POST` of `path` in `project`.
async fn ask(
    app: &Router,
    project: Uuid,
    token: &str,
    path: &str,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/runbook/{path}"))
        .header("authorization", format!("Bearer {token}"))
        .header("tenantid", project.to_string())
        .header("content-type", "application/json")
        .body(Body::from("{}"))?;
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

/// A runbook of `project` labelled `label`, with a manual step to wait at.
async fn runbook(pool: &PgPool, project: Uuid, name: &str, label: Uuid) -> TestResult<Uuid> {
    let step = json!({ "id": "check", "name": "Check", "stepType": "Manual", "order": 1 });
    let runbook = json!({
        "projectId": project, "name": name, "slug": name, "isEnabled": true, "steps": [step],
    });
    let runbook = row(pool, "Runbook", runbook).await?;
    sqlx::query(r#"INSERT INTO "RunbookLabel" ("runbookId", "labelId") VALUES ($1, $2)"#)
        .bind(runbook)
        .bind(label)
        .execute(pool)
        .await?;
    Ok(runbook)
}

async fn runs_of(pool: &PgPool, runbook: Uuid) -> TestResult<i64> {
    Ok(
        sqlx::query_scalar(r#"SELECT count(*) FROM "RunbookExecution" WHERE "runbookId" = $1"#)
            .bind(runbook)
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn a_runbook_is_run_and_moved_along_by_those_whose_grant_reaches_it() -> TestResult {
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
    let worker = RunbookJobExecutor::with_pg_store(engine.clone(), store);
    let app = build_router(Arc::new(state));

    let project = row(&pool, "Project", json!({ "name": "Acme", "slug": "acme" })).await?;
    let label = |name: &str| json!({ "projectId": project, "name": name, "slug": name, "color": "#000000" });
    let payments = row(&pool, "Label", label("payments")).await?;
    let search = row(&pool, "Label", label("search")).await?;
    let refund = runbook(&pool, project, "refund", payments).await?;
    let reindex = runbook(&pool, project, "reindex", search).await?;

    // A Runbook Member of the payments label, one of every runbook but those labelled search,
    // and someone who may start any run.
    let payments_member = member(
        &pool,
        project,
        &[Grant {
            permission: "RunbookMember",
            is_block: false,
            labels: &[payments],
        }],
    )
    .await?;
    let all_but_search = member(
        &pool,
        project,
        &[
            Grant {
                permission: "RunbookMember",
                is_block: false,
                labels: &[],
            },
            Grant {
                permission: "RunbookMember",
                is_block: true,
                labels: &[search],
            },
        ],
    )
    .await?;
    let any_run = member(
        &pool,
        project,
        &[Grant {
            permission: "CreateRunbookExecution",
            is_block: false,
            labels: &[],
        }],
    )
    .await?;

    for token in [&payments_member, &all_but_search] {
        let (status, body) = ask(&app, project, token, &format!("run/{refund}")).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = ask(&app, project, token, &format!("run/{reindex}")).await?;
        assert_eq!(
            (status, message(&body)),
            (StatusCode::UNPROCESSABLE_ENTITY, RUN_REFUSED)
        );
    }
    assert_eq!(runs_of(&pool, refund).await?, 2);
    assert_eq!(runs_of(&pool, reindex).await?, 0);

    // A granular grant to run runbooks reaches every runbook of the project.
    let (status, body) = ask(&app, project, &any_run, &format!("run/{reindex}")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let execution: Uuid = body["runbookExecutionId"]
        .as_str()
        .ok_or("no run id")?
        .parse()?;
    worker
        .execute_by_id(execution)
        .await
        .map_err(|error| error.to_string())?;
    let starter: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "triggeredByUserId" FROM "RunbookExecution" WHERE "_id" = $1"#,
    )
    .bind(execution)
    .fetch_one(&pool)
    .await?;
    assert!(starter.is_some());

    // Its run is moved along only by those who may run its runbook.
    let complete = format!("execution/{execution}/step/check/complete");
    let skip = format!("execution/{execution}/step/check/skip");
    let cancel = format!("execution/{execution}/cancel");
    for token in [&payments_member, &all_but_search] {
        for path in [&complete, &skip, &cancel] {
            let (status, body) = ask(&app, project, token, path).await?;
            assert_eq!(
                (status, message(&body)),
                (StatusCode::UNPROCESSABLE_ENTITY, ADVANCE_REFUSED),
                "{path}"
            );
        }
    }
    let (status, body) = ask(&app, project, &any_run, &complete).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let left_in: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "RunbookExecution" WHERE "_id" = $1"#)
            .bind(execution)
            .fetch_one(&pool)
            .await?;
    assert_ne!(left_in, "Cancelled");
    Ok(())
}
