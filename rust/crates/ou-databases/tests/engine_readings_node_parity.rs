//! The engine readings and the health they are judged to, beside what Node's own code answered
//! for the same inputs: `tests/fixtures/node_engine_readings.json.gz` was written by
//! `Common/Types/DatabaseServer/DatabaseEngineReadings.ts`, `DatabaseHealth.ts` and
//! `Common/Types/Monitor/DatabaseAlertTemplates.ts` of the Node server (`9d77202ce4e`), gzipped.

use chrono::{DateTime, Utc};
use ou_databases::engine_readings::{
    all_templates, instance_name, merge_readings, reading_queries, templates_of,
};
use ou_databases::health::judge_readings;
use serde_json::Value;
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &[u8] = include_bytes!("fixtures/node_engine_readings.json.gz");

fn node() -> Result<Value, serde_json::Error> {
    serde_json::from_reader(flate2::read::GzDecoder::new(NODE))
}

fn now(node: &Value) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::parse_from_rfc3339(node["now"].as_str().ok_or("now")?)?.with_timezone(&Utc))
}

fn same_number(a: f64, b: f64) -> bool {
    a == b || (a - b).abs() <= 1e-9 * a.abs().max(b.abs())
}

#[test]
fn every_template_node_had_is_read() -> TestResult {
    let node = node()?;
    let queries = node["queries"].as_array().ok_or("queries")?;
    let ours = reading_queries();
    assert_eq!(ours.len(), queries.len());
    for (ours, theirs) in ours.iter().zip(queries) {
        assert_eq!(ours.key, theirs["key"].as_str().unwrap_or_default());
        assert_eq!(
            ours.metric_name,
            theirs["metricName"].as_str().unwrap_or_default()
        );
        assert_eq!(
            ours.aggregation.as_str(),
            theirs["aggregationType"].as_str().unwrap_or_default()
        );
        let attributes: BTreeMap<String, String> =
            serde_json::from_value(theirs["attributes"].clone())?;
        assert_eq!(ours.attributes, attributes);
    }
    // Node's 42 database alert templates, every one read.
    assert_eq!(all_templates().len(), 42);
    Ok(())
}

#[test]
fn each_engine_is_offered_the_templates_node_offered_it() -> TestResult {
    let node = node()?;
    for (engine, ids) in node["templatesByEngine"].as_object().ok_or("engines")? {
        let ours: Vec<&str> = templates_of(Some(engine.as_str()))
            .iter()
            .map(|template| template.id.as_str())
            .collect();
        let theirs: Vec<&str> = ids
            .as_array()
            .ok_or("ids")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(ours, theirs, "{engine:?}");
    }
    Ok(())
}

#[test]
fn a_reporting_instance_is_named_as_node_named_it() -> TestResult {
    let node = node()?;
    for case in node["instanceNames"].as_array().ok_or("names")? {
        let text = |value: &Value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        };
        let address = text(&case["address"]);
        let port = text(&case["port"]);
        assert_eq!(
            instance_name(address.as_deref(), port.as_deref()),
            case["name"].as_str().unwrap_or_default(),
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn readings_are_judged_to_the_verdict_node_stored() -> TestResult {
    let node = node()?;
    let now = now(&node)?;
    let scenarios = node["judgements"].as_array().ok_or("judgements")?;
    let mut judged = 0;
    let mut breached = 0;
    for scenario in scenarios {
        let engine = scenario["engine"].as_str().unwrap_or_default();
        let ours = judge_readings(Some(engine), &scenario["readings"], now);
        assert_eq!(
            ours.has_fresh_readings,
            scenario["hasFreshReadings"].as_bool().unwrap_or_default(),
            "{scenario}"
        );
        let theirs = scenario["judgements"].as_array().ok_or("judged")?;
        assert_eq!(ours.judgements.len(), theirs.len(), "{engine}: {scenario}");
        for (ours, theirs) in ours.judgements.iter().zip(theirs) {
            assert_eq!(ours.template.id, theirs["id"].as_str().unwrap_or_default());
            assert!(
                same_number(ours.value, theirs["value"].as_f64().unwrap_or(f64::NAN)),
                "{}: {} against {}",
                ours.template.id,
                ours.value,
                theirs["value"]
            );
            assert_eq!(
                ours.is_breached,
                theirs["isBreached"].as_bool().unwrap_or_default()
            );
            judged += 1;
            breached += usize::from(ours.is_breached);
        }
        assert_eq!(
            ours.verdict().map(|verdict| verdict.as_str()),
            scenario["verdict"].as_str(),
            "{scenario}"
        );
    }
    // The scenarios cross lines and leave them uncrossed.
    assert!(
        judged > 200 && breached > 50,
        "{judged} judged, {breached} breached"
    );
    Ok(())
}

#[test]
fn an_instances_readings_are_merged_as_node_merged_them() -> TestResult {
    let node = node()?;
    let now = now(&node)?;
    for case in node["merges"].as_array().ok_or("merges")? {
        let values: BTreeMap<String, f64> = serde_json::from_value(case["values"].clone())?;
        let ours = merge_readings(
            &case["existing"],
            case["instance"].as_str().unwrap_or_default(),
            &values,
            now,
        )
        .to_json();
        let theirs = &case["merged"]["instances"];
        let ours = &ours["instances"];
        let names = |value: &Value| -> Vec<String> {
            value
                .as_object()
                .map(|instances| instances.keys().cloned().collect())
                .unwrap_or_default()
        };
        assert_eq!(names(ours), names(theirs), "{case}");
        for name in names(ours) {
            assert_eq!(ours[&name]["at"], theirs[&name]["at"], "{case}");
            let values = |value: &Value| -> BTreeMap<String, f64> {
                serde_json::from_value(value["values"].clone()).unwrap_or_default()
            };
            assert_eq!(values(&ours[&name]), values(&theirs[&name]), "{case}");
        }
    }
    Ok(())
}
