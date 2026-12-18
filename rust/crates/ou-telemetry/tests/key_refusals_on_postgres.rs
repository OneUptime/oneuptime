//! The refusals of known keys are added to their rows of `TelemetryIngestionKeyRefusal`, as
//! Node's `TelemetryIngestionKeyRefusalService.addRefusals` added them: one row per key, reason
//! and surface, counting each refusal, its first and its last; a queue's refusals that come back
//! after the stretch gap begin a new stretch; a key of another project, or gone, is skipped.

use chrono::{DateTime, Duration, Utc};
use ou_telemetry::ingest_refusals::TelemetryIngestRefusalReason as Reason;
use ou_telemetry::key_refusals::{KeyRefusalBatch, KeyRefusalWriter, PgKeyRefusalWriter};
use sqlx::{PgPool, Row};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn add_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p-{project_id}"))
    .execute(pool)
    .await?;
    Ok(project_id)
}

async fn add_key(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let key_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "projectId", "name", "version", "secretKey", "keyType", "isEnabled") VALUES ($1, $2, 'Key', 1, $3, 'Server', true)"#,
    )
    .bind(key_id)
    .bind(project_id)
    .bind(Uuid::new_v4().to_string())
    .execute(pool)
    .await?;
    Ok(key_id)
}

fn batch(
    project_id: Uuid,
    key_id: Uuid,
    reason: Reason,
    count: i64,
    first: DateTime<Utc>,
    last: DateTime<Utc>,
) -> KeyRefusalBatch {
    KeyRefusalBatch {
        project_id: project_id.to_string(),
        ingestion_key_id: key_id.to_string(),
        reason,
        surface: "otel-logs",
        count,
        first_refused_at: first,
        last_refused_at: last,
    }
}

async fn row_of(
    pool: &PgPool,
    key_id: Uuid,
    reason: Reason,
) -> Result<Option<(i32, DateTime<Utc>, DateTime<Utc>)>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "refusedCount", "firstRefusedAt", "lastRefusedAt" FROM "TelemetryIngestionKeyRefusal" WHERE "telemetryIngestionKeyId" = $1 AND "reason" = $2 AND "surface" = 'otel-logs'"#,
    )
    .bind(key_id)
    .bind(reason.as_str())
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok((
            row.try_get("refusedCount")?,
            row.try_get("firstRefusedAt")?,
            row.try_get("lastRefusedAt")?,
        ))
    })
    .transpose()
}

#[tokio::test]
async fn refusals_are_added_to_their_keys_rows_as_node_added_them() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = add_project(&pool).await?;
    let key_id = add_key(&pool, project_id).await?;
    let other_project = add_project(&pool).await?;
    let writer = PgKeyRefusalWriter::new(pool.clone());
    let now = Utc::now();
    let minutes = |minutes: i64| now - Duration::minutes(minutes);

    // The first write makes the row; two batches of one row are added together.
    writer
        .add_refusals(vec![
            batch(
                project_id,
                key_id,
                Reason::KeyDisabled,
                2,
                minutes(30),
                minutes(20),
            ),
            batch(
                project_id,
                key_id,
                Reason::KeyDisabled,
                3,
                minutes(25),
                minutes(10),
            ),
            // A key that is not this project's is no row.
            batch(
                other_project,
                key_id,
                Reason::KeyExpired,
                1,
                minutes(5),
                minutes(5),
            ),
            // Ids that are no UUIDs name no row either.
            KeyRefusalBatch {
                project_id: "not-a-project".to_string(),
                ..batch(
                    project_id,
                    key_id,
                    Reason::OriginNotAllowed,
                    1,
                    minutes(5),
                    minutes(5),
                )
            },
        ])
        .await?;
    let (count, first, last) = row_of(&pool, key_id, Reason::KeyDisabled)
        .await?
        .ok_or("the key's row")?;
    assert_eq!(count, 5);
    assert!((first - minutes(30)).num_milliseconds().abs() < 1);
    assert!((last - minutes(10)).num_milliseconds().abs() < 1);
    assert!(row_of(&pool, key_id, Reason::KeyExpired).await?.is_none());
    assert!(row_of(&pool, key_id, Reason::OriginNotAllowed)
        .await?
        .is_none());

    // A later write adds to it, keeping the earliest first and the latest last.
    writer
        .add_refusals(vec![batch(
            project_id,
            key_id,
            Reason::KeyDisabled,
            4,
            minutes(40),
            minutes(1),
        )])
        .await?;
    let (count, first, last) = row_of(&pool, key_id, Reason::KeyDisabled)
        .await?
        .ok_or("the key's row")?;
    assert_eq!(count, 9);
    assert!((first - minutes(40)).num_milliseconds().abs() < 1);
    assert!((last - minutes(1)).num_milliseconds().abs() < 1);

    // The queue's refusals: one stretch, then another long after it, which replaces it.
    writer
        .add_refusals(vec![batch(
            project_id,
            key_id,
            Reason::QueueFull,
            6,
            minutes(120),
            minutes(100),
        )])
        .await?;
    writer
        .add_refusals(vec![batch(
            project_id,
            key_id,
            Reason::QueueFull,
            2,
            minutes(10),
            minutes(2),
        )])
        .await?;
    let (count, first, _) = row_of(&pool, key_id, Reason::QueueFull)
        .await?
        .ok_or("the queue's row")?;
    assert_eq!(count, 2);
    assert!((first - minutes(10)).num_milliseconds().abs() < 1);

    // Within the gap, the stretch goes on.
    writer
        .add_refusals(vec![batch(
            project_id,
            key_id,
            Reason::QueueFull,
            3,
            minutes(1),
            minutes(0),
        )])
        .await?;
    let (count, first, _) = row_of(&pool, key_id, Reason::QueueFull)
        .await?
        .ok_or("the queue's row")?;
    assert_eq!(count, 5);
    assert!((first - minutes(10)).num_milliseconds().abs() < 1);
    Ok(())
}
