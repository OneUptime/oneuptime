//! The steps saved and refused are the ones TypeScript reads and refuses: the cases of
//! `tests/fixtures/monitor_steps_values.json`, which `RustMonitorStepsGuard.test.ts` writes
//! with the code the Dashboard's form uses (#17033).

use super::*;
use ou_wire::SERDE_JSON_KEY;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIRST_STEP: &str = "/value/monitorStepsInstanceArray/0/value";
const FIRST_CRITERIA: &str =
    "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value";

fn fixture() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!(
        "../../tests/fixtures/monitor_steps_values.json"
    ))
}

fn list<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    value[key].as_array().ok_or(format!("no list of {key}"))
}

/// Steps of one step and one criteria that read, with parts of each written otherwise.
fn steps_with(fixture: &Value, step: &Value, criteria: &Value) -> Value {
    let over = |healthy: &Value, changes: &Value| -> Map<String, Value> {
        [healthy, changes]
            .into_iter()
            .filter_map(Value::as_object)
            .flatten()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    };
    let mut step = over(&fixture["step"], step);
    step.insert(
        "monitorCriteria".to_string(),
        json!({ "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [
            { "_type": "MonitorCriteriaInstance", "value": over(&fixture["criteria"], criteria) },
        ] } }),
    );
    json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": step },
    ] } })
}

/// Why steps are refused, once read; `None` when they are saved.
fn refusal_of(monitor_type: &str, steps: &mut Value) -> Result<Option<String>, DbError> {
    let monitor_type = Some(monitor_type);
    match read_steps(steps).and_then(|()| check_runs_somewhere(monitor_type, steps)) {
        Ok(()) => Ok(unreadable_value(monitor_type, steps)
            .or_else(|| metric_names::problem(monitor_type, steps, &[]))),
        Err(DbError::BadData(refusal)) => Ok(Some(refusal)),
        Err(other) => Err(other),
    }
}

#[test]
fn a_value_written_another_way_is_saved_as_the_one_it_means() -> TestResult {
    let fixture = fixture()?;
    // Where each field is written, but for its own key: in the criteria, or in a filter of it.
    let places = [
        ("checkOn", FIRST_CRITERIA, "/filters/0/checkOn"),
        ("filterType", FIRST_CRITERIA, "/filters/0/filterType"),
        (
            "filterType",
            FIRST_CRITERIA,
            "/filters/0/evaluateOverTimeOptions/countFilterType",
        ),
        (
            "filterType",
            FIRST_CRITERIA,
            "/recoveryFilters/0/filterType",
        ),
        ("filterCondition", FIRST_CRITERIA, "/filterCondition"),
        (
            "filterCondition",
            FIRST_CRITERIA,
            "/recoveryFilterCondition",
        ),
        (
            "evaluateOverTimeType",
            FIRST_CRITERIA,
            "/filters/0/metricMonitorOptions/metricAggregationType",
        ),
        (
            "evaluateOverTimeType",
            FIRST_CRITERIA,
            "/filters/0/evaluateOverTimeOptions/evaluateOverTimeType",
        ),
        (
            "onNoDataPolicy",
            FIRST_CRITERIA,
            "/filters/0/metricMonitorOptions/onNoDataPolicy",
        ),
        (
            "onNoDataPolicy",
            FIRST_CRITERIA,
            "/filters/0/evaluateOverTimeOptions/onNoDataPolicy",
        ),
        (
            "changeType",
            FIRST_CRITERIA,
            "/filters/0/evaluateOverTimeOptions/changeType",
        ),
        ("rollingTime", FIRST_STEP, "/metricMonitor/rollingTime"),
    ];
    let filter = json!({
        "checkOn": "Metric Value",
        "metricMonitorOptions": { "metricAggregationType": "", "onNoDataPolicy": "" },
        "evaluateOverTimeOptions": {
            "evaluateOverTimeType": "", "onNoDataPolicy": "", "countFilterType": "", "changeType": "",
        },
    });
    let healthy = steps_with(
        &fixture,
        &json!({ "metricMonitor": { "rollingTime": "" } }),
        &json!({ "filters": [filter], "recoveryFilters": [filter], "recoveryFilterCondition": "All" }),
    );
    let fields = fixture["read"].as_object().ok_or("no fields")?;
    for field in fields.keys() {
        assert!(places.iter().any(|(name, ..)| name == field), "{field}");
    }
    for (field, part, key) in places {
        let place = format!("{part}{key}");
        for (meaning, spellings) in fixture["read"][field].as_object().ok_or(field)? {
            for written in spellings.as_array().ok_or("no spellings")? {
                let mut steps = healthy.clone();
                if let Some((parent, key)) = place.rsplit_once('/') {
                    steps.pointer_mut(parent).ok_or("no parent")?[key] = written.clone();
                }
                if key == "/filterCondition" && js::is_falsy(Some(written)) {
                    // A criteria that says none has no condition to read.
                    assert!(read_steps(&mut steps).is_err(), "{written}");
                    continue;
                }
                let refusal = refusal_of("Metrics", &mut steps)?;
                let saved = steps.pointer(&place).ok_or("nothing saved")?;
                if !meaning.is_empty() {
                    assert_eq!(
                        (saved, refusal),
                        (&json!(meaning), None),
                        "{place} {written}"
                    );
                } else if !values::is_absent(written) {
                    let refusal = refusal.ok_or(format!("{place} {written} is saved"))?;
                    let told = key.rsplit('/').next().unwrap_or(key);
                    assert!(refusal.contains(told), "{refusal}");
                    assert_eq!(saved, written, "{place}");
                } else {
                    assert_eq!(refusal, None, "{place} {written}");
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_number_of_a_window_and_a_body_are_saved_as_a_probe_reads_them() -> TestResult {
    let fixture = fixture()?;
    for case in list(&fixture, "numbers")? {
        for key in ["countValue", "percentile", "changeValue"] {
            let filter = json!({ "evaluateOverTimeOptions": { key: case[0] } });
            let mut steps = steps_with(&fixture, &json!({}), &json!({ "filters": [filter] }));
            read_steps(&mut steps)?;
            let place = format!("{FIRST_CRITERIA}/filters/0/evaluateOverTimeOptions/{key}");
            assert_eq!(steps.pointer(&place), Some(&case[1]), "{key}");
        }
    }
    for case in list(&fixture, "bodies")? {
        let mut steps = steps_with(&fixture, &json!({ "requestBody": case[0] }), &json!({}));
        read_steps(&mut steps)?;
        let place = format!("{FIRST_STEP}/requestBody");
        assert_eq!(steps.pointer(&place), Some(&case[1]));
    }
    Ok(())
}

/// Terraform reads back what it wrote, and ends with an error when a list came back shorter. A
/// probe is handed each name once all the same (`probe_step_gate.rs` of `ou-monitor`).
#[test]
fn a_browser_or_a_screen_size_named_again_is_saved_as_it_was_sent() -> TestResult {
    let fixture = fixture()?;
    let browsers = json!(["Chromium", "Firefox", "Chromium", "Netscape"]);
    let screens = json!(["Mobile", "Mobile"]);
    let written = json!({ "browserTypes": browsers, "screenSizeTypes": screens });
    let mut steps = steps_with(&fixture, &written, &json!({}));
    assert_eq!(refusal_of("Synthetic Monitor", &mut steps)?, None);
    for (list, sent) in [("browserTypes", browsers), ("screenSizeTypes", screens)] {
        assert_eq!(steps.pointer(&format!("{FIRST_STEP}/{list}")), Some(&sent));
    }
    Ok(())
}

/// What the server hands a probe with a step is never the step's own: with a one-time code's
/// secret written into it, a step counted as one that older probes cannot run.
#[test]
fn what_a_step_carries_only_to_its_probe_is_not_saved() -> TestResult {
    let fixture = fixture()?;
    let handed = json!({
        "totpSecrets": { "Mfa": { "secret": "x" } },
        "secretValuesToHide": ["x"],
    });
    let mut steps = steps_with(&fixture, &handed, &json!({}));
    assert_eq!(refusal_of("API", &mut steps)?, None);
    let mut without = steps_with(&fixture, &json!({}), &json!({}));
    assert_eq!(refusal_of("API", &mut without)?, None);
    assert_eq!(steps, without);
    Ok(())
}

/// What is saved at `key` of a step that is written with it, or why the step is refused.
fn read_at(
    key: &str,
    written: &Value,
) -> Result<(Option<Value>, Option<String>), Box<dyn std::error::Error>> {
    let mut steps = steps_with(&fixture()?, &json!({ key: written }), &json!({}));
    let refusal = refusal_of("Port", &mut steps)?;
    let saved = steps.pointer(&format!("{FIRST_STEP}/{key}")).cloned();
    Ok((saved.filter(|_| refusal.is_none()), refusal))
}

#[test]
fn an_address_and_a_port_are_the_ones_the_form_takes() -> TestResult {
    let fixture = fixture()?;
    for (cases, key) in [
        ("addresses", "monitorDestination"),
        ("ports", "monitorDestinationPort"),
    ] {
        for case in list(&fixture, cases)? {
            let (saved, refusal) = read_at(key, &case["written"])?;
            assert_eq!(json!(refusal), case["refusal"], "{case}");
            assert_eq!(json!(saved), case["saved"], "{case}");
        }
    }
    Ok(())
}

/// A secret is filled in when a probe is given the monitor: until then nobody knows the host.
#[test]
fn an_address_written_another_way_is_saved_as_the_one_it_means() -> TestResult {
    let host = |value: &str| json!({ "_type": "Hostname", "value": value });
    let ip = |value: &str| json!({ "_type": "IP", "value": value });
    let url = |value: &str| json!({ "_type": "URL", "value": value });
    for (written, saved) in [
        (json!("db.example.com"), host("db.example.com")),
        (json!(" 192.0.2.7 "), ip("192.0.2.7")),
        (json!({ "value": "2001:db8::7" }), ip("2001:db8::7")),
        (json!({ "_type": "Host", "value": "db" }), host("db")),
        (json!("https://example.com"), url("https://example.com")),
        (
            host("{{monitorSecrets.Host}}"),
            host("{{monitorSecrets.Host}}"),
        ),
        (
            ip(" {{monitorSecrets.Host}} "),
            ip("{{monitorSecrets.Host}}"),
        ),
        (
            url("https://{{monitorSecrets.Host}}/a//b"),
            url("https://{{monitorSecrets.Host}}/a//b"),
        ),
        // No address at all.
        (json!(null), json!(null)),
        (json!({}), json!({})),
        (json!({ "_type": "Hostname", "value": null }), host("")),
        (url(""), url("")),
    ] {
        let read = read_at("monitorDestination", &written)?;
        assert_eq!(read, (Some(saved), None), "{written}");
    }
    for (written, refusal) in [
        (
            json!("my server"),
            "Hostname my server is not in valid format.",
        ),
        (
            host("{{Host}}"),
            "Hostname {{Host}} is not in valid format.",
        ),
        (
            json!({ "_type": "Hostname", "value": 7 }),
            "Hostname 7 is not in valid format.",
        ),
        (
            json!({ "_type": "IP", "value": 7 }),
            "IP is not a valid address",
        ),
        (json!({ "_type": "IP" }), "IP is not a valid address"),
    ] {
        let read = read_at("monitorDestination", &written)?;
        assert_eq!(read, (None, Some(refusal.to_string())), "{written}");
    }
    Ok(())
}

#[test]
fn a_bare_port_is_saved_as_the_object_the_dashboard_reads() -> TestResult {
    for written in [
        json!(443),
        json!(443.0),
        json!("443"),
        json!({ "value": 443 }),
    ] {
        let saved = json!({ "_type": "Port", "value": 443 });
        let read = read_at("monitorDestinationPort", &written)?;
        assert_eq!(read, (Some(saved), None), "{written}");
    }
    for none in [json!(null), json!(0), json!("")] {
        assert_eq!(read_at("monitorDestinationPort", &none)?, (None, None));
    }
    for written in [
        json!(70000),
        json!(443.5),
        json!(1e21),
        json!(true),
        json!([443]),
        json!({ "_type": "Port", "value": 0 }),
    ] {
        let refusal = "Port is not in valid format.".to_string();
        let read = read_at("monitorDestinationPort", &written)?;
        assert_eq!(read, (None, Some(refusal)), "{written}");
    }
    Ok(())
}

/// A probe is handed all of its monitors at once, and reads none of them when it cannot read one:
/// with a name in it that the probe's reader of JSON keeps for itself, or with more than 124 levels.
#[test]
fn steps_that_no_probe_could_read_are_refused() -> TestResult {
    let fixture = fixture()?;
    // What a step says is the sixth level of the steps, and what a criteria says the eleventh.
    let (in_step, in_criteria) = (6, 11);
    let down_to = |level: usize, from: usize| json!({ "note": (from..level).fold(json!([]), |inner, _| json!([inner])) });
    let named = json!({ "note": [{ "name": 1, SERDE_JSON_KEY: 5 }] });
    let too_deep = "Monitor steps can have at most 100 levels of lists and objects inside each other, and these have more. Save them with fewer.";
    let reserved = "Monitor steps cannot have a key named \"$serde_json::private::RawValue\". Give it another name.";
    for (step, criteria, refusal) in [
        (down_to(100, in_step), down_to(100, in_criteria), None),
        (down_to(101, in_step), json!({}), Some(too_deep)),
        (json!({}), down_to(101, in_criteria), Some(too_deep)),
        (named.clone(), json!({}), Some(reserved)),
        (json!({}), named, Some(reserved)),
    ] {
        let mut steps = steps_with(&fixture, &step, &criteria);
        assert_eq!(refusal_of("API", &mut steps)?.as_deref(), refusal);
    }
    Ok(())
}

#[test]
fn steps_no_check_could_read_are_refused_in_the_forms_words() -> TestResult {
    let fixture = fixture()?;
    for case in list(&fixture, "cases")? {
        let monitor_type = case["monitorType"].as_str().ok_or("no type")?;
        let mut steps = steps_with(&fixture, &case["step"], &case["criteria"]);
        let refusal = refusal_of(monitor_type, &mut steps)?;
        assert_eq!(json!(refusal), case["refusal"], "{case}");
    }
    for case in list(&fixture, "shapes")? {
        let mut steps = case["steps"].clone();
        let refusal = refusal_of("Website", &mut steps)?;
        assert_eq!(json!(refusal), case["refusal"], "{case}");
    }
    Ok(())
}

/// Every check is judged on all of its step, so a few monitors could keep a server busy.
#[test]
fn steps_that_ask_too_much_of_a_check_are_refused() -> TestResult {
    let fixture = fixture()?;
    // So many criteria, with the filters they alert by and recover by.
    let steps_of = |count: usize, filters: &Value, recovery: &Value| {
        let criteria = json!({
            "name": "Down", "filters": filters,
            "recoveryFilters": recovery, "recoveryFilterCondition": "All",
        });
        let mut steps = steps_with(&fixture, &json!({}), &criteria);
        let path = FIRST_CRITERIA.trim_end_matches("/0/value");
        if let Some(Value::Array(all)) = steps.pointer_mut(path) {
            *all = vec![all[0].clone(); count];
        }
        steps
    };
    let filter = |value: Value| json!({ "checkOn": "Request Body", "filterType": "Contains", "value": value });
    let filters = |count: usize| json!(vec![filter(json!("down")); count]);
    let long = |length: usize| json!([filter(json!("x".repeat(length)))]);
    let none = json!([]);
    let too_many_criteria = "A monitor step can have at most 500 criteria, and one of these has 501. Split them across more monitors.";
    let too_many_filters = "The criteria of a monitor step can have at most 1000 filters together, and those of one of these steps have 1001. Split them across more monitors.";
    let too_long = |place: &str, length: usize| {
        format!("Criteria \"Down\": {place}.value has {length} characters, and a filter's value can have at most 10000. Use a shorter one.")
    };
    let listed = json!([filter(json!(vec!["x"; 2_500]))]);
    for (steps, refusal) in [
        (steps_of(500, &filters(1), &filters(1)), None),
        (steps_of(1, &filters(1_000), &none), None),
        (steps_of(1, &long(10_000), &long(10_000)), None),
        (
            steps_of(501, &filters(1), &none),
            Some(too_many_criteria.to_string()),
        ),
        (
            steps_of(1, &filters(1_000), &filters(1)),
            Some(too_many_filters.to_string()),
        ),
        (
            steps_of(1, &long(10_001), &none),
            Some(too_long("filters[0]", 10_001)),
        ),
        (
            steps_of(1, &filters(1), &long(10_001)),
            Some(too_long("recoveryFilters[0]", 10_001)),
        ),
        (
            steps_of(1, &listed, &none),
            Some(too_long("filters[0]", 10_001)),
        ),
    ] {
        // What is stored is read all the same.
        read_steps(&mut steps.clone())?;
        let refused = match read_written_steps(&mut PgRow::from_iter([(STEPS.to_string(), steps)]))
        {
            Ok(()) => None,
            Err(DbError::BadData(refusal)) => Some(refusal),
            Err(other) => return Err(other.into()),
        };
        assert_eq!(refused, refusal);
    }
    Ok(())
}

/// Issue #21674: lowercase/padded API HTTP methods are normalized to uppercase on save and invalid
/// method tokens are refused; DNSSEC steps without a `dnssecMonitor.domainName` are refused.
#[test]
fn request_type_is_uppercased_and_dnssec_requires_a_domain_name() -> TestResult {
    let fixture = fixture()?;
    for (written, expected) in [
        ("post", "POST"),
        ("Post", "POST"),
        (" put ", "PUT"),
        ("delete", "DELETE"),
        ("get", "GET"),
    ] {
        let mut steps = steps_with(&fixture, &json!({ "requestType": written }), &json!({}));
        assert_eq!(refusal_of("API", &mut steps)?, None, "{written}");
        assert_eq!(
            steps.pointer(&format!("{FIRST_STEP}/requestType")),
            Some(&json!(expected)),
            "{written}"
        );
    }

    let mut invalid_method =
        steps_with(&fixture, &json!({ "requestType": "GET POST" }), &json!({}));
    assert!(
        refusal_of("API", &mut invalid_method)?.is_some_and(|msg| msg.contains("HTTP method")),
        "invalid HTTP method token must be refused"
    );

    // DNSSEC without dnssecMonitor or with empty/blank domainName is refused on save.
    for bad_step in [
        json!({}),
        json!({ "dnssecMonitor": {} }),
        json!({ "dnssecMonitor": { "domainName": "" } }),
        json!({ "dnssecMonitor": { "domainName": "   " } }),
    ] {
        let mut steps = steps_with(&fixture, &bad_step, &json!({}));
        let err = refusal_of("DNSSEC", &mut steps)?;
        assert!(
            err.as_deref().is_some_and(|msg| msg.contains("DNSSEC")),
            "expected DNSSEC refusal for {bad_step}, got {err:?}"
        );
    }

    let mut valid_dnssec = steps_with(
        &fixture,
        &json!({ "dnssecMonitor": { "domainName": "example.com" } }),
        &json!({}),
    );
    assert_eq!(refusal_of("DNSSEC", &mut valid_dnssec)?, None);
    Ok(())
}

/// ClickHouse and the memory of this server are everybody's.
#[test]
fn a_step_that_asks_for_too_much_telemetry_is_refused() -> TestResult {
    let fixture = fixture()?;
    let search = |length: usize| json!({ "_type": "Search", "value": "x".repeat(length) });
    let filters = |count: usize, filter: &Value| -> Map<String, Value> {
        (0..count)
            .map(|place| (format!("attribute.{place}"), filter.clone()))
            .collect()
    };
    let patterns = |count: usize| json!({ "_type": "Wildcard", "value": vec!["*x*"; count] });
    let view = |queries: Vec<Value>, formulas: Vec<Value>| json!({ "queryConfigs": queries, "formulaConfigs": formulas });
    let query = |attributes: &Value| json!({ "metricQueryData": { "filterData": { "attributes": attributes } } });
    let formula =
        |length: usize| json!({ "metricFormulaData": { "metricFormula": "1".repeat(length) } });
    let plain = query(&json!({}));

    // Each at its limit, and one over it.
    for (monitor_type, key, fits, is_over, refusal) in [
        (
            "Logs",
            "logMonitor",
            json!({ "body": "é".repeat(2_000) }),
            json!({ "body": "é".repeat(2_001) }),
            "A monitor can look for a text of at most 2000 characters, and this one looks for one of 2001. Look for a shorter part of it.",
        ),
        (
            "Logs",
            "logMonitor",
            json!({
                "attributes": filters(50, &json!("x")),
                "groupByAttributes": ["host.name"],
                "resolvedByAttributes": filters(50, &json!("x")),
            }),
            json!({ "groupByAttributes": ["host.name"], "resolvedByAttributes": filters(51, &json!("x")) }),
            "A query of a monitor can have at most 50 filters on attributes, and this one has 51. Use fewer, or split the checks across more monitors.",
        ),
        (
            "Traces",
            "traceMonitor",
            json!({ "spanName": "x".repeat(2_000), "attributes": filters(50, &json!("x".repeat(3_000))) }),
            json!({ "spanName": "x", "attributes": filters(51, &json!("x")) }),
            "A query of a monitor can have at most 50 filters on attributes, and this one has 51. Use fewer, or split the checks across more monitors.",
        ),
        (
            "Exceptions",
            "exceptionMonitor",
            json!({ "message": "x".repeat(1_000), "attributes": filters(2, &search(2_000)) }),
            json!({ "message": "x".repeat(1_001), "attributes": filters(2, &search(2_000)) }),
            "The texts that a query of a monitor looks for can have at most 5000 characters together, and those of this one have 5001. Look for shorter parts of them.",
        ),
        (
            "Profiles",
            "profileMonitor",
            json!({ "profileType": "cpu", "functionName": "x".repeat(2_000) }),
            json!({ "profileType": "cpu", "functionName": "x".repeat(2_001) }),
            "A monitor can look for a text of at most 2000 characters, and this one looks for one of 2001. Look for a shorter part of it.",
        ),
        (
            "Security Events",
            "securityEventsMonitor",
            json!({ "attributes": { "user": [patterns(50), search(2_000)] } }),
            json!({ "attributes": { "user": [search(1), patterns(51)] } }),
            "A wildcard filter can hold at most 50 patterns, and one of this monitor holds 51. Filter by fewer at once.",
        ),
        (
            "Metrics",
            "metricMonitor",
            json!({ "metricViewConfig": view(vec![plain.clone(); 50], vec![formula(100); 50]) }),
            json!({ "metricViewConfig": view(vec![plain.clone(); 51], vec![]) }),
            "A step of a monitor can have at most 50 queries, and this one has 51. Split the checks across more monitors.",
        ),
        (
            "Kubernetes",
            "kubernetesMonitor",
            json!({ "metricViewConfig": view(vec![], vec![formula(1); 50]) }),
            json!({ "metricViewConfig": view(vec![], vec![formula(1); 51]) }),
            "A step of a monitor can have at most 50 formulas, and this one has 51. Split the checks across more monitors.",
        ),
        (
            "Host",
            "hostMonitor",
            json!({ "metricViewConfig": view(vec![], vec![formula(4_999), formula(1)]) }),
            json!({ "metricViewConfig": view(vec![], vec![formula(4_999), formula(2)]) }),
            "The formulas of a monitor's step can have at most 5000 characters together, and these have 5001. Write shorter ones, or split the checks across more monitors.",
        ),
        (
            "Docker",
            "dockerMonitor",
            json!({ "metricViewConfig": view(vec![query(&json!(filters(50, &json!("x"))))], vec![]) }),
            json!({ "metricViewConfig": view(vec![plain, query(&json!(filters(51, &json!("x"))))], vec![]) }),
            "A query of a monitor can have at most 50 filters on attributes, and this one has 51. Use fewer, or split the checks across more monitors.",
        ),
    ] {
        for (settings, expected) in [(fits, None), (is_over, Some(refusal))] {
            let mut steps = steps_with(&fixture, &json!({ key: settings }), &json!({}));
            let refusal = refusal_of(monitor_type, &mut steps)?;
            assert_eq!(refusal.as_deref(), expected, "{monitor_type}");
        }
    }
    Ok(())
}
