//! `set_data_store_owners` and `respond_on_data_store`
//! (Node's `DataSecurityStoreActionTools.ts` at `9d77202ce4e`).

use super::gates::{
    arg_string, arg_string_array, arg_uuid, ActionContext, ActionEffects, ActionRefusal,
    PreparedAction,
};
use super::people::{find_named_people, NamedPerson};
use super::words::{
    asks_because, changes, costs, plain_list, quoted, stops_working, titles, CitationTarget,
};
use crate::data_security::ai::dossier::response_action_reach;
use crate::data_security::kinds::kind;
use crate::data_security::resolution::RESPONSE_ACTIONS;
use ou_ai::setup_actions::words::{Sentence, SentenceValue};
use ou_db_pg::{find_table, DbError, PgRow};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

/// Schema keys allowed for `set_data_store_owners`.
pub const SET_OWNERS_SCHEMA_KEYS: &[&str] = &["dataStoreId", "add", "remove"];
/// Schema keys allowed for `respond_on_data_store`.
pub const RESPOND_ON_STORE_SCHEMA_KEYS: &[&str] = &["dataStoreId", "action", "dataSecurityIssueId"];

const MAX_OWNER_CHANGES: usize = 10;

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

#[derive(Debug, Default)]
struct OwnerPlan {
    add_users: Vec<NamedPerson>,
    add_teams: Vec<NamedPerson>,
    remove_users: Vec<(NamedPerson, Uuid)>,
    remove_teams: Vec<(NamedPerson, Uuid)>,
    not_found: Vec<String>,
    unchanged: Vec<String>,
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
            plan.add_users.push(user);
        }
    }
    for team in to_add.teams {
        if team_row_of(team.id).is_some() {
            plan.unchanged.push(team.name);
        } else {
            plan.add_teams.push(team);
        }
    }
    for user in to_remove.users {
        if let Some(row_id) = user_row_of(user.id) {
            plan.remove_users.push((user, row_id));
        } else {
            plan.unchanged.push(user.name);
        }
    }
    for team in to_remove.teams {
        if let Some(row_id) = team_row_of(team.id) {
            plan.remove_teams.push((team, row_id));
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

    let added: Vec<String> = plan
        .add_users
        .iter()
        .chain(plan.add_teams.iter())
        .map(|p| p.name.clone())
        .collect();
    let removed: Vec<String> = plan
        .remove_users
        .iter()
        .chain(plan.remove_teams.iter())
        .map(|(p, _)| p.name.clone())
        .collect();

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

    let store_name = row_str(&store, "name");
    Ok(PreparedAction {
        arguments: args.clone(),
        title: Some(build_owners_title(store_name.as_deref())),
        description: Vec::new(),
        effects: Some(ActionEffects {
            changes: change_lines,
            stops_working: stop_lines,
            costs: Vec::new(),
            asks_because: Some(Sentence::plain(asks_because::OWNERS)),
        }),
        button_page: Some(CitationTarget::store_owners(store_id)),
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

// ============================================================================
// respond_on_data_store
// ============================================================================

fn parse_response_action(args: &Map<String, Value>) -> Option<&'static str> {
    let value = arg_string(args, "action")?;
    RESPONSE_ACTIONS
        .iter()
        .copied()
        .find(|action| action.eq_ignore_ascii_case(&value))
}

fn response_actions_for_kind(store_kind: &str) -> Vec<&'static str> {
    RESPONSE_ACTIONS
        .iter()
        .copied()
        .filter(|action| response_action_reach(action).0.contains(&store_kind))
        .collect()
}

fn response_action_effects(
    action: &str,
    store_kind: &str,
) -> (Vec<&'static str>, Vec<&'static str>, Vec<&'static str>) {
    match action {
        "Block public access" => match store_kind {
            kind::AZURE_STORAGE_ACCOUNT => (
                vec![changes::BLOCK_PUBLIC_ACCESS_AZURE],
                vec![stops_working::BLOCK_PUBLIC_ACCESS_AZURE],
                vec![],
            ),
            kind::GCP_STORAGE_BUCKET => (
                vec![changes::BLOCK_PUBLIC_ACCESS_GCP],
                vec![stops_working::BLOCK_PUBLIC_ACCESS_GCP],
                vec![],
            ),
            _ => (
                vec![changes::BLOCK_PUBLIC_ACCESS_S3],
                vec![stops_working::BLOCK_PUBLIC_ACCESS_S3],
                vec![],
            ),
        },
        "Revoke sharing" => (
            vec![if store_kind == kind::AWS_RDS_SNAPSHOT {
                changes::REVOKE_SHARING_SNAPSHOT
            } else {
                changes::REVOKE_SHARING_SNAPSHOTS
            }],
            vec![stops_working::REVOKE_SHARING],
            vec![],
        ),
        "Turn on versioning" => (
            vec![changes::TURN_ON_VERSIONING],
            vec![],
            vec![costs::VERSIONING],
        ),
        "Turn on soft delete" => (
            vec![changes::TURN_ON_SOFT_DELETE],
            vec![],
            vec![costs::SOFT_DELETE],
        ),
        "Turn off object ACLs" => (
            vec![changes::TURN_OFF_OBJECT_ACLS],
            vec![stops_working::TURN_OFF_OBJECT_ACLS],
            vec![],
        ),
        "Turn on uniform access" => (
            vec![changes::TURN_ON_UNIFORM_ACCESS],
            vec![stops_working::TURN_ON_UNIFORM_ACCESS],
            vec![],
        ),
        "Require secure transfer" => (
            vec![changes::REQUIRE_SECURE_TRANSFER],
            vec![stops_working::REQUIRE_SECURE_TRANSFER],
            vec![],
        ),
        "Turn on point-in-time recovery" => (
            vec![changes::TURN_ON_POINT_IN_TIME_RECOVERY],
            vec![],
            vec![costs::POINT_IN_TIME_RECOVERY],
        ),
        _ => (vec![], vec![], vec![]),
    }
}

fn unavailable_sentence(reason: &str) -> &'static str {
    match reason {
        "ResponseOff" => "the store's cloud connection does not have Data security response turned on. Someone who manages the connection turns it on and runs its updated setup command, which grants only the narrow writes these fixes need.",
        "ConnectionGone" => "the store's cloud connection is gone or turned off, so it is fixed in its cloud with the issue's steps.",
        "NotThroughACloud" => "the store was not found through a cloud connection, so it is fixed in its cloud with the issue's steps.",
        "PublicByDesign" => "the store is marked public by design, so its public access stays. Turn that off in the store's Settings first if it should not be public.",
        _ => "its cloud connection cannot make the change.",
    }
}

pub fn build_respond_title(action: Option<&str>, store_name: Option<&str>) -> Sentence {
    let (Some(action), Some(name)) = (action, store_name.filter(|s| !s.is_empty())) else {
        return Sentence::plain(titles::RESPOND_UNNAMED);
    };
    let template = match action {
        "Block public access" => titles::BLOCK_PUBLIC_ACCESS,
        "Revoke sharing" => titles::REVOKE_SHARING,
        "Turn on versioning" => titles::TURN_ON_VERSIONING,
        "Turn on soft delete" => titles::TURN_ON_SOFT_DELETE,
        "Turn off object ACLs" => titles::TURN_OFF_OBJECT_ACLS,
        "Turn on uniform access" => titles::TURN_ON_UNIFORM_ACCESS,
        "Require secure transfer" => titles::REQUIRE_SECURE_TRANSFER,
        "Turn on point-in-time recovery" => titles::TURN_ON_POINT_IN_TIME_RECOVERY,
        _ => return Sentence::plain(titles::RESPOND_UNNAMED),
    };
    Sentence::of(template, vec![("store", SentenceValue::Text(quoted(name)))])
}

async fn read_response_refusal(
    ctx: &ActionContext<'_>,
    store_id: Uuid,
    store_kind: &str,
    action: &str,
) -> Result<Option<String>, DbError> {
    let applicable = response_actions_for_kind(store_kind);
    if !applicable.contains(&action) {
        let list = if applicable.is_empty() {
            "none".to_string()
        } else {
            applicable.join(", ")
        };
        return Ok(Some(format!(
            "\"{action}\" does not apply to a store of this kind. It applies to: {list}."
        )));
    }

    let row = sqlx::query(
        r#"SELECT "cloudConnectionId", "isPublicByDesign" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(ctx.project_id)
    .fetch_optional(ctx.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(row) = row else {
        return Ok(Some(format!("\"{action}\" cannot be run on this store.")));
    };
    let connection_id: Option<Uuid> = row.try_get("cloudConnectionId").ok().flatten();
    let is_public_by_design: bool = row.try_get("isPublicByDesign").unwrap_or(false);

    if action == "Block public access" && is_public_by_design {
        return Ok(Some(format!(
            "It cannot run from OneUptime now: {}",
            unavailable_sentence("PublicByDesign")
        )));
    }

    let reason = match connection_id {
        None => Some("NotThroughACloud"),
        Some(conn_id) => {
            let conn = sqlx::query(
                r#"SELECT "config", "isEnabled" FROM "CloudConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(conn_id)
            .bind(ctx.project_id)
            .fetch_optional(ctx.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            match conn {
                None => Some("ConnectionGone"),
                Some(conn) => {
                    let is_enabled: bool = conn.try_get("isEnabled").unwrap_or(false);
                    let config: Option<Value> = conn.try_get("config").ok().flatten();
                    let is_response_on = config
                        .as_ref()
                        .and_then(|c| c.get("dataSecurityResponse"))
                        .and_then(Value::as_str)
                        == Some("block");
                    if !is_enabled {
                        Some("ConnectionGone")
                    } else if !is_response_on {
                        Some("ResponseOff")
                    } else {
                        None
                    }
                }
            }
        }
    };

    Ok(reason.map(|r| {
        format!(
            "It cannot run from OneUptime now: {}",
            unavailable_sentence(r)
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
    let Some(action) = parse_response_action(args) else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let Some(store) = read_store_for_person(store_id, ctx).await? else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };

    let store_kind = row_str(&store, "kind").unwrap_or_default();
    let store_name = row_str(&store, "name");
    let (ch, st, co) = response_action_effects(action, &store_kind);
    let mut change_lines: Vec<Sentence> = ch.into_iter().map(Sentence::plain).collect();
    change_lines.push(Sentence::plain(changes::CHECKED_AGAIN_RIGHT_AFTER));

    let mut next_args = args.clone();
    next_args.insert("action".to_string(), json!(action));

    let button_page = match arg_uuid(args, "dataSecurityIssueId") {
        Some(issue_id) => CitationTarget::data_security_issue(issue_id),
        None => CitationTarget::data_store(store_id),
    };

    Ok(PreparedAction {
        arguments: next_args,
        title: Some(build_respond_title(Some(action), store_name.as_deref())),
        description: Vec::new(),
        effects: Some(ActionEffects {
            changes: change_lines,
            stops_working: st.into_iter().map(Sentence::plain).collect(),
            costs: co.into_iter().map(Sentence::plain).collect(),
            asks_because: Some(Sentence::plain(asks_because::RESPOND)),
        }),
        button_page: Some(button_page),
    })
}

/// `RespondOnDataStoreTool.checkBeforeApproval`.
pub async fn check_respond_on_store(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<Option<ActionRefusal>, DbError> {
    let store_id = arg_uuid(args, "dataStoreId");
    let action = parse_response_action(args);
    let (Some(store_id), Some(action)) = (store_id, action) else {
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: pass a store's dataStoreId and action, one of {}.",
            RESPONSE_ACTIONS.join(", ")
        ))));
    };

    let Some(store) = read_store_for_person(store_id, ctx).await? else {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: the store was not found, or the person may not read it.",
        )));
    };
    let store_kind = row_str(&store, "kind").unwrap_or_default();
    if let Some(refusal) = read_response_refusal(ctx, store_id, &store_kind, action).await? {
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: {refusal} Tell the person, and that the issue's console steps still fix it."
        ))));
    }
    Ok(None)
}
