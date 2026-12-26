//! Thousands of resources of one cloud connection, for the reads that once stopped after the first
//! ten thousand (#17561).

use sqlx::PgPool;
use uuid::Uuid;

/// Adds `count` resources to a connection's account: found a day ago, and archived since as gone
/// when `archived`. The ones the connection had already come after them, as newer ones do.
pub(super) async fn add(
    pool: &PgPool,
    connection: Uuid,
    account: &str,
    count: i32,
    archived: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("projectId", "cloudConnectionId", "cloudProvider",
               "cloudAccountId", "cloudResourceKind", "name", "slug", "resourceIdentifier",
               "providerResourceId", "createdAt", "isArchived", "archivedAt", "autoArchivedAt",
               "version")
           SELECT "projectId", "_id", "provider", $2, 'resource', machine, machine, machine, machine,
                  now() - interval '1 day', $4, gone, gone, 1
           FROM "CloudConnection",
                (SELECT 'machine-' || n AS machine,
                        CASE WHEN $4 THEN now() - interval '12 hours' END AS gone
                 FROM generate_series(1, $3) AS n) AS machines
           WHERE "_id" = $1"#,
    )
    .bind(connection)
    .bind(account)
    .bind(count)
    .bind(archived)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "CloudResource" SET "updatedAt" = now()
           WHERE "cloudConnectionId" = $1 AND "name" NOT LIKE 'machine-%'"#,
    )
    .bind(connection)
    .execute(pool)
    .await?;
    Ok(())
}
