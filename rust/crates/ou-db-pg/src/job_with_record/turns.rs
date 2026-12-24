//! Whose turn it is in the queue that all projects' follow-up jobs wait in
//! ([`RECORD_FOLLOW_UP_QUEUE`]): one project's after the other's, a job at a time, so that the
//! channels of an incident do not wait behind the alert storm of another project.
//!
//! A job's turn is its `priority`, of which the workers take the highest first, and of the jobs of
//! one turn the one that is due the longest. It is worked out as the job is queued, from the jobs
//! in the table that have not ended, so all servers count together.

use crate::workspace_messaging::RECORD_FOLLOW_UP_QUEUE;
use serde_json::Value;
use sqlx::PgConnection;

/// The turn of the next job of project `$1`: one after that of the last job the project has there.
/// A project that has none gets the turn that is on, which is that of the first jobs that wait, or
/// of the last one begun where that is earlier. So does a project that queued none for ten minutes,
/// whatever still waits of its own.
///
/// The project's last job is read from `idx_ou_jobs_follow_up_turns`, which is of this queue alone.
/// A turn stays far above the least number that the column holds.
const NEXT_TURN_SQL: &str = r#"SELECT GREATEST(-2000000000, LEAST(
       (SELECT CASE WHEN "created_at" > NOW() - INTERVAL '10 minutes' THEN "priority" - 1 END
        FROM "ou_jobs"
        WHERE "queue" = 'RecordCreatedFollowUp' AND "status" IN ('queued', 'running')
          AND lower("payload" #>> '{data,projectId}') = $1
        ORDER BY "id" DESC
        LIMIT 1),
       COALESCE(GREATEST(
           (SELECT MAX("priority") FROM "ou_jobs"
            WHERE "queue" = 'RecordCreatedFollowUp' AND "status" = 'queued'),
           (SELECT MIN("priority") FROM "ou_jobs"
            WHERE "queue" = 'RecordCreatedFollowUp' AND "status" = 'running')), 0)))"#;

/// The turn of the next job of `queue`, which is told `payload`, for its priority: 0 in every other
/// queue, and for a job that does not say which project it is for.
pub async fn next_turn(
    conn: &mut PgConnection,
    queue: &str,
    payload: &Value,
) -> Result<i32, sqlx::Error> {
    let project = payload.pointer("/data/projectId").and_then(Value::as_str);
    match project {
        Some(project) if queue == RECORD_FOLLOW_UP_QUEUE && !project.is_empty() => {
            sqlx::query_scalar(NEXT_TURN_SQL)
                .bind(project.to_ascii_lowercase())
                .fetch_one(conn)
                .await
        }
        _ => Ok(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_jobs::PgJobQueue;
    use ou_testkit::TestPgDatabase;

    /// Every new record asks for a turn, also while thousands of jobs wait: it reads none of them
    /// but the last of its project and the ends of the queue.
    #[tokio::test]
    async fn a_turn_is_read_from_the_indexes() -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        for fill in [
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "priority")
               SELECT 'RecordCreatedFollowUp',
                      jsonb_build_object('data', jsonb_build_object('projectId', 'p' || n % 100)),
                      CASE WHEN n <= 20000 THEN 'completed' WHEN n <= 20020 THEN 'running'
                           ELSE 'queued' END,
                      -n
               FROM generate_series(1, 25000) AS n"#,
            r#"ANALYZE "ou_jobs""#,
        ] {
            sqlx::query(fill).execute(&pool).await?;
        }
        let plan: Vec<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {NEXT_TURN_SQL}")))
                .bind("p7")
                .fetch_all(&pool)
                .await?;
        let plan = plan.join("\n");
        assert!(plan.contains("idx_ou_jobs_follow_up_turns"), "{plan}");
        assert!(!plan.contains("Seq Scan"), "{plan}");

        // The project's last job waits at -24907. The last that was begun is at -20020.
        let mut conn = pool.acquire().await?;
        let mut turns = Vec::new();
        for project in ["P7", "another"] {
            let payload = serde_json::json!({ "data": { "projectId": project } });
            turns.push(next_turn(&mut conn, RECORD_FOLLOW_UP_QUEUE, &payload).await?);
        }
        assert_eq!(turns, [-24_908, -20_020]);
        Ok(())
    }
}
