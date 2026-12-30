//! A row is sent to ClickHouse with its attributes or labels, and without their keys beside them
//! (#12622): ClickHouse works those out, keeps them in `attributeKeys` or `labelKeys` and measures
//! them with the row for the bill. So it is stored and billed as a row that was sent with its keys,
//! as every row was before, and still is by an older server that runs beside a newer one.

use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseBaseline, ClickHouseError};
use serde_json::{json, Value};
use std::collections::BTreeSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The columns of keys, each with the column whose keys it holds.
const KEYS_OF: [(&str, &str); 2] = [("attributeKeys", "attributes"), ("labelKeys", "labels")];

/// A table, its column of keys, and the column they are of.
type WithKeys = (&'static str, &'static str, &'static str);

/// Every table of the schema that keeps the keys of a column of its rows.
fn tables_with_keys() -> Result<BTreeSet<WithKeys>, ClickHouseError> {
    let mut tables = BTreeSet::new();
    for object in ClickHouseBaseline::embedded()?.objects() {
        for (keys, of) in KEYS_OF {
            if object.find_column_def(keys).is_some() {
                tables.insert((object.name().trim_end_matches("Local"), keys, of));
            }
        }
    }
    Ok(tables)
}

/// Rows are written into a table that spreads them over the servers, and stored in one behind it.
/// Either can be where the keys are missed, so both have to work them out.
#[test]
fn every_table_that_keeps_keys_works_them_out() -> TestResult {
    let tables = tables_with_keys()?;
    assert!(
        tables.contains(&("LogItemV3", "attributeKeys", "attributes"))
            && tables.contains(&("KubernetesCostAllocationV1", "labelKeys", "labels")),
        "{tables:?}"
    );
    let baseline = ClickHouseBaseline::embedded()?;
    for (table, keys, of) in tables {
        for name in [table.to_string(), format!("{table}Local")] {
            let object = baseline.find_object(&name).ok_or(name.clone())?;
            assert!(object.find_column_def(of).is_some(), "{name} has no {of}");
            let column = object.find_column_def(keys);
            assert_eq!(
                column.and_then(|column| column.default_expression()),
                Some(format!("mapKeys({of})").as_str()),
                "{keys} of {name}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_row_sent_without_its_keys_is_stored_and_billed_as_one_sent_with_them() -> TestResult {
    let tables = tables_with_keys()?;
    let names: Vec<&str> = tables.iter().map(|(table, ..)| *table).collect();
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&names).await?);
    // Telemetry waits in ClickHouse for more of its table. What must be there at once does not.
    let in_a_batch = client.insert_settings();
    let ways = [in_a_batch, &in_a_batch.synchronous()];
    for (table, keys, of) in tables {
        let mut project = 0;
        for way in ways {
            // With an older server's row beside it, sent with the keys in the order it had them in.
            let mut rows = String::new();
            for sent in [None, Some(json!(["http.route", "größe", "Host"]))] {
                project += 1;
                let mut row = json!({
                    "projectId": format!("project-{project}"),
                    "retentionDate": "2099-01-01 00:00:00",
                    of: { "Host": "", "größe": "42", "http.route": "/cart" },
                });
                if let Some(sent) = sent {
                    row[keys] = sent;
                }
                rows.push_str(&format!("{row}\n"));
            }
            client
                .insert_json_each_row_bytes_with_settings(table, rows.as_bytes(), way)
                .await?;
        }
        // A search asks which keys a row has, and the bill how large it is: `byteSize(*)`.
        let stored: Vec<Value> = client
            .query_json_rows(&format!(
                "SELECT arraySort({keys}) AS keys, toUInt32(count()) AS rows, \
                 toUInt32(uniqExact(byteSize(*))) AS sizes, \
                 toUInt32(countIf({keys} = mapKeys({of}))) AS inOrder FROM {table} GROUP BY keys"
            ))
            .await?;
        let as_one = json!({
            "keys": ["Host", "größe", "http.route"], "rows": 4, "sizes": 1, "inOrder": 2,
        });
        assert_eq!(stored, [as_one], "{table}");
    }
    Ok(())
}
