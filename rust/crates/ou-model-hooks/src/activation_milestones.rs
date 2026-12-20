//! Model hooks that record project activation milestones (`ProjectMilestoneService`, #14805):
//! - `Monitor` create -> `first_monitor_created`
//! - `StatusPageResource` create (with `monitorId` or `monitorGroupId`) -> `first_status_page_monitor_added`
//! - `StatusPageSubscriber` create/update (confirmed & not unsubscribed) -> `first_status_page_subscriber_added`
//! - `TeamMember` create/update (`hasAcceptedInvitation = true`) -> `second_member_joined` (when >= 2 distinct users accepted)
//! - `UserOnCallLogTimeline` create/update (delivered status) -> `first_notification_delivered`
//! - `OnCallDutyPolicyExecutionLog` create (non-archived, non-direct, non-test) -> `first_on_call_policy_executed`
//! - `IncidentStateTimeline` / `AlertStateTimeline` create (by a person, acknowledged/resolved state) -> `first_incident_or_alert_acknowledged`

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::milestones::{is_notification_delivered_status, ActivationMilestone};
use ou_db_pg::relation_id;
use ou_db_pg::{
    DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, OnUpdate, PgHookRegistry, PgRow,
};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// All tables registered with activation milestone hooks.
pub const ACTIVATION_MILESTONE_HOOK_TABLES: &[&str] = &[
    "Monitor",
    "StatusPageResource",
    "StatusPageSubscriber",
    "TeamMember",
    "UserOnCallLogTimeline",
    "OnCallDutyPolicyExecutionLog",
    "IncidentStateTimeline",
    "AlertStateTimeline",
];

/// Registers activation milestone hooks onto `registry`.
pub fn register_activation_milestone_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register_additional("Monitor", Arc::new(MonitorMilestoneHook))?;
    registry.register_additional(
        "StatusPageResource",
        Arc::new(StatusPageResourceMilestoneHook),
    )?;
    registry.register_additional(
        "StatusPageSubscriber",
        Arc::new(StatusPageSubscriberMilestoneHook),
    )?;
    registry.register_additional("TeamMember", Arc::new(TeamMemberMilestoneHook))?;
    registry.register_additional(
        "UserOnCallLogTimeline",
        Arc::new(UserOnCallLogTimelineMilestoneHook),
    )?;
    registry.register_additional(
        "OnCallDutyPolicyExecutionLog",
        Arc::new(OnCallExecutionLogMilestoneHook),
    )?;
    registry.register_additional(
        "IncidentStateTimeline",
        Arc::new(StateTimelineAckMilestoneHook {
            state_column: "incidentStateId",
            state_table: "IncidentState",
        }),
    )?;
    registry.register_additional(
        "AlertStateTimeline",
        Arc::new(StateTimelineAckMilestoneHook {
            state_column: "alertStateId",
            state_table: "AlertState",
        }),
    )?;
    Ok(())
}

/// Checks whether `state_id` counts as acknowledged in `state_table` (`"IncidentState"` or
/// `"AlertState"`) by Node's one rule (`AcknowledgedStateUtil.isAcknowledged`):
/// flagged `isAcknowledgedState`, flagged `isResolvedState`, or ordered at/after the first
/// acknowledged or resolved state.
pub async fn is_state_acknowledged_in_pg(
    pool: &PgPool,
    state_table: &'static str,
    project_id: Uuid,
    state_id: Uuid,
) -> bool {
    let sql = format!(
        r#"SELECT "_id", "order",
                  COALESCE("isAcknowledgedState", false) AS "isAcknowledgedState",
                  COALESCE("isResolvedState", false) AS "isResolvedState"
           FROM "{state_table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC NULLS LAST, "createdAt" ASC, "_id" ASC"#
    );
    let Ok(rows) = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_all(pool)
        .await
    else {
        return false;
    };

    let mut target_order: Option<i64> = None;
    let mut ack_order: Option<i64> = None;
    let mut res_order: Option<i64> = None;

    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let order = row
            .try_get::<Option<i32>, _>("order")
            .ok()
            .flatten()
            .map(i64::from)
            .or_else(|| row.try_get::<Option<i64>, _>("order").ok().flatten())
            .unwrap_or(i64::MAX);
        let is_ack: bool = row.try_get("isAcknowledgedState").unwrap_or(false);
        let is_res: bool = row.try_get("isResolvedState").unwrap_or(false);

        if is_ack && ack_order.is_none() {
            ack_order = Some(order);
        }
        if is_res && res_order.is_none() {
            res_order = Some(order);
        }
        if id == state_id {
            if is_ack || is_res {
                return true;
            }
            target_order = Some(order);
        }
    }

    let Some(target) = target_order else {
        return false;
    };
    ack_order.is_some_and(|ack| target >= ack) || res_order.is_some_and(|res| target >= res)
}

fn project_id_of(row: &PgRow) -> Option<String> {
    row.get("projectId").and_then(relation_id::read)
}

#[derive(Debug)]
struct MonitorMilestoneHook;

#[async_trait]
impl ModelHooks for MonitorMilestoneHook {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(project_id) = project_id_of(&created) {
            ctx.service.reach_milestone_in_background(
                project_id,
                ActivationMilestone::FirstMonitorCreated,
                None,
            );
        }
        Ok(created)
    }
}

#[derive(Debug)]
struct StatusPageResourceMilestoneHook;

#[async_trait]
impl ModelHooks for StatusPageResourceMilestoneHook {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let has_monitor = created
            .get("monitorId")
            .and_then(relation_id::read)
            .is_some()
            || created
                .get("monitorGroupId")
                .and_then(relation_id::read)
                .is_some();
        if has_monitor {
            if let Some(project_id) = project_id_of(&created) {
                ctx.service.reach_milestone_in_background(
                    project_id,
                    ActivationMilestone::FirstStatusPageMonitorAdded,
                    None,
                );
            }
        }
        Ok(created)
    }
}

#[derive(Debug)]
struct StatusPageSubscriberMilestoneHook;

#[async_trait]
impl ModelHooks for StatusPageSubscriberMilestoneHook {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let confirmed = created
            .get("isSubscriptionConfirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let unsubscribed = created
            .get("isUnsubscribed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if confirmed && !unsubscribed {
            if let Some(project_id) = project_id_of(&created) {
                ctx.service.reach_milestone_in_background(
                    project_id,
                    ActivationMilestone::FirstStatusPageSubscriberAdded,
                    None,
                );
            }
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let confirming = on_update
            .update_by
            .data
            .get("isSubscriptionConfirmed")
            .and_then(Value::as_bool)
            == Some(true);
        if !confirming {
            return Ok(());
        }
        let Some(milestones) = ctx.service.milestones() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId" FROM "StatusPageSubscriber"
               WHERE "_id" = ANY($1)
                 AND "isSubscriptionConfirmed" = true
                 AND COALESCE("isUnsubscribed", false) = false
                 AND "deletedAt" IS NULL"#,
        )
        .bind(updated_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        for pid in project_ids {
            milestones.reach_in_background(
                pid.to_string(),
                ActivationMilestone::FirstStatusPageSubscriberAdded,
                None,
            );
        }
        Ok(())
    }
}

#[derive(Debug)]
struct TeamMemberMilestoneHook;

#[async_trait]
impl ModelHooks for TeamMemberMilestoneHook {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let accepted = created
            .get("hasAcceptedInvitation")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if accepted {
            if let (Some(project_id), Some(milestones)) =
                (project_id_of(&created), ctx.service.milestones())
            {
                milestones.note_second_member_joined_in_background(project_id);
            }
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let accepting = on_update
            .update_by
            .data
            .get("hasAcceptedInvitation")
            .and_then(Value::as_bool)
            == Some(true);
        if !accepting {
            return Ok(());
        }
        let Some(milestones) = ctx.service.milestones() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId" FROM "TeamMember"
               WHERE "_id" = ANY($1)
                 AND "hasAcceptedInvitation" = true
                 AND "deletedAt" IS NULL"#,
        )
        .bind(updated_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        for pid in project_ids {
            milestones.note_second_member_joined_in_background(pid.to_string());
        }
        Ok(())
    }
}

#[derive(Debug)]
struct UserOnCallLogTimelineMilestoneHook;

#[async_trait]
impl ModelHooks for UserOnCallLogTimelineMilestoneHook {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let status = created.get("status").and_then(Value::as_str).unwrap_or("");
        if is_notification_delivered_status(status) {
            if let Some(project_id) = project_id_of(&created) {
                ctx.service.reach_milestone_in_background(
                    project_id,
                    ActivationMilestone::FirstNotificationDelivered,
                    None,
                );
            }
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let status = on_update
            .update_by
            .data
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_notification_delivered_status(status) {
            return Ok(());
        }
        let Some(milestones) = ctx.service.milestones() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId" FROM "UserOnCallLogTimeline"
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(updated_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        for pid in project_ids {
            milestones.reach_in_background(
                pid.to_string(),
                ActivationMilestone::FirstNotificationDelivered,
                None,
            );
        }
        Ok(())
    }
}

#[derive(Debug)]
struct OnCallExecutionLogMilestoneHook;

#[async_trait]
impl ModelHooks for OnCallExecutionLogMilestoneHook {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(project_id) = project_id_of(&created) else {
            return Ok(created);
        };
        let Some(milestones) = ctx.service.milestones() else {
            return Ok(created);
        };
        if milestones.is_known_reached(&project_id, ActivationMilestone::FirstOnCallPolicyExecuted)
        {
            return Ok(created);
        }
        // Direct pages have no policy; test pages have their own milestone on acknowledgment.
        let Some(policy_id) = created
            .get("onCallDutyPolicyId")
            .and_then(relation_id::read)
        else {
            return Ok(created);
        };
        let event_type = created
            .get("userNotificationEventType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if event_type == "On-Call Test Page" {
            return Ok(created);
        }
        let Some(pool) = ctx.service.primary_pool().cloned() else {
            return Ok(created);
        };
        if let Ok(policy_uuid) = Uuid::parse_str(&policy_id) {
            tokio::spawn(async move {
                let is_archived: bool = sqlx::query_scalar(
                    r#"SELECT COALESCE("isArchived", false) FROM "OnCallDutyPolicy" WHERE "_id" = $1"#,
                )
                .bind(policy_uuid)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten()
                .unwrap_or(false);
                if !is_archived {
                    let _ = milestones
                        .reach(
                            &project_id,
                            ActivationMilestone::FirstOnCallPolicyExecuted,
                            None,
                        )
                        .await;
                }
            });
        }
        Ok(created)
    }
}

#[derive(Debug)]
struct StateTimelineAckMilestoneHook {
    state_column: &'static str,
    state_table: &'static str,
}

#[async_trait]
impl ModelHooks for StateTimelineAckMilestoneHook {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        // Must be created by a person (Dashboard, Slack, Teams, or answering a page),
        // never a monitor or automated workflow.
        let has_person = created
            .get("createdByUserId")
            .and_then(relation_id::read)
            .is_some()
            || on_create
                .create_by
                .props
                .user_id
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty());
        if !has_person {
            return Ok(created);
        }
        let Some(project_id) = project_id_of(&created) else {
            return Ok(created);
        };
        let Some(milestones) = ctx.service.milestones() else {
            return Ok(created);
        };
        if milestones.is_known_reached(
            &project_id,
            ActivationMilestone::FirstIncidentOrAlertAcknowledged,
        ) {
            return Ok(created);
        }
        let Some(state_id) = created.get(self.state_column).and_then(relation_id::read) else {
            return Ok(created);
        };
        let (Ok(project_uuid), Ok(state_uuid), Some(pool)) = (
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&state_id),
            ctx.service.primary_pool().cloned(),
        ) else {
            return Ok(created);
        };
        let state_table = self.state_table;
        tokio::spawn(async move {
            if is_state_acknowledged_in_pg(&pool, state_table, project_uuid, state_uuid).await {
                let _ = milestones
                    .reach(
                        &project_id,
                        ActivationMilestone::FirstIncidentOrAlertAcknowledged,
                        None,
                    )
                    .await;
            }
        });
        Ok(created)
    }
}

/// Helper for callers that update multiple `projectId`s in a batch to deduplicate before reaching.
#[allow(dead_code)]
fn dedup_project_ids(ids: impl IntoIterator<Item = Uuid>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids {
        if seen.insert(id) {
            out.push(id.to_string());
        }
    }
    out
}
