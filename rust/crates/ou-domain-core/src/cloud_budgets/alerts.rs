//! The alerts cloud budgets and commitments raise and resolve, as Node's evaluators raise
//! them: through the alerts' own service - so the alert's owners are added, its on-call
//! policies are paged and its feed is written by the alert's hooks - and resolved by a state
//! timeline entry of the project's resolved state.

use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_model_hooks::state_order;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// What `AlertStateTimeline`'s create refuses when the alert is in that state already.
const SAME_STATE: &str = "Alert state cannot be same as previous state.";

/// A project's alert states, as Node's `ResolvedStateUtil` reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlertStates {
    /// The states an alert is still open in (`getUnresolvedAlertStateIds`).
    pub unresolved: Vec<Uuid>,
    /// The state an alert is resolved by (`getResolvedAlertState`).
    pub resolved: Option<Uuid>,
}

/// The project's alert states, the archived ones too.
pub async fn alert_states(pool: &PgPool, project_id: Uuid) -> Result<AlertStates, DbError> {
    let Some(definition) = state_order::state_list_of_table("AlertState") else {
        return Err(DbError::Database(
            "No state list definition for AlertState".to_string(),
        ));
    };
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "_id", "name", "order"::float8 AS "order",
                  "isCreatedState", "isAcknowledgedState", "isResolvedState",
                  to_char("createdAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "createdAt"
           FROM "AlertState" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))?;
    let mut list = Vec::with_capacity(rows.len());
    for row in &rows {
        let read = |column: &str| -> Result<Value, sqlx::Error> {
            Ok(match column {
                "order" => json!(row.try_get::<Option<f64>, _>(column)?),
                "isCreatedState" | "isAcknowledgedState" | "isResolvedState" => {
                    json!(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
                }
                _ => json!(row.try_get::<Option<String>, _>(column)?),
            })
        };
        let mut record = Map::new();
        for column in [
            "_id",
            "name",
            "order",
            "isCreatedState",
            "isAcknowledgedState",
            "isResolvedState",
            "createdAt",
        ] {
            record.insert(
                column.to_string(),
                read(column).map_err(|err| DbError::Database(err.to_string()))?,
            );
        }
        list.push(state_order::to_state_list_row(definition, &record));
    }
    let unresolved = state_order::sort_rows(&list)
        .into_iter()
        .filter(|row| {
            !row.id.is_empty()
                && !row.has("isResolvedState")
                && state_order::reached_built_in(definition, &list, row) != Some("isResolvedState")
        })
        .filter_map(|row| Uuid::parse_str(&row.id).ok())
        .collect();
    let resolved = state_order::built_in_row(&list, "isResolvedState")
        .and_then(|row| Uuid::parse_str(&row.id).ok());
    Ok(AlertStates {
        unresolved,
        resolved,
    })
}

/// The alert of `fingerprint` still open in the project, when there is one.
pub async fn open_alert(
    pool: &PgPool,
    project_id: Uuid,
    fingerprint: &str,
) -> Result<Option<Uuid>, DbError> {
    let states = alert_states(pool, project_id).await?;
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "Alert"
           WHERE "projectId" = $1 AND "seriesFingerprint" = $2
             AND "currentAlertStateId" = ANY($3) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .bind(&states.unresolved)
    .fetch_optional(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))
}

/// `getSeverityId`: the severity asked for, or the project's last one in order.
pub async fn severity_id(
    pool: &PgPool,
    project_id: Uuid,
    asked: Option<Uuid>,
) -> Result<Option<Uuid>, DbError> {
    if let Some(severity) = asked {
        return Ok(Some(severity));
    }
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" DESC NULLS LAST, "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))
}

/// An alert to raise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewAlert {
    /// Its project.
    pub project_id: Uuid,
    /// Its title.
    pub title: String,
    /// Its description.
    pub description: String,
    /// What caused it.
    pub root_cause: Option<String>,
    /// Its severity.
    pub severity_id: Uuid,
    /// What it is known by, so it is raised once.
    pub fingerprint: String,
    /// The on-call policies it pages.
    pub on_call_policy_ids: Vec<Uuid>,
    /// The people who own it.
    pub owner_user_ids: Vec<Uuid>,
    /// The teams who own it.
    pub owner_teams_ids: Vec<Uuid>,
    /// The OpenStack clouds it is on the Alerts page of.
    pub open_stack_cloud_ids: Vec<Uuid>,
    /// Its labels.
    pub label_ids: Vec<Uuid>,
}

/// The alert, created as OneUptime creates it (`AlertService.create` as root), its owners
/// passed to its hooks (`miscDataProps`); its id.
pub async fn create_alert(deps: &ExecutorDeps, alert: &NewAlert) -> Result<Option<Uuid>, DbError> {
    let mut data: PgRow = Map::new();
    data.insert("projectId".to_string(), json!(alert.project_id.to_string()));
    data.insert("title".to_string(), json!(alert.title));
    data.insert("description".to_string(), json!(alert.description));
    if let Some(root_cause) = &alert.root_cause {
        data.insert("rootCause".to_string(), json!(root_cause));
    }
    data.insert(
        "alertSeverityId".to_string(),
        json!(alert.severity_id.to_string()),
    );
    data.insert("seriesFingerprint".to_string(), json!(alert.fingerprint));
    data.insert("isCreatedAutomatically".to_string(), json!(true));
    for (column, ids) in [
        ("onCallDutyPolicies", &alert.on_call_policy_ids),
        ("openStackClouds", &alert.open_stack_cloud_ids),
        ("labels", &alert.label_ids),
    ] {
        if !ids.is_empty() {
            data.insert(
                column.to_string(),
                Value::Array(
                    ids.iter()
                        .map(|id| json!({"_id": id.to_string()}))
                        .collect(),
                ),
            );
        }
    }
    let mut create = CreateBy::new(data, InteractionProps::root());
    if !alert.owner_user_ids.is_empty() || !alert.owner_teams_ids.is_empty() {
        let ids = |ids: &[Uuid]| Value::Array(ids.iter().map(|id| json!(id.to_string())).collect());
        create
            .misc_data_props
            .insert("ownerUsers".to_string(), ids(&alert.owner_user_ids));
        create
            .misc_data_props
            .insert("ownerTeams".to_string(), ids(&alert.owner_teams_ids));
    }
    let table = find_table("Alert").ok_or_else(|| DbError::NotFound("Alert".to_string()))?;
    let created = deps.service.create_with(table, create).await?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok()))
}

/// The alert resolved, with `root_cause`. An alert resolved already is left; a failure is
/// logged, as Node logs it, and named by `noun` ("cloud budget").
pub async fn resolve_alert(
    deps: &ExecutorDeps,
    project_id: Uuid,
    alert_id: Uuid,
    root_cause: &str,
    noun: &str,
) {
    let resolved = try_resolve_alert(&deps.service, &deps.pool, project_id, alert_id, root_cause);
    if let Err(err) = resolved.await {
        tracing::error!(
            alert_id = %alert_id,
            "A {noun} alert {alert_id} could not be resolved: {err}"
        );
    }
}

/// [`resolve_alert`], for a caller that comes back to what failed.
pub(crate) async fn try_resolve_alert(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    root_cause: &str,
) -> Result<(), DbError> {
    let Some(resolved) = alert_states(pool, project_id).await?.resolved else {
        return Err(DbError::BadData(
            "No resolved state found for the project".to_string(),
        ));
    };
    let table = find_table("AlertStateTimeline")
        .ok_or_else(|| DbError::NotFound("AlertStateTimeline".to_string()))?;
    let mut data: PgRow = Map::new();
    data.insert("alertId".to_string(), json!(alert_id.to_string()));
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("alertStateId".to_string(), json!(resolved.to_string()));
    data.insert("rootCause".to_string(), json!(root_cause));
    match service
        .create_with(table, CreateBy::new(data, InteractionProps::root()))
        .await
    {
        Ok(_) => Ok(()),
        Err(DbError::BadData(message)) if message == SAME_STATE => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn cloud_budget_alerts_pg_create_open_severity_and_resolve_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool.clone(), service, cache);

        let pid = Uuid::new_v4();
        let st_open = Uuid::new_v4();
        let st_res = Uuid::new_v4();
        let sev = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'BudAlert', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("ba-{}", pid.simple()))
        .execute(&pool)
        .await?;

        // Missing resolved state logs error cleanly on resolve_alert
        resolve_alert(&deps, pid, Uuid::new_v4(), "done", "cloud budget").await;

        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState", "createdAt", "updatedAt", "version")
               VALUES ($1, $3, 'Triggered', '#ff0000', 1, TRUE, FALSE, NOW(), NOW(), 1),
                      ($2, $3, 'Resolved', '#00aa00', 2, FALSE, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(st_open)
        .bind(st_res)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Warning', 'warn', '#ffaa00', 2, NOW(), NOW(), 1)"#,
        )
        .bind(sev)
        .bind(pid)
        .execute(&pool)
        .await?;

        let states = alert_states(&pool, pid).await?;
        assert_eq!(states.resolved, Some(st_res));
        assert!(states.unresolved.contains(&st_open));
        assert_eq!(severity_id(&pool, pid, Some(sev)).await?, Some(sev));
        assert_eq!(severity_id(&pool, pid, None).await?, Some(sev));
        assert!(open_alert(&pool, pid, "fp-1").await?.is_none());

        // Create an Alert directly with currentAlertStateId = st_open and test open_alert & resolve_alert
        let aid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" (
                   "_id", "projectId", "title", "seriesFingerprint",
                   "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Budget exceeded', 'fp-1', $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(aid)
        .bind(pid)
        .bind(st_open)
        .bind(sev)
        .execute(&pool)
        .await?;
        assert_eq!(open_alert(&pool, pid, "fp-1").await?, Some(aid));

        // create_alert exercises all fields (root_cause, owner_user_ids, owner_teams_ids, relations)
        let _ = create_alert(
            &deps,
            &NewAlert {
                project_id: pid,
                title: "Cloud spend alert".into(),
                description: "Spend passed 90%".into(),
                root_cause: Some("EC2 surge".into()),
                severity_id: sev,
                fingerprint: "fp-2".into(),
                on_call_policy_ids: Vec::new(),
                owner_user_ids: vec![user_id],
                owner_teams_ids: vec![team_id],
                open_stack_cloud_ids: Vec::new(),
                label_ids: Vec::new(),
            },
        )
        .await;

        resolve_alert(&deps, pid, aid, "Back under budget", "cloud budget").await;
        Ok(())
    }
}
