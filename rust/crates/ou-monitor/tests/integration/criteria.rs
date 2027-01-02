//! A probe's check judged against a step's criteria, pinned to what Node's
//! `MonitorCriteriaEvaluator` answers: `tests/fixtures/node_criteria_verdicts.json`
//! holds, for each monitor type's default criteria and some written ones,
//! what Node's own code gave (run with ts-node) for a set of checks: the
//! filters met (`isMonitorInstanceCriteriaFiltersMet`) and the root cause
//! (`processMonitorStep` on a step holding that criteria alone).

use crate::coverage_history_infra_formula::TestClickHouse;
use crate::judged::judge_step;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Timelike, Utc};
use ou_monitor::criteria::{
    convert_to_number, format_milliseconds, js_number, judge_certificate_filter, judge_filter,
    judge_step_async, AsyncJudgeContext, JudgedMonitor, NotJudged, StepVerdict,
    REQUEST_MONITOR_TYPES, SSL_CERTIFICATE,
};
use ou_monitor::history::{
    match_history_filter_key, ClickHouseMonitorSeriesReader, CriteriaInEffect, HourBaseline,
    InterfaceHistoryQuery, MonitorSeriesReader, MonitorStepSeriesScope, SeriesSample,
    WindowAggregate,
};
use ou_monitor::monitor_metrics::{
    extract_monitor_metric_points, names as metric_names, MonitorMetricPoint,
};
use ou_monitor::probe_agreement::{
    check_probe_agreement, criteria_hash_of_step, AssignedProbeRow, CompactProbeVerdict,
    InMemoryProbeVerdictStore, ProbeAgreementInput, ProbeVerdictStore,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const NODE_VERDICTS: &str = include_str!("../fixtures/node_criteria_verdicts.json");
const NODE_MONITORS: &str = include_str!("../fixtures/node_claimed_monitors.json");

/// When Node judged the fixture's checks (a certificate's days to expiry are
/// counted from then).
fn node_ran_at() -> Result<DateTime<Utc>, Box<dyn Error>> {
    Ok(Utc
        .with_ymd_and_hms(2026, 12, 13, 13, 55, 0)
        .single()
        .ok_or("a time")?)
}

/// The stored step of a monitor type's default monitor in the claim fixture.
fn default_step(monitor_type: &str) -> Result<Map<String, Value>, Box<dyn Error>> {
    let monitors: Vec<Value> = serde_json::from_str(NODE_MONITORS)?;
    let case = monitors
        .iter()
        .find(|case| {
            case["row"]["monitorType"] == monitor_type
                && case["name"]
                    .as_str()
                    .is_some_and(|name| name.ends_with("-default"))
        })
        .ok_or("a default monitor of the type")?;
    let step = case["row"]["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"]
        .as_object()
        .ok_or("a step")?;
    Ok(step.clone())
}

#[tokio::test]
async fn judges_checks_as_node_does() -> TestResult {
    let cases: Vec<Value> = serde_json::from_str(NODE_VERDICTS)?;
    let mut judged = 0;
    for case in &cases {
        let monitor_type = case["monitorType"].as_str().ok_or("a type")?;
        if !REQUEST_MONITOR_TYPES.contains(&monitor_type) && monitor_type != SSL_CERTIFICATE {
            continue;
        }
        let monitor = JudgedMonitor {
            monitor_type,
            now: node_ran_at()?,
        };
        let response = &case["probeResponse"];
        let label = format!(
            "{monitor_type} / {} / {}",
            case["response"], case["criteria"]
        );

        // The criteria alone in the monitor's step.
        let mut step = default_step(monitor_type)?;
        step.insert(
            "monitorCriteria".to_string(),
            json!({"_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [case["criteriaInstance"].clone()]
            }}),
        );
        let (verdict, summary) = judge_step(monitor, &step, response).await?;
        let told = summary.criteria_results.first().filter(|told| told.met);
        let met = told.map(|told| told.message.as_str());
        if label == r#"Website / "online302" / "bodyLacksOk""# {
            // Node judged no page that answers with nothing. OneUptime does.
            assert_eq!(met, Some("Response body does not contain ok."), "{label}");
            judged += 1;
            continue;
        }
        assert_eq!(met, case["filtersMet"].as_str(), "{label}");
        let first = verdict.first_met.as_ref();
        assert_eq!(
            first.map(|met| met.root_cause.as_str()),
            case["rootCause"].as_str(),
            "{label}"
        );
        assert_eq!(
            first.map(|met| met.criteria_id.as_str()),
            case["criteriaMetId"].as_str(),
            "{label}"
        );
        judged += 1;
    }
    assert_eq!(judged, cases.len());
    Ok(())
}

#[tokio::test]
async fn the_first_criteria_met_decides_and_a_later_one_may_set_the_status() -> TestResult {
    let mut step = default_step("Website")?;
    let instance = |value: Value| json!({"_type": "MonitorCriteriaInstance", "value": value});
    step.insert(
        "monitorCriteria".to_string(),
        json!({"_type": "MonitorCriteria", "value": {"monitorCriteriaInstanceArray": [
            instance(json!({"id": "off", "isEnabled": false, "name": "Off",
                "filters": [{"checkOn": "Is Online", "filterType": "True"}]})),
            instance(json!({"id": "note", "name": "Note", "createIncidents": true,
                "filters": [{"checkOn": "Is Online", "filterType": "True"}]})),
            instance(json!({"id": "quiet", "name": "Quiet",
                "filters": [{"checkOn": "Is Online", "filterType": "True"}]})),
            instance(json!({"id": "status", "name": "Status", "changeMonitorStatus": true,
                "monitorStatusId": {"_type": "ObjectID", "value": "online"},
                "filters": [{"checkOn": "Is Online", "filterType": "True"}]})),
            instance(json!({"id": "later", "name": "Later", "changeMonitorStatus": true,
                "monitorStatusId": "degraded",
                "filters": [{"checkOn": "Is Online", "filterType": "True"}]})),
        ]}}),
    );
    let monitor = JudgedMonitor {
        monitor_type: "Website",
        now: Utc::now(),
    };
    let (verdict, _) = judge_step(monitor, &step, &json!({"isOnline": true})).await?;
    let ids =
        |met: Option<&ou_monitor::criteria::MetCriteria>| met.map(|met| met.criteria_id.clone());
    assert_eq!(ids(verdict.first_met.as_ref()), Some("note".to_string()));
    assert_eq!(ids(verdict.status_met.as_ref()), Some("status".to_string()));
    assert_eq!(verdict.met.len(), 1);

    // Nothing met: no verdict.
    let (verdict, _) = judge_step(monitor, &step, &json!({"isOnline": false})).await?;
    assert_eq!(verdict, Default::default());
    Ok(())
}

#[tokio::test]
async fn a_criteria_is_judged_in_its_active_hours() -> TestResult {
    let step = json!({"monitorCriteria": {"value": {"monitorCriteriaInstanceArray": [{"value": {
        "id": "mornings",
        "activeHoursTimezone": "UTC",
        "activeHours": {"days": [0], "from": "08:00", "to": "09:00"},
        "filters": [{"checkOn": "Is Online", "filterType": "True"}]
    }}]}}});
    let step = step.as_object().ok_or("a step")?;
    // A Monday (day 0), in its hours and after them.
    for (minutes, is_met) in [(30, true), (90, false)] {
        let eight = Utc.with_ymd_and_hms(2026, 12, 14, 8, 0, 0);
        let monitor = JudgedMonitor {
            monitor_type: "Website",
            now: eight.single().ok_or("a time")? + ChronoDuration::minutes(minutes),
        };
        let (verdict, _) = judge_step(monitor, step, &json!({"isOnline": true})).await?;
        assert_eq!(verdict.first_met.is_some(), is_met, "{minutes}");
    }
    Ok(())
}

#[tokio::test]
async fn a_monitor_nobody_checks_is_not_judged() -> TestResult {
    let step = json!({"monitorCriteria": {"value": {"monitorCriteriaInstanceArray": [{"value": {
        "filters": [{"checkOn": "Is Online", "filterType": "True"}]
    }}]}}});
    let monitor = JudgedMonitor {
        monitor_type: "Manual",
        now: Utc::now(),
    };
    let judged = judge_step(monitor, step.as_object().ok_or("a step")?, &json!({})).await;
    assert!(matches!(judged, Err(NotJudged(_))), "{judged:?}");
    Ok(())
}

#[test]
fn reads_values_as_node_reads_them() {
    assert_eq!(convert_to_number(Some(&json!(" 12px"))), Some(12.0));
    assert_eq!(convert_to_number(Some(&json!("-7"))), Some(-7.0));
    assert_eq!(convert_to_number(Some(&json!("+3"))), Some(3.0));
    assert_eq!(convert_to_number(Some(&json!("0x1F"))), Some(31.0));
    assert_eq!(convert_to_number(Some(&json!("ms"))), None);
    assert_eq!(convert_to_number(Some(&json!(true))), None);
    assert_eq!(convert_to_number(None), None);
    assert_eq!(js_number(1500.0), "1500");
    assert_eq!(js_number(0.25), "0.25");
    assert_eq!(format_milliseconds(3.0), "3.00 ms");
    assert_eq!(format_milliseconds(120.0), "120.0 ms");
    assert_eq!(format_milliseconds(1500.0), "1500 ms");
}

const NODE_CERTIFICATE_FILTERS: &str = include_str!("../fixtures/node_certificate_filters.json");

#[test]
fn judges_certificate_filters_as_node_does() -> TestResult {
    // Node's SSLMonitorCriteria on each filter, with its clock held at `node_ran_at`.
    let cases: Vec<Value> = serde_json::from_str(NODE_CERTIFICATE_FILTERS)?;
    for case in &cases {
        let filter = case["filter"].as_object().ok_or("a filter")?;
        let found = judge_certificate_filter(&case["probeResponse"], filter, node_ran_at()?)?;
        let found = found.map(|found| found.to_string());
        assert_eq!(
            found.as_deref(),
            case["found"].as_str(),
            "{} / {}",
            case["response"],
            case["filter"]
        );
    }

    // SSL revocation and post-quantum key exchange filters are now ported directly.
    let revoked = json!({
        "isOnline": true,
        "sslResponse": {
            "isValidCertificate": false,
            "revocationStatus": "Revoked",
            "revocationReason": "keyCompromise",
            "supportsPostQuantumKeyExchange": true,
            "postQuantumKeyExchangeGroup": "X25519MLKEM768"
        }
    });
    let invalid_filter = json!({"checkOn": "Is Not A Valid Certificate", "filterType": "True"});
    let invalid_finding = judge_certificate_filter(
        &revoked,
        invalid_filter.as_object().ok_or("a filter")?,
        node_ran_at()?,
    )?;
    assert_eq!(
        invalid_finding.map(|found| found.to_string()).as_deref(),
        Some("SSL certificate is not valid: the certificate has been revoked by its issuer (reason: keyCompromise).")
    );

    let revoked_filter = json!({"checkOn": "Is Revoked Certificate", "filterType": "True"});
    let revoked_finding = judge_certificate_filter(
        &revoked,
        revoked_filter.as_object().ok_or("a filter")?,
        node_ran_at()?,
    )?;
    assert_eq!(
        revoked_finding.map(|found| found.to_string()).as_deref(),
        Some("SSL certificate has been revoked by its issuer (reason: keyCompromise).")
    );

    let pqc_filter = json!({"checkOn": "Supports Post-Quantum Key Exchange", "filterType": "True"});
    let pqc_finding = judge_certificate_filter(
        &revoked,
        pqc_filter.as_object().ok_or("a filter")?,
        node_ran_at()?,
    )?;
    assert_eq!(
        pqc_finding.map(|found| found.to_string()).as_deref(),
        Some("Endpoint supports post-quantum hybrid TLS key exchange (X25519MLKEM768).")
    );

    // Sync judge_certificate_filter still leaves JavaScript Expression to async judge_step_async.
    let script = json!({"checkOn": "JavaScript Expression", "value": "true"});
    assert!(judge_certificate_filter(
        &revoked,
        script.as_object().ok_or("a filter")?,
        node_ran_at()?
    )
    .is_err());
    Ok(())
}

/// What is secret in an address is hidden in a root cause, and the names of its parameters stay,
/// so that people can tell which address was asked (#17274).
#[test]
fn an_address_in_a_root_cause_keeps_the_names_of_its_parameters() -> TestResult {
    use ou_monitor::criteria::request_context;
    for (address, shown) in [
        (
            "http://api.example.com/json?token=abc&key=def&page=2",
            r"http://api.example.com/json?token=\[REDACTED\]&key=\[REDACTED\]&page=2",
        ),
        (
            "https://user:pw@example.com/a?access_token=x#part",
            r"https://user:\[REDACTED\]@example.com/a?access_token=\[REDACTED\]#part",
        ),
        ("example.com", "example.com"),
    ] {
        let step = json!({"monitorDestination": {"_type": "URL", "value": address}});
        let step = step.as_object().ok_or("a step")?;
        let monitor = JudgedMonitor {
            monitor_type: "Website",
            now: Utc::now(),
        };
        let context = request_context(monitor, step, &json!({})).ok_or("a context")?;
        assert_eq!(
            context.as_str(),
            format!("**Request Details**\n- Destination: {shown}")
        );
    }
    Ok(())
}

#[test]
fn writes_request_details_as_node_does() -> TestResult {
    use ou_monitor::criteria::{render_root_cause, request_context, stored_id};
    let monitor = JudgedMonitor {
        monitor_type: "Website",
        now: Utc::now(),
    };
    let mut step = Map::new();
    step.insert(
        "monitorDestination".to_string(),
        json!({"_type": "URL", "value": null}),
    );
    let response = json!({
        "isOnline": false, "responseCode": 503, "responseTimeInMs": 12.5, "isTimeout": false,
        "totalAttempts": 3, "monitorDestinationPort": {"_type": "Port", "value": 8443},
        "requestFailedDetails": {"failedPhase": "TLS", "errorCode": "ECONNRESET",
            "errorDescription": "reset", "rawErrorMessage": "socket hang up"}
    });
    let context = request_context(monitor, &step, &response).ok_or("a context")?;
    assert_eq!(
        context.as_str(),
        "**Request Details**\n- Destination Port: 8443\n\n\n**Response Snapshot**\n- Response Status Code: 503\n- Response Time: 12.50 ms\n- Timed Out: No\n- Attempts: 3\n\n\n**Request Failed Details**\n- Failed Phase: TLS\n- Error Code: ECONNRESET\n- Error Description: reset\n- Raw Error Message: socket hang up"
    );
    assert!(request_context(monitor, &Map::new(), &json!({})).is_none());

    // A criteria with no name is written as Node writes `${undefined}`.
    let unnamed = render_root_cause(&Map::new(), "Is Online is true.", None, Some(""));
    assert!(unnamed.contains("**Criteria Name**: undefined\n"));
    let null_name = json!({"name": null});
    let null_name = render_root_cause(null_name.as_object().ok_or("a criteria")?, "x", None, None);
    assert!(null_name.contains("**Criteria Name**: null\n"));
    assert_eq!(stored_id(Some(&json!(5))), None);
    assert_eq!(
        stored_id(Some(&json!({"value": "id"}))),
        Some("id".to_string())
    );
    Ok(())
}

/// Whatever failed words it itself, and may have a token or somebody's address in it. A record goes
/// out in emails and chats: it tells the reason masked, as its evaluation details do.
#[tokio::test]
async fn a_record_tells_why_a_check_failed_without_credentials_and_addresses() -> TestResult {
    const ADDRESS: &str = "ann@example.com";
    const TOKEN: &str = "0f1e2d3c4b5a";
    let cause = format!("refused {ADDRESS} with token={TOKEN}");
    let cause = cause.as_str();
    let cases = [
        (
            "API",
            json!({ "failureCause": cause,
                "requestFailedDetails": { "errorDescription": cause, "rawErrorMessage": cause } }),
            vec!["Is Online"],
            vec![
                "Cause**: ",
                "- Error Description: ",
                "- Raw Error Message: ",
            ],
        ),
        (
            "Network Device",
            json!({ "failureCause": cause,
                "pingResponse": { "isReachable": false, "failureCause": format!("{cause}, too") },
                "snmpResponse": { "isOnline": true, "failureCause": "", "interfaceWalkFailure": cause,
                    "tables": [{ "key": "vpn", "name": "VPN", "failureCause": cause }] } }),
            vec![
                "SNMP Device Is Online",
                "Device Is Reachable (ICMP)",
                "SNMP Table Row Is Unhealthy",
                "SNMP Interface Is Down",
            ],
            vec![
                "Cause**: ",
                "- Ping Error: ",
                "Device is unreachable by ping and SNMP: ",
                "Device did not answer ping (ICMP): ",
                "The SNMP table VPN could not be read on this check: ",
                "The ports of the device could not be read on this check: ",
            ],
        ),
        (
            "Network Device",
            json!({ "failureCause": cause,
                "snmpResponse": { "isOnline": false, "failureCause": cause,
                    "tables": [{ "key": "vpn", "name": "VPN", "failureCause": cause }] } }),
            vec!["SNMP Walk Is Succeeding"],
            vec!["Cause**: ", "SNMP walk failed: "],
        ),
        (
            "NTP",
            json!({ "ntpResponse": { "isOnline": false, "failureCause": cause } }),
            vec!["NTP Is Online"],
            vec![
                "NTP Is Online is false. ",
                "The NTP server did not answer: ",
            ],
        ),
        (
            "NTP",
            json!({ "ntpResponse": { "isOnline": true, "isSynchronized": false, "failureCause": cause } }),
            vec!["NTP Is Synchronized"],
            vec![
                "NTP Is Synchronized is false. ",
                "The NTP server is not synchronized: ",
            ],
        ),
        (
            "Database",
            json!({ "databaseMonitorResponse": {
                "isOnline": false, "connectionError": cause, "queryError": cause,
                "unavailableGroups": [{ "group": "Replication", "message": cause }] } }),
            vec!["Database Is Online", "Database Collection Error"],
            vec![
                "- Connection Error: ",
                "- Query Error: ",
                "The database was not reachable: ",
                "Collection issues: Replication: ",
            ],
        ),
    ];
    for (monitor_type, mut check, asked, told_as) in cases {
        check["isOnline"] = json!(false);
        // Each is asked both ways: what is met says it in other words than what is not.
        let filters: Vec<Value> = asked
            .iter()
            .flat_map(|check_on| {
                ["False", "True", "Is Empty"].map(|filter_type| {
                    json!({ "checkOn": check_on, "filterType": filter_type,
                        "snmpMonitorOptions": { "tableKey": "vpn", "interfaceName": "*" } })
                })
            })
            .collect();
        let step = json!({ "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": [{ "value": {
            "id": "1", "name": "Failed", "filterCondition": "Any", "filters": filters,
        } }] } } });
        let monitor = JudgedMonitor {
            monitor_type,
            now: Utc::now(),
        };
        let step = step.as_object().ok_or("a step")?;
        let (verdict, summary) = judge_step(monitor, step, &check).await?;
        let met = verdict.first_met.ok_or(monitor_type)?;
        let results = summary.criteria_results.iter();
        let findings = results.flat_map(|result| result.filters.iter().map(|one| &one.message));
        let told: Vec<&String> = findings.chain([&met.root_cause]).collect();
        let told = json!(told).to_string();
        for start in told_as {
            assert!(
                told.contains(&format!("{start}refused ")),
                "{start}: {told}"
            );
        }
        assert!(!told.contains(ADDRESS), "{told}");
        assert!(!told.contains(TOKEN), "{told}");
    }
    Ok(())
}

#[test]
fn judges_edge_values_as_node_does() -> TestResult {
    use ou_monitor::criteria::judge_request_filter;
    let judge = |response: Value, filter: Value| -> Result<Option<String>, Box<dyn Error>> {
        let filter = filter.as_object().ok_or("a filter")?;
        let found = judge_request_filter("API", &response, filter)?;
        Ok(found.map(|found| found.to_string()))
    };
    let headers = json!({"responseHeaders": {"X-List": ["A", "b"], "Flag": true}});
    // A threshold that is not truthy finds nothing; a number is read as its text.
    assert_eq!(
        judge(
            headers.clone(),
            json!({"checkOn": "Response Header", "filterType": "Not Contains", "value": 0})
        )?,
        None
    );
    assert_eq!(
        judge(
            headers.clone(),
            json!({"checkOn": "Response Header", "filterType": "Not Contains", "value": 404})
        )?
        .as_deref(),
        Some("The response does not have the header 404.")
    );
    assert_eq!(
        judge(
            headers.clone(),
            json!({"checkOn": "Response Header Value", "filterType": "Contains", "value": true})
        )?
        .as_deref(),
        Some("A response header has the value true.")
    );
    assert_eq!(
        judge(headers, json!({"checkOn": "Response Header Value", "filterType": "Contains", "value": "[\"a\",\"b\"]"}))?.as_deref(),
        Some("A response header has the value [\"a\",\"b\"].")
    );
    // Written header names match whatever their case.
    assert_eq!(
        judge(
            json!({"responseHeaders": {"content-type": "x"}}),
            json!({"checkOn": "Response Header", "filterType": "Contains", "value": "Content-Type"})
        )?
        .as_deref(),
        Some("The response has the header Content-Type.")
    );
    // A check a request monitor does not make finds nothing.
    assert_eq!(
        judge(
            json!({"isOnline": true}),
            json!({"checkOn": "Expires In Days", "filterType": "Greater Than", "value": 1})
        )?,
        None
    );
    assert_eq!(
        judge(
            json!({"responseBody": ["ok"]}),
            json!({"checkOn": "Response Body", "filterType": "Contains", "value": "ok"})
        )?
        .as_deref(),
        Some("Response body contains ok.")
    );
    // Values are written to two places; comparisons that are not numeric find nothing.
    assert_eq!(
        judge(
            json!({"responseTimeInMs": 120.456}),
            json!({"checkOn": "Response Time (in ms)", "filterType": "Greater Than", "value": 100})
        )?
        .as_deref(),
        Some("Response Time (in ms) was 120.46, above the 100 threshold.")
    );
    assert_eq!(
        judge(
            json!({"responseTimeInMs": 5}),
            json!({"checkOn": "Response Time (in ms)", "filterType": "Contains", "value": 1})
        )?,
        None
    );
    assert_eq!(
        judge(
            json!({"isOnline": true}),
            json!({"checkOn": "Is Online", "filterType": "Equal To"})
        )?,
        None
    );
    assert_eq!(
        judge(json!({"pingResponse": {"packetLossPercent": 50, "jitterInMs": 3}, "portTimings": {"dnsLookupInMs": 4, "tcpConnectInMs": 9}}),
            json!({"checkOn": "Packet Loss (in %)", "filterType": "Greater Than Or Equal To", "value": 50}))?.as_deref(),
        Some("Packet Loss (in %) was 50, at or above the 50 threshold.")
    );
    for (check_on, value) in [
        ("Jitter (in ms)", 3),
        ("Port DNS Lookup Time (in ms)", 4),
        ("Port TCP Connect Time (in ms)", 9),
    ] {
        let response = json!({"pingResponse": {"jitterInMs": 3}, "portTimings": {"dnsLookupInMs": 4, "tcpConnectInMs": 9}});
        assert_eq!(
            judge(
                response,
                json!({"checkOn": check_on, "filterType": "Equal To", "value": value})
            )?,
            Some(format!(
                "{check_on} was {value}, equal to the {value} threshold."
            ))
        );
    }
    Ok(())
}

#[derive(Debug)]
struct FailingSeriesReader;

#[async_trait]
impl MonitorSeriesReader for FailingSeriesReader {
    async fn read_window_aggregate(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _percentile: Option<f64>,
        _extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        Err("simulated ClickHouse aggregate timeout".to_string())
    }

    async fn read_window_samples(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        Err("simulated ClickHouse samples connection reset".to_string())
    }

    async fn read_interface_baselines(
        &self,
        _query: &InterfaceHistoryQuery<'_>,
    ) -> Result<BTreeMap<String, HourBaseline>, String> {
        Err("simulated ClickHouse baseline timeout".to_string())
    }

    async fn record_match_history(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _probe_id: Option<Uuid>,
        _step_id: Option<&str>,
        _checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String> {
        Err("simulated ClickHouse match-history write failure".to_string())
    }

    async fn write_monitor_metrics(&self, _points: &[MonitorMetricPoint]) -> Result<(), String> {
        Err("simulated ClickHouse metric write failure".to_string())
    }
}

/// What an API's check makes of a criteria with this one expression, and what the log says of it.
async fn judged_by(expression: &str) -> Result<(StepVerdict, String), Box<dyn Error>> {
    let mut step = default_step("API")?;
    step.insert(
        "monitorCriteria".to_string(),
        json!({
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-expression",
                        "name": "The queue is long",
                        "filterCondition": "All",
                        "filters": [{ "checkOn": "JavaScript Expression", "value": expression }]
                    }
                }]
            }
        }),
    );
    let steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }] }
    });
    let ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "API",
            now: node_ran_at()?,
        },
        project_id: Uuid::new_v4(),
        monitor_id: Uuid::new_v4(),
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &steps,
        keep_response_content: true,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let check = json!({ "isOnline": true, "responseCode": 200, "responseBody": r#"{"queue":3}"# });
    let (verdict, summary) = judge_step_async(&ctx, &step, &check).await?;
    let filter = summary
        .criteria_results
        .first()
        .and_then(|criteria| criteria.filters.first());
    let message = filter.map(|filter| filter.message.clone());
    Ok((verdict, message.unwrap_or_default()))
}

/// Nobody knows what an expression would have said that needed more than it may: the criteria
/// opens nothing and resolves nothing.
#[tokio::test]
async fn an_expression_that_does_not_get_to_its_end_is_not_judged() -> TestResult {
    let expression = "'x'.repeat(200 * 1024 * 1024).length > {{responseBody.queue}}";
    let (verdict, message) = judged_by(expression).await?;
    assert!(verdict.first_met.is_none(), "{verdict:?}");
    assert_eq!(verdict.undecided_criteria_ids, ["c-expression"]);
    let says = format!(
        "JavaScript Expression - {expression} - could not be evaluated: Script memory limit exceeded"
    );
    assert!(message.starts_with(&says), "{message}");
    Ok(())
}

#[tokio::test]
async fn an_expression_that_throws_does_not_match() -> TestResult {
    for (expression, is_met) in [
        ("{{responseBody.queue}} === 3", true),
        ("{{responseBody.queue}} === 4", false),
        ("responseBody.jobs.length === 0", false),
        ("{{responseBody.missing}} > 2", false),
        (
            "(() => { throw new Error('Script execution timed out.'); })()",
            false,
        ),
    ] {
        let (verdict, _) = judged_by(expression).await?;
        assert_eq!(verdict.first_met.is_some(), is_met, "{expression}");
        assert!(verdict.undecided_criteria_ids.is_empty(), "{expression}");
    }
    Ok(())
}

#[tokio::test]
async fn a_criteria_whose_window_cannot_be_read_is_not_met_and_said_to_be_undecided() -> TestResult
{
    let now = node_ran_at()?;
    let reader = FailingSeriesReader;
    let project_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();

    // 1. Over-time Average filter when ClickHouse aggregate query fails -> must NOT false-alert.
    let mut avg_step = default_step("Website")?;
    avg_step.insert(
        "monitorCriteria".to_string(),
        json!({
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-overtime-avg",
                        "name": "High Avg Latency",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "Response Time (in ms)",
                            "filterType": "Greater Than",
                            "value": 500,
                            "evaluateOverTime": true,
                            "evaluateOverTimeOptions": {
                                "timeValueInMinutes": 15,
                                "evaluateOverTimeType": "Average"
                            }
                        }]
                    }
                }]
            }
        }),
    );
    let steps_wrapper = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": avg_step }] }
    });
    let ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "Website",
            now,
        },
        project_id,
        monitor_id,
        probe_id: Some(probe_id),
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &steps_wrapper,
        keep_response_content: true,
        series_reader: Some(&reader),
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let slow_and_up = json!({ "isOnline": true, "responseTimeInMs": 900.0 });
    let (avg_verdict, avg_summary) = judge_step_async(&ctx, &avg_step, &slow_and_up).await?;
    assert!(avg_verdict.first_met.is_none(), "{avg_verdict:?}");
    assert_eq!(avg_verdict.undecided_criteria_ids, ["c-overtime-avg"]);
    assert_eq!(
        avg_summary.criteria_results[0].filters[0].message,
        "The checks of the last 15 minutes could not be read, so Response Time (in ms) was not judged over them."
    );

    // 2. A filter beside the previous check -> not met, and said to be undecided.
    let mut change_step = default_step("Website")?;
    change_step.insert(
        "monitorCriteria".to_string(),
        json!({
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-change-over-time",
                        "name": "Latency Spike",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "Response Time (in ms)",
                            "filterType": "Greater Than",
                            "evaluateOverTime": true,
                            "evaluateOverTimeOptions": {
                                "timeValueInMinutes": 15,
                                "evaluateOverTimeType": "Previous Check",
                                "changeType": "Percentage",
                                "changeValue": 50
                            }
                        }]
                    }
                }]
            }
        }),
    );
    let (change_verdict, _) = judge_step_async(&ctx, &change_step, &slow_and_up).await?;
    assert!(change_verdict.first_met.is_none(), "{change_verdict:?}");
    assert_eq!(
        change_verdict.undecided_criteria_ids,
        ["c-change-over-time"]
    );

    // 3. Match-history ("For The Last") filter when both sample read & history write fail.
    let mut history_step = default_step("Website")?;
    history_step.insert(
        "monitorCriteria".to_string(),
        json!({
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-for-last",
                        "name": "Sustained Offline",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "Is Online",
                            "filterType": "False",
                            "evaluateOverTime": true,
                            "evaluateOverTimeOptions": {
                                "timeValueInMinutes": 10,
                                "evaluateOverTimeType": "All Values"
                            }
                        }]
                    }
                }]
            }
        }),
    );
    let down = json!({ "isOnline": false, "responseTimeInMs": 0.0 });
    let (history_verdict, _) = judge_step_async(&ctx, &history_step, &down).await?;
    assert!(history_verdict.first_met.is_none(), "{history_verdict:?}");
    assert_eq!(history_verdict.undecided_criteria_ids, ["c-for-last"]);

    assert!(reader.write_monitor_metrics(&[]).await.is_err());
    Ok(())
}

#[tokio::test]
async fn malformed_criteria_invalid_regex_bad_js_and_corrupted_probe_logs_fail_safely() -> TestResult
{
    let now = node_ran_at()?;
    let monitor = JudgedMonitor {
        monitor_type: "API",
        now,
    };

    // 1. Invalid regex in Response Body filter must not panic and must not match.
    let mut bad_regex_step = default_step("API")?;
    bad_regex_step.insert(
        "monitorCriteria".to_string(),
        json!({
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-bad-regex",
                        "name": "Bad Regex",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "Response Body",
                            "filterType": "Matches Regex",
                            "value": "[unclosed-group("
                        }]
                    }
                }]
            }
        }),
    );
    let (rx_verdict, _) = judge_step(
        monitor,
        &bad_regex_step,
        &json!({ "isOnline": true, "responseBody": "hello" }),
    )
    .await?;
    assert!(rx_verdict.first_met.is_none());

    // 2. JavaScript expression with runtime exception & syntax error: not met.
    let project_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    for expr in ["(() => { throw new Error('boom'); })()", "@@@ syntax error"] {
        let mut js_step = default_step("API")?;
        js_step.insert(
            "monitorCriteria".to_string(),
            json!({
                "_type": "MonitorCriteria",
                "value": {
                    "monitorCriteriaInstanceArray": [{
                        "_type": "MonitorCriteriaInstance",
                        "value": {
                            "id": "c-bad-js",
                            "name": "Bad JS",
                            "filterCondition": "All",
                            "filters": [{
                                "checkOn": "JavaScript Expression",
                                "filterType": "Evaluates To True",
                                "value": expr
                            }]
                        }
                    }]
                }
            }),
        );
        let steps_wrapper = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": js_step }] }
        });
        let async_ctx = AsyncJudgeContext {
            monitor,
            project_id,
            monitor_id,
            probe_id: None,
            monitoring_interval: Some("* * * * *"),
            monitor_steps: &steps_wrapper,
            keep_response_content: true,
            series_reader: None,
            criteria_in_effect: None,
            receiving_coverage: None,
        };
        let (js_verdict, _) = judge_step_async(
            &async_ctx,
            &js_step,
            &json!({ "isOnline": true, "responseCode": 200 }),
        )
        .await?;
        assert!(
            js_verdict.first_met.is_none(),
            "bad JS expression {expr:?} must not match"
        );
    }

    // 3. Unknown checkOn degrades cleanly to non-matching rather than panicking or false-alerting.
    let mut unknown_step = default_step("API")?;
    unknown_step.insert(
        "monitorCriteria".to_string(),
        json!({
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-unknown",
                        "name": "Unknown",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "Totally Unknown Metric Check",
                            "filterType": "Greater Than",
                            "value": 1
                        }]
                    }
                }]
            }
        }),
    );
    let (unknown_verdict, _) =
        judge_step(monitor, &unknown_step, &json!({ "isOnline": true })).await?;
    assert!(
        unknown_verdict.first_met.is_none(),
        "unknown checkOn must not false-match: {unknown_verdict:?}"
    );

    // 4. Probe agreement with stale/mismatched criteria_hash cache and malformed peer logs.
    let mut agree_step = default_step("Website")?;
    agree_step.insert("id".to_string(), json!("step-1"));
    agree_step.insert(
        "monitorCriteria".to_string(),
        json!({
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-down",
                        "name": "Down",
                        "changeMonitorStatus": true,
                        "monitorStatusId": "offline",
                        "filterCondition": "All",
                        "filters": [{ "checkOn": "Is Online", "filterType": "False" }]
                    }
                }]
            }
        }),
    );
    let monitor_id = Uuid::new_v4();
    let probe_a = Uuid::new_v4();
    let probe_b = Uuid::new_v4();
    let store = InMemoryProbeVerdictStore::new();
    let real_hash = criteria_hash_of_step(&agree_step);
    store
        .set_verdicts(&[CompactProbeVerdict {
            probe_id: probe_b.to_string().to_ascii_lowercase(),
            monitor_id: monitor_id.to_string().to_ascii_lowercase(),
            step_id: "step-1".to_string(),
            criteria_hash: format!("{real_hash}-stale-mismatch"),
            has_result: true,
            criteria_met_id: Some("c-down".to_string()),
            status_criteria_id: Some("c-down".to_string()),
            root_cause: Some("cached stale".to_string()),
            status_root_cause: Some("cached stale".to_string()),
            checked_at: now.timestamp_millis(),
        }])
        .await;
    let (current_verdict, _) = judge_step(
        JudgedMonitor {
            monitor_type: "Website",
            now,
        },
        &agree_step,
        &json!({ "isOnline": false }),
    )
    .await?;
    let probes = vec![
        AssignedProbeRow {
            probe_id: probe_a,
            probe_name: "Probe A".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: None,
            assigned_at: None,
        },
        AssignedProbeRow {
            probe_id: probe_b,
            probe_name: "Probe B".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            // Malformed non-object log entry must be ignored cleanly rather than panicking.
            last_monitoring_log: Some(json!({ "step-1": "corrupted-not-an-object" })),
            assigned_at: None,
        },
    ];
    let agreement = check_probe_agreement(
        &ProbeAgreementInput {
            monitor_id,
            monitor_type: "Website",
            minimum_probe_agreement: Some(2),
            step: &agree_step,
            reporting_probe_id: probe_a,
            current_verdict: &current_verdict,
            assigned_probes: &probes,
            now,
            async_ctx: None,
        },
        Some(&store),
    )
    .await;
    assert!(
        !agreement.has_agreement,
        "mismatched hash cache + corrupted peer log must not reach agreement: {agreement:?}"
    );
    assert_eq!(agreement.agreement_count, 1);
    Ok(())
}

type RecordedExtraAttrs = Vec<(String, Vec<(String, String)>)>;

#[derive(Debug, Default)]
struct RecordingSeriesReader {
    samples: Vec<SeriesSample>,
    recorded_extra_attrs: parking_lot::Mutex<RecordedExtraAttrs>,
    match_history_writes: parking_lot::Mutex<usize>,
    /// What is normal for each interface of a device.
    interfaces: BTreeMap<String, HourBaseline>,
    /// How many days back, and how many samples, what is normal for them was asked for with.
    interface_reads: parking_lot::Mutex<Vec<(u32, f64)>>,
}

#[async_trait::async_trait]
impl MonitorSeriesReader for RecordingSeriesReader {
    async fn read_window_aggregate(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _percentile: Option<f64>,
        extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        self.recorded_extra_attrs
            .lock()
            .push((metric_name.to_string(), extra_attributes.to_vec()));
        if self.samples.is_empty() {
            return Ok(WindowAggregate::default());
        }
        let sum: f64 = self.samples.iter().map(|s| s.value).sum();
        let min = self.samples.iter().map(|s| s.value).reduce(f64::min);
        let max = self.samples.iter().map(|s| s.value).reduce(f64::max);
        Ok(WindowAggregate {
            sample_count: self.samples.len() as u64,
            avg: Some(sum / (self.samples.len() as f64)),
            sum: Some(sum),
            min,
            max,
            percentile_value: max,
        })
    }

    async fn read_window_samples(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        self.recorded_extra_attrs
            .lock()
            .push((metric_name.to_string(), extra_attributes.to_vec()));
        Ok(self.samples.clone())
    }

    async fn read_interface_baselines(
        &self,
        query: &InterfaceHistoryQuery<'_>,
    ) -> Result<BTreeMap<String, HourBaseline>, String> {
        self.interface_reads
            .lock()
            .push((query.window_days, query.min_samples));
        let mut normal = self.interfaces.clone();
        normal.retain(|name, _| query.interfaces.contains(name.as_str()));
        Ok(normal)
    }

    async fn record_match_history(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _probe_id: Option<Uuid>,
        _step_id: Option<&str>,
        checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String> {
        *self.match_history_writes.lock() += checks.len();
        Ok(())
    }
}

/// A4-T7-02: Multi-probe agreement evaluates peer probes asynchronously so
/// `JavaScript Expression`, `evaluateOverTime`, and `recoveryFilters` reach agreement
/// instead of silently skipping peers via sync `Err(NotJudged)`.
#[tokio::test]
async fn probe_agreement_evaluates_peer_probes_async_for_js_overtime_and_recovery() -> TestResult {
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let probe_a = Uuid::new_v4();
    let probe_b = Uuid::new_v4();
    let empty_steps = Value::Null;

    // 1. JavaScript Expression criteria reaches 2/2 agreement across reporting + peer probe.
    let js_step = json!({
        "id": "step-js",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "crit-js",
                        "name": "JS Failure",
                        "changeMonitorStatus": true,
                        "monitorStatusId": "offline",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "JavaScript Expression",
                            "filterType": "True",
                            "value": "{{responseStatusCode}} >= 500"
                        }]
                    }
                }]
            }
        }
    });
    let js_step_map = js_step.as_object().ok_or("step object")?;
    let js_ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "API",
            now,
        },
        project_id,
        monitor_id,
        probe_id: Some(probe_a),
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &empty_steps,
        keep_response_content: true,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (js_verdict, _) =
        judge_step_async(&js_ctx, js_step_map, &json!({ "responseCode": 503 })).await?;
    assert_eq!(
        js_verdict
            .first_met
            .as_ref()
            .map(|m| m.criteria_id.as_str()),
        Some("crit-js")
    );
    let js_probes = vec![
        AssignedProbeRow {
            probe_id: probe_a,
            probe_name: "Probe A".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: None,
            assigned_at: None,
        },
        AssignedProbeRow {
            probe_id: probe_b,
            probe_name: "Probe B".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: Some(json!({ "step-js": { "responseCode": 502 } })),
            assigned_at: None,
        },
    ];
    let js_agreement = check_probe_agreement(
        &ProbeAgreementInput {
            monitor_id,
            monitor_type: "API",
            minimum_probe_agreement: Some(2),
            step: js_step_map,
            reporting_probe_id: probe_a,
            current_verdict: &js_verdict,
            assigned_probes: &js_probes,
            now,
            async_ctx: Some(js_ctx),
        },
        None,
    )
    .await;
    assert!(
        js_agreement.has_agreement,
        "peer JS expression criteria must reach 2/2 agreement: {js_agreement:?}"
    );
    assert_eq!(js_agreement.agreement_count, 2);
    assert_eq!(js_agreement.agreed_criteria_id.as_deref(), Some("crit-js"));

    // 2. `evaluateOverTime` criteria reaches 2/2 agreement via `series_reader`.
    let ot_reader = RecordingSeriesReader {
        samples: vec![
            SeriesSample {
                time: now - chrono::Duration::minutes(4),
                value: 800.0,
                probe_id: Some(probe_b.to_string()),
            },
            SeriesSample {
                time: now - chrono::Duration::minutes(2),
                value: 850.0,
                probe_id: Some(probe_b.to_string()),
            },
            SeriesSample {
                time: now,
                value: 900.0,
                probe_id: Some(probe_a.to_string()),
            },
        ],
        ..RecordingSeriesReader::default()
    };
    let ot_step = json!({
        "id": "step-ot",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "crit-ot",
                        "name": "Sustained Latency",
                        "changeMonitorStatus": true,
                        "monitorStatusId": "degraded",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "Response Time (in ms)",
                            "filterType": "Greater Than",
                            "value": 500,
                            "evaluateOverTime": true,
                            "evaluateOverTimeOptions": {
                                "timeValueInMinutes": 5,
                                "evaluateOverTimeType": "Average"
                            }
                        }]
                    }
                }]
            }
        }
    });
    let ot_step_map = ot_step.as_object().ok_or("ot step object")?;
    let ot_ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "Website",
            now,
        },
        project_id,
        monitor_id,
        probe_id: Some(probe_a),
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &empty_steps,
        keep_response_content: true,
        series_reader: Some(&ot_reader),
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (ot_verdict, _) =
        judge_step_async(&ot_ctx, ot_step_map, &json!({ "responseTimeInMs": 900.0 })).await?;
    let ot_probes = vec![
        AssignedProbeRow {
            probe_id: probe_a,
            probe_name: "Probe A".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: None,
            assigned_at: None,
        },
        AssignedProbeRow {
            probe_id: probe_b,
            probe_name: "Probe B".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: Some(json!({ "step-ot": { "responseTimeInMs": 850.0 } })),
            assigned_at: None,
        },
    ];
    let ot_agreement = check_probe_agreement(
        &ProbeAgreementInput {
            monitor_id,
            monitor_type: "Website",
            minimum_probe_agreement: Some(2),
            step: ot_step_map,
            reporting_probe_id: probe_a,
            current_verdict: &ot_verdict,
            assigned_probes: &ot_probes,
            now,
            async_ctx: Some(ot_ctx),
        },
        None,
    )
    .await;
    assert!(
        ot_agreement.has_agreement,
        "peer evaluateOverTime criteria must reach 2/2 agreement: {ot_agreement:?}"
    );
    assert_eq!(ot_agreement.agreement_count, 2);
    assert_eq!(*ot_reader.match_history_writes.lock(), 0);

    // 3. `recoveryFilters` hold reaches 2/2 agreement when `criteria_in_effect` marks criteria active.
    let rec_step = json!({
        "id": "step-rec",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "crit-rec",
                        "name": "High Latency With Hysteresis",
                        "changeMonitorStatus": true,
                        "monitorStatusId": "degraded",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "Response Time (in ms)",
                            "filterType": "Greater Than",
                            "value": 500
                        }],
                        "recoveryFilterCondition": "All",
                        "recoveryFilters": [{
                            "checkOn": "Response Time (in ms)",
                            "filterType": "Less Than",
                            "value": 200
                        }]
                    }
                }]
            }
        }
    });
    let rec_step_map = rec_step.as_object().ok_or("rec step object")?;
    let cie = CriteriaInEffect::from_open(Some("degraded".to_string()), ["crit-rec".to_string()]);
    let rec_ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "Website",
            now,
        },
        project_id,
        monitor_id,
        probe_id: Some(probe_a),
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &empty_steps,
        keep_response_content: true,
        series_reader: None,
        criteria_in_effect: Some(&cie),
        receiving_coverage: None,
    };
    // 350ms is below trigger (500) but above recovery (200) -> held in effect!
    let (rec_verdict, _) = judge_step_async(
        &rec_ctx,
        rec_step_map,
        &json!({ "responseTimeInMs": 350.0 }),
    )
    .await?;
    assert_eq!(
        rec_verdict
            .first_met
            .as_ref()
            .map(|m| m.criteria_id.as_str()),
        Some("crit-rec")
    );
    let rec_probes = vec![
        AssignedProbeRow {
            probe_id: probe_a,
            probe_name: "Probe A".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: None,
            assigned_at: None,
        },
        AssignedProbeRow {
            probe_id: probe_b,
            probe_name: "Probe B".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: Some(json!({ "step-rec": { "responseTimeInMs": 300.0 } })),
            assigned_at: None,
        },
    ];
    let rec_agreement = check_probe_agreement(
        &ProbeAgreementInput {
            monitor_id,
            monitor_type: "Website",
            minimum_probe_agreement: Some(2),
            step: rec_step_map,
            reporting_probe_id: probe_a,
            current_verdict: &rec_verdict,
            assigned_probes: &rec_probes,
            now,
            async_ctx: Some(rec_ctx),
        },
        None,
    )
    .await;
    assert!(
        rec_agreement.has_agreement,
        "peer recoveryFilters hold must reach 2/2 agreement: {rec_agreement:?}"
    );
    assert_eq!(rec_agreement.agreement_count, 2);
    assert_eq!(
        rec_agreement.agreed_criteria_id.as_deref(),
        Some("crit-rec")
    );
    Ok(())
}

/// A4-T7-05: SNMP over-time queries scope ClickHouse reads by `oid` or resolved `interfaceName`,
/// and refuse unscoped over-time aggregation when unpinned. A table is judged on this walk alone
/// (`SnmpMonitorCriteria.ts:586-615`).
/// A4-T7-11: `Database Is Online` is exempt from `evaluateOverTime` no-data suppression.
#[tokio::test]
async fn snmp_overtime_scoping_and_database_is_online_no_data_exemption() -> TestResult {
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let empty_steps = Value::Null;

    let reader = RecordingSeriesReader {
        samples: vec![
            SeriesSample {
                time: now - chrono::Duration::minutes(3),
                value: 85.0,
                probe_id: None,
            },
            SeriesSample {
                time: now,
                value: 92.0,
                probe_id: None,
            },
        ],
        ..RecordingSeriesReader::default()
    };

    let nd_response = json!({
        "snmpResponse": {
            "oidResponses": [{ "oid": "1.3.6.1.4.1.9.2.1.58.0", "value": 88 }],
            "interfaces": [
                { "name": "GigabitEthernet0/1", "alias": "WAN-Uplink", "utilizationPercent": 90.0, "errorsPerSecond": 5.0 }
            ],
            "tables": [{
                "key": "psu",
                "name": "Power Supplies",
                "columns": [{ "oid": "1.3.6.1.4.1.9.9.13.1.5.1.3", "name": "Temp" }],
                "rows": [{
                    "index": "7",
                    "label": "PSU-A",
                    "cells": {
                        "1.3.6.1.4.1.9.9.13.1.5.1.3": { "raw": "91", "display": "91", "numeric": 91.0 }
                    }
                }]
            }]
        }
    });

    let nd_ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "Network Device",
            now,
        },
        project_id,
        monitor_id,
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &empty_steps,
        keep_response_content: false,
        series_reader: Some(&reader),
        criteria_in_effect: None,
        receiving_coverage: None,
    };

    // 1. Pinned OID and Interface (by alias -> canonical name) pass scoped extra_attrs.
    let scoped_step = json!({
        "id": "step-snmp",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "crit-snmp",
                        "name": "SNMP Over Time",
                        "filterCondition": "All",
                        "filters": [
                            {
                                "checkOn": "SNMP OID Value",
                                "filterType": "Greater Than",
                                "value": 80,
                                "evaluateOverTime": true,
                                "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "Average" },
                                "snmpMonitorOptions": { "oid": ".1.3.6.1.4.1.9.2.1.58.0" }
                            },
                            {
                                "checkOn": "SNMP Interface Utilization (in %)",
                                "filterType": "Greater Than",
                                "value": 80,
                                "evaluateOverTime": true,
                                "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "Average" },
                                "snmpMonitorOptions": { "interfaceName": "WAN-Uplink" }
                            },
                            {
                                "checkOn": "SNMP Table Value",
                                "filterType": "Greater Than",
                                "value": 80,
                                "evaluateOverTime": true,
                                "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "Average" },
                                "snmpMonitorOptions": {
                                    "tableKey": "psu",
                                    "tableColumnOid": ".1.3.6.1.4.1.9.9.13.1.5.1.3",
                                    "tableRow": "PSU-A"
                                }
                            }
                        ]
                    }
                }]
            }
        }
    });
    let (verdict, _) = judge_step_async(
        &nd_ctx,
        scoped_step.as_object().ok_or("step object")?,
        &nd_response,
    )
    .await?;
    assert_eq!(
        verdict.first_met.as_ref().map(|m| m.criteria_id.as_str()),
        Some("crit-snmp")
    );
    let recorded = reader.recorded_extra_attrs.lock().clone();
    assert_eq!(
        recorded.len(),
        2,
        "expected 2 scoped ClickHouse queries: {recorded:?}"
    );
    assert_eq!(
        recorded[0].1,
        vec![("oid".to_string(), "1.3.6.1.4.1.9.2.1.58.0".to_string())]
    );
    assert_eq!(
        recorded[1].1,
        vec![(
            "interfaceName".to_string(),
            "GigabitEthernet0/1".to_string()
        )]
    );

    // 2. Unscoped wildcard/missing SNMP options must NOT issue unscoped ClickHouse queries.
    reader.recorded_extra_attrs.lock().clear();
    let unscoped_step = json!({
        "id": "step-snmp-unscoped",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "crit-unscoped",
                        "name": "Unscoped Interface",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "SNMP Interface Errors (per second)",
                            "filterType": "Greater Than",
                            "value": 1,
                            "evaluateOverTime": true,
                            "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "Average" },
                            "snmpMonitorOptions": {}
                        }]
                    }
                }]
            }
        }
    });
    let _ = judge_step_async(
        &nd_ctx,
        unscoped_step.as_object().ok_or("unscoped step")?,
        &nd_response,
    )
    .await?;
    assert!(
        reader.recorded_extra_attrs.lock().is_empty(),
        "unscoped SNMP CheckOn must refuse ClickHouse over-time query"
    );

    // 3. A4-T7-11: Database `Database Is Online` is exempt from over-time NoData suppression
    //    both when ClickHouse returns 0 samples AND when no series_reader is attached.
    let empty_reader = RecordingSeriesReader::default();
    let db_step = json!({
        "id": "step-db",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "crit-db-down",
                        "name": "Database Offline",
                        "changeMonitorStatus": true,
                        "monitorStatusId": "offline",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "Database Is Online",
                            "filterType": "False",
                            "evaluateOverTime": true,
                            "evaluateOverTimeOptions": {
                                "timeValueInMinutes": 5,
                                "evaluateOverTimeType": "All Values",
                                "onNoDataPolicy": "Ignore"
                            }
                        }]
                    }
                }]
            }
        }
    });
    let db_step_map = db_step.as_object().ok_or("db step")?;
    let db_offline_resp = json!({
        "isOnline": false,
        "databaseMonitorResponse": { "isOnline": false, "connectionError": "connection refused" }
    });
    for series_reader in [Some(&empty_reader as &dyn MonitorSeriesReader), None] {
        let db_ctx = AsyncJudgeContext {
            monitor: JudgedMonitor {
                monitor_type: "Database",
                now,
            },
            project_id,
            monitor_id,
            probe_id: None,
            monitoring_interval: Some("* * * * *"),
            monitor_steps: &empty_steps,
            keep_response_content: false,
            series_reader,
            criteria_in_effect: None,
            receiving_coverage: None,
        };
        let (db_verdict, _) = judge_step_async(&db_ctx, db_step_map, &db_offline_resp).await?;
        assert_eq!(
            db_verdict
                .first_met
                .as_ref()
                .map(|m| m.criteria_id.as_str()),
            Some("crit-db-down"),
            "Database Is Online must still fire offline when over-time window has no data"
        );
    }
    Ok(())
}

#[tokio::test]
async fn audit5_metric_coverage_anomaly_forecast_percentile_and_snmp_utilization() -> TestResult {
    let now = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 30, 0)
        .single()
        .ok_or("now")?;
    let project_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let empty_steps = json!({ "value": { "monitorStepsInstanceArray": [] } });

    // ------------------------------------------------------------------
    // A5-T7-02: Late-arriving CloudWatch `Metrics` monitor (15m lag),
    // `cadenceMetricAlias`, and `criteria_in_effect` hold across a gap.
    // ------------------------------------------------------------------
    let window_start = now - ChronoDuration::minutes(30);
    let cw_points: Vec<Value> = (0..=15)
        .map(|m| {
            let ts = window_start + ChronoDuration::minutes(m);
            json!({ "timestamp": ts.to_rfc3339(), "value": 95.0 })
        })
        .collect();
    let cw_response = json!({
        "metricResult": [{ "alias": "a", "data": cw_points }],
        "metricViewConfig": {
            "queryConfigs": [{ "metricAliasData": { "metricVariable": "a" } }]
        },
        "startAndEndDate": {
            "startValue": window_start.to_rfc3339(),
            "endValue": now.to_rfc3339()
        },
        "dataPointIntervalMs": 60_000
    });
    let all_values_filter = json!({
        "checkOn": "Metric Value",
        "filterType": "Greater Than",
        "value": 80,
        "metricMonitorOptions": {
            "metricAlias": "a",
            "metricAggregationType": "All Values"
        }
    });
    let all_values_map = all_values_filter.as_object().ok_or("all values filter")?;
    // Generic `Metrics` monitor judges freshness by newest data -> CloudWatch alert FIRES!
    assert!(
        judge_filter(
            JudgedMonitor {
                monitor_type: "Metrics",
                now
            },
            &cw_response,
            all_values_map
        )?
        .is_some(),
        "late-arriving CloudWatch Metrics monitor must fire All Values"
    );
    // Infrastructure `Kubernetes` monitor judges freshness by wall clock -> 15m stale does NOT fire!
    assert!(
        judge_filter(
            JudgedMonitor {
                monitor_type: "Kubernetes",
                now
            },
            &cw_response,
            all_values_map
        )?
        .is_none(),
        "15m stale Kubernetes monitor must NOT fire All Values"
    );

    // `cadenceMetricAlias` prevents a transient single-point series from firing via lone-point rule.
    let cadence_resp = json!({
        "metricResult": [
            { "alias": "a", "data": [{ "timestamp": (window_start + ChronoDuration::minutes(10)).to_rfc3339(), "value": 95.0 }] },
            { "alias": "b", "data": (0..=30).map(|m| json!({
                "timestamp": (window_start + ChronoDuration::minutes(m)).to_rfc3339(),
                "value": 1.0
            })).collect::<Vec<_>>() }
        ],
        "metricViewConfig": {
            "queryConfigs": [
                { "metricAliasData": { "metricVariable": "a" } },
                { "metricAliasData": { "metricVariable": "b" } }
            ]
        },
        "startAndEndDate": {
            "startValue": window_start.to_rfc3339(),
            "endValue": now.to_rfc3339()
        },
        "dataPointIntervalMs": 60_000
    });
    // Without cadenceMetricAlias -> lone point inside window is covered and fires.
    assert!(judge_filter(
        JudgedMonitor {
            monitor_type: "Kubernetes",
            now
        },
        &cadence_resp,
        all_values_map
    )?
    .is_some());
    // With cadenceMetricAlias: "b" (1-min cadence) -> waits for full window and does NOT fire!
    let with_cadence_filter = json!({
        "checkOn": "Metric Value",
        "filterType": "Greater Than",
        "value": 80,
        "metricMonitorOptions": {
            "metricAlias": "a",
            "metricAggregationType": "All Values",
            "cadenceMetricAlias": "b"
        }
    });
    assert!(judge_filter(
        JudgedMonitor {
            monitor_type: "Kubernetes",
            now
        },
        &cadence_resp,
        with_cadence_filter.as_object().ok_or("cadence filter")?
    )?
    .is_none());

    // `ctx.criteria_in_effect` holds an already-firing metric criteria across a brief gap!
    let status_id = Uuid::new_v4();
    let gap_step = json!({
        "id": "step-metric-gap",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "crit-gap",
                        "name": "High CPU",
                        "changeMonitorStatus": true,
                        "monitorStatusId": status_id.to_string(),
                        "filterCondition": "All",
                        "filters": [all_values_filter]
                    }
                }]
            }
        }
    });
    let gap_step_map = gap_step.as_object().ok_or("gap step")?;
    // Series has a 4-minute hole -> fails coverage unless already in effect.
    let hole_points: Vec<Value> = [0, 1, 2, 7, 8, 9, 10]
        .into_iter()
        .map(|m| {
            json!({
                "timestamp": (now - ChronoDuration::minutes(10 - m)).to_rfc3339(),
                "value": 95.0
            })
        })
        .collect();
    let hole_resp = json!({
        "metricResult": [{ "alias": "a", "data": hole_points.clone() }],
        "metricViewConfig": { "queryConfigs": [{ "metricAliasData": { "metricVariable": "a" } }] },
        "startAndEndDate": {
            "startValue": (now - ChronoDuration::minutes(10)).to_rfc3339(),
            "endValue": now.to_rfc3339()
        },
        "dataPointIntervalMs": 60_000,
        "seriesBreakdown": [{
            "fingerprint": "fp-host-1",
            "labels": { "host": "web-1" },
            "aggregatedResults": [{ "alias": "a", "data": hole_points }]
        }]
    });
    let ctx_not_in_effect = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "Host",
            now,
        },
        project_id,
        monitor_id,
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &empty_steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (v_cold, _) = judge_step_async(&ctx_not_in_effect, gap_step_map, &hole_resp).await?;
    assert!(
        v_cold.first_met.is_none(),
        "cold series with 4-min hole must wait for coverage"
    );

    let cie = CriteriaInEffect::from_open_with_series(
        Some(status_id.to_string()),
        ["crit-gap".to_string()],
        [("crit-gap".to_string(), "fp-host-1".to_string())],
    );
    let ctx_in_effect = AsyncJudgeContext {
        criteria_in_effect: Some(&cie),
        ..ctx_not_in_effect
    };
    let (v_held, _) = judge_step_async(&ctx_in_effect, gap_step_map, &hole_resp).await?;
    assert_eq!(
        v_held.first_met.as_ref().map(|m| m.criteria_id.as_str()),
        Some("crit-gap"),
        "already-in-effect series must remain firing across a brief metric gap"
    );

    // ------------------------------------------------------------------
    // A5-T7-03: anomaly conditions with their options where the Dashboard saves them
    // (`metricMonitorOptions.anomalyDetection`).
    // ------------------------------------------------------------------
    // A queue that swings: 100 at this hour of the week, 80 from it as a rule.
    let queue_of = |size: f64| {
        json!({
            "metricResult": [{
                "alias": "a",
                "data": [{ "timestamp": now.to_rfc3339(), "value": size }]
            }],
            "metricViewConfig": {
                "queryConfigs": [{ "metricAliasData": { "metricVariable": "a" } }]
            },
            "metricBaselines": [{
                "query": 0,
                "window": { "days": 28, "minSamples": 6.0 },
                // A Monday, 12:00.
                "hour": { "day": "2026-06-15", "hourOfWeek": 12 },
                "normal": {
                    "known": {
                        "sampleCount": 480.0,
                        "mean": 100.0,
                        "stddev": 80.0,
                        "isReliable": true,
                        "leftFlatHistory": false
                    }
                }
            }]
        })
    };
    let anomaly_of_queue = |size: f64, options: Value| {
        let condition = json!({
            "checkOn": "Metric Value",
            "filterType": "Anomalously High",
            "metricMonitorOptions": { "metricAlias": "a", "anomalyDetection": options }
        });
        let metrics = JudgedMonitor {
            monitor_type: "Metrics",
            now,
        };
        let condition = condition.as_object().cloned().unwrap_or_default();
        let found = judge_filter(metrics, &queue_of(size), &condition)?;
        Ok::<_, NotJudged>(found.map(|found| found.to_string()))
    };
    let of_four_weeks = |more: Value| {
        let mut options = json!({ "windowDays": 28, "minSamples": 6 });
        if let (Some(options), Some(more)) = (options.as_object_mut(), more.as_object()) {
            options.extend(more.clone());
        }
        options
    };
    let found = anomaly_of_queue(400.0, of_four_weeks(json!({})))?;
    assert_eq!(
        found.as_deref(),
        Some(
            "Metric value 400 is 3.75σ above the same-hour baseline (mean 100, σ 80, 480 samples \
             over 28 days, sensitivity Medium)."
        )
    );
    assert_eq!(anomaly_of_queue(300.0, of_four_weeks(json!({})))?, None);
    // How far from normal is up to the sensitivity.
    let low = of_four_weeks(json!({ "sensitivity": "Low" }));
    assert_eq!(anomaly_of_queue(400.0, low)?, None);
    let high = of_four_weeks(json!({ "sensitivity": "High" }));
    assert!(anomaly_of_queue(300.0, high)?.is_some());
    // The method and a threshold of its own are options of counts. A value is judged by its mean.
    let of_counts = of_four_weeks(json!({ "method": "Median & MAD", "sigmaCount": 1 }));
    assert_eq!(anomaly_of_queue(300.0, of_counts.clone())?, None);
    assert_eq!(anomaly_of_queue(400.0, of_counts)?, found);
    // A condition that asks for another window learns until that one is read.
    assert_eq!(anomaly_of_queue(1e9, json!({ "windowDays": 14 }))?, None);

    // An interface is judged by its own history: 88 % is normal for an uplink, not for eth1.
    let usual = |mean: f64, stddev: f64| HourBaseline {
        sample_count: 240.0,
        mean,
        stddev,
        is_reliable: true,
        left_flat_history: false,
    };
    let history = RecordingSeriesReader {
        interfaces: BTreeMap::from([
            ("uplink".to_string(), usual(85.0, 4.0)),
            ("eth1".to_string(), usual(15.0, 2.0)),
        ]),
        ..RecordingSeriesReader::default()
    };
    let device_context = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "Network Device",
            now,
        },
        series_reader: Some(&history),
        ..ctx_not_in_effect
    };
    let device = |eth1: f64| {
        json!({
            "isOnline": true,
            "snmpResponse": {
                "isOnline": true,
                "interfaces": [
                    { "name": "uplink", "utilizationPercent": 88.0 },
                    { "name": "eth1", "utilizationPercent": eth1 }
                ]
            }
        })
    };
    let device_step = |scope: Value| {
        let condition = json!({
            "checkOn": "SNMP Interface Utilization (in %)",
            "filterType": "Anomalously High",
            "snmpMonitorOptions": scope,
            "metricMonitorOptions": {
                "anomalyDetection": { "windowDays": 28, "minSamples": 6, "method": "Median & MAD" }
            }
        });
        let criteria = json!({
            "id": "crit-ports",
            "name": "Busy port",
            "changeMonitorStatus": true,
            "monitorStatusId": status_id.to_string(),
            "filterCondition": "All",
            "filters": [condition]
        });
        let criteria =
            json!({ "value": { "monitorCriteriaInstanceArray": [{ "value": criteria }] } });
        json!({ "id": "step-ports", "monitorCriteria": criteria })
    };
    let unread_context = AsyncJudgeContext {
        series_reader: Some(&FailingSeriesReader),
        ..device_context
    };
    // Any interface, each of them on its own, and one of them.
    for scope in [
        json!({}),
        json!({ "interfaceName": "*" }),
        json!({ "interfaceName": "eth1" }),
    ] {
        let step = device_step(scope.clone());
        let step = step.as_object().ok_or("device step")?;
        let (busy, _) = judge_step_async(&device_context, step, &device(88.0)).await?;
        let met = busy.first_met.ok_or(format!("88 % on eth1 with {scope}"))?;
        assert_eq!(met.criteria_id, "crit-ports");
        assert!(
            met.root_cause.contains(
                "SNMP interface eth1 utilization 88.00% is 36.50σ above its same-hour baseline"
            ) && !met.root_cause.contains("uplink"),
            "{scope}: {}",
            met.root_cause
        );
        let (usual, _) = judge_step_async(&device_context, step, &device(16.0)).await?;
        assert!(usual.first_met.is_none(), "16 % on eth1 with {scope}");
        assert!(usual.undecided_criteria_ids.is_empty(), "{scope}");
        // Whether 88 % is normal for eth1 is not known while its history cannot be read (#17765).
        let (unread, log) = judge_step_async(&unread_context, step, &device(88.0)).await?;
        assert!(unread.first_met.is_none(), "{scope}");
        assert_eq!(unread.undecided_criteria_ids, ["crit-ports"], "{scope}");
        assert_eq!(
            log.criteria_results[0].filters[0].message,
            "What is normal at this hour of the week could not be read, so this was not judged.",
            "{scope}"
        );
    }
    let reads = std::mem::take(&mut *history.interface_reads.lock());
    assert!(
        !reads.is_empty() && reads.iter().all(|read| *read == (28, 6.0)),
        "{reads:?}"
    );

    // ------------------------------------------------------------------
    // A5-T7-04: Forecast default horizon 168h, canonical `metricMonitorOptions.forecast.horizonInHours`,
    // and `Percentile` metric aggregation.
    // ------------------------------------------------------------------
    // Ramp +0.5/hour over 10 hours: value at `now` is 5.0; at +24h -> 17.0; at +168h -> 89.0!
    let ramp_start = now - ChronoDuration::hours(10);
    let ramp_pts: Vec<Value> = (0..=10)
        .map(|h| {
            json!({
                "timestamp": (ramp_start + ChronoDuration::hours(h)).to_rfc3339(),
                "value": (h as f64) * 0.5
            })
        })
        .collect();
    let ramp_resp = json!({
        "metricResult": [{ "alias": "a", "data": ramp_pts }],
        "metricViewConfig": { "queryConfigs": [{ "metricAliasData": { "metricVariable": "a" } }] },
        "startAndEndDate": {
            "startValue": ramp_start.to_rfc3339(),
            "endValue": now.to_rfc3339()
        },
        "dataPointIntervalMs": 3_600_000
    });
    let default_forecast_filter = json!({
        "checkOn": "Metric Value",
        "filterType": "Forecast Above",
        "value": 50,
        "metricMonitorOptions": { "metricAlias": "a" }
    });
    let default_forecast_hit = judge_filter(
        JudgedMonitor {
            monitor_type: "Metrics",
            now,
        },
        &ramp_resp,
        default_forecast_filter
            .as_object()
            .ok_or("default forecast")?,
    )?;
    assert!(
        default_forecast_hit
            .as_ref()
            .is_some_and(|found| found.to_string().contains("in 7 days")),
        "default forecast horizon must be 168h (7 days), got: {default_forecast_hit:?}"
    );
    let custom_horizon_filter = json!({
        "checkOn": "Metric Value",
        "filterType": "Forecast Above",
        "value": 50,
        "metricMonitorOptions": {
            "metricAlias": "a",
            "forecast": { "horizonInHours": 24 }
        }
    });
    assert!(
        judge_filter(
            JudgedMonitor {
                monitor_type: "Metrics",
                now
            },
            &ramp_resp,
            custom_horizon_filter.as_object().ok_or("custom horizon")?
        )?
        .is_none(),
        "metricMonitorOptions.forecast.horizonInHours=24 must project only 17.0 (< 50)"
    );

    // Percentile aggregation: 19 normal readings of 10.0 + 1 outlier spike of 1000.0.
    // P50 = 10.0 (must NOT trigger > 500, unlike the old Any Value fallback!); P95 = 59.5.
    let mut outlier_pts: Vec<Value> = (0..19)
        .map(|i| {
            json!({
                "timestamp": (now - ChronoDuration::minutes(20 - i)).to_rfc3339(),
                "value": 10.0
            })
        })
        .collect();
    outlier_pts.push(json!({ "timestamp": now.to_rfc3339(), "value": 1000.0 }));
    let outlier_resp = json!({
        "metricResult": [{ "alias": "a", "data": outlier_pts }],
        "metricViewConfig": { "queryConfigs": [{ "metricAliasData": { "metricVariable": "a" } }] }
    });
    let p50_filter = json!({
        "checkOn": "Metric Value",
        "filterType": "Greater Than",
        "value": 500,
        "metricMonitorOptions": { "metricAlias": "a" },
        "evaluateOverTimeOptions": {
            "evaluateOverTimeType": "Percentile",
            "percentile": 50
        }
    });
    assert!(
        judge_filter(
            JudgedMonitor {
                monitor_type: "Metrics",
                now
            },
            &outlier_resp,
            p50_filter.as_object().ok_or("p50")?
        )?
        .is_none(),
        "Percentile P50 must NOT fire on a single outlier spike"
    );
    // Exact linear interpolation check: P50 of [1, 2, 3, 4] is 2.5.
    let interp_resp = json!({
        "metricResult": [{ "alias": "a", "values": [1.0, 2.0, 3.0, 4.0] }]
    });
    let p50_gt_24 = json!({
        "checkOn": "Metric Value",
        "filterType": "Greater Than",
        "value": 2.4,
        "evaluateOverTimeOptions": { "evaluateOverTimeType": "Percentile", "percentile": 50 }
    });
    let p50_gt_26 = json!({
        "checkOn": "Metric Value",
        "filterType": "Greater Than",
        "value": 2.6,
        "evaluateOverTimeOptions": { "evaluateOverTimeType": "Percentile", "percentile": 50 }
    });
    assert!(judge_filter(
        JudgedMonitor {
            monitor_type: "Metrics",
            now
        },
        &interp_resp,
        p50_gt_24.as_object().ok_or("p50_gt_24")?
    )?
    .is_some());
    assert!(judge_filter(
        JudgedMonitor {
            monitor_type: "Metrics",
            now
        },
        &interp_resp,
        p50_gt_26.as_object().ok_or("p50_gt_26")?
    )?
    .is_none());
    Ok(())
}

#[tokio::test]
async fn audit5_live_clickhouse_dns_previous_check_snmp_anomaly_and_probe_scoped_windows(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let ch_reader = ClickHouseMonitorSeriesReader::new(ch.client.clone());
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let dns_monitor_id = Uuid::new_v4();
    let snmp_monitor_id = Uuid::new_v4();
    let web_monitor_id = Uuid::new_v4();
    let probe_a = Uuid::new_v4();
    let probe_b = Uuid::new_v4();
    let step_id = "step-live-a5";
    let empty_steps = json!({ "value": { "monitorStepsInstanceArray": [] } });

    // ------------------------------------------------------------------
    // A5-T7-05 (Live ClickHouse): DNS Record Value Previous Check answer change detection
    // ------------------------------------------------------------------
    let prev_dns_resp = json!({
        "isOnline": true,
        "dnsResponse": {
            "isOnline": true,
            "records": [{ "type": "A", "value": "93.184.216.34" }]
        }
    });
    let prev_pts_a = extract_monitor_metric_points(
        "DNS",
        project_id,
        dns_monitor_id,
        Some("DNS Live"),
        Some(probe_a),
        Some("Probe-A"),
        Some(step_id),
        &prev_dns_resp,
        now - ChronoDuration::minutes(2),
        7,
        &[],
    );
    // Probe B saw a different previous answer — must NOT leak into Probe A's check.
    let prev_dns_resp_b = json!({
        "isOnline": true,
        "dnsResponse": {
            "isOnline": true,
            "records": [{ "type": "A", "value": "198.51.100.77" }]
        }
    });
    let prev_pts_b = extract_monitor_metric_points(
        "DNS",
        project_id,
        dns_monitor_id,
        Some("DNS Live"),
        Some(probe_b),
        Some("Probe-B"),
        Some(step_id),
        &prev_dns_resp_b,
        now - ChronoDuration::minutes(1),
        7,
        &[],
    );
    ch_reader.write_monitor_metrics(&prev_pts_a).await?;
    ch_reader.write_monitor_metrics(&prev_pts_b).await?;

    let dns_change_step = json!({
        "id": step_id,
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "crit-dns-changed",
                        "name": "DNS Answer Changed",
                        "changeMonitorStatus": true,
                        "monitorStatusId": "degraded",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "DNS Record Value",
                            "filterType": "Not Equal To",
                            "evaluateOverTime": true,
                            "evaluateOverTimeOptions": {
                                "timeValueInMinutes": 10,
                                "evaluateOverTimeType": "Previous Check"
                            }
                        }]
                    }
                }]
            }
        }
    });
    let dns_step_map = dns_change_step.as_object().ok_or("dns step")?;
    let dns_ctx_a = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "DNS",
            now,
        },
        project_id,
        monitor_id: dns_monitor_id,
        probe_id: Some(probe_a),
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &empty_steps,
        keep_response_content: false,
        series_reader: Some(&ch_reader),
        criteria_in_effect: None,
        receiving_coverage: None,
    };

    // 1. Same answer on Probe A (even though Probe B saw 198.51.100.77) -> must NOT fire!
    let (v_same, _) = judge_step_async(&dns_ctx_a, dns_step_map, &prev_dns_resp).await?;
    assert!(
        v_same.first_met.is_none(),
        "unchanged DNS answer on Probe A must not fire (Probe B row must not leak)"
    );

    // 2. Changed answer on Probe A -> MUST fire naming both old and new answers!
    let changed_dns_resp = json!({
        "isOnline": true,
        "dnsResponse": {
            "isOnline": true,
            "records": [{ "type": "A", "value": "203.0.113.42" }]
        }
    });
    let (v_changed, _) = judge_step_async(&dns_ctx_a, dns_step_map, &changed_dns_resp).await?;
    let met_dns = v_changed
        .first_met
        .ok_or("expected DNS Record Value Previous Check to fire on answer change")?;
    assert_eq!(met_dns.criteria_id, "crit-dns-changed");
    assert!(
        met_dns.root_cause.contains("93.184.216.34") && met_dns.root_cause.contains("203.0.113.42"),
        "root cause should describe old and new DNS answers: {}",
        met_dns.root_cause
    );

    // 3. Current DNS check got NO answer (offline / empty records) -> must NOT fire!
    let empty_dns_resp = json!({
        "isOnline": false,
        "dnsResponse": { "isOnline": false, "records": [] }
    });
    let (v_no_ans, _) = judge_step_async(&dns_ctx_a, dns_step_map, &empty_dns_resp).await?;
    assert!(
        v_no_ans.first_met.is_none(),
        "DNS check with no answer must skip Previous Check comparison"
    );

    // ------------------------------------------------------------------
    // A5-T7-03 (Live ClickHouse): SNMP Interface Utilization Anomaly via ClickHouse history
    // ------------------------------------------------------------------
    // This hour a week and two weeks ago, a reading every five minutes. Of eth1 only the last week.
    let this_hour = now
        - ChronoDuration::minutes(i64::from(now.minute()))
        - ChronoDuration::seconds(i64::from(now.second()));
    let mut snmp_hist_pts = Vec::new();
    for (interface, weeks_ago) in [("eth0", 1), ("eth0", 2), ("eth1", 1)] {
        for reading in 0..12 {
            let hist_t =
                this_hour - ChronoDuration::weeks(weeks_ago) + ChronoDuration::minutes(5 * reading);
            snmp_hist_pts.push(MonitorMetricPoint {
                project_id,
                primary_entity_id: snmp_monitor_id,
                primary_entity_type: "Monitor",
                name: metric_names::SNMP_INTERFACE_UTILIZATION.to_string(),
                point_type: "Gauge",
                time: hist_t,
                value: 15.0 + (reading % 3) as f64,
                attributes: BTreeMap::from([
                    ("monitorStepId".to_string(), step_id.to_string()),
                    ("interfaceName".to_string(), interface.to_string()),
                ]),
                monitor_step_id: Some(step_id.to_string()),
                retention_days: 30,
            });
        }
    }
    ch_reader.write_monitor_metrics(&snmp_hist_pts).await?;

    let snmp_step = json!({
        "id": step_id,
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "crit-snmp-anom",
                        "name": "SNMP Util Anomaly",
                        "changeMonitorStatus": true,
                        "monitorStatusId": "degraded",
                        "filterCondition": "All",
                        "filters": [{
                            "checkOn": "SNMP Interface Utilization (in %)",
                            "filterType": "Anomalously High",
                            "snmpMonitorOptions": { "interfaceName": "*" },
                            "metricMonitorOptions": {
                                "anomalyDetection": {
                                    "sensitivity": "Medium",
                                    "windowDays": 14,
                                    "minSamples": 5
                                }
                            }
                        }]
                    }
                }]
            }
        }
    });
    let snmp_ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "Network Device",
            now,
        },
        project_id,
        monitor_id: snmp_monitor_id,
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &empty_steps,
        keep_response_content: false,
        series_reader: Some(&ch_reader),
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let snmp_step = snmp_step.as_object().ok_or("snmp step")?;
    for (interface, used, is_met, case) in [
        (
            "eth0",
            92.0,
            true,
            "far from the 16 % of the two weeks before",
        ),
        ("eth0", 17.0, false, "as it was in the two weeks before"),
        ("eth1", 92.0, false, "one week says too little of it"),
        ("eth9", 92.0, false, "nothing is known of it"),
    ] {
        let walk = json!({
            "isOnline": true,
            "snmpResponse": {
                "isOnline": true,
                "interfaces": [{ "name": interface, "utilizationPercent": used }]
            }
        });
        let (v_snmp, _) = judge_step_async(&snmp_ctx, snmp_step, &walk).await?;
        assert_eq!(
            v_snmp.first_met.as_ref().map(|m| m.criteria_id.as_str()),
            is_met.then_some("crit-snmp-anom"),
            "{interface} at {used} %: {case}"
        );
    }

    // ------------------------------------------------------------------
    // A5-T7-06 (Live ClickHouse): Multi-probe probeId scoping + match-history Count/Percentage/Previous Check
    // ------------------------------------------------------------------
    let mut rt_pts = Vec::new();
    for m in 0..5 {
        let t = now - ChronoDuration::minutes(4 - m);
        // Probe A: all slow (800ms) -> 5 matches
        rt_pts.push(MonitorMetricPoint {
            project_id,
            primary_entity_id: web_monitor_id,
            primary_entity_type: "Monitor",
            name: metric_names::RESPONSE_TIME.to_string(),
            point_type: "Sum",
            time: t,
            value: 800.0,
            attributes: BTreeMap::from([
                ("monitorStepId".to_string(), step_id.to_string()),
                ("probeId".to_string(), probe_a.to_string()),
            ]),
            monitor_step_id: Some(step_id.to_string()),
            retention_days: 7,
        });
        // Probe B: all fast (50ms) -> 0 matches
        rt_pts.push(MonitorMetricPoint {
            project_id,
            primary_entity_id: web_monitor_id,
            primary_entity_type: "Monitor",
            name: metric_names::RESPONSE_TIME.to_string(),
            point_type: "Sum",
            time: t,
            value: 50.0,
            attributes: BTreeMap::from([
                ("monitorStepId".to_string(), step_id.to_string()),
                ("probeId".to_string(), probe_b.to_string()),
            ]),
            monitor_step_id: Some(step_id.to_string()),
            retention_days: 7,
        });
    }
    ch_reader.write_monitor_metrics(&rt_pts).await?;

    let body_filter = json!({
        "checkOn": "Response Body",
        "filterType": "Contains",
        "value": "OUTAGE",
        "evaluateOverTime": true,
        "evaluateOverTimeOptions": {
            "timeValueInMinutes": 5,
            "evaluateOverTimeType": "Count",
            "countFilterType": "Greater Than Or Equal To",
            "countValue": 3
        }
    });
    let mh_key = match_history_filter_key(step_id, body_filter.as_object().ok_or("body filter")?);
    ch_reader
        .record_match_history(
            project_id,
            web_monitor_id,
            Some(probe_a),
            Some(step_id),
            &[
                (mh_key.clone(), true, now - ChronoDuration::minutes(4)),
                (mh_key.clone(), true, now - ChronoDuration::minutes(2)),
            ],
        )
        .await?;
    let web_step = json!({
        "id": step_id,
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "crit-web-count",
                        "name": "Repeated Outage Body & Latency",
                        "changeMonitorStatus": true,
                        "monitorStatusId": "offline",
                        "filterCondition": "All",
                        "filters": [
                            body_filter,
                            {
                                "checkOn": "Response Time (in ms)",
                                "filterType": "Greater Than",
                                "value": 500,
                                "evaluateOverTime": true,
                                "evaluateOverTimeOptions": {
                                    "timeValueInMinutes": 5,
                                    "evaluateOverTimeType": "Percentage",
                                    "countFilterType": "Greater Than Or Equal To",
                                    "countValue": 80
                                }
                            }
                        ]
                    }
                }]
            }
        }
    });
    let web_step_map = web_step.as_object().ok_or("web step")?;
    let outage_resp = json!({
        "isOnline": true,
        "responseCode": 200,
        "responseTimeInMs": 800.0,
        "responseBody": "service OUTAGE"
    });
    let web_ctx_a = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "Website",
            now,
        },
        project_id,
        monitor_id: web_monitor_id,
        probe_id: Some(probe_a),
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &empty_steps,
        keep_response_content: true,
        series_reader: Some(&ch_reader),
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (v_web_a, _) = judge_step_async(&web_ctx_a, web_step_map, &outage_resp).await?;
    assert_eq!(
        v_web_a.first_met.as_ref().map(|m| m.criteria_id.as_str()),
        Some("crit-web-count"),
        "Probe A (3/3 body matches + 100% slow over 5m) must fire"
    );

    let web_ctx_b = AsyncJudgeContext {
        probe_id: Some(probe_b),
        ..web_ctx_a
    };
    let (v_web_b, _) = judge_step_async(&web_ctx_b, web_step_map, &outage_resp).await?;
    assert!(
        v_web_b.first_met.is_none(),
        "Probe B (1 body match, 0% slow) must NOT fire from Probe A's rows"
    );
    Ok(())
}
