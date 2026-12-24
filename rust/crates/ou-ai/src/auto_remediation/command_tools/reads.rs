//! A command that only reads is no part of a fix, whichever way it comes in: from a workflow, in a
//! plan that a person approves, or in a round that changes by itself. OneUptime AI runs it itself,
//! so that a person is only asked about what changes something.

use crate::auto_remediation::command_plan::{CommandStepType, CommandTier, PlanCommand};

/// Why `cmd` is no fix, and the tool OneUptime AI runs it with instead; none when it is not known
/// to only read.
pub(super) fn refuse_read(cmd: &PlanCommand) -> Option<(String, &'static str)> {
    let (tier, read_tool) = match cmd.step_type {
        CommandStepType::Kubectl => (cmd.kubectl_tier, "run_kubectl"),
        CommandStepType::ResourceCommand => {
            (cmd.resource_command_tier, "run_infrastructure_command")
        }
        CommandStepType::Bash | CommandStepType::Ssh => return None,
    };
    (tier == Some(CommandTier::Read)).then(|| {
        let refusal = format!("\"{}\" is read-only — it is not a fix.", cmd.command);
        (refusal, read_tool)
    })
}

/// Whether `cmd` waits for a rollout. Between two changes it is a step of the fix: a plan stops at
/// a step that fails, so the second change runs only once the first is rolled out.
fn waits_for_a_rollout(cmd: &PlanCommand) -> bool {
    cmd.step_type == CommandStepType::Kubectl
        && ou_kubectl_policy::evaluate_command(&cmd.command).verb == "rollout status"
}

/// Takes the checks after the last change out of a plan, and returns them. A check that fails
/// would make a fix that helped a failed one, and OneUptime sees for itself whether it helped.
///
/// `Err` says of any other read why the plan is not taken. `follows_a_change` is whether the plan
/// begins with a rollback that is recorded already.
pub(super) fn take_checks_off(
    plan: &mut Vec<PlanCommand>,
    mut follows_a_change: bool,
) -> Result<Vec<PlanCommand>, String> {
    let last_change = plan.iter().rposition(|cmd| refuse_read(cmd).is_none());
    let steps = last_change.map_or(0, |last| last + 1);
    for (at, cmd) in plan.iter().enumerate() {
        let Some((refusal, read_tool)) = refuse_read(cmd) else {
            follows_a_change = true;
            continue;
        };
        let is_check = at >= steps;
        if !follows_a_change || !(is_check || waits_for_a_rollout(cmd)) {
            return Err(format!(
                "Command #{} rejected: {refusal} Run it with {read_tool} and propose only the change.",
                cmd.sequence
            ));
        }
    }
    Ok(plan.split_off(steps))
}

#[cfg(test)]
#[path = "reads_tests.rs"]
mod tests;
