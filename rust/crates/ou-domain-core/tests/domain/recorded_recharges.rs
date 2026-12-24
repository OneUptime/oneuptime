//! What stands in for the server's recharges of a project's balances: it charges nobody, keeps
//! what it was asked, and refuses once it is told to. What charges a project is tested where it
//! is written, in `ou-notifications` and `ou-ai`.

use async_trait::async_trait;
use ou_db_pg::DbError;
use ou_domain_core::billing_projects::{BalanceRecharges, BalanceRechargesRelay};
use ou_notifications::sms_or_call_auto_recharge::AutoRechargeChange;
use parking_lot::Mutex;
use std::sync::Arc;
use uuid::Uuid;

/// A recharge that was asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum Asked {
    SmsOrCall(Uuid, f64),
    SmsOrCallAsSaved(Uuid, AutoRechargeChange),
    AiAsSaved(Uuid, AutoRechargeChange),
}

#[derive(Debug, Default)]
pub struct RecordedRecharges {
    asked: Mutex<Vec<Asked>>,
    refusal: Mutex<Option<DbError>>,
}

impl RecordedRecharges {
    /// One, and the relay a server asks it through.
    pub fn relayed() -> (Arc<Self>, BalanceRechargesRelay) {
        let recharges = Arc::new(Self::default());
        let relay = BalanceRechargesRelay::default();
        relay.fill(Some(Arc::clone(&recharges) as Arc<dyn BalanceRecharges>));
        (recharges, relay)
    }

    /// Refuses every recharge from now on, in these words.
    pub fn refuse(&self, words: &str) {
        *self.refusal.lock() = Some(DbError::BadData(words.to_string()));
    }

    /// What was asked for since the last look, in order.
    pub fn take(&self) -> Vec<Asked> {
        std::mem::take(&mut *self.asked.lock())
    }

    fn answer(&self, asked: Asked) -> Result<(), DbError> {
        self.asked.lock().push(asked);
        self.refusal.lock().clone().map_or(Ok(()), Err)
    }
}

#[async_trait]
impl BalanceRecharges for RecordedRecharges {
    async fn recharge_sms_or_call(
        &self,
        project_id: Uuid,
        amount_in_usd: f64,
    ) -> Result<(), DbError> {
        self.answer(Asked::SmsOrCall(project_id, amount_in_usd))
    }

    async fn recharge_sms_or_call_as_saved(
        &self,
        project_id: Uuid,
        change: &AutoRechargeChange,
    ) -> Result<(), DbError> {
        self.answer(Asked::SmsOrCallAsSaved(project_id, *change))
    }

    async fn recharge_ai_as_saved(
        &self,
        project_id: Uuid,
        change: &AutoRechargeChange,
    ) -> Result<(), DbError> {
        self.answer(Asked::AiAsSaved(project_id, *change))
    }
}
