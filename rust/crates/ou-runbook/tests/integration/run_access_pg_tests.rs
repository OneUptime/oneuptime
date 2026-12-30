//! A runbook is run, and its runs moved along, only by those whose grant to run it reaches it
//! (Node's `RunbookRunAccess`, #14674): a Runbook Member limited to some labels runs the
//! runbooks of those labels alone; a granular grant to run runbooks reaches every runbook of the
//! project; a block for a label, on any of these, keeps a runbook of that label from either.
//! People are signed in from rows written as Node writes them.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_db_pg::RecordingAuditEmitter;
use ou_runbook::{
    build_router, generate_webhook_secret_key, is_webhook_secret_key_shape, PgRunbookStore,
    RunbookExecutionEngine, RunbookJobExecutor, RunbookServerState,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(crate) const SECRET: &str = concat!("runs-", "of-", "labelled-", "runbooks");
const RUN_REFUSED: &str = "You do not have permission to start runbook executions in this project.";
const ADVANCE_REFUSED: &str =
    "You do not have permission to change runbook executions in this project.";
const WEBHOOK_URL_REFUSED: &str = "You do not have permission to see or reset this runbook's webhook URL. It starts runs of the runbook, so it is shown only to people who may edit the runbook and run it.";

/// A row of `table` holding `columns`, written as the database holds it: its id.
pub(crate) async fn row(pool: &PgPool, table: &str, columns: Value) -> TestResult<Uuid> {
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
pub(crate) struct Grant<'a> {
    pub(crate) permission: &'a str,
    pub(crate) is_block: bool,
    pub(crate) labels: &'a [Uuid],
}

/// A member of `project` signed in, whose team holds `grants`: their session's token.
pub(crate) async fn member(
    pool: &PgPool,
    project: Uuid,
    grants: &[Grant<'_>],
) -> TestResult<String> {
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

/// An API key of `project` that holds `grants`: the key.
pub(crate) async fn api_key(
    pool: &PgPool,
    project: Uuid,
    grants: &[Grant<'_>],
) -> TestResult<String> {
    let key = Uuid::new_v4().to_string();
    let stored: String =
        sqlx::query_scalar("SELECT encode(sha256(convert_to($1 || $2, 'UTF8')), 'hex')")
            .bind(SECRET)
            .bind(&key)
            .fetch_one(pool)
            .await?;
    let expires = chrono::Utc::now() + chrono::Duration::days(1);
    let api_key = json!({
        "projectId": project, "name": key, "slug": key, "apiKey": stored,
        "expiresAt": expires.to_rfc3339(), "isEnabled": true,
    });
    let api_key = row(pool, "ApiKey", api_key).await?;
    for grant in grants {
        let permission = json!({
            "projectId": project, "apiKeyId": api_key, "permission": grant.permission,
            "isBlockPermission": grant.is_block,
        });
        let permission = row(pool, "ApiKeyPermission", permission).await?;
        for label in grant.labels {
            sqlx::query(
                r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId") VALUES ($1, $2)"#,
            )
            .bind(permission)
            .bind(label)
            .execute(pool)
            .await?;
        }
    }
    Ok(key)
}

/// What the runbook routes answer `token`'s `POST` of `path` in `project`.
async fn ask(
    app: &Router,
    project: Uuid,
    token: &str,
    path: &str,
) -> TestResult<(StatusCode, Value)> {
    ask_with(
        app,
        project,
        ("authorization", &format!("Bearer {token}")),
        path,
    )
    .await
}

/// [`ask`], by whoever the header `credential` says.
pub(crate) async fn ask_with(
    app: &Router,
    project: Uuid,
    credential: (&str, &str),
    path: &str,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/runbook/{path}"))
        .header(credential.0, credential.1)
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

/// A team grant specifying explicit scope (`"All"` or `"Owned"`).
struct ScopedGrant<'a> {
    permission: &'a str,
    is_block: bool,
    labels: &'a [Uuid],
    scope: &'a str,
}

/// A signed-in member with explicit team/user IDs and scoped grants.
async fn member_with_ids(
    pool: &PgPool,
    project: Uuid,
    grants: &[ScopedGrant<'_>],
) -> TestResult<(Uuid, Uuid, String)> {
    let name = Uuid::new_v4().to_string();
    let email = format!("{name}@example.com");
    let team = row(
        pool,
        "Team",
        json!({ "projectId": project, "name": name, "slug": name }),
    )
    .await?;
    let user = row(
        pool,
        "User",
        json!({ "name": "Someone", "email": email, "slug": name, "isMasterAdmin": false }),
    )
    .await?;
    row(
        pool,
        "TeamMember",
        json!({
            "projectId": project,
            "teamId": team,
            "userId": user,
            "hasAcceptedInvitation": true,
        }),
    )
    .await?;
    for grant in grants {
        let permission = row(
            pool,
            "TeamPermission",
            json!({
                "projectId": project,
                "teamId": team,
                "permission": grant.permission,
                "isBlockPermission": grant.is_block,
                "scope": grant.scope,
            }),
        )
        .await?;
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
    let session = row(
        pool,
        "UserSession",
        json!({
            "userId": user,
            "refreshToken": name,
            "isRevoked": false,
            "refreshTokenExpiresAt": (now + chrono::Duration::days(1)).to_rfc3339(),
        }),
    )
    .await?;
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
    Ok((user, team, token))
}

/// A runbook of `project` labelled `label`, whose webhook is called with `secret_key`.
pub(crate) async fn webhook_runbook(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    label: Uuid,
    secret_key: Option<&str>,
) -> TestResult<Uuid> {
    let step = json!({ "id": "check", "name": "Check", "stepType": "Manual", "order": 1 });
    let rb = row(
        pool,
        "Runbook",
        json!({
            "projectId": project,
            "name": name,
            "slug": name,
            "isEnabled": true,
            "isWebhookEnabled": true,
            "webhookSecretKey": secret_key,
            "steps": [step],
        }),
    )
    .await?;
    sqlx::query(r#"INSERT INTO "RunbookLabel" ("runbookId", "labelId") VALUES ($1, $2)"#)
        .bind(rb)
        .bind(label)
        .execute(pool)
        .await?;
    Ok(rb)
}

async fn stored_webhook_secret(pool: &PgPool, runbook_id: Uuid) -> TestResult<Option<String>> {
    Ok(
        sqlx::query_scalar(r#"SELECT "webhookSecretKey" FROM "Runbook" WHERE "_id" = $1"#)
            .bind(runbook_id)
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn webhook_secret_routes_enforce_label_owner_block_rbac_and_audit_reset() -> TestResult {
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
    let audit = Arc::new(RecordingAuditEmitter::default());
    let state = RunbookServerState::new(engine)
        .with_pg_store(store)
        .with_auth_resolver(Arc::new(resolver))
        .with_audit_emitter(audit.clone());
    let app = build_router(Arc::new(state));

    let project = row(&pool, "Project", json!({ "name": "Acme", "slug": "acme" })).await?;
    let mk_label = |name: &str| json!({ "projectId": project, "name": name, "slug": name, "color": "#000000" });
    let staging = row(&pool, "Label", mk_label("staging")).await?;
    let production = row(&pool, "Label", mk_label("production")).await?;

    let initial_staging_key = generate_webhook_secret_key();
    let initial_prod_key = generate_webhook_secret_key();
    let rb_staging = webhook_runbook(
        &pool,
        project,
        "deploy-staging",
        staging,
        Some(&initial_staging_key),
    )
    .await?;
    let rb_prod = webhook_runbook(
        &pool,
        project,
        "deploy-prod",
        production,
        Some(&initial_prod_key),
    )
    .await?;
    let rb_prod_unseeded =
        webhook_runbook(&pool, project, "deploy-prod-unseeded", production, None).await?;

    // 1. Staging-scoped editor + granular CreateRunbookExecution:
    //    must be denied reading AND rotating the Production runbook's webhookSecretKey,
    //    while allowed on the Staging runbook (with AuditLog emitted on reset only).
    let (staging_user, _staging_team, staging_token) = member_with_ids(
        &pool,
        project,
        &[
            ScopedGrant {
                permission: "EditRunbook",
                is_block: false,
                labels: &[staging],
                scope: "All",
            },
            ScopedGrant {
                permission: "ReadRunbook",
                is_block: false,
                labels: &[staging],
                scope: "All",
            },
            ScopedGrant {
                permission: "CreateRunbookExecution",
                is_block: false,
                labels: &[],
                scope: "All",
            },
        ],
    )
    .await?;

    for path in [
        format!("webhook-secret/{rb_prod}"),
        format!("webhook-secret/{rb_prod}/reset"),
    ] {
        let (status, body) = ask(&app, project, &staging_token, &path).await?;
        assert_eq!(
            (status, message(&body)),
            (StatusCode::UNPROCESSABLE_ENTITY, WEBHOOK_URL_REFUSED),
            "staging member must be denied on prod runbook ({path})"
        );
    }
    assert_eq!(
        stored_webhook_secret(&pool, rb_prod).await?.as_deref(),
        Some(initial_prod_key.as_str()),
        "denied reset must not mutate prod webhookSecretKey"
    );
    assert!(
        audit.updates().is_empty(),
        "denied reset must not emit an AuditLog update"
    );

    let (status, body) = ask(
        &app,
        project,
        &staging_token,
        &format!("webhook-secret/{rb_staging}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["secretKey"], json!(initial_staging_key));
    assert!(
        audit.updates().is_empty(),
        "reading webhook secret must not write an AuditLog update"
    );

    let (status, body) = ask(
        &app,
        project,
        &staging_token,
        &format!("webhook-secret/{rb_staging}/reset"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rotated_staging_key = body["secretKey"]
        .as_str()
        .ok_or("missing rotated secretKey")?;
    assert!(is_webhook_secret_key_shape(rotated_staging_key));
    assert_ne!(rotated_staging_key, initial_staging_key);
    assert_eq!(
        stored_webhook_secret(&pool, rb_staging).await?.as_deref(),
        Some(rotated_staging_key)
    );

    let updates = audit.updates();
    assert_eq!(updates.len(), 1);
    let update = &updates[0];
    assert_eq!(update.event.table_name, "Runbook");
    assert_eq!(update.event.operation, "update");
    assert_eq!(update.event.record_id, rb_staging.to_string());
    assert_eq!(
        update.event.tenant_id.as_deref(),
        Some(project.to_string().as_str())
    );
    assert_eq!(
        update.event.user_id.as_deref(),
        Some(staging_user.to_string().as_str())
    );
    assert_eq!(update.event.actor_type, "User");
    assert_eq!(update.include_columns, vec!["webhookSecretKey".to_string()]);
    assert_eq!(update.before.get("name"), Some(&json!("deploy-staging")));
    assert_eq!(update.after.get("name"), Some(&json!("deploy-staging")));
    assert_ne!(
        update.before.get("webhookSecretKey"),
        update.after.get("webhookSecretKey")
    );
    assert!(
        update.before.get("webhookSecretKey") != Some(&Value::Null),
        "previously set secret should record non-null redacted before marker"
    );
    let serialized_audit = format!("{:?}", update);
    assert!(!serialized_audit.contains(&initial_staging_key));
    assert!(!serialized_audit.contains(rotated_staging_key));

    // 2. Project-wide RunbookAdmin with a label block on Production: denied on prod, allowed on staging.
    let (_, _, blocked_prod_token) = member_with_ids(
        &pool,
        project,
        &[
            ScopedGrant {
                permission: "RunbookAdmin",
                is_block: false,
                labels: &[],
                scope: "All",
            },
            ScopedGrant {
                permission: "RunbookAdmin",
                is_block: true,
                labels: &[production],
                scope: "All",
            },
        ],
    )
    .await?;
    for path in [
        format!("webhook-secret/{rb_prod}"),
        format!("webhook-secret/{rb_prod}/reset"),
    ] {
        let (status, body) = ask(&app, project, &blocked_prod_token, &path).await?;
        assert_eq!(
            (status, message(&body)),
            (StatusCode::UNPROCESSABLE_ENTITY, WEBHOOK_URL_REFUSED),
            "label-blocked RunbookAdmin must be denied on prod ({path})"
        );
    }
    let (status, body) = ask(
        &app,
        project,
        &blocked_prod_token,
        &format!("webhook-secret/{rb_staging}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // 3. Project-wide editor who may only RUN Staging runbooks (RunbookMember on staging):
    //    denied on Production because run grant does not reach Production.
    let (_, _, staging_runner_token) = member_with_ids(
        &pool,
        project,
        &[
            ScopedGrant {
                permission: "EditRunbook",
                is_block: false,
                labels: &[],
                scope: "All",
            },
            ScopedGrant {
                permission: "ReadRunbook",
                is_block: false,
                labels: &[],
                scope: "All",
            },
            ScopedGrant {
                permission: "RunbookMember",
                is_block: false,
                labels: &[staging],
                scope: "All",
            },
        ],
    )
    .await?;
    for path in [
        format!("webhook-secret/{rb_prod}"),
        format!("webhook-secret/{rb_prod}/reset"),
    ] {
        let (status, body) = ask(&app, project, &staging_runner_token, &path).await?;
        assert_eq!(
            (status, message(&body)),
            (StatusCode::UNPROCESSABLE_ENTITY, WEBHOOK_URL_REFUSED),
            "editor with staging-only run grant must be denied on prod ({path})"
        );
    }
    let (status, _) = ask(
        &app,
        project,
        &staging_runner_token,
        &format!("webhook-secret/{rb_staging}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    // 4. EditRunbook + CreateRunbookExecution WITHOUT ReadRunbook (Read-for-Write): denied.
    let (_, _, no_read_token) = member_with_ids(
        &pool,
        project,
        &[
            ScopedGrant {
                permission: "EditRunbook",
                is_block: false,
                labels: &[],
                scope: "All",
            },
            ScopedGrant {
                permission: "CreateRunbookExecution",
                is_block: false,
                labels: &[],
                scope: "All",
            },
        ],
    )
    .await?;
    for path in [
        format!("webhook-secret/{rb_prod}"),
        format!("webhook-secret/{rb_prod}/reset"),
    ] {
        let (status, body) = ask(&app, project, &no_read_token, &path).await?;
        assert_eq!(
            (status, message(&body)),
            (StatusCode::UNPROCESSABLE_ENTITY, WEBHOOK_URL_REFUSED),
            "caller without ReadRunbook must be denied ({path})"
        );
    }

    // 5. Owned-scoped RunbookAdmin: denied until named owner via RunbookOwnerUser / RunbookOwnerTeam.
    let (owned_user, owned_team, owned_token) = member_with_ids(
        &pool,
        project,
        &[ScopedGrant {
            permission: "RunbookAdmin",
            is_block: false,
            labels: &[],
            scope: "Owned",
        }],
    )
    .await?;
    for path in [
        format!("webhook-secret/{rb_prod}"),
        format!("webhook-secret/{rb_prod}/reset"),
        format!("webhook-secret/{rb_prod_unseeded}/reset"),
    ] {
        let (status, body) = ask(&app, project, &owned_token, &path).await?;
        assert_eq!(
            (status, message(&body)),
            (StatusCode::UNPROCESSABLE_ENTITY, WEBHOOK_URL_REFUSED),
            "Owned-scoped member must be denied before ownership ({path})"
        );
    }

    // Grant user ownership on rb_prod and team ownership on rb_prod_unseeded.
    row(
        &pool,
        "RunbookOwnerUser",
        json!({ "projectId": project, "runbookId": rb_prod, "userId": owned_user }),
    )
    .await?;
    row(
        &pool,
        "RunbookOwnerTeam",
        json!({ "projectId": project, "runbookId": rb_prod_unseeded, "teamId": owned_team }),
    )
    .await?;

    let (status, body) = ask(
        &app,
        project,
        &owned_token,
        &format!("webhook-secret/{rb_prod}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["secretKey"], json!(initial_prod_key));

    let (status, body) = ask(
        &app,
        project,
        &owned_token,
        &format!("webhook-secret/{rb_prod_unseeded}/reset"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let created_key = body["secretKey"].as_str().ok_or("missing created key")?;
    assert!(is_webhook_secret_key_shape(created_key));

    // Verify AuditLog entry for rotating a runbook that previously had no key records Null -> redacted.
    let updates = audit.updates();
    assert_eq!(updates.len(), 2);
    let second = &updates[1];
    assert_eq!(second.event.record_id, rb_prod_unseeded.to_string());
    assert_eq!(second.before.get("webhookSecretKey"), Some(&Value::Null));
    assert!(second.after.get("webhookSecretKey") != Some(&Value::Null));
    assert!(!format!("{:?}", second).contains(created_key));

    Ok(())
}

/// `permission` on every record, allowed or blocked.
fn everywhere(permission: &str, is_block: bool) -> Grant<'_> {
    Grant {
        permission,
        is_block,
        labels: &[],
    }
}

/// Someone signed in, and an API key, that both hold `grants`: the header each is known by.
async fn person_and_key(
    pool: &PgPool,
    project: Uuid,
    grants: &[Grant<'_>],
) -> TestResult<[(&'static str, String); 2]> {
    let token = member(pool, project, grants).await?;
    Ok([
        ("authorization", format!("Bearer {token}")),
        ("apikey", api_key(pool, project, grants).await?),
    ])
}

#[tokio::test]
async fn whoever_is_blocked_from_running_runbooks_runs_none_whatever_else_they_are() -> TestResult {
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
    let worker = RunbookJobExecutor::with_pg_store(engine, store);
    let app = build_router(Arc::new(state));

    let project = row(&pool, "Project", json!({ "name": "Acme", "slug": "acme" })).await?;
    let label = |name: &str| json!({ "projectId": project, "name": name, "slug": name, "color": "#000000" });
    let payments = row(&pool, "Label", label("payments")).await?;
    let search = row(&pool, "Label", label("search")).await?;
    let secret = generate_webhook_secret_key();
    let refund = webhook_runbook(&pool, project, "refund", payments, Some(&secret)).await?;
    let run = format!("run/{refund}");
    let webhook_url = [
        format!("webhook-secret/{refund}"),
        format!("webhook-secret/{refund}/reset"),
    ];

    // A run that waits at its step.
    let owner = member(&pool, project, &[everywhere("ProjectOwner", false)]).await?;
    let (status, body) = ask(&app, project, &owner, &run).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let execution: Uuid = body["runbookExecutionId"]
        .as_str()
        .ok_or("no run id")?
        .parse()?;
    worker
        .execute_by_id(execution)
        .await
        .map_err(|error| error.to_string())?;
    let steps = [
        format!("execution/{execution}/step/check/complete"),
        format!("execution/{execution}/step/check/skip"),
        format!("execution/{execution}/cancel"),
    ];

    for role in ["ProjectOwner", "ProjectMember", "RunbookAdmin"] {
        let no_runs = [
            everywhere(role, false),
            everywhere("CreateRunbookExecution", true),
        ];
        for (header, value) in person_and_key(&pool, project, &no_runs).await? {
            let refusals = [(&run, RUN_REFUSED)]
                .into_iter()
                .chain(steps.iter().map(|path| (path, ADVANCE_REFUSED)))
                .chain(webhook_url.iter().map(|path| (path, WEBHOOK_URL_REFUSED)));
            for (path, refusal) in refusals {
                let (status, body) = ask_with(&app, project, (header, &value), path).await?;
                assert_eq!(
                    (status, message(&body)),
                    (StatusCode::UNPROCESSABLE_ENTITY, refusal),
                    "{role} by {header}: {path}"
                );
            }
        }
        // Blocked from what only moves a run along: they start runs, and move none along.
        let no_steps = [
            everywhere(role, false),
            everywhere("EditRunbookExecution", true),
        ];
        for (header, value) in person_and_key(&pool, project, &no_steps).await? {
            let (status, body) = ask_with(&app, project, (header, &value), &run).await?;
            assert_eq!(status, StatusCode::OK, "{role} by {header}: {body}");
            for path in &steps {
                let (status, body) = ask_with(&app, project, (header, &value), path).await?;
                assert_eq!(
                    (status, message(&body)),
                    (StatusCode::UNPROCESSABLE_ENTITY, ADVANCE_REFUSED),
                    "{role} by {header}: {path}"
                );
            }
        }
    }
    // The one run and those of the six who are only blocked from moving runs along.
    assert_eq!(runs_of(&pool, refund).await?, 7);
    assert_eq!(
        stored_webhook_secret(&pool, refund).await?.as_deref(),
        Some(secret.as_str())
    );

    // A block for some labels takes the runbooks of those labels away, and no others, whichever
    // permission it is on and whichever runs them. One on Edit Runbook Execution keeps their runs
    // from being moved along, not from being started.
    let (its_label, another) = ([payments], [search]);
    for (allowed, blocked) in [
        ("ProjectMember", "ProjectMember"),
        ("ProjectMember", "RunbookAdmin"),
        ("ProjectMember", "CreateRunbookExecution"),
        ("ProjectMember", "EditRunbookExecution"),
        ("RunbookAdmin", "CreateRunbookExecution"),
        ("CreateRunbookExecution", "CreateRunbookExecution"),
        ("CreateRunbookExecution", "RunbookMember"),
        ("CreateRunbookExecution", "EditRunbookExecution"),
    ] {
        let with_block = |labels| {
            [
                everywhere(allowed, false),
                Grant {
                    permission: blocked,
                    is_block: true,
                    labels,
                },
            ]
        };
        let refused = |refusal| (StatusCode::UNPROCESSABLE_ENTITY, refusal);
        let starts = blocked == "EditRunbookExecution";
        for (header, value) in person_and_key(&pool, project, &with_block(&its_label)).await? {
            let mut asked = vec![(
                &run,
                if starts {
                    (StatusCode::OK, "")
                } else {
                    refused(RUN_REFUSED)
                },
            )];
            asked.extend(steps.iter().map(|path| (path, refused(ADVANCE_REFUSED))));
            if allowed == "RunbookAdmin" {
                let urls = webhook_url.iter();
                asked.extend(urls.map(|path| (path, refused(WEBHOOK_URL_REFUSED))));
            }
            for (path, expected) in asked {
                let (status, body) = ask_with(&app, project, (header, &value), path).await?;
                assert_eq!(
                    (status, message(&body)),
                    expected,
                    "{allowed} without {blocked} by {header}: {path}"
                );
            }
        }
        for (header, value) in person_and_key(&pool, project, &with_block(&another)).await? {
            let (status, body) = ask_with(&app, project, (header, &value), &run).await?;
            assert_eq!(
                (status, message(&body)),
                (StatusCode::OK, ""),
                "{allowed} without {blocked} by {header}"
            );
        }
    }

    // The run waited all the while, and goes on for somebody who may move it along.
    let (status, body) = ask(&app, project, &owner, &steps[0]).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}
