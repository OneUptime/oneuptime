use super::*;
use crate::record_text::kept_title;
use ou_markdown::description_for_visitors;
use serde_json::json;
use std::error::Error;

/// What Node's `SeriesContextEnricher` and `SeriesDebugHints` write of series of every kind.
const NODE_SERIES_WORDS: &str = include_str!("../../../tests/fixtures/node_series_words.json");

/// What `OpenStackFirstCommands.test.ts` writes for every OpenStack template, and for series that
/// are easily taken for another kind of part.
const OPENSTACK_FIRST_COMMANDS: &str =
    include_str!("../../../tests/fixtures/openstack_first_commands.json");

fn cases(of: &str) -> Result<Vec<Value>, Box<dyn Error>> {
    let mut written: Value = serde_json::from_str(NODE_SERIES_WORDS)?;
    Ok(serde_json::from_value(written[of].take())?)
}

/// The words for a case of the fixture.
fn words_of(case: &Value) -> SeriesWords {
    let metrics: Vec<Value> = case["metrics"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|metric| json!({ "metricQueryData": { "filterData": { "metricName": metric } } }))
        .collect();
    let check = json!({ "metricViewConfig": { "queryConfigs": metrics } });
    let monitor_type = case["monitorType"].as_str().unwrap_or_default();
    let labels = case["labels"].as_object();
    let context = case["context"].as_object();
    SeriesWords::new(monitor_type, &check, labels, context)
}

#[test]
fn a_record_names_its_series_as_node_names_it() -> Result<(), Box<dyn Error>> {
    let cases = cases("records")?;
    assert_eq!(cases.len(), 28);
    for case in cases {
        let (name, node) = (&case["name"], &case["node"]);
        let words = words_of(&case);
        let written = |key: &str| case[key].as_str().unwrap_or_default();
        let title = kept_title(&words.in_title(written("title")));
        assert_eq!(json!(title), node["title"], "{name}");
        let description = words.in_description(written("description"));
        assert_eq!(json!(description), node["description"], "{name}");
        // A visitor of a status page reads what the template says, without the parts added to
        // it, also when the template places them.
        let [shown, own] = [description.as_str(), written("description")]
            .map(|text| description_for_visitors(Some(text)));
        assert_eq!(shown.trim(), own.trim(), "{name}");
        assert!(!shown.contains("**Affected resource**"), "{name}");
        assert!(!shown.contains("**Start here**"), "{name}");
        let [suffix, summary, block, _] = words.renderings().map(|(_, text)| json!(text));
        assert_eq!(suffix, node["suffix"], "{name}");
        assert_eq!(summary, node["summary"], "{name}");
        assert_eq!(block, node["block"], "{name}");
    }
    Ok(())
}

#[test]
fn a_record_begins_with_the_commands_node_gives() -> Result<(), Box<dyn Error>> {
    let cases = cases("commands")?;
    assert_eq!(cases.len(), 133);
    for case in cases {
        let [_, _, _, (key, commands)] = words_of(&case).renderings();
        assert_eq!(key, "seriesDebugCommands");
        assert_eq!(json!(commands), case["node"], "{case}");
    }
    Ok(())
}

/// Whatever kind of part an incident is about: `uuid` is a Kubernetes cluster's as well as an
/// instance's, and only what the check reads tells them apart.
#[test]
fn an_openstack_record_begins_with_the_commands_for_its_own_part() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(OPENSTACK_FIRST_COMMANDS)?;
    assert!(cases.len() > 140, "{} cases", cases.len());
    for case in cases {
        let reads = case["reads"].as_array().into_iter().flatten();
        let queries: Vec<Value> = reads
            .map(|read| json!({ "metricQueryData": { "filterData": read } }))
            .collect();
        let check = json!({ "metricViewConfig": { "queryConfigs": queries } });
        let words = SeriesWords::new("OpenStack", &check, case["labels"].as_object(), None);
        let [_, _, _, (_, commands)] = words.renderings();
        assert_eq!(json!(commands), case["commands"], "{}", case["name"]);
    }
    Ok(())
}

/// A title names a value of more than 64 characters by its end. A template that places it so
/// names it: the title does not say it twice.
#[test]
fn a_long_value_a_template_placed_is_not_added_again() {
    let pod = format!("{}-7d9f", "checkout-".repeat(12));
    let labels = Map::from_iter([("resource.k8s.pod.name".to_string(), json!(pod))]);
    let words = SeriesWords::new("Kubernetes", &Value::Null, Some(&labels), None);
    let [(_, suffix), ..] = words.renderings();
    assert!(suffix.starts_with(" - Pod: ...") && suffix.ends_with("-7d9f"));
    let title = format!("CPU high{suffix}");
    assert_eq!(words.in_title(&title), title);
    assert_eq!(words.in_title("CPU high"), title);
}
