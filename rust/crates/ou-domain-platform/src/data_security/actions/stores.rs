//! `set_data_store_owners` and `respond_on_data_store`
//! (Node's `DataSecurityStoreActionTools.ts` at `9d77202ce4e`).

use super::gates::{
    arg_string, arg_string_array, arg_uuid, ActionContext, ActionEffects, ActionExecutionResult,
    ActionRefusal, PreparedAction,
};
use super::people::{find_named_people, NamedPerson};
use super::words::{
    asks_because, card_kinds, card_lines, changes, costs, data_store_citation, plain_list, quoted,
    result_card, stops_working, titles, CitationTarget,
};
use crate::data_security::kinds::kind;
use crate::data_security::response::actions::{
    actions_for_kind, ResponseAction, UnavailableReason, ALL_RESPONSE_ACTIONS,
};
use crate::data_security::response::routes::{respond, RespondAsk};
use crate::data_security::response::service::get_availability;
use ou_ai::setup_actions::words::{Sentence, SentenceValue};
use ou_db_pg::{find_table, DbError, PgRow};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const MAX_OWNER_CHANGES: usize = 10;

/// Where the prepare keeps what it found, on the call: the person approves the people the card
/// names, by id. The model never writes it (its schema does not take it).
const OWNER_PLAN_KEY: &str = "ownerPlan";

fn row_uuid(row: &PgRow, key: &str) -> Option<Uuid> {
    row.get(key)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|s| Uuid::parse_str(&s).ok())
}

fn row_str(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

async fn read_store_for_person(
    store_id: Uuid,
    ctx: &ActionContext<'_>,
) -> Result<Option<PgRow>, DbError> {
    let table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("DataStore table missing".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(store_id.to_string()));
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> = ["_id", "name", "kind"]
        .iter()
        .map(|c| ((*c).to_string(), Value::Bool(true)))
        .collect();
    let found = ctx
        .service
        .find_by(table, query, Some(&select), None, 0, 1, ctx.props, false)
        .await?;
    Ok(found.rows.into_iter().next())
}

// ============================================================================
// set_data_store_owners
// ============================================================================

/// An owner a change adds or takes away, as the plan on the call holds them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlannedOwner {
    id: Uuid,
    name: String,
    /// The row that makes them an owner, for one who is taken away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    row_id: Option<Uuid>,
}

impl PlannedOwner {
    fn new(person: NamedPerson, row_id: Option<Uuid>) -> Self {
        Self {
            id: person.id,
            name: person.name,
            row_id,
        }
    }
}

/// Who becomes an owner and who stops being one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnerPlan {
    add_users: Vec<PlannedOwner>,
    add_teams: Vec<PlannedOwner>,
    remove_users: Vec<PlannedOwner>,
    remove_teams: Vec<PlannedOwner>,
    #[serde(default)]
    not_found: Vec<String>,
    #[serde(default)]
    unchanged: Vec<String>,
}

impl OwnerPlan {
    /// The plan the prepare wrote onto the call, read back; none when there is none.
    fn on_call(args: &Map<String, Value>) -> Option<Self> {
        serde_json::from_value(args.get(OWNER_PLAN_KEY)?.clone()).ok()
    }

    /// Who is added, members before teams, by name.
    fn added(&self) -> Vec<String> {
        names_of(&self.add_users, &self.add_teams)
    }

    /// Who is taken away, members before teams, by name.
    fn removed(&self) -> Vec<String> {
        names_of(&self.remove_users, &self.remove_teams)
    }
}

fn names_of(users: &[PlannedOwner], teams: &[PlannedOwner]) -> Vec<String> {
    users
        .iter()
        .chain(teams)
        .map(|owner| owner.name.clone())
        .collect()
}

fn read_owner_names(args: &Map<String, Value>, key: &str) -> Vec<String> {
    arg_string_array(args, key)
        .into_iter()
        .take(MAX_OWNER_CHANGES)
        .collect()
}

async fn plan_owner_change(
    store_id: Uuid,
    add: &[String],
    remove: &[String],
    ctx: &ActionContext<'_>,
) -> Result<OwnerPlan, DbError> {
    let (to_add, to_remove) =
        tokio::try_join!(find_named_people(ctx, add), find_named_people(ctx, remove),)?;
    let mut plan = OwnerPlan::default();
    plan.not_found.extend(to_add.not_found);
    plan.not_found.extend(to_remove.not_found);

    let owner_user_table = find_table("DataStoreOwnerUser")
        .ok_or_else(|| DbError::Database("DataStoreOwnerUser table missing".to_string()))?;
    let owner_team_table = find_table("DataStoreOwnerTeam")
        .ok_or_else(|| DbError::Database("DataStoreOwnerTeam table missing".to_string()))?;

    let mut q = Map::new();
    q.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    q.insert("dataStoreId".to_string(), json!(store_id.to_string()));
    let user_select: Map<String, Value> = ["_id", "userId"]
        .iter()
        .map(|c| ((*c).to_string(), Value::Bool(true)))
        .collect();
    let team_select: Map<String, Value> = ["_id", "teamId"]
        .iter()
        .map(|c| ((*c).to_string(), Value::Bool(true)))
        .collect();

    let (user_rows, team_rows) = tokio::try_join!(
        ctx.service.find_by(
            owner_user_table,
            q.clone(),
            Some(&user_select),
            None,
            0,
            200,
            ctx.props,
            false
        ),
        ctx.service.find_by(
            owner_team_table,
            q,
            Some(&team_select),
            None,
            0,
            200,
            ctx.props,
            false
        ),
    )?;

    let user_row_of = |uid: Uuid| -> Option<Uuid> {
        user_rows
            .rows
            .iter()
            .find(|r| row_uuid(r, "userId") == Some(uid))
            .and_then(|r| row_uuid(r, "_id"))
    };
    let team_row_of = |tid: Uuid| -> Option<Uuid> {
        team_rows
            .rows
            .iter()
            .find(|r| row_uuid(r, "teamId") == Some(tid))
            .and_then(|r| row_uuid(r, "_id"))
    };

    for user in to_add.users {
        if user_row_of(user.id).is_some() {
            plan.unchanged.push(user.name);
        } else {
            plan.add_users.push(PlannedOwner::new(user, None));
        }
    }
    for team in to_add.teams {
        if team_row_of(team.id).is_some() {
            plan.unchanged.push(team.name);
        } else {
            plan.add_teams.push(PlannedOwner::new(team, None));
        }
    }
    for user in to_remove.users {
        if let Some(row_id) = user_row_of(user.id) {
            plan.remove_users
                .push(PlannedOwner::new(user, Some(row_id)));
        } else {
            plan.unchanged.push(user.name);
        }
    }
    for team in to_remove.teams {
        if let Some(row_id) = team_row_of(team.id) {
            plan.remove_teams
                .push(PlannedOwner::new(team, Some(row_id)));
        } else {
            plan.unchanged.push(team.name);
        }
    }

    Ok(plan)
}

pub fn build_owners_title(store_name: Option<&str>) -> Sentence {
    match store_name.filter(|s| !s.is_empty()) {
        Some(name) => Sentence::of(
            titles::CHANGE_OWNERS,
            vec![("store", SentenceValue::Text(quoted(name)))],
        ),
        None => Sentence::plain(titles::CHANGE_OWNERS_UNNAMED),
    }
}

/// `SetDataStoreOwnersTool.prepareMutation`.
pub async fn prepare_set_owners(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<PreparedAction, DbError> {
    let Some(store_id) = arg_uuid(args, "dataStoreId") else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let Some(store) = read_store_for_person(store_id, ctx).await? else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let add = read_owner_names(args, "add");
    let remove = read_owner_names(args, "remove");
    let plan = plan_owner_change(store_id, &add, &remove, ctx).await?;

    let added = plan.added();
    let removed = plan.removed();

    let mut change_lines = Vec::new();
    if !added.is_empty() {
        change_lines.push(Sentence::of(
            changes::OWNERS_ADDED,
            vec![("owners", plain_list(&added))],
        ));
    }
    if !removed.is_empty() {
        change_lines.push(Sentence::of(
            changes::OWNERS_REMOVED,
            vec![("owners", plain_list(&removed))],
        ));
    }
    let stop_lines = if !removed.is_empty() {
        vec![Sentence::of(
            stops_working::OWNERS_STOP_BEING_TOLD,
            vec![("owners", plain_list(&removed))],
        )]
    } else {
        Vec::new()
    };

    let mut arguments = args.clone();
    arguments.insert(
        OWNER_PLAN_KEY.to_string(),
        serde_json::to_value(&plan).map_err(|error| DbError::Database(error.to_string()))?,
    );
    let store_name = row_str(&store, "name");
    Ok(PreparedAction {
        arguments,
        title: Some(build_owners_title(store_name.as_deref())),
        description: Vec::new(),
        effects: Some(ActionEffects {
            changes: change_lines,
            stops_working: stop_lines,
            costs: Vec::new(),
            asks_because: Some(Sentence::plain(asks_because::OWNERS)),
        }),
        button_page: Some(CitationTarget::store_owners(store_id)),
        named_arguments: &["dataStoreId", "add", "remove"],
        described_arguments: &[],
    })
}

/// `SetDataStoreOwnersTool.checkBeforeApproval`.
pub async fn check_set_owners(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<Option<ActionRefusal>, DbError> {
    let Some(store_id) = arg_uuid(args, "dataStoreId") else {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: dataStoreId must be a data store's ID. List stores with query_data_stores first.",
        )));
    };
    let add = read_owner_names(args, "add");
    let remove = read_owner_names(args, "remove");
    if add.is_empty() && remove.is_empty() {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: name the members or teams to add as owners, or the owners to remove.",
        )));
    }
    let Some(_store) = read_store_for_person(store_id, ctx).await? else {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: the store was not found, or the person may not read it.",
        )));
    };
    let plan = plan_owner_change(store_id, &add, &remove, ctx).await?;
    if !plan.not_found.is_empty() {
        let missing = plan
            .not_found
            .iter()
            .map(|n| quoted(n))
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: no member or team of this project is named {missing}. Ask the person who they meant."
        ))));
    }
    if plan.add_users.is_empty()
        && plan.add_teams.is_empty()
        && plan.remove_users.is_empty()
        && plan.remove_teams.is_empty()
    {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: nothing would change - everyone named to add owns the store already, and nobody named to remove owns it.",
        )));
    }
    Ok(None)
}

/// Adds or takes away the owners the person approved, with the Owners page's own writes, as them
/// (`SetDataStoreOwnersTool.execute`).
pub async fn execute_set_owners(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<ActionExecutionResult, DbError> {
    let Some(store_id) = arg_uuid(args, "dataStoreId") else {
        return Err(DbError::BadData(
            "The dataStoreId given is not a data store's ID. List stores with query_data_stores first."
                .to_string(),
        ));
    };
    let store = read_store_for_person(store_id, ctx).await?;
    let plan = match OwnerPlan::on_call(args) {
        Some(plan) => plan,
        None => {
            let add = read_owner_names(args, "add");
            let remove = read_owner_names(args, "remove");
            plan_owner_change(store_id, &add, &remove, ctx).await?
        }
    };
    for (table, column, owners) in [
        ("DataStoreOwnerUser", "userId", &plan.add_users),
        ("DataStoreOwnerTeam", "teamId", &plan.add_teams),
    ] {
        for owner in owners {
            let mut row = Map::new();
            row.insert("projectId".to_string(), json!(ctx.project_id));
            row.insert("dataStoreId".to_string(), json!(store_id));
            row.insert(column.to_string(), json!(owner.id));
            ctx.create_record(table, row).await?;
        }
    }
    for (table, owners) in [
        ("DataStoreOwnerUser", &plan.remove_users),
        ("DataStoreOwnerTeam", &plan.remove_teams),
    ] {
        for row_id in owners.iter().filter_map(|owner| owner.row_id) {
            ctx.delete_record(table, row_id).await?;
        }
    }

    let name = store
        .as_ref()
        .and_then(|store| row_str(store, "name"))
        .unwrap_or_else(|| store_id.to_string());
    let (added, removed) = (plan.added(), plan.removed());
    let listed = |label: &str, names: &[String]| {
        if names.is_empty() {
            String::new()
        } else {
            format!(" {label}: {}.", names.join(", "))
        }
    };
    let target = CitationTarget::data_store(store_id);
    Ok(ActionExecutionResult {
        data_for_llm: format!(
            "Owners of the store \"{name}\" changed.{}{} Its timeline says so.",
            listed("Added", &added),
            listed("Removed", &removed)
        ),
        row_count: added.len() + removed.len(),
        citation: data_store_citation(&name),
        card: Some(result_card(
            "Owners changed",
            &name,
            card_kinds::DATA_STORE,
            vec![Sentence::plain(card_lines::OWNERS_CHANGED)],
            Some(&target),
        )),
        citation_target: Some(target),
    })
}

// ============================================================================
// respond_on_data_store
// ============================================================================

/// The response action a call names, in any case.
fn read_response_action(args: &Map<String, Value>) -> Option<ResponseAction> {
    let value = arg_string(args, "action")?;
    ALL_RESPONSE_ACTIONS
        .into_iter()
        .find(|action| action.as_str().eq_ignore_ascii_case(&value))
}

fn names_of_actions(actions: &[ResponseAction]) -> String {
    actions
        .iter()
        .map(|action| action.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a response action does on a store, each its own sentence (`getResponseActionEffects`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResponseEffects {
    change: &'static str,
    stops_working: Option<&'static str>,
    cost: Option<&'static str>,
}

fn response_action_effects(action: ResponseAction, store_kind: &str) -> ResponseEffects {
    let stopping = |change, stops| ResponseEffects {
        change,
        stops_working: Some(stops),
        cost: None,
    };
    let costing = |change, cost| ResponseEffects {
        change,
        stops_working: None,
        cost: Some(cost),
    };
    match action {
        ResponseAction::BlockPublicAccess => match store_kind {
            kind::AZURE_STORAGE_ACCOUNT => stopping(
                changes::BLOCK_PUBLIC_ACCESS_AZURE,
                stops_working::BLOCK_PUBLIC_ACCESS_AZURE,
            ),
            kind::GCP_STORAGE_BUCKET => stopping(
                changes::BLOCK_PUBLIC_ACCESS_GCP,
                stops_working::BLOCK_PUBLIC_ACCESS_GCP,
            ),
            _ => stopping(
                changes::BLOCK_PUBLIC_ACCESS_S3,
                stops_working::BLOCK_PUBLIC_ACCESS_S3,
            ),
        },
        ResponseAction::RevokeSharing => stopping(
            if store_kind == kind::AWS_RDS_SNAPSHOT {
                changes::REVOKE_SHARING_SNAPSHOT
            } else {
                changes::REVOKE_SHARING_SNAPSHOTS
            },
            stops_working::REVOKE_SHARING,
        ),
        ResponseAction::TurnOnVersioning => costing(changes::TURN_ON_VERSIONING, costs::VERSIONING),
        ResponseAction::TurnOnSoftDelete => {
            costing(changes::TURN_ON_SOFT_DELETE, costs::SOFT_DELETE)
        }
        ResponseAction::TurnOffObjectAcls => stopping(
            changes::TURN_OFF_OBJECT_ACLS,
            stops_working::TURN_OFF_OBJECT_ACLS,
        ),
        ResponseAction::TurnOnUniformAccess => stopping(
            changes::TURN_ON_UNIFORM_ACCESS,
            stops_working::TURN_ON_UNIFORM_ACCESS,
        ),
        ResponseAction::RequireSecureTransfer => stopping(
            changes::REQUIRE_SECURE_TRANSFER,
            stops_working::REQUIRE_SECURE_TRANSFER,
        ),
        ResponseAction::TurnOnPointInTimeRecovery => costing(
            changes::TURN_ON_POINT_IN_TIME_RECOVERY,
            costs::POINT_IN_TIME_RECOVERY,
        ),
    }
}

/// Why a store cannot take a response action now, as Fix it from here says it
/// (`RESPONSE_UNAVAILABLE_SENTENCES`).
fn unavailable_sentence(reason: Option<UnavailableReason>) -> &'static str {
    match reason {
        Some(UnavailableReason::ResponseOff) => "the store's cloud connection does not have Data security response turned on. Someone who manages the connection turns it on and runs its updated setup command, which grants only the narrow writes these fixes need.",
        Some(UnavailableReason::ConnectionGone) => "the store's cloud connection is gone or turned off, so it is fixed in its cloud with the issue's steps.",
        Some(UnavailableReason::NotThroughACloud) => "the store was not found through a cloud connection, so it is fixed in its cloud with the issue's steps.",
        Some(UnavailableReason::PublicByDesign) => "the store is marked public by design, so its public access stays. Turn that off in the store's Settings first if it should not be public.",
        None => "its cloud connection cannot make the change.",
    }
}

/// The action's title, with the store's name where the person may read it.
pub fn build_respond_title(action: Option<ResponseAction>, store_name: Option<&str>) -> Sentence {
    let (Some(action), Some(name)) = (action, store_name.filter(|name| !name.is_empty())) else {
        return Sentence::plain(titles::RESPOND_UNNAMED);
    };
    let template = match action {
        ResponseAction::BlockPublicAccess => titles::BLOCK_PUBLIC_ACCESS,
        ResponseAction::RevokeSharing => titles::REVOKE_SHARING,
        ResponseAction::TurnOnVersioning => titles::TURN_ON_VERSIONING,
        ResponseAction::TurnOnSoftDelete => titles::TURN_ON_SOFT_DELETE,
        ResponseAction::TurnOffObjectAcls => titles::TURN_OFF_OBJECT_ACLS,
        ResponseAction::TurnOnUniformAccess => titles::TURN_ON_UNIFORM_ACCESS,
        ResponseAction::RequireSecureTransfer => titles::REQUIRE_SECURE_TRANSFER,
        ResponseAction::TurnOnPointInTimeRecovery => titles::TURN_ON_POINT_IN_TIME_RECOVERY,
    };
    Sentence::of(template, vec![("store", SentenceValue::Text(quoted(name)))])
}

/// Why a store cannot take the action now, through its connection (`readResponseRefusal`); none
/// when it can. The button on the store's issue asks the same.
async fn read_response_refusal(
    ctx: &ActionContext<'_>,
    store_id: Uuid,
    store_kind: Option<&str>,
    action: ResponseAction,
) -> Result<Option<String>, DbError> {
    let name = action.as_str();
    let applicable = actions_for_kind(store_kind);
    if !applicable.contains(&action) {
        let list = if applicable.is_empty() {
            "none".to_string()
        } else {
            names_of_actions(&applicable)
        };
        return Ok(Some(format!(
            "\"{name}\" does not apply to a store of this kind. It applies to: {list}."
        )));
    }
    let availability = get_availability(ctx.pool, ctx.project_id, store_id).await?;
    let Some(of_action) = availability
        .actions
        .iter()
        .find(|entry| entry.action == action)
    else {
        return Ok(Some(format!("\"{name}\" cannot be run on this store.")));
    };
    Ok((!of_action.is_available).then(|| {
        format!(
            "It cannot run from OneUptime now: {}",
            unavailable_sentence(of_action.unavailable_reason)
        )
    }))
}

/// `RespondOnDataStoreTool.prepareMutation`.
pub async fn prepare_respond_on_store(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<PreparedAction, DbError> {
    let Some(store_id) = arg_uuid(args, "dataStoreId") else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let Some(action) = read_response_action(args) else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let Some(store) = read_store_for_person(store_id, ctx).await? else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };

    let store_kind = row_str(&store, "kind").unwrap_or_default();
    let store_name = row_str(&store, "name");
    let effects = response_action_effects(action, &store_kind);

    let mut arguments = args.clone();
    arguments.insert("action".to_string(), json!(action.as_str()));

    let button_page = match arg_uuid(args, "dataSecurityIssueId") {
        Some(issue_id) => CitationTarget::data_security_issue(issue_id),
        None => CitationTarget::data_store(store_id),
    };

    Ok(PreparedAction {
        arguments,
        title: Some(build_respond_title(Some(action), store_name.as_deref())),
        description: Vec::new(),
        effects: Some(ActionEffects {
            changes: vec![
                Sentence::plain(effects.change),
                Sentence::plain(changes::CHECKED_AGAIN_RIGHT_AFTER),
            ],
            stops_working: effects
                .stops_working
                .map(Sentence::plain)
                .into_iter()
                .collect(),
            costs: effects.cost.map(Sentence::plain).into_iter().collect(),
            asks_because: Some(Sentence::plain(asks_because::RESPOND)),
        }),
        button_page: Some(button_page),
        named_arguments: &["dataStoreId", "action"],
        described_arguments: &[],
    })
}

/// `RespondOnDataStoreTool.checkBeforeApproval`.
pub async fn check_respond_on_store(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<Option<ActionRefusal>, DbError> {
    let store_id = arg_uuid(args, "dataStoreId");
    let action = read_response_action(args);
    let (Some(store_id), Some(action)) = (store_id, action) else {
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: pass a store's dataStoreId and action, one of {}.",
            names_of_actions(&ALL_RESPONSE_ACTIONS)
        ))));
    };

    let Some(store) = read_store_for_person(store_id, ctx).await? else {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: the store was not found, or the person may not read it.",
        )));
    };
    let store_kind = row_str(&store, "kind");
    if let Some(refusal) =
        read_response_refusal(ctx, store_id, store_kind.as_deref(), action).await?
    {
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: {refusal} Tell the person, and that the issue's console steps still fix it."
        ))));
    }
    Ok(None)
}

/// Changes the store in its cloud with the button's own code, as the person
/// (`RespondOnDataStoreTool.execute`).
pub async fn execute_respond_on_store(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<ActionExecutionResult, DbError> {
    let (Some(store_id), Some(action)) =
        (arg_uuid(args, "dataStoreId"), read_response_action(args))
    else {
        return Err(DbError::BadData(format!(
            "Pass a store's dataStoreId and action, one of {}.",
            names_of_actions(&ALL_RESPONSE_ACTIONS)
        )));
    };
    let store = read_store_for_person(store_id, ctx).await?;
    let dashboard = ctx.dashboard();
    let outcome = respond(
        &ctx.press(&dashboard),
        RespondAsk {
            data_store_id: store_id,
            action: Some(action.as_str()),
            data_security_issue_id: args.get("dataSecurityIssueId"),
        },
    )
    .await?;

    let name = store
        .as_ref()
        .and_then(|store| row_str(store, "name"))
        .unwrap_or_else(|| store_id.to_string());
    let summary = match (outcome.summary.as_str(), outcome.changed) {
        ("", true) => "done.",
        ("", false) => "it was already so; nothing changed.",
        (summary, _) => summary,
    };
    let target = CitationTarget::data_store(store_id);
    Ok(ActionExecutionResult {
        data_for_llm: format!(
            "{} on the store \"{name}\": {summary} The store is checked again, and its issue resolves once its check passes.",
            action.as_str()
        ),
        row_count: 1,
        citation: data_store_citation(&name),
        card: Some(result_card(
            action.as_str(),
            &name,
            card_kinds::DATA_STORE,
            vec![Sentence::plain(if outcome.changed {
                card_lines::CHANGED_IN_CLOUD
            } else {
                card_lines::ALREADY_SO_IN_CLOUD
            })],
            Some(&target),
        )),
        citation_target: Some(target),
    })
}
