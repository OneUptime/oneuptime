//! Who may approve or dismiss a fix (what Node's `RemediationApproval` asks of the person).
//!
//! A fix runs as OneUptime, so its approval is where a person's own permissions count. They read
//! the fix, and may start runbook executions in its project. A fix of a private incident or
//! alert is decided only with the permissions of the teams and people that own the record. A fix
//! that runs a runbook is approved only by someone whose permission to run runbooks reaches it.
//! And a fix of commands is approved only by someone who may change each cluster and each
//! resource the commands change, as an edit of it would be decided.

use std::collections::HashSet;

use ou_db_pg::record_privacy::kind_of;
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps, PgService};
use ou_model_hooks::runbook_access::{check_may_start, RUNBOOK_RUN_REFUSED_MESSAGE};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::command_plan::{CommandPlan, CommandStepType, PlanCommand};
use super::suggestion::Subject;
use super::DEFAULT_PRODUCT_NAME;
use crate::hooks::table;
use crate::pipelines::holds_any_permission;
use crate::provider_test::READ_ONLY_CREDENTIAL_MESSAGE;

/// The permissions that start runbook executions, and so decide about fixes
/// (`RUNBOOK_RUN_PERMISSIONS`).
pub const RUNBOOK_RUN_PERMISSIONS: [&str; 6] = [
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
];

/// What a person decides about a fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// It runs.
    Approve,
    /// It never does.
    Dismiss,
}

impl Decision {
    fn action(self) -> &'static str {
        match self {
            Self::Approve => "approve this fix",
            Self::Dismiss => "dismiss this fix",
        }
    }

    /// What somebody who may start no runbook execution is told (`RUNBOOK_RUN_REFUSED_MESSAGE`,
    /// `FIX_DISMISS_REFUSED_MESSAGE`).
    fn refusal(self) -> &'static str {
        match self {
            Self::Approve => RUNBOOK_RUN_REFUSED_MESSAGE,
            Self::Dismiss => "You do not have permission to dismiss this fix. Dismissing a fix needs the same permission as approving one: starting runbook executions in this project.",
        }
    }
}

/// A person, with the service that says what their permissions reach.
#[derive(Debug, Clone, Copy)]
pub struct Person<'a> {
    /// What their permissions are asked of.
    pub service: &'a PgService,
    /// Who they are, and what they were given.
    pub props: &'a InteractionProps,
}

/// Why an approval with no person behind it is refused, by the installation's own name: a fix is
/// approved by someone, and two approvals are two different people
/// (`getApproverMustBeAPersonMessage`).
pub(crate) fn approver_must_be_a_person_message(product_name: &str) -> String {
    format!("A fix is approved by a person signed in to {product_name}, so nothing was done.")
}

/// Who approves a fix.
#[derive(Debug, Clone, Copy)]
pub enum Approver<'a> {
    /// A person signed in: the fix is held to what they may do.
    Person(Person<'a>),
    /// The caller of a router that asks nobody to sign in, as some tests mount one: all that is
    /// known is the user id the request names.
    NotSignedIn(Option<Uuid>),
}

impl Approver<'_> {
    /// What tells the audit log what their approval starts: nothing where nobody signs in.
    pub(crate) fn records(&self) -> Option<&PgService> {
        match self {
            Self::NotSignedIn(_) => None,
            Self::Person(person) => Some(person.service),
        }
    }

    /// Whose approval it is. A person's is their own: an API key approves nothing.
    pub fn user_id(&self) -> Result<Option<Uuid>, DbError> {
        match self {
            Self::NotSignedIn(user_id) => Ok(*user_id),
            Self::Person(person) => person
                .props
                .user_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok())
                .map(Some)
                .ok_or_else(|| {
                    DbError::BadData(approver_must_be_a_person_message(DEFAULT_PRODUCT_NAME))
                }),
        }
    }

    /// Refuses the approval of the fix `id` of `project_id`, for `subject`, where the person may
    /// not give it ([`Person::assert_may_decide`]).
    pub async fn assert_may_approve(
        &self,
        project_id: Uuid,
        id: Uuid,
        subject: Option<Subject>,
    ) -> Result<(), DbError> {
        match self {
            Self::NotSignedIn(_) => Ok(()),
            Self::Person(person) => {
                person
                    .assert_may_decide(Decision::Approve, project_id, id, subject)
                    .await
            }
        }
    }

    /// Refuses the approval of a fix that runs `runbook` where the person may not run it
    /// ([`Person::assert_may_run`]).
    pub async fn assert_may_run(&self, project_id: Uuid, runbook: Uuid) -> Result<(), DbError> {
        match self {
            Self::NotSignedIn(_) => Ok(()),
            Self::Person(person) => person.assert_may_run(project_id, runbook).await,
        }
    }

    /// Refuses the approval of `plan` where the person may not change what its commands do
    /// ([`Person::assert_may_change_what`]).
    pub async fn assert_may_change_what(
        &self,
        project_id: Uuid,
        plan: &CommandPlan,
    ) -> Result<(), DbError> {
        match self {
            Self::NotSignedIn(_) => Ok(()),
            Self::Person(person) => person.assert_may_change_what(project_id, plan).await,
        }
    }
}

/// What somebody who does not read a fix is told: no more than of one that does not exist.
pub fn fix_not_found(id: &str) -> String {
    format!("Auto-remediation suggestion '{id}' not found.")
}

impl Person<'_> {
    /// Whether every project's permissions are theirs.
    fn may_do_everything(&self) -> bool {
        self.props.is_root || self.props.is_master_admin
    }

    /// Them, in the project `project_id`: that is where their permissions are read.
    fn props_in(&self, project_id: Uuid) -> InteractionProps {
        InteractionProps {
            tenant_id: Some(project_id.to_string()),
            is_multi_tenant_request: false,
            ..self.props.clone()
        }
    }

    /// Refuses `decision` about the fix `id` of `project_id`, for `subject`, unless they read the
    /// fix, may start runbook executions there, and reach its incident or alert
    /// (`findAccessibleSuggestion`, `assertCanExecuteRunbooks`, `assertReachesFixSubject`).
    pub async fn assert_may_decide(
        &self,
        decision: Decision,
        project_id: Uuid,
        id: Uuid,
        subject: Option<Subject>,
    ) -> Result<(), DbError> {
        if self.props.is_read_only_credential {
            return Err(DbError::Forbidden(READ_ONLY_CREDENTIAL_MESSAGE.to_string()));
        }
        let props = self.props_in(project_id);
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let fixes = table("AutoRemediationSuggestion")?;
        let is_read = match self
            .service
            .find_one_by_id(fixes, id, Some(&select), &props)
            .await
        {
            Ok(fix) => fix.is_some(),
            Err(error) if is_a_no(&error) => false,
            Err(error) => return Err(error),
        };
        if !is_read {
            return Err(DbError::NotFound(fix_not_found(&id.to_string())));
        }
        if self.may_do_everything() {
            return Ok(());
        }
        if !holds_any_permission(&props, &project_id.to_string(), &RUNBOOK_RUN_PERMISSIONS) {
            return Err(DbError::NotAuthorized(decision.refusal().to_string()));
        }
        let (record, id) = match subject {
            Some(Subject::Incident(id)) => ("Incident", id),
            Some(Subject::Alert(id)) => ("Alert", id),
            None => return Ok(()),
        };
        let Some(kind) = kind_of(record) else {
            return Ok(());
        };
        let runs = table("RunbookExecution")?;
        let is_reached = self
            .service
            .private_record_reached(runs, DatabaseRequestType::Create, id, kind, &props)
            .await?;
        if is_reached {
            return Ok(());
        }
        Err(DbError::NotAuthorized(format!(
            "You do not have permission to {}. This {} is private, so it is changed only with the permissions of the teams that own it and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner.",
            decision.action(),
            kind.noun
        )))
    }

    /// Refuses unless their permission to run runbooks reaches `runbook`
    /// (`RunbookRunAccess.assertMayStart`).
    pub async fn assert_may_run(&self, project_id: Uuid, runbook: Uuid) -> Result<(), DbError> {
        let props = self.props_in(project_id);
        check_may_start(self.service, project_id, runbook, &props).await
    }

    /// Refuses unless they may change every cluster and every resource the commands of `plan`
    /// change, each asked about once (`assertApproverMayChangeClusters`,
    /// `assertApproverMayChangeResources`).
    pub async fn assert_may_change_what(
        &self,
        project_id: Uuid,
        plan: &CommandPlan,
    ) -> Result<(), DbError> {
        if self.props.is_read_only_credential {
            return Err(DbError::Forbidden(READ_ONLY_CREDENTIAL_MESSAGE.to_string()));
        }
        let props = self.props_in(project_id);
        let mut asked: HashSet<(&str, Uuid)> = HashSet::new();
        for command in &plan.commands {
            let Some(place) = Place::of(command)? else {
                continue;
            };
            if self.may_do_everything() || !asked.insert((place.table, place.id)) {
                continue;
            }
            if !self.may_change(&place, project_id, &props).await? {
                return Err(DbError::NotAuthorized(place.refusal));
            }
        }
        Ok(())
    }

    /// Whether an edit of `place` they made would change it.
    async fn may_change(
        &self,
        place: &Place,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        let select = ["_id", "projectId"]
            .into_iter()
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let found = self
            .service
            .find_one_updatable_by_id(table(place.table)?, place.id, &select, props)
            .await;
        match found {
            Ok(row) => Ok(row.is_some_and(|row| row.get("projectId") == Some(&json!(project_id)))),
            Err(error) if is_a_no(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

/// Whether `error` says a person may not, rather than that nobody could tell.
fn is_a_no(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::NotAuthenticated(_)
            | DbError::NotFound(_)
            | DbError::Forbidden(_)
    )
}

/// Where a command makes its change: the row of it, and what somebody who may not edit that is
/// told.
struct Place {
    table: &'static str,
    id: Uuid,
    refusal: String,
}

impl Place {
    /// The cluster or the resource `command` changes; none for a shell command, which is a
    /// Runner's.
    fn of(command: &PlanCommand) -> Result<Option<Self>, DbError> {
        let refusal = |what: String, noun: &str| {
            format!("You do not have permission to edit {what}, so you cannot approve an AI plan that changes it. Ask someone who may edit the {noun} to approve it, or dismiss the suggestion.")
        };
        let without_a_place = |kind: &str, place: &str| {
            DbError::BadData(format!(
                "Command {} is a {kind} command with no {place}, so this plan cannot be run. Dismiss it and let a new suggestion be composed.",
                command.sequence
            ))
        };
        let id_of = |id: &Option<String>| id.as_deref().and_then(|id| Uuid::parse_str(id).ok());
        match command.step_type {
            CommandStepType::Kubectl => {
                let id = id_of(&command.kubernetes_cluster_id)
                    .ok_or_else(|| without_a_place("kubectl", "cluster"))?;
                let name = command
                    .kubernetes_cluster_name_snapshot
                    .as_ref()
                    .map_or_else(
                        || "this Kubernetes cluster".to_string(),
                        |name| format!("Kubernetes cluster \"{name}\""),
                    );
                Ok(Some(Self {
                    table: "KubernetesCluster",
                    id,
                    refusal: refusal(name, "cluster"),
                }))
            }
            CommandStepType::ResourceCommand => {
                let kind = command
                    .resource_type
                    .ok_or_else(|| without_a_place("resource", "resource"))?;
                let id = id_of(&command.resource_id)
                    .ok_or_else(|| without_a_place("resource", "resource"))?;
                Ok(Some(Self {
                    table: kind.table(),
                    id,
                    refusal: refusal(format!("this {}", kind.noun()), kind.noun()),
                }))
            }
            CommandStepType::Bash | CommandStepType::Ssh => Ok(None),
        }
    }
}
