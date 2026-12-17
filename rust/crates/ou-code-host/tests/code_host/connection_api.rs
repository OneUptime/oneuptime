//! A repository's Git server reached through its connection (Node's
//! `CodeHostAccess.getConnectionApi` and `callThroughConnection`): only while the
//! connection is usable and OneUptime's server reaches it, and what the server answers
//! settled on the connection.

use std::sync::Arc;

use ou_code_host::connections::CONNECTION_TABLE;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, UnguardedTransportForTests,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{InteractionProps, PgHookRegistry};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::fake_git::{gitlab_token, FakeGit};
use crate::support::{table, Db, TestResult, OTHER_PROJECT, PROJECT};

fn row(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A connection of `project` to `host_url`, as the connect routes write one.
pub async fn connection(
    db: &Db,
    project: Uuid,
    provider: &str,
    host_url: &str,
    is_reachable_from_server: bool,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    db.service
        .create(
            table(CONNECTION_TABLE)?,
            row(json!({
                "_id": id.to_string(),
                "projectId": project.to_string(),
                "provider": provider,
                "hostUrl": host_url,
                "accountLogin": "oneuptime-bot",
                "credentials": json!({"token": gitlab_token(), "username": "oneuptime-bot"}).to_string(),
                "isReachableFromServer": is_reachable_from_server,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    Ok(id)
}

/// A repository of `project` on `hosted_at`, reached with `connection`.
pub async fn repository(
    db: &Db,
    project: Uuid,
    hosted_at: &str,
    connection: Option<Uuid>,
    repository_url: Option<&str>,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId") VALUES ($1, 1, $2, 'api', $3, $4, 'acme/backend', 'api', $5, $6, '101')"#,
    )
    .bind(id)
    .bind(project)
    .bind(format!("api-{id}"))
    .bind(hosted_at)
    .bind(connection)
    .bind(repository_url)
    .execute(&db.pool)
    .await?;
    Ok(id)
}

async fn api_of(
    db: &Db,
    repository: Uuid,
) -> Result<Option<CodeHostConnectionApi>, Box<dyn std::error::Error>> {
    Ok(CodeHostConnectionApi::for_repository(
        db.service.clone(),
        Arc::new(UnguardedTransportForTests),
        repository,
    )
    .await?)
}

#[tokio::test]
async fn a_repository_is_reached_through_its_usable_connection_and_the_answer_settled_on_it(
) -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    db.add_project(OTHER_PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    let gitlab = connection(&db, PROJECT, "GitLab", &base, true).await?;
    let repository_id = repository(&db, PROJECT, "GitLab", Some(gitlab), None).await?;

    let Some(mut api) = api_of(&db, repository_id).await? else {
        return Err("the repository's connection is usable".into());
    };
    assert_eq!(api.kind, CodeRepositoryType::GitLab);
    assert_eq!(api.gitlab_project, "101");
    assert_eq!(api.web_url, format!("{base}/acme/backend/api"));
    assert_eq!(
        api.pull_request_url(7),
        format!("{base}/acme/backend/api/-/merge_requests/7")
    );
    assert_eq!(api.account_login.as_deref(), Some("oneuptime-bot"));
    assert!(api.forgejo.is_none());
    assert!(!format!("{api:?}").contains(&gitlab_token()));

    // The merge request, opened with the connection's token.
    let opened = match &api.gitlab {
        Some(gitlab) => {
            gitlab
                .create_merge_request("101", "oneuptime/fix-12345678", "main", "Fix", "Body")
                .await
        }
        None => return Err("a GitLab repository has GitLab's API".into()),
    };
    let opened = api.settle(opened).await?;
    assert_eq!((opened.number, opened.id), (7, 5007));

    // A refused token marks the connection refused: the repository is not reached
    // through it again until the token is replaced.
    let refused: Result<(), CodeHostHttpError> = Err(CodeHostHttpError::new(
        CodeHostHttpErrorKind::Unauthorized,
        "GitLab refused the access token.",
    ));
    assert!(api.settle(refused).await.is_err());
    let stored = db.connection_row(gitlab).await?.unwrap_or_default();
    assert!(!stored["refusedAt"].is_null());
    assert!(api_of(&db, repository_id).await?.is_none());
    // An answer after one clears it.
    api.settle(Ok(())).await?;
    let stored = db.connection_row(gitlab).await?.unwrap_or_default();
    assert!(stored["refusedAt"].is_null());
    assert!(api_of(&db, repository_id).await?.is_some());

    // A Forgejo repository: its pull requests under /pulls.
    let forgejo = connection(&db, PROJECT, "Forgejo", &base, true).await?;
    let on_forgejo = repository(
        &db,
        PROJECT,
        "Forgejo",
        Some(forgejo),
        Some("https://codeberg.org/acme/api/"),
    )
    .await?;
    let api = api_of(&db, on_forgejo)
        .await?
        .ok_or("Forgejo's connection is usable")?;
    assert!(api.forgejo.is_some() && api.gitlab.is_none());
    assert_eq!(
        api.pull_request_url(12),
        "https://codeberg.org/acme/api/pulls/12"
    );

    // Never through a connection that is not usable, or one only a Runner reaches.
    let private = connection(&db, PROJECT, "GitLab", &base, false).await?;
    let elsewhere = connection(&db, OTHER_PROJECT, "GitLab", &base, true).await?;
    for (hosted_at, connection) in [
        ("GitLab", Some(private)),
        ("GitLab", Some(elsewhere)),
        ("GitLab", Some(forgejo)),
        ("GitLab", None),
        ("Git", Some(gitlab)),
        ("GitHub", Some(gitlab)),
    ] {
        let id = repository(&db, PROJECT, hosted_at, connection, None).await?;
        assert!(
            api_of(&db, id).await?.is_none(),
            "{hosted_at} {connection:?}"
        );
    }
    assert!(api_of(&db, Uuid::new_v4()).await?.is_none());
    Ok(())
}
