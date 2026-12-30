use super::actions::*;
use super::insights::*;
use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn arguments(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn parsed(event_type: &str, value: Value) -> Option<ParsedChange> {
    parse_change_event_entry(event_type, &arguments(value))
}

#[test]
fn each_schema_names_the_arguments_its_tool_takes() {
    let tools: [(&str, Value, &[&str]); 11] = [
        (
            RECORD_DEPLOYMENT_TOOL_NAME,
            record_deployment_input_schema(),
            &RECORD_DEPLOYMENT_ARGUMENTS,
        ),
        (
            LIST_AI_INSIGHTS_TOOL_NAME,
            list_ai_insights_input_schema(),
            &LIST_AI_INSIGHTS_ARGUMENTS,
        ),
        (
            LIST_CODE_TASKS_TOOL_NAME,
            list_code_tasks_input_schema(),
            &LIST_CODE_TASKS_ARGUMENTS,
        ),
        (
            LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
            list_suggestions_input_schema(),
            &LIST_SUGGESTIONS_ARGUMENTS,
        ),
        (
            CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME,
            confirm_or_dismiss_insight_input_schema(),
            &CONFIRM_OR_DISMISS_INSIGHT_ARGUMENTS,
        ),
        (
            START_CODE_TASK_TOOL_NAME,
            start_code_task_input_schema(),
            &START_CODE_TASK_ARGUMENTS,
        ),
        (
            GET_AI_OUTCOMES_TOOL_NAME,
            get_ai_outcomes_input_schema(),
            &GET_AI_OUTCOMES_ARGUMENTS,
        ),
        (
            TRIGGER_RUNBOOK_TOOL_NAME,
            trigger_runbook_input_schema(),
            &TRIGGER_RUNBOOK_ARGUMENTS,
        ),
        (
            GET_PULL_REQUEST_PRODUCTION_VERDICT_TOOL_NAME,
            production_verdict_input_schema(),
            &PRODUCTION_VERDICT_ARGUMENTS,
        ),
        (
            WATCH_PULL_REQUEST_IN_PRODUCTION_TOOL_NAME,
            watch_pull_request_input_schema(),
            &WATCH_PULL_REQUEST_ARGUMENTS,
        ),
        (
            TRIGGER_WORKFLOW_TOOL_NAME,
            trigger_workflow_input_schema(),
            &TRIGGER_WORKFLOW_ARGUMENTS,
        ),
    ];
    for (tool, schema, arguments) in tools {
        let mut named: Vec<&str> = schema["properties"]
            .as_object()
            .map(|properties| properties.keys().map(String::as_str).collect())
            .unwrap_or_default();
        named.sort_unstable();
        let mut taken = arguments.to_vec();
        taken.sort_unstable();
        assert_eq!(named, taken, "{tool}");
        assert_eq!(schema["additionalProperties"], json!(false), "{tool}");
    }
    // Every tool listed is one this module runs, and the reverse.
    let listed: Vec<String> = closed_loop_tool_descriptors()
        .into_iter()
        .map(|tool| tool.name)
        .collect();
    assert_eq!(listed.len(), 11);
    assert!(listed.iter().all(|name| is_closed_loop_tool(name)));
}

#[test]
fn a_records_text_is_redacted_where_node_redacted_it() {
    let record = json!({
        "id": "r1",
        "at": "2026-03-18T10:00:00.000Z",
        "summary": "Restarted by jane@example.com with password=hunter2",
        "subject": { "kind": "incident", "id": "i1", "title": "Checkout", "number": 4 },
        "dataSecurityIssue": { "id": "d1", "title": "Bucket is public" },
        "checkId": "public-read",
    });
    let mut count = 0;
    let redacted = redacted_record(&record, &mut count);
    assert!(count >= 2, "{count}");
    assert!(redacted["summary"]
        .as_str()
        .is_some_and(|text| !text.contains("jane@example.com") && !text.contains("hunter2")));
    assert_eq!(redacted["subject"]["title"], "Checkout");
    assert_eq!(redacted["subject"]["number"], 4);
    assert_eq!(redacted["dataSecurityIssue"]["title"], "Bucket is public");
    assert_eq!(redacted["checkId"], "public-read");
    assert!(is_part_outcome("leaks", "foundAfter"));
    assert!(!is_part_outcome("leaks", "confirmed"));
    assert!(!is_part_outcome("investigations", "confirmed"));
}

#[test]
fn a_verdict_is_read_as_node_reads_it() -> TestResult {
    let schema = confirm_or_dismiss_insight_input_schema();
    assert_eq!(schema["required"], json!(["insightId", "verdict"]));
    assert_eq!(
        schema["properties"]["verdict"]["enum"],
        json!(["Confirmed", "Dismissed"])
    );
    let message = |failure: McpToolFailure| failure.message;
    let refusal = |failure: McpToolFailure| (failure.status_code, failure.message);
    let id = "550e8400-e29b-41d4-a716-446655440000";
    assert_eq!(
        read_required_uuid(
            &arguments(json!({ "insightId": format!(" {id} ") })),
            "insightId"
        )
        .map_err(message)?,
        Uuid::parse_str(id)?
    );
    // `readRequiredUuid`: absent, `null` and empty are all missing.
    for missing in [
        json!({}),
        json!({ "insightId": null }),
        json!({ "insightId": "" }),
    ] {
        assert_eq!(
            read_required_uuid(&arguments(missing), "insightId")
                .err()
                .map(refusal),
            Some((Some(400), "'insightId' is required.".to_owned()))
        );
    }
    assert_eq!(
        read_optional_enum(
            &arguments(json!({ "verdict": " DISMISSED " })),
            "verdict",
            &INSIGHT_VERDICTS
        )
        .map_err(message)?,
        Some("Dismissed")
    );
    Ok(())
}

#[test]
fn change_events_are_of_no_product() {
    // `ServerProducts.assertRecordTableIsOn(ChangeEvent)` never refuses: should change events
    // become a product's, record_deployment must hold its switch.
    assert!(ou_db_pg::server_products::products_of_record_table(CHANGE_EVENT_TABLE).is_empty());
}

#[test]
fn a_deployment_is_titled_from_its_version() -> TestResult {
    let change = parsed("deployment", json!({ "version": " v1.4.2 " })).ok_or("parsed")?;
    assert_eq!(change.title, "Deploy v1.4.2");
    assert_eq!(change.attributes["service.version"], json!("v1.4.2"));
    // A version given as a number is written as JavaScript writes it.
    let change = parsed("deployment", json!({ "version": 3 })).ok_or("parsed")?;
    assert_eq!(change.title, "Deploy 3");
    // A title given as null is no title; one given blank is one, and refused.
    assert!(parsed("deployment", json!({ "title": null, "version": "v2" })).is_some());
    assert!(parsed("deployment", json!({ "title": "  ", "version": "v2" })).is_none());
    assert!(parsed("deployment", json!({ "title": 5, "version": "v2" })).is_none());
    // Only a deployment is titled from its version.
    assert!(parsed("rollback", json!({ "version": "v1" })).is_none());
    assert!(parsed("deployment", json!({})).is_none());
    Ok(())
}

#[test]
fn attributes_are_strings_of_the_callers_keys_and_never_oneuptimes() -> TestResult {
    let change = parsed(
        "deployment",
        json!({
            "title": "Release",
            "commitSha": "abc1234",
            "attributes": {
                "team": "payments",
                "build": 812,
                "ratio": 0.5,
                "canary": true,
                "nested": { "a": 1 },
                "oneuptime.change.source": "spoofed",
                " oneuptime.x": "spoofed",
                "  ": "blank",
                "vcs.ref.head.revision": "given",
            },
        }),
    )
    .ok_or("parsed")?;
    assert_eq!(
        Value::Object(change.attributes),
        json!({
            "team": "payments",
            "build": "812",
            "ratio": "0.5",
            "canary": "true",
            // The caller's own attribute wins over the field.
            "vcs.ref.head.revision": "given",
        })
    );
    Ok(())
}

#[test]
fn at_most_fifty_attributes_are_kept() -> TestResult {
    let many: Map<String, Value> = (0..60).map(|n| (format!("key-{n:02}"), json!(n))).collect();
    let change = parsed(
        "deployment",
        json!({ "title": "Release", "environment": "prod", "attributes": many }),
    )
    .ok_or("parsed")?;
    // Fifty of the caller's, and the fields beside them.
    assert_eq!(change.attributes.len(), 51);
    assert!(change.attributes.contains_key("key-49"));
    assert!(!change.attributes.contains_key("key-50"));
    assert_eq!(
        change.attributes["deployment.environment.name"],
        json!("prod")
    );
    Ok(())
}

#[test]
fn text_is_cut_where_javascript_cuts_it() -> TestResult {
    let long = format!("{}{}", "a".repeat(499), "\u{1F680}");
    let change = parsed("deployment", json!({ "title": long })).ok_or("parsed")?;
    // Half of the rocket's surrogate pair is cut off; what is left of it is no character.
    assert_eq!(change.title, format!("{}\u{FFFD}", "a".repeat(499)));
    let description = "d".repeat(6000);
    let change = parsed(
        "deployment",
        json!({ "title": "t", "description": format!("  {description}  ") }),
    )
    .ok_or("parsed")?;
    assert_eq!(change.description.len(), 5000);
    Ok(())
}

#[test]
fn a_time_is_read_as_new_date_reads_it() {
    assert_eq!(
        entry_time(Some(&json!("2024-01-15T10:20:30.123Z"))),
        Some(1_705_314_030_123.0)
    );
    assert_eq!(
        entry_time(Some(&json!("2024-01-15"))),
        Some(1_705_276_800_000.0)
    );
    assert_eq!(
        entry_time(Some(&json!(1_705_314_030))),
        Some(1_705_314_030_000.0)
    );
    assert_eq!(
        entry_time(Some(&json!(1_705_314_030_123_i64))),
        Some(1_705_314_030_123.0)
    );
    assert_eq!(entry_time(Some(&json!("not a date"))), None);
    assert_eq!(entry_time(Some(&json!("   "))), None);
    assert_eq!(entry_time(Some(&json!(true))), None);
    assert_eq!(entry_time(None), None);
}

#[test]
fn arguments_are_read_as_node_reads_them() -> TestResult {
    let args =
        arguments(json!({ "eventType": " ROLLBACK ", "serviceId": "", "serviceName": "  " }));
    let message = |failure: McpToolFailure| failure.message;
    assert_eq!(
        read_optional_enum(&args, "eventType", &RECORD_CHANGE_EVENT_TYPES).map_err(message)?,
        Some("rollback")
    );
    assert_eq!(
        read_optional_uuid(&args, "serviceId").map_err(message)?,
        None
    );
    assert_eq!(
        read_optional_string(&args, "serviceName").map_err(message)?,
        None
    );
    // A service's ID in another letter case is the same service's.
    let upper = arguments(json!({ "serviceId": " 550E8400-E29B-41D4-A716-446655440000 " }));
    assert_eq!(
        read_optional_uuid(&upper, "serviceId").map_err(message)?,
        Some(Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000")?)
    );

    let refused =
        |result: Result<(), McpToolFailure>| result.err().map(|f| (f.status_code, f.message));
    assert_eq!(
            refused(read_optional_enum(&arguments(json!({ "eventType": "deploy" })), "eventType", &RECORD_CHANGE_EVENT_TYPES).map(|_| ())),
            Some((Some(400), "Invalid 'eventType': \"deploy\". Expected one of: deployment, config-change, scaling, rollback, feature-flag, custom.".to_owned()))
        );
    assert_eq!(
            refused(read_optional_enum(&arguments(json!({ "eventType": 1 })), "eventType", &RECORD_CHANGE_EVENT_TYPES).map(|_| ())),
            Some((Some(400), "'eventType' must be one of: deployment, config-change, scaling, rollback, feature-flag, custom.".to_owned()))
        );
    assert_eq!(
        refused(
            read_optional_uuid(&arguments(json!({ "serviceId": "svc" })), "serviceId").map(|_| ())
        ),
        Some((
            Some(400),
            "'serviceId' must be a valid UUID like \"550e8400-e29b-41d4-a716-446655440000\"."
                .to_owned()
        ))
    );
    assert_eq!(
        refused(
            read_optional_string(&arguments(json!({ "serviceName": 7 })), "serviceName")
                .map(|_| ())
        ),
        Some((Some(400), "'serviceName' must be a string.".to_owned()))
    );
    assert_eq!(
        refused(assert_allowed_arguments(
            RECORD_DEPLOYMENT_TOOL_NAME,
            &RECORD_DEPLOYMENT_ARGUMENTS,
            &arguments(json!({ "title": "t", "url": "u", "commit": "c" }))
        )),
        Some((
            Some(400),
            "Unexpected argument(s) for 'record_deployment': commit, url.".to_owned()
        ))
    );
    Ok(())
}

#[test]
fn the_answer_links_to_the_projects_dashboard() {
    assert_eq!(
        dashboard_url(
            Some("https://oneuptime.example/dashboard/ "),
            "p-1",
            "/metrics"
        ),
        Some("https://oneuptime.example/dashboard/p-1/metrics".to_owned())
    );
    assert_eq!(dashboard_url(Some("  "), "p-1", "metrics"), None);
    assert_eq!(dashboard_url(None, "p-1", "metrics"), None);
    assert_eq!(encode_uri_component("a b/c?d"), "a%20b%2Fc%3Fd");
    assert_eq!(encode_uri_component("-_.!~*'()"), "-_.!~*'()");
}

#[test]
fn the_insight_types_are_every_one_node_files() {
    let mut ours = INSIGHT_TYPES.to_vec();
    ours.sort_unstable();
    // Every detector of Node's runs on this server.
    let mut theirs: Vec<&str> = ou_ai::insight_scan::PORTED_INSIGHT_TYPES.to_vec();
    theirs.sort_unstable();
    assert_eq!(ours, theirs);
    let schema = list_ai_insights_input_schema();
    assert_eq!(
        schema["properties"]["insightType"]["enum"],
        json!(INSIGHT_TYPES)
    );
    let named: Vec<&str> = schema["properties"]
        .as_object()
        .map(|properties| properties.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let mut allowed = LIST_AI_INSIGHTS_ARGUMENTS.to_vec();
    allowed.sort_unstable();
    let mut named = named;
    named.sort_unstable();
    assert_eq!(named, allowed);
}

#[test]
fn a_page_is_read_as_read_bounded_int_reads_it() {
    let read = |value: Value| read_bounded_int(Some(&value), 20, 1, 50).map_err(|_| ());
    assert_eq!(read_bounded_int(None, 20, 1, 50).ok(), Some(20));
    assert_eq!(read(Value::Null), Ok(20));
    assert_eq!(read(json!(7.9)), Ok(7));
    assert_eq!(read(json!(0)), Ok(1));
    assert_eq!(read(json!(500)), Ok(50));
    assert_eq!(read(json!(-3.5)), Ok(1));
    assert_eq!(read(json!("7")), Err(()));
    assert_eq!(read(json!(true)), Err(()));
}

#[test]
fn text_is_redacted_and_held_to_its_length() {
    let nothing = redact_text(None, Some(10));
    assert_eq!(
        (nothing.text.as_str(), nothing.count, nothing.is_cut),
        ("", 0, false)
    );
    assert_eq!(redact_text(Some(""), None).text, "");
    let kept = redact_text(Some("short"), Some(10));
    assert_eq!((kept.text.as_str(), kept.is_cut), ("short", false));
    // Cut to one fewer than the most, its trailing space dropped, and an ellipsis.
    let cut = redact_text(Some("abcd efghij"), Some(6));
    assert_eq!((cut.text.as_str(), cut.is_cut), ("abcd\u{2026}", true));
    // A secret is taken out as `ToolResultSerializer` takes it out, and counted.
    let raw = "Authorization: Bearer abcdefghijklmnop0123";
    let expected =
        ToolResultSerializer::redact_and_omit_embedded_data(raw, RedactionOptions::default());
    let secret = redact_text(Some(raw), None);
    assert!(
        !secret.text.contains("abcdefghijklmnop0123"),
        "{}",
        secret.text
    );
    assert_eq!(
        (secret.text.as_str(), secret.count),
        (expected.text.as_str(), expected.redaction_count)
    );
    assert!(secret.count >= 1);
}

#[test]
fn evidence_is_redacted_and_kept_as_json_or_cut_as_text() {
    let value = json!({ "count": 42, "service": "checkout" });
    assert_eq!(
        redact_optional_json(Some(&value), 8000),
        (Some(value.clone()), 0, false)
    );
    assert_eq!(redact_optional_json(None, 8000), (None, 0, false));
    assert_eq!(
        redact_optional_json(Some(&json!("text")), 8000),
        (None, 0, false)
    );
    let (cut, _, is_cut) = redact_optional_json(Some(&value), 10);
    assert_eq!((cut, is_cut), (Some(json!("{\"count\":\u{2026}")), true));
}

#[test]
fn a_moment_is_written_as_to_iso_string_writes_it() {
    let row = arguments(json!({
        "plain": "2026-01-02T03:04:05Z",
        "wrapped": { "_type": "DateTime", "value": "2026-01-02T03:04:05.678+00:00" },
        "postgres": "2026-01-02T03:04:05.678+00:00",
        "nothing": null,
        "garbage": "soon",
    }));
    assert_eq!(iso_of(&row, "plain"), json!("2026-01-02T03:04:05.000Z"));
    assert_eq!(iso_of(&row, "nothing"), Value::Null);
    assert_eq!(iso_of(&row, "garbage"), Value::Null);
    assert_eq!(iso_of(&row, "missing"), Value::Null);
    assert_eq!(iso_of(&row, "wrapped"), json!("2026-01-02T03:04:05.678Z"));
    assert_eq!(iso_of(&row, "postgres"), json!("2026-01-02T03:04:05.678Z"));
}
