//! A policy that is archived, or put back in service. Nobody is on call for an archived policy, so
//! their on-call time for it ends, and starts again as it is put back. The schedules it pages are
//! worked out again, as when a rule pages one more or one less: a schedule that one policy in
//! service pages follows that policy's own overrides.

use super::*;
use crate::policy_runs::on_call_time::{end_time_on, start_time_on};

/// The policies an update archives, or puts back in service.
struct Moved {
    is_archived: bool,
    policies: Vec<Uuid>,
}

/// What follows such an update, beside the policy's own hooks.
pub(super) struct InServiceHooks {
    pub(super) postgres: Option<PgPool>,
    /// What works out again who is on call in a schedule.
    pub(super) schedules: EscalationRuleTargetHooks,
}

#[async_trait]
impl ModelHooks for InServiceHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let is_archived = update_by.data.get("isArchived").and_then(Value::as_bool);
        let Some(is_archived) = is_archived else {
            return Ok(OnUpdate::new(update_by));
        };
        let select = columns(&["_id", "isArchived"]);
        let policies = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?
            .iter()
            .filter(|policy| policy.get("isArchived") != Some(&Value::Bool(is_archived)))
            .filter_map(|policy| Uuid::parse_str(&policy.get("_id").and_then(read_id)?).ok())
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(Moved {
                is_archived,
                policies,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let (Some(pool), Some(moved)) = (&self.postgres, on_update.carry_forward.take::<Moved>())
        else {
            return Ok(());
        };
        let updated: HashSet<&Uuid> = updated_ids.iter().collect();
        let mut policies = moved.policies;
        policies.retain(|policy| updated.contains(policy));
        if policies.is_empty() {
            return Ok(());
        }
        if moved.is_archived {
            if let Err(error) = end_time_on(pool, &policies).await {
                error!(%error, "Could not end the on-call time of the people of archived policies");
            }
        }
        match schedules_of(pool, &policies).await {
            Ok(schedules) => {
                for (project, schedule) in schedules {
                    self.schedules
                        .refresh_schedule_on_attachment_change(pool, project, schedule)
                        .await;
                }
            }
            Err(error) => {
                error!(%error, "Could not read the schedules of policies that were archived or put back in service");
            }
        }
        if !moved.is_archived {
            if let Err(error) = start_time_on(pool, &policies).await {
                error!(%error, "Could not start the on-call time of the people of policies put back in service");
            }
        }
        Ok(())
    }
}

/// The schedules whose person on call `policies` page, each with its project.
async fn schedules_of(pool: &PgPool, policies: &[Uuid]) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT DISTINCT schedule."projectId", schedule."_id"
           FROM "OnCallDutyPolicyEscalationRuleSchedule" paged
           JOIN "OnCallDutyPolicySchedule" schedule
             ON schedule."_id" = paged."onCallDutyPolicyScheduleId"
            AND schedule."deletedAt" IS NULL
           WHERE paged."onCallDutyPolicyId" = ANY($1) AND paged."deletedAt" IS NULL
             AND NOT COALESCE(paged."pageNextInRotation", FALSE)"#,
    )
    .bind(policies)
    .fetch_all(pool)
    .await
}
