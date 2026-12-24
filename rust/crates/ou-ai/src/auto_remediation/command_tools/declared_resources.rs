//! What a change of a cloud account names, looked up while it is composed: a resource of the
//! account's inventory. One that code declares is only proposed, in every mode: the next apply
//! puts the old value back, so a person decides about the change, and makes it in the code too.
//! So is one of which that cannot be told.

use uuid::Uuid;

use super::super::cloud_targets::{check_change, ChangeCheck, DeclaredBy, NAME_IT_AS_LISTED};
use super::super::command_plan::PlanCommand;
use super::super::declared_code_change::lasting_cloud_change;
use super::super::resource_type::AiResourceType;
use super::{NeedsAPerson, RemediationCommandToolkit};
use crate::investigation_engine::RunToolOutcome;

impl RemediationCommandToolkit {
    /// Which code declares the resource that `cmd` changes, kept on the command for whoever
    /// approves it. `Err` says why the change is neither run nor recorded: it names nothing that
    /// the account's inventory lists, or the inventory cannot be read.
    pub(super) async fn find_declaring_code(
        &self,
        cmd: &mut PlanCommand,
    ) -> Result<DeclaredBy, String> {
        let Some(kind) = cmd.resource_type.filter(|kind| kind.is_cloud()) else {
            return Ok(DeclaredBy::NoCode);
        };
        let account = cmd.resource_id.as_deref();
        let account = account
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| "The change names no account.".to_string())?;
        let project = self.config.suggestion.project_id;
        let kind = kind.to_policy_type();
        match check_change(&self.config.pool, project, kind, account, &cmd.command).await {
            Ok(ChangeCheck::NoChange) => Ok(DeclaredBy::NoCode),
            Ok(ChangeCheck::Listed(resource)) => {
                let declared_by = resource.declared_by();
                if let DeclaredBy::Code(code) = &declared_by {
                    cmd.managed_as_code = Some(code.clone());
                }
                Ok(declared_by)
            }
            Ok(ChangeCheck::Refused(why)) => Err(format!("{why} {NAME_IT_AS_LISTED}")),
            Err(error) => Err(format!(
                "Whether the account's inventory lists the resource this changes could not be read, so the change was neither run nor recorded: {error}"
            )),
        }
    }

    /// Keeps `cmd`, a change that would run now, for a person when `declared_by` asks for one:
    /// what the model is told of it. None when no code declares what it changes.
    pub(super) async fn hold_for_declaring_code(
        &self,
        cmd: &PlanCommand,
        declared_by: DeclaredBy,
    ) -> Option<RunToolOutcome> {
        let needs = match declared_by {
            DeclaredBy::NoCode => return None,
            DeclaredBy::Code(code) => {
                // A person asks for that pull request on the fix's card, never the model.
                let kind = cmd.resource_type.map(AiResourceType::as_str);
                let lasts_in_code =
                    kind.is_some_and(|kind| lasting_cloud_change(kind, &cmd.command).is_some());
                let in_code = if lasts_in_code {
                    " From the fix's card a person can also ask for a pull request to that code with the same change, so the next apply keeps it: say so in your summary."
                } else {
                    ""
                };
                NeedsAPerson {
                    why: format!("The resource this changes belongs to {code}, and OneUptime AI only proposes changes to resources declared as code: the next apply would put the old value back. It was NOT executed.{in_code}"),
                    instead: String::new(),
                    reason: format!("the resource is declared by {code}, and the next apply would put the old value back"),
                }
            }
            DeclaredBy::Unknown => NeedsAPerson {
                why: "OneUptime does not know all tags of the resource this changes, so it cannot tell whether code (Terraform, CloudFormation or another tool) declares it, and a person decides about the change. It was NOT executed. Say in your summary that the next apply would put the old value back if code declares it.".to_string(),
                instead: String::new(),
                reason: "OneUptime does not know all tags of the resource, so it cannot tell whether code declares it".to_string(),
            },
        };
        Some(self.leave_to_a_person(cmd.clone(), needs).await)
    }
}

#[cfg(test)]
#[path = "declared_resources_tests.rs"]
mod tests;
