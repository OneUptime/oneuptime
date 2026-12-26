//! The rollout that a rollback of OneUptime AI undoes: the one a recorded change made, as long as
//! it is the last of its Deployment (Node's `ChangeRollback.resolveKubernetesTarget`).
//!
//! `kubectl rollout undo` goes back one revision from whatever runs. So this is looked up as the
//! rollback is proposed, and once more just before an approved one runs: the approval can come
//! hours later, after the Deployment was rolled out again.

use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use crate::insight_scan::change_rollback::{
    changed_again, find_later_change_of_deployment, parse_change_row,
    read_kubernetes_rollback_target, KubernetesRollbackResolution, KubernetesRollbackTarget,
    UNDO_BY_REVISION,
};
use crate::recent_changes::{RecordedChange, CHANGE_GROUP_WINDOW_MINUTES};
use crate::toolbox::ClickHouseQueryClient;

/// Why a rollout is not undone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NotUndone {
    /// Its Deployment changed again since, as this says.
    Outdated(String),
    /// There is no such rollout, or whether it is the last cannot be told.
    Refused(String),
}

impl NotUndone {
    /// As a person reads it.
    pub(super) fn why(self) -> String {
        match self {
            Self::Outdated(why) | Self::Refused(why) => why,
        }
    }

    /// As OneUptime AI reads it, with what it can propose instead.
    pub(super) fn for_ai(self) -> String {
        match self {
            Self::Outdated(why) => format!("{why} {UNDO_BY_REVISION}"),
            Self::Refused(why) => why,
        }
    }
}

impl From<String> for NotUndone {
    fn from(why: String) -> Self {
        Self::Refused(why)
    }
}

/// The rollout that the change `change_id` made, or was recorded with, as long as it is the last
/// of its Deployment.
pub(super) async fn rollout_to_undo(
    clickhouse: Option<&dyn ClickHouseQueryClient>,
    project_id: Uuid,
    change_id: &str,
) -> Result<KubernetesRollbackTarget, NotUndone> {
    if Uuid::parse_str(change_id).is_err() {
        return Err(
            "changeId must be the id of a recorded change, as the Recent changes section lists it."
                .to_string()
                .into(),
        );
    }
    let Some(clickhouse) = clickhouse else {
        return Err("this server keeps no recorded changes.".to_string().into());
    };
    let unread = |what: &'static str, error: String| {
        tracing::error!(%project_id, change_id, "no rollback: {what} {error}");
        NotUndone::Refused(what.to_string())
    };
    let change = read_change(clickhouse, project_id, change_id)
        .await
        .map_err(|error| unread("the recorded change could not be read.", error))?
        .ok_or_else(|| format!("No change with id {change_id} was recorded in this project."))?;
    let rollout = match change.service_id {
        Some(service_id) if change.fields.kubernetes_deployment.is_none() => {
            read_sibling_rollout(clickhouse, project_id, service_id, change.time)
                .await
                .map_err(|error| {
                    unread(
                        "the rollouts recorded with the change could not be read.",
                        error,
                    )
                })?
                .unwrap_or(change)
        }
        _ => change,
    };
    let target = match read_kubernetes_rollback_target(&rollout) {
        KubernetesRollbackResolution::Target(target) => *target,
        KubernetesRollbackResolution::Refusal(refusal) => return Err(refusal.into()),
    };
    let later_changes = read_later_changes(clickhouse, project_id, &target)
        .await
        .map_err(|error| {
            unread("whether the Deployment changed again after this change could not be read, and an undo would then undo the newer change.", error)
        })?;
    match find_later_change_of_deployment(&target, &later_changes) {
        Some(later) => Err(NotUndone::Outdated(changed_again(&target, later))),
        None => Ok(target),
    }
}

async fn read_change(
    clickhouse: &dyn ClickHouseQueryClient,
    project_id: Uuid,
    change_id: &str,
) -> Result<Option<RecordedChange>, String> {
    let sql = format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM ChangeEventV1 \
         WHERE projectId = '{}' AND _id = '{}' LIMIT 1",
        project_id,
        change_id.replace('\'', "''")
    );
    let rows = clickhouse.query_json_rows(&sql).await?;
    Ok(rows.first().and_then(parse_change_row))
}

async fn read_sibling_rollout(
    clickhouse: &dyn ClickHouseQueryClient,
    project_id: Uuid,
    service_id: Uuid,
    around: DateTime<Utc>,
) -> Result<Option<RecordedChange>, String> {
    let start =
        (around - Duration::minutes(CHANGE_GROUP_WINDOW_MINUTES)).format("%Y-%m-%d %H:%M:%S%.3f");
    let end =
        (around + Duration::minutes(CHANGE_GROUP_WINDOW_MINUTES)).format("%Y-%m-%d %H:%M:%S%.3f");
    let sql = format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM ChangeEventV1 \
         WHERE projectId = '{project_id}' AND primaryEntityId = '{service_id}' \
           AND time >= '{start}' AND time <= '{end}' \
         ORDER BY time ASC LIMIT 50"
    );
    let rows = clickhouse.query_json_rows(&sql).await?;
    let mut rollouts: Vec<RecordedChange> = rows
        .iter()
        .filter_map(parse_change_row)
        .filter(|r| r.fields.kubernetes_deployment.is_some())
        .collect();
    rollouts.sort_by_key(|r| (r.time - around).num_milliseconds().abs());
    Ok(rollouts.into_iter().next())
}

/// The changes of the target's Deployment recorded since the one to undo.
async fn read_later_changes(
    clickhouse: &dyn ClickHouseQueryClient,
    project_id: Uuid,
    target: &KubernetesRollbackTarget,
) -> Result<Vec<RecordedChange>, String> {
    let (since, now) = (target.change.time, Utc::now());
    if now <= since {
        return Ok(Vec::new());
    }
    let start = since.format("%Y-%m-%d %H:%M:%S%.3f");
    let end = now.format("%Y-%m-%d %H:%M:%S%.3f");
    let sql = format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM ChangeEventV1 \
         WHERE projectId = '{project_id}' \
           AND time >= '{start}' AND time <= '{end}' AND {} \
         ORDER BY time ASC LIMIT 200",
        target.changes_of_deployment()
    );
    let rows = clickhouse.query_json_rows(&sql).await?;
    Ok(rows.iter().filter_map(parse_change_row).collect())
}
