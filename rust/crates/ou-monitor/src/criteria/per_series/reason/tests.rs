//! What the Node.js server wrote into the alert and the incident of each series, group and part
//! (`node_series_causes.json`), and what is said otherwise here (`own`): a port is named with its
//! alias, and before what its counters show. One that is held until it recovers is told with its
//! own reading, where Node told the one of the whole check.

use super::*;
use serde::Deserialize;
use std::error::Error;

const NODE_CASES: &str = include_str!("../../../../tests/fixtures/node_series_causes.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeCases {
    judged_at: DateTime<Utc>,
    checks: Vec<NodeCheck>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeCheck {
    name: String,
    monitor_type: String,
    /// What the monitor reads, and what it groups that by.
    #[serde(default)]
    step: Map<String, Value>,
    check: Value,
    criteria: Vec<NodeCriteria>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeCriteria {
    name: String,
    /// The fingerprints of the series that it has an incident open for.
    #[serde(default)]
    open_for: Vec<String>,
    criteria: Map<String, Value>,
    series: Vec<NodeSeries>,
}

/// A series that met the criteria, and what its record opened with.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeSeries {
    labels: Map<String, Value>,
    root_cause: String,
    own: Option<String>,
}

async fn judged(
    of_check: &NodeCheck,
    of_criteria: &NodeCriteria,
    now: DateTime<Utc>,
) -> Result<StepVerdict, Box<dyn Error>> {
    let mut criteria = of_criteria.criteria.clone();
    for (key, value) in [
        ("id", json!("bad")),
        ("name", json!("Bad")),
        ("createIncidents", json!(true)),
        ("incidents", json!([{ "id": "incident" }])),
    ] {
        criteria.insert(key.to_string(), value);
    }
    let mut step = of_check.step.clone();
    step.insert("id".to_string(), json!("step"));
    let instances = json!([{ "value": criteria }]);
    step.insert(
        "monitorCriteria".to_string(),
        json!({ "value": { "monitorCriteriaInstanceArray": instances } }),
    );
    let steps = json!({ "value": { "monitorStepsInstanceArray": [{ "value": step }] } });
    let open = of_criteria.open_for.iter();
    let open = open.map(|series| ("bad".to_string(), series.clone()));
    let in_effect = CriteriaInEffect::from_open_with_series(None, [], open);
    let ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: &of_check.monitor_type,
            now,
        },
        project_id: Uuid::nil(),
        monitor_id: Uuid::nil(),
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: Some(&in_effect),
        receiving_coverage: None,
    };
    let (verdict, _) = judge_step_async(&ctx, &step, &of_check.check).await?;
    Ok(verdict)
}

/// Issue #18980: the alert and the incident of one series opened with the name of the criteria,
/// which is the same for all of them, and what was found for it stood below that.
#[tokio::test]
async fn the_record_of_a_series_opens_with_what_was_found_for_it() -> Result<(), Box<dyn Error>> {
    let cases: NodeCases = serde_json::from_str(NODE_CASES)?;
    let window = "2026-12-24 11:55:00 up to, but not including, 12:00:00 UTC";
    let mut wrong = Vec::new();
    let mut series = 0;
    for of_check in &cases.checks {
        for of_criteria in &of_check.criteria {
            let case = format!("{}, {}", of_check.name, of_criteria.name);
            let mut verdict = judged(of_check, of_criteria, cases.judged_at).await?;
            let of_status = verdict.first_met.as_ref().map(|met| met.root_cause.clone());
            verdict.name_window(window);

            let told = verdict.series_matches.iter();
            let told: Vec<(&Map<String, Value>, String)> = told
                .map(|one| (&one.labels, one.root_cause.clone()))
                .collect();
            let of_node = of_criteria.series.iter();
            let expected: Vec<(&Map<String, Value>, String)> = of_node
                .map(|one| {
                    let found = one.own.as_ref().unwrap_or(&one.root_cause);
                    (
                        &one.labels,
                        format!("{found}\n\n**Window Judged**: {window}"),
                    )
                })
                .collect();
            series += told.len();
            if told != expected {
                wrong.push(format!(
                    "{case}\n  here: {told:?}\n  expected: {expected:?}"
                ));
            }

            // The status of the monitor says which criteria was met, and by which series first.
            let of_status = of_status.ok_or_else(|| format!("{case}: no reason"))?;
            let opening =
                "\n**Created because the following criteria was met**:\n\n**Criteria Name**: Bad";
            if !of_status.starts_with(opening) || !of_status.contains("**Filter Conditions Met**: ")
            {
                wrong.push(format!("{case}\n  the status: {of_status}"));
            }
            let of_status = verdict.first_met.map(|met| met.root_cause);
            let last = format!("\n**Window Judged**: {window}\n");
            assert!(
                of_status.is_some_and(|said| said.ends_with(&last)),
                "{case}"
            );
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(series, 36);
    Ok(())
}
