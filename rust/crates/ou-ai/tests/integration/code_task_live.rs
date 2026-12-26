//! The Code product's read routes (`/api/code-task/*`, `/api/code-fix-run/*`,
//! `/api/ai-agent-task-pull-request/outcome-stats`) over live PostgreSQL: the status and the
//! JSON keys the Dashboard reads (`Components/Code/CodeApi.ts`), for an owner, a member, a
//! viewer and someone outside the project (refused with 422, as Node's `NotAuthorizedException`).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::{
    build_code_task_router, CodeTaskApiState, CODE_TASK_ASK_REFUSED_MESSAGE,
    CODE_TASK_BRANCHES_UNREADABLE_MESSAGE, CODE_TASK_NOT_FOUND_MESSAGE,
    CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE, CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE,
};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) const PROJ: &str = "c0de0000-0000-4000-8000-000000000001";
const OWNER: &str = "c0de0000-0000-4000-8000-0000000000a1";
const MEMBER: &str = "c0de0000-0000-4000-8000-0000000000a2";
const VIEWER: &str = "c0de0000-0000-4000-8000-0000000000a3";
const OUTSIDER: &str = "c0de0000-0000-4000-8000-0000000000a4";
pub(crate) const REPO_WEB: &str = "c0de0000-0000-4000-8000-0000000000b1";
const REPO_API: &str = "c0de0000-0000-4000-8000-0000000000b2";
pub(crate) const TASK_LOGIN: &str = "c0de0000-0000-4000-8000-0000000000c1";
pub(crate) const REPLY_LOGIN: &str = "c0de0000-0000-4000-8000-0000000000c2";
const TASK_CRASH: &str = "c0de0000-0000-4000-8000-0000000000c3";
const TASK_LOOSE: &str = "c0de0000-0000-4000-8000-0000000000c4";
const PULL_REQUEST: &str = "c0de0000-0000-4000-8000-0000000000d1";
const SECRET: &str = "code-task-live-secret";

pub(crate) struct Harness {
    _db: TestPgDatabase,
    pub(crate) pool: PgPool,
    app: Router,
    pub(crate) owner: String,
    pub(crate) member: String,
    viewer: String,
    outsider: String,
}

async fn seed(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Ada Owner', 'ada@example.com', 'ada-code', 1, now(), now()),
                  ('{MEMBER}', 'Grace Member', 'grace@example.com', 'grace-code', 1, now(), now()),
                  ('{VIEWER}', NULL, 'viewer@example.com', 'viewer-code', 1, now(), now()),
                  ('{OUTSIDER}', 'Out Sider', 'out@example.com', 'out-code', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "gitHubAppInstallationId", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Code Co', 'code-co', '4242', 1, now(), now());
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "description", "version", "createdAt", "updatedAt")
           VALUES ('{REPO_WEB}', '{PROJ}', 'web', 'web-code', 'acme', 'web', 'GitHub', '4242', 'main', 'The storefront', 1, now(), now()),
                  ('{REPO_API}', '{PROJ}', 'api', 'api-code', 'acme', 'api', 'GitHub', '999', 'main', NULL, 1, now(), now());
           INSERT INTO "AIRun" ("_id", "projectId", "runType", "codeFixTaskType", "status", "needsUserInput", "userId", "codeRepositoryId", "codeTaskId", "title", "taskNumber", "taskContext", "taskOutcome", "errorMessage", "createdAt", "updatedAt", "startedAt", "completedAt", "version")
           VALUES ('{TASK_LOGIN}', '{PROJ}', 'CodeFix', 'CodeRequest', 'Completed', true, '{OWNER}', '{REPO_WEB}', NULL, 'Fix login', 1,
                   '{{"request": {{"message": "Fix the login bug", "context": [{{"type": "Exception", "label": "TypeError", "recordId": "x", "snapshot": "dropped"}}]}}}}',
                   '{{"summary": "Which login page?", "filesChanged": [{{"path": "src/login.ts", "additions": 3, "deletions": 1}}]}}',
                   NULL, now() - interval '2 hours', now(), now() - interval '2 hours', now() - interval '1 hour', 1),
                  ('{REPLY_LOGIN}', '{PROJ}', 'CodeFix', 'CodeRequest', 'Running', false, '{OWNER}', '{REPO_WEB}', '{TASK_LOGIN}', NULL, NULL,
                   '{{"request": {{"message": "The admin one", "context": []}}}}', NULL,
                   NULL, now() - interval '30 minutes', now(), now() - interval '29 minutes', NULL, 1),
                  ('{TASK_CRASH}', '{PROJ}', 'CodeFix', 'FixException', 'Error', false, NULL, '{REPO_WEB}', NULL, 'Null pointer', 2,
                   NULL, NULL, 'Runner crashed', now() - interval '3 hours', now(), NULL, now() - interval '170 minutes', 1),
                  ('{TASK_LOOSE}', '{PROJ}', 'CodeFix', 'CodeRequest', 'Completed', false, '{OWNER}', NULL, NULL, 'Loose task', 3,
                   '{{"request": {{"message": "Anything", "context": []}}}}', NULL,
                   NULL, now() - interval '4 hours', now(), NULL, now() - interval '230 minutes', 1);
           INSERT INTO "AIRunEvent" ("_id", "projectId", "aiRunId", "sequence", "eventType", "toolName", "resultSummary", "contentPayload", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), '{PROJ}', '{REPLY_LOGIN}', 0, 'ProgressLog', 'read_file', '{{"message": "[agent] read src/admin/login.ts"}}', '{{"text": "file body"}}', now(), now(), 1),
                  (gen_random_uuid(), '{PROJ}', '{REPLY_LOGIN}', 1, 'ProgressLog', NULL, '{{"message": "Starting tool loop"}}', NULL, now(), now(), 1),
                  (gen_random_uuid(), '{PROJ}', '{REPLY_LOGIN}', 2, 'ProgressLog', NULL, '{{"message": "Found the admin login form"}}', NULL, now(), now(), 1);
           INSERT INTO "AIAgentTaskPullRequest" ("_id", "projectId", "aiRunId", "codeRepositoryId", "title", "pullRequestNumber", "pullRequestUrl", "pullRequestState", "headRefName", "createdAt", "updatedAt", "version")
           VALUES ('{PULL_REQUEST}', '{PROJ}', '{TASK_LOGIN}', '{REPO_WEB}', 'Fix login', 7, 'https://github.com/acme/web/pull/7', 'open', 'oneuptime/fix-login', now(), now(), 1);"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (user, permission) in [
        (OWNER, Some("ProjectOwner")),
        (MEMBER, Some("ProjectMember")),
        (VIEWER, Some("Viewer")),
        (OUTSIDER, None),
    ] {
        auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: permission
                    .map(|_| vec![PROJ.to_string()])
                    .unwrap_or_default(),
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        if let Some(permission) = permission {
            auth.set_user_tenant_permissions(
                user,
                PROJ,
                UserTenantAccessPermission {
                    permissions: vec![UserPermission::allow(permission)],
                    is_sso_sign_in_awaited: false,
                },
                Vec::new(),
            );
        }
    }
    let token = |user: &str| {
        auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })
    };
    let (owner, member, viewer, outsider) = (
        token(OWNER)?,
        token(MEMBER)?,
        token(VIEWER)?,
        token(OUTSIDER)?,
    );
    let state = CodeTaskApiState::new(
        auth.clone(),
        service,
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    );
    Ok(Some(Harness {
        _db: db,
        pool,
        app: build_code_task_router(Arc::new(state)),
        owner,
        member,
        viewer,
        outsider,
    }))
}

impl Harness {
    async fn call(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(HEADER_PROJECT_ID, PROJ)
            .header("content-type", "application/json");
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body.to_string()))?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json))
    }

    pub(crate) async fn post(
        &self,
        path: &str,
        token: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.call(Method::POST, path, Some(token), body).await
    }
}

fn ids(list: &Value) -> Vec<String> {
    list.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn repositories_list_connected_first_with_their_stats_and_facts() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, body) = h
        .post("/code-task/repositories", &h.owner, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body["repositories"]), vec![REPO_WEB, REPO_API]);
    let web = &body["repositories"][0];
    assert_eq!(web["name"], json!("web"));
    assert_eq!(web["isConnected"], json!(true));
    assert_eq!(web["provider"], json!("GitHub"));
    assert_eq!(web["organizationName"], json!("acme"));
    assert_eq!(web["mainBranchName"], json!("main"));
    assert_eq!(web["isGitHubCommandsEnabled"], json!(true));
    assert_eq!(web["stats"]["taskCount"], json!(2));
    assert_eq!(web["stats"]["working"], json!(1));
    assert_eq!(web["stats"]["waitingForYou"], json!(0));
    assert_eq!(web["stats"]["openPullRequests"], json!(1));
    assert!(web["stats"]["lastActivityAt"].is_string());
    assert_eq!(body["repositories"][1]["isConnected"], json!(false));
    assert_eq!(body["count"], json!(2));
    assert_eq!(body["facts"]["total"], json!(2));
    assert_eq!(body["facts"]["connected"], json!(1));
    assert_eq!(body["facts"]["areAllOnGitHub"], json!(true));
    assert_eq!(body["matches"]["notConnected"], json!(1));
    assert_eq!(body["tasksWithoutRepositoryCount"], json!(1));

    let (_, searched) = h
        .post(
            "/code-task/repositories",
            &h.owner,
            json!({ "search": "acme/ap", "group": "notConnected" }),
        )
        .await?;
    assert_eq!(ids(&searched["repositories"]), vec![REPO_API]);
    assert_eq!(searched["matches"]["connected"], json!(0));

    let (_, by_id) = h
        .post(
            "/code-task/repositories-by-id",
            &h.viewer,
            json!({ "repositoryIds": [REPO_API, "not-an-id", REPO_WEB] }),
        )
        .await?;
    assert_eq!(ids(&by_id["repositories"]), vec![REPO_API, REPO_WEB]);
    let (_, askable) = h
        .post(
            "/code-task/repositories-by-id",
            &h.viewer,
            json!({ "repositoryIds": [REPO_API], "askableOnly": true }),
        )
        .await?;
    assert_eq!(askable["repositories"], json!([]));
    let (status, refused) = h
        .post(
            "/code-task/repositories-by-id",
            &h.owner,
            json!({ "repositoryIds": REPO_API }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["error"],
        json!("Send the repositories to read as a list of their ids.")
    );
    Ok(())
}

#[tokio::test]
async fn callers_outside_the_project_or_signed_out_are_refused() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, body) = h
        .post(
            "/code-task/list",
            &h.outsider,
            json!({ "repositoryId": REPO_WEB }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"].is_string());
    let (status, body) = h
        .call(Method::POST, "/code-task/repositories", None, json!({}))
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert!(body["error"].is_string() || body["message"].is_string());
    Ok(())
}

#[tokio::test]
async fn a_repository_reads_with_its_stats_and_what_keeps_ai_from_it() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let path = format!("/code-task/repository/{REPO_WEB}");
    let (status, body) = h.post(&path, &h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["repository"]["id"], json!(REPO_WEB));
    assert_eq!(body["stats"]["taskCount"], json!(2));
    assert_eq!(body["canAsk"], json!(true));
    assert_eq!(body["blocker"]["type"], json!("NoLlmProvider"));

    let (_, viewed) = h.post(&path, &h.viewer, json!({})).await?;
    assert_eq!(viewed["canAsk"], json!(false));
    assert_eq!(viewed["blocker"]["type"], json!("NoPermission"));
    assert_eq!(
        viewed["blocker"]["message"],
        json!(CODE_TASK_ASK_REFUSED_MESSAGE)
    );

    let (_, api) = h
        .post(
            &format!("/code-task/repository/{REPO_API}"),
            &h.owner,
            json!({}),
        )
        .await?;
    assert_eq!(api["blocker"]["type"], json!("RepositoryNotConnected"));
    assert_eq!(
        api["blocker"]["message"],
        json!(CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE)
    );

    let (status, missing) = h
        .post(
            "/code-task/repository/c0de0000-0000-4000-8000-0000000000ff",
            &h.owner,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing["error"],
        json!(CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE)
    );
    let (status, invalid) = h
        .post("/code-task/repository/nope", &h.owner, json!({}))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid["error"],
        json!("A valid repository ID is required.")
    );
    Ok(())
}

#[tokio::test]
async fn task_lists_summarize_each_task_and_filter_by_bucket() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for token in [&h.owner, &h.member] {
        let (status, body) = h
            .post(
                "/code-task/list",
                token,
                json!({ "repositoryId": REPO_WEB }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(ids(&body["tasks"]), vec![TASK_LOGIN, TASK_CRASH]);
        assert_eq!(body["totalCount"], json!(2));
        assert_eq!(body["limit"], json!(20));
        let login = &body["tasks"][0];
        assert_eq!(login["title"], json!("Fix login"));
        assert_eq!(login["taskNumber"], json!(1));
        assert_eq!(login["recipe"], json!("CodeRequest"));
        assert_eq!(login["latestRecipe"], json!("CodeRequest"));
        assert_eq!(login["state"], json!("Working"));
        assert_eq!(login["isQueued"], json!(false));
        assert_eq!(login["turnCount"], json!(2));
        assert_eq!(login["origin"]["type"], json!("Request"));
        assert_eq!(login["origin"]["label"], json!("Ada Owner"));
        assert_eq!(login["requestedBy"]["name"], json!("Ada Owner"));
        assert_eq!(login["pullRequest"]["number"], json!(7));
        assert_eq!(login["pullRequest"]["state"], json!("open"));
        assert_eq!(login["pullRequest"]["branch"], json!("oneuptime/fix-login"));
        assert_eq!(
            login["changes"],
            json!({ "files": 1, "additions": 3, "deletions": 1 })
        );
        assert_eq!(login["latestReply"], json!("Which login page?"));
        assert_eq!(login["codeRepositoryId"], json!(REPO_WEB));
        let crash = &body["tasks"][1];
        assert_eq!(crash["state"], json!("Failed"));
        assert_eq!(crash["recipe"], json!("FixException"));
        assert_eq!(crash["errorMessage"], json!("Runner crashed"));
        assert_eq!(crash["origin"]["type"], json!("Unknown"));
    }

    let (_, failed) = h
        .post(
            "/code-task/list",
            &h.owner,
            json!({ "repositoryId": REPO_WEB, "filter": "failed" }),
        )
        .await?;
    assert_eq!(ids(&failed["tasks"]), vec![TASK_CRASH]);
    assert_eq!(failed["totalCount"], json!(1));
    assert_eq!(failed["counts"]["all"], json!(2));
    assert_eq!(failed["counts"]["inProgress"], json!(1));
    assert_eq!(failed["counts"]["failed"], json!(1));

    let (_, searched) = h
        .post(
            "/code-task/list",
            &h.member,
            json!({ "repositoryId": REPO_WEB, "search": "#2" }),
        )
        .await?;
    assert_eq!(ids(&searched["tasks"]), vec![TASK_CRASH]);

    let (_, everywhere) = h
        .post(
            "/code-task/list",
            &h.owner,
            json!({ "allRepositories": true }),
        )
        .await?;
    assert_eq!(
        ids(&everywhere["tasks"]),
        vec![TASK_LOGIN, TASK_CRASH, TASK_LOOSE]
    );
    assert_eq!(everywhere["tasks"][0]["repository"]["name"], json!("web"));
    assert_eq!(
        everywhere["tasks"][0]["repository"]["provider"],
        json!("GitHub")
    );
    assert!(everywhere["tasks"][2].get("repository").is_none());

    let (_, summaries) = h
        .post(
            "/code-task/summaries",
            &h.viewer,
            json!({ "taskIds": [TASK_CRASH, REPLY_LOGIN, "c0de0000-0000-4000-8000-0000000000ee"] }),
        )
        .await?;
    assert_eq!(ids(&summaries["tasks"]), vec![TASK_CRASH]);
    Ok(())
}

#[tokio::test]
async fn a_conversation_reads_its_turns_steps_and_progress() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for task in [TASK_LOGIN, REPLY_LOGIN] {
        let (status, body) = h
            .post(&format!("/code-task/get/{task}"), &h.owner, json!({}))
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["task"]["id"], json!(TASK_LOGIN));
        assert_eq!(body["task"]["turnCount"], json!(2));
        let turns = body["turns"].as_array().cloned().unwrap_or_default();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0]["runId"], json!(TASK_LOGIN));
        assert_eq!(turns[0]["request"]["message"], json!("Fix the login bug"));
        assert_eq!(
            turns[0]["request"]["context"],
            json!([{ "type": "Exception", "label": "TypeError", "recordId": "x" }])
        );
        assert!(turns[0].get("origin").is_none());
        assert_eq!(turns[0]["needsInput"], json!(true));
        assert_eq!(turns[0]["outcome"]["summary"], json!("Which login page?"));
        assert_eq!(turns[0]["pullRequests"][0]["number"], json!(7));
        assert_eq!(turns[1]["runId"], json!(REPLY_LOGIN));
        assert_eq!(turns[1]["status"], json!("Running"));
        assert_eq!(turns[1]["state"], json!("Working"));
        assert_eq!(turns[1]["requestedBy"]["name"], json!("Ada Owner"));
        assert_eq!(
            turns[1]["steps"],
            json!([
                { "sequence": 0, "kind": "Read", "subject": "src/admin/login.ts", "isError": false, "createdAt": turns[1]["steps"][0]["createdAt"] },
                { "sequence": 2, "kind": "Note", "subject": "Found the admin login form", "isError": false, "createdAt": turns[1]["steps"][1]["createdAt"] },
            ])
        );
        assert_eq!(body["repository"]["name"], json!("web"));
        assert_eq!(body["canAsk"], json!(true));
        assert_eq!(body["canSeeChanges"], json!(true));
        assert_eq!(body["canReadLogContent"], json!(true));
        assert_eq!(body["blocker"]["type"], json!("NoLlmProvider"));
    }
    let (_, viewed) = h
        .post(
            &format!("/code-task/get/{TASK_LOGIN}"),
            &h.viewer,
            json!({}),
        )
        .await?;
    assert_eq!(viewed["canAsk"], json!(false));
    assert_eq!(viewed["canReadLogContent"], json!(false));

    let progress = format!("/code-task/progress/{TASK_LOGIN}");
    let (status, steps) = h
        .post(
            &progress,
            &h.owner,
            json!({ "runId": REPLY_LOGIN, "afterSequence": 0 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{steps}");
    assert_eq!(steps["runId"], json!(REPLY_LOGIN));
    assert_eq!(steps["status"], json!("Running"));
    assert_eq!(steps["isQueued"], json!(false));
    assert_eq!(steps["hasMore"], json!(false));
    assert_eq!(steps["steps"].as_array().map(Vec::len), Some(1));
    assert_eq!(steps["steps"][0]["sequence"], json!(2));
    assert!(steps["startedAt"].is_string());
    let (status, missing) = h
        .post(&progress, &h.owner, json!({ "runId": TASK_CRASH }))
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"], json!(CODE_TASK_NOT_FOUND_MESSAGE));

    let earlier = format!("/code-task/turns/{TASK_LOGIN}");
    let (status, none_before) = h
        .post(&earlier, &h.owner, json!({ "before": REPLY_LOGIN }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{none_before}");
    assert_eq!(none_before, json!({ "turns": [], "firstNumber": 2 }));
    let (status, _) = h
        .post(&earlier, &h.owner, json!({ "before": TASK_LOGIN }))
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, invalid) = h.post(&earlier, &h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid["error"], json!("A valid turn ID is required."));
    Ok(())
}

#[tokio::test]
async fn branches_and_source_links_of_a_repository_this_server_cannot_read_say_so() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, web) = h
        .post(
            &format!("/code-task/branches/{REPO_WEB}"),
            &h.owner,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // No GitHub App here to read it as.
    assert_eq!(web["error"], json!(CODE_TASK_BRANCHES_UNREADABLE_MESSAGE));
    let (_, api) = h
        .post(
            &format!("/code-task/branches/{REPO_API}"),
            &h.owner,
            json!({}),
        )
        .await?;
    assert_eq!(
        api["error"],
        json!(CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE)
    );
    let (status, viewer) = h
        .post(
            &format!("/code-task/branches/{REPO_WEB}"),
            &h.viewer,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(viewer["error"], json!(CODE_TASK_ASK_REFUSED_MESSAGE));
    let (status, search) = h
        .post(
            &format!("/code-task/branches/{REPO_WEB}"),
            &h.owner,
            json!({ "search": "a..b" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        search["error"],
        json!("A branch search can only hold what a branch's name can.")
    );

    let (status, none) = h
        .post(
            "/code-task/source-links",
            &h.viewer,
            json!({ "frames": [] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(none, json!({ "links": [] }));
    let (status, _) = h
        .post("/code-task/source-links", &h.viewer, json!({}))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // A repository whose files cannot be read links nothing; it fails nothing either.
    let (status, unlinked) = h
        .post(
            "/code-task/source-links",
            &h.viewer,
            json!({ "frames": [{ "fileName": "src/app.ts", "lineNumber": 12 }] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{unlinked}");
    assert_eq!(unlinked, json!({ "links": [] }));
    Ok(())
}

#[tokio::test]
async fn code_fix_runs_read_with_their_events_and_logs() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, body) = h
        .post(
            &format!("/code-fix-run/get/{REPLY_LOGIN}"),
            &h.member,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["run"]["_id"], json!(REPLY_LOGIN));
    assert_eq!(body["run"]["codeFixTaskType"], json!("CodeRequest"));
    assert_eq!(body["run"]["status"], json!("Running"));
    let sequences: Vec<i64> = body["events"]
        .as_array()
        .map(|events| {
            events
                .iter()
                .filter_map(|e| e["sequence"].as_i64())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(sequences, vec![0, 1, 2]);

    let (status, logs) = h
        .post(
            &format!("/code-fix-run/logs/{REPLY_LOGIN}"),
            &h.owner,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{logs}");
    assert_eq!(logs["canReadContent"], json!(true));
    assert_eq!(
        logs["events"][0]["contentPayload"]["text"],
        json!("file body")
    );
    assert_eq!(logs["llmLogs"], json!([]));
    let (_, member_logs) = h
        .post(
            &format!("/code-fix-run/logs/{REPLY_LOGIN}"),
            &h.member,
            json!({}),
        )
        .await?;
    assert_eq!(member_logs["canReadContent"], json!(false));
    assert!(member_logs["events"][0].get("contentPayload").is_none());

    let (status, missing) = h
        .post("/code-fix-run/get/not-a-run", &h.owner, json!({}))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        missing["error"],
        json!("Code fix run not found (or it does not belong to this project).")
    );
    let (status, _) = h
        .post(
            &format!("/code-fix-run/get/{REPLY_LOGIN}"),
            &h.outsider,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[tokio::test]
async fn outcome_stats_count_the_pull_requests_ai_opened() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, body) = h
        .call(
            Method::GET,
            "/ai-agent-task-pull-request/outcome-stats",
            Some(&h.owner),
            Value::Null,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], json!(1));
    assert_eq!(body["open"], json!(1));
    assert_eq!(body["merged"], json!(0));
    assert_eq!(body["acceptanceRatePercent"], Value::Null);
    assert_eq!(body["verifiedGreenRatePercent"], Value::Null);
    assert_eq!(
        body["productionByCheck"]
            .as_object()
            .map(|checks| checks.len()),
        Some(12)
    );
    Ok(())
}
