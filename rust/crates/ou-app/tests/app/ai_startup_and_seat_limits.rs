//! Startup wiring verification for `ou-ai`'s three `OnceLock` toolbox backends (`#16084`)
//! and Enterprise seat-limit enforcement through `ModelHookDeps` & `CoreDomainState` (`#16133`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_ai::code_fix::pull_request_opener::GITHUB_APP_NOT_CONFIGURED_MESSAGE;
use ou_ai::docs_tool_reads::{installed_docs_tool_reader, DocsToolReader};
use ou_ai::toolbox::{
    installed_code_write_backend, installed_data_store_response_backend, CodeFileWrite,
    CodeWriteBackend, CommitToBranchRequest, DataStoreResponseBackend, DataStoreResponseRequest,
    OpenPullRequestRequest,
};
use ou_app::ai_startup_backends::{
    install_ai_toolbox_backends, AppCodeWriteBackend, AppDataStoreResponseBackend,
};
use ou_app::core_domain;
use ou_app::database::AppDatabase;
use ou_app::datastores::Datastores;
use ou_app::edition;
use ou_app::licensing::{EnterpriseLicenseSnapshot, EnterpriseLicensing, SeatUsage};
use ou_auth::AuthError;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_config::{AppConfig, EnvSource};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use uuid::Uuid;

use crate::support::{write, Services, TestResult};

const SEAT_LIMIT_MSG: &str =
    "Your OneUptime Enterprise license allows up to 5 users and all 5 seats are in use.";

#[derive(Debug)]
struct SeatExhaustedLicensing;

#[async_trait]
impl EnterpriseLicensing for SeatExhaustedLicensing {
    async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError> {
        Ok(EnterpriseLicenseSnapshot::missing(None))
    }

    fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
        None
    }

    async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError> {
        Ok(Some(SeatUsage {
            is_enforced: true,
            user_limit: Some(5),
            seats_in_use: 5,
            seats_remaining: Some(0),
            has_seat_for_new_user: false,
            seats_used_by_other_instances: 0,
        }))
    }

    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        Err(DbError::BadData(SEAT_LIMIT_MSG.to_string()))
    }
}

/// Deterministic mock Forgejo HTTP transport exercising `AppCodeWriteBackend` end-to-end
/// (default-branch refusal, protected-branch refusal, branch creation + commit + PR open).
#[derive(Debug, Default)]
struct MockForgejoTransport;

#[async_trait]
impl CodeHostTransport for MockForgejoTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let path = request
            .url
            .split_once("/api/v1")
            .map(|(_, rest)| rest)
            .unwrap_or(&request.url);
        let path_only = path.split('?').next().unwrap_or(path);
        let (status, body) = match (request.method, path_only) {
            (CodeHostHttpMethod::Get, "/repos/acme/checkout") => (
                200,
                json!({
                    "id": 10,
                    "name": "checkout",
                    "full_name": "acme/checkout",
                    "owner": { "login": "acme" },
                    "default_branch": "main",
                    "html_url": "https://forgejo.example/acme/checkout",
                    "clone_url": "https://forgejo.example/acme/checkout.git",
                    "private": true
                }),
            ),
            (CodeHostHttpMethod::Get, "/repos/acme/checkout/branches/main") => (
                200,
                json!({
                    "name": "main",
                    "commit": { "id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" },
                    "protected": true
                }),
            ),
            (CodeHostHttpMethod::Get, "/repos/acme/checkout/branches/release-protected") => (
                200,
                json!({
                    "name": "release-protected",
                    "commit": { "id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb" },
                    "protected": true
                }),
            ),
            (CodeHostHttpMethod::Post, "/repos/acme/checkout/branches") => {
                (201, json!({ "name": "created" }))
            }
            (CodeHostHttpMethod::Get, p) if p.starts_with("/repos/acme/checkout/contents/") => {
                (404, json!({ "message": "not found" }))
            }
            (CodeHostHttpMethod::Post, "/repos/acme/checkout/contents") => (
                201,
                json!({
                    "commit": {
                        "sha": "cccccccccccccccccccccccccccccccccccccccc",
                        "html_url": "https://forgejo.example/acme/checkout/commit/cccccccc"
                    }
                }),
            ),
            (CodeHostHttpMethod::Post, "/repos/acme/checkout/pulls") => (
                201,
                json!({
                    "id": 701,
                    "number": 42,
                    "html_url": "https://forgejo.example/acme/checkout/pulls/42"
                }),
            ),
            _ => (
                404,
                json!({ "message": format!("unmocked {:?} {}", request.method, path) }),
            ),
        };
        Ok(CodeHostHttpResponse::new(
            status,
            body.to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn install_ai_toolbox_backends_wires_docs_code_write_and_data_store_backends() -> TestResult {
    let Some(db) = ou_db_pg::testing::fresh_database().await? else {
        return Ok(());
    };
    let pool = db.connect().await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let app_dir = tempfile::tempdir()?;
    write(
        app_dir.path(),
        "FeatureSet/Docs/nav.json",
        json!([{
            "section": "Notifications",
            "title": "Notifications",
            "links": [
                { "title": "Notification Methods", "url": "/docs/notifications/notification-methods", "isGuide": false },
            ],
        }])
        .to_string(),
    )?;
    write(
        app_dir.path(),
        "FeatureSet/Docs/Content/en/notifications/notification-methods.md",
        "# Notification Methods\n\nAdd your phone number for SMS notifications and voice calls.\n\n## SMS Setup\n\nVerify your mobile number in User Settings.\n",
    )?;
    write(
        app_dir.path(),
        "FeatureSet/Docs/Locales/en.json",
        json!({ "navGroups": { "Notifications": "Notifications" }, "navLinks": { "Notification Methods": "Notification Methods" } }).to_string(),
    )?;
    let env = EnvSource::default();

    install_ai_toolbox_backends(
        app_dir.path(),
        pool.clone(),
        Arc::clone(&service),
        &env,
        false,
        None,
    );

    // 1. DocsToolReader installed & serves real search + read_page over image docs.
    let docs_reader: Arc<dyn DocsToolReader> =
        installed_docs_tool_reader().ok_or("DocsToolReader should be installed")?;
    let hits = docs_reader
        .search(
            "How do I add a phone number for SMS notifications?",
            "en",
            5,
        )
        .await;
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].page, "notifications/notification-methods");
    let page = docs_reader
        .read_page("notifications/notification-methods", "en")
        .await
        .ok_or("expected notifications/notification-methods page")?;
    assert!(page.markdown.contains("SMS notifications"));

    // 2. CodeWriteBackend installed & refuses Git repos and unconfigured GitHub App cleanly.
    let code_backend: Arc<dyn CodeWriteBackend> =
        installed_code_write_backend().ok_or("CodeWriteBackend should be installed")?;
    let git_err = code_backend
        .open_pull_request(OpenPullRequestRequest {
            project_id: Uuid::new_v4(),
            repository_id: Uuid::new_v4(),
            organization_name: "acme".to_string(),
            repository_name: "plain-git".to_string(),
            host_kind: "Git".to_string(),
            main_branch_name: "main".to_string(),
            title: "Fix crash".to_string(),
            description: "desc".to_string(),
            commit_message: "fix: crash".to_string(),
            changes: vec![CodeFileWrite {
                file_path: "src/app.ts".to_string(),
                content: "export const ok = true;\n".to_string(),
            }],
        })
        .await
        .err()
        .ok_or("Git repository should be refused")?;
    assert!(git_err.contains("Git server"), "{git_err}");

    let gh_err = code_backend
        .open_pull_request(OpenPullRequestRequest {
            project_id: Uuid::new_v4(),
            repository_id: Uuid::new_v4(),
            organization_name: "acme".to_string(),
            repository_name: "app".to_string(),
            host_kind: "GitHub".to_string(),
            main_branch_name: "main".to_string(),
            title: "Fix crash".to_string(),
            description: "desc".to_string(),
            commit_message: "fix: crash".to_string(),
            changes: vec![CodeFileWrite {
                file_path: "src/app.ts".to_string(),
                content: "export const ok = true;\n".to_string(),
            }],
        })
        .await
        .err()
        .ok_or("unconfigured GitHub App should be refused")?;
    assert_eq!(gh_err, GITHUB_APP_NOT_CONFIGURED_MESSAGE);

    // 2b. AppCodeWriteBackend end-to-end against a Forgejo connection stored in Postgres:
    // verifies default-branch refusal, protected-branch refusal, and real branch+commit+PR open.
    let project_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CodeHost', $2)"#,
    )
    .bind(project_id)
    .bind(format!("codehost-{project_id}"))
    .execute(&pool)
    .await?;

    let mut conn_row = Map::new();
    conn_row.insert("_id".to_string(), json!(conn_id.to_string()));
    conn_row.insert("projectId".to_string(), json!(project_id.to_string()));
    conn_row.insert("provider".to_string(), json!("Forgejo"));
    conn_row.insert("hostUrl".to_string(), json!("https://forgejo.example"));
    conn_row.insert(
        "credentials".to_string(),
        json!(json!({ "token": "test-forgejo-token-123456", "username": "bot" }).to_string()),
    );
    conn_row.insert("isReachableFromServer".to_string(), json!(true));
    let conn_table = find_table("CodeRepositoryConnection").ok_or("CodeRepositoryConnection")?;
    service
        .create(conn_table, conn_row, &InteractionProps::root(), Vec::new())
        .await?;

    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt",
               "mainBranchName", "codeRepositoryConnectionId")
           VALUES ($1, NOW(), NOW(), 1, $2, 'checkout', $3, 'acme', 'checkout', 'Forgejo', 'main', $4)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("checkout-{repo_id}"))
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let forgejo_backend = AppCodeWriteBackend::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(MockForgejoTransport),
        None,
    );
    let default_refusal = forgejo_backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: repo_id,
            organization_name: "acme".to_string(),
            repository_name: "checkout".to_string(),
            host_kind: "Forgejo".to_string(),
            branch_name: "main".to_string(),
            commit_message: "bad".to_string(),
            changes: vec![CodeFileWrite {
                file_path: "src/app.ts".to_string(),
                content: "export const bad = true;\n".to_string(),
            }],
        })
        .await
        .err()
        .ok_or("default branch commit must be refused")?;
    assert!(
        default_refusal.contains("default branch"),
        "{default_refusal}"
    );

    let protected_refusal = forgejo_backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: repo_id,
            organization_name: "acme".to_string(),
            repository_name: "checkout".to_string(),
            host_kind: "Forgejo".to_string(),
            branch_name: "release-protected".to_string(),
            commit_message: "bad".to_string(),
            changes: vec![CodeFileWrite {
                file_path: "src/app.ts".to_string(),
                content: "export const bad = true;\n".to_string(),
            }],
        })
        .await
        .err()
        .ok_or("protected branch commit must be refused")?;
    assert!(
        protected_refusal.contains("protected"),
        "{protected_refusal}"
    );

    let opened = forgejo_backend
        .open_pull_request(OpenPullRequestRequest {
            project_id,
            repository_id: repo_id,
            organization_name: "acme".to_string(),
            repository_name: "checkout".to_string(),
            host_kind: "Forgejo".to_string(),
            main_branch_name: "main".to_string(),
            title: "Fix null checkout discount".to_string(),
            description: "Guards null coupon".to_string(),
            commit_message: "fix: guard null coupon".to_string(),
            changes: vec![CodeFileWrite {
                file_path: "src/discount.ts".to_string(),
                content: "export const discount = 0;\n".to_string(),
            }],
        })
        .await?;
    assert_eq!(opened.pull_request_number, 42);
    assert_eq!(
        opened.pull_request_url,
        "https://forgejo.example/acme/checkout/pulls/42"
    );
    assert!(opened
        .branch_name
        .starts_with("oneuptime-ai/fix-null-checkout-discount-"));
    assert_eq!(
        opened.commit_sha,
        "cccccccccccccccccccccccccccccccccccccccc"
    );

    // 3. DataStoreResponseBackend installed & reaches real ou-domain-platform responder.
    let responder: Arc<dyn DataStoreResponseBackend> =
        installed_data_store_response_backend().ok_or("DataStoreResponseBackend installed")?;
    let bad_action = responder
        .execute_response(DataStoreResponseRequest {
            project_id,
            data_store_id: Uuid::new_v4(),
            data_store_name: "orders-bucket".to_string(),
            data_store_kind: "AwsS3Bucket".to_string(),
            action: "drop-database".to_string(),
            user_id: None,
            data_security_issue_id: None,
            cloud_connection_id: None,
            cloud_account_id: None,
        })
        .await
        .err()
        .ok_or("unsupported action should fail")?;
    assert!(
        bad_action.contains("Unsupported Data Security"),
        "{bad_action}"
    );

    // Directly test with the live test DB pool (OnceLock may hold an earlier test's pool).
    let live_responder = AppDataStoreResponseBackend::from_env(pool, service, &env)?;
    let missing_store = live_responder
        .execute_response(DataStoreResponseRequest {
            project_id,
            data_store_id: Uuid::new_v4(),
            data_store_name: "orders-bucket".to_string(),
            data_store_kind: "AwsS3Bucket".to_string(),
            action: "Block public access".to_string(),
            user_id: None,
            data_security_issue_id: None,
            cloud_connection_id: Some(Uuid::new_v4()),
            cloud_account_id: None,
        })
        .await
        .err()
        .ok_or("missing store should fail via real domain responder")?;
    assert!(
        missing_store.contains("Data store not found"),
        "{missing_store}"
    );
    Ok(())
}

#[tokio::test]
async fn model_hook_deps_and_core_domain_enforce_enterprise_seat_limit_via_licensing_relay(
) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let app_config = AppConfig::from_env(&env, None, None)?;
    let datastores = Datastores::connect(&env, Duration::from_secs(5)).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let edition = edition::decide(&env, None)?;
    let auth = Arc::new(InMemoryAuthResolver::new("seat-limit-secret"));
    let cache = Arc::new(LocalCacheBackend::new(100));
    let core = core_domain::state(
        &app_config,
        &env,
        &datastores,
        &database,
        &edition,
        auth,
        cache,
    );

    let user_table = find_table("User").ok_or("User table")?;

    // 1. Before Enterprise licensing is installed (Community Edition), seat checks pass and
    // User creation succeeds through PgService hooks.
    core.seat_limit_checker
        .assert_seat_available_for_new_user()
        .await?;
    let first_email = format!("seat-ok-{}@example.test", Uuid::new_v4());
    let mut first_user = Map::new();
    first_user.insert("email".to_string(), json!(first_email));
    let created = database
        .service()
        .create(
            user_table,
            first_user,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert!(created.record.get("_id").is_some());

    // 2. Install an EnterpriseLicensing provider reporting all seats exhausted.
    database.set_licensing(Arc::new(SeatExhaustedLicensing));

    // 2a. CoreDomainState's seat_limit_checker now refuses with AuthError::BadData.
    let core_err = core
        .seat_limit_checker
        .assert_seat_available_for_new_user()
        .await
        .err()
        .ok_or("CoreDomainState seat_limit_checker must refuse when seats are full")?;
    match core_err {
        AuthError::BadData(msg) => assert_eq!(msg, SEAT_LIMIT_MSG),
        other => return Err(format!("expected AuthError::BadData, got {other:?}").into()),
    }

    // 2b. PgService's ModelHookDeps (AccountWriteHooks::on_before_create) refuses creating a
    // new User row with DbError::BadData and inserts 0 rows in Postgres.
    let blocked_email = format!("seat-blocked-{}@example.test", Uuid::new_v4());
    let mut blocked_user = Map::new();
    blocked_user.insert("email".to_string(), json!(blocked_email));
    let hook_err = database
        .service()
        .create(
            user_table,
            blocked_user,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .err()
        .ok_or("ModelHookDeps must refuse User creation when Enterprise seats are full")?;
    match hook_err {
        DbError::BadData(msg) => assert_eq!(msg, SEAT_LIMIT_MSG),
        other => return Err(format!("expected DbError::BadData, got {other:?}").into()),
    }

    let inserted_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "User" WHERE "email" = $1"#)
            .bind(&blocked_email)
            .fetch_one(&datastores.postgres)
            .await?;
    assert_eq!(inserted_count, 0, "blocked user must not be persisted");
    Ok(())
}
