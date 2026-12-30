//! ClickHouse's mutations, merges and settings, for the support bundle and
//! for the ClickHouse page of OneUptime Health. A mutation's `command` is
//! never read: it can hold the values of rows.

use ou_db_ch::ClickHouseClient;
use ou_log_redaction::scrub_secrets_from_message;
use serde_json::{json, Value};

use super::{ch_probe, clip_chars, text_of, to_iso_or_null, to_number_or_null};

/// The longest reason a mutation failed for that is said.
const FAIL_REASON_MAX_LENGTH: usize = 500;

/// How many mutations ClickHouse knows.
pub(crate) struct MutationCounts {
    pub(super) total: Value,
    pub(crate) unfinished: Value,
    pub(crate) failed: Value,
}

/// A mutation that is unfinished, or that failed.
pub(crate) struct Mutation {
    pub(crate) database: String,
    pub(crate) table: String,
    pub(crate) id: String,
    pub(super) is_done: Value,
    pub(crate) parts_to_do: Value,
    pub(crate) created_at: Value,
    pub(crate) failed_at: Value,
    /// Why, with its secrets hidden.
    pub(crate) fail_reason: Option<String>,
}

pub(crate) async fn read_mutation_counts(client: &ClickHouseClient) -> Option<MutationCounts> {
    let rows = ch_probe(
        client,
        "SELECT count() AS total, countIf(is_done = 0) AS unfinished, countIf(latest_fail_reason != '') AS failed FROM system.mutations",
        "system.mutations summary",
    )
    .await?;
    let row = rows.first()?;
    let number = |name: &str| row.get(name).map_or(Value::Null, to_number_or_null);
    Some(MutationCounts {
        total: number("total"),
        unfinished: number("unfinished"),
        failed: number("failed"),
    })
}

/// The mutations that are unfinished or failed, the oldest first.
pub(crate) async fn read_open_mutations(client: &ClickHouseClient) -> Option<Vec<Mutation>> {
    let rows = ch_probe(
        client,
        "SELECT database, table, mutation_id, is_done, parts_to_do, toString(create_time, 'UTC') AS created_at, toString(latest_fail_time, 'UTC') AS failed_at, latest_fail_reason FROM system.mutations WHERE is_done = 0 OR latest_fail_reason != '' ORDER BY create_time ASC LIMIT 50",
        "system.mutations items",
    )
    .await?;
    let read = rows.iter().map(|row| {
        let reason = scrub_secrets_from_message(&text_of(row.get("latest_fail_reason")));
        Mutation {
            database: text_of(row.get("database")),
            table: text_of(row.get("table")),
            id: text_of(row.get("mutation_id")),
            is_done: row.get("is_done").map_or(Value::Null, to_number_or_null),
            parts_to_do: row
                .get("parts_to_do")
                .map_or(Value::Null, to_number_or_null),
            created_at: row.get("created_at").map_or(Value::Null, to_iso_or_null),
            failed_at: row.get("failed_at").map_or(Value::Null, to_iso_or_null),
            fail_reason: (!reason.is_empty()).then(|| clip_chars(&reason, FAIL_REASON_MAX_LENGTH)),
        }
    });
    Some(read.collect())
}

/// How many merges ClickHouse has running.
pub(crate) async fn read_active_merges(client: &ClickHouseClient) -> Option<Value> {
    let rows = ch_probe(
        client,
        "SELECT count() AS merges FROM system.merges",
        "system.merges",
    )
    .await?;
    rows.first()?.get("merges").map(to_number_or_null)
}

/// The settings of `table` with these names, as `[{ name, value }]`.
pub(crate) async fn read_settings(
    client: &ClickHouseClient,
    table: &str,
    names: &[&str],
) -> Option<Value> {
    let names = names.join("','");
    let query =
        format!("SELECT name, value FROM {table} WHERE name IN ('{names}') ORDER BY name ASC");
    let rows = ch_probe(client, &query, table).await?;
    let read = rows
        .iter()
        .map(|row| json!({ "name": text_of(row.get("name")), "value": text_of(row.get("value")) }));
    Some(read.collect())
}
