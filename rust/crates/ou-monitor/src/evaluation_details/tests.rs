use super::*;
use serde_json::json;

/// What Node keeps of why a check opened a record, for bodies, headers, measurements, scripts,
/// expressions, windows, and what was asked and came back.
const NODE_DETAILS: &str = include_str!("../../tests/fixtures/node_evaluation_details.json");

fn summary_of(results: &Value) -> MonitorEvaluationSummary {
    let evaluated_at = "2026-03-04T12:00:00Z".parse().unwrap_or_default();
    let mut summary = MonitorEvaluationSummary::new(evaluated_at);
    summary.criteria_results = results
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|result| {
            let mut result = result.clone();
            // A row always names its filter's type here.
            for filter in result["filters"].as_array_mut()? {
                if filter.get("filterType").is_none() {
                    filter["filterType"] = json!("");
                }
            }
            serde_json::from_value(result).ok()
        })
        .collect();
    summary
}

fn details_of(case: &Value) -> Option<Value> {
    let empty = Map::new();
    let object = |name: &str| case[name].as_object().unwrap_or(&empty);
    let position = |at: usize| case["stepPosition"][at].as_u64().unwrap_or_default() as usize;
    let described = DescribedCheck {
        monitor_type: case["monitorType"].as_str().unwrap_or_default(),
        keeps_response_content: case["keepsResponseContent"] == true,
        step: object("step"),
        step_position: (position(0), position(1)),
        probe_name: case["probeName"].as_str(),
        check: &case["check"],
    };
    evaluation_details(described, object("criteria"), &summary_of(&case["results"]))
}

#[test]
fn a_record_keeps_what_opened_it_as_node_does() -> Result<(), Box<dyn std::error::Error>> {
    let cases: Vec<Value> = serde_json::from_str(NODE_DETAILS)?;
    assert_eq!(cases.len(), 199);
    let mut wrong = Vec::new();
    for case in &cases {
        let details = details_of(case).unwrap_or(Value::Null);
        if details != case["details"] {
            wrong.push(format!(
                "{}\n  {details}\n  Node: {}",
                case["case"], case["details"]
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// Twenty times the same filter, met, with a message and its sentence.
fn details_of_twenty(check: Value, filter: Value, message: &str) -> Value {
    let mut result = filter.clone();
    result["met"] = json!(true);
    result["message"] = json!(message);
    result["messageSentence"] = json!({ "template": "{{all}}", "values": { "all": "" } });
    let case = json!({
        "monitorType": "API",
        "keepsResponseContent": true,
        "check": check,
        "criteria": { "id": "slow", "filters": vec![filter; 20] },
        "results": [{
            "criteriaId": "slow", "filterCondition": "All", "met": true, "message": "",
            "filters": vec![result; 20],
        }],
    });
    details_of(&case).unwrap_or_default()
}

#[test]
fn details_that_are_too_large_lose_first_what_explains_the_least() {
    let fields: Map<String, Value> = (0..10)
        .map(|field| (format!("f{field}"), json!("v".repeat(280))))
        .collect();
    let fields = json!({ "responseBody": Value::Object(fields).to_string() });
    let names: Vec<String> = (0..10)
        .map(|field| format!("{{{{responseBody.f{field}}}}}"))
        .collect();
    let expression = json!({
        "checkOn": "JavaScript Expression", "filterType": "Evaluates To True", "value": names.join("+")
    });
    let page = format!(
        "{}{}{}",
        "text ".repeat(60),
        "down ".repeat(30),
        "more ".repeat(60)
    );
    let page = json!({ "responseBody": page });
    let has_down = json!({
        "checkOn": "Response Body", "filterType": "Contains", "value": "down ".repeat(30)
    });
    let headers = json!({ "responseHeaders": { "€".repeat(100): "€".repeat(300) } });
    let has_header = json!({
        "checkOn": "Response Header Value", "filterType": "Contains", "value": "€".repeat(300)
    });

    let long = "m".repeat(900);
    let wide = "€".repeat(900);
    // What is left: the filters, an excerpt, values, the message's length with its sentence, and
    // the length of what was found. Measured with Node.
    for (check, filter, message, left) in [
        (&page, &has_down, &long[..500], (20, true, 0, 500, true, 0)),
        (&page, &has_down, &long, (20, false, 0, 900, true, 0)),
        (&fields, &expression, &long, (20, false, 0, 900, true, 4)),
        (&fields, &expression, &wide, (20, false, 0, 201, false, 4)),
        (&headers, &has_header, &wide, (5, false, 0, 201, false, 101)),
    ] {
        let details = details_of_twenty(check.clone(), filter.clone(), message);
        let filters = details["filters"].as_array().cloned().unwrap_or_default();
        let first = &filters[0];
        let length = |field: &str| first[field].as_str().map_or(0, |text| text.chars().count());
        let kept = (
            filters.len(),
            first.get("excerpt").is_some(),
            first["fieldValues"].as_array().map_or(0, Vec::len),
            length("message"),
            first.get("messageSentence").is_some(),
            length("actual"),
        );
        assert_eq!(kept, left, "{filter}");
        assert_eq!(details.get("isTrimmedToSizeLimit").is_some(), !left.1);
        assert_eq!(details.get("areFiltersTruncated").is_some(), left.0 == 5);
        assert!(details.to_string().len() <= MAX_BYTES);
    }
}
