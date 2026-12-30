//! What someone said about a data alert, kept and acted on (Node's `DataAlertFeedbackRecorder.ts`
//! and `DataAlertFeedback.ts`, at `9d77202ce4e`).
//!
//! Whoever handles a data alert can say it was useful, expected (a planned backfill), or not an
//! issue at all. "Expected" and "not an issue" close the alert: there is nothing left to do. "Not
//! an issue" also retunes what raised it, so the same thing stays quiet next time. Whether the
//! likely cause was right is only kept, for the measure it feeds.
//!
//! The alert is resolved on the behalf of whoever said so, so its state change is theirs in the
//! audit log, as resolving it by hand is - not OneUptime's. The retune is OneUptime's own: a
//! threshold it works out from what people said.

use crate::data_observability::asset_facts::{data_asset_late_at, metric};
use crate::data_observability::read_scope::{db, iso, table};
use chrono::{DateTime, Utc};
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// `DataAlertFeedback.Useful`.
pub const USEFUL: &str = "Useful";
/// `DataAlertFeedback.Expected`: one planned event.
pub const EXPECTED: &str = "Expected";
/// `DataAlertFeedback.NotAnIssue`.
pub const NOT_AN_ISSUE: &str = "Not an Issue";
/// `DATA_ALERT_FEEDBACK_VALUES`.
const FEEDBACK_VALUES: [&str; 3] = [USEFUL, EXPECTED, NOT_AN_ISSUE];

/// How far one "not an issue" moves a late table's usual interval.
const LATE_FEEDBACK_INTERVAL_FACTOR: f64 = 1.5;
/// The row-count change a table tolerates before its first "not an issue", in percent.
const ROW_COUNT_TOLERANCE_START_PERCENT: i64 = 50;
/// How much each "not an issue" adds to it.
const ROW_COUNT_TOLERANCE_STEP_PERCENT: i64 = 15;
/// The most it tolerates.
const ROW_COUNT_TOLERANCE_MAX_PERCENT: i64 = 95;

/// What feedback that is none of the three answers.
pub const FEEDBACK_REFUSAL: &str = "Say the alert was useful, expected, or not an issue.";
/// What an alert no data monitor raised answers.
pub const NOT_A_DATA_ALERT: &str = "This is not a data alert.";
/// What a project without a resolved alert state answers (`getResolvedAlertState`).
pub const NO_RESOLVED_STATE: &str = "Resolved Alert State not found for this project";

/// What the alert is asked to keep.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlertFeedback {
    /// Useful, Expected or Not an Issue, when said.
    pub feedback: Option<String>,
    /// Whether the likely cause was the real one, when said.
    pub is_cause_confirmed: Option<bool>,
}

impl AlertFeedback {
    /// What a request's body says: a text `feedback`, a boolean `isCauseConfirmed`; anything else
    /// is not said.
    pub fn of_body(body: &Value) -> Self {
        Self {
            feedback: body
                .get("feedback")
                .and_then(Value::as_str)
                .map(str::to_string),
            is_cause_confirmed: body.get("isCauseConfirmed").and_then(Value::as_bool),
        }
    }
}

/// `isNoiseFeedback`: the alert was not worth raising.
pub fn is_noise_feedback(feedback: &str) -> bool {
    feedback == EXPECTED || feedback == NOT_AN_ISSUE
}

/// What "not an issue" changes for the table an alert is about (`DataAlertRetune`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retune {
    /// The table's usual interval, in seconds.
    UpdateInterval(i64),
    /// The row-count change it tolerates, in percent.
    RowCountTolerance(i64),
}

/// `planDataAlertRetune`: by what the alert measured. "Expected" changes nothing - it was one
/// planned event, and the next one like it should still be raised. A late table's usual interval
/// grows, and keeps learning from there, so the change fades if the table goes back to its old
/// rhythm; a row-count change is tolerated a step further.
pub fn plan_retune(
    feedback: &str,
    metric_name: Option<&str>,
    update_interval_in_seconds: Option<i64>,
    row_count_change_tolerance_percent: Option<i64>,
) -> Option<Retune> {
    if feedback != NOT_AN_ISSUE {
        return None;
    }
    match metric_name {
        Some(metric::OVERDUE_SECONDS) => update_interval_in_seconds
            .filter(|interval| *interval != 0)
            .map(|interval| {
                Retune::UpdateInterval(
                    (interval as f64 * LATE_FEEDBACK_INTERVAL_FACTOR).ceil() as i64
                )
            }),
        Some(metric::ROW_COUNT_CHANGE_PERCENT) => Some(Retune::RowCountTolerance(
            (row_count_change_tolerance_percent
                .filter(|tolerance| *tolerance != 0)
                .unwrap_or(ROW_COUNT_TOLERANCE_START_PERCENT)
                + ROW_COUNT_TOLERANCE_STEP_PERCENT)
                .min(ROW_COUNT_TOLERANCE_MAX_PERCENT),
        )),
        _ => None,
    }
}

/// `getDataAlertMetricName`: the metric a data monitor's steps query, the first one named.
pub fn data_alert_metric_name(monitor_steps: &Value) -> Option<String> {
    // A JSON column may keep the steps as `{ _type, value }`.
    fn unwrapped(value: &Value) -> &Value {
        value
            .get("value")
            .filter(|inner| inner.is_object())
            .unwrap_or(value)
    }
    let steps = unwrapped(monitor_steps)
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)?;
    steps
        .iter()
        .filter_map(|step| {
            unwrapped(step)
                .pointer("/metricMonitor/metricViewConfig/queryConfigs")
                .and_then(Value::as_array)
        })
        .flatten()
        .filter_map(|query| query.pointer("/metricQueryData/filterData/metricName"))
        .filter_map(Value::as_str)
        .find(|name| !name.is_empty())
        .map(str::to_string)
}

/// Keeps what `props`' person said about alert `alert_id` and acts on it (`record`): a noise
/// answer retunes the table the alert is about and resolves the alert, on their behalf.
pub async fn record_feedback(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    said: &AlertFeedback,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<(), DbError> {
    let feedback = said.feedback.as_deref();
    if feedback.is_some_and(|feedback| !FEEDBACK_VALUES.contains(&feedback)) {
        return Err(DbError::BadData(FEEDBACK_REFUSAL.to_string()));
    }
    let row: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "_id", "dataAssetId" FROM "DataAlert"
           WHERE "projectId" = $1 AND "alertId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some((data_alert_id, data_asset_id)) = row else {
        return Err(DbError::BadData(NOT_A_DATA_ALERT.to_string()));
    };
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let mut kept = Map::new();
    if let Some(feedback) = feedback {
        kept.insert("feedback".to_string(), json!(feedback));
        kept.insert("feedbackAt".to_string(), json!(iso(now)));
        if let Some(user_id) = user_id {
            kept.insert("feedbackByUserId".to_string(), json!(user_id.to_string()));
        }
    }
    if let Some(is_cause_confirmed) = said.is_cause_confirmed {
        kept.insert("isCauseConfirmed".to_string(), json!(is_cause_confirmed));
    }
    if !kept.is_empty() {
        service
            .update_columns_by_id_without_hooks(table("DataAlert")?, data_alert_id, kept)
            .await?;
    }
    let Some(feedback) = feedback.filter(|feedback| is_noise_feedback(feedback)) else {
        return Ok(());
    };
    let alert: Option<(Option<Uuid>, Option<Value>)> = sqlx::query_as(
        r#"SELECT a."currentAlertStateId", m."monitorSteps"
           FROM "Alert" a
           LEFT JOIN "Monitor" m ON m."_id" = a."monitorId"
           WHERE a."projectId" = $1 AND a."_id" = $2 AND a."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some((current_state, monitor_steps)) = alert else {
        // The alert is gone: nothing to retune by, and nothing to resolve.
        return Ok(());
    };
    if let Some(data_asset_id) = data_asset_id {
        let metric_name = monitor_steps.as_ref().and_then(data_alert_metric_name);
        retune(
            service,
            pool,
            data_asset_id,
            feedback,
            metric_name.as_deref(),
        )
        .await?;
    }
    let resolved: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
           ORDER BY {} LIMIT 1"#,
        in_list_order("AlertState")
    )))
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(resolved) = resolved else {
        return Err(DbError::BadData(NO_RESOLVED_STATE.to_string()));
    };
    if current_state == Some(resolved) {
        return Ok(());
    }
    let root_cause = format!("Marked {} in Data Observability.", feedback.to_lowercase());
    change_alert_state(
        service,
        pool,
        &AlertStateChange {
            project_id,
            alert_id,
            state: resolved,
            root_cause: &root_cause,
            created_by: user_id,
        },
        &props.on_behalf_of(),
    )
    .await
}

/// `retune`: the table's threshold, moved as "not an issue" says. A longer usual interval moves
/// when the table is late, which the Late filter and the menu's count read.
async fn retune(
    service: &PgService,
    pool: &PgPool,
    data_asset_id: Uuid,
    feedback: &str,
    metric_name: Option<&str>,
) -> Result<(), DbError> {
    type Asset = (
        Option<i32>,
        Option<i32>,
        Option<String>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
    );
    let asset: Option<Asset> = sqlx::query_as(
        r#"SELECT "updateIntervalInSeconds", "rowCountChangeTolerancePercent", "assetKind",
                  "lastCollectedAt", "lastChangedAt"
           FROM "DataAsset" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(data_asset_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let (interval, tolerance, kind, last_collected_at, last_changed_at) = asset.unwrap_or_default();
    let planned = plan_retune(
        feedback,
        metric_name,
        interval.map(i64::from),
        tolerance.map(i64::from),
    );
    let mut data = Map::new();
    match planned {
        None => return Ok(()),
        Some(Retune::UpdateInterval(interval)) => {
            data.insert("updateIntervalInSeconds".to_string(), json!(interval));
            // A table that nobody reads now is judged by the new interval once it is read.
            if last_collected_at.is_some() {
                let late_at = data_asset_late_at(
                    kind.as_deref().unwrap_or_default(),
                    last_changed_at,
                    Some(interval),
                );
                data.insert(
                    "lateAt".to_string(),
                    late_at.map_or(Value::Null, |late_at| json!(iso(late_at))),
                );
            }
        }
        Some(Retune::RowCountTolerance(tolerance)) => {
            data.insert(
                "rowCountChangeTolerancePercent".to_string(),
                json!(tolerance),
            );
        }
    }
    service
        .update_columns_by_id_without_hooks(table("DataAsset")?, data_asset_id, data)
        .await?;
    Ok(())
}

struct AlertStateChange<'a> {
    project_id: Uuid,
    alert_id: Uuid,
    state: Uuid,
    root_cause: &'a str,
    created_by: Option<Uuid>,
}

/// `AlertService.changeAlertState`: the alert moved into `state` - unless its last move already
/// put it there - with its owners told nothing, as `props` would move it.
async fn change_alert_state(
    service: &PgService,
    pool: &PgPool,
    change: &AlertStateChange<'_>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let &AlertStateChange {
        project_id,
        alert_id,
        state,
        root_cause,
        created_by,
    } = change;
    let last: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "alertStateId" FROM "AlertStateTimeline"
           WHERE "alertId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    if last.flatten() == Some(state) {
        return Ok(());
    }
    let mut data = Map::from_iter([
        ("alertId".to_string(), json!(alert_id.to_string())),
        ("alertStateId".to_string(), json!(state.to_string())),
        ("projectId".to_string(), json!(project_id.to_string())),
        ("isOwnerNotified".to_string(), json!(true)),
        ("rootCause".to_string(), json!(root_cause)),
    ]);
    if let Some(created_by) = created_by {
        data.insert("createdByUserId".to_string(), json!(created_by.to_string()));
    }
    service
        .create_with(
            table("AlertStateTimeline")?,
            CreateBy::new(data, props.clone()),
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_not_an_issue_retunes_and_by_what_the_alert_measured() {
        let overdue = Some(metric::OVERDUE_SECONDS);
        let rows = Some(metric::ROW_COUNT_CHANGE_PERCENT);
        assert_eq!(plan_retune(EXPECTED, overdue, Some(3600), None), None);
        assert_eq!(plan_retune(USEFUL, rows, None, Some(50)), None);
        assert_eq!(
            plan_retune(NOT_AN_ISSUE, overdue, Some(3601), None),
            Some(Retune::UpdateInterval(5402))
        );
        // A table whose rhythm is not known has no interval to grow.
        assert_eq!(plan_retune(NOT_AN_ISSUE, overdue, None, None), None);
        assert_eq!(plan_retune(NOT_AN_ISSUE, overdue, Some(0), None), None);
        assert_eq!(
            plan_retune(NOT_AN_ISSUE, rows, None, None),
            Some(Retune::RowCountTolerance(65))
        );
        assert_eq!(
            plan_retune(NOT_AN_ISSUE, rows, None, Some(70)),
            Some(Retune::RowCountTolerance(85))
        );
        assert_eq!(
            plan_retune(NOT_AN_ISSUE, rows, None, Some(90)),
            Some(Retune::RowCountTolerance(95))
        );
        assert_eq!(
            plan_retune(
                NOT_AN_ISSUE,
                Some("oneuptime.data.table.row_count"),
                Some(60),
                Some(10)
            ),
            None
        );
        assert_eq!(plan_retune(NOT_AN_ISSUE, None, Some(60), Some(10)), None);
    }

    #[test]
    fn expected_and_not_an_issue_are_noise() {
        assert!(is_noise_feedback(EXPECTED));
        assert!(is_noise_feedback(NOT_AN_ISSUE));
        assert!(!is_noise_feedback(USEFUL));
        assert!(!is_noise_feedback("not an issue"));
    }

    #[test]
    fn the_metric_is_the_first_a_step_queries_by_name() {
        let query =
            |name: &str| json!({ "metricQueryData": { "filterData": { "metricName": name } } });
        let steps = json!({ "monitorStepsInstanceArray": [
            { "metricMonitor": { "metricViewConfig": { "queryConfigs": [query("")] } } },
            { "metricMonitor": { "metricViewConfig": { "queryConfigs": [query(metric::OVERDUE_SECONDS), query("x")] } } },
        ] });
        assert_eq!(
            data_alert_metric_name(&steps).as_deref(),
            Some(metric::OVERDUE_SECONDS)
        );
        let wrapped = json!({ "_type": "MonitorSteps", "value": steps });
        assert_eq!(
            data_alert_metric_name(&wrapped).as_deref(),
            Some(metric::OVERDUE_SECONDS)
        );
        assert_eq!(data_alert_metric_name(&json!({})), None);
        assert_eq!(data_alert_metric_name(&Value::Null), None);
    }

    #[test]
    fn a_body_says_only_what_it_says_in_its_types() {
        assert_eq!(
            AlertFeedback::of_body(&json!({ "feedback": NOT_AN_ISSUE, "isCauseConfirmed": true })),
            AlertFeedback {
                feedback: Some(NOT_AN_ISSUE.to_string()),
                is_cause_confirmed: Some(true),
            }
        );
        assert_eq!(
            AlertFeedback::of_body(&json!({ "feedback": 1, "isCauseConfirmed": "yes" })),
            AlertFeedback::default()
        );
    }
}
