//! A probe's check judged against a step's criteria, pinned to what Node's
//! `MonitorCriteriaEvaluator` answers: `tests/fixtures/node_criteria_verdicts.json`
//! holds, for each monitor type's default criteria and some written ones,
//! what Node's own code gave (run with ts-node) for a set of checks: the
//! filters met (`isMonitorInstanceCriteriaFiltersMet`) and the root cause
//! (`processMonitorStep` on a step holding that criteria alone).

use chrono::{DateTime, TimeZone, Utc};
use ou_monitor::criteria::{
    convert_to_number, format_milliseconds, js_number, judge_certificate_filter, judge_criteria,
    judge_step, redact_destination, JudgedMonitor, NotJudged, REQUEST_MONITOR_TYPES,
    SSL_CERTIFICATE,
};
use serde_json::{json, Map, Value};
use std::error::Error;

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

#[test]
fn judges_checks_as_node_does() -> TestResult {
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
        let criteria = case["criteriaInstance"]["value"]
            .as_object()
            .ok_or("a criteria")?;
        let response = &case["probeResponse"];
        let label = format!(
            "{monitor_type} / {} / {}",
            case["response"], case["criteria"]
        );

        let met = judge_criteria(monitor, response, criteria)?;
        assert_eq!(met.as_deref(), case["filtersMet"].as_str(), "{label}");

        // The same criteria alone in the monitor's step: Node's root cause.
        let mut step = default_step(monitor_type)?;
        step.insert(
            "monitorCriteria".to_string(),
            json!({"_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [case["criteriaInstance"].clone()]
            }}),
        );
        let verdict = judge_step(monitor, &step, response)?;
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

#[test]
fn the_first_criteria_met_decides_and_a_later_one_may_set_the_status() -> TestResult {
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
    let verdict = judge_step(monitor, &step, &json!({"isOnline": true}))?;
    let ids =
        |met: Option<&ou_monitor::criteria::MetCriteria>| met.map(|met| met.criteria_id.clone());
    assert_eq!(ids(verdict.first_met.as_ref()), Some("note".to_string()));
    assert_eq!(ids(verdict.status_met.as_ref()), Some("status".to_string()));
    assert_eq!(verdict.met.len(), 1);

    // Nothing met: no verdict.
    let verdict = judge_step(monitor, &step, &json!({"isOnline": false}))?;
    assert_eq!(verdict, Default::default());
    Ok(())
}

#[test]
fn leaves_unjudged_what_node_judges_with_more_than_the_check() {
    let monitor = JudgedMonitor {
        monitor_type: "Website",
        now: Utc::now(),
    };
    let criteria = |filter: Value| {
        json!({"filters": [filter]})
            .as_object()
            .cloned()
            .unwrap_or_default()
    };
    let over_time = criteria(
        json!({"checkOn": "Response Time (in ms)", "filterType": "Greater Than",
        "value": 5, "evaluateOverTime": true, "evaluateOverTimeOptions": {"timeValueInMinutes": 5}}),
    );
    assert!(matches!(
        judge_criteria(monitor, &json!({}), &over_time),
        Err(NotJudged(_))
    ));
    let script = criteria(json!({"checkOn": "JavaScript Expression", "value": "true"}));
    assert!(judge_criteria(monitor, &json!({}), &script).is_err());
    let other_type = JudgedMonitor {
        monitor_type: "Manual",
        now: Utc::now(),
    };
    let plain = criteria(json!({"checkOn": "Is Online", "filterType": "True"}));
    assert!(judge_criteria(other_type, &json!({}), &plain).is_err());

    // Active hours are now evaluated synchronously by `judge_step`: a criteria
    // outside its active window is skipped cleanly (no `NotJudged` error).
    let mut step = Map::new();
    step.insert(
        "monitorCriteria".to_string(),
        json!({"value": {"monitorCriteriaInstanceArray": [
            {"value": {
                "id": "active-hours-crit",
                "activeHoursTimezone": "UTC",
                "activeHours": {"days": [0], "from": "08:00", "to": "09:00"},
                "filters": [{"checkOn": "Is Online", "filterType": "True"}]
            }}
        ]}}),
    );
    let active_hours_verdict = judge_step(monitor, &step, &json!({"isOnline": true}));
    assert!(active_hours_verdict.is_ok());
    let mut step = Map::new();
    step.insert(
        "monitorCriteria".to_string(),
        json!({"value": {"monitorCriteriaInstanceArray": [{"value": over_time}]}}),
    );
    assert!(judge_step(monitor, &step, &json!({})).is_err());

    // A criteria that keeps acting until its own recovery condition is met
    // (CriteriaRecovery) is judged with what Node stored of it.
    let mut step = Map::new();
    step.insert(
        "monitorCriteria".to_string(),
        json!({"value": {"monitorCriteriaInstanceArray": [{"value": {
            "filters": [{"checkOn": "Is Online", "filterType": "False"}],
            "recoveryFilters": [{"checkOn": "Is Online", "filterType": "True"}]
        }}]}}),
    );
    let held = judge_step(monitor, &step, &json!({"isOnline": true}));
    assert!(matches!(held, Err(NotJudged(reason)) if reason.contains("recovery condition")));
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
    assert_eq!(
        redact_destination("https://user:pw@example.com/a?token=x#f"),
        "https://user:[REDACTED]@example.com/a?[REDACTED]"
    );
    assert_eq!(
        redact_destination("https://token@example.com#frag"),
        "https://[REDACTED]@example.com#[REDACTED]"
    );
    assert_eq!(redact_destination("example.com"), "example.com");
}

const NODE_CERTIFICATE_FILTERS: &str = include_str!("../fixtures/node_certificate_filters.json");

#[test]
fn judges_certificate_filters_as_node_does() -> TestResult {
    // Node's SSLMonitorCriteria on each filter, with its clock held at `node_ran_at`.
    let cases: Vec<Value> = serde_json::from_str(NODE_CERTIFICATE_FILTERS)?;
    for case in &cases {
        let filter = case["filter"].as_object().ok_or("a filter")?;
        let found = judge_certificate_filter(&case["probeResponse"], filter, node_ran_at()?)?;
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
        invalid_finding.as_deref(),
        Some("SSL certificate is not valid: the certificate has been revoked by its issuer (reason: keyCompromise).")
    );

    let revoked_filter = json!({"checkOn": "Is Revoked Certificate", "filterType": "True"});
    let revoked_finding = judge_certificate_filter(
        &revoked,
        revoked_filter.as_object().ok_or("a filter")?,
        node_ran_at()?,
    )?;
    assert_eq!(
        revoked_finding.as_deref(),
        Some("SSL certificate has been revoked by its issuer (reason: keyCompromise).")
    );

    let pqc_filter = json!({"checkOn": "Supports Post-Quantum Key Exchange", "filterType": "True"});
    let pqc_finding = judge_certificate_filter(
        &revoked,
        pqc_filter.as_object().ok_or("a filter")?,
        node_ran_at()?,
    )?;
    assert_eq!(
        pqc_finding.as_deref(),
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

#[test]
fn judges_edge_values_as_node_does() -> TestResult {
    use ou_monitor::criteria::judge_request_filter;
    let judge = |response: Value, filter: Value| -> Result<Option<String>, Box<dyn Error>> {
        Ok(judge_request_filter(
            &response,
            filter.as_object().ok_or("a filter")?,
        )?)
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
    // A body that is neither text nor JSON is not read.
    assert_eq!(
        judge(
            json!({"responseBody": 5}),
            json!({"checkOn": "Response Body", "filterType": "Contains", "value": "5"})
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
