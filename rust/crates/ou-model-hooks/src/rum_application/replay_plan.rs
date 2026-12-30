//! The plan Session Replay comes with, on a server that sells plans. Nobody in a project on a
//! lower plan may open a recording, so its sessions are not recorded and it pays for none. Who
//! reads a recording, who makes one and who bills for it ask here, so that all three say the same.

use ou_billing::SubscriptionPlans;
use ou_db_pg::PlanType;

/// The plan from which on a project may open its recordings.
pub const REPLAY_PLAN: PlanType = PlanType::Growth;

/// Whether a project on `plan` may open its recordings. One whose plan cannot be told may not.
pub fn includes_replay(plan: Option<PlanType>) -> bool {
    plan.is_some_and(|plan| plan.satisfies(REPLAY_PLAN))
}

/// The plans a server sells, as far as Session Replay goes. The default is a server without
/// billing, where every project has everything.
#[derive(Debug, Clone, Default)]
pub struct ReplayPlans {
    sold: Option<SubscriptionPlans>,
}

impl ReplayPlans {
    /// The plans of a server with billing.
    pub fn sold(plans: SubscriptionPlans) -> Self {
        Self { sold: Some(plans) }
    }

    /// Whether the plan with the price `plan_id` (a project's `paymentProviderPlanId`) comes with
    /// Session Replay. A project on trial has the price of the plan it tries.
    pub fn include_replay(&self, plan_id: Option<&str>) -> bool {
        let Some(plans) = &self.sold else {
            return true;
        };
        let plan = plan_id
            .filter(|id| !id.is_empty())
            .and_then(|id| plans.by_id(id))
            .and_then(|plan| PlanType::parse(plan.name()));
        includes_replay(plan)
    }
}
