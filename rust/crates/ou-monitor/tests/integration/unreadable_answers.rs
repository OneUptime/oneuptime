//! A check whose target sent an answer that the probe could not read has failed: it takes the
//! monitor offline and opens its incident, which says why.

use super::records::{check_of, now, Node};
use super::series_records::{Fleet, KINDS};
use ou_db_pg::testing::fresh_pool;
use serde_json::{json, Value};
use std::error::Error;

/// What the probe says of such an answer.
const UNREADABLE: &str = "The database server sent an answer that the probe could not read.";

/// The criteria a new SQL Query monitor has, for its queries that fail or for those that ran.
fn criteria(node: &Node, ran: bool) -> Result<Value, Box<dyn Error>> {
    let (name, status, filter_type) = if ran {
        ("Online", "online", "True")
    } else {
        ("Offline", "offline", "False")
    };
    Ok(json!({
        "id": name,
        "name": name,
        "filterCondition": "All",
        "filters": [{ "checkOn": "SQL Is Online", "filterType": filter_type }],
        "changeMonitorStatus": true,
        "monitorStatusId": node.id(status)?,
        "createIncidents": !ran,
        "incidents": [{
            "id": "incident",
            "title": "The orders cannot be counted",
            "description": "",
            "incidentSeverityId": node.id("sevHigh")?,
            "autoResolveIncident": true,
        }],
    }))
}

#[tokio::test]
async fn a_check_whose_answer_cannot_be_read_opens_an_incident_that_says_so(
) -> Result<(), Box<dyn Error>> {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let criteria = [criteria(&node, false)?, criteria(&node, true)?];
    let fleet = Fleet::watched_by(pool.clone(), &node, "SQL Query", &criteria).await?;
    let check = |ran: bool| -> Result<Value, Box<dyn Error>> {
        let mut check = check_of(&node, fleet.monitor_id, ran, 12.5)?;
        let error = (!ran).then_some(UNREADABLE);
        check["failureCause"] = json!(error.unwrap_or_default());
        check["sqlQueryMonitorResponse"] = json!({ "isOnline": ran, "queryError": error });
        Ok(check)
    };

    let evaluator = &fleet.evaluator;
    let mut seen = Vec::new();
    for ran in [true, false, false, true] {
        let evaluation = evaluator
            .evaluate_probe_response(&check(ran)?, now()?)
            .await?;
        let mut open = 0;
        for kind in KINDS {
            open += fleet.open(kind).await?.len();
        }
        seen.push((evaluation.status_changed_to, open));
    }
    let (down, up) = (node.id("offline")?, node.id("online")?);
    assert_eq!(
        seen,
        [
            (None, 0),
            (Some(down.to_string()), 1),
            (None, 1),
            (Some(up.to_string()), 0)
        ]
    );
    let why: String = sqlx::query_scalar(r#"SELECT "rootCause" FROM "Incident""#)
        .fetch_one(&pool)
        .await?;
    assert!(why.contains(UNREADABLE), "{why}");
    Ok(())
}
