//! Rules that run in real time: what waits to be judged by them, and what they found.

use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Why events are not stored that the rules could not be told of.
pub const NOT_TOLD: &str = "the project's rules that run in real time could not be told of them";

/// What selects every event.
pub const EVERY_EVENT: &str = "'productName|exists': true";

/// A rule of `project` that runs in real time and opens a case once `threshold` events of its
/// five minutes have `selection`.
pub async fn add_rule(
    pool: &PgPool,
    project: Uuid,
    selection: &str,
    threshold: i32,
) -> TestResult<Uuid> {
    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
               "evaluationIntervalInMinutes", "matchCountThreshold", "shouldCreateAlert",
               "shouldCreateIncident", "shouldWriteDetectionFinding", "shouldCreateCase",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'As it arrives', $3, true, true, 5, $4, false, false, false, true,
                     'System', NOW(), NOW())"#,
    )
    .bind(rule)
    .bind(project)
    .bind(format!(
        "title: As it arrives\nlevel: high\ndetection:\n  s: {{{selection}}}\n  condition: s"
    ))
    .bind(threshold)
    .execute(pool)
    .await?;
    Ok(rule)
}

/// From now on PostgreSQL queues no events for the rules.
pub async fn close_queue(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "closed"
           CHECK ("payload"->>'jobName' <> 'DetectionRules:EvaluateRealTime') NOT VALID"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn open_queue(pool: &PgPool) -> TestResult {
    sqlx::query(r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "closed""#)
        .execute(pool)
        .await?;
    Ok(())
}

/// The ids of the events that wait to be judged, sorted.
pub async fn waiting(pool: &PgPool) -> TestResult<Vec<String>> {
    let mut ids: Vec<String> = sqlx::query_scalar(
        r#"SELECT event->>'id'
           FROM "ou_jobs", jsonb_array_elements("payload"->'data'->'events') AS event
           WHERE "payload"->>'jobName' = 'DetectionRules:EvaluateRealTime'
             AND "status" = 'queued'"#,
    )
    .fetch_all(pool)
    .await?;
    ids.sort();
    Ok(ids)
}

/// The ids of the events of `project` that are stored, sorted.
pub async fn stored(clickhouse: &ClickHouseClient, project: Uuid) -> TestResult<Vec<String>> {
    let mut statement = Statement::from_sql("SELECT _id FROM ");
    statement.push_identifier(clickhouse.database());
    statement.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    statement.push_param(ChParamType::String, project.to_string());
    let rows = clickhouse
        .query_statement_json_values(&statement, &QuerySettings::background())
        .await?;
    let ids = rows.iter().filter_map(|row| row["_id"].as_str());
    let mut ids: Vec<String> = ids.map(str::to_string).collect();
    ids.sort();
    Ok(ids)
}

/// Why the last run of `rule` failed; none when it did not.
pub async fn last_error(pool: &PgPool, rule: Uuid) -> TestResult<Option<String>> {
    let read = sqlx::query_scalar(r#"SELECT "lastError" FROM "DetectionRule" WHERE "_id" = $1"#);
    Ok(read.bind(rule).fetch_one(pool).await?)
}

/// Gives a table another name, so that nobody can read or write it, or its own again.
pub async fn rename(pool: &PgPool, from: &str, to: &str) -> TestResult {
    let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

/// What `rule` found: how often it fired for each case, and about how many events.
pub async fn fired(pool: &PgPool, rule: Uuid) -> TestResult<Vec<(i32, i32)>> {
    Ok(sqlx::query_as(
        r#"SELECT "fireCount", "eventCount" FROM "SecurityDetection"
           WHERE "detectionRuleId" = $1"#,
    )
    .bind(rule)
    .fetch_all(pool)
    .await?)
}
