//! What the GitHub App does to a project's code repositories, on PostgreSQL with the hooks the
//! server has: the workflows that start with a repository start (#17493).

use super::leaving_a_project_pg::TestResult;
use super::openstack_status_pages_pg::every_hook;
use super::team_memberships_pg::project_and_team;
use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue};
use ou_db_pg::{PgService, PgServiceConfig, RecordingWorkflowEmitter, SqlxPgExecutor};
use ou_domain_core::github::{
    compute_code_host_hmac_sha256, handle_code_host_webhook, handle_github_webhook,
    CodeHostWebhookProvider,
};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, CoreStore, GitHubInstallationRepository, PgCoreStore,
    SettingsStore,
};
use ou_testkit::or_skip;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const INSTALLATION: &str = "10043";

/// A project that the GitHub App is connected to, and what its workflows are told.
struct Acme {
    pool: PgPool,
    project: Uuid,
    store: PgCoreStore,
    workflows: Arc<RecordingWorkflowEmitter>,
}

impl Acme {
    async fn start(pool: PgPool) -> TestResult<Self> {
        let workflows = Arc::new(RecordingWorkflowEmitter::default());
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks: every_hook(&pool, "github-app-tests")?,
                workflow_emitter: Some(workflows.clone()),
                ..PgServiceConfig::default()
            },
        );
        let store = PgCoreStore::new(pool.clone()).with_records(Arc::new(service));
        let (project, _) = project_and_team(&pool).await?;
        store
            .bind_project_github_installation(&project.to_string(), INSTALLATION)
            .await?;
        Ok(Self {
            pool,
            project,
            store,
            workflows,
        })
    }

    /// A repository of the organization's that came with another installation.
    async fn on_another_installation(&self, name: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName",
               "repositoryHostedAt", "repositoryName", "gitHubAppInstallationId", "version")
               VALUES ($1, $2, $3, $3, 'acme', 'GitHub', $3, '777', 1)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Imports the organization's repositories of these names: how many were added, moved and
    /// passed over.
    async fn import(&self, names: &[&str]) -> TestResult<(u64, u64, u64)> {
        let repositories: Vec<_> = names
            .iter()
            .map(|name| GitHubInstallationRepository {
                external_id: None,
                organization_name: "acme".to_string(),
                repository_name: name.to_string(),
                full_name: format!("acme/{name}"),
                description: None,
                default_branch: "main".to_string(),
                html_url: format!("https://github.com/acme/{name}"),
            })
            .collect();
        let project = self.project.to_string();
        Ok(self
            .store
            .import_github_repositories_for_project(&project, INSTALLATION, &repositories)
            .await?)
    }

    async fn take_out(&self, names: &[&str]) -> TestResult<u64> {
        let full_names: Vec<_> = names.iter().map(|name| format!("Acme/{name}")).collect();
        Ok(self
            .store
            .remove_github_repositories_for_installation(INSTALLATION, &full_names)
            .await?)
    }

    /// The repositories the project has, and the installation each is on.
    async fn repositories(&self) -> TestResult<Vec<(String, Uuid, Option<String>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "name", "_id", "gitHubAppInstallationId" FROM "CodeRepository" ORDER BY "name""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Every start of the workflows that start with a repository, in order.
    fn started(&self) -> Vec<(String, String)> {
        let events = self.workflows.events().into_iter();
        events
            .filter(|event| event.table_name == "CodeRepository")
            .map(|event| (event.trigger, event.record_id))
            .collect()
    }
}

#[tokio::test]
async fn what_the_github_app_does_to_a_repository_starts_its_workflows() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let web = acme.on_another_installation("web").await?;
    assert_eq!(acme.import(&["api", "web"]).await?, (1, 1, 0));
    let here = Some(INSTALLATION.to_string());
    let there = acme.repositories().await?;
    let api = there.first().ok_or("nothing was imported")?.1;
    assert_eq!(
        there,
        [
            ("api".to_string(), api, here.clone()),
            ("web".to_string(), web, here),
        ]
    );
    let start = |trigger: &str, id: Uuid| (trigger.to_string(), id.to_string());
    let mut started = vec![start("on-create", api), start("on-update", web)];
    assert_eq!(acme.started(), started);

    assert_eq!(acme.take_out(&["api"]).await?, 1);
    started.push(start("on-delete", api));
    assert_eq!(acme.started(), started);

    let uninstalled = json!({ "action": "deleted", "installation": { "id": 10043 } });
    acme.store
        .record_github_webhook("installation", uninstalled)
        .await?;
    started.push(start("on-update", web));
    assert_eq!(acme.started(), started);
    let left = [("web".to_string(), web, None)];
    assert_eq!(acme.repositories().await?, left);
    Ok(())
}

#[tokio::test]
async fn a_repository_that_cannot_be_written_keeps_no_other_out() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    for name in ["stuck", "web"] {
        acme.on_another_installation(name).await?;
    }
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql
             AS $$ BEGIN RAISE EXCEPTION 'this row is stuck'; END $$;
           CREATE TRIGGER stuck BEFORE UPDATE OR DELETE ON "CodeRepository"
             FOR EACH ROW WHEN (OLD."name" = 'stuck') EXECUTE FUNCTION refuse()"#,
    )
    .execute(&acme.pool)
    .await?;
    // One that a try later may take is an error once the others are in, and one whose name can
    // never be kept is passed over (#18860).
    let too_long = "r".repeat(101);
    let names = [too_long.as_str(), "stuck", "web", "api"];
    assert!(acme.import(&names).await.is_err());
    let on = |rows: Vec<(String, Uuid, Option<String>)>| {
        rows.into_iter()
            .map(|(name, _, installation)| (name, installation.unwrap_or_default()))
            .collect::<Vec<_>>()
    };
    let row = |name: &str, installation: &str| (name.to_string(), installation.to_string());
    assert_eq!(
        on(acme.repositories().await?),
        [
            row("api", INSTALLATION),
            row("stuck", "777"),
            row("web", INSTALLATION),
        ]
    );
    let names = [too_long.as_str(), "web", "shop"];
    assert_eq!(acme.import(&names).await?, (1, 0, 2));
    assert_eq!(acme.take_out(&["shop"]).await?, 1);

    sqlx::query(r#"ALTER TABLE "CodeRepository" DISABLE TRIGGER stuck"#)
        .execute(&acme.pool)
        .await?;
    acme.import(&["stuck"]).await?;
    sqlx::query(r#"ALTER TABLE "CodeRepository" ENABLE TRIGGER stuck"#)
        .execute(&acme.pool)
        .await?;
    assert!(acme.take_out(&["stuck", "web"]).await.is_err());
    assert_eq!(
        on(acme.repositories().await?),
        [row("api", INSTALLATION), row("stuck", INSTALLATION)]
    );
    Ok(())
}

#[tokio::test]
async fn renamed_and_transferred_github_and_forgejo_repositories_keep_settings_and_webhooks_pg(
) -> TestResult<()> {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool.clone()).await?;
    let project_str = acme.project.to_string();

    // 1. Import acme/web with GitHub repository.id = 501 and turn off automatic reviews.
    let initial = vec![GitHubInstallationRepository {
        external_id: Some("501".to_string()),
        organization_name: "acme".to_string(),
        repository_name: "web".to_string(),
        full_name: "acme/web".to_string(),
        description: None,
        default_branch: "main".to_string(),
        html_url: "https://github.com/acme/web".to_string(),
    }];
    assert_eq!(
        acme.store
            .import_github_repositories_for_project(&project_str, INSTALLATION, &initial)
            .await?,
        (1, 0, 0)
    );
    let (repo_id, stored_ext): (Uuid, Option<String>) = sqlx::query_as(
        r#"SELECT "_id", "codeHostRepositoryId" FROM "CodeRepository" WHERE "projectId" = $1"#,
    )
    .bind(acme.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_ext.as_deref(), Some("501"));
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "isProductionReviewEnabled" = FALSE WHERE "_id" = $1"#,
    )
    .bind(repo_id)
    .execute(&pool)
    .await?;

    let secret = "gh-rename-test-secret";
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            github_webhook_secret: Some(secret.to_string()),
            encryption_secret: "0123456789abcdef0123456789abcdef".to_string(),
            ..CoreDomainConfig::default()
        },
        Arc::new(ou_base_api::InMemoryAuthResolver::new("gh-rename-auth")),
        Arc::new(acme.store.clone()) as Arc<dyn CoreStore>,
    );
    state.cache = Some(Arc::new(ou_cache::LocalCacheBackend::new(64)));

    let sign_gh = |body: &[u8]| -> String {
        let hex = compute_code_host_hmac_sha256(body, secret).unwrap_or_default();
        format!("sha256={hex}")
    };

    // 2. GitHub `repository` renamed webhook updates the existing row without losing settings.
    let renamed_payload = serde_json::to_vec(&json!({
        "action": "renamed",
        "installation": { "id": 10043 },
        "repository": {
            "id": 501,
            "name": "web-shop",
            "full_name": "acme/web-shop",
            "html_url": "https://github.com/acme/web-shop",
            "owner": { "login": "acme" }
        },
        "changes": { "repository": { "name": { "from": "web" } } }
    }))?;
    let mut h_rename = HeaderMap::new();
    h_rename.insert("x-github-event", HeaderValue::from_static("repository"));
    h_rename.insert("x-github-delivery", HeaderValue::from_static("dlv-ren-1"));
    h_rename.insert(
        "x-hub-signature-256",
        HeaderValue::from_str(&sign_gh(&renamed_payload))?,
    );
    let axum::Json(rename_res) =
        handle_github_webhook(&state, &h_rename, Bytes::from(renamed_payload)).await?;
    assert_eq!(rename_res["handled"], json!(true));
    assert_eq!(rename_res["outcome"], json!("repository-updated"));

    let (org_after, name_after, url_after, review_after): (
        String,
        String,
        Option<String>,
        Option<bool>,
    ) = sqlx::query_as(
        r#"SELECT "organizationName", "repositoryName", "repositoryUrl", "isProductionReviewEnabled"
               FROM "CodeRepository" WHERE "_id" = $1"#,
    )
    .bind(repo_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(org_after, "acme");
    assert_eq!(name_after, "web-shop");
    assert_eq!(
        url_after.as_deref(),
        Some("https://github.com/acme/web-shop")
    );
    assert_eq!(review_after, Some(false));

    // 3. Re-importing installation repos does NOT duplicate the renamed repository and keeps its settings.
    let reimport = vec![
        GitHubInstallationRepository {
            external_id: Some("501".to_string()),
            organization_name: "acme".to_string(),
            repository_name: "web-shop".to_string(),
            full_name: "acme/web-shop".to_string(),
            description: None,
            default_branch: "main".to_string(),
            html_url: "https://github.com/acme/web-shop".to_string(),
        },
        GitHubInstallationRepository {
            external_id: Some("502".to_string()),
            organization_name: "acme".to_string(),
            repository_name: "jobs".to_string(),
            full_name: "acme/jobs".to_string(),
            description: None,
            default_branch: "main".to_string(),
            html_url: "https://github.com/acme/jobs".to_string(),
        },
    ];
    assert_eq!(
        acme.store
            .import_github_repositories_for_project(&project_str, INSTALLATION, &reimport)
            .await?,
        (1, 0, 1)
    );
    let total_gh: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "CodeRepository" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(acme.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(total_gh, 2);

    // 4. Transferred webhook moves organizationName to beta while preserving row id and settings.
    let transferred_payload = serde_json::to_vec(&json!({
        "action": "transferred",
        "installation": { "id": 10043 },
        "repository": {
            "id": 501,
            "name": "web-shop",
            "full_name": "beta/web-shop",
            "html_url": "https://github.com/beta/web-shop",
            "owner": { "login": "beta" }
        },
        "changes": { "owner": { "from": { "organization": { "login": "acme" } } } }
    }))?;
    let mut h_xfer = HeaderMap::new();
    h_xfer.insert("x-github-event", HeaderValue::from_static("repository"));
    h_xfer.insert("x-github-delivery", HeaderValue::from_static("dlv-xfer-1"));
    h_xfer.insert(
        "x-hub-signature-256",
        HeaderValue::from_str(&sign_gh(&transferred_payload))?,
    );
    let axum::Json(xfer_res) =
        handle_github_webhook(&state, &h_xfer, Bytes::from(transferred_payload)).await?;
    assert_eq!(xfer_res["handled"], json!(true));
    let found = acme
        .store
        .find_connected_github_repository(INSTALLATION, "beta", "web-shop")
        .await?;
    assert_eq!(
        found.as_ref().map(|r| r.id.as_str()),
        Some(repo_id.to_string().as_str())
    );

    // 5. Forgejo webhook: first delivery backfills codeHostRepositoryId, second delivery after
    //    rename verifies cleanly instead of 400 Invalid webhook signature and updates the row.
    let forgejo_id = Uuid::new_v4();
    let forgejo_secret = "forgejo-rename-secret";
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
               ("_id", "projectId", "name", "slug", "organizationName", "repositoryName",
                "repositoryHostedAt", "repositoryUrl", "secretToken", "version")
           VALUES ($1, $2, 'tea', 'tea', 'acme', 'tea', 'Forgejo', 'https://forgejo.test/acme/tea', $3, 1)"#,
    )
    .bind(forgejo_id)
    .bind(acme.project)
    .bind(forgejo_secret)
    .execute(&pool)
    .await?;

    let fg_first = serde_json::to_vec(&json!({
        "action": "opened",
        "repository": {
            "id": 88,
            "full_name": "acme/tea",
            "html_url": "https://forgejo.test/acme/tea"
        },
        "pull_request": { "number": 1, "state": "open" }
    }))?;
    let mut h_fg1 = HeaderMap::new();
    h_fg1.insert("x-forgejo-event", HeaderValue::from_static("pull_request"));
    h_fg1.insert("x-forgejo-delivery", HeaderValue::from_static("fg-dlv-1"));
    h_fg1.insert(
        "x-forgejo-signature",
        HeaderValue::from_str(
            &compute_code_host_hmac_sha256(&fg_first, forgejo_secret).unwrap_or_default(),
        )?,
    );
    let axum::Json(fg1_res) = handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::Forgejo,
        None,
        &h_fg1,
        Bytes::from(fg_first),
    )
    .await?;
    assert_eq!(fg1_res["codeRepositoryId"], json!(forgejo_id.to_string()));

    let fg_renamed = serde_json::to_vec(&json!({
        "action": "opened",
        "repository": {
            "id": 88,
            "full_name": "acme/tea2",
            "html_url": "https://forgejo.test/acme/tea2"
        },
        "pull_request": { "number": 2, "state": "open" }
    }))?;
    let mut h_fg2 = HeaderMap::new();
    h_fg2.insert("x-forgejo-event", HeaderValue::from_static("pull_request"));
    h_fg2.insert("x-forgejo-delivery", HeaderValue::from_static("fg-dlv-2"));
    h_fg2.insert(
        "x-forgejo-signature",
        HeaderValue::from_str(
            &compute_code_host_hmac_sha256(&fg_renamed, forgejo_secret).unwrap_or_default(),
        )?,
    );
    let axum::Json(fg2_res) = handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::Forgejo,
        None,
        &h_fg2,
        Bytes::from(fg_renamed),
    )
    .await?;
    assert_eq!(fg2_res["codeRepositoryId"], json!(forgejo_id.to_string()));

    let (fg_org, fg_name, fg_url, fg_ext): (String, String, Option<String>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "organizationName", "repositoryName", "repositoryUrl", "codeHostRepositoryId"
               FROM "CodeRepository" WHERE "_id" = $1"#,
        )
        .bind(forgejo_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(fg_org, "acme");
    assert_eq!(fg_name, "tea2");
    assert_eq!(fg_url.as_deref(), Some("https://forgejo.test/acme/tea2"));
    assert_eq!(fg_ext.as_deref(), Some("88"));
    Ok(())
}
