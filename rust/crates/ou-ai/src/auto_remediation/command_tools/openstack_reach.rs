//! What a change to an OpenStack cloud touches, read by the cloud's AI agent before the change
//! is proposed or run (Node's `inspectOpenStackReach`).

use ou_resource_policy::openstack::{
    get_openstack_dry_run_command, read_openstack_change, read_openstack_change_reach,
    OpenStackChangeReach,
};
use ou_resource_policy::tokenize_resource_command;
use uuid::Uuid;

use super::super::command_plan::{CommandStepType, PlanCommand};
use super::super::resource_type::AiResourceType;
use super::{wait_with_heartbeat, RemediationCommandToolkit, HEARTBEAT_TOUCH_EVERY};
use crate::toolbox::{enqueue_resource_command_job, EnqueueResourceCommandJobRequest};

/// How long the agent has to read what a change touches.
const REACH_TIMEOUT_MS: i64 = 60_000;

/// What OneUptime AI does where the agent could not read what an evacuation touches.
pub(super) const READ_THE_REACH_YOURSELF: &str =
    " Read them with run_infrastructure_command and say what you found.";

/// Whether `command` evacuates instances of an OpenStack cloud, which a person always approves
/// knowing which instances they are, and whose.
pub(crate) fn is_evacuation(command: &PlanCommand) -> bool {
    command.step_type == CommandStepType::ResourceCommand
        && command.resource_type == Some(AiResourceType::OpenStackCloud)
        && tokenize_resource_command(&command.command)
            .ok()
            .and_then(|argv| read_openstack_change(&argv))
            .is_some_and(|change| change.requires_human)
}

impl RemediationCommandToolkit {
    /// Keeps on `command` what it touches, for the person who approves it, where it changes an
    /// OpenStack cloud: `Err` says why it may not go on.
    ///
    /// An evacuation the agent could not read in full is not proposed. Any other change can be
    /// proposed without it, and says so on its card: the agent reads what it touches again
    /// before it changes anything.
    pub(super) async fn inspect_openstack_reach(
        &self,
        command: &mut PlanCommand,
    ) -> Result<(), String> {
        if command.step_type != CommandStepType::ResourceCommand
            || command.resource_type != Some(AiResourceType::OpenStackCloud)
        {
            return Ok(());
        }
        let Some(dry_run) = get_openstack_dry_run_command(&command.command) else {
            return Ok(());
        };
        let agent = AiResourceType::OpenStackCloud.agent_display_name();
        let unread = match self.read_openstack_reach(command, dry_run).await {
            Ok(reach) => {
                let refused = reach.would_be_refused.clone();
                let unread = (!reach.is_complete).then(|| {
                    let problem = reach.problems.first().cloned();
                    problem.unwrap_or_else(|| "some did not answer".to_string())
                });
                command.reach = Some(reach);
                if let Some(why) = refused {
                    return Err(format!("The {agent} would refuse this: {why}"));
                }
                unread
            }
            Err(problem) => Some(problem),
        };
        match unread {
            Some(problem) if is_evacuation(command) => Err(format!(
                "An evacuation always asks a person, who is told which instances it touches and whose they are, and the {agent} could not read them all: {}. Nothing was proposed.{READ_THE_REACH_YOURSELF}",
                problem.trim_end_matches('.')
            )),
            _ => Ok(()),
        }
    }

    /// Has the cloud's agent run `dry_run`, the dry run of `command`: what the change touches,
    /// or why that is not known. It is a read of the round, not a command of the fix.
    async fn read_openstack_reach(
        &self,
        command: &PlanCommand,
        dry_run: String,
    ) -> Result<OpenStackChangeReach, String> {
        let pool = &self.config.pool;
        let resource_id = command
            .resource_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| "the command names no cloud".to_string())?;
        let read = PlanCommand {
            command: dry_run,
            timeout_in_ms: REACH_TIMEOUT_MS,
            ..command.clone()
        };
        let job = enqueue_resource_command_job(
            pool,
            EnqueueResourceCommandJobRequest {
                project_id: self.config.suggestion.project_id,
                resource_type: AiResourceType::OpenStackCloud.as_str().to_string(),
                resource_id,
                command: read.command.clone(),
                origin: "AiInvestigation".to_string(),
                ai_run_id: Some(self.config.run_id),
                suggestion_id: Some(self.config.suggestion.id),
                timeout_in_ms: Some(REACH_TIMEOUT_MS),
                allow_writes: false,
            },
        )
        .await?;
        let run_id = self.config.run_id;
        let answer = wait_with_heartbeat(pool, run_id, HEARTBEAT_TOUCH_EVERY, job.job_id, &read)
            .await
            .map_err(|error| format!("the answer could not be read: {error}"))?;
        read_openstack_change_reach(answer.output.as_deref().unwrap_or_default()).ok_or_else(|| {
            answer
                .error_message
                .filter(|message| !message.trim().is_empty())
                .unwrap_or_else(|| {
                    "its answer said nothing about what the change touches".to_string()
                })
        })
    }
}

#[cfg(test)]
#[path = "openstack_reach_tests.rs"]
mod tests;
