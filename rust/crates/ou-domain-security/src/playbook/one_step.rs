//! A run of one step that belongs to no playbook (`Types/SecurityPlaybook/SecurityPlaybookOneStepRun.ts`):
//! a person blocks an address from a case, an automatic response policy does, or OneUptime AI
//! takes a step on a case it works. Its timeline says what its step did, not that a playbook
//! started and finished around it.

use super::action::PlaybookAction;
use super::step::Step;
use uuid::Uuid;

/// What OneUptime AI's run is started by (`SecurityPlaybookTrigger.OneUptimeAi`).
pub const TRIGGER_ONEUPTIME_AI: &str = "OneUptime AI";

/// Whether a run is one step of its own (`readOneStepRun`): no playbook's, and a step that can be.
pub fn is_one_step_run(playbook_id: Option<Uuid>, steps: &[Step]) -> bool {
    playbook_id.is_none()
        && matches!(steps, [only] if only.action == PlaybookAction::BlockAddress)
}
