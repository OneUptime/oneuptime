//! One change and what it shipped (`get_change_details`): the change as the caller may read it,
//! and for a deploy whose commit is in a repository they may read, the commits since the
//! service's previous deploy, read from its host - here a GitLab server of the test's own,
//! through the repository's connection. A change its repository cannot be found or read for is
//! described with why its commits are not.

use axum::extract::RawQuery;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

use crate::harness::{ch_time, insert, lines, mcp, seed, TestResult, CHECKOUT, PROJECT_A};

/// The commit the change shipped, and the one its service ran before.
const HEAD: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";
const BASE: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f001234567";

/// The connection's token, which the fake GitLab takes.
fn token() -> String {
    ["glpat", "change", "details", "4321"].join("-")
}

/// What the fake GitLab answers: how `BASE` and `HEAD` compare, one way and the other.
async fn gitlab(uri: Uri, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    if headers
        .get("private-token")
        .and_then(|value| value.to_str().ok())
        != Some(&token())
    {
        return (StatusCode::UNAUTHORIZED, "401 Unauthorized").into_response();
    }
    let query = query.unwrap_or_default();
    if uri.path() != "/api/v4/projects/101/repository/compare" {
        return (StatusCode::NOT_FOUND, "{\"message\":\"404 Not Found\"}").into_response();
    }
    let answer = if query.contains(&format!("from={BASE}")) && query.contains(&format!("to={HEAD}"))
    {
        json!({
            "commits": [{
                "id": HEAD,
                "message": "Round the discount\n\nIt was off by a cent.\n\nSee merge request acme/checkout!7",
                "author_name": "Ada Lovelace",
                "authored_date": "2026-12-18T09:00:00Z",
            }],
            "diffs": [{
                "old_path": "app/discount.rb",
                "new_path": "app/discount.rb",
                "diff": "@@ -1 +1 @@\n-  total * 0.9\n+  (total * 0.9).round(2)\n",
            }],
        })
    } else {
        json!({ "commits": [], "diffs": [] })
    };
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        answer.to_string(),
    )
        .into_response()
}

/// A change event of `service`, recorded `at`.
fn change(service: &str, at: DateTime<Utc>, title: &str, attributes: Value) -> Value {
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": PROJECT_A,
        "primaryEntityId": service,
        "time": ch_time(at),
        "eventType": "deployment",
        "title": title,
        "attributes": attributes,
        "attributeKeys": attributes.as_object().map(|a| a.keys().cloned().collect::<Vec<_>>()),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    })
}

/// Project A's `checkout` repository on GitLab at `host_url`, reached with a connection of
/// its own that the server reaches.
async fn gitlab_repository(pool: &sqlx::PgPool, host_url: &str) -> TestResult {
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
               "repositoryHostedAt", "organizationName", "repositoryName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId")
           VALUES ($1, 1, $2, 'checkout', 'checkout', 'GitLab', 'acme', 'checkout', $3, $4, '101')"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::parse_str(PROJECT_A)?)
    .bind(connection)
    .bind(format!("{host_url}/acme/checkout"))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_deploy_lists_what_it_shipped_since_the_services_previous_deploy() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, Router::new().fallback(gitlab)).await;
    });
    let mcp = mcp(&pool, client.clone(), "")?;
    gitlab_repository(&pool, &host_url).await?;

    let now = DateTime::<Utc>::from_timestamp(Utc::now().timestamp(), 0).ok_or("now")?;
    let repository = format!("{host_url}/acme/checkout.git");
    let deploy = change(
        CHECKOUT,
        now - Duration::minutes(10),
        "Deploy checkout 2.3.1",
        json!({
            "service.version": "2.3.1",
            "vcs.ref.head.revision": HEAD,
            "vcs.repository.url.full": repository,
            "deployment.environment.name": "production",
        }),
    );
    let before = change(
        CHECKOUT,
        now - Duration::minutes(60),
        "Deploy checkout 2.3.0",
        json!({ "vcs.ref.head.revision": BASE, "deployment.environment.name": "production" }),
    );
    // Staging ran another commit in between: not what production ran before.
    let staging = change(
        CHECKOUT,
        now - Duration::minutes(30),
        "Deploy checkout to staging",
        json!({
            "vcs.ref.head.revision": "1111111111111111111111111111111111111111",
            "deployment.environment.name": "staging",
        }),
    );
    let no_commit = change(
        CHECKOUT,
        now - Duration::minutes(5),
        "Deploy by hand",
        json!({}),
    );
    let branch = change(
        CHECKOUT,
        now - Duration::minutes(4),
        "Deploy main",
        json!({ "commit": "main" }),
    );
    let elsewhere = change(
        CHECKOUT,
        now - Duration::minutes(3),
        "Deploy the web app",
        json!({ "vcs.ref.head.revision": HEAD, "repository.url": "https://github.com/acme/web" }),
    );
    insert(
        &client,
        "ChangeEventV1",
        &[
            deploy.clone(),
            before,
            staging,
            no_commit.clone(),
            branch.clone(),
            elsewhere.clone(),
        ],
    )
    .await?;
    let read = |change: &Value| json!({ "changeId": change["_id"] });

    let answer = mcp
        .read(&mcp.keys.member_a, "get_change_details", read(&deploy))
        .await?;
    let found = lines(&answer);
    // The change itself (its repository's address is the test server's, which the answer
    // may hide as an address).
    assert!(
        found.first().is_some_and(|line| line.starts_with(&format!(
            "kind=change | at={} | type=deployment | title=Deploy checkout 2.3.1 | service=checkout | version=2.3.1 | commit=a1b2c3d | repository=",
            crate::harness::iso(now - Duration::minutes(10))
        )) && line.ends_with(" | environment=production")),
        "{answer}"
    );
    assert_eq!(
        found[1..].to_vec(),
        vec![
            "kind=range | repository=acme/checkout | from=0f1e2d3 | commits=1 | status=ahead"
                .to_string(),
            "kind=commit | sha=a1b2c3d | author=Ada Lovelace | message=Round the discount | mergeRequests=!7"
                .to_string(),
            "kind=file | path=app/discount.rb | status=modified | changes=+1 -1".to_string(),
        ],
        "{answer}"
    );
    assert_eq!(
        answer["citation"]["label"],
        json!("Change Deploy checkout 2.3.1 (1 commit)")
    );
    assert!(
        answer["citation"]["url"]
            .as_str()
            .is_some_and(|url| url.ends_with(&format!("/service/{CHECKOUT}"))),
        "{answer}"
    );

    // Why the commits are not listed, when they are not.
    for (change, why) in [
        (
            no_commit,
            "This change names no commit, so what it shipped is not known. A pipeline can send one as `commit` (or the vcs.ref.head.revision attribute), and a service as its vcs.ref.head.revision resource attribute.",
        ),
        (
            branch,
            "The change names \"main\" as its commit, which is not a commit SHA, so its commits are not read.",
        ),
        (
            elsewhere,
            "No repository connected to OneUptime that you may read matches this change, so the commits it shipped are not listed.",
        ),
    ] {
        let answer = mcp
            .read(&mcp.keys.member_a, "get_change_details", read(&change))
            .await?;
        assert_eq!(
            lines(&answer).last().map(String::as_str),
            Some(format!("kind=note | text={why}").as_str()),
            "{answer}"
        );
    }

    // Another project's caller, and an id nobody recorded, find nothing.
    for (key, change_id) in [
        (&mcp.keys.member_b, deploy["_id"].clone()),
        (&mcp.keys.member_a, json!(Uuid::new_v4().to_string())),
    ] {
        let answer = mcp
            .read(key, "get_change_details", json!({ "changeId": change_id }))
            .await?;
        assert_eq!(answer["rowCount"], 0, "{answer}");
        assert_eq!(
            answer["data"],
            json!(format!(
                "No change with id {} was found that you may read.",
                change_id.as_str().unwrap_or_default()
            ))
        );
    }
    let (failed, answer) = mcp
        .call(
            &mcp.keys.member_a,
            "get_change_details",
            json!({ "changeId": "change-1" }),
        )
        .await?;
    assert!(failed, "{answer}");
    Ok(())
}
