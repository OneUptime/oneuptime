//! What a playbook's step can do (`Types/SecurityPlaybook/SecurityPlaybookAction.ts`): each action
//! by the name a step stores, what it is called, whether it disrupts somebody, and, for one that
//! contains, the product it acts through, what it acts on and what it undoes.

use ou_domain_platform::security_signals::entities::{
    ENTITY_CONTAINER, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_USER,
};

/// What sort of step an action is (`SecurityPlaybookActionCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionCategory {
    /// It changes the case.
    Case,
    /// It looks something up.
    Investigate,
    /// It tells people.
    Notify,
    /// It pages, or declares an incident.
    Escalate,
    /// It contains an attacker or an account, or undoes that.
    Contain,
    /// It starts something else.
    Automate,
    /// It changes which steps run.
    FlowControl,
}

/// An action and what OneUptime says of it (`SecurityPlaybookActionDefinition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionDefinition {
    /// The action.
    pub action: PlaybookAction,
    /// What it is called.
    pub title: &'static str,
    /// What sort of step it is.
    pub category: ActionCategory,
    /// Whether it waits for approval unless a Security Admin turned that off.
    pub is_disruptive: bool,
    /// The connected product it acts through, by what connections store.
    pub connection_provider: Option<&'static str>,
    /// The kind of entity it acts on.
    pub entity_type: Option<&'static str>,
    /// The action it undoes.
    pub undoes: Option<PlaybookAction>,
}

macro_rules! actions {
    ($($action:ident = $name:literal, $title:literal, $category:ident $(, $extra:ident)*;)*) => {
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

            const fn category(self) -> ActionCategory {
                match self {
                    $(Self::$action => ActionCategory::$category,)*
                }
            }
        }
    };
}

actions! {
    AssignCase = "Assign Case", "Assign the case", Case;
    SetCasePriority = "Set Case Priority", "Set the priority", Case;
    SetCaseStatus = "Set Case Status", "Set the status", Case;
    AddCaseNote = "Add Case Note", "Add a note", Case;
    AddCaseLabels = "Add Case Labels", "Add labels", Case;
    AddCaseTasks = "Add Case Tasks", "Add tasks", Case;
    CheckThreatIntel = "Check Threat Intel", "Check entities against threat intel", Investigate;
    LookUpEntityActivity = "Look Up Entity Activity", "Look up entity activity", Investigate;
    PreserveEvidence = "Preserve Evidence", "Preserve the evidence", Investigate;
    EmailPeople = "Email People", "Email people", Notify;
    NotifyDataStoreOwners = "Notify Data Store Owners", "Notify data store owners", Notify;
    PostToSlack = "Post to Slack", "Post to Slack", Notify;
    PostToMicrosoftTeams = "Post to Microsoft Teams", "Post to Microsoft Teams", Notify;
    PostStatusPageAnnouncement = "Post Status Page Announcement", "Post a status page announcement", Notify;
    PageOnCall = "Page On-Call", "Page on-call", Escalate;
    DeclareIncident = "Declare Incident", "Declare an incident", Escalate;
    SuspendOktaUser = "Suspend Okta User", "Suspend the user in Okta", Contain;
    EndOktaSessions = "End Okta Sessions", "End the user's Okta sessions", Contain;
    ContainCrowdStrikeHost = "Contain CrowdStrike Host", "Contain the host in CrowdStrike", Contain;
    IsolateDefenderDevice = "Isolate Defender Device", "Isolate the device in Microsoft Defender", Contain;
    QuarantineNeuVectorWorkload = "Quarantine NeuVector Workload", "Quarantine the container in NeuVector", Contain;
    DisableEntraIdUser = "Disable Entra ID User", "Disable the user in Microsoft Entra ID", Contain;
    SignOutEntraIdUser = "Sign Out Entra ID User", "Sign the user out of Microsoft Entra ID", Contain;
    SuspendGoogleWorkspaceUser = "Suspend Google Workspace User", "Suspend the user in Google Workspace", Contain;
    SignOutGoogleWorkspaceUser = "Sign Out Google Workspace User", "Sign the user out of Google Workspace", Contain;
    UnsuspendOktaUser = "Unsuspend Okta User", "Unsuspend the user in Okta", Contain;
    LiftCrowdStrikeContainment = "Lift CrowdStrike Containment", "Lift containment in CrowdStrike", Contain;
    ReleaseDefenderDevice = "Release Defender Device", "Release the device in Microsoft Defender", Contain;
    UnquarantineNeuVectorWorkload = "Unquarantine NeuVector Workload", "Release the container in NeuVector", Contain;
    EnableEntraIdUser = "Enable Entra ID User", "Enable the user in Microsoft Entra ID", Contain;
    UnsuspendGoogleWorkspaceUser = "Unsuspend Google Workspace User", "Unsuspend the user in Google Workspace", Contain;
    BlockDataStorePublicAccess = "Block Data Store Public Access", "Block public access to data stores", Contain;
    RevokeDataStoreSharing = "Revoke Data Store Sharing", "Revoke data store sharing", Contain;
    BlockAddress = "Block Address", "Block the address", Contain;
    LiftAddressBlock = "Lift Address Block", "Lift the block on the address", Contain;
    SendWebhook = "Send Webhook", "Send a webhook", Automate;
    RunWorkflow = "Run Workflow", "Run a workflow", Automate;
    RunRunbook = "Run Runbook", "Run a runbook", Automate;
    FixWithAi = "Fix With AI", "Fix the code with AI", Automate;
    StopRun = "Stop Run", "Stop the run", FlowControl;
}

const OKTA: &str = "okta";
const CROWDSTRIKE: &str = "crowdstrike-falcon";
const DEFENDER: &str = "microsoft-defender-xdr";
const NEUVECTOR: &str = "neuvector";
const ENTRA_ID: &str = "microsoft-entra-id";
const GOOGLE_WORKSPACE: &str = "google-workspace";

impl PlaybookAction {
    /// The action a step stores as `name` (`isSecurityPlaybookActionType`).
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|action| action.as_str() == name)
    }

    /// What OneUptime says of it (`getSecurityPlaybookAction`).
    pub fn definition(self) -> ActionDefinition {
        let (connection_provider, entity_type) = match self {
            Self::SuspendOktaUser | Self::EndOktaSessions | Self::UnsuspendOktaUser => {
                (Some(OKTA), Some(ENTITY_USER))
            }
            Self::ContainCrowdStrikeHost | Self::LiftCrowdStrikeContainment => {
                (Some(CROWDSTRIKE), Some(ENTITY_HOST))
            }
            Self::IsolateDefenderDevice | Self::ReleaseDefenderDevice => {
                (Some(DEFENDER), Some(ENTITY_HOST))
            }
            Self::QuarantineNeuVectorWorkload | Self::UnquarantineNeuVectorWorkload => {
                (Some(NEUVECTOR), Some(ENTITY_CONTAINER))
            }
            Self::DisableEntraIdUser | Self::SignOutEntraIdUser | Self::EnableEntraIdUser => {
                (Some(ENTRA_ID), Some(ENTITY_USER))
            }
            Self::SuspendGoogleWorkspaceUser
            | Self::SignOutGoogleWorkspaceUser
            | Self::UnsuspendGoogleWorkspaceUser => (Some(GOOGLE_WORKSPACE), Some(ENTITY_USER)),
            Self::BlockAddress | Self::LiftAddressBlock => (None, Some(ENTITY_IP_ADDRESS)),
            _ => (None, None),
        };
        let undoes = match self {
            Self::UnsuspendOktaUser => Some(Self::SuspendOktaUser),
            Self::LiftCrowdStrikeContainment => Some(Self::ContainCrowdStrikeHost),
            Self::ReleaseDefenderDevice => Some(Self::IsolateDefenderDevice),
            Self::UnquarantineNeuVectorWorkload => Some(Self::QuarantineNeuVectorWorkload),
            Self::EnableEntraIdUser => Some(Self::DisableEntraIdUser),
            Self::UnsuspendGoogleWorkspaceUser => Some(Self::SuspendGoogleWorkspaceUser),
            Self::LiftAddressBlock => Some(Self::BlockAddress),
            _ => None,
        };
        ActionDefinition {
            action: self,
            title: self.title(),
            category: self.category(),
            // What contains an account, a host, a container or an address, and is no undo.
            is_disruptive: entity_type.is_some() && undoes.is_none(),
            connection_provider,
            entity_type,
            undoes,
        }
    }

    /// The kind of entity a containment acts on (`actsOnSecurityEntities`).
    pub fn acts_on(self) -> Option<&'static str> {
        let definition = self.definition();
        definition
            .entity_type
            .filter(|_| definition.category == ActionCategory::Contain)
    }

    /// The action that undoes this one (`getSecurityPlaybookUndoAction`).
    pub fn undone_by(self) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|action| action.definition().undoes == Some(self))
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
    fn every_action_is_the_one_a_playbook_is_saved_with() {
        let saved = ou_model_hooks::security_playbook::PLAYBOOK_ACTIONS;
        assert_eq!(saved.len(), PlaybookAction::ALL.len());
        for known in saved {
            let action = PlaybookAction::parse(known.action).map(PlaybookAction::definition);
            assert_eq!(action.map(|action| action.title), Some(known.title));
            assert_eq!(
                action.map(|action| action.is_disruptive),
                Some(known.is_disruptive)
            );
            assert_eq!(
                action.and_then(|action| action.connection_provider),
                known.connection_provider
            );
        }
    }

    #[test]
    fn what_disrupts_somebody_is_what_contains_and_not_what_undoes_it() {
        let disruptive: Vec<&str> = PlaybookAction::ALL
            .iter()
            .filter(|action| action.definition().is_disruptive)
            .map(|action| action.as_str())
            .collect();
        assert_eq!(
            disruptive,
            [
                "Suspend Okta User",
                "End Okta Sessions",
                "Contain CrowdStrike Host",
                "Isolate Defender Device",
                "Quarantine NeuVector Workload",
                "Disable Entra ID User",
                "Sign Out Entra ID User",
                "Suspend Google Workspace User",
                "Sign Out Google Workspace User",
                "Block Address",
            ]
        );
        assert_eq!(
            PlaybookAction::BlockAddress.undone_by(),
            Some(PlaybookAction::LiftAddressBlock)
        );
        assert_eq!(PlaybookAction::EndOktaSessions.undone_by(), None);
        assert_eq!(PlaybookAction::BlockDataStorePublicAccess.acts_on(), None);
    }
}
