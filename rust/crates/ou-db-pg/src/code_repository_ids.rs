//! Server-only persistence helpers for `CodeRepository.codeHostRepositoryId`.
//!
//! `codeHostRepositoryId` is a server-internal column (not part of the public
//! schema IR), so callers without a direct `sqlx` dependency read and write it
//! through these helpers on `PgService::primary_pool()`.

use std::collections::HashMap;

use sqlx::PgPool;
use uuid::Uuid;

/// Persists the remote host's immutable repository identifier on `CodeRepository`.
pub async fn set(
    pool: &PgPool,
    project_id: Option<Uuid>,
    id: Uuid,
    external_id: &str,
) -> Result<(), sqlx::Error> {
    let updated = sqlx::query(
        r#"UPDATE "CodeRepository"
           SET "codeHostRepositoryId" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(external_id)
    .execute(pool)
    .await?;
    if let (true, Some(service), Some(project_id)) = (
        updated.rows_affected() > 0,
        crate::server_service(),
        project_id,
    ) {
        service
            .announce_bookkeeping(
                "CodeRepository",
                project_id,
                &[id],
                &["codeHostRepositoryId"],
            )
            .await;
    }
    Ok(())
}

/// Reads all non-empty `codeHostRepositoryId` values for live `CodeRepository` rows in `project_id`.
pub async fn by_project(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashMap<Uuid, String>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (Uuid, Option<String>)>(
        r#"SELECT "_id", "codeHostRepositoryId"
           FROM "CodeRepository"
           WHERE "projectId" = $1
             AND "codeHostRepositoryId" IS NOT NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut out = HashMap::with_capacity(rows.len());
    for (id, ext_id) in rows {
        if let Some(ext_id) = ext_id.filter(|value| !value.trim().is_empty()) {
            out.insert(id, ext_id);
        }
    }
    Ok(out)
}
