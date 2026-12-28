//! A pull request a person linked, read through its repository (Node's
//! `LinkedPullRequestReader`): GitLab's and Forgejo's through the repository's connection, one
//! the host does not have told apart, and a repository OneUptime has no reader for not followed.

use std::sync::Arc;

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{TimeZone, Utc};
use ou_code_host::connections::CONNECTION_TABLE;
use ou_code_host::github::app::GitHubApp;
use ou_code_host::hosts::http::UnguardedTransportForTests;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::linked_pull_requests::{
    LinkedPullRequestReadProblem, LinkedPullRequestReader, LinkedPullRequestState,
    LinkedPullRequestStates, LinkedPullRequestsRelay, LinkedRepository,
};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{InteractionProps, PgHookRegistry};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::connection_api::{connection, repository};
use crate::fake_git::{forgejo_token, FakeGit};
use crate::support::{table, Db, TestResult, PROJECT};

fn linked(
    id: Uuid,
    kind: CodeRepositoryType,
    (owner, name): (&str, &str),
    installation: Option<&str>,
) -> LinkedRepository {
    LinkedRepository {
        id,
        project_id: PROJECT,
        kind,
        organization_name: Some(owner.to_string()),
        repository_name: Some(name.to_string()),
        github_app_installation_id: installation.map(str::to_string),
    }
}

/// A Forgejo repository `ada/app` of `PROJECT` on `base`, its connection signing in as Ada.
async fn forgejo_repository(db: &Db, base: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
    let connection_id = connection(db, PROJECT, "Forgejo", base, true).await?;
    let credentials: Map<String, Value> = json!({
        "credentials": json!({"token": forgejo_token(), "username": "ada"}).to_string(),
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    db.service
        .update_one_by_id(
            table(CONNECTION_TABLE)?,
            connection_id,
            credentials,
            None,
            &InteractionProps::root(),
        )
        .await?;
    let id = repository(db, PROJECT, "Forgejo", Some(connection_id), None).await?;
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "organizationName" = 'ada', "repositoryName" = 'app' WHERE "_id" = $1"#,
    )
    .bind(id)
    .execute(&db.pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_linked_pull_request_is_read_through_its_repositorys_connection() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, Some("77")).await?;
    let base = FakeGit::default().serve().await?;
    let reader =
        LinkedPullRequestReader::new(db.service.clone(), Arc::new(UnguardedTransportForTests));

    let gitlab_connection = connection(&db, PROJECT, "GitLab", &base, true).await?;
    let gitlab_id = repository(&db, PROJECT, "GitLab", Some(gitlab_connection), None).await?;
    let gitlab = linked(
        gitlab_id,
        CodeRepositoryType::GitLab,
        ("acme/backend", "api"),
        None,
    );
    // Merged as a squash: the commit it landed as, and when.
    assert_eq!(
        reader.read_state(&gitlab, 7).await,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Merged,
            merge_commit_sha: Some("89abcdef0123456789abcdef0123456789abcdef".to_string()),
            merged_at: Utc.with_ymd_and_hms(2026, 12, 2, 10, 0, 0).single(),
        })
    );
    assert_eq!(
        reader.read_state(&gitlab, 8).await.map(|read| read.state),
        Ok(PullRequestState::Open)
    );
    assert_eq!(
        reader.read_state(&gitlab, 9).await,
        Err(LinkedPullRequestReadProblem::NotFound)
    );

    let forgejo_id = forgejo_repository(&db, &base).await?;
    let forgejo = linked(
        forgejo_id,
        CodeRepositoryType::Forgejo,
        ("ada", "app"),
        None,
    );
    assert_eq!(
        reader.read_state(&forgejo, 12).await.map(|read| read.state),
        Ok(PullRequestState::Open)
    );
    assert_eq!(
        reader.read_state(&forgejo, 13).await,
        Err(LinkedPullRequestReadProblem::NotFound)
    );
    Ok(())
}

#[tokio::test]
async fn a_repository_oneuptime_has_no_reader_for_is_not_followed() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, Some("77")).await?;
    let base = FakeGit::default().serve().await?;
    let reader =
        LinkedPullRequestReader::new(db.service.clone(), Arc::new(UnguardedTransportForTests));
    let not_followed = Err(LinkedPullRequestReadProblem::NotFollowed);

    // A plain Git server has no pull requests.
    let git = linked(
        Uuid::new_v4(),
        CodeRepositoryType::Git,
        ("acme", "app"),
        None,
    );
    assert_eq!(reader.read_state(&git, 1).await, not_followed);
    // A connection only a project's own Runner reaches.
    let unreachable = connection(&db, PROJECT, "GitLab", &base, false).await?;
    let behind = repository(&db, PROJECT, "GitLab", Some(unreachable), None).await?;
    let behind = linked(
        behind,
        CodeRepositoryType::GitLab,
        ("acme/backend", "api"),
        None,
    );
    assert_eq!(reader.read_state(&behind, 7).await, not_followed);
    // GitHub, on a server with no GitHub App.
    let github = linked(
        Uuid::new_v4(),
        CodeRepositoryType::GitHub,
        ("acme", "search"),
        Some("77"),
    );
    assert_eq!(reader.read_state(&github, 1).await, not_followed);
    // GitHub, connected through an installation the project is no longer bound to: GitHub is
    // never asked.
    let with_app =
        LinkedPullRequestReader::new(db.service.clone(), Arc::new(UnguardedTransportForTests))
            .with_github_app(Arc::new(
                GitHubApp::new("1", "not a key").with_api_base("http://127.0.0.1:9"),
            ));
    let moved = linked(
        Uuid::new_v4(),
        CodeRepositoryType::GitHub,
        ("acme", "search"),
        Some("78"),
    );
    assert_eq!(with_app.read_state(&moved, 1).await, not_followed);

    // The hooks' relay: a read before the server fills it fails saying so, then it reads.
    let relay = LinkedPullRequestsRelay::new();
    assert!(matches!(
        relay.read_state(&git, 1).await,
        Err(LinkedPullRequestReadProblem::ReadFailed(_))
    ));
    assert!(relay.fill(Arc::new(reader)));
    assert_eq!(relay.read_state(&git, 1).await, not_followed);
    Ok(())
}

#[tokio::test]
async fn a_github_linked_pull_request_is_read_through_the_bound_installation() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, Some("77")).await?;

    let router = Router::new()
        .route(
            "/app/installations/77/access_tokens",
            post(|| async {
                (
                    StatusCode::CREATED,
                    [("content-type", "application/json")],
                    json!({ "token": "ghs_pr_tok" }).to_string(),
                )
                    .into_response()
            }),
        )
        .route(
            "/repos/acme/search/pulls/42",
            get(|| async {
                (
                    StatusCode::OK,
                    [("content-type", "application/json")],
                    json!({
                        "state": "closed",
                        "merged": true,
                        "merge_commit_sha": "1111111111111111111111111111111111111111",
                        "merged_at": "2026-12-03T12:00:00Z",
                    })
                    .to_string(),
                )
                    .into_response()
            }),
        )
        .route(
            "/repos/acme/search/pulls/43",
            get(|| async {
                (
                    StatusCode::NOT_FOUND,
                    [("content-type", "application/json")],
                    json!({ "message": "Not Found" }).to_string(),
                )
                    .into_response()
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
        .map_err(|_| "could not make RSA key")?;
    let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "could not encode RSA key")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    let app = GitHubApp::new("10001", pem).with_api_base(format!("http://{addr}"));
    let reader =
        LinkedPullRequestReader::new(db.service.clone(), Arc::new(UnguardedTransportForTests))
            .with_github_app(Arc::new(app));

    let github = linked(
        Uuid::new_v4(),
        CodeRepositoryType::GitHub,
        ("acme", "search"),
        Some("77"),
    );
    assert_eq!(
        reader.read_state(&github, 42).await,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Merged,
            merge_commit_sha: Some("1111111111111111111111111111111111111111".to_string()),
            merged_at: Utc.with_ymd_and_hms(2026, 12, 3, 12, 0, 0).single(),
        })
    );
    assert_eq!(
        reader.read_state(&github, 43).await,
        Err(LinkedPullRequestReadProblem::NotFound)
    );
    Ok(())
}
