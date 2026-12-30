//! A run of one step that belongs to no playbook (`Types/SecurityPlaybook/SecurityPlaybookOneStepRun.ts`):
//! a person blocks an address from a case, an automatic response policy does, or OneUptime AI
//! takes a step on a case it works. Its timeline says what its step did, not that a playbook
//! started and finished around it.

use super::action::PlaybookAction;
use super::result::read_results;
use super::step::{parse_steps, Step};
use serde_json::Value;
use uuid::Uuid;

/// What OneUptime AI's run is started by (`SecurityPlaybookTrigger.OneUptimeAi`).
pub const TRIGGER_ONEUPTIME_AI: &str = "OneUptime AI";
/// What an automatic response policy's run is started by
/// (`SecurityPlaybookTrigger.AutomaticResponse`).
pub const TRIGGER_AUTOMATIC_RESPONSE: &str = "Automatic Response";

/// The actions a one-step run takes: containment that needs no connection of its own
/// (`ONE_STEP_RUN_ACTIONS`).
pub const ONE_STEP_RUN_ACTIONS: [PlaybookAction; 1] = [PlaybookAction::BlockAddress];

/// The actions OneUptime AI takes on a case it works (`AI_STEP_RUN_ACTIONS`).
pub const AI_STEP_RUN_ACTIONS: [PlaybookAction; 14] = [
    PlaybookAction::SetCasePriority,
    PlaybookAction::SetCaseStatus,
    PlaybookAction::DeclareIncident,
    PlaybookAction::BlockAddress,
    PlaybookAction::LiftAddressBlock,
    PlaybookAction::FixWithAi,
    PlaybookAction::SuspendOktaUser,
    PlaybookAction::EndOktaSessions,
    PlaybookAction::DisableEntraIdUser,
    PlaybookAction::SignOutEntraIdUser,
    PlaybookAction::SuspendGoogleWorkspaceUser,
    PlaybookAction::SignOutGoogleWorkspaceUser,
    PlaybookAction::ContainCrowdStrikeHost,
    PlaybookAction::IsolateDefenderDevice,
];

/// Whether a run is one step of its own (`readOneStepRun`): no playbook's, and a step that can be.
pub fn is_one_step_run(playbook_id: Option<Uuid>, steps: &[Step]) -> bool {
    playbook_id.is_none() && matches!(steps, [only] if ONE_STEP_RUN_ACTIONS.contains(&only.action))
}

/// What a one-step run takes, and the values it acts on as its step's targets name them
/// (`readOneStepRun`): none for a playbook's run, for steps that do not read, or for anything but
/// one step of an action a one-step run takes.
pub fn read_one_step_run(
    has_playbook: bool,
    steps: Option<&Value>,
    results: Option<&Value>,
) -> Option<(PlaybookAction, Vec<String>)> {
    if has_playbook {
        return None;
    }
    let steps = parse_steps(steps).ok()?;
    if !is_one_step_run(None, &steps) {
        return None;
    }
    let action = steps.first()?.action;
    Some((action, target_values(&steps, results)))
}

/// The values one of OneUptime AI's runs acts on, as its step's targets name them
/// (`readAiStepRunValues`): none when its steps do not read.
pub fn read_ai_step_run_values(steps: Option<&Value>, results: Option<&Value>) -> Vec<String> {
    parse_steps(steps)
        .map(|steps| target_values(&steps, results))
        .unwrap_or_default()
}

/// The values the first step's targets name.
fn target_values(steps: &[Step], results: Option<&Value>) -> Vec<String> {
    read_results(results, steps)
        .into_iter()
        .next()
        .and_then(|result| result.targets)
        .unwrap_or_default()
        .into_iter()
        .map(|target| target.value)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn read_one_step_run_rejects_playbook_runs_and_non_one_step_actions() {
        let block = json!([{ "id": "s1", "action": "Block Address" }]);
        assert_eq!(read_one_step_run(true, Some(&block), None), None);
        let stop = json!([{ "id": "s1", "action": "Stop Run" }]);
        assert_eq!(read_one_step_run(false, Some(&stop), None), None);
    }
}
