//! The numbers of the Inventory Overview (Node's `InventoryOverviewAPI`): how many items there
//! are of each kind and from where, how many went quiet, and the ones seen first most recently.

use super::reads::{answer, id_in, text_in, total_in, ProjectReads, Rows};
use super::{assert_can_read, auth_project_request};
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::SecondsFormat;
use ou_db_pg::{virtual_column_sql, PgRow};
use ou_model_hooks::line_items::read_date;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) const ITEMS: &str = "InventoryItem";

/// How many items the card "Recently added" shows.
const RECENTLY_ADDED: u32 = 8;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Overview {
    counts: Counts,
    counts_by_type: Vec<CountOfType>,
    recently_added: Vec<AddedItem>,
}

/// The tiles. Each is the length of the list that a click on it opens.
#[derive(Default, Serialize)]
struct Counts {
    total: i64,
    discovered: i64,
    mirrored: i64,
    manual: i64,
    stale: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CountOfType {
    entity_type: String,
    count: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AddedItem {
    #[serde(rename = "_id")]
    id: String,
    display_name: String,
    entity_type: String,
    source: String,
    /// The page tells by it whether the item has a heartbeat.
    resource_type: String,
    first_seen_at: Option<String>,
    last_seen_at: Option<String>,
}

impl AddedItem {
    fn of(row: &PgRow) -> Self {
        let text = |column: &str| text_in(row, column).unwrap_or_default();
        let moment = |column: &str| {
            let moment = read_date(row.get(column))?;
            Some(moment.to_rfc3339_opts(SecondsFormat::Millis, true))
        };
        Self {
            id: id_in(row, "_id").unwrap_or_default(),
            display_name: text("displayName"),
            entity_type: text("entityType"),
            source: text("source"),
            resource_type: text("resourceType"),
            first_seen_at: moment("firstSeenAt"),
            last_seen_at: moment("lastSeenAt"),
        }
    }
}

/// The SQL that a column of an item is worked out by as it is read. The lists filter by the
/// same, so that a number and the list it opens agree.
pub(super) fn worked_out(column: &str) -> Result<String, DomainError> {
    virtual_column_sql(ITEMS, column, "t0")
        .ok_or_else(|| DomainError::Internal(format!("No {column} of an {ITEMS} is known.")))
}

/// `POST /inventory-item/overview`.
pub(super) async fn overview(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read(ITEMS, &props)?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(Overview::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    let ((counts, counts_by_type), recently_added) =
        tokio::try_join!(counted(&reads), recently_added(&reads))?;
    answer(Overview {
        counts,
        counts_by_type,
        recently_added,
    })
}

/// The tiles and the kinds, counted in one statement, over all items that are not archived.
async fn counted(reads: &ProjectReads) -> Result<(Counts, Vec<CountOfType>), DomainError> {
    let from =
        |source: &str| format!(r#"COUNT(*) FILTER (WHERE t0."source" = '{source}')::bigint"#);
    let [discovered, mirrored, manual] = ["discovered", "inventory", "manual"].map(from);
    let status = worked_out("inventoryStatus")?;
    let stale = format!("COUNT(*) FILTER (WHERE ({status}) = 'stale')::bigint");
    let entity_type = (r#"t0."entityType""#, "entityType");
    let select = [
        ("COUNT(*)::bigint", "total"),
        (discovered.as_str(), "discovered"),
        (mirrored.as_str(), "mirrored"),
        (manual.as_str(), "manual"),
        (stale.as_str(), "stale"),
    ];
    let not_archived = json!({ "isArchived": false });
    let groups = reads
        .groups(
            ITEMS,
            not_archived,
            &[entity_type],
            &select,
            &[entity_type.1],
        )
        .await?;
    let mut counts = Counts::default();
    let mut by_type = Vec::new();
    for group in &groups {
        let count = total_in(group, "total")?;
        counts.total += count;
        counts.discovered += total_in(group, "discovered")?;
        counts.mirrored += total_in(group, "mirrored")?;
        counts.manual += total_in(group, "manual")?;
        counts.stale += total_in(group, "stale")?;
        by_type.extend(
            text_in(group, entity_type.1)
                .filter(|entity_type| !entity_type.is_empty())
                .map(|entity_type| CountOfType { entity_type, count }),
        );
    }
    Ok((counts, by_type))
}

/// The items seen first most recently, the newest first.
async fn recently_added(reads: &ProjectReads) -> Result<Vec<AddedItem>, DomainError> {
    let newest = Rows {
        query: json!({ "isArchived": false, "firstSeenAt": { "_type": "NotNull" } }),
        select: json!({
            "_id": true,
            "displayName": true,
            "entityType": true,
            "source": true,
            "resourceType": true,
            "firstSeenAt": true,
            "lastSeenAt": true,
        }),
        sort: json!({ "firstSeenAt": "DESC" }),
        skip: 0,
        limit: RECENTLY_ADDED,
    };
    let rows = reads.rows(ITEMS, newest).await?;
    Ok(rows.iter().map(AddedItem::of).collect())
}
