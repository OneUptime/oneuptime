//! What a playbook's step can do (`Types/SecurityPlaybook/SecurityPlaybookAction.ts`): each action
//! by the name a step stores, and what it is called. Whether one needs approval, and what it acts
//! through, is the step's own, as the rules a playbook is saved by read it
//! ([`ou_model_hooks::security_playbook`]).

macro_rules! actions {
    ($($action:ident = $name:literal, $title:literal;)*) => {
        /// What a step does, by the name it stores (`SecurityPlaybookActionType`).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[allow(missing_docs)]
        pub enum PlaybookAction {
            $($action,)*
        }

        impl PlaybookAction {
            /// Every action, as the editor lists them.
            pub const ALL: &'static [Self] = &[$(Self::$action,)*];

            /// What a step stores.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$action => $name,)*
                }
            }

            /// What it is called (`getStepTitle`).
            pub const fn title(self) -> &'static str {
                match self {
                    $(Self::$action => $title,)*
                }
            }
        }
    };
}

actions! {
    AssignCase = "Assign Case", "Assign the case";
    SetCasePriority = "Set Case Priority", "Set the priority";
    SetCaseStatus = "Set Case Status", "Set the status";
    AddCaseNote = "Add Case Note", "Add a note";
    AddCaseLabels = "Add Case Labels", "Add labels";
    AddCaseTasks = "Add Case Tasks", "Add tasks";
    CheckThreatIntel = "Check Threat Intel", "Check entities against threat intel";
    LookUpEntityActivity = "Look Up Entity Activity", "Look up entity activity";
    PreserveEvidence = "Preserve Evidence", "Preserve the evidence";
    EmailPeople = "Email People", "Email people";
    NotifyDataStoreOwners = "Notify Data Store Owners", "Notify data store owners";
    PostToSlack = "Post to Slack", "Post to Slack";
    PostToMicrosoftTeams = "Post to Microsoft Teams", "Post to Microsoft Teams";
    PostStatusPageAnnouncement = "Post Status Page Announcement", "Post a status page announcement";
    PageOnCall = "Page On-Call", "Page on-call";
    DeclareIncident = "Declare Incident", "Declare an incident";
    SuspendOktaUser = "Suspend Okta User", "Suspend the user in Okta";
    EndOktaSessions = "End Okta Sessions", "End the user's Okta sessions";
    ContainCrowdStrikeHost = "Contain CrowdStrike Host", "Contain the host in CrowdStrike";
    IsolateDefenderDevice = "Isolate Defender Device", "Isolate the device in Microsoft Defender";
    QuarantineNeuVectorWorkload = "Quarantine NeuVector Workload", "Quarantine the container in NeuVector";
    DisableEntraIdUser = "Disable Entra ID User", "Disable the user in Microsoft Entra ID";
    SignOutEntraIdUser = "Sign Out Entra ID User", "Sign the user out of Microsoft Entra ID";
    SuspendGoogleWorkspaceUser = "Suspend Google Workspace User", "Suspend the user in Google Workspace";
    SignOutGoogleWorkspaceUser = "Sign Out Google Workspace User", "Sign the user out of Google Workspace";
    UnsuspendOktaUser = "Unsuspend Okta User", "Unsuspend the user in Okta";
    LiftCrowdStrikeContainment = "Lift CrowdStrike Containment", "Lift containment in CrowdStrike";
    ReleaseDefenderDevice = "Release Defender Device", "Release the device in Microsoft Defender";
    UnquarantineNeuVectorWorkload = "Unquarantine NeuVector Workload", "Release the container in NeuVector";
    EnableEntraIdUser = "Enable Entra ID User", "Enable the user in Microsoft Entra ID";
    UnsuspendGoogleWorkspaceUser = "Unsuspend Google Workspace User", "Unsuspend the user in Google Workspace";
    BlockDataStorePublicAccess = "Block Data Store Public Access", "Block public access to data stores";
    RevokeDataStoreSharing = "Revoke Data Store Sharing", "Revoke data store sharing";
    BlockAddress = "Block Address", "Block the address";
    LiftAddressBlock = "Lift Address Block", "Lift the block on the address";
    SendWebhook = "Send Webhook", "Send a webhook";
    RunWorkflow = "Run Workflow", "Run a workflow";
    RunRunbook = "Run Runbook", "Run a runbook";
    FixWithAi = "Fix With AI", "Fix the code with AI";
    StopRun = "Stop Run", "Stop the run";
}

impl PlaybookAction {
    /// The action a step stores as `name` (`isSecurityPlaybookActionType`).
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|action| action.as_str() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_is_read_by_the_name_a_step_stores() {
        assert_eq!(PlaybookAction::ALL.len(), 40);
        for action in PlaybookAction::ALL {
            assert_eq!(PlaybookAction::parse(action.as_str()), Some(*action));
        }
        assert_eq!(PlaybookAction::parse("Delete Everything"), None);
    }

    #[test]
    fn every_action_is_one_a_playbook_is_saved_with_by_its_title() {
        let saved = ou_model_hooks::security_playbook::PLAYBOOK_ACTIONS;
        assert_eq!(saved.len(), PlaybookAction::ALL.len());
        for known in saved {
            assert_eq!(
                PlaybookAction::parse(known.action).map(PlaybookAction::title),
                Some(known.title)
            );
        }
    }
}
