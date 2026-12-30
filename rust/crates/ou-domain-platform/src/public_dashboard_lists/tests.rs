use super::policies::*;
use super::queries::*;
use super::sorting::*;
use super::variables::*;
use super::*;
use ou_db_ch::ClickHouseError;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlParam, SqlxPgExecutor};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn widget(component_type: &str, arguments: Value) -> Value {
    json!({
        "componentId": "11111111-1111-4111-8111-111111111111",
        "componentType": component_type,
        "arguments": arguments,
    })
}

fn policy(component_type: &str, arguments: Value) -> Result<ResourceListPolicy, PlatformError> {
    build_policy(&widget(component_type, arguments), &[], None, None, None)
}

fn term(path: &str, order: SortOrder, nulls_last: bool) -> SortTerm {
    SortTerm {
        path: path.to_string(),
        order,
        nulls_last,
    }
}

fn message(result: Result<ResourceListPolicy, PlatformError>) -> String {
    match result {
        Err(PlatformError::BadData(message)) => message,
        other => format!("unexpected: {other:?}"),
    }
}

#[test]
fn every_registered_widget_builds_a_policy_for_its_own_resource() -> TestResult {
    let window = json!({
        "_type": "InBetween",
        "startValue": "2026-12-18T10:00:00.000Z",
        "endValue": "2026-12-18T11:00:00.000Z",
    });
    let query = json!({ "startTime": window, "time": window });
    for resource in PUBLIC_DASHBOARD_RESOURCES {
        for component_type in resource.widgets {
            let arguments = match resource.resource_type {
                "slo" => {
                    json!({ "serviceLevelObjectiveId": "22222222-2222-4222-8222-222222222222" })
                }
                "monitor-status" => {
                    json!({ "statusMonitorId": "22222222-2222-4222-8222-222222222222" })
                }
                _ => json!({}),
            };
            let built = build_policy(
                &widget(component_type, arguments),
                &[],
                None,
                Some(&query),
                None,
            )?;
            assert_eq!(
                built.resource_type, resource.resource_type,
                "{component_type}"
            );
            // A record is read by its id, but for the monitor a widget follows: of that one the
            // visitor learns the status alone. A span or log is read by the columns its list
            // shows, beside the `_id` every telemetry read adds.
            if matches!(resource.store, ResourceStore::Postgres(_)) {
                let is_followed = resource.resource_type == "monitor-status";
                let has_id = built.select.contains_key("_id");
                assert_ne!(has_id, is_followed, "{component_type}");
            }
        }
    }
    Ok(())
}

fn window(start: &str, end: &str) -> Value {
    json!({ "_type": "InBetween", "startValue": start, "endValue": end })
}

fn telemetry_policy(
    component_type: &str,
    arguments: Value,
    query: &Value,
) -> Result<ResourceListPolicy, PlatformError> {
    build_policy(
        &widget(component_type, arguments),
        &[],
        None,
        Some(query),
        None,
    )
}

#[test]
fn trace_list_reads_the_spans_of_its_window_and_status() -> TestResult {
    let range = window("2026-12-18T10:00:00.000Z", "2026-12-18T11:00:00.000Z");
    // Of the visitor's query only the window is read: no project, column or filter of theirs.
    let query = json!({
        "startTime": range,
        "projectId": "33333333-3333-4333-8333-333333333333",
        "statusCode": 0,
        "name": "secret",
    });
    let built = telemetry_policy(
        "TraceList",
        json!({ "statusFilter": "2", "maxRows": 10 }),
        &query,
    )?;
    assert_eq!(built.resource_type, "span");
    assert_eq!(
        Value::Object(built.query.clone()),
        json!({ "startTime": range, "statusCode": 2 })
    );
    assert_eq!(built.limit, 10);
    assert_eq!(
        Value::Object(built.select.clone()),
        json!({ "startTime": true, "name": true, "statusCode": true, "durationUnixNano": true })
    );
    // Newest first, unless the widget or a header click names another of its columns.
    assert_eq!(built.sort, vec![term("startTime", DESC, false)]);
    let by_duration = build_policy(
        &widget("TraceList", json!({ "sort": "name:asc" })),
        &[],
        None,
        Some(&query),
        Some(&json!("duration:asc")),
    )?;
    assert_eq!(
        by_duration.sort,
        vec![
            term("durationUnixNano", ASC, false),
            term("startTime", DESC, false)
        ]
    );
    let stored = telemetry_policy("TraceList", json!({ "sort": "name:asc" }), &query)?;
    assert_eq!(
        stored.sort,
        vec![term("name", ASC, false), term("startTime", DESC, false)]
    );
    let unset = telemetry_policy("TraceList", json!({ "statusFilter": "" }), &query)?;
    assert!(!unset.query.contains_key("statusCode"));
    assert_eq!(unset.limit, DEFAULT_TELEMETRY_LIMIT);
    assert_eq!(
        message(telemetry_policy(
            "TraceList",
            json!({ "statusFilter": "3" }),
            &query
        )),
        "Dashboard widget statusFilter is invalid."
    );
    Ok(())
}

#[test]
fn a_telemetry_window_is_two_valid_dates_in_order() -> TestResult {
    let trace = |query: Value| message(telemetry_policy("TraceList", json!({}), &query));
    let requires = "Public dashboard telemetry query requires startTime.";
    assert_eq!(
        message(build_policy(
            &widget("TraceList", json!({})),
            &[],
            None,
            None,
            None
        )),
        requires
    );
    // A query that is no object holds no window, as Node revives it.
    for query in [
        json!({}),
        json!("startTime"),
        json!([1]),
        json!(5),
        json!(null),
    ] {
        assert_eq!(trace(query), requires);
    }
    let not_a_range = "Public dashboard telemetry startTime must be an InBetween range.";
    for range in [
        json!(null),
        json!("2026-12-18T10:00:00.000Z"),
        json!({ "_type": "Search", "value": "x" }),
    ] {
        assert_eq!(trace(json!({ "startTime": range })), not_a_range);
    }
    let invalid_date = "Public dashboard telemetry startTime range contains an invalid date.";
    let long = format!("2026-12-18T10:00:00.000Z{}", " ".repeat(105));
    for start in [
        json!({ "_type": "DateTime", "value": "2026-12-18T10:00:00.000Z" }),
        json!(1_734_516_000_000_i64),
        json!("not a date"),
        json!(long),
    ] {
        let range = json!({ "_type": "InBetween", "startValue": start, "endValue": "2026-12-18T11:00:00.000Z" });
        assert_eq!(trace(json!({ "startTime": range })), invalid_date);
    }
    let invalid_range = "Public dashboard telemetry startTime range is invalid.";
    for (start, end) in [
        ("2026-12-18T10:00:00.000Z", "2026-12-18T10:00:00.000Z"),
        ("2026-12-18T11:00:00.000Z", "2026-12-18T10:00:00.000Z"),
    ] {
        assert_eq!(
            trace(json!({ "startTime": window(start, end) })),
            invalid_range
        );
    }
    // The dates JavaScript reads, written as one: to the millisecond, in UTC, both ends in
    // the window whatever the request says of its end.
    let mut range = window(
        "Fri, 18 Dec 2026 10:00:00 GMT",
        "2026-12-18T13:30:00.123456+02:00",
    );
    range["includesEnd"] = json!(false);
    let built = telemetry_policy("TraceList", json!({}), &json!({ "startTime": range }))?;
    assert_eq!(
        built.query["startTime"],
        window("2026-12-18T10:00:00.000Z", "2026-12-18T11:30:00.123Z")
    );
    // A log stream reads its window under `time`.
    assert_eq!(
        message(telemetry_policy(
            "LogStream",
            json!({}),
            &json!({ "startTime": window("2026-12-18T10:00:00Z", "2026-12-18T11:00:00Z") })
        )),
        "Public dashboard telemetry query requires time."
    );
    Ok(())
}

#[test]
fn log_stream_reads_the_logs_its_settings_name_newest_first() -> TestResult {
    let range = window("2026-12-18T10:00:00.000Z", "2026-12-18T11:00:00.000Z");
    let query = json!({ "time": range, "severityText": "Debug", "body": "secret" });
    let built = telemetry_policy(
        "LogStream",
        json!({
            "severityFilter": "Error",
            "bodyContains": "  timeout  ",
            "attributeFilterQuery": "@k8s.pod.name:web-1 severity:debug some words",
            "maxRows": "20",
        }),
        &query,
    )?;
    assert_eq!(built.resource_type, "log");
    assert_eq!(
        Value::Object(built.query.clone()),
        json!({
            "time": range,
            "severityText": "Error",
            "body": "timeout",
            "attributes": { "k8s.pod.name": "web-1" },
        })
    );
    assert_eq!(built.limit, 20);
    assert_eq!(
        Value::Object(built.select.clone()),
        json!({ "time": true, "severityText": true, "body": true })
    );
    // A log stream has no sortable column: a header click changes nothing.
    let clicked = build_policy(
        &widget("LogStream", json!({})),
        &[],
        None,
        Some(&query),
        Some(&json!("time:asc")),
    )?;
    assert_eq!(clicked.sort, vec![term("time", DESC, false)]);
    assert_eq!(clicked.sort_choice, None);
    assert_eq!(
        Value::Object(clicked.query.clone()),
        json!({ "time": range })
    );
    // A search that filters no attribute filters none.
    let words = telemetry_policy(
        "LogStream",
        json!({ "attributeFilterQuery": "severity:error words" }),
        &query,
    )?;
    assert!(!words.query.contains_key("attributes"));
    assert_eq!(
        message(telemetry_policy(
            "LogStream",
            json!({ "severityFilter": "error" }),
            &query
        )),
        "Dashboard widget severityFilter is invalid."
    );
    assert_eq!(
        message(telemetry_policy(
            "LogStream",
            json!({ "bodyContains": 5 }),
            &query
        )),
        "Dashboard widget bodyContains must be a string."
    );
    Ok(())
}

#[test]
fn a_log_streams_attributes_follow_the_dashboards_variables() -> TestResult {
    let query = json!({ "time": window("2026-12-18T10:00:00.000Z", "2026-12-18T11:00:00.000Z") });
    let variables = drawn(json!([
        { "id": "pod", "name": "pod", "type": "Telemetry Attribute", "attributeKey": "k8s.pod.name" },
        { "id": "ns", "name": "ns", "type": "Telemetry Attribute", "attributeKey": "k8s.namespace.name", "isMultiSelect": true },
    ]));
    let stream = widget(
        "LogStream",
        json!({ "attributeFilterQuery": "@k8s.pod.name:web-1 @team:core" }),
    );
    let attributes = |requested: Value| -> Result<Value, PlatformError> {
        let built = build_policy(&stream, &variables, Some(&requested), Some(&query), None)?;
        Ok(built
            .query
            .get("attributes")
            .cloned()
            .unwrap_or(Value::Null))
    };
    assert_eq!(
        attributes(json!([
            { "id": "pod", "selectedValue": "web-2" },
            { "id": "ns", "selectedValues": ["a", "b"] },
        ]))?,
        json!({
            "k8s.pod.name": "web-2",
            "team": "core",
            "k8s.namespace.name": includes(&["a", "b"]),
        })
    );
    // "All" lifts the widget's own filter on the key.
    assert_eq!(
        attributes(json!([{ "id": "pod", "selectedValue": "" }]))?,
        json!({ "team": "core" })
    );
    // A stream whose last attribute filter "All" lifts filters no attribute at all.
    let plain = widget(
        "LogStream",
        json!({ "attributeFilterQuery": "@k8s.pod.name:web-1" }),
    );
    let lifted = build_policy(
        &plain,
        &variables,
        Some(&json!([{ "id": "pod", "selectedValue": "" }])),
        Some(&query),
        None,
    )?;
    assert!(!lifted.query.contains_key("attributes"));
    // A trace list reads no variable.
    let traces = build_policy(
        &widget("TraceList", json!({})),
        &variables,
        Some(&json!([{ "id": "pod", "selectedValue": "web-2" }])),
        Some(&json!({ "startTime": query["time"] })),
        None,
    )?;
    assert!(!traces.query.contains_key("attributes"));
    Ok(())
}

#[test]
fn a_scoped_variable_keeps_a_log_stream_to_its_kind() -> TestResult {
    let query = json!({ "time": window("2026-12-18T10:00:00.000Z", "2026-12-18T11:00:00.000Z") });
    let variables = drawn(json!([
        { "id": "host", "name": "Host", "type": "Telemetry Attribute", "attributeKey": "resource.host.name", "resourceScope": "Host" },
    ]));
    // The widget filters one of the kind's keys itself: its filter stands.
    let stream = widget(
        "LogStream",
        json!({ "attributeFilterQuery": "@resource.container.id:abc" }),
    );
    let attributes = |requested: Option<Value>| -> Result<Map<String, Value>, PlatformError> {
        let built = build_policy(&stream, &variables, requested.as_ref(), Some(&query), None)?;
        Ok(built
            .query
            .get("attributes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default())
    };
    let mut expected = Map::new();
    for key in NOT_A_HOST_RESOURCE_ATTRIBUTE_KEYS {
        expected.insert(format!("resource.{key}"), is_null());
    }
    expected.insert("resource.container.id".to_string(), json!("abc"));
    // "All" of the kind is every host's logs, never the project's.
    let mut all = expected.clone();
    all.insert("resource.host.name".to_string(), not_null());
    assert_eq!(attributes(None)?, all);
    let mut picked = expected;
    picked.insert("resource.host.name".to_string(), json!("web-01"));
    assert_eq!(
        attributes(Some(json!([{ "id": "host", "selectedValue": "web-01" }])))?,
        picked
    );
    // A kind this server does not know scopes nothing.
    let unknown = drawn(json!([
        { "id": "host", "name": "Host", "type": "Telemetry Attribute", "attributeKey": "resource.host.name", "resourceScope": "Mainframe" },
    ]));
    let built = build_policy(&stream, &unknown, None, Some(&query), None)?;
    assert_eq!(
        built.query["attributes"],
        json!({ "resource.container.id": "abc" })
    );
    Ok(())
}

#[test]
fn each_kind_of_resource_names_its_telemetry() {
    assert_eq!(
        resource_scope_attributes("KubernetesCluster"),
        vec![("resource.k8s.cluster.name".to_string(), not_null())]
    );
    assert_eq!(
        resource_scope_attributes("XcpNgPool"),
        vec![("resource.xcp_ng.pool.id".to_string(), not_null())]
    );
    let host = resource_scope_attributes("Host");
    assert_eq!(host.len(), 12);
    assert_eq!(host[0], ("resource.host.name".to_string(), not_null()));
    assert!(host[1..].iter().all(|(_, value)| *value == is_null()));
    for scope in DASHBOARD_RESOURCE_SCOPES {
        assert!(!resource_scope_attributes(scope).is_empty(), "{scope}");
    }
    assert!(resource_scope_attributes("Mainframe").is_empty());
}

#[test]
fn incident_list_reads_only_its_stored_filters() -> TestResult {
    let built = policy(
        "IncidentList",
        json!({
            "stateFilter": "unresolved",
            "severityIds": ["sev-1"],
            "stateIds": [{ "_type": "ObjectID", "value": "state-1" }],
            "monitorIds": ["mon-1"],
            "labelIds": ["lab-1"],
            "maxRows": "7",
        }),
    )?;
    assert_eq!(built.query["incidentSeverityId"], includes(&["sev-1"]));
    assert_eq!(
        built.query["currentIncidentStateId"],
        includes(&["state-1"])
    );
    assert_eq!(built.query["monitors"], includes(&["mon-1"]));
    assert_eq!(built.query["labels"], includes(&["lab-1"]));
    assert_eq!(built.limit, 7);
    assert_eq!(
        built.resolved_state_filter,
        Some(ResolvedStateFilter::Unresolved)
    );
    // Newest first, and the relation fields its sorts read.
    assert_eq!(built.sort, vec![term("createdAt", DESC, false)]);
    assert_eq!(
        built.select["currentIncidentState"],
        json!({ "name": true, "color": true, "order": true })
    );
    Ok(())
}

#[test]
fn a_widget_setting_of_the_wrong_shape_is_refused() {
    assert_eq!(
        message(policy("IncidentList", json!({ "severityIds": "sev-1" }))),
        "Dashboard widget severityIds must be an array."
    );
    assert_eq!(
        message(policy("IncidentList", json!({ "severityIds": [7] }))),
        "Dashboard widget severityIds contains an invalid value."
    );
    assert_eq!(
        message(policy("HostList", json!({ "osTypeFilter": "beos" }))),
        "Dashboard widget osTypeFilter is invalid."
    );
    assert_eq!(
        message(policy("DockerContainerList", json!({ "imageName": 5 }))),
        "Dashboard widget imageName must be a string."
    );
    assert_eq!(
        message(build_policy(
            &json!({ "componentType": "HostList" }),
            &[],
            None,
            None,
            None
        )),
        "Dashboard widget arguments must be an object."
    );
}

#[test]
fn row_caps_read_as_node_reads_them() {
    let cap = |v: Value| stored_limit(Some(&v), 25, LIMIT_PER_PROJECT);
    assert_eq!(cap(json!(5)), 5);
    assert_eq!(cap(json!(" 12 ")), 12);
    assert_eq!(cap(json!(3.9)), 3);
    assert_eq!(cap(json!(0)), 25);
    assert_eq!(cap(json!(-4)), 25);
    assert_eq!(cap(json!("abc")), 25);
    assert_eq!(cap(json!("0x10")), 16);
    assert_eq!(cap(json!(true)), 1);
    assert_eq!(cap(json!([8])), 8);
    assert_eq!(cap(json!({ "_type": "PositiveNumber", "value": 9 })), 25);
    assert_eq!(cap(json!(1_000_000)), LIMIT_PER_PROJECT);
    assert_eq!(stored_limit(None, 25, LIMIT_PER_PROJECT), 25);
}

#[test]
fn the_network_map_reads_one_sentinel_row_past_its_cap() -> TestResult {
    let built = policy(
        "NetworkMap",
        json!({ "maxSites": 3, "statusFilter": "down" }),
    )?;
    assert_eq!(built.limit, 4);
    assert_eq!(
        built.query["currentMonitorStatus"],
        json!({ "isOperationalState": false })
    );
    assert_eq!(built.sort, vec![term("name", ASC, false)]);
    assert_eq!(built.sort_choice, None);
    let default = policy("NetworkMap", json!({}))?;
    assert_eq!(default.limit, 251);
    let capped = policy("NetworkMap", json!({ "maxSites": 50_000 }))?;
    assert_eq!(capped.limit, LIMIT_PER_PROJECT);
    Ok(())
}

#[test]
fn a_viewer_sort_is_taken_only_for_a_column_the_widget_has() -> TestResult {
    let monitor = widget("MonitorList", json!({ "sort": "name:desc" }));
    let picked = build_policy(&monitor, &[], None, None, Some(&json!("status:desc")))?;
    assert_eq!(
        picked.sort,
        vec![
            term("disableActiveMonitoring", ASC, false),
            term("currentMonitorStatus.priority", DESC, true),
            term("name", ASC, false),
        ]
    );
    // A column the widget does not have, or a database order, is ignored: its own sort.
    for ignored in [
        json!("projectId:desc"),
        json!({ "name": "DESC" }),
        json!("status"),
    ] {
        let built = build_policy(&monitor, &[], None, None, Some(&ignored))?;
        assert_eq!(built.sort, vec![term("name", DESC, true)], "{ignored}");
    }
    Ok(())
}

#[test]
fn the_slo_list_orders_disabled_objectives_last_both_ways() -> TestResult {
    let built = policy("SloList", json!({}))?;
    assert_eq!(built.limit, SLO_LIST_DEFAULT_MAX_ROWS);
    assert_eq!(
        built.sort,
        vec![
            term("isEnabled", DESC, false),
            term("errorBudgetRemainingPercentage", ASC, false),
            term("name", ASC, false),
        ]
    );
    let filtered = policy("SloList", json!({ "sloStatuses": ["At Risk"] }))?;
    assert_eq!(filtered.query["sloStatus"], includes(&["At Risk"]));
    assert_eq!(filtered.query["isEnabled"], json!(true));
    assert_eq!(
        message(policy("SloList", json!({ "sloStatuses": ["Sad"] }))),
        "Dashboard widget sloStatuses contains an invalid value."
    );
    Ok(())
}

#[test]
fn a_status_read_rank_by_rank_reads_worst_first_within_the_widget_filter() -> TestResult {
    let built = policy(
        "KubernetesPodList",
        json!({ "sort": "phase:desc", "podPhases": ["Running", "Failed"] }),
    )?;
    let steps = built.read_steps(&built.query);
    let phases: Vec<Value> = steps.iter().map(|s| s.query["phase"].clone()).collect();
    assert_eq!(
        phases,
        vec![includes(&["Failed"]), includes(&["Running"])],
        "ranks the widget's phases cannot be in are not read"
    );
    assert!(steps
        .iter()
        .all(|s| s.sort == vec![term("namespaceKey", ASC, false), term("name", ASC, false),]));
    let ascending = policy("KubernetesPodList", json!({ "sort": "phase:asc" }))?;
    let steps = ascending.read_steps(&ascending.query);
    assert_eq!(steps.len(), 6);
    assert_eq!(steps[0].query["phase"], includes(&["Running", "Succeeded"]));
    assert_eq!(steps[4].query["phase"]["_type"], "IncludesNone");
    assert_eq!(steps[5].query["phase"], is_null());
    Ok(())
}

#[test]
fn rank_reads_keep_the_widget_conditions() -> TestResult {
    let osd = policy(
        "CephOsdList",
        json!({ "sort": "state:desc", "stateFilter": "up" }),
    )?;
    let steps = osd.read_steps(&osd.query);
    let ups: Vec<(Value, Value)> = steps
        .iter()
        .map(|s| {
            (
                s.query["isUp"].clone(),
                s.query.get("isIn").cloned().unwrap_or(Value::Null),
            )
        })
        .collect();
    assert_eq!(
        ups,
        vec![
            (json!(true), json!(false)),
            (json!(true), json!(true)),
            (json!(true), is_null()),
        ]
    );
    let hardware = policy(
        "StorageArrayHardwareList",
        json!({ "sort": "status:desc", "statusFilter": "unhealthy" }),
    )?;
    let steps = hardware.read_steps(&hardware.query);
    assert_eq!(steps.len(), 2, "only the unhealthy ranks: {steps:?}");
    Ok(())
}

#[test]
fn a_condition_ranks_cannot_be_read_within_reads_the_list_in_one_go() -> TestResult {
    let built = policy("KubernetesPodList", json!({ "sort": "phase:desc" }))?;
    let mut query = built.query.clone();
    query.insert("phase".to_string(), search("Run"));
    let steps = built.read_steps(&query);
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].query["phase"], search("Run"));
    Ok(())
}

#[test]
fn storage_hardware_kinds_never_widen() -> TestResult {
    let built = policy("StorageArrayHardwareList", json!({}))?;
    assert_eq!(
        built.query["kind"],
        includes(STORAGE_ARRAY_HARDWARE_WIDGET_KINDS)
    );
    let one = policy("StorageArrayHardwareList", json!({ "kindFilter": "Drive" }))?;
    assert_eq!(one.query["kind"], json!("Drive"));
    assert_eq!(
        message(policy(
            "StorageArrayHardwareList",
            json!({ "kindFilter": "Volume" })
        )),
        "Dashboard widget kindFilter is invalid."
    );
    Ok(())
}

fn drawn(variables: Value) -> Vec<Map<String, Value>> {
    read_drawn_variables(&json!({ "variables": variables }))
}

#[test]
fn variables_narrow_mapped_columns_and_all_lifts_the_filter() -> TestResult {
    let variables = drawn(json!([
        { "id": "v1", "name": "host", "type": "Telemetry Attribute", "attributeKey": "host.name" },
        { "id": "v2", "name": "multi", "type": "Telemetry Attribute", "attributeKey": "resource.host.id", "isMultiSelect": "true" },
        { "id": "v3", "name": "q", "type": "Query", "attributeKey": "host.name", "query": "SELECT 1" },
    ]));
    let host = widget("HostList", json!({}));
    let requested = json!([
        { "id": "v1", "selectedValue": "web-1" },
        { "id": "v2", "selectedValues": ["a", "", "b"] },
        { "id": "v3", "selectedValue": "ignored" },
        { "id": "nobody", "selectedValue": "ignored" },
    ]);
    let built = build_policy(&host, &variables, Some(&requested), None, None)?;
    assert_eq!(built.query["name"], json!("web-1"));
    assert_eq!(built.query["hostIdentifier"], includes(&["a", "b"]));
    // "All" ("") lifts the filter.
    let all = build_policy(
        &host,
        &variables,
        Some(&json!([{ "id": "v1", "selectedValue": "" }])),
        None,
        None,
    )?;
    assert!(!all.query.contains_key("name"));
    Ok(())
}

#[test]
fn every_infrastructure_list_follows_an_attribute_by_either_of_its_names() -> TestResult {
    for (list, attribute, column) in [
        ("HostList", "host.name", "name"),
        ("DockerHostList", "host.name", "name"),
        ("PodmanHostList", "host.name", "name"),
        ("DockerContainerList", "container.name", "name"),
        ("PodmanImageList", "container.image.name", "name"),
        ("KubernetesPodList", "k8s.namespace.name", "namespaceKey"),
    ] {
        for key in [attribute.to_string(), format!("resource.{attribute}")] {
            let variables = drawn(json!([
                { "id": "v1", "name": "picked", "type": "Telemetry Attribute", "attributeKey": key },
            ]));
            let picked = json!([{ "id": "v1", "selectedValue": "web-1" }]);
            let built = build_policy(
                &widget(list, json!({})),
                &variables,
                Some(&picked),
                None,
                None,
            )?;
            assert_eq!(
                built.query.get(column),
                Some(&json!("web-1")),
                "{list}: {key}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_stored_default_applies_until_the_viewer_picks() -> TestResult {
    let variables = drawn(json!([
        { "id": "v1", "type": "Telemetry Attribute", "attributeKey": "host.name", "defaultValue": 7 },
    ]));
    let host = widget("HostList", json!({}));
    let built = build_policy(
        &host,
        &variables,
        Some(&json!([{ "id": "v1", "selectedValue": null }])),
        None,
        None,
    )?;
    assert_eq!(built.query["name"], json!("7"));
    Ok(())
}

#[test]
fn requested_variable_picks_are_bounded() {
    let host = widget("HostList", json!({}));
    let try_with =
        |requested: Value| message(build_policy(&host, &[], Some(&requested), None, None));
    assert_eq!(
        try_with(json!({ "id": "v" })),
        "Public dashboard variable selections must be an array."
    );
    let many: Vec<Value> = (0..51).map(|i| json!({ "id": format!("v{i}") })).collect();
    assert_eq!(
        try_with(Value::Array(many)),
        "Too many public dashboard variable selections."
    );
    assert_eq!(
        try_with(json!([{ "id": "v" }, { "id": "v" }])),
        "Public dashboard variable selections contain a duplicate id."
    );
    assert_eq!(
        try_with(json!([{ "id": "v", "selectedValue": 5 }])),
        "Public dashboard variable selection has an invalid value."
    );
    let values: Vec<String> = (0..101).map(|i| i.to_string()).collect();
    assert_eq!(
        try_with(json!([{ "id": "v", "selectedValues": values }])),
        "Too many values in a public dashboard variable selection."
    );
    assert_eq!(
        try_with(json!([{ "id": "" }])),
        "Public dashboard variable selection has an invalid id."
    );
}

#[test]
fn a_label_variable_pick_must_be_one_of_its_choices() -> TestResult {
    let label_a = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let label_b = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    let fixed = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    let variables = drawn(json!([{
        "id": "labels", "type": "Project Labels", "isMultiSelect": true,
        "labelOptions": [{ "label": "A", "value": label_a }, { "label": "B", "value": label_b }],
    }]));
    let monitor = widget(
        "MonitorList",
        json!({ "labelIds": [fixed], "labelVariableId": "labels" }),
    );
    let built = build_policy(
        &monitor,
        &variables,
        Some(&json!([{ "id": "labels", "selectedValues": [label_a] }])),
        None,
        None,
    )?;
    assert_eq!(
        built.query["labels"],
        json!({ "_type": "IncludesAnyOfGroups", "value": [[fixed], [label_a]] })
    );
    // No pick: the widget's own labels.
    let none = build_policy(&monitor, &variables, None, None, None)?;
    assert_eq!(none.query["labels"], includes(&[fixed]));
    // A label the variable does not offer is refused.
    assert_eq!(
        message(build_policy(
            &monitor,
            &variables,
            Some(&json!([{ "id": "labels", "selectedValues": [fixed] }])),
            None,
            None
        )),
        "Choose up to 100 labels offered by this dashboard variable, or select All."
    );
    // A widget that follows a variable the dashboard does not draw is refused, in words for the
    // visitor who reads them: what is wrong, never to edit the widget (issue #22194).
    assert_eq!(
        message(build_policy(&monitor, &[], None, None, None)),
        "This widget's variable was removed."
    );
    Ok(())
}

#[test]
fn malformed_drawn_variables_refuse_the_widget() {
    let host = widget("HostList", json!({}));
    // A key the toolbar reads as text, but longer than any key a variable may hold.
    let variables = drawn(json!([
        { "id": "v1", "type": "Telemetry Attribute", "attributeKey": "k".repeat(1025) },
    ]));
    assert_eq!(
        message(build_policy(&host, &variables, None, None, None)),
        "Stored dashboard variable is malformed."
    );
}

#[test]
fn drawn_variables_get_ids_of_their_own() {
    let variables = drawn(json!([
        { "type": "Telemetry Attribute" },
        { "id": "same", "type": "Telemetry Attribute" },
        { "id": "same", "type": "Telemetry Attribute" },
        "not a variable",
    ]));
    let ids: Vec<&str> = variables.iter().filter_map(|v| v["id"].as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "00000000-0000-4000-9000-000000000001",
            "same",
            "00000000-0000-4000-9000-000000000002",
        ]
    );
}

#[test]
fn an_slo_widget_names_one_slo() -> TestResult {
    let pinned = policy(
        "Slo",
        json!({ "serviceLevelObjectiveId": "22222222-2222-4222-8222-222222222222" }),
    )?;
    assert_eq!(
        pinned.query["_id"],
        json!("22222222-2222-4222-8222-222222222222")
    );
    assert_eq!(pinned.limit, 1);
    let variables =
        drawn(json!([{ "id": "slo", "type": "Telemetry Attribute", "attributeKey": "sloName" }]));
    let follows = widget("Slo", json!({ "serviceLevelObjectiveVariableId": "slo" }));
    let selected = build_policy(
        &follows,
        &variables,
        Some(&json!([{ "id": "slo", "selectedValue": "Checkout" }])),
        None,
        None,
    )?;
    assert_eq!(selected.query["name"], json!("Checkout"));
    assert_eq!(selected.query["isArchived"], json!(false));
    assert_eq!(selected.limit, 2);
    assert_eq!(
        message(build_policy(&follows, &variables, None, None, None)),
        SLO_WIDGET_NO_SELECTION
    );
    assert_eq!(message(policy("Slo", json!({}))), SLO_WIDGET_NOT_CONFIGURED);
    assert_eq!(
        message(policy("Slo", json!({ "serviceLevelObjectiveId": "x", "sloMetric": "Nope" }))),
        "Invalid ID format: \"x\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."
    );
    assert_eq!(
        message(policy(
            "Slo",
            json!({ "serviceLevelObjectiveId": "22222222-2222-4222-8222-222222222222", "sloMetric": "Nope" })
        )),
        "Dashboard widget sloMetric is invalid."
    );
    assert_eq!(
        message(build_policy(&follows, &[], None, None, None)),
        SLO_WIDGET_VARIABLE_MISSING
    );
    Ok(())
}

/// #16498: a widget that follows a monitor learns whether it is down, its status and the color of
/// that. Nothing a visitor sends changes the question.
#[test]
fn a_widget_asks_only_the_status_of_the_one_monitor_it_follows() -> TestResult {
    let monitor = "22222222-2222-4222-8222-222222222222";
    for component_type in ["Value", "DataSourceValue", "Chart", "DataSourceChart"] {
        // As it is picked, as an API client may write it, and as an ObjectID is stored.
        for stored in [
            json!(monitor),
            json!(format!(" {monitor} ")),
            json!({ "_type": "ObjectID", "value": monitor }),
        ] {
            let built = build_policy(
                &widget(
                    component_type,
                    json!({ "statusMonitorId": stored, "maxRows": 50 }),
                ),
                &[],
                None,
                Some(&json!({
                    "_id": "33333333-3333-4333-8333-333333333333",
                    "isArchived": true,
                })),
                Some(&json!("name:asc")),
            )?;
            assert_eq!(built.resource_type, "monitor-status");
            assert_eq!(
                Value::Object(built.query),
                json!({
                    "_id": monitor,
                    "isArchived": false,
                    "disableActiveMonitoring": false,
                    "currentMonitorStatus": { "isOperationalState": false },
                }),
                "{component_type} {stored}"
            );
            assert_eq!(
                Value::Object(built.select),
                json!({ "currentMonitorStatus": { "name": true, "color": true } })
            );
            assert_eq!(built.limit, 1);
            assert_eq!(built.sort_choice, None);
        }
        for none in [json!(null), json!(""), json!("  "), json!(5), json!([])] {
            assert_eq!(
                message(policy(component_type, json!({ "statusMonitorId": none }))),
                NO_FOLLOWED_MONITOR,
                "{component_type} {none}"
            );
        }
        assert_eq!(
            message(policy(component_type, json!({}))),
            NO_FOLLOWED_MONITOR
        );
        assert_eq!(
            message(policy(component_type, json!({ "statusMonitorId": "wan" }))),
            "Invalid ID format: \"wan\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."
        );
    }
    Ok(())
}

#[test]
fn the_registry_names_every_resource_type_the_dashboard_reads() {
    let names: Vec<&str> = PUBLIC_DASHBOARD_RESOURCES
        .iter()
        .map(|r| r.resource_type)
        .collect();
    assert_eq!(names.len(), 27);
    assert!(find_public_dashboard_resource("monitors").is_none());
    assert!(find_public_dashboard_resource("slo-list").is_some());
}

#[test]
fn variable_parsing_validation_and_label_filters_cover_all_error_and_edge_paths() -> TestResult {
    // read_text & read_json_text edge cases
    assert_eq!(read_text(Some(&json!(42))), Some("42".to_string()));
    assert_eq!(read_text(Some(&json!(true))), Some("true".to_string()));
    assert_eq!(read_text(Some(&json!([1, 2]))), None);
    assert_eq!(read_json_text(&json!("   ")), None);
    assert_eq!(read_json_text(&json!("not-json")), None);
    assert_eq!(read_json_text(&json!("[1,2]")), Some(json!([1, 2])));

    // read_drawn_variables: JSON-encoded string, missing/dup IDs, array customListValues,
    // labelOptions, selectedValues, isMultiSelect string/bool/invalid, unknown resourceScope
    let drawn_vars = read_drawn_variables(&json!({
        "variables": json!([
            "not-an-object",
            {
                "id": "v1",
                "name": 123,
                "type": 999,
                "customListValues": ["a", 2, true],
                "labelOptions": [
                    { "value": "11111111-1111-4111-8111-111111111111" },
                    { "value": "22222222-2222-4222-8222-222222222222", "label": "Prod" },
                    "skip"
                ],
                "selectedValues": ["x", 5],
                "isMultiSelect": "true",
                "resourceScope": "UnknownScope"
            },
            {
                "id": "v1",
                "name": "dup-id",
                "type": "Telemetry Attribute",
                "isMultiSelect": "false"
            },
            {
                "id": "   ",
                "name": "blank-id",
                "isMultiSelect": 42
            }
        ]).to_string()
    }));
    assert_eq!(drawn_vars.len(), 3);
    assert_eq!(drawn_vars[0]["id"], json!("v1"));
    assert_eq!(drawn_vars[0]["customListValues"], json!("a,2,true"));
    assert_eq!(drawn_vars[0]["isMultiSelect"], json!(true));
    assert!(drawn_vars[0].get("type").is_none());
    assert!(drawn_vars[0].get("resourceScope").is_none());
    assert_ne!(drawn_vars[1]["id"], json!("v1"));
    assert_eq!(drawn_vars[1]["isMultiSelect"], json!(false));
    assert!(drawn_vars[2].get("isMultiSelect").is_none());
    assert!(read_drawn_variables(&json!({})).is_empty());

    // validate_requested_variable_selections error paths
    assert!(validate_requested_variable_selections(Some(&json!("bad"))).is_err());
    let too_many: Vec<Value> = (0..=MAX_REQUESTED_VARIABLES)
        .map(|i| json!({ "id": format!("v{i}") }))
        .collect();
    assert!(validate_requested_variable_selections(Some(&Value::Array(too_many))).is_err());
    assert!(validate_requested_variable_selections(Some(&json!(["not-obj"]))).is_err());
    assert!(validate_requested_variable_selections(Some(&json!([{ "id": "" }]))).is_err());
    assert!(
        validate_requested_variable_selections(Some(&json!([{ "id": "a" }, { "id": "a" }])))
            .is_err()
    );
    assert!(validate_requested_variable_selections(Some(&json!([
        { "id": "a", "selectedValue": 123 }
    ])))
    .is_err());
    assert!(validate_requested_variable_selections(Some(&json!([
        { "id": "a", "selectedValues": "not-array" }
    ])))
    .is_err());
    let too_many_vals: Vec<Value> = (0..=MAX_SELECTED_VALUES_PER_VARIABLE)
        .map(|i| json!(format!("v{i}")))
        .collect();
    assert!(validate_requested_variable_selections(Some(&json!([
        { "id": "a", "selectedValues": too_many_vals }
    ])))
    .is_err());
    assert!(validate_requested_variable_selections(Some(&json!([
        { "id": "a", "selectedValues": [123] }
    ])))
    .is_err());
    // Total selected values > MAX_TOTAL_SELECTED_VALUES
    let chunk: Vec<Value> = (0..MAX_SELECTED_VALUES_PER_VARIABLE)
        .map(|i| json!(format!("x{i}")))
        .collect();
    let multi_reqs: Vec<Value> = (0..=(MAX_TOTAL_SELECTED_VALUES
        / MAX_SELECTED_VALUES_PER_VARIABLE))
        .map(|i| json!({ "id": format!("v{i}"), "selectedValues": chunk }))
        .collect();
    assert!(validate_requested_variable_selections(Some(&Value::Array(multi_reqs))).is_err());

    // resolve_variable_selections malformed drawn cases
    let bad_id = [json!({ "id": "", "type": TELEMETRY_ATTRIBUTE_VARIABLE })
        .as_object()
        .cloned()
        .unwrap_or_default()];
    assert!(resolve_variable_selections(&bad_id, None).is_err());
    let dup_drawn = [
        json!({ "id": "d1", "type": TELEMETRY_ATTRIBUTE_VARIABLE })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        json!({ "id": "d1", "type": PROJECT_LABEL_VARIABLE })
            .as_object()
            .cloned()
            .unwrap_or_default(),
    ];
    assert!(resolve_variable_selections(&dup_drawn, None).is_err());
    let bad_multi = [
        json!({ "id": "d2", "type": TELEMETRY_ATTRIBUTE_VARIABLE, "isMultiSelect": "yes" })
            .as_object()
            .cloned()
            .unwrap_or_default(),
    ];
    assert!(resolve_variable_selections(&bad_multi, None).is_err());
    let bad_default = [
        json!({ "id": "d3", "type": TELEMETRY_ATTRIBUTE_VARIABLE, "defaultValue": 99 })
            .as_object()
            .cloned()
            .unwrap_or_default(),
    ];
    assert!(resolve_variable_selections(&bad_default, None).is_err());
    let bad_attr = [
        json!({ "id": "d4", "type": TELEMETRY_ATTRIBUTE_VARIABLE, "attributeKey": 99 })
            .as_object()
            .cloned()
            .unwrap_or_default(),
    ];
    assert!(resolve_variable_selections(&bad_attr, None).is_err());

    // label_variable_options & check_label_groups & label_filter
    let l1 = Uuid::new_v4().to_string();
    let l2 = Uuid::new_v4().to_string();
    let mut lv = ListVariable {
        id: "lbl".to_string(),
        name: "Labels".to_string(),
        variable_type: PROJECT_LABEL_VARIABLE,
        is_multi_select: true,
        default_value: None,
        selected_value: None,
        selected_values: Some(vec![l1.clone()]),
        label_options: Some(Vec::new()),
        attribute_key: None,
        resource_scope: None,
    };
    assert!(label_variable_options(&lv).is_err());
    lv.label_options = Some(vec![json!({ "value": "not-uuid", "label": "Bad" })]);
    assert!(label_variable_options(&lv).is_err());
    lv.label_options = Some(vec![
        json!({ "value": l1, "label": "One" }),
        json!({ "value": l1, "label": "Dup" }),
    ]);
    assert!(label_variable_options(&lv).is_err());
    lv.label_options = Some(vec![
        json!({ "value": l1, "label": "One" }),
        json!({ "value": l2, "label": "Two" }),
    ]);
    assert_eq!(label_variable_options(&lv)?.len(), 2);

    assert!(check_label_groups(&[]).is_err());
    assert!(check_label_groups(&vec![vec!["a".to_string()]; 33]).is_err());
    assert!(check_label_groups(&[vec!["a".to_string(); 1001]]).is_err());
    assert!(check_label_groups(&[vec![String::new()]]).is_err());
    assert!(check_label_groups(&vec![vec!["a".to_string(); 500]; 21]).is_err());

    assert!(label_filter(None, Some("missing".to_string()), &[lv.clone()]).is_err());
    assert_eq!(
        label_filter(None, Some("lbl".to_string()), &[lv.clone()])?,
        Some(LabelFilter::AnyOf(vec![l1.clone()]))
    );
    assert_eq!(
        label_filter(
            Some(vec![l2.clone()]),
            Some("lbl".to_string()),
            &[lv.clone()]
        )?,
        Some(LabelFilter::AnyOfEachGroup(vec![
            vec![l2.clone()],
            vec![l1.clone()]
        ]))
    );
    lv.selected_values = Some(vec![Uuid::new_v4().to_string()]);
    assert!(label_filter(None, Some("lbl".to_string()), &[lv.clone()]).is_err());
    lv.selected_values = None;
    assert_eq!(
        label_filter(Some(vec![l2.clone()]), Some("lbl".to_string()), &[lv])?,
        Some(LabelFilter::AnyOf(vec![l2]))
    );

    // apply_variables_to_columns (All removes, Multi includes, Scalar string)
    let mut q = Map::new();
    q.insert("severity".to_string(), json!("old"));
    let vars = vec![
        ListVariable {
            id: "t1".to_string(),
            name: "s".to_string(),
            variable_type: TELEMETRY_ATTRIBUTE_VARIABLE,
            is_multi_select: false,
            default_value: None,
            selected_value: None,
            selected_values: None,
            label_options: None,
            attribute_key: Some("sev".to_string()),
            resource_scope: None,
        },
        ListVariable {
            id: "t2".to_string(),
            name: "m".to_string(),
            variable_type: TELEMETRY_ATTRIBUTE_VARIABLE,
            is_multi_select: true,
            default_value: None,
            selected_value: None,
            selected_values: Some(vec!["api".to_string(), "web".to_string()]),
            label_options: None,
            attribute_key: Some("svc".to_string()),
            resource_scope: None,
        },
        ListVariable {
            id: "t3".to_string(),
            name: "k".to_string(),
            variable_type: TELEMETRY_ATTRIBUTE_VARIABLE,
            is_multi_select: false,
            default_value: Some("prod".to_string()),
            selected_value: None,
            selected_values: None,
            label_options: None,
            attribute_key: Some("env".to_string()),
            resource_scope: None,
        },
    ];
    apply_variables_to_columns(
        &mut q,
        &vars,
        &[
            ("sev", "severity"),
            ("svc", "service"),
            ("env", "environment"),
        ],
    );
    assert!(!q.contains_key("severity"));
    assert!(q.contains_key("service"));
    assert_eq!(q["environment"], json!("prod"));

    // refused_value truncation (>80 UTF-16 units) & SLO multi-select error
    let long_text = "a".repeat(90);
    let truncated = refused_value(&long_text);
    assert!(truncated.ends_with('…'));
    let multi_vars = drawn(json!([{
        "id": "slo_multi",
        "type": "Telemetry Attribute",
        "attributeKey": "sloName",
        "isMultiSelect": true
    }]));
    let follows_multi = widget(
        "Slo",
        json!({ "serviceLevelObjectiveVariableId": "slo_multi" }),
    );
    assert_eq!(
        message(build_policy(
            &follows_multi,
            &multi_vars,
            Some(&json!([{ "id": "slo_multi", "selectedValues": ["A", "B"] }])),
            None,
            None
        )),
        SLO_WIDGET_MULTIPLE_SELECTION
    );
    let one_multi = build_policy(
        &follows_multi,
        &multi_vars,
        Some(&json!([{ "id": "slo_multi", "selectedValues": ["Checkout"] }])),
        None,
        None,
    )?;
    assert_eq!(one_multi.query["name"], json!("Checkout"));
    Ok(())
}

#[tokio::test]
async fn query_helpers_sort_sql_error_mapping_and_live_telemetry_list() -> TestResult {
    // Error mappings & TelemetryStore Debug (must never leak encryption_secret)
    assert!(matches!(
        read_error(DbError::BadData("bad id".to_string())),
        PlatformError::BadData(_)
    ));
    assert!(matches!(
        read_error(DbError::Database("pg down".to_string())),
        PlatformError::ServiceUnavailable { .. }
    ));
    assert!(matches!(
        sqlx_error(sqlx::Error::RowNotFound),
        PlatformError::ServiceUnavailable { .. }
    ));
    assert!(pg_table("NoSuchTable").is_err());
    assert!(matches!(
        telemetry_error(ClickHouseError::BadQuery("syntax".to_string())),
        PlatformError::BadData(_)
    ));
    assert!(matches!(
        telemetry_error(ClickHouseError::Timeout("timeout".to_string())),
        PlatformError::ServiceUnavailable { .. }
    ));

    let store_no_ch = TelemetryStore {
        client: None,
        pg_pool: None,
        encryption_secret: "super-secret-value-must-not-print",
    };
    let dbg = format!("{store_no_ch:?}");
    assert!(!dbg.contains("super-secret-value-must-not-print"));
    assert!(dbg.contains("has_client: false"));

    // sort_term_sql direct + many-to-one relation + error paths
    let incident_tbl = pg_table("Incident")?;
    let direct_sql = sort_term_sql(
        incident_tbl,
        &term("createdAt", SortOrder::Descending, true),
    )?;
    assert!(direct_sql.contains("DESC NULLS LAST"));
    let direct_asc = sort_term_sql(
        incident_tbl,
        &term("createdAt", SortOrder::Ascending, false),
    )?;
    assert!(direct_asc.contains("ASC"));
    let rel_sql = sort_term_sql(
        incident_tbl,
        &term("currentIncidentState.order", SortOrder::Descending, false),
    )?;
    assert!(rel_sql.contains("IncidentState"));
    assert!(sort_term_sql(
        incident_tbl,
        &term("noSuchCol", SortOrder::Ascending, false)
    )
    .is_err());
    assert!(sort_term_sql(
        incident_tbl,
        &term("noSuchRel.order", SortOrder::Ascending, false)
    )
    .is_err());

    // keep_to_states with existing named filter (string + non-string)
    let mut kq = Map::new();
    kq.insert(
        "currentIncidentStateId".to_string(),
        json!({ "_type": "Includes", "value": ["S1", 2] }),
    );
    keep_to_states(
        &mut kq,
        "currentIncidentStateId",
        &["s1".to_string(), "s3".to_string()],
    );
    assert_eq!(kq["currentIncidentStateId"]["value"], json!(["s1"]));

    // read_telemetry_list error paths (no client)
    let empty_policy = ResourceListPolicy {
        component_type: "LogList".to_string(),
        resource_type: "log",
        query: Map::new(),
        select: Map::new(),
        sort: Vec::new(),
        limit: 5,
        resolved_state_filter: None,
        slo_target: None,
        sort_choice: None,
    };
    assert!(read_telemetry_list(
        store_no_ch,
        "LogItem",
        &Uuid::new_v4().to_string(),
        &[],
        &empty_policy
    )
    .await
    .is_err());

    // Live PG: resolved_state_ids (unknown table + real IncidentState rows) & bind_sqlx_params (all variants)
    if let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
        let svc = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        assert!(resolved_state_ids(
            &svc,
            "NoSuchStateTable",
            &Uuid::new_v4().to_string(),
            ResolvedStateFilter::Unresolved
        )
        .await
        .is_err());

        // Exercise bind_sqlx_params with every SqlParam variant against live PostgreSQL
        let params = vec![
            SqlParam::Text("hi".to_string()),
            SqlParam::Uuid(Uuid::new_v4()),
            SqlParam::Bool(true),
            SqlParam::I64(7),
            SqlParam::F64(1.5),
            SqlParam::Json(json!({"a": 1})),
            SqlParam::Bytes(vec![1, 2]),
            SqlParam::Timestamp(chrono::Utc::now()),
            SqlParam::TextArray(vec!["x".to_string()]),
            SqlParam::UuidArray(vec![Uuid::new_v4()]),
            SqlParam::Null,
            SqlParam::NullI64,
        ];
        let sql = "SELECT $1::text, $2::uuid, $3::bool, $4::bigint, $5::float8, $6::jsonb, $7::bytea, $8::timestamptz, $9::text[], $10::uuid[], $11::text, $12::bigint";
        let bound_rows = ou_db_pg::bind_sqlx_params(sqlx::query(sql), &params)
            .fetch_all(&pool)
            .await?;
        assert_eq!(bound_rows.len(), 1);
    }

    // Live ClickHouse: read_telemetry_list unknown table + real LogItemV3 read
    if let Some((_ch_db, ch_client)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["LogItemV3"]).await?
    {
        let ch_store = TelemetryStore {
            client: Some(&ch_client),
            pg_pool: None,
            encryption_secret: "test-secret",
        };
        assert!(read_telemetry_list(
            ch_store,
            "UnknownTelemetryTable",
            &Uuid::new_v4().to_string(),
            &[],
            &empty_policy
        )
        .await
        .is_err());

        let proj = Uuid::new_v4().to_string();
        let svc_id = Uuid::new_v4().to_string();
        let now_dt = chrono::Utc::now();
        let ts_dt64 = now_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let ts_sec = now_dt.format("%Y-%m-%d %H:%M:%S").to_string();
        let ret_sec = (now_dt + chrono::Duration::days(15))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let ndjson = format!(
            "{}\n",
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": ts_sec,
                "projectId": proj,
                "primaryEntityId": svc_id,
                "primaryEntityType": "Service",
                "time": ts_dt64,
                "timeUnixNano": u64::try_from(now_dt.timestamp_nanos_opt().unwrap_or(0).max(0)).unwrap_or(0),
                "severityText": "ERROR",
                "severityNumber": 17,
                "body": "checkout failed",
                "traceId": "",
                "spanId": "",
                "attributes": {},
                "attributeKeys": [],
                "retentionDate": ret_sec
            })
        );
        ch_client
            .insert_json_each_row_bytes("LogItemV3", ndjson.as_bytes())
            .await?;

        let mut select = Map::new();
        select.insert("body".to_string(), json!(true));
        select.insert("severityText".to_string(), json!(true));
        let log_policy = ResourceListPolicy {
            component_type: "LogList".to_string(),
            resource_type: "log",
            query: Map::new(),
            select,
            sort: vec![term("time", SortOrder::Descending, false)],
            limit: 5,
            resolved_state_filter: None,
            slo_target: None,
            sort_choice: None,
        };
        let step = ReadStep {
            query: Map::new(),
            sort: vec![term("time", SortOrder::Ascending, false)],
        };
        let logs = read_telemetry_list(ch_store, "LogItemV3", &proj, &[step], &log_policy).await?;
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0]["body"], json!("checkout failed"));
    }

    Ok(())
}
