//! What the module makes of tables and walks, against what Node's server (18.8.0) made of them,
//! recorded with its own code.

use super::*;
use crate::criteria::types::judge_extended_filter;
use crate::criteria::JudgedMonitor;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn recorded() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("../../tests/fixtures/node_snmp_tables.json"))
}

fn list(of: &Value) -> &[Value] {
    of.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The recorded tables, none of which may be left out.
fn defined(tables: &Value) -> Vec<SnmpTableDefinition> {
    let defined: Vec<SnmpTableDefinition> = list(tables)
        .iter()
        .filter_map(SnmpTableDefinition::of)
        .collect();
    assert_eq!(defined.len(), list(tables).len(), "{tables}");
    defined
}

/// The columns with the names of the rows among them: every vendor's template that has tables,
/// a device's own tables, and tables nobody can walk.
#[test]
fn a_probe_is_told_of_the_columns_that_node_told_it_of() -> TestResult {
    let recorded = recorded()?;
    for case in list(&recorded["effective"]) {
        let tables = tables_to_walk(list(&case["template"]), list(&case["device"]));
        let requests = json!(to_walk_requests(&tables.tables));
        assert_eq!(requests, case["walkRequests"], "{}", case["name"]);
        assert_eq!(json!(tables.left_out), case["leftOut"], "{}", case["name"]);
    }
    Ok(())
}

/// Names, numbers in texts, values that stand for no reading, and the networks nobody joins.
#[test]
fn a_walk_is_read_as_node_read_it() -> TestResult {
    let recorded = recorded()?;
    let collected_at = "2026-10-07T10:00:00Z".parse()?;
    for walk in list(&recorded["walks"]) {
        let tables = defined(&walk["tables"]);
        let read = materialize_table_snapshots(&tables, list(&walk["results"]), collected_at);
        assert_eq!(json!(read), walk["snapshots"], "{}", walk["name"]);
        let points = json!(table_points(&read).count());
        assert_eq!(points, walk["points"], "{}", walk["name"]);
    }

    // The names under which the docs tell people to chart them.
    let tunnels = list(&recorded["walks"][0]["snapshots"]);
    let (number, names) = table_points(tunnels).next().ok_or("a number")?;
    assert_eq!(number, 12.5);
    let names: Vec<(&str, &str)> = names
        .iter()
        .map(|(name, is)| (*name, is.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("snmpTableKey", "vpn"),
            ("snmpTableName", "VPN Tunnels"),
            ("snmpTableColumn", "Load"),
            ("snmpTableColumnOid", "1.3.6.1.4.1.99999.1.1.4"),
            ("snmpTableRow", "Berlin"),
            ("snmpTableRowIndex", "2"),
        ]
    );
    Ok(())
}

#[test]
fn a_device_keeps_what_node_kept() -> TestResult {
    let recorded = recorded()?;
    let collected_at = "2026-10-07T10:00:00Z".parse()?;
    for case in list(&recorded["stored"]) {
        let tables = defined(&case["tables"]);
        let rows_walked = case["rowsWalked"].as_u64();
        let current = match (case["results"].as_array(), rows_walked) {
            (Some(results), _) => materialize_table_snapshots(&tables, results, collected_at),
            (None, Some(rows)) => {
                let rows: Vec<Value> = (1..=rows)
                    .map(|index| json!({ "index": index.to_string(), "values": {} }))
                    .collect();
                let results = ["wide", "next"].map(|key| json!({ "key": key, "rows": rows }));
                materialize_table_snapshots(&tables, &results, collected_at)
            }
            (None, None) => not_walked(&tables),
        };
        let mut kept = merge_table_snapshots(&tables, &current, list(&case["stored"]));
        if rows_walked.is_some() {
            let size = |table: &Value| {
                json!([
                    table["key"],
                    list(&table["rows"]).len(),
                    table["isTruncated"] == true
                ])
            };
            kept = json!(list(&kept).iter().map(size).collect::<Vec<Value>>());
        }
        assert_eq!(kept, case["kept"], "{}", case["name"]);
    }
    Ok(())
}

#[test]
fn a_filter_is_met_as_node_met_it_and_explained_in_its_words() -> TestResult {
    let recorded = recorded()?;
    let monitor = JudgedMonitor {
        monitor_type: "Network Device",
        now: Utc::now(),
    };
    let checks: Vec<Value> = list(&recorded["walks"])
        .iter()
        .map(|walk| json!({ "snmpResponse": { "isOnline": true, "tables": walk["snapshots"] } }))
        .collect();
    let cases = list(&recorded["criteria"]);
    assert_eq!(cases.len(), 295);
    for case in cases {
        let walk = usize::try_from(case[0].as_u64().ok_or("a walk")?)?;
        let filter = Map::from_iter([
            ("snmpMonitorOptions".to_string(), case[1].clone()),
            ("checkOn".to_string(), case[2].clone()),
            ("filterType".to_string(), case[3].clone()),
            ("value".to_string(), case[4].clone()),
        ]);
        let reason = judge_extended_filter(monitor, &checks[walk], &filter);
        let reason = reason.map(|reason| json!(reason.map(|reason| reason.to_string())));
        assert_eq!(reason.ok(), Some(case[5].clone()), "{case}");
    }
    Ok(())
}
