use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::{count_repositories_by_connection, ConnectionState, ConnectionSummary};

#[tokio::test]
async fn count_repositories_by_connection_returns_empty_and_live_counts(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let repo1 = Uuid::new_v4();
    let repo2 = Uuid::new_v4();
    let now = Utc::now();

    assert!(
        count_repositories_by_connection(&db, project_id, &HashMap::new())
            .await?
            .is_empty()
    );

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Access Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("acc-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CodeRepositoryConnection" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "provider",
               "hostUrl", "accountLogin", "credentials", "isReachableFromServer"
           ) VALUES ($1, $2, $2, 1, $3, 'GitLab', 'https://gl.example', 'bot', '{}'::jsonb, TRUE)"#,
    )
    .bind(conn_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    for (rid, name) in [(repo1, "api"), (repo2, "web")] {
        sqlx::query(
            r#"INSERT INTO "CodeRepository" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
                   "organizationName", "repositoryName", "repositoryHostedAt",
                   "codeRepositoryConnectionId"
               ) VALUES ($1, $2, $2, 1, $3, $4, $4, 'acme', $4, 'GitLab', $5)"#,
        )
        .bind(rid)
        .bind(now)
        .bind(project_id)
        .bind(name)
        .bind(conn_id)
        .execute(&pool)
        .await?;
    }

    let mut summaries = HashMap::new();
    summaries.insert(
        repo1,
        ConnectionSummary {
            connection_id: Some(conn_id),
            provider: CodeRepositoryType::GitLab,
            host_url: Some("https://gl.example".to_string()),
            host_product: None,
            account_login: Some("bot".to_string()),
            credential_hint: None,
            state: ConnectionState::Connected,
            is_reachable_from_server: true,
        },
    );

    let counts = count_repositories_by_connection(&db, project_id, &summaries).await?;
    assert_eq!(counts.get(&conn_id), Some(&2));
    Ok(())
}
