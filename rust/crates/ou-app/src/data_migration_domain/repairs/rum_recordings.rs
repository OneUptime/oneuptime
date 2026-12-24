//! When a RUM application last recorded, which an earlier build did not say.

use super::clickhouse_of;
use ou_workers::ExecutorDeps;
use serde::Deserialize;
use uuid::Uuid;

/// The most RUM applications one statement names.
const APPLICATIONS_PER_STATEMENT: usize = 1_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewestChunk {
    rum_application_id: String,
    stored_at: i64,
}

/// An earlier build did not say on a RUM application when a chunk of its recordings was stored,
/// so no metric of its replay budgets was written: it gets the time of its newest one.
pub(super) async fn say_when_applications_last_recorded(deps: &ExecutorDeps) -> Result<(), String> {
    let clickhouse = clickhouse_of(deps)?;
    let chunks: Vec<NewestChunk> = clickhouse
        .query_json_rows(&format!(
            "SELECT rumApplicationId, toUnixTimestamp(max(createdAt)) AS storedAt FROM {}.RumSessionChunkV1 GROUP BY rumApplicationId",
            clickhouse.database()
        ))
        .await
        .map_err(|error| error.to_string())?;
    let newest: Vec<(Uuid, i64)> = chunks
        .into_iter()
        .filter_map(|chunk| {
            let application = Uuid::parse_str(&chunk.rum_application_id).ok()?;
            Some((application, chunk.stored_at))
        })
        .collect();
    let mut told = 0;
    for newest in newest.chunks(APPLICATIONS_PER_STATEMENT) {
        let (applications, times): (Vec<Uuid>, Vec<i64>) = newest.iter().copied().unzip();
        told += sqlx::query(
            r#"UPDATE "RumApplication" AS application
               SET "sessionReplayLastChunkReceivedAt" = to_timestamp(newest."storedAt")
               FROM UNNEST($1::uuid[], $2::bigint[]) AS newest("id", "storedAt")
               WHERE application."_id" = newest."id"
                 AND application."sessionReplayLastChunkReceivedAt" IS NULL"#,
        )
        .bind(applications)
        .bind(times)
        .execute(&deps.pool)
        .await
        .map_err(|error| error.to_string())?
        .rows_affected();
    }
    tracing::info!(
        applications = told,
        "RUM applications that recorded say when they last did."
    );
    Ok(())
}
