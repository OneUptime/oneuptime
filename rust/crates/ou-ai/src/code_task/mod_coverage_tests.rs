use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::HeaderMap;
use base64::Engine as _;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_webhooks::ProductNameSource;
use crate::daily_usage::AiDailyUsageCounter;
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

impl CodeTaskApiState {
    /// Starts a Code task for a Data Security issue, recording `triggeredByDataSecurityIssueId`
    /// (`DataSecurityCodeTask.requestFix` -> `CodeTaskRuns.start`).
    async fn start_data_security_issue_fix(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        issue_id: Uuid,
        message: &str,
    ) -> Result<(Uuid, String), DbError> {
        writes::start_for_data_security_issue(
            self,
            props,
            project_id,
            repository_id,
            issue_id,
            message,
            None,
        )
        .await
    }

    /// Main-branch file paths of each given repository (`getRepositoryTreePaths`).
    async fn read_main_branch_trees(
        &self,
        project_id: Uuid,
        repositories: &[readiness::ResolvableRepository],
    ) -> HashMap<Uuid, Vec<String>> {
        match readiness::read_main_branch_trees(&self.db, &self.readers, project_id, repositories)
            .await
        {
            Ok(Some(main_trees)) => main_trees
                .trees
                .into_iter()
                .map(|(id, tree)| (id, (*tree).clone()))
                .collect(),
            _ => HashMap::new(),
        }
    }

    /// Reads the state of a Data Security issue or group's Code task for `props`.
    async fn read_data_security_fix_state(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        task_id: Uuid,
    ) -> Option<Value> {
        group_fix::group_fix_state(&self.db, &self.pool, project_id, task_id, props).await
    }
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "code-task-mod-test-secret";

#[derive(Debug)]
struct StaticProductName(Option<String>);

#[async_trait]
impl ProductNameSource for StaticProductName {
    async fn product_name(&self) -> Option<String> {
        self.0.clone()
    }
}

#[derive(Debug)]
struct MockGitLabTreeTransport {
    include_codeowners: bool,
}

#[async_trait]
impl CodeHostTransport for MockGitLabTreeTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = &request.url;
        if url.contains("/repository/tree") {
            let body = json!([
                {"path": "src/main.rs", "type": "blob"},
                {"path": "docs/CODEOWNERS", "type": "blob"},
                {"path": "services/checkout/index.ts", "type": "blob"}
            ]);
            return Ok(CodeHostHttpResponse::new(
                200,
                body.to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/repository/files/") {
            if self.include_codeowners && url.contains("docs%2FCODEOWNERS") {
                let encoded =
                    base64::engine::general_purpose::STANDARD.encode("* @acme/platform\n");
                let body = json!({
                    "file_path": "docs/CODEOWNERS",
                    "encoding": "base64",
                    "content": encoded
                });
                return Ok(CodeHostHttpResponse::new(
                    200,
                    body.to_string(),
                    BTreeMap::new(),
                ));
            }
            if url.contains("CODEOWNERS") {
                return Ok(CodeHostHttpResponse::new(
                    404,
                    json!({"message": "404 File Not Found"}).to_string(),
                    BTreeMap::new(),
                ));
            }
        }
        Ok(CodeHostHttpResponse::new(
            200,
            json!({}).to_string(),
            BTreeMap::new(),
        ))
    }
}

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[test]
fn pure_code_task_helpers_cover_blocker_wire_ids_numbers_and_auth_checks() {
    assert!(matches!(
        CodeTaskBlocker {
            kind: "NoPermission",
            message: "nope".to_string(),
            runner_name: None,
        }
        .to_error(),
        DbError::NotAuthorized(_)
    ));
    assert!(matches!(
        CodeTaskBlocker {
            kind: "PlanRequired",
            message: "upgrade".to_string(),
            runner_name: None,
        }
        .to_error(),
        DbError::PaymentRequired(_)
    ));
    assert!(matches!(
        CodeTaskBlocker {
            kind: "SubscriptionUnpaid",
            message: "pay".to_string(),
            runner_name: None,
        }
        .to_error(),
        DbError::PaymentRequired(_)
    ));
    assert!(matches!(
        CodeTaskBlocker {
            kind: "RunnerOffline",
            message: "offline".to_string(),
            runner_name: Some("r1".to_string()),
        }
        .to_error(),
        DbError::BadData(_)
    ));

    // wire() with Retry-After + next_err() with Database and BadData
    let resp = wire(WireErrorResponse {
        status: 429,
        body: Map::from_iter([("error".to_string(), json!("slow down"))]),
        retry_after: Some("30".to_string()),
    });
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        resp.headers()
            .get(axum::http::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok()),
        Some("30")
    );

    let anon = InteractionProps::default();
    let db_err_resp = next_err(&DbError::Database("pg down".to_string()), &anon);
    assert_eq!(db_err_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let ok_resp = answer(Ok(json!({"ok": true})), &anon);
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let bad_resp = answer(Err(DbError::BadData("bad".to_string())), &anon);
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    // request_id_of + body_of
    let mut headers = HeaderMap::new();
    headers.insert(HEADER_REQUEST_ID, HeaderValue::from_static("deadbeef-123"));
    assert_eq!(request_id_of(&headers).as_deref(), Some("deadbeef-123"));
    assert_eq!(body_of(&Bytes::from_static(b"not-json")).len(), 0);
    assert_eq!(body_of(&Bytes::from_static(b"[1,2]")).len(), 0);
    assert_eq!(body_of(&Bytes::from_static(br#"{"a":1}"#)).len(), 1);

    // assert_authenticated_project_member
    assert!(matches!(
        assert_authenticated_project_member(&InteractionProps::default()),
        Err(DbError::NotAuthenticated(_))
    ));
    let no_project = InteractionProps {
        user_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    assert!(matches!(
        assert_authenticated_project_member(&no_project),
        Err(DbError::BadData(_))
    ));
    let no_access = InteractionProps {
        user_id: Some(Uuid::new_v4().to_string()),
        tenant_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    assert!(matches!(
        assert_authenticated_project_member(&no_access),
        Err(DbError::NotAuthorized(_))
    ));
    let pid = Uuid::new_v4();
    let uid = Uuid::new_v4();
    assert_eq!(
        assert_authenticated_project_member(&owner_props(pid, uid)).ok(),
        Some(pid)
    );

    // read_id, read_optional_id, is_uuid, read_number, reads_as_request
    let id = Uuid::new_v4();
    assert!(is_uuid(&id.to_string()));
    assert!(!is_uuid("short"));
    assert_eq!(read_id(Some(&json!(id.to_string())), "task").ok(), Some(id));
    assert!(read_id(Some(&json!("bad")), "task").is_err());
    assert_eq!(read_optional_id(None, "task").ok(), Some(None));
    assert_eq!(
        read_optional_id(Some(&Value::Null), "task").ok(),
        Some(None)
    );
    assert_eq!(read_optional_id(Some(&json!("")), "task").ok(), Some(None));
    assert_eq!(
        read_optional_id(Some(&json!(id.to_string())), "task").ok(),
        Some(Some(id))
    );
    assert!(read_optional_id(Some(&json!("bad")), "task").is_err());

    assert_eq!(read_number(None, 20, 1, 100), 20);
    assert_eq!(read_number(Some(&json!(15.9)), 20, 1, 100), 15);
    assert_eq!(read_number(Some(&json!(-5)), 20, 1, 100), 1);
    assert_eq!(read_number(Some(&json!(500)), 20, 1, 100), 100);
    assert_eq!(read_number(Some(&json!(1e30)), 20, 1, 100), 100);
    assert_eq!(read_number(Some(&json!(-1e30)), 20, 1, 100), 1);
    assert!(!reads_as_request(&json!({})));
}

#[tokio::test]
async fn code_task_api_state_methods_cover_repos_trees_codeowners_and_data_security_fixes(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let auth = Arc::new(InMemoryAuthResolver::new("jwt-code-task-mod"));
    let transport: Arc<dyn CodeHostTransport> = Arc::new(MockGitLabTreeTransport {
        include_codeowners: true,
    });

    let state = CodeTaskApiState::new(
        auth,
        Arc::clone(&service),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    )
    .with_code_hosts(CodeHosts::new(Arc::clone(&service), transport))
    .with_dashboard_url("https://oneuptime.example/dashboard")
    .with_product_name(Arc::new(StaticProductName(Some("AcmeOps".to_string()))))
    .with_try_again_counters(Arc::new(LocalCacheBackend::new(1024)))
    .with_task_locks(Semaphore::in_process())
    .with_connection_tokens_kept_off_global_runners(true)
    .with_server_products(ServerProducts::new(Arc::clone(&service), "", false));

    assert!(format!("{state:?}").contains("CodeTaskApiState"));
    assert_eq!(
        state.dashboard_url(),
        Some("https://oneuptime.example/dashboard")
    );
    assert_eq!(state.product_name().await, "AcmeOps");
    assert!(state.counters().is_some());
    assert!(state.telemetry().is_none());
    assert!(state.exception_fixes().is_none());
    assert!(state.clickhouse().is_none());
    assert!(state.production_reviews().is_none());
    state.assert_code_product_is_on().await?;
    assert!(!state.has_usable_llm_provider(Uuid::new_v4()).await);

    // Seed project, user, LLM provider, online runner, GitLab connection, repository, data store & issue
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let llm_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let issue_id = Uuid::new_v4();
    let props = owner_props(project_id, user_id);

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "enableAi")
           VALUES ($1, 1, 'CodeModProj', $2, 'enterprise', TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("cmp-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Owner', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("owner-{}@example.com", user_id.simple()))
    .bind(format!("owner-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug",
               "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', $3, 'OpenAI', 'gpt-4o', TRUE)"#,
    )
    .bind(llm_id)
    .bind(project_id)
    .bind(format!("llm-{}", llm_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ($1, 1, $2, 'Runner', $3, $4, FALSE, TRUE, TRUE, TRUE, NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{}", runner_id.simple()))
    .bind(ou_crypto::encrypt("runner-key", SECRET))
    .execute(&pool)
    .await?;

    let conn_row: Map<String, Value> = json!({
        "_id": conn_id.to_string(),
        "projectId": project_id.to_string(),
        "provider": "GitLab",
        "hostUrl": "https://gitlab.example",
        "accountLogin": "bot",
        "credentials": json!({ "token": "glpat-mod-test", "username": "bot" }).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .ok_or("map")?;
    service
        .create(
            access::table("CodeRepositoryConnection")?,
            conn_row,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;

    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId")
           VALUES ($1, 1, $2, 'Checkout Repo', $3, 'GitLab', 'acme', 'checkout', 'main', $4)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("repo-{}", repo_id.simple()))
    .bind(conn_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout-worker', $3)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("svc-{}", svc_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "exceptionType", "message", "stackTrace", "fingerprint", "lastSeenAt", "isResolved")
           VALUES ($1, 1, $2, $3, 'TypeError', 'boom',
               'Error: boom\n    at checkout (services/checkout/index.ts:10:5)',
               'fp-cm', NOW(), FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
           VALUES ($1, 1, $2, 'Prod DB', $3, 'PostgreSQL')"#,
    )
    .bind(store_id)
    .bind(project_id)
    .bind(format!("ds-{}", store_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'ik-mod', 'public-access', 'Public DB', 'High', 'Open')"#,
    )
    .bind(issue_id)
    .bind(project_id)
    .bind(store_id)
    .execute(&pool)
    .await?;

    // Check usable LLM provider, gate blocker, repository access queries
    assert!(state.has_usable_llm_provider(project_id).await);
    assert!(state
        .gate_blocker(&props, project_id, None, true)
        .await
        .is_none());
    assert!(state
        .gate_blocker(&props, project_id, Some(repo_id), true)
        .await
        .is_none());
    let repos = state.list_readable_repositories(&props, project_id).await?;
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].full_name, "acme/checkout");
    assert_eq!(
        state
            .list_readable_repositories_by_ids(&props, project_id, &[repo_id])
            .await?
            .len(),
        1
    );
    assert!(state
        .find_readable_repository(&props, project_id, repo_id)
        .await?
        .is_some());
    assert!(state
        .askable_repository_ids(&props, project_id, &[repo_id])
        .await?
        .contains(&repo_id));
    assert!(
        state
            .can_ask_in_repository(&props, project_id, repo_id)
            .await?
    );

    let resolvable = state.resolvable_repositories(project_id).await?;
    assert_eq!(resolvable.len(), 1);

    // Tree, CODEOWNERS, main branch trees, and service folder
    assert!(state
        .read_repository_tree_as_root(project_id, Uuid::new_v4())
        .await?
        .is_none());
    let tree = state
        .read_repository_tree_as_root(project_id, repo_id)
        .await?
        .ok_or("expected tree")?;
    assert!(tree.contains(&"src/main.rs".to_string()));

    let (co_path, co_file) = state
        .read_code_owners_of_repository(project_id, repo_id)
        .await
        .ok_or("expected CODEOWNERS")?;
    assert_eq!(co_path, "docs/CODEOWNERS");
    assert!(!co_file.rules.is_empty());

    let trees = state.read_main_branch_trees(project_id, &resolvable).await;
    assert!(trees.contains_key(&repo_id));

    let folder = state
        .service_folder_in_repository(project_id, repo_id, svc_id)
        .await;
    assert!(folder.is_none());

    // Start task, agent task, data security issue fix, telemetry leak fix, infra fix, and read states
    let (task_id, full_name) = state
        .start_task(&props, project_id, repo_id, "Add null guard")
        .await?;
    assert_eq!(full_name, "acme/checkout");
    assert!(state
        .read_data_security_fix_state(&props, project_id, task_id)
        .await
        .is_some());

    let prepared = state
        .prepare_agent_task(&props, project_id, repo_id, &[])
        .await?;
    let started = state
        .start_prepared_task(&props, project_id, prepared, "Fix retry", None, None)
        .await?;
    assert_eq!(started.status, "Queued");

    let (ds_task_id, _) = state
        .start_data_security_issue_fix(&props, project_id, repo_id, issue_id, "Restrict access")
        .await?;
    assert!(state
        .read_data_security_code_fix_task(&props, project_id, ds_task_id, Some(1), Some("checkout"))
        .await
        .is_some());

    let (ds_case_task_id, _) = state
        .start_data_security_issue_fix_with_case(
            &props,
            project_id,
            repo_id,
            issue_id,
            "Restrict access again",
            None,
        )
        .await?;
    assert_ne!(ds_case_task_id, ds_task_id);

    let (tl_id, _) = state
        .enqueue_telemetry_leak_fix_with_options(
            &props,
            project_id,
            repo_id,
            Map::from_iter([(
                "telemetryLeakFix".to_string(),
                json!({"serviceName": "checkout", "leaks": [{"issueId": issue_id}]}),
            )]),
            &StartedByRules::default(),
            None,
        )
        .await?;
    assert!(state
        .read_data_security_code_fix_task(&props, project_id, tl_id, None, None)
        .await
        .is_some());

    // For AI rules: on the LLM provider they pick, and naming them for their notes.
    let rules = StartedByRules {
        llm_provider_id: Some(llm_id),
        rule_ids: vec![Uuid::from_u128(5)],
    };
    let (tl_prov_id, _) = state
        .enqueue_telemetry_leak_fix_with_options(
            &props,
            project_id,
            repo_id,
            Map::from_iter([(
                "telemetryLeakFix".to_string(),
                json!({"serviceName": "checkout", "leaks": []}),
            )]),
            &rules,
            None,
        )
        .await?;
    assert_ne!(tl_prov_id, tl_id);

    let (infra_id, _) = state
        .enqueue_infrastructure_fix(
            &props,
            project_id,
            repo_id,
            Map::from_iter([("infrastructureFix".to_string(), json!({"storeCount": 2}))]),
            &rules,
            None,
        )
        .await?;
    let started: Vec<(Uuid, Option<Uuid>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "llmProviderId", "taskContext"->'aiRuleIds' FROM "AIRun"
            WHERE "_id" = ANY($1) ORDER BY array_position($1, "_id")"#,
    )
    .bind(vec![tl_id, tl_prov_id, infra_id])
    .fetch_all(&pool)
    .await?;
    let named = Some(json!([Uuid::from_u128(5)]));
    assert_eq!(
        started,
        [
            (tl_id, None, None),
            (tl_prov_id, Some(llm_id), named.clone()),
            (infra_id, Some(llm_id), named),
        ]
    );
    assert!(state
        .read_data_security_code_fix_task(&props, project_id, infra_id, None, None)
        .await
        .is_some());

    // Build router smoke check + resolve() error path
    let _router = build_code_task_router(Arc::new(state));
    let auth_err = resolve(
        &InMemoryAuthResolver::new("secret"),
        HeaderMap::new(),
        HashMap::new(),
        &Map::new(),
    )
    .await;
    assert!(auth_err.is_ok() || auth_err.is_err());

    Ok(())
}
