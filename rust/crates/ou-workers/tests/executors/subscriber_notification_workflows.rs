//! What a job writes of telling a status page's subscribers starts the workflows that wait for an
//! update of the record (#17122): how it ended, not that a job took it up.

use ou_db_pg::testing::ToldWorkflows;
use ou_workers::execution::JobDeadline;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::fixtures::{deps, run_job, TestResult};

/// An announcement on `page` whose subscribers are to be told, or not.
async fn announcement(
    pool: &PgPool,
    (project, page): (Uuid, Uuid),
    is_told: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageAnnouncement" ("_id", "version", "projectId", "title",
               "description", "showAnnouncementAt", "shouldStatusPageSubscribersBeNotified",
               "subscriberNotificationStatus")
           VALUES ($1, 1, $2, 'Maintenance tonight', 'From 22:00', NOW() - INTERVAL '5 minutes', $3, 'Pending')"#,
    )
    .bind(id)
    .bind(project)
    .bind(is_told)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId") VALUES ($1, $2)"#,
    )
    .bind(id)
    .bind(page)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_workflow_hears_how_telling_the_subscribers_ended() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, page) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Status', 'status')"#,
    )
    .bind(page)
    .bind(project)
    .execute(&pool)
    .await?;
    let nobody_to_tell = announcement(&pool, (project, page), true).await?;
    let turned_off = announcement(&pool, (project, page), false).await?;
    let (deps, _cache) = deps(&pool, Vec::new());
    let told = ToldWorkflows::install(&pool);

    let job = "Announcement:SendNotificationToSubscribers";
    run_job(&deps, job, JobDeadline::none()).await?;

    let mut skipped = Vec::new();
    for id in [nobody_to_tell, turned_off] {
        let why: String = sqlx::query_scalar(
            r#"SELECT "subscriberNotificationStatusMessage" FROM "StatusPageAnnouncement"
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        let written = json!({
            "subscriberNotificationStatus": "Skipped",
            "subscriberNotificationStatusMessage": why,
        });
        skipped.push((id.to_string(), written));
    }
    let mut heard = told.updated("StatusPageAnnouncement");
    // Which of the two is written first does not matter.
    heard.sort_by(|a, b| a.0.cmp(&b.0));
    skipped.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(heard, skipped);
    // Nothing is left to do, and nobody hears of it again.
    run_job(&deps, job, JobDeadline::none()).await?;
    assert_eq!(told.updated("StatusPageAnnouncement").len(), 2);
    Ok(())
}
