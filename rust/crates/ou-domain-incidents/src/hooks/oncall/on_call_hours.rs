//! A schedule that is set to cover only its layers' active hours, or around the clock again: whether
//! nobody on call in it now is off hours, and until when, or a gap is worked out again at once.

use super::*;

/// What follows such a change of a schedule, beside the schedule's own hooks.
pub(super) struct OnCallHoursHooks {
    pub(super) postgres: Option<PgPool>,
    /// What works out again who is on call in a schedule.
    pub(super) schedules: EscalationRuleTargetHooks,
}

#[async_trait]
impl ModelHooks for OnCallHoursHooks {
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let is_set = on_update
            .update_by
            .data
            .contains_key("coversOnlyActiveHours");
        if let Some(pool) = self.postgres.as_ref().filter(|_| is_set) {
            self.schedules.refresh_rosters(pool, updated_ids).await;
        }
        Ok(())
    }
}
