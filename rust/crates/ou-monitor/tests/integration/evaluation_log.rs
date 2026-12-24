//! What the log of a monitor tells of its checks: which criteria were judged, how many probes
//! agree, and what a check did to the status, the incidents and the alerts.

use crate::complete_monitoring::{
    attach_probe, build_evaluator_and_store, ids_of_project, seed_monitor, seed_probe_row,
    seed_project_fixture,
};
use crate::wave3_monitor_turn2::RecordingLogWriter;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// A shop that is offline, slow or online. One that is offline opens an incident that resolves on
/// its own, and an alert that does not.
fn steps_of_shop() -> Value {
    let criteria = |id: &str, name: &str, filter: Value, more: Value| {
        let mut value = json!({
            "id": id, "name": name, "filterCondition": "All", "filters": [filter],
            "changeMonitorStatus": false, "createIncidents": false, "createAlerts": false,
        });
        if let (Some(value), Some(more)) = (value.as_object_mut(), more.as_object()) {
            value.extend(more.clone());
        }
        json!({ "_type": "MonitorCriteriaInstance", "value": value })
    };
    let is_online = |answer: &str| json!({ "checkOn": "Is Online", "filterType": answer });
    let offline = json!({
        "changeMonitorStatus": true,
        "monitorStatusId": "22222222-2222-4222-8222-222222222222",
        "createIncidents": true,
        "incidents": [{
            "id": "incident", "title": "The shop is offline", "description": "",
            "incidentSeverityId": "33333333-3333-4333-8333-333333333333",
            "autoResolveIncident": true,
        }],
        "createAlerts": true,
        "alerts": [{
            "id": "alert", "title": "Look at the shop", "description": "",
            "alertSeverityId": "44444444-4444-4444-8444-444444444444",
            "autoResolveAlert": false,
        }],
    });
    let slow = json!({
        "checkOn": "Response Time (in ms)", "filterType": "Greater Than", "value": 1000
    });
    let online = json!({
        "changeMonitorStatus": true,
        "monitorStatusId": "11111111-1111-4111-8111-111111111111",
    });
    let criteria = [
        criteria("offline", "Shop is offline", is_online("False"), offline),
        criteria("slow", "Shop is slow", slow, json!({})),
        criteria("online", "Shop is online", is_online("True"), online),
    ];
    json!({ "_type": "MonitorSteps", "value": {
        "defaultMonitorStatusId": "11111111-1111-4111-8111-111111111111",
        "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "step",
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": criteria
            } }
        } }]
    } })
}

/// The id of the monitor's one record in `table`, which gets a number as a project gives it.
async fn number_record(pool: &PgPool, table: &str, number: i32) -> Result<Uuid, sqlx::Error> {
    let column = table.to_lowercase();
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table}" SET "{column}Number" = $1, "{column}NumberWithPrefix" = $2
           RETURNING "_id""#
    )))
    .bind(number)
    .bind(format!("#{number}"))
    .fetch_one(pool)
    .await
}

/// What the log's last row tells: whether each criteria was met, or why it was not judged, and
/// each event's kind and title.
fn told(log: &RecordingLogWriter) -> Result<(Value, Value, Value), Box<dyn Error + Send + Sync>> {
    let rows = log.rows.lock();
    let row = rows.last().ok_or("a row of the log")?;
    let body: Value = serde_json::from_str(row["logBody"].as_str().ok_or("a body")?)?;
    let summary = &body["evaluationSummary"];
    let of_each = |list: &Value, read: &dyn Fn(&Value) -> Value| -> Value {
        list.as_array().into_iter().flatten().map(read).collect()
    };
    let criteria = of_each(
        &summary["criteriaResults"],
        &|one| match &one["skipCause"] {
            Value::Null => one["met"].clone(),
            cause => cause.clone(),
        },
    );
    let events = of_each(&summary["events"], &|one| {
        json!([one["type"], one["title"]])
    });
    Ok((criteria, events, summary["events"].clone()))
}

#[tokio::test]
async fn the_log_tells_what_each_check_did() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let log = RecordingLogWriter::default();
    let evaluator = evaluator.with_monitor_log_writer(Arc::new(log.clone()));
    let steps = ids_of_project(&seeded, &steps_of_shop())?;
    let both = Some(2);
    let monitor = seed_monitor(&pool, &store, &seeded, "API", steps, both, true).await?;
    let mut probes = Vec::new();
    for name in ["Ohio", "Frankfurt"] {
        let probe = seed_probe_row(&pool, seeded.project_id, name, "connected", false).await?;
        attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;
        probes.push(probe);
    }
    let mut at = Utc::now();
    let mut check = |probe: usize, is_online: bool, milliseconds: u32| {
        at += Duration::seconds(5);
        let check = json!({
            "monitorId": monitor, "probeId": probes[probe], "monitorStepId": "step",
            "isOnline": is_online, "responseTimeInMs": milliseconds,
        });
        (check, at)
    };
    let was_first = "earlier-criterion-matched";
    let (offline, online) = (
        json!([true, was_first, was_first]),
        json!([false, false, true]),
    );
    let agreement = json!(["probe-agreement", "Probe Agreement Check"]);
    let is_met = |name: &str| json!(["criteria-met", format!("Criteria met: {name}")]);
    let is_not_met = |name: &str| json!(["criteria-not-met", format!("Criteria not met: {name}")]);
    let updated = json!(["monitor-status-changed", "Monitor status updated"]);

    // One probe of two finds it offline: nothing is opened, and the log says what it waits for.
    let (offline_in_ohio, now) = check(0, false, 20);
    evaluator
        .evaluate_probe_response(&offline_in_ohio, now)
        .await?;
    let (criteria, events, whole) = told(&log)?;
    assert_eq!(criteria, offline);
    assert_eq!(events, json!([is_met("Shop is offline"), agreement]));
    assert_eq!(
        whole[1]["message"],
        "Probe agreement not reached: 1/2 probes agree (2 active probes total). Skipping status \
         change."
    );
    assert_eq!(
        whole[0]["message"],
        "All filters met.\n- Is Online is false."
    );

    // The second one agrees: the status changes, then an incident and an alert open.
    let (offline_in_frankfurt, now) = check(1, false, 20);
    evaluator
        .evaluate_probe_response(&offline_in_frankfurt, now)
        .await?;
    let (criteria, events, whole) = told(&log)?;
    assert_eq!(criteria, offline);
    assert_eq!(
        events,
        json!([
            is_met("Shop is offline"),
            agreement,
            updated,
            ["incident-created", "Incident created: The shop is offline"],
            ["alert-created", "Alert created: Look at the shop"],
        ])
    );
    assert_eq!(
        whole[1]["message"],
        "Probe agreement reached: 2/2 probes agree (2 active probes total)."
    );
    let incident = json!(number_record(&pool, "Incident", 12).await?);
    let alert = json!(number_record(&pool, "Alert", 7).await?);
    assert_eq!(whole[2]["relatedCriteriaId"], "offline");
    assert_eq!(whole[3]["relatedIncidentId"], incident);
    assert_eq!(whole[3]["relatedCriteriaId"], "offline");
    assert_eq!(whole[4]["relatedAlertId"], alert);

    // Still offline: both are left open, and the log names them.
    let (offline_in_ohio, now) = check(0, false, 20);
    evaluator
        .evaluate_probe_response(&offline_in_ohio, now)
        .await?;
    let (_, events, whole) = told(&log)?;
    assert_eq!(
        events,
        json!([
            is_met("Shop is offline"),
            agreement,
            [
                "incident-skipped",
                "Incident already active: The shop is offline"
            ],
            ["alert-skipped", "Alert already active: Look at the shop"],
        ])
    );
    assert_eq!(whole[2]["relatedIncidentId"], incident);
    assert_eq!(whole[2]["relatedIncidentNumber"], 12);
    assert_eq!(whole[2]["relatedIncidentNumberWithPrefix"], "#12");
    assert_eq!(whole[3]["relatedAlertNumber"], 7);

    // Both find it online again: the incident resolves with its number, the alert stays.
    let (online_in_ohio, now) = check(0, true, 20);
    evaluator
        .evaluate_probe_response(&online_in_ohio, now)
        .await?;
    let (online_in_frankfurt, now) = check(1, true, 20);
    evaluator
        .evaluate_probe_response(&online_in_frankfurt, now)
        .await?;
    let (criteria, events, whole) = told(&log)?;
    assert_eq!(criteria, online);
    assert_eq!(
        events,
        json!([
            is_not_met("Shop is offline"),
            is_not_met("Shop is slow"),
            is_met("Shop is online"),
            agreement,
            updated,
            [
                "incident-resolved",
                "Incident resolved: The shop is offline"
            ],
        ])
    );
    assert_eq!(whole[5]["relatedIncidentId"], incident);
    assert_eq!(whole[5]["relatedIncidentNumber"], 12);

    // Both find it slow, which sets no status: a later criteria does.
    let (slow_in_ohio, now) = check(0, true, 1500);
    evaluator
        .evaluate_probe_response(&slow_in_ohio, now)
        .await?;
    let (slow_in_frankfurt, now) = check(1, true, 1500);
    evaluator
        .evaluate_probe_response(&slow_in_frankfurt, now)
        .await?;
    let (criteria, events, whole) = told(&log)?;
    assert_eq!(criteria, json!([false, true, true]));
    assert_eq!(
        events,
        json!([
            is_not_met("Shop is offline"),
            is_met("Shop is slow"),
            is_met("Shop is online"),
            agreement,
            agreement,
        ])
    );
    assert_eq!(
        whole[4]["message"],
        "Probe agreement on the monitor's status reached: 2/2 probes agree (2 active probes total)."
    );

    // The check kept with the incident says what had happened by then.
    let created: Value = sqlx::query_scalar(r#"SELECT "createdStateLog" FROM "Incident""#)
        .fetch_one(&pool)
        .await?;
    let kept = created["evaluationSummary"]["events"].as_array();
    let kept: Vec<&Value> = kept
        .into_iter()
        .flatten()
        .map(|event| &event["type"])
        .collect();
    assert_eq!(
        kept,
        ["criteria-met", "probe-agreement", "monitor-status-changed"]
    );
    Ok(())
}

/// Issue #18807: whoever reads the monitor reads its log, and not all of them may open a private
/// incident. The log names that by its number, from the check on that opens it.
#[tokio::test]
async fn the_log_names_a_private_incident_by_its_number() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let log = RecordingLogWriter::default();
    let evaluator = evaluator.with_monitor_log_writer(Arc::new(log.clone()));
    let mut steps = ids_of_project(&seeded, &steps_of_shop())?;
    let offline = &mut steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
        ["value"]["monitorCriteriaInstanceArray"][0]["value"];
    offline["incidents"][0]["isPrivate"] = json!(true);
    let monitor = seed_monitor(&pool, &store, &seeded, "API", steps, None, true).await?;
    let probe = seed_probe_row(&pool, seeded.project_id, "Ohio", "connected", false).await?;
    attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;

    let opened = Utc::now();
    for (after, is_online, expected) in [
        (
            0,
            false,
            json!([
                "Incident created: private incident",
                "Alert created: Look at the shop",
            ]),
        ),
        (
            5,
            false,
            json!([
                "Incident already active: private incident #12",
                "Alert already active: Look at the shop",
            ]),
        ),
        (10, true, json!(["Incident resolved: private incident #12"])),
    ] {
        let check = json!({
            "monitorId": monitor, "probeId": probe, "monitorStepId": "step",
            "isOnline": is_online, "responseTimeInMs": 20,
        });
        evaluator
            .evaluate_probe_response(&check, opened + Duration::seconds(after))
            .await?;
        let (_, _, events) = told(&log)?;
        let of_records: Value = events
            .as_array()
            .into_iter()
            .flatten()
            .filter(|event| {
                event["relatedIncidentId"].is_string() || event["relatedAlertId"].is_string()
            })
            .map(|event| event["title"].clone())
            .collect();
        assert_eq!(of_records, expected);
        number_record(&pool, "Incident", 12).await?;
    }
    let log = json!(*log.rows.lock()).to_string();
    assert!(!log.contains("The shop is offline"), "{log}");
    Ok(())
}
