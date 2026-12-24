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

use super::role_feed_text::RoleCause;
use super::{columns, find_rows, id_of, is_project_member, object, read, table};
use crate::escalation::{ExecutionLogRecord, TriggeredRecordKind};
use crate::record_locks::{LockName, LockTimes, RecordLock};
use ou_db_pg::{CreateBy, DbError, HookContext, InteractionProps, PgRow, PgService};
use ou_runtime::job_places::WaitsOutside;
use serde_json::{json, Value};
use std::time::Duration;

/// Held while a role is given on a record: two policies that page at the same moment would both
/// find a role free that takes one person (`ON_CALL_POLICY_INCIDENT_ROLE_LOCK_NAMESPACE`).
const ROLE_LOCK: &str = "OnCallPolicyIncidentRole";
const ROLE_LOCK_TIMES: LockTimes = LockTimes {
    lasts: Duration::from_secs(15),
    wait: Duration::from_secs(30),
};

/// Whom a level of a policy paged, in the order it did, and about what.
#[derive(Debug, Clone)]
pub(crate) struct PagedByPolicy {
    project_id: String,
    policy_id: String,
    people: Vec<String>,
    record_id: String,
    /// Where the record's roles are, and the column there that names the record.
    roles_table: &'static str,
    record_column: &'static str,
}

/// The role a policy gives.
struct PolicyRole {
    id: String,
    takes_one_person: bool,
    cause: RoleCause,
}

impl PagedByPolicy {
    /// `people`, whom a level of `run` paged. `None` for a run that gives nobody a role: of no
    /// policy, about no incident, for observers, or a test.
    pub(crate) fn of(run: &ExecutionLogRecord, people: &[String]) -> Option<Self> {
        let (roles_table, record_column) = match run.record_kind {
            TriggeredRecordKind::Incident => ("IncidentMember", "incidentId"),
            TriggeredRecordKind::IncidentEpisode => {
                ("IncidentEpisodeRoleMember", "incidentEpisodeId")
            }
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
            roles_table,
            record_column,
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
            table: table(self.roles_table)?,
        };
        let Some(role) = self.role(ctx).await? else {
            return Ok(());
        };
        let lock = format!("{}-{}", self.record_id, role.id).to_lowercase();
        let held = RecordLock::take(LockName::new(ROLE_LOCK, lock), ROLE_LOCK_TIMES)
            .outside()
            .await;
        let given = self.give(ctx, &role).await;
        held.release().await;
        given
    }

    /// The role the policy gives. `None` when it gives none, or either is gone.
    async fn role(&self, ctx: HookContext<'_>) -> Result<Option<PolicyRole>, DbError> {
        let of_project = |id: &str| {
            object([
                ("_id", json!(id)),
                ("projectId", json!(self.project_id.as_str())),
            ])
        };
        let policy = find_rows(
            ctx,
            "OnCallDutyPolicy",
            of_project(&self.policy_id),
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
        let role = find_rows(
            ctx,
            "IncidentRole",
            of_project(&role_id),
            columns(&["isPrimaryRole", "canAssignMultipleUsers"]),
            None,
            1,
        )
        .await?;
        Ok(role.first().map(|role| PolicyRole {
            // The Incident Commander is one person, whatever the role says.
            takes_one_person: is_on(role, "isPrimaryRole")
                || !is_on(role, "canAssignMultipleUsers"),
            cause: RoleCause::OnCallPolicy {
                policy_name: policy
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
            id: role_id,
        }))
    }

    async fn give(&self, ctx: HookContext<'_>, role: &PolicyRole) -> Result<(), DbError> {
        let on_record = object([
            ("projectId", json!(self.project_id)),
            (self.record_column, json!(self.record_id)),
            ("incidentRoleId", json!(role.id)),
        ]);
        let mut holders: Vec<String> = read(ctx, self.roles_table, on_record, &["userId"], None)
            .await?
            .iter()
            .map(|holder| id_of(holder, "userId"))
            .filter(|user_id| !user_id.is_empty())
            .collect();
        for person in &self.people {
            if role.takes_one_person && !holders.is_empty() {
                break;
            }
            if holders
                .iter()
                .any(|holder| holder.eq_ignore_ascii_case(person))
            {
                continue;
            }
            match self.give_to(ctx, person, role).await {
                Ok(true) => holders.push(person.clone()),
                Ok(false) => {}
                Err(error) => self.log(person, &error),
            }
        }
        Ok(())
    }

    /// Whether `person` was given the role: not when they are no member of the project.
    async fn give_to(
        &self,
        ctx: HookContext<'_>,
        person: &str,
        role: &PolicyRole,
    ) -> Result<bool, DbError> {
        if !is_project_member(ctx, &self.project_id, person).await? {
            return Ok(false);
        }
        let mut member = object([
            ("projectId", json!(self.project_id)),
            (self.record_column, json!(self.record_id)),
            ("userId", json!(person)),
            ("incidentRoleId", json!(role.id)),
        ]);
        if self.roles_table == "IncidentMember" {
            member.insert("isMemberNotified".to_string(), json!(true));
        }
        let mut create_by = CreateBy::new(member, InteractionProps::root());
        create_by.misc_data_props = role.cause.to_misc();
        ctx.service
            .create_with(table(self.roles_table)?, create_by)
            .await?;
        Ok(true)
    }
}

fn is_on(row: &PgRow, column: &str) -> bool {
    row.get(column).and_then(Value::as_bool).unwrap_or_default()
}
