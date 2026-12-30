//! Whose the files of a problem are: which of a project's repositories is asked, for whom, and
//! what is said and kept of its answer.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use base64::Engine as _;
use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY, NO_CODE_REPOSITORY};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use sqlx::PgPool;

use super::*;
use crate::code_fix::pull_request_opener::CodeHosts;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The numbers of the two projects on GitLab.
const SHOP: &str = "101";
const BILLING: &str = "102";

/// GitLab: the files of each project, and which projects it was asked about.
#[derive(Debug)]
struct GitLab {
    files: BTreeMap<(&'static str, &'static str), &'static str>,
    asked: Mutex<Vec<String>>,
    is_silent: AtomicBool,
}

impl GitLab {
    /// The projects it was asked about since the last look, each once.
    fn asked(&self) -> Vec<String> {
        let mut asked = std::mem::take(&mut *self.asked.lock());
        asked.sort();
        asked.dedup();
        asked
    }
}

#[async_trait]
impl CodeHostTransport for GitLab {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        if self.is_silent.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        let address = request.url.split('?').next().unwrap_or_default();
        let of_project = address.split("/projects/").nth(1).unwrap_or_default();
        let (project, read) = of_project.split_once('/').unwrap_or((of_project, ""));
        self.asked.lock().push(project.to_string());
        let file = read
            .strip_prefix("repository/files/")
            .map(|path| path.replace("%2F", "/"))
            .and_then(|path| {
                let mut files = self.files.iter();
                files.find(|((of, name), _)| *of == project && *name == path)
            });
        let (status, body) = if read == "repository/tree" {
            let files: Vec<Value> = self
                .files
                .keys()
                .filter(|(of, _)| *of == project)
                .map(|(_, path)| json!({ "path": path, "type": "blob" }))
                .collect();
            (200, json!(files))
        } else if let Some((_, content)) = file {
            let encoded = base64::engine::general_purpose::STANDARD.encode(content);
            let file = json!({
                "encoding": "base64",
                "content": encoded,
                "blob_id": "1".repeat(40),
                "last_commit_id": "2".repeat(40),
            });
            (200, file)
        } else {
            (404, json!({ "message": "404 Not Found" }))
        };
        Ok(CodeHostHttpResponse::new(
            status,
            body.to_string(),
            BTreeMap::new(),
        ))
    }
}

/// A project whose code is in two repositories on GitLab: `acme/shop`, whose code owners file
/// says whose the checkout is, and `acme/billing`, which has none.
struct World {
    _database: TestPgDatabase,
    pool: PgPool,
    db: Arc<PgService>,
    gitlab: Arc<GitLab>,
    project_id: Uuid,
    shop: Uuid,
    billing: Uuid,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let db = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: "a-secret-of-this-test".to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let project_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', $1) RETURNING "_id""#,
        )
        .bind(format!("acme-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        let connection_id = Uuid::new_v4();
        let connection = json!({
            "_id": connection_id.to_string(),
            "projectId": project_id.to_string(),
            "provider": "GitLab",
            "hostUrl": "https://gitlab.example.com",
            "accountLogin": "oneuptime-bot",
            "credentials": json!({ "token": "a-token", "username": "oneuptime-bot" }).to_string(),
            "isReachableFromServer": true,
        });
        db.create(
            find_table("CodeRepositoryConnection").ok_or("no table of connections")?,
            connection.as_object().cloned().unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
        let repository = |name: &'static str, gitlab_project: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, Uuid>(
                    r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug,
                           "repositoryHostedAt", "organizationName", "repositoryName",
                           "mainBranchName", "codeRepositoryConnectionId", "gitLabProjectId")
                       VALUES (1, $1, $2, $2, 'GitLab', 'acme', $2, 'main', $3, $4)
                       RETURNING "_id""#,
                )
                .bind(project_id)
                .bind(name)
                .bind(connection_id)
                .bind(gitlab_project)
                .fetch_one(&pool)
                .await
            }
        };
        let owners = "* @acme/everyone\n/services/shop/src/checkout/ @acme/payments @alice ops@example.com @project_12_bot_ab34\n";
        let gitlab = GitLab {
            files: BTreeMap::from([
                ((SHOP, "CODEOWNERS"), owners),
                ((SHOP, "services/shop/src/checkout/cart.ts"), "// the cart"),
                ((BILLING, "src/invoice.ts"), "// the invoice"),
            ]),
            asked: Mutex::default(),
            is_silent: AtomicBool::new(false),
        };
        Ok(Some(Self {
            shop: repository("shop", SHOP).await?,
            billing: repository("billing", BILLING).await?,
            _database: database,
            pool,
            db,
            gitlab: Arc::new(gitlab),
            project_id,
        }))
    }

    /// What a run may read whose AI rules allow `repositories`, new to every list of files.
    fn readers(&self, repositories: CodeRepositoryAllowance) -> RepositoryReaders {
        let hosts = CodeHosts::new(Arc::clone(&self.db), self.gitlab.clone());
        RepositoryReaders::new(Arc::clone(&self.db))
            .with_code_hosts(hosts)
            .held_to(repositories)
    }

    /// Who owns `path`, which `service` ran, for a reader with `props`.
    async fn owners(
        &self,
        repositories: CodeRepositoryAllowance,
        props: &InteractionProps,
        path: &str,
        service: Option<&str>,
    ) -> Option<FileOwners> {
        let ask = OwnersAsk {
            project_id: self.project_id,
            paths: &[path.to_string()],
            service_name: service,
            props,
            within: TRIAGE_WAITS,
        };
        owners_of_files(&self.readers(repositories), ask).await
    }
}

/// Rules that name `repository`.
fn only(repository: Uuid) -> CodeRepositoryAllowance {
    CodeRepositoryAllowance {
        is_every_repository: false,
        repository_ids: vec![repository.to_string()],
    }
}

#[tokio::test]
async fn the_owners_are_those_the_repository_with_the_files_names() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let root = InteractionProps::root();
    let owners = world
        .owners(EVERY_CODE_REPOSITORY, &root, "src/checkout/cart.ts", None)
        .await
        .ok_or("nobody was named")?;
    // The last rule that matches decides, and a bot is nobody to turn to.
    let mut kept = json!({
        "codeRepositoryId": world.shop.to_string(),
        "repositoryFullName": "acme/shop",
        "codeOwnersPath": "CODEOWNERS",
        "owners": ["@acme/payments", "@alice", "ops@example.com"],
        "userHandles": ["@alice"],
        "teamHandles": ["@acme/payments"],
        "emails": ["ops@example.com"],
        "matchedFiles": [{
            "filePath": "services/shop/src/checkout/cart.ts",
            "owners": ["@acme/payments", "@alice", "ops@example.com"],
        }],
    });
    assert_eq!(owners.to_evidence(), kept);
    if let Some(kept) = kept.as_object_mut() {
        kept.remove("codeRepositoryId");
    }
    assert_eq!(owners.to_json(), kept);
    assert_eq!(
        owners.section(str::to_string),
        [
            "## Code owners (from CODEOWNERS)",
            "Repository: acme/shop (CODEOWNERS)",
            "Owning teams: @acme/payments",
            "Owning individuals: @alice",
            "Matched files:",
            "- services/shop/src/checkout/cart.ts: @acme/payments, @alice, ops@example.com",
        ]
    );

    // A build's file is in no repository: the service's name tells which it was built from.
    let named = |service| {
        let (world, root) = (&world, &root);
        async move {
            let owners = world.owners(EVERY_CODE_REPOSITORY, root, "dist/server.js", service);
            owners.await.map(|owners| owners.to_json())
        }
    };
    let owners = named(Some("Shop")).await.ok_or("nobody was named")?;
    assert_eq!(
        owners["matchedFiles"],
        json!([{ "filePath": "dist/server.js", "owners": ["@acme/everyone"] }])
    );
    assert_eq!(named(Some("search")).await, None);
    // One without a code owners file names nobody.
    assert_eq!(named(Some("billing")).await, None);
    Ok(())
}

#[tokio::test]
async fn only_repositories_the_reader_may_read_and_the_rules_allow_are_asked() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let label: Uuid = sqlx::query_scalar(
        r#"WITH label AS (
               INSERT INTO "Label" (version, "projectId", name, slug, color)
               VALUES (1, $1, 'secret', 'secret', '#000000') RETURNING "_id")
           INSERT INTO "CodeRepositoryLabel" ("codeRepositoryId", "labelId")
           SELECT $2, "_id" FROM label RETURNING "labelId""#,
    )
    .bind(world.project_id)
    .bind(world.shop)
    .fetch_one(&world.pool)
    .await?;
    let member = |permissions: Vec<UserPermission>| {
        let mut props = InteractionProps {
            user_type: UserType::User,
            tenant_id: Some(world.project_id.to_string()),
            user_id: Some(Uuid::new_v4().to_string()),
            ..InteractionProps::default()
        };
        props.user_tenant_access_permission.insert(
            world.project_id.to_string(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    };
    let everybody = member(vec![UserPermission::allow("ProjectMember")]);
    let kept_out = member(vec![
        UserPermission::allow("ProjectMember"),
        UserPermission::block("ReadCodeRepository").with_labels([label.to_string()]),
    ]);
    let nobody = member(Vec::new());
    for (repositories, reader, is_named, asked) in [
        (
            EVERY_CODE_REPOSITORY,
            &everybody,
            true,
            &[SHOP, BILLING][..],
        ),
        (only(world.shop), &everybody, true, &[SHOP]),
        (only(world.billing), &everybody, false, &[BILLING]),
        (NO_CODE_REPOSITORY, &everybody, false, &[]),
        (EVERY_CODE_REPOSITORY, &kept_out, false, &[BILLING]),
        (only(world.shop), &kept_out, false, &[]),
        (EVERY_CODE_REPOSITORY, &nobody, false, &[]),
    ] {
        let allowed = format!("{repositories:?}, {reader:?}");
        let owners = world
            .owners(repositories, reader, "src/checkout/cart.ts", None)
            .await;
        assert_eq!(owners.is_some(), is_named, "{allowed}");
        assert_eq!(world.gitlab.asked(), asked, "{allowed}");
    }

    // The one that is left of several is not where every file comes from: only the project's
    // only one is.
    let elsewhere = || {
        let shop = only(world.shop);
        world.owners(shop, &everybody, "src/search/index.ts", None)
    };
    assert_eq!(elsewhere().await, None);
    sqlx::query(r#"DELETE FROM "CodeRepository" WHERE "_id" = $1"#)
        .bind(world.billing)
        .execute(&world.pool)
        .await?;
    assert!(elsewhere().await.is_some());
    Ok(())
}

#[tokio::test]
async fn a_host_that_does_not_answer_is_waited_for_no_longer_than_asked() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.gitlab.is_silent.store(true, Ordering::SeqCst);
    let started = Instant::now();
    let ask = OwnersAsk {
        project_id: world.project_id,
        paths: &["src/checkout/cart.ts".to_string()],
        service_name: None,
        props: &InteractionProps::root(),
        within: Duration::from_millis(300),
    };
    let owners = owners_of_files(&world.readers(EVERY_CODE_REPOSITORY), ask).await;
    assert_eq!(owners, None);
    assert!(started.elapsed() < EXPLANATION_WAITS, "it went on waiting");
    Ok(())
}

#[test]
fn a_path_is_the_file_of_the_repository_that_ends_with_it() {
    let own = |paths: &[&str]| -> Vec<String> { paths.iter().map(ToString::to_string).collect() };
    let tree = own(&[
        "packages/checkout/src/cart.ts",
        "packages/checkout/src/index.ts",
        "packages/billing/src/index.ts",
        "packages/billing/src/charge.ts",
        "src/index.ts",
    ]);
    for (paths, files) in [
        // `index.ts` alone is the name of three.
        (
            &["src/cart.ts", "charge.ts", "index.ts"][..],
            &[
                "packages/checkout/src/cart.ts",
                "packages/billing/src/charge.ts",
            ][..],
        ),
        (&["src/index.ts"], &["src/index.ts"]),
        (
            &["app/src/index.ts"],
            &[
                "packages/checkout/src/index.ts",
                "packages/billing/src/index.ts",
                "src/index.ts",
            ],
        ),
        (&["dist/main.js", "index.ts"], &["dist/main.js", "index.ts"]),
    ] {
        assert_eq!(files_of_paths(&own(paths), &tree), files, "{paths:?}");
    }
    assert_eq!(files_of_paths(&own(&["a.ts"]), &[]), ["a.ts"]);
}
