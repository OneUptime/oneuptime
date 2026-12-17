//! Live PostgreSQL + live Valkey integration tests for GitHub App OAuth
//! browser-bound state & redirects (#13945), installation/repository lifecycle
//! webhooks, interactive mention/issue/PR/check_suite/deployment/release
//! webhook handling (#14164), and Node webhook status codes (#13889).

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{AtomicCacheBackend, CacheBackend, ValkeyCacheBackend};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::github::{
    compute_code_host_hmac_sha256, sha256_hex, DELIVERY_DEDUPE_PREFIX, WORKSPACE_OAUTH_STATE_PREFIX,
};
use ou_domain_core::{
    build_router, CoreDomainConfig, CoreDomainState, GitHubAppConfig, InMemoryGitHubClient,
    PgCoreStore, BROWSER_BINDING_COOKIE_NAME,
};
use ou_http_kit::sign_oneuptime_webhook;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "github-pg-valkey-jwt-secret";
const ENCRYPTION_SECRET: &str = "github-pg-valkey-enc-secret";
const WEBHOOK_SECRET: &str = "github-pg-valkey-webhook-secret";

fn extract_cookie_pair(headers: &HeaderMap, name: &str) -> Option<String> {
    for val in headers.get_all("set-cookie") {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        let first = raw.split(';').next().unwrap_or_default().trim();
        if first.starts_with(&format!("{name}=")) {
            return Some(first.to_string());
        }
    }
    None
}

fn extract_query_param(url: &str, key: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k == key {
            return Some(v.to_string());
        }
    }
    None
}

async fn send_get(
    app: &Router,
    uri: &str,
    bearer: Option<&str>,
    project_id: Option<&str>,
    cookie: Option<&str>,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method("GET").uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    if let Some(pid) = project_id {
        builder = builder.header(HEADER_PROJECT_ID, pid);
    }
    if let Some(ck) = cookie {
        builder = builder.header("cookie", ck);
    }
    let resp = app.clone().oneshot(builder.body(Body::empty())?).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, headers, json))
}

async fn post_webhook(
    app: &Router,
    event: &str,
    delivery_id: &str,
    payload: &Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let body = serde_json::to_vec(payload)?;
    let sig = sign_oneuptime_webhook(WEBHOOK_SECRET, &body);
    let req = Request::builder()
        .method("POST")
        .uri("/api/github/webhook")
        .header("content-type", "application/json")
        .header("x-github-event", event)
        .header("x-github-delivery", delivery_id)
        .header("x-hub-signature-256", sig)
        .body(Body::from(body))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, json))
}

#[tokio::test]
async fn github_oauth_browser_binding_repo_sync_and_interactive_webhooks_work_on_postgres_and_valkey(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey_url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => return Ok(()),
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);

    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let run_tag = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "password", "isEmailVerified",
           "isMasterAdmin", "isBlocked", "enableTwoFactorAuth", "version")
           VALUES ($1, $2, 'Member', $3, 'hash', true, false, false, false, 1)"#,
    )
    .bind(member_id)
    .bind(format!("gh-member-{run_tag}@example.com"))
    .bind(format!("gh-member-{run_tag}"))
    .execute(&pool)
    .await?;

    for (pid, name, slug) in [
        (project_id, "GitHub Project", format!("gh-proj-{run_tag}")),
        (
            other_project_id,
            "Unbound Project",
            format!("gh-other-{run_tag}"),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "paymentProviderPlanId", "version")
               VALUES ($1, $2, $3, 'price_growth_m', 1)"#,
        )
        .bind(pid)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        member_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        member_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let member_token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: member_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: Some(Utc::now().timestamp() + 3600),
    })?;

    let pg_store = Arc::new(
        PgCoreStore::new(pool.clone())
            .with_encryption_secret(ENCRYPTION_SECRET)
            .with_atomic_cache(Arc::clone(&valkey)),
    );
    let config = CoreDomainConfig {
        encryption_secret: ENCRYPTION_SECRET.to_string(),
        github_webhook_secret: Some(WEBHOOK_SECRET.to_string()),
        host: "oneuptime.test".to_string(),
        billing_enabled: true,
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(
        config,
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        pg_store,
    );
    state.cache = Some(Arc::clone(&valkey) as Arc<dyn CacheBackend>);
    state.atomic_cache = Some(Arc::clone(&valkey) as Arc<dyn AtomicCacheBackend>);
    state.github_client = Arc::new(InMemoryGitHubClient);
    state.github_app = GitHubAppConfig {
        app_id: Some("10001".to_string()),
        app_name: Some("OneUptime".to_string()),
        client_id: Some("gh-client-id".to_string()),
        client_secret: Some("gh-client-secret".to_string()),
        private_key: None,
    };
    let app = build_router(Arc::new(state));

    let mut valkey_keys_to_clean: Vec<String> = Vec::new();
    let pid_str = project_id.to_string();

    // 1. Browser-bound OAuth connect-existing multi-installation flow on live Valkey + Postgres.
    let (st, headers, body) = send_get(
        &app,
        "/api/github/connect-existing-url",
        Some(&member_token),
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "body={body}");
    let cookie = extract_cookie_pair(&headers, BROWSER_BINDING_COOKIE_NAME)
        .ok_or("missing browser binding cookie")?;
    let auth_url = body["authorizeUrl"]
        .as_str()
        .ok_or("missing authorizeUrl")?;
    let oauth_state = extract_query_param(auth_url, "state").ok_or("missing state")?;
    let state_key = format!("{WORKSPACE_OAUTH_STATE_PREFIX}{}", sha256_hex(&oauth_state));
    valkey_keys_to_clean.push(state_key.clone());
    assert!(
        valkey.get(&state_key).await?.is_some(),
        "OAuth state must be stored in Valkey"
    );

    // Cross-browser presentation fails with link-invalid AND atomically removes the Valkey key.
    let (st_bad, headers_bad, _) = send_get(
        &app,
        &format!("/api/github/auth/callback?code=multi-install&state={oauth_state}"),
        None,
        None,
        Some(&format!(
            "{BROWSER_BINDING_COOKIE_NAME}=wrong-browser-cookie-value-that-is-43chars1"
        )),
    )
    .await?;
    assert_eq!(st_bad, StatusCode::FOUND);
    assert_eq!(
        headers_bad.get("location").and_then(|v| v.to_str().ok()),
        Some("http://oneuptime.test/dashboard/connect-return?provider=github&error=link-invalid")
    );
    assert!(
        valkey.get(&state_key).await?.is_none(),
        "state must be burned atomically on callback presentation"
    );

    // Start again with the same browser cookie -> multi-install -> ?choice= -> peek -> pick 10043.
    let (st, headers, body) = send_get(
        &app,
        "/api/github/connect-existing-url",
        Some(&member_token),
        Some(&pid_str),
        Some(&cookie),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let cookie = extract_cookie_pair(&headers, BROWSER_BINDING_COOKIE_NAME).unwrap_or(cookie);
    let state2 = extract_query_param(body["authorizeUrl"].as_str().unwrap_or_default(), "state")
        .ok_or("missing state2")?;
    valkey_keys_to_clean.push(format!(
        "{WORKSPACE_OAUTH_STATE_PREFIX}{}",
        sha256_hex(&state2)
    ));

    let (st_multi, headers_multi, _) = send_get(
        &app,
        &format!("/api/github/auth/callback?code=multi-install&state={state2}"),
        None,
        None,
        Some(&cookie),
    )
    .await?;
    assert_eq!(st_multi, StatusCode::FOUND);
    let multi_loc = headers_multi
        .get("location")
        .and_then(|v| v.to_str().ok())
        .ok_or("missing multi location")?;
    let choice_tok = extract_query_param(multi_loc, "choice").ok_or("missing choice token")?;
    valkey_keys_to_clean.push(format!(
        "{WORKSPACE_OAUTH_STATE_PREFIX}{}",
        sha256_hex(&choice_tok)
    ));
    let choice_cookie =
        extract_cookie_pair(&headers_multi, BROWSER_BINDING_COOKIE_NAME).unwrap_or(cookie);

    let (st_choices, _, choices_json) = send_get(
        &app,
        &format!("/api/github/installation-choices?choice={choice_tok}"),
        Some(&member_token),
        Some(&pid_str),
        Some(&choice_cookie),
    )
    .await?;
    assert_eq!(st_choices, StatusCode::OK, "choices={choices_json}");
    assert_eq!(
        choices_json["installations"].as_array().map(Vec::len),
        Some(2)
    );

    let (st_pick, headers_pick, _) = send_get(
        &app,
        &format!("/api/github/auth/callback?state={choice_tok}&installation_id=10043"),
        None,
        None,
        Some(&choice_cookie),
    )
    .await?;
    assert_eq!(st_pick, StatusCode::FOUND);
    assert_eq!(
        headers_pick.get("location").and_then(|v| v.to_str().ok()),
        Some(
            format!("http://oneuptime.test/dashboard/{pid_str}/code?installation_id=10043")
                .as_str()
        )
    );

    // Verify Project.gitHubAppInstallationId and imported CodeRepository on Postgres.
    let bound_inst: Option<String> =
        sqlx::query_scalar(r#"SELECT "gitHubAppInstallationId" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(bound_inst.as_deref(), Some("10043"));

    let imported_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "CodeRepository"
           WHERE "projectId" = $1 AND "gitHubAppInstallationId" = '10043' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(imported_count, 1);

    // Unbound project must NOT receive any repositories.
    let other_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "CodeRepository" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(other_project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(other_count, 0);

    // 2. installation_repositories added/removed syncs Postgres CodeRepository rows.
    let d_add = format!("dlv-add-{run_tag}");
    valkey_keys_to_clean.push(format!("{DELIVERY_DEDUPE_PREFIX}{d_add}"));
    let (st_add, body_add) = post_webhook(
        &app,
        "installation_repositories",
        &d_add,
        &json!({
            "action": "added",
            "installation": { "id": 10043 },
            "repositories_added": [
                { "full_name": "beta-org/api-server", "default_branch": "main" }
            ],
            "repositories_removed": []
        }),
    )
    .await?;
    assert_eq!(st_add, StatusCode::OK, "body={body_add}");
    assert_eq!(body_add["success"], json!(true));
    assert_eq!(body_add["message"], json!("Webhook received"));

    let api_repo_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "CodeRepository"
           WHERE "projectId" = $1
             AND "organizationName" = 'beta-org'
             AND "repositoryName" = 'api-server'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    // 3. Interactive issue_comment mention creates an AIRun on Postgres and dedupes retries via Valkey.
    let d_mention = format!("dlv-mention-{run_tag}");
    valkey_keys_to_clean.push(format!("{DELIVERY_DEDUPE_PREFIX}{d_mention}"));
    let mention_payload = json!({
        "action": "created",
        "installation": { "id": 10043 },
        "repository": { "full_name": "beta-org/api-server" },
        "issue": { "number": 42 },
        "comment": { "id": 777, "body": "@oneuptime fix the race condition in retry loop" },
        "sender": { "login": "alice-dev", "type": "User" }
    });
    let (st_m1, body_m1) =
        post_webhook(&app, "issue_comment", &d_mention, &mention_payload).await?;
    assert_eq!(st_m1, StatusCode::OK, "body={body_m1}");
    assert_eq!(
        body_m1,
        json!({
            "success": true,
            "message": "Webhook received",
            "handled": true,
            "outcome": "run-started",
        })
    );

    let ai_runs_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun"
           WHERE "projectId" = $1 AND "codeRepositoryId" = $2 AND "status" = 'Queued'"#,
    )
    .bind(project_id)
    .bind(api_repo_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ai_runs_count, 1);
    // The run carries the recipe a Runner takes it by, and what was asked where.
    let (task_type, task_context): (Option<String>, Option<serde_json::Value>) = sqlx::query_as(
        r#"SELECT "codeFixTaskType", "taskContext" FROM "AIRun"
           WHERE "projectId" = $1 AND "codeRepositoryId" = $2"#,
    )
    .bind(project_id)
    .bind(api_repo_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(task_type.as_deref(), Some("GitHubIssueFix"));
    let github = task_context
        .as_ref()
        .and_then(|context| context.get("github"))
        .ok_or("the run names its GitHub conversation")?;
    assert_eq!(github["codeRepositoryId"], json!(api_repo_id.to_string()));
    assert_eq!(github["installationId"], json!("10043"));
    assert_eq!(github["organizationName"], json!("beta-org"));
    assert_eq!(github["repositoryName"], json!("api-server"));
    assert_eq!(github["commandType"], json!("Implement"));
    assert_eq!(github["issueNumber"], json!(42));
    assert!(github.get("pullRequestNumber").is_none());
    assert!(github["instruction"]
        .as_str()
        .is_some_and(|instruction| instruction.contains("race condition")));

    // Same delivery ID replayed -> duplicate-delivery (no second AIRun).
    let (st_m2, body_m2) =
        post_webhook(&app, "issue_comment", &d_mention, &mention_payload).await?;
    assert_eq!(st_m2, StatusCode::OK);
    assert_eq!(body_m2["handled"], json!(false));
    assert_eq!(body_m2["outcome"], json!("duplicate-delivery"));

    // Read-only collaborator is rejected cleanly.
    let d_ro = format!("dlv-ro-{run_tag}");
    valkey_keys_to_clean.push(format!("{DELIVERY_DEDUPE_PREFIX}{d_ro}"));
    let (st_ro, body_ro) = post_webhook(
        &app,
        "issue_comment",
        &d_ro,
        &json!({
            "action": "created",
            "installation": { "id": 10043 },
            "repository": { "full_name": "beta-org/api-server" },
            "issue": { "number": 42 },
            "comment": { "id": 778, "body": "@oneuptime fix this" },
            "sender": { "login": "readonly-user", "type": "User" }
        }),
    )
    .await?;
    assert_eq!(st_ro, StatusCode::OK);
    assert_eq!(body_ro["handled"], json!(false));
    assert_eq!(body_ro["outcome"], json!("unresolvable-context"));

    // 4. issues labeled with default trigger label "oneuptime" starts an AIRun.
    let d_label = format!("dlv-label-{run_tag}");
    valkey_keys_to_clean.push(format!("{DELIVERY_DEDUPE_PREFIX}{d_label}"));
    let (st_lbl, body_lbl) = post_webhook(
        &app,
        "issues",
        &d_label,
        &json!({
            "action": "labeled",
            "installation": { "id": 10043 },
            "repository": { "full_name": "beta-org/api-server" },
            "issue": { "number": 55 },
            "label": { "name": "oneuptime" },
            "sender": { "login": "alice-dev", "type": "User" }
        }),
    )
    .await?;
    assert_eq!(st_lbl, StatusCode::OK, "body={body_lbl}");
    assert_eq!(body_lbl["handled"], json!(true));
    assert_eq!(body_lbl["outcome"], json!("run-started"));

    let ai_runs_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1 AND "codeRepositoryId" = $2"#,
    )
    .bind(project_id)
    .bind(api_repo_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ai_runs_count, 2);

    // 5. Seed an open AIAgentTaskPullRequest; test pull_request synchronize, check_suite completed,
    //    and pull_request closed+merged updating Postgres rows!
    let fix_pr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest"
           ("_id", "projectId", "codeRepositoryId", "pullRequestNumber", "pullRequestState", "title", "version")
           VALUES ($1, $2, $3, 99, 'open', 'Fix crash', 1)"#,
    )
    .bind(fix_pr_id)
    .bind(project_id)
    .bind(api_repo_id)
    .execute(&pool)
    .await?;

    let d_sync = format!("dlv-sync-{run_tag}");
    valkey_keys_to_clean.push(format!("{DELIVERY_DEDUPE_PREFIX}{d_sync}"));
    let (st_sync, body_sync) = post_webhook(
        &app,
        "pull_request",
        &d_sync,
        &json!({
            "action": "synchronize",
            "installation": { "id": 10043 },
            "repository": { "full_name": "beta-org/api-server" },
            "pull_request": { "number": 99 }
        }),
    )
    .await?;
    assert_eq!(st_sync, StatusCode::OK, "body={body_sync}");
    assert_eq!(body_sync["handled"], json!(true));
    assert_eq!(body_sync["outcome"], json!("fix-pull-request-due-for-read"));

    let next_sync: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "nextSyncAt" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#)
            .bind(fix_pr_id)
            .fetch_one(&pool)
            .await?;
    assert!(next_sync.is_some());

    let d_cs = format!("dlv-cs-{run_tag}");
    valkey_keys_to_clean.push(format!("{DELIVERY_DEDUPE_PREFIX}{d_cs}"));
    let (st_cs, body_cs) = post_webhook(
        &app,
        "check_suite",
        &d_cs,
        &json!({
            "action": "completed",
            "installation": { "id": 10043 },
            "repository": { "full_name": "beta-org/api-server" },
            "check_suite": { "pull_requests": [{ "number": 99 }] }
        }),
    )
    .await?;
    assert_eq!(st_cs, StatusCode::OK, "body={body_cs}");
    assert_eq!(body_cs["handled"], json!(true));
    assert_eq!(body_cs["outcome"], json!("fix-pull-request-due-for-read"));

    let d_merge = format!("dlv-merge-{run_tag}");
    valkey_keys_to_clean.push(format!("{DELIVERY_DEDUPE_PREFIX}{d_merge}"));
    let (st_merge, body_merge) = post_webhook(
        &app,
        "pull_request",
        &d_merge,
        &json!({
            "action": "closed",
            "installation": { "id": 10043 },
            "repository": { "full_name": "beta-org/api-server" },
            "pull_request": {
                "number": 99,
                "merged": true,
                "merge_commit_sha": "deadbeef1234",
                "merged_at": "2026-04-01T12:30:00Z"
            }
        }),
    )
    .await?;
    assert_eq!(st_merge, StatusCode::OK, "body={body_merge}");
    assert_eq!(body_merge["handled"], json!(true));
    assert_eq!(body_merge["outcome"], json!("fix-pull-request-closed"));

    let (pr_state, pr_sha, pr_merged_at): (String, Option<String>, Option<DateTime<Utc>>) =
        sqlx::query_as(
            r#"SELECT "pullRequestState", "mergeCommitSha", "mergedAt"
               FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
        )
        .bind(fix_pr_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(pr_state, "merged");
    assert_eq!(pr_sha.as_deref(), Some("deadbeef1234"));
    assert!(pr_merged_at.is_some());

    // 6. Disabling GitHub commands on the repo returns commands-disabled.
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "isGitHubCommandsEnabled" = false WHERE "_id" = $1"#,
    )
    .bind(api_repo_id)
    .execute(&pool)
    .await?;

    let d_off = format!("dlv-off-{run_tag}");
    valkey_keys_to_clean.push(format!("{DELIVERY_DEDUPE_PREFIX}{d_off}"));
    let (st_off, body_off) = post_webhook(
        &app,
        "issue_comment",
        &d_off,
        &json!({
            "action": "created",
            "installation": { "id": 10043 },
            "repository": { "full_name": "beta-org/api-server" },
            "issue": { "number": 42 },
            "comment": { "id": 779, "body": "@oneuptime explain this" },
            "sender": { "login": "alice-dev", "type": "User" }
        }),
    )
    .await?;
    assert_eq!(st_off, StatusCode::OK);
    assert_eq!(body_off["handled"], json!(true));
    assert_eq!(body_off["outcome"], json!("commands-disabled"));

    // 7. installation_repositories removed soft-deletes the removed repo;
    //    installation deleted clears Project & remaining CodeRepository bindings.
    let d_rem = format!("dlv-rem-{run_tag}");
    valkey_keys_to_clean.push(format!("{DELIVERY_DEDUPE_PREFIX}{d_rem}"));
    let (st_rem, _) = post_webhook(
        &app,
        "installation_repositories",
        &d_rem,
        &json!({
            "action": "removed",
            "installation": { "id": 10043 },
            "repositories_added": [],
            "repositories_removed": [{ "full_name": "beta-org/api-server" }]
        }),
    )
    .await?;
    assert_eq!(st_rem, StatusCode::OK);

    let api_deleted: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "deletedAt" FROM "CodeRepository" WHERE "_id" = $1"#)
            .bind(api_repo_id)
            .fetch_one(&pool)
            .await?;
    assert!(api_deleted.is_some());

    let d_del = format!("dlv-del-{run_tag}");
    valkey_keys_to_clean.push(format!("{DELIVERY_DEDUPE_PREFIX}{d_del}"));
    let (st_del, _) = post_webhook(
        &app,
        "installation",
        &d_del,
        &json!({
            "action": "deleted",
            "installation": { "id": 10043 }
        }),
    )
    .await?;
    assert_eq!(st_del, StatusCode::OK);

    let cleared_inst: Option<String> =
        sqlx::query_scalar(r#"SELECT "gitHubAppInstallationId" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(cleared_inst, None);

    // Clean up all Valkey keys written by this test suite.
    for key in &valkey_keys_to_clean {
        let _ = valkey.delete(key).await;
    }

    Ok(())
}

#[tokio::test]
async fn code_host_webhooks_gitlab_forgejo_gitea_end_to_end_on_live_pg_valkey() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey_url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => return Ok(()),
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);

    let project_id = Uuid::new_v4();
    let gitlab_repo_id = Uuid::new_v4();
    let forgejo_repo_id = Uuid::new_v4();
    let run_tag = Uuid::new_v4().simple().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId")
           VALUES ($1, 1, 'CodeHost Test', $2, 'growth-plan')"#,
    )
    .bind(project_id)
    .bind(format!("codehost-test-{run_tag}"))
    .execute(&pool)
    .await?;

    let gitlab_secret = "gl-secret-token-xyz";
    let gitlab_enc = ou_crypto::encrypt(gitlab_secret, ENCRYPTION_SECRET);
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName",
               "repositoryUrl", "gitLabProjectId", "secretToken", "isGitHubCommandsEnabled"
           ) VALUES (
               $1, 1, $2, 'gl-repo', $3,
               'GitLab', 'acme-group', 'payments',
               'https://gitlab.example.com/acme-group/payments', '7742', $4, true
           )"#,
    )
    .bind(gitlab_repo_id)
    .bind(project_id)
    .bind(format!("gl-repo-{run_tag}"))
    .bind(&gitlab_enc)
    .execute(&pool)
    .await?;

    let forgejo_secret = "fj-hmac-secret-abc";
    let forgejo_enc = ou_crypto::encrypt(forgejo_secret, ENCRYPTION_SECRET);
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName",
               "repositoryUrl", "secretToken", "isGitHubCommandsEnabled"
           ) VALUES (
               $1, 1, $2, 'fj-repo', $3,
               'Forgejo', 'team-eng', 'worker',
               'https://code.example.com/team-eng/worker', $4, true
           )"#,
    )
    .bind(forgejo_repo_id)
    .bind(project_id)
    .bind(format!("fj-repo-{run_tag}"))
    .bind(&forgejo_enc)
    .execute(&pool)
    .await?;

    let auth_resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let store = Arc::new(
        PgCoreStore::new(pool.clone())
            .with_encryption_secret(ENCRYPTION_SECRET)
            .with_atomic_cache(Arc::clone(&valkey)),
    );
    let config = CoreDomainConfig {
        encryption_secret: ENCRYPTION_SECRET.to_string(),
        github_webhook_secret: Some(WEBHOOK_SECRET.to_string()),
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(
        config,
        auth_resolver as Arc<dyn ou_base_api::AuthResolver>,
        store,
    );
    state.cache = Some(Arc::clone(&valkey) as Arc<dyn CacheBackend>);
    state.atomic_cache = Some(Arc::clone(&valkey) as Arc<dyn AtomicCacheBackend>);
    let app = build_router(Arc::new(state));

    // 1. GitLab missing token -> 400.
    let gl_body = serde_json::to_vec(&json!({
        "object_kind": "note",
        "project": {
            "id": 7742,
            "path_with_namespace": "acme-group/payments",
            "web_url": "https://gitlab.example.com/acme-group/payments"
        },
        "user": { "username": "dev-alice", "bot": false },
        "object_attributes": { "note": "@oneuptime explain the retry logic" }
    }))?;
    let resp_missing = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gitlab/webhook")
                .header("content-type", "application/json")
                .body(Body::from(gl_body.clone()))?,
        )
        .await?;
    assert_eq!(resp_missing.status(), StatusCode::BAD_REQUEST);

    // 2. GitLab valid token -> 200 and parses @oneuptime command.
    let gl_dlv = format!("gl-uuid-{run_tag}");
    let resp_gl = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/gitlab/webhook/{gitlab_repo_id}"))
                .header("content-type", "application/json")
                .header("x-gitlab-token", gitlab_secret)
                .header("x-gitlab-event", "Note Hook")
                .header("x-gitlab-event-uuid", &gl_dlv)
                .body(Body::from(gl_body.clone()))?,
        )
        .await?;
    assert_eq!(resp_gl.status(), StatusCode::OK);
    let gl_json: Value = serde_json::from_slice(&resp_gl.into_body().collect().await?.to_bytes())?;
    assert_eq!(gl_json["success"], json!(true));
    // The command is read, and not acted on: never said to be handled (#14464).
    assert_eq!(gl_json["handled"], json!(false));
    assert_eq!(gl_json["outcome"], json!("command-not-acted-on"));

    // Duplicate delivery deduplicated.
    let resp_gl_dup = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gitlab/webhook")
                .header("content-type", "application/json")
                .header("x-gitlab-token", gitlab_secret)
                .header("x-gitlab-event", "Note Hook")
                .header("x-gitlab-event-uuid", &gl_dlv)
                .body(Body::from(gl_body))?,
        )
        .await?;
    assert_eq!(resp_gl_dup.status(), StatusCode::OK);
    let gl_dup_json: Value =
        serde_json::from_slice(&resp_gl_dup.into_body().collect().await?.to_bytes())?;
    assert_eq!(gl_dup_json["outcome"], json!("duplicate-delivery"));

    // A merge request's new state is handled once written on a fix merge request OneUptime
    // tracks; one it does not track is not handled, and nothing is written.
    let tracked_mr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest"
           ("_id", "projectId", "codeRepositoryId", "pullRequestNumber", "pullRequestState", "title", "version")
           VALUES ($1, $2, $3, 12, 'open', 'Fix the retry', 1)"#,
    )
    .bind(tracked_mr_id)
    .bind(project_id)
    .bind(gitlab_repo_id)
    .execute(&pool)
    .await?;
    let mut mr_answers = Vec::new();
    for (iid, delivery) in [(12, "gl-mr-tracked"), (13, "gl-mr-untracked")] {
        let mr_body = serde_json::to_vec(&json!({
            "object_kind": "merge_request",
            "project": { "id": 7742, "path_with_namespace": "acme-group/payments" },
            "user": { "username": "dev-alice", "bot": false },
            "object_attributes": { "iid": iid, "action": "merge" }
        }))?;
        let answer = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/gitlab/webhook/{gitlab_repo_id}"))
                    .header("content-type", "application/json")
                    .header("x-gitlab-token", gitlab_secret)
                    .header("x-gitlab-event", "Merge Request Hook")
                    .header("x-gitlab-event-uuid", format!("{delivery}-{run_tag}"))
                    .body(Body::from(mr_body))?,
            )
            .await?;
        assert_eq!(answer.status(), StatusCode::OK);
        let answer: Value =
            serde_json::from_slice(&answer.into_body().collect().await?.to_bytes())?;
        mr_answers.push((answer["handled"].clone(), answer["outcome"].clone()));
    }
    assert_eq!(
        mr_answers,
        vec![
            (json!(true), json!("merge-request-merge")),
            (json!(false), json!("pull-request-not-tracked")),
        ]
    );
    let tracked_state: String = sqlx::query_scalar(
        r#"SELECT "pullRequestState" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(tracked_mr_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tracked_state, "merged");
    let untracked_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIAgentTaskPullRequest" WHERE "pullRequestNumber" = 13"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(untracked_rows, 0);

    // 3. Forgejo & Gitea valid HMAC-SHA256 -> 200; wrong signature -> 400.
    let fj_body = serde_json::to_vec(&json!({
        "action": "created",
        "repository": {
            "id": 99,
            "full_name": "team-eng/worker",
            "html_url": "https://code.example.com/team-eng/worker"
        },
        "comment": {
            "body": "@oneuptime review this",
            "user": { "login": "bob", "type": "User" }
        }
    }))?;
    let fj_sig = compute_code_host_hmac_sha256(&fj_body, forgejo_secret)
        .ok_or_else(|| "hmac failed".to_string())?;
    let resp_fj_bad = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/forgejo/webhook")
                .header("content-type", "application/json")
                .header(
                    "x-forgejo-signature",
                    "0000000000000000000000000000000000000000000000000000000000000000",
                )
                .header("x-forgejo-event", "issue_comment")
                .body(Body::from(fj_body.clone()))?,
        )
        .await?;
    assert_eq!(resp_fj_bad.status(), StatusCode::BAD_REQUEST);

    let resp_fj = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/forgejo/webhook/{forgejo_repo_id}"))
                .header("content-type", "application/json")
                .header("x-forgejo-signature", &fj_sig)
                .header("x-forgejo-event", "issue_comment")
                .header("x-forgejo-delivery", format!("fj-dlv-{run_tag}"))
                .body(Body::from(fj_body.clone()))?,
        )
        .await?;
    assert_eq!(resp_fj.status(), StatusCode::OK);
    let fj_json: Value = serde_json::from_slice(&resp_fj.into_body().collect().await?.to_bytes())?;
    assert_eq!(fj_json["handled"], json!(false));
    assert_eq!(fj_json["outcome"], json!("command-not-acted-on"));

    let resp_gt = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/gitea/webhook")
                .header("content-type", "application/json")
                .header("x-gitea-signature", &fj_sig)
                .header("x-gitea-event", "issue_comment")
                .header("x-gitea-delivery", format!("gt-dlv-{run_tag}"))
                .body(Body::from(fj_body))?,
        )
        .await?;
    assert_eq!(resp_gt.status(), StatusCode::OK);
    let gt_json: Value = serde_json::from_slice(&resp_gt.into_body().collect().await?.to_bytes())?;
    assert_eq!(gt_json["provider"], json!("Gitea"));
    assert_eq!(gt_json["handled"], json!(false));
    assert_eq!(gt_json["outcome"], json!("command-not-acted-on"));

    // Clean up dedupe keys.
    for key in [
        format!("code-host-webhook-delivery-gitlab:{gitlab_repo_id}:{gl_dlv}"),
        format!("code-host-webhook-delivery-gitlab:{gitlab_repo_id}:gl-mr-tracked-{run_tag}"),
        format!("code-host-webhook-delivery-gitlab:{gitlab_repo_id}:gl-mr-untracked-{run_tag}"),
        format!("code-host-webhook-delivery-forgejo:{forgejo_repo_id}:fj-dlv-{run_tag}"),
        format!("code-host-webhook-delivery-gitea:{forgejo_repo_id}:gt-dlv-{run_tag}"),
    ] {
        let _ = valkey.delete(&key).await;
    }
    Ok(())
}

/// A GitHub of the test's own, on a local port, for `LiveGitHubClient`: the OAuth code
/// `good-code` administers installation 777, which reaches 150 repositories (two pages);
/// `bad-code` administers 888, whose second page of repositories answers HTTP 502;
/// `reader-code` may read one repository of 777.
mod mock_github {
    use axum::extract::{Path, Query, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::{json, Map, Value};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// The asks the mock was sent: `"GET /installation/repositories page=2 Bearer ..."`.
    #[derive(Clone, Default)]
    pub struct MockGitHub {
        pub seen: Arc<Mutex<Vec<String>>>,
    }

    fn bearer(headers: &HeaderMap) -> String {
        headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }

    impl MockGitHub {
        fn record(&self, line: String) {
            if let Ok(mut seen) = self.seen.lock() {
                seen.push(line);
            }
        }

        pub fn seen(&self) -> Vec<String> {
            self.seen.lock().map(|s| s.clone()).unwrap_or_default()
        }

        pub async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
            async fn oauth_token(
                State(mock): State<MockGitHub>,
                Json(body): Json<Map<String, Value>>,
            ) -> Response {
                let code = body.get("code").and_then(Value::as_str).unwrap_or_default();
                mock.record(format!("POST /login/oauth/access_token code={code}"));
                let token = match code {
                    "good-code" => "user-good",
                    "bad-code" => "user-bad",
                    "reader-code" => "user-reader",
                    _ => return Json(json!({ "error": "bad_verification_code" })).into_response(),
                };
                Json(json!({ "access_token": token })).into_response()
            }
            async fn installations(
                State(mock): State<MockGitHub>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                let auth = bearer(&headers);
                mock.record(format!(
                    "GET /user/installations page={} {auth}",
                    query.get("page").map(String::as_str).unwrap_or("-")
                ));
                let id = match auth.as_str() {
                    "Bearer user-good" | "Bearer user-reader" => 777,
                    "Bearer user-bad" => 888,
                    _ => return StatusCode::UNAUTHORIZED.into_response(),
                };
                Json(json!({
                    "total_count": 1,
                    "installations": [
                        { "id": id, "account": { "login": "acme", "type": "Organization" } }
                    ]
                }))
                .into_response()
            }
            async fn user() -> Response {
                Json(json!({ "id": 42, "login": "person" })).into_response()
            }
            async fn seen_repositories(
                State(mock): State<MockGitHub>,
                Path(installation_id): Path<String>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                let auth = bearer(&headers);
                let page: usize = query.get("page").and_then(|p| p.parse().ok()).unwrap_or(1);
                mock.record(format!(
                    "GET /user/installations/{installation_id}/repositories page={page} {auth}"
                ));
                let (total, admin) = match auth.as_str() {
                    "Bearer user-reader" => (1, false),
                    _ => (150, true),
                };
                let repositories: Vec<Value> = ((page - 1) * 100..(page * 100).min(total))
                    .map(|n| {
                        json!({
                            "full_name": format!("acme/service-{}", n + 1),
                            "permissions": { "admin": admin, "pull": true },
                        })
                    })
                    .collect();
                Json(json!({ "total_count": total, "repositories": repositories })).into_response()
            }
            async fn token(
                State(mock): State<MockGitHub>,
                Path(installation_id): Path<String>,
            ) -> Response {
                mock.record(format!(
                    "POST /app/installations/{installation_id}/access_tokens"
                ));
                Json(json!({ "token": format!("inst-{installation_id}") })).into_response()
            }
            async fn repositories(
                State(mock): State<MockGitHub>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                let auth = bearer(&headers);
                let page: usize = query.get("page").and_then(|p| p.parse().ok()).unwrap_or(1);
                let per_page: usize = query
                    .get("per_page")
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(30);
                mock.record(format!(
                    "GET /installation/repositories per_page={per_page} page={page} {auth}"
                ));
                if auth == "Bearer inst-888" && page == 2 {
                    return (StatusCode::BAD_GATEWAY, "upstream down").into_response();
                }
                let total = 150;
                let start = (page - 1) * per_page;
                let end = (start + per_page).min(total);
                let repos: Vec<Value> = (start..end)
                    .map(|n| {
                        json!({
                            "full_name": format!("acme/service-{}", n + 1),
                            "default_branch": "main",
                            "html_url": format!("https://github.com/acme/service-{}", n + 1),
                        })
                    })
                    .collect();
                Json(json!({ "total_count": total, "repositories": repos })).into_response()
            }

            let router = Router::new()
                .route("/login/oauth/access_token", post(oauth_token))
                .route("/user", get(user))
                .route("/user/installations", get(installations))
                .route(
                    "/user/installations/{installation_id}/repositories",
                    get(seen_repositories),
                )
                .route(
                    "/app/installations/{installation_id}/access_tokens",
                    post(token),
                )
                .route("/installation/repositories", get(repositories))
                .with_state(self.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let address = listener.local_addr()?;
            tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });
            Ok(format!("http://{address}"))
        }
    }
}

/// A GitHub App private key made for the test, as PEM.
fn test_github_app_private_key() -> Result<String, Box<dyn std::error::Error>> {
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use base64::Engine;
    let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
        .map_err(|_| "could not make an RSA key")?;
    let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "could not encode the key")?;
    Ok(format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::engine::general_purpose::STANDARD.encode(der.as_ref())
    ))
}

#[tokio::test]
async fn connecting_github_imports_every_page_of_repositories_and_a_github_error_binds_nothing(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mock = mock_github::MockGitHub::default();
    let github_base = mock.serve().await?;

    let good_project = Uuid::new_v4();
    let bad_project = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let run_tag = good_project.simple().to_string();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "password", "isEmailVerified",
           "isMasterAdmin", "isBlocked", "enableTwoFactorAuth", "version")
           VALUES ($1, $2, 'Member', $3, 'hash', true, false, false, false, 1)"#,
    )
    .bind(member_id)
    .bind(format!("gh-pages-{run_tag}@example.com"))
    .bind(format!("gh-pages-{run_tag}"))
    .execute(&pool)
    .await?;
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    for (pid, slug) in [
        (good_project, format!("gh-good-{run_tag}")),
        (bad_project, format!("gh-bad-{run_tag}")),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "paymentProviderPlanId", "version")
               VALUES ($1, 'GitHub Pages Project', $2, 'price_growth_m', 1)"#,
        )
        .bind(pid)
        .bind(slug)
        .execute(&pool)
        .await?;
        resolver.add_project(ProjectAuthState {
            project_id: pid.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Growth),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_tenant_permissions(
            member_id.to_string(),
            pid.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    resolver.set_user_global_permissions(
        member_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![good_project.to_string(), bad_project.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    let member_token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: member_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: Some(Utc::now().timestamp() + 3600),
    })?;

    let local_cache = Arc::new(ou_cache::LocalCacheBackend::new(1_000));
    let pg_store = Arc::new(
        PgCoreStore::new(pool.clone())
            .with_encryption_secret(ENCRYPTION_SECRET)
            .with_atomic_cache(Arc::clone(&local_cache)),
    );
    let config = CoreDomainConfig {
        encryption_secret: ENCRYPTION_SECRET.to_string(),
        github_webhook_secret: Some(WEBHOOK_SECRET.to_string()),
        host: "oneuptime.test".to_string(),
        billing_enabled: true,
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(
        config,
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        pg_store,
    );
    state.cache = Some(Arc::clone(&local_cache) as Arc<dyn CacheBackend>);
    state.atomic_cache = Some(Arc::clone(&local_cache) as Arc<dyn AtomicCacheBackend>);
    let github_app = GitHubAppConfig {
        app_id: Some("10001".to_string()),
        app_name: Some("OneUptime".to_string()),
        client_id: Some("gh-client-id".to_string()),
        client_secret: Some("gh-client-secret".to_string()),
        private_key: Some(test_github_app_private_key()?),
    };
    state.github_client = Arc::new(
        ou_domain_core::LiveGitHubClient::new(github_app.clone())
            .with_api_base(&github_base, &github_base),
    );
    state.github_app = github_app;
    let app = build_router(Arc::new(state));

    // Connects `project` with the OAuth `code`, as the browser that started it; answers
    // where the callback sends the person.
    let connect = |project: Uuid, code: &'static str| {
        let app = app.clone();
        let member_token = member_token.clone();
        async move {
            let pid = project.to_string();
            let (st, headers, body) = send_get(
                &app,
                "/api/github/connect-existing-url",
                Some(&member_token),
                Some(&pid),
                None,
            )
            .await?;
            assert_eq!(st, StatusCode::OK, "body={body}");
            let cookie = extract_cookie_pair(&headers, BROWSER_BINDING_COOKIE_NAME)
                .ok_or("missing browser binding cookie")?;
            let oauth_state =
                extract_query_param(body["authorizeUrl"].as_str().unwrap_or_default(), "state")
                    .ok_or("missing state")?;
            let (st, headers, _) = send_get(
                &app,
                &format!("/api/github/auth/callback?code={code}&state={oauth_state}"),
                None,
                None,
                Some(&cookie),
            )
            .await?;
            assert_eq!(st, StatusCode::FOUND);
            let location = headers
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or("missing location")?
                .to_string();
            Ok::<String, Box<dyn std::error::Error>>(location)
        }
    };
    let repository_count = |project: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                r#"SELECT COUNT(*) FROM "CodeRepository"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project)
            .fetch_one(&pool)
            .await
        }
    };
    let bound_installation = |project: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "gitHubAppInstallationId" FROM "Project" WHERE "_id" = $1"#,
            )
            .bind(project)
            .fetch_one(&pool)
            .await
        }
    };

    // 1. Every page of the installation's repositories is imported: 150, not the first 100.
    let location = connect(good_project, "good-code").await?;
    assert_eq!(
        location,
        format!("http://oneuptime.test/dashboard/{good_project}/code?installation_id=777")
    );
    assert_eq!(
        bound_installation(good_project).await?.as_deref(),
        Some("777")
    );
    assert_eq!(repository_count(good_project).await?, 150);
    let last: (String, String, String) = sqlx::query_as(
        r#"SELECT "organizationName", "repositoryName", "mainBranchName" FROM "CodeRepository"
           WHERE "projectId" = $1 AND "repositoryName" = 'service-150' AND "deletedAt" IS NULL"#,
    )
    .bind(good_project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        last,
        (
            "acme".to_string(),
            "service-150".to_string(),
            "main".to_string()
        )
    );
    let seen = mock.seen();
    for expected in [
        "GET /user/installations page=1 Bearer user-good",
        "POST /app/installations/777/access_tokens",
        "GET /installation/repositories per_page=100 page=1 Bearer inst-777",
        "GET /installation/repositories per_page=100 page=2 Bearer inst-777",
    ] {
        assert!(
            seen.iter().any(|line| line == expected),
            "expected {expected:?} in {seen:?}"
        );
    }

    // 2. GitHub fails on page 2: the person is told it could not finish, the project is
    //    not bound, and no partial list of repositories is imported.
    let location = connect(bad_project, "bad-code").await?;
    assert_eq!(
        location,
        format!("http://oneuptime.test/dashboard/{bad_project}/code?error=could-not-finish")
    );
    assert_eq!(bound_installation(bad_project).await?, None);
    assert_eq!(repository_count(bad_project).await?, 0);
    assert!(mock
        .seen()
        .iter()
        .any(|line| line == "GET /installation/repositories per_page=100 page=2 Bearer inst-888"));

    // 3. Somebody who may read one of its repositories does not administer the installation:
    //    it is not theirs to connect, and the project learns nothing of its repositories.
    let location = connect(bad_project, "reader-code").await?;
    assert_eq!(
        location,
        format!(
            "http://oneuptime.test/dashboard/{bad_project}/code?error=github-no-installation-to-connect"
        )
    );
    assert_eq!(bound_installation(bad_project).await?, None);
    assert_eq!(repository_count(bad_project).await?, 0);
    Ok(())
}
