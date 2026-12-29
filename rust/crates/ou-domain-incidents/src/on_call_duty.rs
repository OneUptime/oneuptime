//! Who is on call in a schedule, for the crates that cannot reach this one
//! ([`ou_notifications::on_call_duty`]): an incoming call to a schedule rings whom a page to it
//! reaches.

use async_trait::async_trait;
use ou_db_pg::DbError;
use ou_notifications::on_call_duty::{OnCallDuty, OnCallInSchedule};
use std::sync::Arc;
use uuid::Uuid;

use crate::escalation::schedule_layer_inputs;
use crate::schedule_math::{OverrideContext, ScheduleResolution, UserOverrideRecord};
use crate::state::{DomainClock, DomainError, OnCallStore};

/// Reads who is on call from the schedules and the covers of `store`, at the time of `clock`.
#[derive(Debug, Clone)]
pub struct DomainOnCallDuty {
    store: Arc<dyn OnCallStore>,
    clock: Arc<dyn DomainClock>,
}

impl DomainOnCallDuty {
    /// The duty as `store` keeps it.
    pub fn new(store: Arc<dyn OnCallStore>, clock: Arc<dyn DomainClock>) -> Self {
        Self { store, clock }
    }

    async fn find(
        &self,
        project_id: Uuid,
        schedule_id: Uuid,
    ) -> Result<Option<OnCallInSchedule>, DomainError> {
        let project_id = project_id.to_string();
        let Some(schedule) = self
            .store
            .get_schedule(&schedule_id.to_string())
            .await?
            .filter(|schedule| schedule.project_id.eq_ignore_ascii_case(&project_id))
        else {
            return Ok(None);
        };
        let layers = schedule_layer_inputs(self.store.as_ref(), &schedule).await?;
        let overrides: Vec<UserOverrideRecord> = self
            .store
            .list_overrides(&project_id)
            .await?
            .into_iter()
            .map(|stored| stored.record)
            .collect();
        // No policy: a cover of one on-call policy alone does not count, and one on this schedule
        // does.
        let context = OverrideContext::in_schedule(&schedule.id);
        let now = self.clock.now();
        let Some(on_call) = ScheduleResolution::current_on_call(&layers, &overrides, context, now)
        else {
            return Ok(None);
        };
        let Ok(user_id) = Uuid::parse_str(&on_call.user_id) else {
            return Ok(None);
        };
        Ok(Some(OnCallInSchedule {
            user_id,
            covered_user_id: on_call
                .override_meta
                .and_then(|cover| Uuid::parse_str(&cover.original_user_id).ok())
                .filter(|covered| *covered != user_id),
        }))
    }
}

#[async_trait]
impl OnCallDuty for DomainOnCallDuty {
    async fn on_call_in_schedule(
        &self,
        project_id: Uuid,
        schedule_id: Uuid,
    ) -> Result<Option<OnCallInSchedule>, DbError> {
        self.find(project_id, schedule_id)
            .await
            .map_err(|error| DbError::Database(error.to_string()))
    }
}
