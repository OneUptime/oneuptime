//! `query_data_store_access`: who can reach a store, or what one principal can reach, from each
//! cloud's own access settings and from traces.

use super::rows::{access_row, reachable_store_row, sensitivity_of};
use super::stores::STORE_COLUMNS;
use super::{
    any_of, bad_data, check_store, columns, fields, holding, is_set, listed, store_asked, text,
    Answer, DataTypes, Reads, MOST_ROWS,
};
use crate::data_security::actions::words::CitationTarget;
use crate::data_security::ai::input::access_level_rank;
use crate::data_security::risk::Sensitivity;
use ou_ai::read_widgets::shown::figure;
use ou_ai::read_widgets::Column;
use ou_ai::setup_actions::words::{text as said, Sentence};
use ou_ai::tool_serialize::{arg_boolean, arg_string, Page, Row};
use ou_db_pg::{DbError, PgRow};
use serde_json::{json, Map, Value};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most ways in one answer is made of: they are put in their order here.
const MOST_ENTRIES: u32 = 20_000;
/// How many stores are read at a time.
const STORES_AT_ONCE: usize = 500;

const ENTRY_COLUMNS: [&str; 10] = [
    "dataStoreId",
    "principal",
    "principalName",
    "principalType",
    "accessLevel",
    "grantedVia",
    "isExternal",
    "isPublic",
    "isSeenInTraces",
    "lastUsedAt",
];

/// The ways into stores that a question is about.
#[derive(Debug)]
pub(super) struct Entries {
    /// Those that were read, the widest open first.
    pub(super) sorted: Vec<PgRow>,
    /// How many there are.
    pub(super) total: u64,
}

pub(super) async fn query_data_store_access(
    reads: Reads<'_>,
    args: &Map<String, Value>,
) -> Result<Answer, DbError> {
    let external_only = arg_boolean(args, "externalOnly") == Some(true);
    let page = Page::asked(args, 25, MOST_ROWS);
    match (store_asked(args)?, arg_string(args, "principal")) {
        (Some(store), None) => who_can_reach(reads, store, external_only, page).await,
        (None, Some(principal)) => {
            what_it_reaches(reads, principal, external_only, page).await
        }
        _ => Err(bad_data(
            "Pass exactly one of dataStoreId (who can reach a store) and principal (what one principal can reach).",
        )),
    }
}

/// Everybody who can reach `store`.
async fn who_can_reach(
    reads: Reads<'_>,
    store: Uuid,
    external_only: bool,
    page: Page,
) -> Result<Answer, DbError> {
    let entries = of_store(reads, store, external_only).await?;
    if entries.total == 0 {
        // Nobody can reach a store that is not there.
        check_store(reads, store).await?;
    }
    let rows: Vec<Row> = page_of(&entries.sorted, page).map(access_row).collect();
    Ok(Answer::page_of(
        Sentence::of(
            "Who can reach the data store - {{count}} found",
            vec![("count", figure(entries.total))],
        ),
        page,
        &rows,
        entries.total,
        CitationTarget::data_store(store).to_json(),
    ))
}

/// Every store `principal`, a part of its id or of its name, can reach, the most sensitive
/// first.
async fn what_it_reaches(
    reads: Reads<'_>,
    principal: &str,
    external_only: bool,
    page: Page,
) -> Result<Answer, DbError> {
    let query = json!({
        "filterGroups": {
            "_type": "FilterGroups",
            "match": "AnyOf",
            "groups": [
                { "principal": holding(principal) },
                { "principalName": holding(principal) },
            ],
        },
    });
    let found = entries(reads, fields(query), external_only).await?;
    let read = found.sorted.len() as u64;
    // Each way in once: a row tells no more of it than this.
    let mut seen = HashSet::new();
    let mut ways: Vec<&PgRow> = Vec::new();
    for entry in &found.sorted {
        let way = ["dataStoreId", "principal", "accessLevel", "grantedVia"];
        if seen.insert(way.map(|column| text(entry, column))) {
            ways.push(entry);
        }
    }
    let stores = stores_named(reads, &ways).await?;
    let mut reached: Vec<(&PgRow, &PgRow)> = ways
        .iter()
        .filter_map(|entry| Some((*entry, stores.get(text(entry, "dataStoreId"))?)))
        .collect();
    let left_out = ways.len() - reached.len();
    reached.sort_by_key(|(_, store)| {
        let risk = store.get("riskScore").and_then(Value::as_i64);
        Reverse((Sensitivity::parse(&sensitivity_of(store)), risk))
    });

    let mut types = DataTypes::of(reads);
    let shown: Vec<(&PgRow, &PgRow)> = page_of(&reached, page).copied().collect();
    let held: Vec<String> = shown
        .iter()
        .flat_map(|(_, store)| listed(store, "dataTypeIds"))
        .collect();
    let names = types.naming(&held).await?;
    let rows: Vec<Row> = shown
        .iter()
        .map(|(entry, store)| reachable_store_row(entry, store, names))
        .collect();
    let title = Sentence::of(
        "What \"{{principal}}\" can reach ({{count}})",
        vec![
            ("principal", said(principal)),
            ("count", figure(rows.len())),
        ],
    );
    let columns = [
        Column::text("store", "Store"),
        Column::text("sensitivity", "Sensitivity"),
        Column::text("level", "Access"),
        Column::text("grantedVia", "Granted via"),
        Column::text("principal", "Principal"),
    ];
    let mut answer = Answer::page_of(
        Sentence::of(
            "Data stores \"{{principal}}\" can reach - {{count}} found",
            vec![
                ("principal", said(principal)),
                ("count", figure(reached.len())),
            ],
        ),
        page,
        &rows,
        reached.len() as u64,
        json!({ "type": "DataSecurityAccess" }),
    )
    .with_table(&title, &columns, &rows);
    if found.total > read {
        answer.told.is_truncated = true;
        answer.told.add(&format!(
            "\n\nOnly the first {read} of {} ways in that name it were read: name the principal more fully.",
            found.total
        ));
    }
    if left_out > 0 {
        answer.told.add(&format!(
            "\n\nLeft out: {left_out} more, into stores that are archived or that you may not open."
        ));
    }
    Ok(answer)
}

/// The rows of `page`.
fn page_of<T>(rows: &[T], page: Page) -> impl Iterator<Item = &T> {
    rows.iter()
        .skip(page.skip as usize)
        .take(page.limit as usize)
}

/// The ways into `store`; only those from outside the project's accounts with `external_only`.
pub(super) async fn of_store(
    reads: Reads<'_>,
    store: Uuid,
    external_only: bool,
) -> Result<Entries, DbError> {
    let query = fields(json!({ "dataStoreId": store.to_string() }));
    entries(reads, query, external_only).await
}

/// The ways in that `query` takes: open to anyone first, then those from outside the project's
/// accounts, then the most each allows.
async fn entries(
    reads: Reads<'_>,
    mut query: Map<String, Value>,
    external_only: bool,
) -> Result<Entries, DbError> {
    if external_only {
        query.insert("isExternal".to_string(), json!(true));
    }
    let total = reads.count("DataStoreAccess", query.clone()).await?;
    let mut sorted = reads
        .records(
            "DataStoreAccess",
            query,
            &columns(&ENTRY_COLUMNS),
            Some("isPublic"),
            Page::first(MOST_ENTRIES),
        )
        .await?;
    sorted.sort_by_key(|entry| {
        Reverse((
            is_set(entry, "isPublic"),
            is_set(entry, "isExternal"),
            access_level_rank(Some(text(entry, "accessLevel"))),
        ))
    });
    Ok(Entries { sorted, total })
}

/// The stores that `ways` lead into and whoever asks may open, by their ids.
async fn stores_named(
    reads: Reads<'_>,
    ways: &[&PgRow],
) -> Result<HashMap<String, PgRow>, DbError> {
    let mut ids: Vec<&str> = ways
        .iter()
        .map(|entry| text(entry, "dataStoreId"))
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let mut stores = HashMap::new();
    for ids in ids.chunks(STORES_AT_ONCE) {
        let query = json!({ "_id": any_of(ids), "isArchived": false });
        let found = reads
            .records(
                "DataStore",
                fields(query),
                &columns(&STORE_COLUMNS),
                None,
                Page::first(STORES_AT_ONCE as u32),
            )
            .await?;
        stores.extend(
            found
                .into_iter()
                .map(|store| (text(&store, "_id").to_string(), store)),
        );
    }
    Ok(stores)
}
