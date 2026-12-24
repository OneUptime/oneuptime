//! A project nobody sent a metric to loses the mark of its first ones
//! (`Repair:OwnMeasurementsAreNobodysFirstMetrics`, #17124).
//!
//! An earlier build of this server set that mark for what OneUptime measures itself too, such as
//! how long the check of a monitor took. The Welcome card then said that servers are connected.

use std::collections::HashSet;

use ou_db_pg::milestones::ActivationMilestone;
use ou_workers::ExecutorDeps;
use uuid::Uuid;

/// What the names of OneUptime's own metrics start with. The second is of the values a monitor's
/// script captures.
const OWN_NAMES: [&str; 2] = ["oneuptime.", "custom.monitor."];

/// Takes the mark from every project whose metrics are all OneUptime's own.
pub(super) async fn take_back_marks(deps: &ExecutorDeps) -> Result<(), String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("this repair requires a ClickHouse connection, which was not provided")?;
    let database = clickhouse.database();
    let mark = ActivationMilestone::FirstMetricsReceived.as_str();
    // The list of a project's metrics keeps the names of those no longer stored. A stored one may
    // still be missing there, so ClickHouse is asked about the projects whose list has only
    // OneUptime's own.
    let with_own_names: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT m."projectId" FROM "ProjectMilestone" m
           JOIN "MetricType" t ON t."projectId" = m."projectId"
           WHERE m."milestone" = $1
           GROUP BY m."projectId"
           HAVING bool_and(t."name"::text ^@ ANY($2))
           ORDER BY m."projectId""#,
    )
    .bind(mark)
    .bind(OWN_NAMES.map(str::to_string).to_vec())
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;

    let others_name = OWN_NAMES
        .map(|start| format!("NOT startsWith(name, '{start}')"))
        .join(" AND ");
    let mut taken_back = 0;
    for projects in with_own_names.chunks(super::PROJECTS_PER_STATEMENT) {
        let ids: Vec<String> = projects.iter().map(|id| format!("'{id}'")).collect();
        let sent = clickhouse
            .execute(&format!(
                "SELECT DISTINCT projectId FROM {database}.MetricItemV3 \
                 WHERE projectId IN ({}) AND {others_name} FORMAT TSV",
                ids.join(", ")
            ))
            .await
            .map_err(|error| error.to_string())?;
        let sent: HashSet<&str> = sent.lines().collect();
        let nobody_sent: Vec<Uuid> = projects
            .iter()
            .copied()
            .filter(|id| !sent.contains(id.to_string().as_str()))
            .collect();
        taken_back += sqlx::query(
            r#"DELETE FROM "ProjectMilestone" WHERE "milestone" = $1 AND "projectId" = ANY($2)"#,
        )
        .bind(mark)
        .bind(nobody_sent)
        .execute(&deps.pool)
        .await
        .map_err(|error| error.to_string())?
        .rows_affected();
    }
    tracing::info!(
        projects = taken_back,
        "Projects with no metrics but OneUptime's own no longer say that they received some."
    );
    Ok(())
}
