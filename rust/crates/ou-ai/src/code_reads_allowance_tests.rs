//! The code tools of a run whose AI rules name repositories (#17975): those alone are listed,
//! searched and read. Another one is not named, and its files are not asked for.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY, NO_CODE_REPOSITORY};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::agentic::{ObservabilityToolExecutor, ToolExecutionOutcome};
use crate::change_code::{ChangeCodeFields, ChangeCodeLookup, OpenedChangeRepository};
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_host_commits::CodeHostCommits;
use crate::code_task::RepositoryReaders;
use crate::shared_tool_reads::{install_shared_tool_reader, SharedRead, SharedToolReader};
use crate::toolbox::{PgClickHouseToolExecutor, ToolCallerContext};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The projects on GitLab, each with its one file.
const FILES: [(&str, &str); 3] = [
    ("101", "src/shop/cart.ts"),
    ("102", "src/billing/charge.ts"),
    ("103", "src/website/home.ts"),
];

/// GitLab, keeping which of its projects it was asked about.
#[derive(Debug, Default)]
struct GitLab {
    asked: Mutex<Vec<String>>,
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
        let of_project = request.url.split("/projects/").nth(1).unwrap_or_default();
        let project = of_project.split('/').next().unwrap_or_default();
        self.asked.lock().push(project.to_string());
        let file = FILES.iter().find(|(id, _)| *id == project);
        let (status, body) = match file {
            Some((_, path)) if of_project.contains("/repository/tree") => {
                (200, json!([{ "path": path, "type": "blob" }]))
            }
            Some((_, path)) if of_project.contains("/repository/files/") => {
                let content = format!("// {path}\nexport const total = 1;\n");
                let encoded = base64::engine::general_purpose::STANDARD.encode(content);
                (
                    200,
                    json!({
                        "encoding": "base64",
                        "content": encoded,
                        "blob_id": "1".repeat(40),
                        "last_commit_id": "2".repeat(40),
                    }),
                )
            }
            _ => (404, json!({ "message": "404 Not Found" })),
        };
        Ok(CodeHostHttpResponse::new(
            status,
            body.to_string(),
            BTreeMap::new(),
        ))
    }
}

/// A project whose code is in three repositories on GitLab, and in one on a plain Git server,
/// whose files OneUptime does not read.
struct World {
    _database: TestPgDatabase,
    pool: PgPool,
    db: Arc<PgService>,
    gitlab: Arc<GitLab>,
    project_id: Uuid,
    shop: Uuid,
    billing: Uuid,
    website: Uuid,
    scripts: Uuid,
}

impl World {
    /// The world, or none where the test has no PostgreSQL.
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
        let repository = |name: &'static str, gitlab_project: Option<&'static str>| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, Uuid>(
                    r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug,
                           "repositoryHostedAt", "organizationName", "repositoryName",
                           "mainBranchName", "codeRepositoryConnectionId", "gitLabProjectId")
                       VALUES (1, $1, $2, $2, $3, 'acme', $2, 'main', $4, $5) RETURNING "_id""#,
                )
                .bind(project_id)
                .bind(name)
                .bind(gitlab_project.map_or("Git", |_| "GitLab"))
                .bind(gitlab_project.map(|_| connection_id))
                .bind(gitlab_project)
                .fetch_one(&pool)
                .await
            }
        };
        Ok(Some(Self {
            shop: repository("shop", Some("101")).await?,
            billing: repository("billing", Some("102")).await?,
            website: repository("website", Some("103")).await?,
            scripts: repository("scripts", None).await?,
            _database: database,
            pool,
            db,
            gitlab: Arc::default(),
            project_id,
        }))
    }

    fn code_hosts(&self) -> CodeHosts {
        CodeHosts::new(Arc::clone(&self.db), self.gitlab.clone())
    }

    /// The tools of a run whose AI rules allow `repositories`.
    fn tools(&self, repositories: CodeRepositoryAllowance) -> PgClickHouseToolExecutor {
        let readers =
            RepositoryReaders::new(Arc::clone(&self.db)).with_code_hosts(self.code_hosts());
        let caller = ToolCallerContext {
            project_id: self.project_id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        };
        PgClickHouseToolExecutor::new(self.pool.clone(), None, caller)
            .with_code_readers(Arc::new(readers))
            .with_code_repositories(repositories)
    }

    /// What `tool` answers, or the error it throws.
    async fn ask(&self, tools: &PgClickHouseToolExecutor, tool: &str, arguments: Value) -> String {
        let arguments = arguments.as_object().cloned().unwrap_or_default();
        tools
            .execute_observability_tool(&self.project_id.to_string(), tool, &arguments)
            .await
            .map_or_else(|error| error, |answer| answer.text)
    }

    /// What `list_code_repositories` answers a run whose AI rules allow `repositories`.
    async fn listed(&self, repositories: CodeRepositoryAllowance, arguments: Value) -> String {
        let tools = self.tools(repositories);
        self.ask(&tools, "list_code_repositories", arguments).await
    }

    /// An exception thrown in `file`.
    async fn exception_in(&self, file: &str) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "TelemetryException" (version, "projectId", "primaryEntityId",
                   "exceptionType", message, "stackTrace", fingerprint, "occuranceCount",
                   "firstSeenAt", "lastSeenAt")
               VALUES (1, $1, $2, 'Error', 'boom', $3, $4, 1, now(), now()) RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(Uuid::new_v4())
        .bind(format!("Error: boom\n    at add (/app/{file}:2:9)"))
        .bind(Uuid::new_v4().to_string())
        .fetch_one(&self.pool)
        .await?)
    }
}

/// Rules that name `repositories`.
fn only(repositories: &[Uuid]) -> CodeRepositoryAllowance {
    CodeRepositoryAllowance {
        is_every_repository: false,
        repository_ids: repositories.iter().map(ToString::to_string).collect(),
    }
}

/// The names in the rows of an answer, in order.
fn names(told: &str) -> Vec<&str> {
    told.lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|row| {
            row.split(" | ")
                .find_map(|field| field.strip_prefix("name="))
        })
        .collect()
}

/// The repositories whose code the other tools open, each with the id they take. One whose files
/// are never read is no row, which they would refuse, and is said to be there.
#[tokio::test]
async fn a_run_lists_the_repositories_its_rules_name_and_says_which_it_cannot_read() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let unread = "\n\nscripts (acme/scripts) is a plain Git repository: OneUptime reads its branches, not its files, so search_code and read_code_file cannot open it.";
    for (allowed, arguments, listed, names_the_unread) in [
        (
            EVERY_CODE_REPOSITORY,
            json!({}),
            &["billing", "shop", "website"][..],
            true,
        ),
        (
            EVERY_CODE_REPOSITORY,
            json!({ "limit": 1, "skip": 1 }),
            &["shop"],
            true,
        ),
        (
            only(&[world.scripts, world.shop]),
            json!({}),
            &["shop"],
            true,
        ),
        (only(&[world.billing]), json!({}), &["billing"], false),
        (NO_CODE_REPOSITORY, json!({}), &[], false),
    ] {
        let told = world.listed(allowed.clone(), arguments.clone()).await;
        assert_eq!(names(&told), listed, "{allowed:?}, {arguments}: {told}");
        assert_eq!(told.contains(unread), names_the_unread, "{told}");
    }

    let all = world.listed(EVERY_CODE_REPOSITORY, json!({})).await;
    let first = format!(
        "- repositoryId={} | name=billing | repository=acme/billing | branch=main\n",
        world.billing
    );
    assert!(all.starts_with(&first), "{all}");
    let second = json!({ "limit": 1, "skip": 1 });
    let second = world.listed(EVERY_CODE_REPOSITORY, second).await;
    assert!(
        second.starts_with("Showing rows 2\u{2013}2 of 3 total. Pass skip to page further.\n"),
        "{second}"
    );
    let none = world.listed(only(&[world.scripts]), json!({})).await;
    assert!(
        none.starts_with(
            "(no code repository in this project whose source OneUptime can read — GitHub,"
        ),
        "{none}"
    );
    Ok(())
}

#[tokio::test]
async fn a_run_searches_and_reads_the_repositories_its_rules_name() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);

    // The only one allowed is meant when none is named.
    let tools = world.tools(only(&[world.billing]));
    let found = world
        .ask(&tools, "search_code", json!({ "query": "src" }))
        .await;
    assert_eq!(found, "- src/billing/charge.ts");
    let read = world
        .ask(
            &tools,
            "read_code_file",
            json!({ "filePath": "src/billing/charge.ts" }),
        )
        .await;
    assert!(read.contains("repository: acme/billing@main"), "{read}");
    assert!(read.contains("export const total = 1;"), "{read}");
    assert_eq!(world.gitlab.asked(), ["102"]);

    // One that is left out is answered as one the project does not have, also the one whose
    // files are never read: nothing tells that it is there, and its host is not asked.
    for (left_out, name) in [(world.shop, "shop"), (world.scripts, "scripts")] {
        let unknown = format!("No readable repository with id {left_out} in this project. Call list_code_repositories to see which repositories are connected.");
        for (tool, mut arguments) in [
            ("search_code", json!({ "query": "src" })),
            ("read_code_file", json!({ "filePath": "src/shop/cart.ts" })),
        ] {
            arguments["repositoryId"] = json!(left_out.to_string());
            let answer = world.ask(&tools, tool, arguments).await;
            assert_eq!(answer, unknown, "{tool} of {name}");
        }
    }
    assert!(world.gitlab.asked().is_empty());

    // Asked which of several, it names those it may read.
    let tools = world.tools(only(&[world.billing, world.shop, world.scripts]));
    let several = world
        .ask(&tools, "search_code", json!({ "query": "src" }))
        .await;
    assert!(
        several.starts_with("This project has several repositories, so repositoryId is required."),
        "{several}"
    );
    for (name, is_named) in [("billing", true), ("shop", true), ("website", false)] {
        assert_eq!(several.contains(name), is_named, "{name}: {several}");
    }
    let every = world.tools(EVERY_CODE_REPOSITORY);
    let several = world
        .ask(&every, "search_code", json!({ "query": "src" }))
        .await;
    assert!(several.contains("website (repositoryId="), "{several}");

    // None allowed is a project without code.
    let none = world.tools(NO_CODE_REPOSITORY);
    let nothing = world
        .ask(&none, "search_code", json!({ "query": "src" }))
        .await;
    assert!(
        nothing.starts_with("This project has no connected code repository whose source OneUptime can read. Connect one in Code:"),
        "{nothing}"
    );
    assert!(!nothing.contains("scripts"), "{nothing}");
    assert!(world.gitlab.asked().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_exceptions_code_is_looked_for_in_the_repositories_the_rules_name() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let exception = world.exception_in("src/shop/cart.ts").await?;
    let asked = json!({ "exceptionId": exception.to_string() });

    let every = world.tools(EVERY_CODE_REPOSITORY);
    let found = world
        .ask(&every, "find_code_for_exception", asked.clone())
        .await;
    assert!(found.contains("resolvedRepository: acme/shop"), "{found}");
    assert_eq!(world.gitlab.asked(), ["101", "102", "103"]);

    // Left out, it is not found, and its files are not read.
    let others = world.tools(only(&[world.billing, world.website]));
    let found = world
        .ask(&others, "find_code_for_exception", asked.clone())
        .await;
    assert!(found.contains("resolvedRepository: none"), "{found}");
    assert!(!found.contains("acme/shop"), "{found}");
    assert_eq!(world.gitlab.asked(), ["102", "103"]);

    let two = world.tools(only(&[world.shop, world.website]));
    let found = world
        .ask(&two, "find_code_for_exception", asked.clone())
        .await;
    assert!(found.contains("resolvedRepository: acme/shop"), "{found}");
    assert!(
        found.contains(&format!("repositoryId: {}", world.shop)),
        "{found}"
    );
    assert_eq!(world.gitlab.asked(), ["101", "103"]);

    let none = world.tools(NO_CODE_REPOSITORY);
    let found = world.ask(&none, "find_code_for_exception", asked).await;
    assert!(found.contains("resolvedRepository: none"), "{found}");
    assert!(world.gitlab.asked().is_empty());
    Ok(())
}

#[tokio::test]
async fn the_commits_of_a_change_are_read_from_a_repository_the_rules_name() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let commits = CodeHostCommits::new(Arc::clone(&world.db)).with_code_hosts(world.code_hosts());
    let props = InteractionProps::root();
    let commit = Some("3".repeat(40));
    // The repository a change names itself, and the one that has its service's name.
    let by_address = ChangeCodeFields {
        commit_sha: commit.clone(),
        repository_url: Some("https://gitlab.example.com/acme/billing".to_string()),
        environment: None,
    };
    let by_service = ChangeCodeFields {
        commit_sha: commit,
        ..ChangeCodeFields::default()
    };
    for (allowed, is_opened) in [
        (EVERY_CODE_REPOSITORY, true),
        (only(&[world.shop, world.billing]), true),
        (only(&[world.shop]), false),
        (NO_CODE_REPOSITORY, false),
    ] {
        let commits = commits.held_to(allowed.clone());
        let lookup = ChangeCodeLookup {
            db: &world.db,
            commits: &commits,
            project_id: world.project_id,
            props: &props,
        };
        for (change, service) in [(&by_address, None), (&by_service, Some("Billing"))] {
            match lookup.open(change, service).await? {
                OpenedChangeRepository::Opened(reader) => {
                    assert!(is_opened, "{allowed:?}: {reader:?}");
                    assert!(format!("{reader:?}").contains("billing"), "{reader:?}");
                }
                OpenedChangeRepository::Note(note) => {
                    assert!(!is_opened, "{allowed:?}: {note}");
                    assert_eq!(note, "No repository connected to OneUptime that you may read matches this change, so the commits it shipped are not listed.");
                }
            }
        }
    }
    Ok(())
}

/// Answers a shared read with which of these repositories a change's commits are read from.
#[derive(Debug)]
struct NamesWhatItMayRead([Uuid; 2]);

#[async_trait]
impl SharedToolReader for NamesWhatItMayRead {
    async fn read(&self, read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String> {
        let commits = read.code_commits.ok_or("no commits to read")?;
        Ok(ToolExecutionOutcome {
            success: true,
            text: format!(
                "{:?}",
                self.0.map(|repository| commits.may_read(repository))
            ),
            row_count: None,
            error_message: None,
            details: None,
        })
    }
}

#[tokio::test]
async fn the_details_of_a_change_are_read_with_the_commits_the_rules_allow() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    install_shared_tool_reader(Arc::new(NamesWhatItMayRead([world.shop, world.billing])));
    let commits = Arc::new(CodeHostCommits::new(Arc::clone(&world.db)));
    for (allowed, read) in [
        (EVERY_CODE_REPOSITORY, "[true, true]"),
        (only(&[world.shop]), "[true, false]"),
        (NO_CODE_REPOSITORY, "[false, false]"),
    ] {
        let tools = world.tools(allowed).with_code_commits(Arc::clone(&commits));
        assert_eq!(
            world.ask(&tools, "get_change_details", json!({})).await,
            read
        );
    }
    Ok(())
}
