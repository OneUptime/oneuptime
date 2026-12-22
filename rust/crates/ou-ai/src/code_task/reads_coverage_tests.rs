use chrono::{Duration, Utc};
use uuid::Uuid;

use super::{Runs, CODE_FIX};

#[tokio::test]
async fn count_replies_counts_with_and_without_created_before_cursor(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let task_id = Uuid::new_v4();
    let reply1_id = Uuid::new_v4();
    let reply2_id = Uuid::new_v4();
    let now = Utc::now();
    let earlier = now - Duration::minutes(10);

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Reads Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("reads-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "createdAt", "updatedAt", "version", "projectId", "runType", "status")
           VALUES ($1, $2, $2, 1, $3, $4, 'Completed')"#,
    )
    .bind(task_id)
    .bind(earlier - Duration::minutes(5))
    .bind(project_id)
    .bind(CODE_FIX)
    .execute(&pool)
    .await?;

    for (rid, ts) in [(reply1_id, earlier), (reply2_id, now)] {
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "createdAt", "updatedAt", "version", "projectId", "runType", "status", "codeTaskId")
               VALUES ($1, $2, $2, 1, $3, $4, 'Completed', $5)"#,
        )
        .bind(rid)
        .bind(ts)
        .bind(project_id)
        .bind(CODE_FIX)
        .bind(task_id)
        .execute(&pool)
        .await?;
    }

    let runs = Runs {
        pool: &pool,
        project_id,
    };
    assert_eq!(runs.count_replies(task_id, None).await?, 2);
    assert_eq!(
        runs.count_replies(task_id, Some(now - Duration::minutes(5)))
            .await?,
        1
    );
    Ok(())
}
