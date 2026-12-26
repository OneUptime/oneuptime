//! The markers jobs keep in the `DataMigrations` table: work done once for an installation, and
//! when. The table is the data migration runner's, which reads only the names of its own
//! migrations, so a job's marker is named after the job (`CredentialsAtRest:...`).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The markers recorded, of these names: when each was first recorded (Node's `readMarkers`,
/// `PresentedKeysAtRest.getExecutedAt`).
///
/// # Errors
///
/// When the table cannot be read.
pub async fn read_markers(
    pool: &PgPool,
    names: &[String],
) -> Result<HashMap<String, DateTime<Utc>>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "name", MIN("executedAt") AS "executedAt" FROM "DataMigrations"
           WHERE "name" = ANY($1::text[]) AND "executed" = true AND "deletedAt" IS NULL
           GROUP BY "name""#,
    )
    .bind(names)
    .fetch_all(pool)
    .await?;
    let mut found = HashMap::new();
    for row in rows {
        let at: Option<DateTime<Utc>> = row.try_get("executedAt")?;
        if let Some(at) = at {
            found.insert(row.try_get("name")?, at);
        }
    }
    Ok(found)
}

/// Records a marker, as the data migration runner records a migration (`recordMarker`). Two
/// runs at once may record it twice, which reads the same: the earliest is the one read.
///
/// # Errors
///
/// When the table cannot be written.
pub async fn record_marker(
    pool: &PgPool,
    name: &str,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataMigrations"
           ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt",
               "createdByActorType")
           VALUES ($1, NOW(), NOW(), 1, $2, TRUE, $3, 'System')"#,
    )
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(at)
    .execute(pool)
    .await
    .map(|_| ())
}
