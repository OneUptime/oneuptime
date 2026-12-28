//! The filters of a monitor on attributes, end to end: each operator that the Dashboard offers
//! takes the rows that it takes on the Logs, Traces and Metrics pages.

use crate::anomalies::Project;
use chrono::Duration as ChronoDuration;
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

/// The rows a filter is tried on: what a test calls each of them, and its attributes.
fn rows() -> [(&'static str, Value); 12] {
    [
        ("gold", json!({ "tier": "gold" })),
        ("Gold", json!({ "tier": "Gold" })),
        // What a row says itself comes before what its resource says.
        (
            "silver",
            json!({ "tier": "silver", "resource.tier": "bronze" }),
        ),
        ("blank", json!({ "tier": "" })),
        ("without", json!({})),
        ("100%", json!({ "tier": "100%" })),
        ("12", json!({ "tier": "12" })),
        ("7.5", json!({ "tier": "7.5" })),
        ("Tier", json!({ "Tier": "gold" })),
        ("a_b", json!({ "tier": "a_b" })),
        ("it's", json!({ "tier": "it's" })),
        ("resource", json!({ "resource.tier": "bronze" })),
    ]
}

/// How often each row is written: every one twice as often as the one before it, so that their
/// number says which of them were counted.
fn often(place: usize) -> usize {
    1 << place
}

fn all_but(names: &[&'static str]) -> Vec<&'static str> {
    let all = rows().into_iter().map(|(name, _)| name);
    all.filter(|name| !names.contains(name)).collect()
}

/// The rows a number of them stands for.
fn counted(number: u64) -> Vec<&'static str> {
    let places = rows().into_iter().enumerate();
    places
        .filter(|(place, _)| number & often(*place) as u64 != 0)
        .map(|(_, (name, _))| name)
        .collect()
}

/// The data of a project a minute and a half before now, all of it of one service.
async fn write_rows(project: &Project) -> Result<Uuid, TestError> {
    let service = Uuid::new_v4();
    let at = project.now - ChronoDuration::seconds(90);
    let (mut logs, mut spans, mut profiles, mut points) = (vec![], vec![], vec![], vec![]);
    let mut events = vec![];
    for (place, (_, attributes)) in rows().into_iter().enumerate() {
        let log = json!({ "body": "b", "severityText": "Error", "attributes": attributes });
        let span = json!({
            "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "traceId": "t", "spanId": "s", "name": "n", "statusCode": 1, "attributes": attributes,
        });
        let profile = json!({ "profileId": "p", "profileType": "cpu", "attributes": attributes });
        let event = json!({ "message": "signed in", "attributes": attributes });
        for _ in 0..often(place) {
            logs.push(project.row(service, "time", at, log.clone()));
            spans.push(project.row(service, "startTime", at, span.clone()));
            profiles.push(project.row(service, "startTime", at, profile.clone()));
            events.push(project.row(service, "time", at, event.clone()));
        }
        let point = json!({
            "name": "requests", "metricPointType": "Gauge", "value": often(place),
            "attributes": attributes,
        });
        points.push(project.row(service, "time", at, point));
    }
    project.insert("LogItemV3", &logs).await?;
    project.insert("SpanItemV3", &spans).await?;
    project.insert("ProfileItemV3", &profiles).await?;
    project.insert("SecurityEventItemV1", &events).await?;
    project.insert("MetricItemV3", &points).await?;
    Ok(service)
}

/// Every filter of a monitor but "is" matched nothing: a log monitor on `environment is not test`
/// counted no logs, and never alerted. The rows are those Node's query takes for the same step.
#[tokio::test]
async fn each_operator_of_a_filter_takes_the_rows_that_the_logs_page_shows() -> Result<(), TestError>
{
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = write_rows(&project).await?;
    let is = |operator: &str, value: Value| json!({ "_type": operator, "value": value });
    let gold = ["gold", "Gold", "Tier"];
    let with_a_value = all_but(&["blank", "without", "Tier"]);
    for (filter, expected) in [
        (json!("gold"), vec!["gold"]),
        (json!(12), vec!["12"]),
        (json!("it's"), vec!["it's"]),
        (json!(""), vec!["blank", "without", "Tier"]),
        (json!(["gold", "silver"]), vec![]),
        (is("EqualTo", json!("gold")), vec!["gold"]),
        (is("NotEqual", json!("gold")), all_but(&["gold"])),
        (
            is("Includes", json!(["gold", "silver"])),
            vec!["gold", "silver"],
        ),
        (is("Includes", json!([])), all_but(&[])),
        (
            is("IncludesNone", json!(["gold", "silver"])),
            all_but(&["gold", "silver"]),
        ),
        (is("Search", json!("OL")), gold.to_vec()),
        (is("Search", json!("0%")), vec!["100%"]),
        (is("Search", json!("")), all_but(&["without"])),
        (is("NotContains", json!("ol")), all_but(&gold)),
        (is("StartsWith", json!("go")), gold.to_vec()),
        (is("EndsWith", json!("LD")), gold.to_vec()),
        (is("EndsWith", json!("_b")), vec!["a_b"]),
        (
            is("Wildcard", json!(["g*d", "?.5"])),
            vec!["gold", "Gold", "7.5", "Tier"],
        ),
        (is("Wildcard", json!([])), all_but(&[])),
        (
            is("NotWildcard", json!(["g*", "1*"])),
            vec![
                "silver", "blank", "without", "7.5", "a_b", "it's", "resource",
            ],
        ),
        (is("GreaterThan", json!(7.5)), vec!["12"]),
        (is("GreaterThanOrEqual", json!(7.5)), vec!["12", "7.5"]),
        (is("LessThan", json!(12)), vec!["7.5"]),
        (is("LessThanOrEqual", json!("12")), vec!["12", "7.5"]),
        (is("GreaterThan", json!("many")), vec![]),
        (is("IsNull", Value::Null), vec!["blank", "without", "Tier"]),
        (is("NotNull", Value::Null), with_a_value.clone()),
        // What a row does not say itself, its resource says.
        (json!("bronze"), vec!["resource"]),
        (
            is("Includes", json!(["bronze", "gold"])),
            vec!["gold", "resource"],
        ),
        (is("NotEqual", json!("bronze")), all_but(&["resource"])),
        (is("Search", json!("RONZ")), vec!["resource"]),
        // Several filters on one attribute: all of them apply.
        (
            json!([is("StartsWith", json!("g")), is("NotEqual", json!("gold"))]),
            vec!["Gold", "Tier"],
        ),
    ] {
        let step = json!({
            "telemetryServiceIds": [service.to_string()],
            "lastXSecondsOfLogs": 300,
            "attributes": { "tier": filter },
        });
        let any = json!({ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 });
        let monitor = project
            .monitor(monitor_type::LOGS, ("logMonitor", step), any)
            .await?;
        let opened = project.incidents_opened(monitor, project.now).await?;
        let check = project.log_of_check(monitor, project.now).await?;
        let logs = check["logCount"].as_u64().ok_or("no number of logs")?;
        assert_eq!(counted(logs), expected, "{filter}");
        assert_eq!(opened, usize::from(!expected.is_empty()), "{filter}");
    }
    Ok(())
}

/// The other monitors that filter by attributes read their filters as the Logs monitors do.
#[tokio::test]
async fn every_kind_of_telemetry_is_filtered_as_logs_are() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = write_rows(&project).await?;
    for (filter, expected) in [
        (
            json!({ "_type": "NotEqual", "value": "gold" }),
            all_but(&["gold"]),
        ),
        (
            json!([
                { "_type": "GreaterThan", "value": 5 },
                { "_type": "NotWildcard", "value": ["1*"] },
            ]),
            vec!["7.5"],
        ),
        (json!("bronze"), vec!["resource"]),
    ] {
        let attributes = json!({ "tier": filter });
        let of_service = json!([service.to_string()]);
        for (monitor_type, step, check_on, number) in [
            (
                monitor_type::TRACES,
                (
                    "traceMonitor",
                    json!({
                        "telemetryServiceIds": of_service, "lastXSecondsOfSpans": 300,
                        "attributes": attributes,
                    }),
                ),
                "Span Count",
                "/spanCount",
            ),
            (
                monitor_type::PROFILES,
                (
                    "profileMonitor",
                    json!({
                        "telemetryServiceIds": of_service, "lastXSecondsOfProfiles": 300,
                        "attributes": attributes,
                    }),
                ),
                "Profile Count",
                "/profileCount",
            ),
            (
                monitor_type::SECURITY_EVENTS,
                (
                    "securityEventsMonitor",
                    json!({
                        "telemetryServiceIds": of_service, "lastXSecondsOfEvents": 300,
                        "attributes": attributes,
                    }),
                ),
                "Security Event Count",
                "/securityEventCount",
            ),
            (
                monitor_type::METRICS,
                (
                    "metricMonitor",
                    json!({
                        "rollingTime": "Past 5 Minutes",
                        "telemetryServiceIds": of_service,
                        "metricViewConfig": { "queryConfigs": [{
                            "metricAliasData": { "metricVariable": "a" },
                            "metricQueryData": { "filterData": {
                                "metricName": "requests", "aggegationType": "Sum",
                                "attributes": attributes,
                            } },
                        }] },
                    }),
                ),
                "Metric Value",
                "/metricResult/0/data/0/value",
            ),
        ] {
            let any = json!({
                "checkOn": check_on, "filterType": "Greater Than", "value": 0,
                "metricMonitorOptions": { "metricAlias": "a" },
            });
            let monitor = project.monitor(monitor_type, step, any).await?;
            let opened = project.incidents_opened(monitor, project.now).await?;
            let check = project.log_of_check(monitor, project.now).await?;
            let number = check.pointer(number).and_then(Value::as_f64);
            let number = number.ok_or(format!("{monitor_type}: {check}"))?;
            assert_eq!(counted(number as u64), expected, "{monitor_type}: {filter}");
            assert_eq!(opened, 1, "{monitor_type}: {filter}");
        }
    }
    Ok(())
}

/// "status 500 " was looked for without its last space, so a log of "status 5001" counted too.
#[tokio::test]
async fn a_text_is_looked_for_with_the_spaces_around_it() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let at = project.now - ChronoDuration::seconds(90);
    let texts = ["status 500 in 2 s", "status 5001"];
    let logs = texts.map(|text| {
        let log = json!({ "body": text, "severityText": "Error" });
        project.row(service, "time", at, log)
    });
    let spans = texts.map(|text| {
        let span = json!({
            "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "traceId": "t", "spanId": "s", "name": text, "statusCode": 1,
        });
        project.row(service, "startTime", at, span)
    });
    project.insert("LogItemV3", &logs).await?;
    project.insert("SpanItemV3", &spans).await?;
    for (monitor_type, step, check_on, number) in [
        (
            monitor_type::LOGS,
            (
                "logMonitor",
                json!({ "lastXSecondsOfLogs": 300, "body": "STATUS 500 " }),
            ),
            "Log Count",
            "logCount",
        ),
        (
            monitor_type::TRACES,
            (
                "traceMonitor",
                json!({ "lastXSecondsOfSpans": 300, "spanName": "status 500 " }),
            ),
            "Span Count",
            "spanCount",
        ),
    ] {
        let any = json!({ "checkOn": check_on, "filterType": "Greater Than", "value": 0 });
        let monitor = project.monitor(monitor_type, step, any).await?;
        project.judge(monitor, project.now).await?;
        let check = project.log_of_check(monitor, project.now).await?;
        assert_eq!(check[number], 1, "{monitor_type}");
    }
    Ok(())
}

/// A monitor that is set up with something that cannot be read is not checked. It saw nothing,
/// which looked as if all was well.
#[tokio::test]
async fn a_monitor_that_cannot_be_checked_says_why_in_its_log() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let attributes = json!({ "tier": { "_type": "NotEquals", "value": "gold" } });
    let query = json!({
        "metricAliasData": { "metricVariable": "a" },
        "metricQueryData": { "filterData": { "metricName": "m", "attributes": attributes } },
    });
    let of_queries = json!({ "metricViewConfig": { "queryConfigs": [query] } });
    let promql = json!({ "queryLanguage": "PromQL", "promQLQuery": "sum(rate(requests[5m])" });
    let filtered = json!({ "attributes": attributes });
    let no_operator = "\"tier\" has an operator that does not exist: \"NotEquals\"";
    for (monitor_type, key, step, check_on, why) in [
        (
            monitor_type::LOGS,
            "logMonitor",
            filtered.clone(),
            "Log Count",
            no_operator,
        ),
        (
            monitor_type::TRACES,
            "traceMonitor",
            filtered.clone(),
            "Span Count",
            no_operator,
        ),
        (
            monitor_type::SECURITY_EVENTS,
            "securityEventsMonitor",
            filtered,
            "Security Event Count",
            no_operator,
        ),
        (
            monitor_type::METRICS,
            "metricMonitor",
            of_queries,
            "Metric Value",
            no_operator,
        ),
        (
            monitor_type::METRICS,
            "metricMonitor",
            promql,
            "Metric Value",
            "The PromQL expression does not parse: ",
        ),
        // Its type was changed by a request to the API that sent no new settings.
        (
            monitor_type::KUBERNETES,
            "hostMonitor",
            json!({}),
            "Metric Value",
            "has no settings that say what it checks",
        ),
    ] {
        let none = json!({
            "checkOn": check_on, "filterType": "Equal To", "value": 0,
            "metricMonitorOptions": { "metricAlias": "a", "onNoDataPolicy": "Trigger" },
        });
        let monitor = project.monitor(monitor_type, (key, step), none).await?;
        assert_eq!(project.incidents_opened(monitor, project.now).await?, 0);
        let said = project.events_of_check(monitor, project.now).await?;
        assert_eq!(said.len(), 1, "{monitor_type}: {said:?}");
        assert_eq!(said[0]["type"], "not-evaluated", "{monitor_type}");
        let message = said[0]["message"].as_str().unwrap_or_default();
        assert!(message.contains(why), "{monitor_type}: {message}");
    }
    Ok(())
}

/// A row of "Resolved by Attributes" that was left blank took every later log of a group for the
/// one that resolves it, so that the errors before it opened no incident.
#[tokio::test]
async fn a_blank_row_of_resolved_by_attributes_resolves_no_group() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let log = |seconds_ago: i64, severity: &str, state: &str| {
        let at = project.now - ChronoDuration::seconds(seconds_ago);
        let attributes = json!({ "interface": "eth0", "state": state });
        let log = json!({ "body": "link", "severityText": severity, "attributes": attributes });
        project.row(service, "time", at, log)
    };
    let logs = [log(120, "Error", "down"), log(60, "Information", "up")];
    project.insert("LogItemV3", &logs).await?;
    for (resolved_by, incidents) in [
        (json!({}), 1),
        (json!({ "": "" }), 1),
        (json!({ "state": " " }), 1),
        (json!({ "": "", "state": " up " }), 0),
        (json!({ "state": "repaired" }), 1),
    ] {
        let step = json!({
            "telemetryServiceIds": [service.to_string()],
            "lastXSecondsOfLogs": 300,
            "severityTexts": ["Error"],
            "groupByAttributes": ["interface"],
            "resolvedByAttributes": resolved_by,
        });
        let any = json!({ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 });
        let opened = project
            .incidents_of(monitor_type::LOGS, ("logMonitor", step), any)
            .await?;
        assert_eq!(opened, incidents, "{resolved_by}");
    }
    Ok(())
}

/// Issue #21670: a Ceph, Kubernetes, Host or Metrics monitor whose settings name neither a query
/// nor a formula nor a PromQL expression is refused as NotJudged rather than evaluated with no
/// data points (which would falsely trigger `onNoDataPolicy: Trigger`).
#[tokio::test]
async fn a_metric_monitor_without_queries_is_not_evaluated() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let on_no_data_trigger = json!({
        "checkOn": "Metric Value",
        "filterType": "Greater Than",
        "value": 90,
        "metricMonitorOptions": { "metricAlias": "a", "onNoDataPolicy": "Trigger" },
    });
    for (mtype, key, step) in [
        (
            monitor_type::CEPH,
            "cephMonitor",
            json!({ "clusterIdentifier": "ceph-prod" }),
        ),
        (
            monitor_type::KUBERNETES,
            "kubernetesMonitor",
            json!({ "clusterIdentifier": "k8s-prod" }),
        ),
        (monitor_type::HOST, "hostMonitor", json!({})),
        (monitor_type::METRICS, "metricMonitor", json!({})),
        (
            monitor_type::METRICS,
            "metricMonitor",
            json!({ "metricViewConfig": { "queryConfigs": [], "formulaConfigs": [] } }),
        ),
        (
            monitor_type::METRICS,
            "metricMonitor",
            json!({
                "metricViewConfig": {
                    "queryConfigs": [{ "metricAliasData": { "metricVariable": "a" }, "metricQueryData": { "filterData": {} } }],
                    "formulaConfigs": [],
                }
            }),
        ),
    ] {
        let monitor = project
            .monitor(mtype, (key, step.clone()), on_no_data_trigger.clone())
            .await?;
        assert_eq!(
            project.incidents_opened(monitor, project.now).await?,
            0,
            "{mtype} {step}"
        );
        let events = project.events_of_check(monitor, project.now).await?;
        assert_eq!(events.len(), 1, "{mtype} {step}: {events:?}");
        assert_eq!(events[0]["type"], "not-evaluated", "{mtype} {step}");
        let message = events[0]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("has no settings that say what it checks"),
            "{mtype} {step}: {message}"
        );
    }

    // A step that DOES name a query (or a formula) is still evaluated normally.
    let with_query = json!({
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": { "filterData": { "metricName": "cpu.usage" } },
            }],
            "formulaConfigs": [],
        }
    });
    let mon_q = project
        .monitor(
            monitor_type::METRICS,
            ("metricMonitor", with_query),
            on_no_data_trigger.clone(),
        )
        .await?;
    let _ = project.incidents_opened(mon_q, project.now).await?;
    let events_q = project.events_of_check(mon_q, project.now).await?;
    assert!(
        events_q.iter().all(|e| e["type"] != "not-evaluated"),
        "step with a query should be evaluated: {events_q:?}"
    );

    let with_formula = json!({
        "metricViewConfig": {
            "queryConfigs": [],
            "formulaConfigs": [{
                "metricAliasData": { "metricVariable": "f" },
                "metricFormulaData": { "metricFormula": "1 + 1" },
            }],
        }
    });
    let mon_f = project
        .monitor(
            monitor_type::METRICS,
            ("metricMonitor", with_formula),
            on_no_data_trigger,
        )
        .await?;
    let _ = project.incidents_opened(mon_f, project.now).await?;
    let events_f = project.events_of_check(mon_f, project.now).await?;
    assert!(
        events_f.iter().all(|e| e["type"] != "not-evaluated"),
        "step with a formula should be evaluated: {events_f:?}"
    );
    Ok(())
}
