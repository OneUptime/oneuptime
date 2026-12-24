//! Hooks for the rules teams can own, and for who owns them (Node's `TeamOwnedRulePermission`
//! and `RuleOwningTeams`).
//!
//! An oversight team and the teams that run the services each keep rules no other team may
//! change. A rule of a kind teams can own ([`TEAM_OWNED_RULE_KINDS`]) is either:
//!
//! - the project's, when no team owns it: changed and deleted by everyone whose permissions let
//!   them change rules of its kind; or
//! - its owning teams', when one or more do: changed and deleted only with the permissions of the
//!   teams that own it. A member of an owning team acts on it with that team's permissions, never
//!   with another team's. The project's owners and admins change every rule.
//!
//! Adding or removing an owning team is changing the rule, so it is held to the same. A permission
//! no team grants - an API key's, or the defaults every member holds - reaches no rule a team
//! owns. Reads are not narrowed: everyone who may read rules of a kind reads every one of them,
//! and who owns it.
//!
//! The owning teams picked on a rule's form are sent beside the rule ([`OWNING_TEAMS_KEY`]):
//! asked for before the rule is saved, so a pick the person may not make saves nothing, and
//! written once it is, as the person saving it. Sent with an empty list, the rule is to be the
//! project's again; not sent at all, its owning teams stay as they are.

use crate::common::select_of;
use async_trait::async_trait;
use ou_config::each_once;
use ou_db_pg::metadata::operational_wildcard_for;
use ou_db_pg::relation_id;
use ou_db_pg::table_permission::{
    check_table_level_block_permissions, check_table_level_permissions, ModelPermissions,
};
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DatabaseRequestType, DbError, DeleteBy, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry,
    PgRow, RbacEngine, UpdateBy,
};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// A kind of rule teams can own (`TeamOwnedRuleKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeamOwnedRuleKind {
    /// The rule's table.
    pub table: &'static str,
    /// The table of its owning teams.
    pub owning_team_table: &'static str,
    /// The key the owning-team rows name the rule by.
    pub rule_key: &'static str,
    /// The relation writing the same key.
    pub rule_relation: &'static str,
}

const fn kind(
    table: &'static str,
    owning_team_table: &'static str,
    rule_key: &'static str,
    rule_relation: &'static str,
) -> TeamOwnedRuleKind {
    TeamOwnedRuleKind {
        table,
        owning_team_table,
        rule_key,
        rule_relation,
    }
}

/// Every kind of rule teams can own (`TEAM_OWNED_RULE_KINDS`).
pub const TEAM_OWNED_RULE_KINDS: [TeamOwnedRuleKind; 6] = [
    kind(
        "IncidentOnCallRule",
        "IncidentOnCallRuleOwningTeam",
        "incidentOnCallRuleId",
        "incidentOnCallRule",
    ),
    kind(
        "IncidentOwnerRule",
        "IncidentOwnerRuleOwningTeam",
        "incidentOwnerRuleId",
        "incidentOwnerRule",
    ),
    kind(
        "WorkspaceNotificationRule",
        "WorkspaceNotificationRuleOwningTeam",
        "workspaceNotificationRuleId",
        "workspaceNotificationRule",
    ),
    kind(
        "AlertOnCallRule",
        "AlertOnCallRuleOwningTeam",
        "alertOnCallRuleId",
        "alertOnCallRule",
    ),
    kind(
        "IncidentEpisodeOnCallRule",
        "IncidentEpisodeOnCallRuleOwningTeam",
        "incidentEpisodeOnCallRuleId",
        "incidentEpisodeOnCallRule",
    ),
    kind(
        "AlertEpisodeOnCallRule",
        "AlertEpisodeOnCallRuleOwningTeam",
        "alertEpisodeOnCallRuleId",
        "alertEpisodeOnCallRule",
    ),
];

/// Who changes every rule of the project, whichever teams own it
/// (`ACTING_ON_EVERY_TEAM_OWNED_RULE`).
pub const ACTING_ON_EVERY_TEAM_OWNED_RULE: [&str; 2] = ["ProjectOwner", "ProjectAdmin"];

/// The key a rule form sends a rule's owning teams under, beside the rule
/// (`OWNING_TEAMS_MISC_DATA_KEY`).
pub const OWNING_TEAMS_KEY: &str = "owningTeams";

/// Why a write of a rule some teams own is refused (`TEAM_OWNED_WRITE_REASON`).
pub const TEAM_OWNED_WRITE_REASON: &str = "Teams own it, so it is changed only with the permissions of the teams that own it, and none of them lets you do this. Ask a member of a team that owns it, or a Project Admin.";

/// The same, for an owning team of such a rule (`getOwnedParentWriteReason`).
fn owned_parent_write_reason(rule_noun: &str) -> String {
    format!("Teams own the {rule_noun} it belongs to, so its owning teams are changed only with the permissions of the teams that own that {rule_noun}, and none of them lets you do this. Ask a member of a team that owns it, or a Project Admin.")
}

impl TeamOwnedRuleKind {
    fn rules(&self) -> Result<&'static PgTableDescriptor, DbError> {
        table(self.table)
    }

    fn owning_teams(&self) -> Result<&'static PgTableDescriptor, DbError> {
        table(self.owning_team_table)
    }

    /// What a refusal calls a rule of the kind.
    fn noun(&self) -> Result<String, DbError> {
        Ok(self.rules()?.singular_name.to_lowercase())
    }

    /// The teams owning each of `rules`, the owned ones alone, read as OneUptime.
    async fn owners_of(
        &self,
        ctx: HookContext<'_>,
        rules: &[String],
    ) -> Result<HashMap<String, HashSet<String>>, DbError> {
        let mut owners: HashMap<String, HashSet<String>> = HashMap::new();
        if rules.is_empty() {
            return Ok(owners);
        }
        let query = Map::from_iter([(
            self.rule_key.to_string(),
            json!({ "_type": "Includes", "value": rules }),
        )]);
        let select = Map::from_iter([
            (self.rule_key.to_string(), Value::Bool(true)),
            ("teamId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_by(
                self.owning_teams()?,
                query,
                Some(&select),
                None,
                0,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        for row in &rows {
            if let (Some(rule), Some(team)) = (id_in(row, self.rule_key), id_in(row, "teamId")) {
                owners.entry(rule).or_default().insert(team);
            }
        }
        Ok(owners)
    }

    /// Those of `rules` the caller's permission for `op` on `written` - the rules, or their
    /// owning teams - does not reach (`getUnreachableCondition`): owned by teams, none of them one
    /// that grants it. None for a caller who changes every rule.
    async fn unreached(
        &self,
        ctx: HookContext<'_>,
        rules: &[String],
        written: &'static PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<HashSet<String>, DbError> {
        if acts_on_every_team_owned_rule(props) {
            return Ok(HashSet::new());
        }
        let reaching = reaching_teams(written, props, op);
        Ok(self
            .owners_of(ctx, rules)
            .await?
            .into_iter()
            .filter(|(_, owners)| owners.is_disjoint(&reaching))
            .map(|(rule, _)| rule)
            .collect())
    }
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// An id a row or a write holds, in lower case.
fn id_in(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(relation_id::read)
        .map(|id| id.trim().to_ascii_lowercase())
}

/// Whether the caller changes every rule of the project, whichever teams own it
/// (`actsOnEveryTeamOwnedRule`): OneUptime itself, a master admin, and a Project Owner or Project
/// Admin over the whole project.
fn acts_on_every_team_owned_rule(props: &InteractionProps) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let Some(project) = props
        .normalized_tenant_id()
        .filter(|_| !props.is_multi_tenant_request)
    else {
        return false;
    };
    let held = RbacEngine::held_permissions_for(props, Some(&project));
    let every = ACTING_ON_EVERY_TEAM_OWNED_RULE;
    !every.iter().any(|one| held.blocked.contains(*one))
        && every
            .iter()
            .any(|one| held.allowed_project_wide.contains(*one))
}

/// The teams whose permission for `op` on `written` reaches the rules they own
/// (`getReachingTeamIds`): the teams of the caller's allow rows that grant it. A row no team
/// grants reaches no rule a team owns.
fn reaching_teams(
    written: &'static PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> HashSet<String> {
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    held.matching_allow_rows(
        RbacEngine::table_permissions(written, op),
        operational_wildcard_for(written, op),
    )
    .into_iter()
    .filter_map(|row| row.team_id.as_deref())
    .map(|team| team.trim().to_ascii_lowercase())
    .collect()
}

/// Whether the caller may do `op` on `written` at all, in the words of its own check: the
/// owning teams picked on a rule's form are asked this before the rule is saved.
fn check_may_write(
    written: &'static PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let model = ModelPermissions::for_table(written);
    check_table_level_permissions(&model, props, op)?;
    check_table_level_block_permissions(&model, props, op)
}

/// The owning teams a write sent (`getPickedTeamIds`): none when it sent none - the rule's stay
/// as they are - and otherwise each team once. An id that is not one is refused.
fn picked_teams(misc_data_props: &Map<String, Value>) -> Result<Option<Vec<String>>, DbError> {
    let sent = match misc_data_props.get(OWNING_TEAMS_KEY) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(teams)) => teams.clone(),
        Some(team) => vec![team.clone()],
    };
    let ids = sent.iter().map(|team| {
        relation_id::read(team)
            .and_then(|id| Uuid::parse_str(id.trim()).ok())
            .map(|id| id.to_string())
    });
    let ids: Option<Vec<String>> = ids.collect();
    ids.map(|ids| Some(each_once(ids)))
        .ok_or_else(|| DbError::BadData("Owning teams must be a list of team IDs.".to_string()))
}

/// What saving a list of owning teams changes of a rule's.
struct OwningTeamsChange {
    added: Vec<String>,
    removed: Vec<String>,
    /// Whether a team owns the rule before the change.
    is_owned: bool,
}

/// The hooks of a kind of rule teams can own.
#[derive(Debug, Clone, Copy)]
pub struct TeamOwnedRuleHooks {
    kind: &'static TeamOwnedRuleKind,
}

/// The rule an update sends owning teams for, and the teams.
struct PickedForRule {
    rule: String,
    picked: Vec<String>,
}

impl TeamOwnedRuleHooks {
    async fn change_of(
        &self,
        ctx: HookContext<'_>,
        rule: &str,
        picked: &[String],
    ) -> Result<OwningTeamsChange, DbError> {
        let current = self
            .kind
            .owners_of(ctx, &[rule.to_string()])
            .await?
            .remove(rule)
            .unwrap_or_default();
        Ok(OwningTeamsChange {
            is_owned: !current.is_empty(),
            added: picked
                .iter()
                .filter(|team| !current.contains(*team))
                .cloned()
                .collect(),
            removed: current
                .into_iter()
                .filter(|team| !picked.contains(team))
                .collect(),
        })
    }

    /// The first owning team of a rule no team owns makes it that team's, and each one after it
    /// is added through a team that owns it. So several are picked for such a rule only with one
    /// among them whose permissions let the person add the rest - refused before the rule is
    /// saved, which would otherwise be left with the first of them alone.
    fn check_first_teams(&self, teams: &[String], props: &InteractionProps) -> Result<(), DbError> {
        if teams.len() < 2 || acts_on_every_team_owned_rule(props) {
            return Ok(());
        }
        let owning_teams = self.kind.owning_teams()?;
        let reaching = reaching_teams(owning_teams, props, DatabaseRequestType::Create);
        if teams.iter().any(|team| reaching.contains(team)) {
            return Ok(());
        }
        Err(DbError::NotAuthorized(format!(
            "You do not have permission to create {}. {}",
            owning_teams.singular_name,
            owned_parent_write_reason(&self.kind.noun()?)
        )))
    }

    /// Adds `teams` to the owners of `rule`, as the person saving it, so every check that holds
    /// the owning-team API holds them: the teams that let them add the others first.
    async fn add_teams(
        &self,
        ctx: HookContext<'_>,
        rule: &str,
        project: Option<String>,
        teams: &[String],
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let owning_teams = self.kind.owning_teams()?;
        let project = props.normalized_tenant_id().or(project);
        let reaching = reaching_teams(owning_teams, props, DatabaseRequestType::Create);
        let (first, then): (Vec<&String>, Vec<&String>) =
            teams.iter().partition(|team| reaching.contains(*team));
        for team in first.into_iter().chain(then) {
            let mut row = Map::from_iter([
                ("teamId".to_string(), json!(team)),
                (self.kind.rule_key.to_string(), json!(rule)),
            ]);
            if let Some(project) = &project {
                row.insert("projectId".to_string(), json!(project));
            }
            ctx.service
                .create(owning_teams, row, props, Vec::new())
                .await?;
        }
        Ok(())
    }

    /// Whether the person may make each change to the rule's owning teams (`checkBeforeUpdate`):
    /// by the owning-team table's permissions and, on a rule teams own, through those teams.
    async fn check_owning_teams_change(
        &self,
        ctx: HookContext<'_>,
        rule: &str,
        change: &OwningTeamsChange,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let owning_teams = self.kind.owning_teams()?;
        if !change.is_owned {
            self.check_first_teams(&change.added, props)?;
        }
        for (op, teams) in [
            (DatabaseRequestType::Create, &change.added),
            (DatabaseRequestType::Delete, &change.removed),
        ] {
            if teams.is_empty() {
                continue;
            }
            check_may_write(owning_teams, props, op)?;
            let unreached = self
                .kind
                .unreached(ctx, &[rule.to_string()], owning_teams, props, op)
                .await?;
            if !unreached.is_empty() {
                return Err(DbError::NotAuthorized(format!(
                    "You do not have permission to {} {}. {}",
                    op.verb(),
                    owning_teams.singular_name,
                    owned_parent_write_reason(&self.kind.noun()?)
                )));
            }
        }
        Ok(())
    }
}

/// Of the rows a write of `written` makes, those on rules the caller's permission does not reach:
/// the write named one record, which is refused saying why, or it leaves them out. The ids it may
/// go on with, when it must leave some out.
async fn reach_of_write(
    ctx: HookContext<'_>,
    kind: &TeamOwnedRuleKind,
    rows: &[PgRow],
    rule_column: &str,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<Option<Vec<String>>, DbError> {
    let rules: Vec<String> = rows
        .iter()
        .filter_map(|row| id_in(row, rule_column))
        .collect();
    let unreached = kind.unreached(ctx, &rules, ctx.table, props, op).await?;
    if unreached.is_empty() {
        return Ok(None);
    }
    if let [only] = rows {
        let is_rule = id_in(only, "_id") == id_in(only, rule_column);
        let reason = if is_rule {
            TEAM_OWNED_WRITE_REASON.to_string()
        } else {
            owned_parent_write_reason(&kind.noun()?)
        };
        return Err(DbError::NotAuthorized(format!(
            "You do not have permission to {} this {}. {reason}",
            op.verb(),
            ctx.table.singular_name.to_lowercase()
        )));
    }
    Ok(Some(
        rows.iter()
            .filter(|row| id_in(row, rule_column).is_none_or(|rule| !unreached.contains(&rule)))
            .filter_map(|row| id_in(row, "_id"))
            .collect(),
    ))
}

/// A write's filter, held to the rows `ids` name.
fn only(ids: Vec<String>) -> Value {
    json!({ "_type": "Includes", "value": ids })
}

#[async_trait]
impl ModelHooks for TeamOwnedRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let picked = picked_teams(&create_by.misc_data_props)?.unwrap_or_default();
        if !picked.is_empty() {
            check_may_write(
                self.kind.owning_teams()?,
                &create_by.props,
                DatabaseRequestType::Create,
            )?;
            self.check_first_teams(&picked, &create_by.props)?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let create_by = &on_create.create_by;
        if let (Some(picked), Some(rule)) = (
            picked_teams(&create_by.misc_data_props)?,
            id_in(&created, "_id"),
        ) {
            let project = id_in(&created, "projectId");
            self.add_teams(ctx, &rule, project, &picked, &create_by.props)
                .await?;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let props = update_by.props.clone();
        let picked = picked_teams(&update_by.misc_data_props)?;
        if picked.is_none() && acts_on_every_team_owned_rule(&props) {
            return Ok(OnUpdate::new(update_by));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select_of(&["_id"]))
            .await?;
        let op = DatabaseRequestType::Update;
        if let Some(ids) = reach_of_write(ctx, self.kind, &rows, "_id", &props, op).await? {
            update_by.query.insert("_id".to_string(), only(ids));
        }
        let Some(picked) = picked else {
            return Ok(OnUpdate::new(update_by));
        };
        let rule = match rows.as_slice() {
            [] => return Ok(OnUpdate::new(update_by)),
            [rule] => id_in(rule, "_id").unwrap_or_default(),
            _ => {
                return Err(DbError::BadData(
                    "Owning teams are set on one rule at a time: update the rule by its ID, or add and remove owning teams through their own API."
                        .to_string(),
                ))
            }
        };
        let change = self.change_of(ctx, &rule, &picked).await?;
        self.check_owning_teams_change(ctx, &rule, &change, &props)
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(PickedForRule { rule, picked }),
        ))
    }

    /// Once the rule is changed: its owning teams made the list sent, the new ones added first and
    /// then the ones left out removed, so a team handing its rule to another still owns it while
    /// it does (`syncAfterUpdate`).
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(PickedForRule { rule, picked }) = on_update.carry_forward.take() else {
            return Ok(());
        };
        if !updated_ids.iter().any(|id| id.to_string() == rule) {
            return Ok(());
        }
        let props = on_update.update_by.props.clone();
        let change = self.change_of(ctx, &rule, &picked).await?;
        self.add_teams(ctx, &rule, None, &change.added, &props)
            .await?;
        if !change.removed.is_empty() {
            let query = Map::from_iter([
                (self.kind.rule_key.to_string(), json!(rule)),
                ("teamId".to_string(), only(change.removed)),
            ]);
            ctx.service
                .delete_by(self.kind.owning_teams()?, DeleteBy::new(query, props))
                .await?;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        hold_delete_to_reach(ctx, self.kind, "_id", delete_by).await
    }
}

/// A delete of rules, or of their owning teams, held to the rules the caller's permission reaches.
async fn hold_delete_to_reach(
    ctx: HookContext<'_>,
    kind: &TeamOwnedRuleKind,
    rule_column: &str,
    mut delete_by: DeleteBy,
) -> Result<OnDelete, DbError> {
    let props = delete_by.props.clone();
    if acts_on_every_team_owned_rule(&props) {
        return Ok(OnDelete::new(delete_by));
    }
    let rows = ctx
        .service
        .find_rows_and_hold_delete_to_them(
            ctx.table,
            &mut delete_by,
            &select_of(&["_id", rule_column]),
        )
        .await?;
    let op = DatabaseRequestType::Delete;
    if let Some(ids) = reach_of_write(ctx, kind, &rows, rule_column, &props, op).await? {
        delete_by.query.insert("_id".to_string(), only(ids));
    }
    Ok(OnDelete::new(delete_by))
}

/// The hooks of the table of a kind of rule's owning teams.
#[derive(Debug, Clone, Copy)]
pub struct RuleOwningTeamHooks {
    kind: &'static TeamOwnedRuleKind,
}

#[async_trait]
impl ModelHooks for RuleOwningTeamHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let keys = [self.kind.rule_key, self.kind.rule_relation];
        let rule =
            relation_id::read_consistent(&create_by.data, &keys, self.kind.rules()?.singular_name)?
                .map(|id| id.trim().to_ascii_lowercase());
        let rules: Vec<String> = rule.into_iter().collect();
        let op = DatabaseRequestType::Create;
        let unreached = self
            .kind
            .unreached(ctx, &rules, ctx.table, &create_by.props, op)
            .await?;
        if !unreached.is_empty() {
            return Err(DbError::NotAuthorized(format!(
                "You do not have permission to create {}. {}",
                ctx.table.singular_name,
                owned_parent_write_reason(&self.kind.noun()?)
            )));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let props = update_by.props.clone();
        if acts_on_every_team_owned_rule(&props) {
            return Ok(OnUpdate::new(update_by));
        }
        let rule_key = self.kind.rule_key;
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select_of(&["_id", rule_key]),
            )
            .await?;
        let op = DatabaseRequestType::Update;
        if let Some(ids) = reach_of_write(ctx, self.kind, &rows, rule_key, &props, op).await? {
            update_by.query.insert("_id".to_string(), only(ids));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        hold_delete_to_reach(ctx, self.kind, self.kind.rule_key, delete_by).await
    }
}

/// Registers the hooks of every kind of rule teams can own, and of their owning teams.
pub fn register_team_owned_rule_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    for kind in &TEAM_OWNED_RULE_KINDS {
        registry.register_additional(kind.table, Arc::new(TeamOwnedRuleHooks { kind }))?;
        registry.register_additional(
            kind.owning_team_table,
            Arc::new(RuleOwningTeamHooks { kind }),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_owning_teams_are_read_in_a_time_in_line_with_their_number() -> Result<(), DbError> {
        let ids = ou_testkit::very_many_ids();
        let twice = json!([ids.as_slice(), &[ids[10].to_uppercase()]].concat());
        let sent = Map::from_iter([(OWNING_TEAMS_KEY.to_string(), twice)]);
        assert_eq!(picked_teams(&sent)?, Some(ids));

        let sent = Map::from_iter([(OWNING_TEAMS_KEY.to_string(), json!([7]))]);
        assert!(picked_teams(&sent).is_err());
        assert_eq!(picked_teams(&Map::new())?, None);
        Ok(())
    }
}
