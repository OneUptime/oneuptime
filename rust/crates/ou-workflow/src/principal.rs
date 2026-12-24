//! Who a run's steps act as, as Node's `WorkflowPrincipal` builds it: OneUptime's workflow
//! caller in the run's project, with what every member holds, and the project admin's
//! permissions by default (`WorkflowPrincipal.PERMISSION`) or what the workflow was given to
//! run as: the project owner's, or a custom role's rows (`getRunAsRows`).
//!
//! What a workflow runs as is given by a person or an API key, and checked against what the
//! giver holds now when each run starts (`WorkflowRunAsAuthority.resolveForRun`): the run's
//! [`RunAsGrant`]. Until a run's grant is resolved, a workflow given more than the default
//! does nothing with it: [`RunPrincipal::grant`] says so.
//!
//! A step never changes the project's API keys, single sign-on or SCIM settings, whatever the
//! workflow runs as, nor, by default, who has access to the project or its secrets
//! (`assertDoesNotChangeAccess`, `assertDoesNotChangeSecrets`): [`RunPrincipal::write_refusal`].

use ou_db_pg::props::WorkflowRunAsAudit;
use ou_db_pg::{
    InteractionProps, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::types::{WorkflowError, WorkflowRunAs};

/// The columns of a code repository that decide what the project's Runners run: its commands and
/// the Runner it picks (`CODE_REPOSITORY_COMMAND_COLUMNS`, `CODE_REPOSITORY_RUNNER_COLUMNS`).
const CODE_REPOSITORY_RUNNER_WORK_COLUMNS: [&str; 6] = [
    "setupCommand",
    "buildCommand",
    "testCommand",
    "runnerId",
    "runner",
    "isGlobalRunnerPicked",
];

/// Whether a create sets a code repository's command or picks its Runner (`setsCommand`,
/// `picksRunner`): a value that is not empty.
fn creates_runner_work(data: &Map<String, Value>) -> bool {
    let set = |value: Option<&Value>| match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Object(record)) if record.contains_key("_id") || record.contains_key("id") => {
            ou_db_pg::relation_id::read(&Value::Object(record.clone()))
                .is_some_and(|id| !id.trim().is_empty())
        }
        Some(_) => true,
    };
    [
        "setupCommand",
        "buildCommand",
        "testCommand",
        "runnerId",
        "runner",
    ]
    .iter()
    .any(|column| set(data.get(*column)))
}

/// The tables of who is in which team with which permissions (`TEAM_ACCESS_TABLES`).
pub const TEAM_ACCESS_TABLES: [&str; 6] = [
    "CustomRole",
    "CustomRolePermission",
    "Team",
    "TeamCustomRole",
    "TeamMember",
    "TeamPermission",
];

/// The tables of how people and programs sign in (`CREDENTIAL_ACCESS_TABLES`).
pub const CREDENTIAL_ACCESS_TABLES: [&str; 5] = [
    "ApiKey",
    "ApiKeyCustomRole",
    "ApiKeyPermission",
    "ProjectSCIM",
    "ProjectSSO",
];

/// The tables of the project's secrets, where OneUptime sends them, and what its runbooks run
/// (`SECRET_TABLES`).
pub const SECRET_TABLES: [&str; 4] = [
    "DataBiConnection",
    "MonitorSecret",
    "RunbookVariable",
    "ThreatIntelFeed",
];

/// What every signed-in member holds in a project, a run included
/// (`getDefaultUserTenantAccessPermission`, `withProjectUserPermission`).
const MEMBER_PERMISSIONS: [&str; 3] = ["CurrentUser", "UnAuthorizedSsoUser", "ProjectUser"];

/// What a run's caller holds everywhere (`getGlobalAccessPermission`).
const GLOBAL_PERMISSIONS: [&str; 4] = ["Public", "User", "CurrentUser", "AuthenticatedRequest"];

/// What a workflow run with the default permissions holds (`WorkflowPrincipal.PERMISSION`).
const DEFAULT_PERMISSION: &str = "ProjectAdmin";

/// Why a step does nothing in a project that is not its run's.
const NOT_THE_RUNS_PROJECT: &str =
    "This step is not of a run of this project, so OneUptime cannot tell what it may do here.";

/// What a workflow was given to run as (`WorkflowRunAs`), as its grant names it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RunAsKind {
    /// The default: a project admin's permissions.
    #[default]
    Default,
    /// The project owner's.
    ProjectOwner,
    /// A custom role's.
    CustomRole,
}

/// What a workflow step ran as, and with whose permissions, for audit attribution
/// (Node's `WorkflowRunAsAudit`, #9766).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunAsAudit {
    /// `"Default"`, `"ProjectOwner"`, or `"CustomRole"`.
    pub run_as: String,
    /// Custom role name when `run_as == "CustomRole"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_role_name: Option<String>,
    /// User UUID who granted the raised run-as setting (omitted when granted by an API key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given_by_user_id: Option<String>,
    /// API key UUID that granted the raised run-as setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given_by_api_key_id: Option<String>,
    /// Display name of the user or API key that granted the raised run-as setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given_by_name: Option<String>,
}

/// The same, as a step's caller carries it to the audit log.
impl From<RunAsAudit> for WorkflowRunAsAudit {
    fn from(audit: RunAsAudit) -> Self {
        Self {
            run_as: audit.run_as,
            custom_role_name: audit.custom_role_name,
            given_by_user_id: audit.given_by_user_id,
            given_by_api_key_id: audit.given_by_api_key_id,
            given_by_name: audit.given_by_name,
        }
    }
}

/// What a run acts with, its giver checked when it started (`WorkflowRunAsGrant`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunAsGrant {
    /// What the workflow runs as.
    pub run_as: RunAsKind,
    /// The custom role it runs as.
    pub custom_role_id: Option<String>,
    /// That role's name, as the run's log keeps it.
    pub custom_role_name: Option<String>,
    /// The rows that role gives a workflow (`WorkflowRunAsAuthority.getRoleRows`).
    pub role_permissions: Vec<UserPermission>,
    /// The person who gave it.
    pub given_by_user_id: Option<String>,
    /// The API key that gave it.
    pub given_by_api_key_id: Option<String>,
    /// The giver's name.
    pub given_by_name: Option<String>,
}

impl RunAsGrant {
    /// Whether it is more than the default (`WorkflowPrincipal.isRaised`).
    pub fn is_raised(&self) -> bool {
        self.run_as != RunAsKind::Default
    }

    /// What a step running with this grant ran as, for audit attribution
    /// (Node's `WorkflowPrincipal.getRunAsAudit`, #9766).
    pub fn audit(&self) -> RunAsAudit {
        if !self.is_raised() {
            return RunAsAudit {
                run_as: "Default".to_string(),
                ..RunAsAudit::default()
            };
        }
        let run_as = match self.run_as {
            RunAsKind::ProjectOwner => "ProjectOwner",
            RunAsKind::CustomRole => "CustomRole",
            RunAsKind::Default => "Default",
        };
        let custom_role_name = (self.run_as == RunAsKind::CustomRole)
            .then(|| self.custom_role_name.clone())
            .flatten()
            .filter(|name| !name.is_empty());
        let (given_by_api_key_id, given_by_user_id) = match &self.given_by_api_key_id {
            Some(id) if !id.is_empty() => (Some(id.clone()), None),
            _ => (
                None,
                self.given_by_user_id.clone().filter(|id| !id.is_empty()),
            ),
        };
        RunAsAudit {
            run_as: run_as.to_string(),
            custom_role_name,
            given_by_user_id,
            given_by_api_key_id,
            given_by_name: self.given_by_name.clone().filter(|name| !name.is_empty()),
        }
    }

    /// What a workflow that runs with it runs as, with the rows its custom role gave the run.
    pub fn runs_as(&self) -> WorkflowRunAs {
        match self.run_as {
            RunAsKind::Default => WorkflowRunAs::Default,
            RunAsKind::ProjectOwner => WorkflowRunAs::ProjectOwner,
            RunAsKind::CustomRole => WorkflowRunAs::CustomRole {
                role_id: self.custom_role_id.clone().unwrap_or_default(),
                role_name: self
                    .custom_role_name
                    .clone()
                    .filter(|name| !name.is_empty()),
                permissions: self.role_permissions.clone(),
            },
        }
    }

    /// The rows it adds to a member's (`getRunAsRows`).
    pub fn rows(&self) -> Vec<UserPermission> {
        match self.run_as {
            RunAsKind::Default => vec![project_wide(DEFAULT_PERMISSION)],
            RunAsKind::ProjectOwner => vec![project_wide("ProjectOwner")],
            RunAsKind::CustomRole => self
                .role_permissions
                .iter()
                .map(|row| UserPermission {
                    permission: row.permission.clone(),
                    label_ids: row.label_ids.clone(),
                    is_block_permission: false,
                    scope: row.scope,
                    team_id: None,
                    team_name: None,
                })
                .collect(),
        }
    }
}

/// A project-wide allow row of `permission`.
fn project_wide(permission: &str) -> UserPermission {
    UserPermission {
        scope: None,
        ..UserPermission::allow(permission)
    }
}

/// The write a step asks for (`DatabaseRequestType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepWrite {
    /// A record made.
    Create,
    /// A record changed.
    Update,
    /// A record deleted.
    Delete,
}

/// Who a run's steps act as (`WorkflowPrincipalOptions`), and the project's plan
/// (`CallerPlan.withPlan`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunPrincipal {
    /// The run's project.
    pub project_id: String,
    /// The running workflow.
    pub workflow_id: String,
    /// Its name, as audit records name it.
    pub workflow_name: Option<String>,
    /// What its settings say it runs as.
    pub run_as: WorkflowRunAs,
    /// What the run was resolved to act with when it started.
    pub grant: Option<RunAsGrant>,
    /// Audit metadata capturing what the run acted as and who granted raised permissions
    /// (Node's `WorkflowPrincipal.getRunAsAudit`, #9766).
    pub run_as_audit: Option<RunAsAudit>,
    /// The project's plan, when billing is on.
    pub plan: Option<PlanType>,
    /// Whether the project's subscription is unpaid.
    pub is_subscription_unpaid: bool,
}

impl RunPrincipal {
    /// What this run acted as, and with whose permissions, for audit attribution
    /// (Node's `WorkflowPrincipal.getRunAsAudit`).
    pub fn run_as_audit(&self) -> RunAsAudit {
        if let Some(audit) = &self.run_as_audit {
            return audit.clone();
        }
        self.grant
            .as_ref()
            .map(RunAsGrant::audit)
            .unwrap_or_else(|| RunAsAudit {
                run_as: "Default".to_string(),
                ..RunAsAudit::default()
            })
    }
    /// What the run acts with: the grant resolved when it started, or the default for a
    /// workflow that runs with it. A workflow given more whose run's grant was not resolved
    /// acts with nothing: it is refused why.
    pub fn grant(&self) -> Result<RunAsGrant, String> {
        match (&self.grant, self.run_as.is_raised()) {
            (Some(grant), _) => Ok(grant.clone()),
            (None, false) => Ok(RunAsGrant::default()),
            (None, true) => Err(format!(
                "This workflow runs as {}, and who gave it those permissions was not checked when this run started, so this step can't act with them.",
                run_as_title(&self.run_as)
            )),
        }
    }

    /// The caller a step of this run is in the project `project_id`, for whatever OneUptime does
    /// there for the step: it reads, starts and writes what this caller may, and nothing where
    /// this refuses - in another project than the run's, or before the run's grant is resolved.
    pub fn caller_in(&self, project_id: Uuid) -> Result<InteractionProps, WorkflowError> {
        let grant = self.grant().map_err(WorkflowError::StepRefused)?;
        let props = self.props(&grant);
        if props.normalized_tenant_id() == Some(project_id.to_string()) {
            return Ok(props);
        }
        Err(WorkflowError::StepRefused(NOT_THE_RUNS_PROJECT.to_string()))
    }

    /// The caller the run's steps are (`WorkflowPrincipal.getProps`). For the audit log alone, it
    /// also says what the run acts as and with whose permissions: no permission check reads that.
    pub fn props(&self, grant: &RunAsGrant) -> InteractionProps {
        let project_id = self.project_id.to_lowercase();
        let mut permissions: Vec<UserPermission> = MEMBER_PERMISSIONS
            .iter()
            .map(|permission| project_wide(permission))
            .collect();
        permissions.extend(grant.rows());
        let mut props = InteractionProps {
            tenant_id: Some(project_id.clone()),
            user_type: UserType::Workflow,
            user_global_access_permission: Some(UserGlobalAccessPermission {
                project_ids: vec![project_id.clone()],
                global_permissions: GLOBAL_PERMISSIONS.map(String::from).to_vec(),
            }),
            workflow_id: Some(self.workflow_id.to_lowercase()),
            workflow_name: self.workflow_name.clone(),
            workflow_run_as_audit: Some(grant.audit().into()),
            current_plan: self.plan,
            is_subscription_unpaid: self.is_subscription_unpaid,
            ..InteractionProps::default()
        };
        props.user_tenant_access_permission.insert(
            project_id,
            UserTenantAccessPermission {
                permissions,
                ..UserTenantAccessPermission::default()
            },
        );
        props
    }

    /// Why a step of this run may not make `write` to `table`, if it may not: never the
    /// project's sign-in settings; who has access, or its secrets, only when the workflow was
    /// given more than the default (`assertDoesNotChangeAccess`, `assertDoesNotChangeSecrets`).
    pub fn write_refusal(table: &str, write: StepWrite, grant: &RunAsGrant) -> Option<String> {
        let records = plural_name(table);
        let verb = match write {
            StepWrite::Create => "create",
            StepWrite::Update => "change",
            StepWrite::Delete => "delete",
        };
        if CREDENTIAL_ACCESS_TABLES.contains(&table) {
            return Some(format!(
                "Workflow steps never change the project's API keys, single sign-on or SCIM settings, whatever the workflow runs as, so they can't {verb} {records}. A person who manages them has to make this change."
            ));
        }
        if grant.is_raised() {
            return None;
        }
        let role = role_that_may(table, write);
        if TEAM_ACCESS_TABLES.contains(&table) {
            return Some(format!(
                "Workflows that run with the default permissions don't change who has access to this project, so this step can't {verb} {records}. To let this workflow do it, choose what it runs as in its Settings: Project Owner, or {role}."
            ));
        }
        if SECRET_TABLES.contains(&table) {
            return Some(format!(
                "Workflows that run with the default permissions don't change the project's secrets, where OneUptime sends them, or what its runbooks run, so this step can't {verb} {records}. To let this workflow do it, choose what it runs as in its Settings: Project Owner, or {role}."
            ));
        }
        None
    }
}

/// Why a step of a run with the default permissions may not write `data` to `table`, if it may not
/// (`CodeRepositoryService.assertWorkflowDoesNotWriteWhatRunnersRun`): such a workflow acts as a
/// Project Admin, and a Project Member may build one, so it would let its builder set a code
/// repository's command, or pick its Runner, which they may not as a person. A create is held
/// when it sets one; a change when it writes any of the columns, a clear included.
pub fn runner_work_refusal(
    table: &str,
    write: StepWrite,
    grant: &RunAsGrant,
    data: &Map<String, Value>,
) -> Option<String> {
    if table != "CodeRepository" || grant.is_raised() {
        return None;
    }
    let (writes, verb) = match write {
        StepWrite::Create => (creates_runner_work(data), "create"),
        StepWrite::Update => (
            CODE_REPOSITORY_RUNNER_WORK_COLUMNS
                .iter()
                .any(|column| data.contains_key(*column)),
            "change",
        ),
        StepWrite::Delete => (false, "delete"),
    };
    writes.then(|| format!(
        "Workflows that run with the default permissions don't change what the project's Runners run, so this step can't {verb} a code repository's setup, build or test commands or its Runner. To let this workflow do it, choose what it runs as in its Settings: Project Owner, or a custom role that has Edit Runbook or Runbook Admin as well as the repository's own permissions."
    ))
}

/// What a refusal calls a setting (`WorkflowRunAsChoice`'s title).
fn run_as_title(run_as: &WorkflowRunAs) -> String {
    match run_as {
        WorkflowRunAs::CustomRole {
            role_name: Some(name),
            ..
        } if !name.is_empty() => format!("the custom role {name}"),
        WorkflowRunAs::CustomRole { .. } => "a custom role".to_string(),
        _ => "Project Owner".to_string(),
    }
}

/// A table's records, as a refusal names them (`pluralName`).
fn plural_name(table: &str) -> &str {
    ou_db_pg::find_table(table).map_or(table, |table| table.plural_name)
}

/// The custom role a refusal says may make a write (`getRoleThatMay`): one that has any of
/// the write's permissions but the project roles, by the titles Node gives them, in the order
/// the model declares them.
fn role_that_may(table: &str, write: StepWrite) -> String {
    let titles = WRITE_TITLES
        .iter()
        .find(|(name, _)| *name == table)
        .map(|(_, titles)| titles[write as usize])
        .unwrap_or_default();
    format!("a custom role that has {}", titles.join(" or "))
}

/// The titles of what may create, change and delete each record a workflow with the default
/// permissions may not, but the project roles.
const WRITE_TITLES: [(&str, [&[&str]; 3]); 10] = [
    (
        "CustomRole",
        [
            &["Edit Team Permissions"],
            &["Edit Team Permissions"],
            &["Edit Team Permissions"],
        ],
    ),
    (
        "CustomRolePermission",
        [
            &["Edit Team Permissions"],
            &["Edit Team Permissions"],
            &["Edit Team Permissions"],
        ],
    ),
    ("Team", [&["Create Team"], &["Edit Team"], &["Delete Team"]]),
    (
        "TeamCustomRole",
        [
            &["Edit Team Permissions"],
            &["Edit Team Permissions"],
            &["Delete Team", "Edit Team Permissions"],
        ],
    ),
    (
        "TeamMember",
        [
            &["Invite New Members"],
            &["Invite New Members", "Edit Team", "Logged in User"],
            &["Delete Team", "Remove Team Members"],
        ],
    ),
    (
        "TeamPermission",
        [
            &["Edit Team Permissions"],
            &["Edit Team Permissions"],
            &["Delete Team", "Edit Team Permissions"],
        ],
    ),
    (
        "DataBiConnection",
        [
            &["Telemetry Admin", "Create Data Asset"],
            &["Telemetry Admin", "Edit Data Asset"],
            &["Telemetry Admin", "Delete Data Asset"],
        ],
    ),
    (
        "MonitorSecret",
        [
            &["Create Monitor Secret"],
            &["Edit Monitor Secret"],
            &["Delete Monitor Secret"],
        ],
    ),
    (
        "RunbookVariable",
        [
            &["Create Runbook Variable"],
            &["Edit Runbook Variable"],
            &["Delete Runbook Variable"],
        ],
    ),
    (
        "ThreatIntelFeed",
        [
            &[
                "Security Admin",
                "Security Member",
                "Create Threat Intel Feed",
            ],
            &[
                "Security Admin",
                "Security Member",
                "Edit Threat Intel Feed",
            ],
            &[
                "Security Admin",
                "Security Member",
                "Delete Threat Intel Feed",
            ],
        ],
    ),
];
