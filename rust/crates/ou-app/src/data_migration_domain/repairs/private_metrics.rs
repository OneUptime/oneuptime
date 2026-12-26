//! The stored metrics of private incidents and alerts are brought to the form they are written in
//! (#18807): what counts and times are read by, and no owner, label, custom field, monitor or
//! objective.

use super::change_rows;
use ou_db_ch::statement::quote_clickhouse_in_list;
use ou_model_hooks::told_to_others::{MEASUREMENT_ATTRIBUTES, METRIC_ATTRIBUTES_TOLD};
use ou_workers::ExecutorDeps;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// The most records one statement names.
const RECORDS_PER_STATEMENT: i64 = 1_000;

/// Leaves of their attributes those that others may read: whose they are, and what counts and
/// times are read by.
pub(super) async fn leave_what_they_tell(deps: &ExecutorDeps) -> Result<(), String> {
    let told = quote_clickhouse_in_list(&METRIC_ATTRIBUTES_TOLD);
    let is_told =
        format!("attribute IN ({told}) OR startsWith(attribute, '{MEASUREMENT_ATTRIBUTES}')");
    let mut records = 0;
    for table in ["Incident", "Alert"] {
        let mut after = Uuid::nil();
        loop {
            let private: Vec<(Uuid, Uuid)> = sqlx::query_as(AssertSqlSafe(format!(
                r#"SELECT "_id", "projectId" FROM "{table}"
                   WHERE "isPrivate" AND "_id" > $1 ORDER BY "_id" LIMIT $2"#
            )))
            .bind(after)
            .bind(RECORDS_PER_STATEMENT)
            .fetch_all(&deps.pool)
            .await
            .map_err(|error| error.to_string())?;
            let Some((last, _)) = private.last() else {
                break;
            };
            after = *last;
            records += private.len();
            let (ids, mut projects): (Vec<String>, Vec<String>) = private
                .iter()
                .map(|(id, project)| (id.to_string(), project.to_string()))
                .unzip();
            projects.sort();
            projects.dedup();
            let change = format!(
                "UPDATE attributes = mapFilter((attribute, value) -> {is_told}, attributes), \
                 attributeKeys = arrayFilter(attribute -> {is_told}, attributeKeys) \
                 WHERE projectId IN ({}) AND primaryEntityType = '{table}' \
                 AND primaryEntityId IN ({}) \
                 AND arrayExists(attribute -> NOT ({is_told}), mapKeys(attributes))",
                quote_clickhouse_in_list(&projects),
                quote_clickhouse_in_list(&ids),
            );
            change_rows(deps, "MutableMetricItem", &change).await?;
        }
    }
    tracing::info!(
        records,
        "The metrics of private incidents and alerts say none of their fields."
    );
    Ok(())
}
