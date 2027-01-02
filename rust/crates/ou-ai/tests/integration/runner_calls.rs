//! An MCP server that only the project's Runner reaches, and no Runner at work: what OneUptime
//! AI's own runs leave for the Runner to send.

use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// Connects the MCP server "kagent" to `project`, behind a Runner of the project's.
pub(crate) async fn connect_behind_a_runner(
    pool: &PgPool,
    project: Uuid,
) -> Result<(), sqlx::Error> {
    let runner: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runner" (version, "projectId", name, slug, key, "isGlobalRunner",
               "canRunRunbooks")
           VALUES (1, $1, 'Edge', 'edge', 'edge-key', FALSE, TRUE) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let headers = json!({ "_oneuptimeRunnerProxy": {
        "runnerId": runner.to_string(),
        "transportMode": "PrivateHttp",
    } });
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" (version, "projectId", name, url, "authType", headers,
               "isEnabled")
           VALUES (1, $1, 'kagent', 'http://kagent.kagent.svc:8083/mcp', 'None', $2, TRUE)"#,
    )
    .bind(project)
    .bind(headers)
    .execute(pool)
    .await?;
    Ok(())
}

/// The AI run that the next call left for the Runner is kept for. The call is answered as by a
/// Runner that cannot reach the server.
pub(crate) async fn run_of_the_next_call(pool: &PgPool) -> Result<Option<Uuid>, sqlx::Error> {
    for _ in 0..600 {
        let kept_for: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"UPDATE "RunnerJob" SET status = 'Failed', "completedAt" = now(),
                      "errorMessage" = 'kagent did not answer.'
                WHERE "stepType" = 'McpProxy' AND status = 'Pending' RETURNING "aiRunId""#,
        )
        .fetch_optional(pool)
        .await?;
        if let Some(kept_for) = kept_for {
            return Ok(kept_for);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(sqlx::Error::RowNotFound)
}
