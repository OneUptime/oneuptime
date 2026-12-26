//! What the GitHub App does to a project's code repositories, on PostgreSQL with the hooks the
//! server has: the workflows that start with a repository start (#17493).

use super::leaving_a_project_pg::TestResult;
use super::openstack_status_pages_pg::every_hook;
use super::team_memberships_pg::project_and_team;
use ou_db_pg::{PgService, PgServiceConfig, RecordingWorkflowEmitter, SqlxPgExecutor};
use ou_domain_core::{GitHubInstallationRepository, PgCoreStore, SettingsStore};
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
