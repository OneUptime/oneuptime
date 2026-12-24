//! One-time repairs of what an earlier build of this server stored wrongly
//! (`ou_setup::data_migrations::REPAIRS`). The Node release has none of them.

use ou_domain_platform::security_event_rows::project_retention_days;
use ou_model_hooks::rum_application::{put_page_paths_right, SETTINGS_WITH_PAGE_PATHS};
use ou_workers::ExecutorDeps;
use serde_json::{Map, Value};
use sqlx::types::Json;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// The days an earlier build kept every security event sent to OneUptime, whatever its project
/// kept.
const FORMER_RETENTION_DAYS: i64 = 30;
/// The most days an event is given: ClickHouse's dates end in 2106.
const MOST_RETENTION_DAYS: i64 = 20_000;
/// The most projects one statement names.
const PROJECTS_PER_STATEMENT: usize = 1_000;
/// Those events: filed under their project's own id, which is no service's.
const FILED_UNDER_THEIR_PROJECT: &str =
    "primaryEntityType = 'Service' AND primaryEntityId = projectId";

/// Runs one repair by name, `None` for what is none of them.
pub(super) async fn run_repair(name: &str, deps: &ExecutorDeps) -> Option<Result<(), String>> {
    match name {
        "Repair:SecurityEventsKeptAsLongAsTheirProject" => {
            Some(keep_security_events_as_long_as_their_project(deps).await)
        }
        "Repair:ReplayPagePathsThatMatchNoPage" => Some(put_replay_page_paths_right(deps).await),
        _ => None,
    }
}

/// Security events an earlier build gave 30 days stay as long as their project keeps them, where
/// that is longer.
async fn keep_security_events_as_long_as_their_project(deps: &ExecutorDeps) -> Result<(), String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("this repair requires a ClickHouse connection, which was not provided")?;
    let database = clickhouse.database();
    let projects = clickhouse
        .execute(&format!(
            "SELECT DISTINCT projectId FROM {database}.SecurityEventItemV1 WHERE {FILED_UNDER_THEIR_PROJECT} FORMAT TSV"
        ))
        .await
        .map_err(|error| error.to_string())?;

    let mut kept_longer = Vec::new();
    for project in projects.lines().filter_map(|id| Uuid::parse_str(id).ok()) {
        let days = project_retention_days(&deps.pool, project).await?;
        if days > FORMER_RETENTION_DAYS {
            kept_longer.push((project, days.min(MOST_RETENTION_DAYS)));
        }
    }

    let cluster = deps
        .env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| "oneuptime".to_string());
    for projects in kept_longer.chunks(PROJECTS_PER_STATEMENT) {
        let ids: Vec<String> = projects.iter().map(|(id, _)| format!("'{id}'")).collect();
        let days: Vec<String> = projects.iter().map(|(_, days)| days.to_string()).collect();
        let (ids, days) = (ids.join(", "), days.join(", "));
        clickhouse
            .execute_on_server_with_settings(
                &format!(
                    "ALTER TABLE {database}.SecurityEventItemV1Local ON CLUSTER '{cluster}' \
                     UPDATE retentionDate = createdAt + toIntervalDay(transform(projectId, [{ids}], [{days}], {FORMER_RETENTION_DAYS})) \
                     WHERE projectId IN ({ids}) AND {FILED_UNDER_THEIR_PROJECT}"
                ),
                &[("mutations_sync", "0")],
            )
            .await
            .map_err(|error| error.to_string())?;
    }
    tracing::info!(
        projects = kept_longer.len(),
        "Security events stored with 30 days are kept as long as their projects keep them."
    );
    Ok(())
}

/// An earlier build stored the page paths of session replay's settings without a check, and one
/// without its "/" matches no page: "Never record these pages" did not keep it out. They are put
/// right once ("checkout" is "/checkout"). Where a path does not say which page was meant, the log
/// names its application.
async fn put_replay_page_paths_right(deps: &ExecutorDeps) -> Result<(), String> {
    let settings = SETTINGS_WITH_PAGE_PATHS.map(|column| format!(r#"'{column}', "{column}""#));
    let applications: Vec<(Uuid, Json<Map<String, Value>>)> =
        sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "_id", jsonb_build_object({}) FROM "RumApplication" WHERE "deletedAt" IS NULL"#,
            settings.join(", ")
        )))
        .fetch_all(&deps.pool)
        .await
        .map_err(|error| error.to_string())?;
    let mut put_right = 0;
    for (application, Json(stored)) in applications {
        let right = put_page_paths_right(&stored);
        if !right.unclear.is_empty() {
            tracing::warn!(
                rum_application = %application,
                paths = ?right.unclear,
                "Session replay settings of a RUM application name a page by a path that matches none. Correct it under Settings > Session Replay."
            );
        }
        for (column, value) in right.settings {
            // Not over what somebody saved meanwhile.
            put_right += sqlx::query(AssertSqlSafe(format!(
                r#"UPDATE "RumApplication"
                   SET "{column}" = $2, "updatedAt" = now(), "version" = "version" + 1
                   WHERE "_id" = $1 AND "{column}" = $3"#
            )))
            .bind(application)
            .bind(Json(value))
            .bind(Json(stored.get(&column)))
            .execute(&deps.pool)
            .await
            .map_err(|error| error.to_string())?
            .rows_affected();
        }
    }
    tracing::info!(
        settings = put_right,
        "Page paths of session replay that matched no page are put right."
    );
    Ok(())
}
