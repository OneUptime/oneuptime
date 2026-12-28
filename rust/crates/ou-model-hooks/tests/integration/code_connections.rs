//! What deleting a repository does to the connections a project reaches its Git servers with
//! (#18844).

use super::support::{TestResult, World};
use ou_wire::LIMIT_MAX;
use serde_json::json;
use uuid::Uuid;

const CONNECTION: &str = "CodeRepositoryConnection";
const REPOSITORY: &str = "CodeRepository";

/// A connection to the server at `host_url`, with a token.
async fn add_connection(world: &World, provider: &str, host_url: &str) -> TestResult<Uuid> {
    let token = ["token", "of", host_url].join("-");
    let connection = json!({
        "provider": provider,
        "hostUrl": host_url,
        "credentials": token,
    });
    world.insert(CONNECTION, connection).await
}

/// A repository reached with `connection`.
async fn add_repository(world: &World, name: &str, connection: Uuid) -> TestResult<Uuid> {
    let repository = json!({
        "name": name,
        "slug": name,
        "repositoryHostedAt": "GitLab",
        "organizationName": "acme",
        "repositoryName": name,
        "codeRepositoryConnectionId": connection,
    });
    world.insert(REPOSITORY, repository).await
}

/// Whether the connection `id` is still there.
async fn is_kept(world: &World, id: Uuid) -> TestResult<bool> {
    let found = sqlx::query_scalar(
        r#"SELECT count(*) = 1 FROM "CodeRepositoryConnection" WHERE "_id" = $1"#,
    )
    .bind(id);
    Ok(found.fetch_one(&world.pool).await?)
}

/// However many repositories a project has, the connection its oldest one uses is found used.
#[tokio::test]
async fn a_deleted_repository_takes_no_connection_with_it_that_another_repository_uses(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let owner = world.as_owner();
    let old_server = add_connection(&world, "Git", "https://git.example.com").await?;
    let group = add_connection(&world, "GitLab", "https://gitlab.example.com").await?;
    let old = add_repository(&world, "old", old_server).await?;
    let newer = add_repository(&world, "newer", group).await?;
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "createdAt" = NOW() - interval '3 years' WHERE "_id" = $1"#,
    )
    .bind(old)
    .execute(&world.pool)
    .await?;
    // More newer repositories than any one read takes.
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("version", "projectId", "name", "slug",
                "repositoryHostedAt", "organizationName", "repositoryName",
                "codeRepositoryConnectionId")
            SELECT 1, $1, 'app-' || n, 'app-' || n, 'GitLab', 'acme', 'app-' || n, $2
            FROM generate_series(1, $3) n"#,
    )
    .bind(world.project)
    .bind(group)
    .bind(i64::from(LIMIT_MAX) + 1)
    .execute(&world.pool)
    .await?;
    let connection = world.row(CONNECTION, old_server).await?;
    let repository = world.row(REPOSITORY, old).await?;
    assert!(connection["credentials"].is_string());

    assert_eq!(world.delete(REPOSITORY, &[newer], &owner).await?, 1);
    assert_eq!(world.row(CONNECTION, old_server).await?, connection);
    assert_eq!(world.row(REPOSITORY, old).await?, repository);
    assert!(is_kept(&world, group).await?);

    // A connection goes with the last repository that uses it.
    assert_eq!(world.delete(REPOSITORY, &[old], &owner).await?, 1);
    assert!(!is_kept(&world, old_server).await?);
    assert!(is_kept(&world, group).await?);
    Ok(())
}
