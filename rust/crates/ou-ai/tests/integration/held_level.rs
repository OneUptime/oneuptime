//! A kind of fix that people hold at a level, kept as AI Insights > Autonomy keeps it.

use std::time::Duration;

use ou_cache::{CacheBackend, CacheError};
use ou_db_pg::kept_values::PgKeptValues;
use serde_json::json;
use sqlx::PgPool;

fn key_of(project: &str, repository: Option<&str>, kind: &str) -> String {
    let scope = repository.unwrap_or("project");
    format!("ai-autonomy-lane-cap-{project}:{scope}:{kind}")
}

/// Holds `kind` at `level` in the whole project, or in `repository` alone.
pub(crate) async fn hold(
    pool: &PgPool,
    project: &str,
    repository: Option<&str>,
    kind: &str,
    level: i64,
) -> Result<(), CacheError> {
    let held = json!({ "projectId": project, "taskType": kind, "maxLevel": level });
    let an_hour = Duration::from_secs(60 * 60);
    PgKeptValues::new(pool.clone())
        .set(
            &key_of(project, repository, kind),
            held.to_string(),
            an_hour,
        )
        .await
}

/// Raises `kind` back to what it earned.
pub(crate) async fn free(
    pool: &PgPool,
    project: &str,
    repository: Option<&str>,
    kind: &str,
) -> Result<(), CacheError> {
    PgKeptValues::new(pool.clone())
        .delete(&key_of(project, repository, kind))
        .await
}

/// Lets nobody read the levels, while `is_away`.
pub(crate) async fn take_away(pool: &PgPool, is_away: bool) -> Result<(), sqlx::Error> {
    let sql = if is_away {
        r#"ALTER TABLE "ou_kept_values" RENAME TO "ou_kept_values_away""#
    } else {
        r#"ALTER TABLE "ou_kept_values_away" RENAME TO "ou_kept_values""#
    };
    sqlx::query(sql).execute(pool).await?;
    Ok(())
}
