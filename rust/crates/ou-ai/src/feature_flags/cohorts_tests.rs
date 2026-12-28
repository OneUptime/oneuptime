use std::collections::HashMap;

use serde_json::{json, Map, Value};

use super::{exception_row, rum_session_row, text_of, Cohorts};

fn map_of(val: Value) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    match val {
        Value::Object(m) => Ok(m),
        _ => Err("expected json object".into()),
    }
}

#[test]
fn text_of_row_parsers_and_rum_session_cohort_comparison() -> Result<(), Box<dyn std::error::Error>>
{
    let m = map_of(json!({
        "str": "hello",
        "empty": "",
        "num": 42,
        "zero": 0,
        "bool_true": true,
        "bool_false": false,
        "null": null
    }))?;
    assert_eq!(text_of(&m, "str").as_deref(), Some("hello"));
    assert_eq!(text_of(&m, "empty"), None);
    assert_eq!(text_of(&m, "num").as_deref(), Some("42"));
    assert_eq!(text_of(&m, "zero"), None);
    assert_eq!(text_of(&m, "bool_true").as_deref(), Some("true"));
    assert_eq!(text_of(&m, "bool_false"), None);
    assert_eq!(text_of(&m, "null"), None);

    let ex_m = map_of(json!({
        "primaryEntityId": "svc-1",
        "traceId": "t1",
        "spanId": "s1",
        "attributes": { "feature_flag.key": "checkout_v2", "feature_flag.variant": "on" }
    }))?;
    let ex = exception_row(&ex_m);
    assert_eq!(ex.primary_entity_id, "svc-1");
    assert_eq!(ex.trace_id.as_deref(), Some("t1"));

    let mut collector = Cohorts {
        groups: Vec::new(),
        index: HashMap::new(),
        flag_key: None,
        truncated_flags: false,
    };
    // Add RUM sessions across two flags & two services so compare() exercises all sort tiebreakers!
    for (svc, flag, variant, err) in [
        ("svc-b", "flag_b", "on", 1),
        ("svc-b", "flag_b", "off", 0),
        ("svc-a", "flag_b", "on", 1),
        ("svc-a", "flag_b", "off", 0),
        ("svc-a", "flag_a", "on", 0),
        ("svc-a", "flag_a", "off", 0),
    ] {
        let rum_m = map_of(json!({
            "primaryEntityId": svc,
            "errorCount": err,
            "attributes": {
                "feature_flag.key": flag,
                "feature_flag.variant": variant
            }
        }))?;
        let row = rum_session_row(&rum_m);
        collector.add_rum_session(&row);
    }

    let svc_ids = collector.service_ids();
    assert_eq!(svc_ids.len(), 2);

    let names: HashMap<String, String> = [
        ("svc-a".to_string(), "Alpha".to_string()),
        ("svc-b".to_string(), "Beta".to_string()),
    ]
    .into_iter()
    .collect();
    let compared = collector.compare(&names, 1.0);
    assert_eq!(compared.comparisons.len(), 3);
    // Equal verdict/score/volume -> sorted by flag_key then service_id
    assert_eq!(compared.comparisons[0].flag_key, "flag_a");
    assert_eq!(compared.comparisons[1].flag_key, "flag_b");
    assert_eq!(compared.comparisons[1].service_id.as_deref(), Some("svc-a"));
    assert_eq!(compared.comparisons[2].service_id.as_deref(), Some("svc-b"));
    Ok(())
}
