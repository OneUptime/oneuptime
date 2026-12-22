//! `ShownImages:RecordMissedDuringUpgrade` (Node's `ShownImagesMissedDuringUpgrade`, #11554),
//! run as the worker runs it, on PostgreSQL: a day after its first run, the images shown by
//! every record saved since `SAVED_SINCE` are recorded in `ShownImage`, each table read once,
//! by the backfill's rule; then every run does nothing.

use crate::fixtures::{deps, run_job, TestResult};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::shown_images::{
    sources, table_marker, FIRST_RUN_MARKER, RECORDED_MARKER,
};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::time::Duration;
use uuid::Uuid;

const JOB: &str = "ShownImages:RecordMissedDuringUpgrade";
/// Saved while the upgrade rolled out, after `SAVED_SINCE`.
const DURING_THE_UPGRADE: &str = "2026-12-01T10:00:00Z";
/// Saved before `ShownImage` was first recorded: the backfill read it.
const BEFORE_IT: &str = "2026-11-01T10:00:00Z";

type Res<T> = Result<T, Box<dyn std::error::Error>>;

async fn project(pool: &PgPool, ai_context: &str) -> Res<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "aiContext", "version", "updatedAt")
           VALUES ($1, $2, $2, $3, 1, $4::timestamptz)"#,
    )
    .bind(id)
    .bind(format!("project-{id}"))
    .bind(ai_context)
    .bind(DURING_THE_UPGRADE)
    .execute(pool)
    .await?;
    Ok(id)
}

/// An uploaded image of `project`, opened by `token`.
async fn image(pool: &PgPool, project: Uuid, token: &str, is_deleted: bool) -> Res<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "projectId", "file", "name", "fileType", "slug",
           "imageAccessToken", "version", "deletedAt")
           VALUES ($1, $2, '\x89504e47'::bytea, 'pasted.png', 'image/png', $3, $4, 1,
           CASE WHEN $5 THEN now() END)"#,
    )
    .bind(id)
    .bind(project)
    .bind(format!("file-{id}"))
    .bind(token)
    .bind(is_deleted)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A note template of `project` whose note shows `markdown`, saved at `saved_at`.
async fn note_template(
    pool: &PgPool,
    project: Uuid,
    markdown: &str,
    saved_at: &str,
    is_deleted: bool,
) -> Res<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentNoteTemplate" ("_id", "projectId", "note", "templateName",
           "templateDescription", "version", "updatedAt", "deletedAt")
           VALUES ($1, $2, $3, 'Status update', '', 1, $4::timestamptz,
           CASE WHEN $5 THEN now() END)"#,
    )
    .bind(id)
    .bind(project)
    .bind(markdown)
    .bind(saved_at)
    .bind(is_deleted)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A team of `project` whose custom fields show `markdown`, saved during the upgrade.
async fn team(pool: &PgPool, project: Uuid, markdown: &str) -> Res<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "customFields", "version",
           "updatedAt")
           VALUES ($1, $2, 'On call', $3, jsonb_build_object('runbook', $4::text), 1,
           $5::timestamptz)"#,
    )
    .bind(id)
    .bind(project)
    .bind(format!("team-{id}"))
    .bind(markdown)
    .bind(DURING_THE_UPGRADE)
    .execute(pool)
    .await?;
    Ok(id)
}

fn showing(token: &str) -> String {
    format!("Look: ![pasted](https://oneuptime.example.com/api/file/image/access-token/{token})")
}

/// The images recorded as shown: by whom, in which table.
async fn shown(pool: &PgPool) -> Res<BTreeSet<(Uuid, String, Uuid)>> {
    let rows: Vec<(Uuid, String, Uuid)> = sqlx::query_as(
        r#"SELECT "fileId", "recordTableName", "recordId" FROM "ShownImage" WHERE "deletedAt" IS NULL"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

async fn markers(pool: &PgPool) -> Res<BTreeSet<String>> {
    let names: Vec<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "DataMigrations"
           WHERE "name" LIKE 'ShownImages:RecordMissedDuringUpgrade%' AND "deletedAt" IS NULL"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(names.into_iter().collect())
}

/// The records a server of the release before saved while the upgrade rolled out show their
/// images to the people who may read them a day after the job first ran: each image of the
/// record's own project, not deleted, that its text names, of a record not deleted, saved
/// since `SAVED_SINCE`. A run with too little time left reads nothing, and one that finds a
/// table locked leaves it for the next: neither is done. Once every table is read, a run does
/// nothing.
#[tokio::test]
async fn the_images_of_records_saved_during_the_upgrade_are_recorded_a_day_later() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let acme = project(&pool, &showing("ac0001")).await?;
    let other = project(&pool, "").await?;
    let acme_image = image(&pool, acme, "ac0001", false).await?;
    let acme_chart = image(&pool, acme, "ac0002", false).await?;
    let other_image = image(&pool, other, "0f0001", false).await?;
    let gone_image = image(&pool, acme, "ac0dead", true).await?;

    // Saved during the upgrade, showing an image of its own project: recorded.
    let note = note_template(
        &pool,
        acme,
        &format!("{} and {}", showing("ac0001"), showing("ac0002")),
        DURING_THE_UPGRADE,
        false,
    )
    .await?;
    let on_call = team(&pool, acme, &showing("ac0002")).await?;
    // Another project's image, a deleted image, a deleted record, one saved before: nothing.
    note_template(&pool, acme, &showing("0f0001"), DURING_THE_UPGRADE, false).await?;
    note_template(&pool, acme, &showing("ac0dead"), DURING_THE_UPGRADE, false).await?;
    note_template(&pool, acme, &showing("ac0001"), DURING_THE_UPGRADE, true).await?;
    note_template(&pool, acme, &showing("ac0001"), BEFORE_IT, false).await?;

    // The first run starts the day's wait, and the next within it waits too.
    for _ in 0..2 {
        run_job(&deps, JOB, JobDeadline::none()).await?;
        assert!(shown(&pool).await?.is_empty());
        assert_eq!(
            markers(&pool).await?,
            BTreeSet::from([FIRST_RUN_MARKER.to_string()])
        );
    }

    // A day later.
    sqlx::query(
        r#"UPDATE "DataMigrations" SET "executedAt" = "executedAt" - interval '25 hours'
           WHERE "name" = $1"#,
    )
    .bind(FIRST_RUN_MARKER)
    .execute(&pool)
    .await?;
    // Too little of a run left to start a table's read: nothing read, nothing done.
    run_job(
        &deps,
        JOB,
        JobDeadline::with_timeout(Duration::from_secs(30)),
    )
    .await?;
    assert!(shown(&pool).await?.is_empty());
    assert!(!markers(&pool).await?.contains(RECORDED_MARKER));

    // A table a migration is changing is left for the next run, and the others go on.
    let mut migration = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "Team" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *migration)
        .await?;
    run_job(&deps, JOB, JobDeadline::none()).await?;
    migration.rollback().await?;
    let read = markers(&pool).await?;
    assert!(
        read.contains(&table_marker("IncidentNoteTemplate")),
        "{read:?}"
    );
    assert!(!read.contains(&table_marker("Team")), "{read:?}");
    assert!(!read.contains(RECORDED_MARKER), "{read:?}");
    assert!(!shown(&pool)
        .await?
        .iter()
        .any(|(_, _, record)| *record == on_call));

    run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(
        shown(&pool).await?,
        BTreeSet::from([
            (acme_image, "IncidentNoteTemplate".to_string(), note),
            (acme_chart, "IncidentNoteTemplate".to_string(), note),
            (acme_chart, "Team".to_string(), on_call),
            (acme_image, "Project".to_string(), acme),
        ])
    );
    assert!(!shown(&pool)
        .await?
        .iter()
        .any(|(file, ..)| *file == other_image || *file == gone_image));
    let recorded = markers(&pool).await?;
    assert!(recorded.contains(RECORDED_MARKER), "{recorded:?}");
    for source in sources() {
        assert!(
            recorded.contains(&table_marker(source.table)),
            "{}",
            source.table
        );
    }

    // Done: a run does nothing again, whatever is saved now (each write records its own).
    let later = note_template(&pool, acme, &showing("ac0001"), DURING_THE_UPGRADE, false).await?;
    run_job(&deps, JOB, JobDeadline::none()).await?;
    assert!(!shown(&pool)
        .await?
        .iter()
        .any(|(_, _, record)| *record == later));
    Ok(())
}
