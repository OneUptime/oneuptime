//! Who a new on-call policy pages first (`FirstResponders`, `OnCallDutyPolicyService.create`): the
//! on-call schedules, teams and people picked in its create form. One that could not be paged, or
//! that the policy's creator may not add to an escalation rule, refuses the whole create before
//! anything is saved. Otherwise they are the policy's first level, added once it is saved.

use super::*;
use ou_db_pg::{DatabaseRequestType, PendingRecord};
use ou_model_hooks::owner_picks::pending_record;

/// The table of the policies' levels.
const LEVELS: &str = "OnCallDutyPolicyEscalationRule";
/// The table of the on-call schedules the levels page.
const SCHEDULES_PAGED: &str = "OnCallDutyPolicyEscalationRuleSchedule";
/// How long the first level waits before the next one (`DEFAULT_ESCALATE_AFTER_IN_MINUTES`).
const MINUTES_UNTIL_NEXT_LEVEL: i64 = 30;
const SCHEDULES_NOT_IN_PROJECT: &str =
    "Some of the on-call schedules picked to be paged first are not in this project.";

/// Who is paged first, each once.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct FirstResponders {
    schedules: Vec<String>,
    teams: Vec<String>,
    users: Vec<String>,
}

impl FirstResponders {
    /// Who a create asks to page first in its misc data (`readFirstResponderIds`); none when it
    /// names nobody.
    pub(super) fn read(misc: &Map<String, Value>) -> Result<Option<Self>, DbError> {
        let picked = Self {
            schedules: read_misc_id_list(misc, "onCallSchedules", "on-call schedule")?,
            teams: read_misc_id_list(misc, "teams", "team")?,
            users: read_misc_id_list(misc, "users", "user")?,
        };
        Ok((picked != Self::default()).then_some(picked))
    }

    /// Refuses the create of a policy that could not page them (`checkFirstRespondersCanBePaged`):
    /// its creator adds the level and its responders themselves, with the rights that adding them
    /// by hand takes, and each is the project's own.
    pub(super) async fn check(
        &self,
        ctx: HookContext<'_>,
        create_by: &CreateBy,
    ) -> Result<(), DbError> {
        let props = &create_by.props;
        let Some(project_id) = project_of(&create_by.data, props.tenant_id.as_deref()) else {
            return refuse("A project is required to page someone from a new on-call policy.");
        };
        let policy = pending_record(ctx.table, &create_by.data, props);
        let policy_id = policy.id.to_string();
        if !props.is_root && !props.is_master_admin {
            let rbac = ctx.service.rbac();
            for (name, row) in self.rows(&policy_id, &project_id) {
                rbac.check_create_permission(table(name)?, &row, props, Vec::new())?;
            }
            // A level is read through its policy.
            let create = DatabaseRequestType::Create;
            rbac.is_held_to_parent_read(table(LEVELS)?, ctx.table, props, create)?;
        }
        self.check_are_in_project(ctx, &project_id, props).await?;
        self.check_reach(ctx, (&policy_id, &project_id), props, Some(&policy))
            .await
    }

    /// Refuses one that is not the project's own (`checkFirstRespondersAreInProject`): a team or
    /// an on-call schedule of another project, somebody who is no member of this one, an id that
    /// names nothing.
    async fn check_are_in_project(
        &self,
        ctx: HookContext<'_>,
        project_id: &str,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        for (place, ids, refusal) in [
            (
                ("Team", "_id"),
                &self.teams,
                "Some of the teams picked to be paged first are not in this project.",
            ),
            (
                ("OnCallDutyPolicySchedule", "_id"),
                &self.schedules,
                SCHEDULES_NOT_IN_PROJECT,
            ),
            (
                ("TeamMember", "userId"),
                &self.users,
                "Some of the people picked to be paged first are not members of this project.",
            ),
        ] {
            if !are_in_project(ctx, project_id, place, ids).await? {
                return refuse(refusal);
            }
        }
        // A schedule its creator may not read could not be added to the level: to them it is none
        // of the project's.
        for schedule in &self.schedules {
            let named = object([
                ("projectId", json!(project_id)),
                ("onCallDutyPolicyScheduleId", json!(schedule)),
            ]);
            let read = ctx
                .service
                .check_named_records_of(table(SCHEDULES_PAGED)?, &named, props)
                .await;
            match read {
                Err(DbError::BadData(_)) => return refuse(SCHEDULES_NOT_IN_PROJECT),
                read => read?,
            }
        }
        Ok(())
    }

    /// Refuses what the creator's rights to add the level and its responders do not reach
    /// (`checkFirstRuleCreateScope`): by their labels, their blocks with labels and the policies
    /// they own, and each on-call schedule by its labels too. `pending` is the policy while it is
    /// not saved yet.
    async fn check_reach(
        &self,
        ctx: HookContext<'_>,
        (policy_id, project_id): (&str, &str),
        props: &InteractionProps,
        pending: Option<&PendingRecord>,
    ) -> Result<(), DbError> {
        for (name, row) in self.rows(policy_id, project_id) {
            ctx.service
                .check_create_scope_of(table(name)?, &row, props, pending)
                .await?;
        }
        Ok(())
    }

    /// What the first level is saved as, each row with its table: the level, a row for every
    /// on-call schedule, as each has labels of its own, and one for all the teams and one for all
    /// the people, who have none.
    fn rows(&self, policy_id: &str, project_id: &str) -> Vec<(&'static str, PgRow)> {
        let schedules = self
            .schedules
            .iter()
            .map(|id| (SCHEDULES_PAGED, "onCallDutyPolicyScheduleId", id));
        let teams = self
            .teams
            .first()
            .map(|id| ("OnCallDutyPolicyEscalationRuleTeam", "teamId", id));
        let users = self
            .users
            .first()
            .map(|id| ("OnCallDutyPolicyEscalationRuleUser", "userId", id));
        let paged = schedules
            .chain(teams)
            .chain(users)
            .map(|(name, column, id)| {
                let row = object([
                    ("projectId", json!(project_id)),
                    ("onCallDutyPolicyId", json!(policy_id)),
                    // Not known yet; any level's id asks for the same rights.
                    (
                        "onCallDutyPolicyEscalationRuleId",
                        json!(RULE_RBAC_PLACEHOLDER_ID),
                    ),
                    (column, json!(id)),
                ]);
                (name, row)
            });
        std::iter::once((LEVELS, first_level(policy_id, project_id)))
            .chain(paged)
            .collect()
    }

    /// Adds the first level of a policy just saved, paging them (`addFirstEscalationRule`). The
    /// policy is saved already, so nothing here fails its create: what goes wrong is logged.
    pub(super) async fn add_first_level(
        &self,
        ctx: HookContext<'_>,
        (policy_id, project_id): (&str, &str),
        props: &InteractionProps,
    ) {
        if let Err(err) = self
            .create_first_level(ctx, (policy_id, project_id), props)
            .await
        {
            error!(policy_id, project_id, error = %err, "Error adding the first level of a new on-call policy");
        }
    }

    async fn create_first_level(
        &self,
        ctx: HookContext<'_>,
        (policy_id, project_id): (&str, &str),
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let id = Uuid::parse_str(policy_id).map_err(|err| DbError::BadData(err.to_string()))?;
        let select = columns(&["_id"]);
        let read = ctx
            .service
            .find_one_by_id(ctx.table, id, Some(&select), props)
            .await?;
        // A level is read through its policy, and what its creator may read need not reach the
        // policy they just made: OneUptime adds the level for them then, once it has asked again
        // for their rights to.
        let props = if read.is_some() {
            props.clone()
        } else {
            self.check_reach(ctx, (policy_id, project_id), props, None)
                .await?;
            InteractionProps {
                user_id: props.user_id.clone(),
                ..InteractionProps::root()
            }
        };
        let mut level = CreateBy::new(first_level(policy_id, project_id), props);
        level.misc_data_props = object([
            ("onCallSchedules", json!(self.schedules)),
            ("teams", json!(self.teams)),
            ("users", json!(self.users)),
        ]);
        ctx.service.create_with(table(LEVELS)?, level).await?;
        Ok(())
    }
}

/// The first level as it is created: its own create puts it first and calls it "Level 1".
fn first_level(policy_id: &str, project_id: &str) -> PgRow {
    object([
        ("projectId", json!(project_id)),
        ("onCallDutyPolicyId", json!(policy_id)),
        ("escalateAfterInMinutes", json!(MINUTES_UNTIL_NEXT_LEVEL)),
    ])
}

/// Whether each of `ids` is what a row of the project holds under a column of a table (`place`):
/// a team of the project under `_id` of `Team`, a member under `userId` of `TeamMember`.
pub(super) async fn are_in_project(
    ctx: HookContext<'_>,
    project_id: &str,
    (table_name, column): (&str, &str),
    ids: &[String],
) -> Result<bool, DbError> {
    if ids.is_empty() {
        return Ok(true);
    }
    let query = object([
        ("projectId", json!(project_id)),
        (column, json!({"_type": "Includes", "value": ids})),
    ]);
    let rows = read(ctx, table_name, query, &[column], None).await?;
    let found: HashSet<String> = rows
        .iter()
        .map(|row| id_of(row, column).to_lowercase())
        .collect();
    Ok(ids.iter().all(|id| found.contains(id)))
}
