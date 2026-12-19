//! The project's code, read for an agent (`search_code`, `read_code_file`): the paths of a
//! repository's files that match, and a file's lines, numbered - here of a GitLab server of the
//! test's own, through the repository's connection - with what looks like a secret hidden, and
//! a plain Git repository said apart.

use axum::extract::RawQuery;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

use crate::harness::{mcp, seed, TestResult, PROJECT_A};

/// The connection's token, which the fake GitLab takes.
fn token() -> String {
    ["glpat", "code", "tools", "8765"].join("-")
}

/// `charge.rb`: 130 lines, a password on line 3.
fn charge_rb() -> String {
    let mut lines = vec![
        "class Charge".to_string(),
        "  # The database's password".to_string(),
        "  password = hunter2hunter2".to_string(),
    ];
    lines.extend((4..=129).map(|n| format!("  # line {n}")));
    lines.push("end".to_string());
    format!("{}\n", lines.join("\n"))
}

/// What the fake GitLab answers: the files on `main`, and their text.
async fn gitlab(uri: Uri, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    if headers
        .get("private-token")
        .and_then(|value| value.to_str().ok())
        != Some(&token())
    {
        return (StatusCode::UNAUTHORIZED, "401 Unauthorized").into_response();
    }
    let query = query.unwrap_or_default();
    let json_answer = |answer: Value| {
        (
            StatusCode::OK,
            [("content-type", "application/json")],
            answer.to_string(),
        )
            .into_response()
    };
    match uri.path() {
        "/api/v4/projects/101/repository/tree" if query.contains("ref=main") => {
            json_answer(json!([
                { "type": "tree", "path": "app" },
                { "type": "blob", "path": "app/billing/charge.rb" },
                { "type": "blob", "path": "app/billing/charge_test_fixture_with_a_long_name.rb" },
                { "type": "blob", "path": "app/models/user.rb" },
                { "type": "blob", "path": "README.md" },
            ]))
        }
        "/api/v4/projects/101/repository/files/app%2Fbilling%2Fcharge.rb"
            if query.contains("ref=main") =>
        {
            json_answer(json!({
                "encoding": "base64",
                "content": base64::engine::general_purpose::STANDARD.encode(charge_rb()),
            }))
        }
        "/api/v4/projects/101/repository/files/empty.txt" if query.contains("ref=main") => {
            json_answer(json!({ "encoding": "base64", "content": "" }))
        }
        _ => (StatusCode::NOT_FOUND, "{\"message\":\"404 Not Found\"}").into_response(),
    }
}

/// A repository of project A: on GitLab at `host_url` through a connection of its own, or a
/// plain Git one.
async fn repository(
    pool: &sqlx::PgPool,
    name: &str,
    host_url: Option<&str>,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    let Some(host_url) = host_url else {
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                   "repositoryHostedAt", "organizationName", "repositoryName", "repositoryUrl")
               VALUES ($1, 1, $2, $3, $3, 'Git', 'acme', $3, $4)"#,
        )
        .bind(id)
        .bind(Uuid::parse_str(PROJECT_A)?)
        .bind(name)
        .bind(format!("https://git.acme.test/{name}.git"))
        .execute(pool)
        .await?;
        return Ok(id);
    };
    // The credentials are kept encrypted, with the harness's secret.
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "toolbox-encryption-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    );
    let connection = Uuid::new_v4();
    let row: Map<String, Value> = json!({
        "_id": connection.to_string(),
        "projectId": PROJECT_A,
        "provider": "GitLab",
        "hostUrl": host_url,
        "accountLogin": "oneuptime-bot",
        "credentials": json!({ "token": token(), "username": "oneuptime-bot" }).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let table = ou_db_pg::metadata::find_table("CodeRepositoryConnection").ok_or("no table")?;
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId")
           VALUES ($1, 1, $2, $3, $3, 'GitLab', 'acme', $3, 'main', $4, $5, '101')"#,
    )
    .bind(id)
    .bind(Uuid::parse_str(PROJECT_A)?)
    .bind(name)
    .bind(connection)
    .bind(format!("{host_url}/acme/{name}"))
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn an_agent_finds_a_file_by_its_name_and_reads_its_lines_with_secrets_hidden() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&[]).await?);
    seed(&pool).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, Router::new().fallback(gitlab)).await;
    });
    let mcp = mcp(&pool, client, "")?;

    // No repository yet.
    let (_, none) = mcp
        .refusal(
            &mcp.keys.member_a,
            "search_code",
            json!({ "query": "charge" }),
        )
        .await?;
    assert_eq!(
        none,
        "This project has no connected code repository whose source OneUptime can read. Connect one in Code: GitHub, GitLab, Forgejo, Gitea and Azure DevOps repositories are read (another Git server's files are not)."
    );

    let checkout = repository(&pool, "checkout", Some(&host_url)).await?;

    // The paths that hold the query, the shortest first.
    let found = mcp
        .read(
            &mcp.keys.member_a,
            "search_code",
            json!({ "query": "CHARGE", "limit": 1 }),
        )
        .await?;
    assert_eq!(
        found["data"],
        json!("- app/billing/charge.rb\n\u{2026} [showing 1 of 2 matches; narrow the query to see the rest]")
    );
    assert_eq!(found["isTruncated"], json!(true));
    assert_eq!(
        found["citation"]["label"],
        json!("Code search \"CHARGE\" in acme/checkout (1 of 2)")
    );

    // The lines around one, numbered, the password hidden and said so.
    let window = mcp
        .read(
            &mcp.keys.member_a,
            "read_code_file",
            json!({ "filePath": "app/billing/charge.rb", "aroundLine": 2 }),
        )
        .await?;
    let data = window["data"].as_str().unwrap_or_default();
    assert!(
        data.starts_with(
            "file: app/billing/charge.rb\nrepository: acme/checkout@main\nshowing lines 1-62 of 130\n\n 1| class Charge\n 2|   # The database's password\n 3|   password = [redacted]\n"
        ),
        "{data}"
    );
    assert!(data.contains("\n62|   # line 62\n"), "{data}");
    assert!(!data.contains("hunter2hunter2"), "{data}");
    assert!(
        data.contains("\u{2026} [values that look like secrets or personal data are hidden from you on line 3, as "),
        "{data}"
    );
    assert_eq!(
        window["citation"]["label"],
        json!("app/billing/charge.rb:1-62 (acme/checkout)")
    );

    // A window asked for, and the most of the file one read shows.
    let tail = mcp
        .read(
            &mcp.keys.member_a,
            "read_code_file",
            json!({ "filePath": "app/billing/charge.rb", "startLine": 129, "endLine": 500, "repositoryId": checkout.to_string() }),
        )
        .await?;
    assert_eq!(
        tail["data"],
        json!("file: app/billing/charge.rb\nrepository: acme/checkout@main\nshowing lines 129-130 of 130\n\n129|   # line 129\n130| end")
    );
    let empty = mcp
        .read(
            &mcp.keys.member_a,
            "read_code_file",
            json!({ "filePath": "empty.txt" }),
        )
        .await?;
    assert_eq!(
        empty["data"],
        json!("file: empty.txt\nrepository: acme/checkout@main\n\n(this file is empty \u{2014} 0 bytes)")
    );
    let (_, missing) = mcp
        .refusal(
            &mcp.keys.member_a,
            "read_code_file",
            json!({ "filePath": "app/billing/refund.rb" }),
        )
        .await?;
    assert_eq!(
        missing,
        "No readable file at \"app/billing/refund.rb\" on branch main of acme/checkout. It may not exist, or may be a directory or a binary file. Use search_code to find the exact path."
    );

    // A plain Git repository beside it is said apart, and is not read.
    let infra = repository(&pool, "infra", None).await?;
    let still = mcp
        .read(
            &mcp.keys.member_a,
            "search_code",
            json!({ "query": "user" }),
        )
        .await?;
    assert_eq!(still["data"], json!("- app/models/user.rb"));
    let (_, plain) = mcp
        .refusal(
            &mcp.keys.member_a,
            "read_code_file",
            json!({ "filePath": "main.tf", "repositoryId": infra.to_string() }),
        )
        .await?;
    assert_eq!(
        plain,
        "OneUptime cannot read the code of this repository. infra (acme/infra) is a plain Git repository: OneUptime reads its branches, not its files, so search_code and read_code_file cannot open it. A task in Code still works in it - a Runner clones it - and AI pushes its change on a branch."
    );

    // Two repositories it reads: the agent names the one it means.
    let billing = repository(&pool, "billing", Some(&host_url)).await?;
    let (_, several) = mcp
        .refusal(
            &mcp.keys.member_a,
            "search_code",
            json!({ "query": "charge" }),
        )
        .await?;
    assert!(
        several.starts_with(
            "This project has several repositories, so repositoryId is required. Choose one of: "
        ) && several.contains(&format!("checkout (repositoryId={checkout})"))
            && several.contains(&format!("billing (repositoryId={billing})")),
        "{several}"
    );

    // Another project's caller reads none of it.
    let (_, theirs) = mcp
        .refusal(
            &mcp.keys.member_b,
            "search_code",
            json!({ "query": "charge" }),
        )
        .await?;
    assert!(
        theirs.starts_with("This project has no connected code repository"),
        "{theirs}"
    );
    Ok(())
}
