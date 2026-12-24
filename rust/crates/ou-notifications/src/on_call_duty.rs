//! What this crate asks the incidents domain about on-call duty: who is on call in a schedule
//! at this moment, worked out as a page works it out. This crate cannot reach the domain
//! itself, so the server fills an [`OnCallDutyRelay`] once it has built the domain.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_db_pg::DbError;
use uuid::Uuid;

/// Who is on call in a schedule (Node's `CurrentOnCallInSchedule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnCallInSchedule {
    /// Whom a page to the schedule reaches, time away and covers applied.
    pub user_id: Uuid,
    /// The person of the rotation they are on call for, when that is somebody else.
    pub covered_user_id: Option<Uuid>,
}

/// The incidents domain's on-call duty.
#[async_trait]
pub trait OnCallDuty: Send + Sync + fmt::Debug {
    /// Who is on call in the project's schedule now, with the covers that hold for every
    /// on-call policy; none when nobody is, and for a schedule the project does not have.
    async fn on_call_in_schedule(
        &self,
        project_id: Uuid,
        schedule_id: Uuid,
    ) -> Result<Option<OnCallInSchedule>, DbError>;
}

/// The [`OnCallDuty`] the server sets once the incidents domain is built; empty until then, and
/// in a process without it.
#[derive(Clone, Default)]
pub struct OnCallDutyRelay(Arc<OnceLock<Arc<dyn OnCallDuty>>>);

impl fmt::Debug for OnCallDutyRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OnCallDutyRelay")
            .field("filled", &self.0.get().is_some())
            .finish()
    }
}

impl OnCallDutyRelay {
    /// Sets the duty, once. Whether this call set it.
    pub fn fill(&self, duty: Arc<dyn OnCallDuty>) -> bool {
        self.0.set(duty).is_ok()
    }

    /// The duty, once set.
    pub fn get(&self) -> Option<&Arc<dyn OnCallDuty>> {
        self.0.get()
    }

    /// The duty, or an error saying that this process has none.
    pub(crate) fn duty(&self) -> Result<&Arc<dyn OnCallDuty>, DbError> {
        self.get().ok_or_else(|| {
            DbError::Database("this process cannot work out who is on call".to_owned())
        })
    }
}
