//! What a check reads word for word - a script's result, a query's value, a DNS record, a
//! registrar, a status, an email - compared with what a criteria asks for (#16920):
//! `tests/fixtures/node_text_comparisons.json` holds, for each of them, the checks judged, the
//! values asked for, and those that Node's own criteria met each comparison with.

use crate::complete_monitoring::{
    attach_probe, build_evaluator_and_store, current_status, seed_monitor, seed_probe_row,
    seed_project_fixture, single_criteria_steps,
};
use crate::judged::judge_step;
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria::JudgedMonitor;
use serde_json::{json, Map, Value};
use std::error::Error;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const NODE: &str = include_str!("../fixtures/node_text_comparisons.json");

/// Whether a criteria whose only filter is `filter` is met by `check`.
async fn is_met(
    monitor_type: &str,
    step: &Value,
    filter: Value,
    check: &Value,
) -> TestResult<bool> {
    let mut step = step.as_object().cloned().unwrap_or_default();
    step.insert("id".to_string(), json!("step"));
    step.insert(
        "monitorCriteria".to_string(),
        json!({ "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [{
            "_type": "MonitorCriteriaInstance",
            "value": { "id": "criteria", "name": "c", "filterCondition": "Any", "filters": [filter] },
        }] } }),
    );
    let monitor = JudgedMonitor {
        monitor_type,
        now: Utc::now(),
    };
    let (verdict, _) = judge_step(monitor, &step, check).await?;
    Ok(verdict.first_met.is_some())
}

/// The filter that compares `check_on` with `value`, where nothing is asked for when it is null.
fn filter(check_on: &Value, filter_type: &str, value: &Value, options: &Value) -> Value {
    let mut filter = options.as_object().cloned().unwrap_or_else(Map::new);
    filter.insert("checkOn".to_string(), check_on.clone());
    filter.insert("filterType".to_string(), json!(filter_type));
    if !value.is_null() {
        filter.insert("value".to_string(), value.clone());
    }
    Value::Object(filter)
}

/// Where Rust is right and Node is not: a filter that names no text is met by none. On Node every
/// text contains "", and none contains "undefined", which a missing value is written as.
fn names_no_text(filter_type: &str, value: &Value) -> bool {
    (filter_type == "Contains" && value == "") || (filter_type == "Not Contains" && value.is_null())
}

#[tokio::test]
async fn a_text_is_compared_as_node_compares_it() -> TestResult {
    let tables: Vec<Value> = serde_json::from_str(NODE)?;
    let mut judged = 0;
    let mut different = Vec::new();
    for table in &tables {
        let monitor_type = table["monitorType"].as_str().ok_or("a monitor type")?;
        let values = table["values"].as_array().ok_or("the values")?;
        for (name, case) in table["checks"].as_object().ok_or("the checks")? {
            for filter_type in table["filterTypes"].as_array().ok_or("the comparisons")? {
                let filter_type = filter_type.as_str().ok_or("a comparison")?;
                let values = match filter_type {
                    "Is Empty" | "Is Not Empty" | "True" | "False" => &[Value::Null][..],
                    _ => values,
                };
                let met_with = case["met"][filter_type].as_array();
                for value in values {
                    let filter = filter(&table["checkOn"], filter_type, value, &table["options"]);
                    let wanted = met_with.is_some_and(|met| met.contains(value))
                        && !names_no_text(filter_type, value);
                    let here = is_met(monitor_type, &table["step"], filter, &case["check"]).await?;
                    judged += 1;
                    if here != wanted {
                        let options = &table["options"];
                        different.push(format!(
                            "{monitor_type} / {} {options} / {name} / {filter_type} {value}: \
                             should be {wanted}",
                            table["checkOn"]
                        ));
                    }
                }
            }
        }
    }
    assert!(judged > 39_000, "{judged}");
    assert!(
        different.is_empty(),
        "{} of {judged}:\n{}",
        different.len(),
        different.join("\n")
    );
    Ok(())
}

/// Where Rust reads more of a filter than Node: a `0` that was saved as a number is a value, and
/// the decimals of a threshold count.
#[tokio::test]
async fn a_threshold_is_read_as_it_was_written() -> TestResult {
    let result = |value: Value| json!({ "customCodeMonitorResponse": { "result": value } });
    for (returned, filter_type, value, wanted) in [
        (json!(3), "Greater Than", json!(0), true),
        (json!(-3), "Greater Than", json!(0), false),
        (json!(0), "Equal To", json!(0), true),
        (json!("0"), "Equal To", json!(0), true),
        (json!(5.2), "Greater Than", json!("5.1"), true),
        (json!(5.2), "Greater Than", json!("5.5"), false),
        (json!(5.2), "Greater Than", json!(5.5), false),
    ] {
        let asked = filter(&json!("Result Value"), filter_type, &value, &Value::Null);
        let met = is_met(
            "Custom JavaScript Code",
            &Value::Null,
            asked,
            &result(returned.clone()),
        )
        .await?;
        assert_eq!(met, wanted, "{returned} {filter_type} {value}");
    }
    Ok(())
}

/// The value of an OID is compared as it is written too.
#[tokio::test]
async fn the_capitals_of_an_oid_value_count() -> TestResult {
    let options = json!({ "snmpMonitorOptions": { "oid": "1.3.6.1.4.1.99999.1.1.0" } });
    let check = json!({ "isOnline": true, "snmpResponse": {
        "isOnline": true,
        "oidResponses": [{ "oid": "1.3.6.1.4.1.99999.1.1.0", "value": "Battery OK" }],
    } });
    for (filter_type, value, wanted) in [
        ("Equal To", "battery ok", false),
        ("Equal To", "Battery OK", true),
        ("Not Equal To", "battery ok", true),
        ("Not Equal To", "Battery OK", false),
        ("Contains", "ok", false),
        ("Contains", "OK", true),
        ("Not Contains", "ok", true),
        ("Not Contains", "OK", false),
        ("Starts With", "battery", false),
        ("Ends With", "OK", true),
    ] {
        let asked = filter(
            &json!("SNMP OID Value"),
            filter_type,
            &json!(value),
            &options,
        );
        let met = is_met("Network Device", &Value::Null, asked, &check).await?;
        assert_eq!(met, wanted, "{filter_type} {value}");
    }
    Ok(())
}

/// #16920: each of these checks changed the status and opened an incident on one server and not
/// on the other.
#[tokio::test]
async fn the_same_result_opens_an_incident_where_node_opens_one() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let probe = seed_probe_row(&pool, seeded.project_id, "Probe", "connected", false).await?;
    let script = |result: Value| json!({ "customCodeMonitorResponse": { "result": result } });
    let sql = |scalar: Value, error: Value| {
        json!({ "sqlQueryMonitorResponse": {
            "isOnline": true, "rowCount": 0, "scalarValue": scalar, "queryError": error,
        } })
    };
    let no_jobs_table = json!("relation \"jobs\" does not exist");
    let other_key = json!({ "dnsResponse": {
        "isOnline": true,
        "records": [{ "type": "TXT", "value": "v=DKIM1; p=MIGfMA0GCSQ" }],
    } });
    let domain = json!({ "domainResponse": { "registrar": "Example Registrar, Inc." } });
    let status_page = json!({ "externalStatusPageResponse": {
        "isOnline": true, "overallStatus": "Operational", "componentStatuses": [],
    } });
    let refused = json!({ "isOnline": false, "databaseMonitorResponse": {
        "isOnline": false,
        "connectionError": "connect ECONNREFUSED 192.0.2.7:5432",
        "metrics": {}, "collectedGroups": [], "unavailableGroups": [],
    } });
    let no_runs = json!({ "isOnline": true, "syntheticMonitorResponse": [] });
    // The monitor's type, what it found, the filter, and whether the filter is met.
    let cases = json!([
        [
            "Custom JavaScript Code",
            script(json!("No error found")),
            "Result Value",
            "Contains",
            "ERROR",
            false
        ],
        [
            "Custom JavaScript Code",
            script(json!("OK")),
            "Result Value",
            "Not Equal To",
            "ok",
            true
        ],
        [
            "Custom JavaScript Code",
            script(json!({ "queue": 3 })),
            "Result Value",
            "Not Contains",
            "failed",
            false
        ],
        [
            "Custom JavaScript Code",
            script(json!(3)),
            "Result Value",
            "Not Contains",
            "failed",
            false
        ],
        [
            "Custom JavaScript Code",
            script(json!("10")),
            "Result Value",
            "Greater Than",
            "5",
            false
        ],
        [
            "Custom JavaScript Code",
            script(json!("")),
            "Result Value",
            "Is Empty",
            null,
            false
        ],
        [
            "SQL Query",
            sql(json!(null), json!(null)),
            "SQL Query Scalar Value",
            "Not Equal To",
            "active",
            false
        ],
        [
            "SQL Query",
            sql(json!(null), no_jobs_table),
            "SQL Query Scalar Value",
            "Not Equal To",
            "active",
            false
        ],
        [
            "SQL Query",
            sql(json!("ACTIVE"), json!(null)),
            "SQL Query Scalar Value",
            "Not Equal To",
            "active",
            true
        ],
        [
            "DNS",
            other_key,
            "DNS Record Value",
            "Not Equal To",
            "v=DKIM1; p=MIGfMA0GCSq",
            true
        ],
        [
            "Domain",
            domain,
            "Domain Registrar",
            "Not Equal To",
            "EXAMPLE REGISTRAR, INC.",
            true
        ],
        [
            "External Status Page",
            status_page,
            "External Status Page Overall Status",
            "Not Equal To",
            "operational",
            true
        ],
        [
            "Database",
            refused,
            "Database Collection Error",
            "Is Not Empty",
            null,
            false
        ],
        [
            "Synthetic Monitor",
            no_runs,
            "Error",
            "Is Empty",
            null,
            false
        ],
    ]);
    for case in cases.as_array().ok_or("the cases")? {
        let monitor_type = case[0].as_str().ok_or("a monitor type")?;
        let filter_type = case[3].as_str().ok_or("a comparison")?;
        let asked = filter(&case[2], filter_type, &case[4], &Value::Null);
        let is_met = case[5] == true;
        let steps = single_criteria_steps("step", "down", &seeded, json!([asked]), None);
        let monitor = seed_monitor(&pool, &store, &seeded, monitor_type, steps, None, true).await?;
        attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;
        let mut check = case[1].clone();
        for (name, value) in [
            ("monitorId", json!(monitor)),
            ("probeId", json!(probe)),
            ("monitorStepId", json!("step")),
        ] {
            check[name] = value;
        }
        let judged = evaluator
            .evaluate_probe_response(&check, Utc::now())
            .await?;
        let status = if is_met {
            seeded.offline_status_id
        } else {
            seeded.online_status_id
        };
        assert_eq!(
            (
                judged.incidents_opened.len(),
                current_status(&store, monitor).await?
            ),
            (usize::from(is_met), status.to_string()),
            "{case}"
        );
    }
    Ok(())
}
