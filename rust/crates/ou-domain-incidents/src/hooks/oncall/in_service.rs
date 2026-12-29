//! A policy that is archived, put back in service, or deleted. Nobody is on call for an archived
//! policy, so their on-call time for it ends, and starts again as it is put back. The schedules it
//! pages are worked out again each time, as when a rule pages one more or one less: a schedule that
//! one policy in service pages follows that policy's own overrides.

use super::*;
use crate::policy_runs::on_call_time::{end_time_on, start_time_on};
use ou_model_hooks::schedules_due::leave_due;

/// Finds the schedules whose person on call these policies page.
const PAGED_BY: &str = r#"SELECT "onCallDutyPolicyScheduleId"
    FROM "OnCallDutyPolicyEscalationRuleSchedule"
    WHERE "onCallDutyPolicyId" = ANY($1) AND "deletedAt" IS NULL
      AND NOT COALESCE("pageNextInRotation", FALSE)"#;

/// The policies an update archives, or puts back in service.
struct Moved {
    is_archived: bool,
    policies: Vec<Uuid>,
    project_ids: Vec<String>,
}

/// The schedules that the policies of a delete page, read while their rules name them.
struct PagedBefore {
    schedules: Vec<(Uuid, Uuid)>,
    project_ids: Vec<String>,
}

/// What follows such an update or delete, beside the policy's own hooks.
pub(super) struct InServiceHooks {
    pub(super) postgres: Option<PgPool>,
    /// What works out again who is on call in a schedule.
    pub(super) schedules: EscalationRuleTargetHooks,
}

impl InServiceHooks {
    /// Works out again who is on call in `schedules`, each with its project, and tells the people
    /// of a change.
    async fn refresh(&self, pool: &PgPool, schedules: Vec<(Uuid, Uuid)>) {
        for (project, schedule) in schedules {
            self.schedules
                .refresh_schedule_on_attachment_change(pool, project, schedule)
                .await;
        }
    }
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
        let select = columns(&["_id", "projectId", "isArchived"]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let mut policies = Vec::new();
        let mut project_ids = Vec::new();
        for policy in &rows {
            if policy.get("isArchived") != Some(&Value::Bool(is_archived)) {
                if let Some(id) = policy
                    .get("_id")
                    .and_then(read_id)
                    .and_then(|id| Uuid::parse_str(&id).ok())
                {
                    policies.push(id);
                }
                if let Some(project) = project_of(policy, update_by.props.tenant_id.as_deref()) {
                    project_ids.push(project);
                }
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(Moved {
                is_archived,
                policies,
                project_ids,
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
            Ok(schedules) => self.refresh(pool, schedules).await,
            Err(error) => {
                error!(%error, "Could not read the schedules of policies that were archived or put back in service; the next run of the job that hands schedules over works them out again");
                leave_due(pool, None, PAGED_BY, &policies, Utc::now()).await;
            }
        }
        if !moved.is_archived {
            if let Err(error) = start_time_on(pool, &policies).await {
                error!(%error, "Could not start the on-call time of the people of policies put back in service");
            }
        }
        invalidate_on_duty_policies_projects(self.schedules.cache.as_ref(), &moved.project_ids)
            .await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let Some(pool) = &self.postgres else {
            return Ok(OnDelete::new(delete_by));
        };
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &columns(&["_id", "projectId"]),
            )
            .await?;
        let policies: Vec<Uuid> = rows
            .iter()
            .filter_map(|policy| Uuid::parse_str(&policy.get("_id").and_then(read_id)?).ok())
            .collect();
        let project_ids: Vec<String> = rows
            .iter()
            .filter_map(|policy| project_of(policy, delete_by.props.tenant_id.as_deref()))
            .collect();
        let schedules = schedules_of(pool, &policies)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(PagedBefore {
                schedules,
                project_ids,
            }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let paged = on_delete.carry_forward.take::<PagedBefore>();
        if let Some(PagedBefore {
            schedules,
            project_ids,
        }) = paged
        {
            if let Some(pool) = &self.postgres {
                self.refresh(pool, schedules).await;
            }
            invalidate_on_duty_policies_projects(self.schedules.cache.as_ref(), &project_ids).await;
        }
        Ok(())
    }
}

/// The schedules whose person on call `policies` page, each with its project.
async fn schedules_of(pool: &PgPool, policies: &[Uuid]) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "projectId", "_id" FROM "OnCallDutyPolicySchedule"
           WHERE "deletedAt" IS NULL AND "_id" IN ({PAGED_BY})"#
    )))
    .bind(policies)
    .fetch_all(pool)
    .await
}
