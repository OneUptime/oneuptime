//! Saving the changes to who is on call in a schedule's layers, all at once (Node
//! `Types/OnCallDutyPolicy/ScheduleLayersSave.ts`): the request a save sends, as the server
//! reads it, and what it writes - its plan - as worked out from the layers as they are saved.
//!
//! A save names every layer the schedule keeps, the highest priority first, each with the
//! people who take turns in it in turn order - someone already in it by the row they are in
//! it by (`layerUserId`), someone added by their user id alone - and the layers it deletes:
//!
//! ```json
//! { "basedOnVersion": "1-…", "layers": [{ "layerId": "…", "users": [{ "layerUserId": "…", "userId": "…" }, { "userId": "…" }] }], "deletedLayerIds": ["…"] }
//! ```

use crate::incidents_api::is_uuid_text;
use crate::schedule_math::{
    compare_text, normalize_id, ScheduleLayersSaveUtil, ScheduleLayersState,
    ScheduleLayersStateLayer, ScheduleLayersStateLayerUser,
};
use ou_config::js::trim as js_trim;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// The most layers one save names (`SCHEDULE_LAYERS_SAVE_MAX_LAYERS`).
pub const SCHEDULE_LAYERS_SAVE_MAX_LAYERS: usize = 100;

/// The most people one layer of a save names (`SCHEDULE_LAYERS_SAVE_MAX_USERS_PER_LAYER`).
pub const SCHEDULE_LAYERS_SAVE_MAX_USERS_PER_LAYER: usize = 500;

/// The most people one save names, in all its layers (`SCHEDULE_LAYERS_SAVE_MAX_USERS`).
pub const SCHEDULE_LAYERS_SAVE_MAX_USERS: usize = 2000;

/// The longest version a save names, in UTF-16 units: `getVersion`'s are far shorter.
const MAX_VERSION_LENGTH: usize = 200;

/// A person in a layer, as a save names them (`ScheduleLayersSaveUser`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayersSaveUser {
    /// The row they are already in the layer by; none for someone added.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_user_id: Option<String>,
    /// Who.
    pub user_id: String,
}

/// A layer the schedule keeps, as a save names it (`ScheduleLayersSaveLayer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayersSaveLayer {
    /// The layer.
    pub layer_id: String,
    /// Who takes turns in it, in turn order.
    pub users: Vec<ScheduleLayersSaveUser>,
}

/// A save (`ScheduleLayersSaveRequest`), its ids lower-cased.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayersSaveRequest {
    /// The version of the layers the changes were made to.
    pub based_on_version: String,
    /// Every layer the schedule keeps, the highest priority first.
    pub layers: Vec<ScheduleLayersSaveLayer>,
    /// The layers it no longer has.
    pub deleted_layer_ids: Vec<String>,
}

/// A layer moved to another place (`ScheduleLayerOrderWrite`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayerOrderWrite {
    /// The layer, as it is saved.
    pub layer: ScheduleLayersStateLayer,
    /// Its place now, 1 the highest priority.
    pub order: i32,
}

/// A person moved to another turn (`ScheduleLayerUserOrderWrite`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayerUserOrderWrite {
    /// Their row, as it is saved.
    pub layer_user: ScheduleLayersStateLayerUser,
    /// Their turn now, 1 the first.
    pub order: i32,
}

/// A person added to a layer (`ScheduleLayerUserCreate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayerUserCreate {
    /// The layer.
    pub layer_id: String,
    /// Who.
    pub user_id: String,
    /// Their turn, 1 the first.
    pub order: i32,
}

/// What a save changes in one layer it keeps (`ScheduleLayerChanges`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayerChanges {
    /// The layer.
    pub layer_id: String,
    /// People added to it.
    pub added_count: usize,
    /// People taken out of it.
    pub removed_count: usize,
    /// Whether the people it had, and still has, take turns in another order.
    pub is_turn_order_changed: bool,
}

/// What a save changes (`ScheduleLayersChanges`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayersChanges {
    /// Whether it changes anything.
    pub has_changes: bool,
    /// Whether the layers it keeps are in another order of priority.
    pub is_layer_order_changed: bool,
    /// The layers it deletes, as the schedule had them, highest priority first.
    pub deleted_layer_ids: Vec<String>,
    /// The layers it keeps that change, highest priority first.
    pub layers: Vec<ScheduleLayerChanges>,
}

/// What a save writes, and what the person changed (`ScheduleLayersSavePlan`). The orders it
/// writes are 1 to n in each list it changes; a list nothing changes in is left as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayersSavePlan {
    /// The layers deleted.
    pub layer_deletes: Vec<ScheduleLayersStateLayer>,
    /// The layers kept, at their new places.
    pub layer_order_updates: Vec<ScheduleLayerOrderWrite>,
    /// The people taken out of the layers kept.
    pub layer_user_deletes: Vec<ScheduleLayersStateLayerUser>,
    /// The people kept, at their new turns.
    pub layer_user_order_updates: Vec<ScheduleLayerUserOrderWrite>,
    /// The people added.
    pub layer_user_creates: Vec<ScheduleLayerUserCreate>,
    /// The people in the layers deleted: they go with their layer.
    pub layer_users_of_deleted_layers: Vec<ScheduleLayersStateLayerUser>,
    /// Whether the places it writes are ones the person chose - a layer moved up or down -
    /// rather than ones a deletion moves along.
    pub layer_order_updates_are_moves: bool,
    /// The turns it writes in a layer whose turn order the person changed.
    pub layer_user_moves: Vec<ScheduleLayerUserOrderWrite>,
    /// What changed, as the page says it.
    pub changes: ScheduleLayersChanges,
}

/// What a save did (`ScheduleLayersSaveResult`, as `resultToJSON` writes it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleLayersSaveResult {
    /// The version the layers are at now, for the next save.
    pub version: String,
    /// Layers deleted.
    pub deleted_layers: usize,
    /// Layers moved up or down.
    pub moved_layers: usize,
    /// People added.
    pub added_layer_users: usize,
    /// People taken out.
    pub removed_layer_users: usize,
    /// People put in another turn order.
    pub moved_layer_users: usize,
}

/// An object of a body; none for anything else (`asRecord`).
fn as_record(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

/// An id a save names, lower-cased; else the save is refused with `problem` (`readId`).
fn read_id(value: Option<&Value>, problem: &str) -> Result<String, String> {
    match value.and_then(Value::as_str) {
        Some(text) if is_uuid_text(js_trim(text)) => Ok(normalize_id(text)),
        _ => Err(problem.to_string()),
    }
}

/// A list a save names; none for `undefined` and `null`.
fn is_unset(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null))
}

/// A list as it is stored: by order, twins by id (`byOrderThenId`).
fn by_order_then_id(a: (i32, &str), b: (i32, &str)) -> std::cmp::Ordering {
    a.0.cmp(&b.0)
        .then_with(|| compare_text(&normalize_id(a.1), &normalize_id(b.1)))
}

/// The layers in priority order, the highest first, twins by id
/// (`getLayersInPriorityOrder`).
pub fn layers_in_priority_order(state: &ScheduleLayersState) -> Vec<ScheduleLayersStateLayer> {
    let mut layers = state.layers.clone();
    layers.sort_by(|a, b| by_order_then_id((a.order, &a.id), (b.order, &b.id)));
    layers
}

/// The people of a layer as they take turns: by their order, twins by id
/// (`getLayerUsersInTurnOrder`).
pub fn layer_users_in_turn_order(
    state: &ScheduleLayersState,
    layer_id: &str,
) -> Vec<ScheduleLayersStateLayerUser> {
    let layer_id = normalize_id(layer_id);
    let mut rows: Vec<ScheduleLayersStateLayerUser> = state
        .layer_users
        .iter()
        .filter(|row| normalize_id(&row.layer_id) == layer_id)
        .cloned()
        .collect();
    rows.sort_by(|a, b| by_order_then_id((a.order, &a.id), (b.order, &b.id)));
    rows
}

/// A save that changes nothing: the layers as they are saved, in their order, each with its
/// people in theirs (`getUnchangedRequest`) - what `GET .../layers` answers.
pub fn unchanged_request(state: &ScheduleLayersState) -> ScheduleLayersSaveRequest {
    ScheduleLayersSaveRequest {
        based_on_version: ScheduleLayersSaveUtil::get_version(state),
        layers: layers_in_priority_order(state)
            .iter()
            .map(|layer| ScheduleLayersSaveLayer {
                layer_id: normalize_id(&layer.id),
                users: layer_users_in_turn_order(state, &layer.id)
                    .iter()
                    .map(|row| ScheduleLayersSaveUser {
                        layer_user_id: Some(normalize_id(&row.id)),
                        user_id: normalize_id(&row.user_id),
                    })
                    .collect(),
            })
            .collect(),
        deleted_layer_ids: Vec::new(),
    }
}

/// The people a save names in one layer, as the server reads them; `named_rows` are the rows
/// named so far in the whole save.
fn read_layer_users(
    raw_users: &[Value],
    named_rows: &mut HashSet<String>,
) -> Result<Vec<ScheduleLayersSaveUser>, String> {
    let mut users = Vec::with_capacity(raw_users.len());
    for raw_user in raw_users {
        let user = as_record(raw_user).ok_or(
            "Each person in a layer's users is { userId }, with the layerUserId of their row when they are in the layer already.",
        )?;
        let user_id = read_id(
            user.get("userId"),
            "Each person in a layer's users is named by their userId.",
        )?;
        let raw_layer_user_id = user.get("layerUserId");
        if is_unset(raw_layer_user_id) {
            users.push(ScheduleLayersSaveUser {
                layer_user_id: None,
                user_id,
            });
            continue;
        }
        let layer_user_id = read_id(
            raw_layer_user_id,
            "A layerUserId is the row a person is already in a layer by: leave it out for someone added.",
        )?;
        if !named_rows.insert(layer_user_id.clone()) {
            return Err(format!(
                "Name each person already in a layer once: {layer_user_id} is named twice."
            ));
        }
        users.push(ScheduleLayersSaveUser {
            layer_user_id: Some(layer_user_id),
            user_id,
        });
    }
    Ok(users)
}

/// A save as the server reads it (`parseRequest`): every id an id, each layer and each row
/// named once, and no more than a schedule could hold - or why not, in Node's words. Whether
/// the ids are the schedule's is [`plan_save_layers`]'s to say.
pub fn parse_save_layers_request(body: &Value) -> Result<ScheduleLayersSaveRequest, String> {
    let record = as_record(body)
        .ok_or("Send the layers to save: basedOnVersion, layers and deletedLayerIds.")?;
    let based_on_version = record
        .get("basedOnVersion")
        .and_then(Value::as_str)
        .filter(|version| {
            !js_trim(version).is_empty() && version.encode_utf16().count() <= MAX_VERSION_LENGTH
        })
        .ok_or(
            "Send basedOnVersion: the version of the layers your changes were made to. Read the layers again and send the version they are at.",
        )?;
    let raw_layers = record.get("layers").and_then(Value::as_array).ok_or(
        "Send layers as a list: every layer the schedule keeps, the highest priority first.",
    )?;
    let too_many_layers = format!("A save names at most {SCHEDULE_LAYERS_SAVE_MAX_LAYERS} layers.");
    if raw_layers.len() > SCHEDULE_LAYERS_SAVE_MAX_LAYERS {
        return Err(too_many_layers);
    }
    let raw_deleted = record.get("deletedLayerIds");
    let deleted_values: &[Value] = match raw_deleted {
        Some(Value::Array(values)) => values,
        _ if is_unset(raw_deleted) => &[],
        _ => {
            return Err(
                "Send deletedLayerIds as a list: the layers the schedule no longer has."
                    .to_string(),
            )
        }
    };
    if deleted_values.len() > SCHEDULE_LAYERS_SAVE_MAX_LAYERS {
        return Err(too_many_layers);
    }

    let mut named_layers: HashSet<String> = HashSet::new();
    let mut name_layer = |layer_id: &str| -> Result<(), String> {
        if named_layers.insert(layer_id.to_string()) {
            Ok(())
        } else {
            Err(format!(
                "Name each layer once, in layers or in deletedLayerIds: {layer_id} is named twice."
            ))
        }
    };
    let mut named_rows: HashSet<String> = HashSet::new();
    let mut user_count = 0;
    let mut layers = Vec::with_capacity(raw_layers.len());
    for raw_layer in raw_layers {
        let layer = as_record(raw_layer).ok_or("Each layer in layers is { layerId, users }.")?;
        let layer_id = read_id(
            layer.get("layerId"),
            "Each layer in layers is named by its layerId.",
        )?;
        name_layer(&layer_id)?;
        let raw_users = layer.get("users").and_then(Value::as_array).ok_or_else(|| {
            format!("Send the users of layer {layer_id} as a list: the people who take turns in it, in turn order.")
        })?;
        if raw_users.len() > SCHEDULE_LAYERS_SAVE_MAX_USERS_PER_LAYER {
            return Err(format!(
                "A layer takes at most {SCHEDULE_LAYERS_SAVE_MAX_USERS_PER_LAYER} people."
            ));
        }
        user_count += raw_users.len();
        if user_count > SCHEDULE_LAYERS_SAVE_MAX_USERS {
            return Err(format!(
                "A save names at most {SCHEDULE_LAYERS_SAVE_MAX_USERS} people."
            ));
        }
        let users = read_layer_users(raw_users, &mut named_rows)?;
        layers.push(ScheduleLayersSaveLayer { layer_id, users });
    }
    let mut deleted_layer_ids = Vec::with_capacity(deleted_values.len());
    for value in deleted_values {
        let layer_id = read_id(
            Some(value),
            "Each of deletedLayerIds is the id of a layer the schedule no longer has.",
        )?;
        name_layer(&layer_id)?;
        deleted_layer_ids.push(layer_id);
    }
    Ok(ScheduleLayersSaveRequest {
        based_on_version: based_on_version.to_string(),
        layers,
        deleted_layer_ids,
    })
}

/// What a save writes to the layers as they are saved (`state`), and what it changes
/// (`plan`) - or why it is no save of these layers, in Node's words: a layer of the schedule
/// it does not name, one it names that the schedule does not have, a row that is not in the
/// layer it is named under or that is someone else's, every layer deleted.
pub fn plan_save_layers(
    state: &ScheduleLayersState,
    request: &ScheduleLayersSaveRequest,
) -> Result<ScheduleLayersSavePlan, String> {
    let stored_layers = layers_in_priority_order(state);
    let stored_layer_by_id: HashMap<String, &ScheduleLayersStateLayer> = stored_layers
        .iter()
        .map(|layer| (normalize_id(&layer.id), layer))
        .collect();
    let stored_row_by_id: HashMap<String, &ScheduleLayersStateLayerUser> = state
        .layer_users
        .iter()
        .map(|row| (normalize_id(&row.id), row))
        .collect();
    let kept_layer_ids: Vec<String> = request
        .layers
        .iter()
        .map(|layer| normalize_id(&layer.layer_id))
        .collect();
    let deleted_layer_ids: HashSet<String> = request
        .deleted_layer_ids
        .iter()
        .map(|id| normalize_id(id))
        .collect();

    for layer_id in kept_layer_ids
        .iter()
        .chain(request.deleted_layer_ids.iter())
    {
        let layer_id = normalize_id(layer_id);
        if !stored_layer_by_id.contains_key(&layer_id) {
            return Err(format!(
                "{layer_id} is not a layer of this schedule. Read its layers again and save your changes to them."
            ));
        }
    }
    for layer in &stored_layers {
        let layer_id = normalize_id(&layer.id);
        if !kept_layer_ids.contains(&layer_id) && !deleted_layer_ids.contains(&layer_id) {
            return Err(format!(
                "Name every layer of the schedule, in layers or in deletedLayerIds: layer {layer_id} is not named."
            ));
        }
    }
    if !stored_layers.is_empty() && kept_layer_ids.is_empty() {
        return Err(
            "A schedule must have at least one layer. Add another layer before deleting this one."
                .to_string(),
        );
    }

    // Layers: deleted, then the ones kept in their new priority order.
    let layer_deletes: Vec<ScheduleLayersStateLayer> = stored_layers
        .iter()
        .filter(|layer| deleted_layer_ids.contains(&normalize_id(&layer.id)))
        .cloned()
        .collect();
    let stored_kept_layer_ids: Vec<String> = stored_layers
        .iter()
        .map(|layer| normalize_id(&layer.id))
        .filter(|layer_id| !deleted_layer_ids.contains(layer_id))
        .collect();
    let is_layer_order_changed = stored_kept_layer_ids != kept_layer_ids;
    let mut layer_order_updates = Vec::new();
    if is_layer_order_changed || !layer_deletes.is_empty() {
        for (place, layer_id) in (1..).zip(&kept_layer_ids) {
            let layer = stored_layer_by_id[layer_id];
            if layer.order != place {
                layer_order_updates.push(ScheduleLayerOrderWrite {
                    layer: layer.clone(),
                    order: place,
                });
            }
        }
    }

    // People: in each layer kept, the turn order it is to have.
    let mut layer_user_deletes = Vec::new();
    let mut layer_user_order_updates = Vec::new();
    let mut layer_user_moves = Vec::new();
    let mut layer_user_creates = Vec::new();
    let mut layer_changes = Vec::new();
    for request_layer in &request.layers {
        let layer_id = normalize_id(&request_layer.layer_id);
        let stored_users = layer_users_in_turn_order(state, &layer_id);
        let mut kept_rows: HashSet<String> = HashSet::new();
        let mut request_kept_rows: Vec<String> = Vec::new();
        let mut added_count = 0;
        for user in &request_layer.users {
            let Some(layer_user_id) = &user.layer_user_id else {
                added_count += 1;
                continue;
            };
            let layer_user_id = normalize_id(layer_user_id);
            let stored = stored_row_by_id.get(&layer_user_id).ok_or_else(|| {
                format!("{layer_user_id} is not a person in this schedule's layers. Leave out the layerUserId of someone you add.")
            })?;
            if normalize_id(&stored.layer_id) != layer_id {
                return Err(format!(
                    "{layer_user_id} is a person in another layer. To move someone to another layer, add them to it and take them out of the one they are in."
                ));
            }
            if normalize_id(&stored.user_id) != normalize_id(&user.user_id) {
                return Err(format!(
                    "{layer_user_id} is the row of another person: send the userId it holds, or add the person you mean."
                ));
            }
            kept_rows.insert(layer_user_id.clone());
            request_kept_rows.push(layer_user_id);
        }
        let (stored_kept, removed): (Vec<_>, Vec<_>) = stored_users
            .into_iter()
            .partition(|row| kept_rows.contains(&normalize_id(&row.id)));
        let stored_kept_rows: Vec<String> = stored_kept
            .iter()
            .map(|row| normalize_id(&row.id))
            .collect();
        let is_turn_order_changed = stored_kept_rows != request_kept_rows;
        if !is_turn_order_changed && added_count == 0 && removed.is_empty() {
            continue;
        }
        layer_changes.push(ScheduleLayerChanges {
            layer_id: layer_id.clone(),
            added_count,
            removed_count: removed.len(),
            is_turn_order_changed,
        });
        layer_user_deletes.extend(removed);
        for (turn, user) in (1..).zip(&request_layer.users) {
            let Some(layer_user_id) = &user.layer_user_id else {
                layer_user_creates.push(ScheduleLayerUserCreate {
                    layer_id: layer_id.clone(),
                    user_id: normalize_id(&user.user_id),
                    order: turn,
                });
                continue;
            };
            let stored = stored_row_by_id[&normalize_id(layer_user_id)];
            if stored.order == turn {
                continue;
            }
            let write = ScheduleLayerUserOrderWrite {
                layer_user: stored.clone(),
                order: turn,
            };
            if is_turn_order_changed {
                layer_user_moves.push(write.clone());
            }
            layer_user_order_updates.push(write);
        }
    }

    let layer_users_of_deleted_layers = layer_deletes
        .iter()
        .flat_map(|layer| layer_users_in_turn_order(state, &layer.id))
        .collect();
    let has_changes =
        is_layer_order_changed || !layer_deletes.is_empty() || !layer_changes.is_empty();
    Ok(ScheduleLayersSavePlan {
        changes: ScheduleLayersChanges {
            has_changes,
            is_layer_order_changed,
            deleted_layer_ids: layer_deletes
                .iter()
                .map(|layer| normalize_id(&layer.id))
                .collect(),
            layers: layer_changes,
        },
        layer_deletes,
        layer_order_updates,
        layer_user_deletes,
        layer_user_order_updates,
        layer_user_creates,
        layer_users_of_deleted_layers,
        layer_order_updates_are_moves: is_layer_order_changed,
        layer_user_moves,
    })
}

impl ScheduleLayersSavePlan {
    /// Whether the save writes nothing at all (`isEmpty`).
    pub fn is_empty(&self) -> bool {
        self.layer_deletes.is_empty()
            && self.layer_order_updates.is_empty()
            && self.layer_user_deletes.is_empty()
            && self.layer_user_order_updates.is_empty()
            && self.layer_user_creates.is_empty()
    }

    /// What the save did, the layers at `version` once it is written (`getResult`).
    pub fn result(&self, version: String) -> ScheduleLayersSaveResult {
        ScheduleLayersSaveResult {
            version,
            deleted_layers: self.layer_deletes.len(),
            moved_layers: if self.layer_order_updates_are_moves {
                self.layer_order_updates.len()
            } else {
                0
            },
            added_layer_users: self.layer_user_creates.len(),
            removed_layer_users: self.layer_user_deletes.len(),
            moved_layer_users: self.layer_user_moves.len(),
        }
    }
}
