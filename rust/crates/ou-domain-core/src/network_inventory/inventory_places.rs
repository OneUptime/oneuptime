//! What the Cluster, Host and Datacenter filters of Inventory offer (Node's
//! `InventoryPlacementOptionsAPI`): the places the list's items are in, each with how many of
//! them are there.

use super::inventory_overview::{worked_out, ITEMS};
use super::reads::{answer, text_in, total_in, ProjectReads};
use super::{assert_can_read, auth_project_request};
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// How many places a filter offers at a time. What is typed into it finds the others.
const OFFERED: u32 = 50;
/// The most a request may ask for.
const MOST_OFFERED: u32 = 100;
/// The most of what is typed that is looked for: longer than any name a place has.
const LONGEST_SEARCH: usize = 200;

#[derive(Default, Serialize)]
struct Places {
    options: Vec<Place>,
}

#[derive(Serialize)]
struct Place {
    /// Its name, as the list shows it and filters by it.
    value: String,
    count: i64,
}

/// The column of an item that says where it is on the level a filter is of.
fn column_of(level: Option<&Value>) -> Result<&'static str, DomainError> {
    match level.and_then(Value::as_str) {
        Some("cluster") => Ok("placementCluster"),
        Some("host") => Ok("placementHost"),
        Some("datacenter") => Ok("placementDatacenter"),
        _ => Err(DomainError::BadData(
            "Choose what to list: cluster, host or datacenter.".to_string(),
        )),
    }
}

/// The items to list the places of: those of the list, live or archived, that are somewhere on
/// that level, in a place whose name has what was typed in it.
fn items_asked_for(asked: &Map<String, Value>, column: &str) -> Value {
    let typed = asked.get("search").and_then(Value::as_str);
    let typed: String = typed
        .unwrap_or_default()
        .trim()
        .chars()
        .take(LONGEST_SEARCH)
        .collect();
    let place = if typed.is_empty() {
        json!({ "_type": "NotNull" })
    } else {
        json!({ "_type": "Search", "value": typed })
    };
    let is_archived = asked.get("isArchived") == Some(&Value::Bool(true));
    json!({ "isArchived": is_archived, column: place })
}

fn how_many(asked: &Map<String, Value>) -> u32 {
    let limit = asked.get("limit").and_then(Value::as_f64);
    limit.map_or(OFFERED, |limit| {
        limit.clamp(1.0, f64::from(MOST_OFFERED)) as u32
    })
}

/// `POST /inventory-item/placement-options`.
pub(super) async fn placement_options(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, asked) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read(ITEMS, &props)?;
    let column = column_of(asked.get("level"))?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(Places::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    let place = worked_out(column)?;
    let place = (place.as_str(), "place");
    let count = ("COUNT(*)::bigint", "itemCount");
    let groups = reads
        .first_groups(
            ITEMS,
            items_asked_for(&asked, column),
            place,
            count,
            how_many(&asked),
        )
        .await?;
    let options = groups
        .iter()
        .map(|group| {
            Ok(Place {
                value: text_in(group, place.1).unwrap_or_default(),
                count: total_in(group, count.1)?,
            })
        })
        .collect::<Result<_, DomainError>>()?;
    answer(Places { options })
}
