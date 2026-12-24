//! What a monitor's log says of each filter of a check: what it found, and what was expected of
//! it when it is not met.
//!
//! `node_filter_texts.json` holds the texts of the Node.js server for checks of every monitor
//! type, with filters on everything that one can be judged by, met and not met, and the sentences
//! it gave the dashboard to word in each reader's language. `node_metric_texts.json` holds those
//! of filters on metrics that are not met.

use chrono::{DateTime, Utc};
use ou_monitor::criteria::{judge_step_async, AsyncJudgeContext, JudgedMonitor};
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const FILTERS: &str = include_str!("../fixtures/node_filter_texts.json");
const METRICS: &str = include_str!("../fixtures/node_metric_texts.json");

/// Where Node had no words for what a check found, it said only this of a filter that is not
/// met. What was found is said here.
const NOTHING_SAID: &str = " did not satisfy the configured condition (";

/// What is said on purpose in other words than Node's, which come first.
const OWN_WORDS: [(&str, &str); 5] = [
    // The disk that is full is named where the reader looks for it.
    (
        "Disk /data - Disk Usage (in %) on disk * was 95, above the 90 threshold.",
        "Disk Usage (in %) on disk /data was 95, above the 90 threshold.",
    ),
    // A group is named as every other series is, which each language has a sentence for.
    (
        "For region = (not set), service = cart: Log Count was 7, above the 5 threshold.",
        "region = (not set), service = cart - Log Count was 7, above the 5 threshold.",
    ),
    (
        "For service = cart: Span Count was 9, above the 5 threshold.",
        "service = cart - Span Count was 9, above the 5 threshold.",
    ),
    // Of the ports of a device the busiest is judged, which Node did not name.
    (
        "SNMP Interface Utilization (in %) was 88.5, above the 50 threshold.",
        "eth0 - SNMP Interface Utilization (in %) was 88.5, above the 50 threshold.",
    ),
    (
        "SNMP Interface Errors (per second) was 2.25, above the 1 threshold.",
        "eth0 - SNMP Interface Errors (per second) was 2.25, above the 1 threshold.",
    ),
];

/// What the log says of a criteria that has this filter alone.
async fn told(check: &Value, filter: &Value, now: DateTime<Utc>) -> Result<Value, Box<dyn Error>> {
    let step = json!({
        "id": check["check"]["monitorStepId"].as_str().unwrap_or("step"),
        "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": [{ "value": {
            "id": "criteria",
            "name": "criteria",
            "filterCondition": "Any",
            "filters": [filter]
        } }] } }
    });
    let steps = json!({ "value": { "monitorStepsInstanceArray": [{ "value": step }] } });
    let context = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: check["monitorType"].as_str().ok_or("a monitor type")?,
            now,
        },
        project_id: Uuid::nil(),
        monitor_id: Uuid::nil(),
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &steps,
        keep_response_content: check["keepResponseContent"] != false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let step = step.as_object().ok_or("a step")?;
    let (_, summary) = judge_step_async(&context, step, &check["check"]).await?;
    let mut summary = summary.to_json_value();
    let filter = summary.pointer_mut("/criteriaResults/0/filters/0");
    Ok(filter.ok_or("a filter in the log")?.take())
}

/// Whether `ours` says as much as Node's text of the same filter.
fn is_as_node_says(ours: &Value, node: &Value) -> bool {
    let (Some(text), Some(node_text)) = (ours["message"].as_str(), node["message"].as_str()) else {
        return false;
    };
    if let Some((_, expected)) = node_text.split_once(NOTHING_SAID) {
        return !text.contains(NOTHING_SAID)
            && text.ends_with(&format!("(expected {expected}"))
            && text.len() > expected.len() + "(expected ".len();
    }
    if OWN_WORDS.contains(&(node_text, text)) {
        return true;
    }
    text == node_text && (node["sentence"].is_null() || node["sentence"] == ours["messageSentence"])
}

/// Only profiles of one unit add up to a share. A monitor that reads every kind of profile judges
/// one of them then, and says which.
#[tokio::test]
async fn a_share_is_told_with_the_kind_of_profile_that_it_is_of() -> TestResult {
    let not_met = "(expected to be greater than 50).";
    for (read, left_out, kind, was) in [
        (
            json!(["cpu", "process_cpu"]),
            json!([]),
            "CPU time",
            "\"render\" was 45% of the window's CPU time (800 samples).",
        ),
        (
            json!(["inuse_space"]),
            json!(["cpu", "goroutine"]),
            "memory in use",
            "\"render\" was 45% of the window's memory in use (800 samples). In another unit, so \
             left out: CPU time, goroutines.",
        ),
        // One kind, in nanoseconds from an SDK and as a number of samples from eBPF.
        (
            json!(["cpu"]),
            json!(["samples"]),
            "CPU time",
            "\"render\" was 45% of the window's CPU time (800 samples). In another unit, so left \
             out: \"samples\".",
        ),
        (
            json!(["alloc_objects", "goroutine"]),
            json!([]),
            "alloc_objects, goroutines",
            "\"render\" was 45% of the window's \"alloc_objects\", goroutines (800 samples).",
        ),
    ] {
        let check = json!({
            "monitorType": "Profiles",
            "check": { "profileCount": 9, "functionShare": {
                "functionName": "render", "sharePercent": 45, "windowSampleCount": 800,
                "profileTypes": read, "leftOutProfileTypes": left_out,
            } },
        });
        let above = |threshold: u32| {
            json!({
                "checkOn": "Function Share (in %)", "filterType": "Greater Than",
                "value": threshold,
            })
        };
        let met = told(&check, &above(30), Utc::now()).await?;
        assert_eq!(
            met["message"],
            format!("{kind} - Function Share (in %) was 45, above the 30 threshold.")
        );
        let other = told(&check, &above(50), Utc::now()).await?;
        assert_eq!(other["message"], format!("{was} {not_met}"));
    }
    Ok(())
}

/// Issue #18715: a probe that cannot send pings connects to a port of the device instead.
#[tokio::test]
async fn a_connection_made_in_place_of_a_ping_has_no_time_and_no_loss_to_tell() -> TestResult {
    for is_reachable in [true, false] {
        let check = json!({
            "monitorType": "Network Device",
            "check": {
                "isOnline": is_reachable,
                "pingResponse": { "isReachable": is_reachable },
                "pingFallback": { "port": 80, "cause": "no-icmp-on-probe", "reason": "" },
            },
        });
        for (check_on, was) in [
            (
                "ICMP Response Time (in ms)",
                "ICMP response time was not recorded.",
            ),
            (
                "ICMP Packet Loss (in %)",
                "ICMP packet loss was not recorded.",
            ),
        ] {
            let filter = json!({ "checkOn": check_on, "filterType": "Less Than", "value": 1 });
            let told = told(&check, &filter, Utc::now()).await?;
            assert_eq!(told["met"], false, "{told}");
            let expected = format!("{was} (expected to be less than 1).");
            assert_eq!(told["message"], expected, "{is_reachable}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_log_says_what_each_filter_found_and_what_was_expected() -> TestResult {
    let (mut judged, mut others) = (0, Vec::new());
    for texts in [FILTERS, METRICS] {
        let node: Value = serde_json::from_str(texts)?;
        let now = node["judgedAt"].as_str().ok_or("a time")?;
        let now = DateTime::parse_from_rfc3339(now)?.to_utc();
        for check in node["checks"].as_array().ok_or("the checks")? {
            for case in check["filters"].as_array().ok_or("the filters")? {
                let ours = told(check, &case["filter"], now).await?;
                judged += 1;
                if ours["met"] != case["met"] || !is_as_node_says(&ours, case) {
                    others.push(format!(
                        "{} / {} / {}\n  ours: {} {} {}\n  Node: {} {} {}",
                        check["monitorType"],
                        check["name"],
                        case["filter"],
                        ours["met"],
                        ours["message"],
                        ours["messageSentence"],
                        case["met"],
                        case["message"],
                        case["sentence"]
                    ));
                }
            }
        }
    }
    assert_eq!(judged, 635 + 76);
    assert!(
        others.is_empty(),
        "{} differ:\n{}",
        others.len(),
        others.join("\n")
    );
    Ok(())
}
