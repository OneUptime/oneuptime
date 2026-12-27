//! The incident role an on-call policy gives the people it pages
//! (`OnCallDutyPolicy.incidentRoleId`, Node's `OnCallPolicyIncidentRole`): an incident's roles
//! then list who is on call for it, however it was declared.
//!
//! Everybody the policy pages about an incident or an incident episode is given the role, at
//! every level, also somebody whose page was merged into an open one of another run. An
//! observer is not: they are kept informed, not pulled into the response. Nobody is given it who
//! is no member of the project, and nobody twice. A role that takes one person goes to the first
//! who is paged while nobody holds it. The incident's feed names the policy, and the person is
//! sent nothing about the role: their page told them of the incident. The hooks of an episode's
//! roles carry it into the episode's incidents.

use super::episode_roles::EPISODE_ROLES;
use super::incident_roles::INCIDENT_ROLES;
use super::role_feed_text::RoleCause;
use super::roles::{IncidentRole, RoleTable};
use super::{columns, find_rows, id_of, is_project_member, object, table};
use crate::escalation::{ExecutionLogRecord, TriggeredRecordKind};
use ou_db_pg::{DbError, HookContext, InteractionProps, PgService};
use serde_json::{json, Value};

/// Whom a level of a policy paged, in the order it did, and about what.
#[derive(Debug, Clone)]
pub(crate) struct PagedByPolicy {
    project_id: String,
    policy_id: String,
    people: Vec<String>,
    record_id: String,
    /// Where the record's roles are.
    roles: &'static RoleTable,
}

impl PagedByPolicy {
    /// `people`, whom a level of `run` paged. `None` for a run that gives nobody a role: of no
    /// policy, about no incident, for observers, or a test.
    pub(crate) fn of(run: &ExecutionLogRecord, people: &[String]) -> Option<Self> {
        let roles = match run.record_kind {
            TriggeredRecordKind::Incident => &INCIDENT_ROLES,
            TriggeredRecordKind::IncidentEpisode => &EPISODE_ROLES,
            TriggeredRecordKind::Alert
            | TriggeredRecordKind::AlertEpisode
            | TriggeredRecordKind::TestPage => return None,
        };
        let gives_none = run.is_observer_page
            || run.is_test_page
            || people.is_empty()
            || run.on_call_duty_policy_id.trim().is_empty();
        (!gives_none).then(|| Self {
            project_id: run.project_id.clone(),
            policy_id: run.on_call_duty_policy_id.clone(),
            people: people.to_vec(),
            record_id: run.record_id.clone(),
            roles,
        })
    }

    /// Gives them the role their policy gives, if it gives one. What fails is logged: they were
    /// paged all the same.
    pub(crate) async fn give_role(self, service: &PgService) {
        if let Err(error) = self.try_to_give_role(service).await {
            self.log("the people it paged", &error);
        }
    }

    fn log(&self, whom: &str, error: &DbError) {
        tracing::error!(
            project_id = %self.project_id,
            on_call_duty_policy_id = %self.policy_id,
            record_id = %self.record_id,
            whom,
            %error,
            "An on-call policy could not give somebody its incident role"
        );
    }

    async fn try_to_give_role(&self, service: &PgService) -> Result<(), DbError> {
        let ctx = HookContext {
            service,
            table: table(self.roles.table)?,
        };
        let Some((role, cause)) = self.role(ctx).await? else {
            return Ok(());
        };
        for person in &self.people {
            if let Err(error) = self.give_to(ctx, person, &role, &cause).await {
                self.log(person, &error);
            }
        }
        Ok(())
    }

    /// The role the policy gives, and why: the policy. `None` when it gives none, or either is
    /// gone.
    async fn role(
        &self,
        ctx: HookContext<'_>,
    ) -> Result<Option<(IncidentRole, RoleCause)>, DbError> {
        let policy = find_rows(
            ctx,
            "OnCallDutyPolicy",
            object([
                ("_id", json!(self.policy_id)),
                ("projectId", json!(self.project_id)),
            ]),
            columns(&["name", "incidentRoleId"]),
            None,
            1,
        )
        .await?;
        let Some((policy, role_id)) = policy
            .first()
            .map(|policy| (policy, id_of(policy, "incidentRoleId")))
            .filter(|(_, role_id)| !role_id.is_empty())
        else {
            return Ok(None);
        };
        let role = IncidentRole::read(ctx, &self.project_id, &role_id).await?;
        let policy_name = policy
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok(role.map(|role| (role, RoleCause::OnCallPolicy { policy_name })))
    }

    /// Gives `person` the role where it is free for them: not when they are no member of the
    /// project.
    async fn give_to(
        &self,
        ctx: HookContext<'_>,
        person: &str,
        role: &IncidentRole,
        cause: &RoleCause,
    ) -> Result<(), DbError> {
        if !is_project_member(ctx, &self.project_id, person).await? {
            return Ok(());
        }
        let record = (self.project_id.as_str(), self.record_id.as_str());
        let root = InteractionProps::root();
        role.give(ctx, self.roles, record, person, root, Some(cause))
            .await?;
        Ok(())
    }
}
