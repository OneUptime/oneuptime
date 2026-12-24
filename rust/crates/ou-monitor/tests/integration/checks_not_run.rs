//! A check that its probe could not run, because of an error in the probe's own code, says
//! nothing of the monitor: it opens and resolves nothing, and the monitor's log says why.

use super::records::{check_of, now, Node};
use super::series_records::{Fleet, KINDS};
use super::wave3_monitor_turn2::RecordingLogWriter;
use ou_db_pg::testing::fresh_pool;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

const NOT_RUN: &str = "The probe could not run this check because of an error in OneUptime's own \
    code. The error is in the probe's log: please report it.";

/// The criteria of a monitor that is down while nobody answers.
fn criteria(node: &Node, is_online: bool) -> Result<Value, Box<dyn Error>> {
    let (name, status, filter_type) = if is_online {
        ("Online", "online", "True")
    } else {
        ("Offline", "offline", "False")
    };
    Ok(json!({
        "id": name,
        "name": name,
        "filterCondition": "All",
        "filters": [{ "checkOn": "Is Online", "filterType": filter_type }],
        "changeMonitorStatus": true,
        "monitorStatusId": node.id(status)?,
        "createIncidents": !is_online,
        "incidents": [{
            "id": "incident",
            "title": "The shop is down",
            "description": "",
            "incidentSeverityId": node.id("sevHigh")?,
            "autoResolveIncident": true,
        }],
    }))
}

#[tokio::test]
async fn a_check_the_probe_could_not_run_opens_and_resolves_nothing() -> Result<(), Box<dyn Error>>
{
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let criteria = [criteria(&node, false)?, criteria(&node, true)?];
    let mut fleet = Fleet::watched_by(pool, &node, "API", &criteria).await?;
    let log = RecordingLogWriter::default();
    fleet.evaluator = fleet
        .evaluator
        .with_monitor_log_writer(Arc::new(log.clone()));
    let check = |is_online: bool| check_of(&node, fleet.monitor_id, is_online, 12.5);
    // As the probe reports it: a server from before reads that the monitor is down, and why.
    let not_run = || -> Result<Value, Box<dyn Error>> {
        let mut check = check(false)?;
        check["isNotRun"] = json!(true);
        check["failureCause"] = json!(NOT_RUN);
        Ok(check)
    };
    let mut open = Vec::new();
    for check in [not_run()?, check(false)?, not_run()?, check(true)?] {
        let evaluator = &fleet.evaluator;
        let evaluation = evaluator.evaluate_probe_response(&check, now()?).await?;
        let mut records = 0;
        for kind in KINDS {
            records += fleet.open(kind).await?.len();
        }
        open.push((evaluation.status_changed_to, records));
    }
    let (down, up) = (node.id("offline")?, node.id("online")?);
    assert_eq!(
        open,
        [
            (None, 0),
            (Some(down.to_string()), 1),
            (None, 1),
            (Some(up.to_string()), 0)
        ]
    );
    let mut said = Vec::new();
    for row in log.rows.lock().iter() {
        let body: Value = serde_json::from_str(row["logBody"].as_str().unwrap_or_default())?;
        if body["isNotEvaluated"] == true {
            let event = &body["evaluationSummary"]["events"][0];
            said.push((event["title"].clone(), event["message"].clone()));
        }
    }
    let title = json!("Not evaluated: the probe could not run this check");
    let message = json!(format!(
        "{NOT_RUN} This check opened and resolved nothing, and the monitor keeps its status."
    ));
    let expected = (title, message);
    assert_eq!(said, [expected.clone(), expected.clone()]);

    // The test of a monitor is given no verdict either.
    let (project, monitor, steps) = (Uuid::new_v4(), fleet.monitor_id, json!({}));
    let tested = fleet
        .evaluator
        .evaluate_monitor_test_response(project, monitor, "API", &steps, None, &not_run()?, now()?)
        .await?;
    assert_eq!(tested["criteriaMetId"], Value::Null);
    let event = &tested["evaluationSummary"]["events"][0];
    assert_eq!((event["title"].clone(), event["message"].clone()), expected);
    Ok(())
}
