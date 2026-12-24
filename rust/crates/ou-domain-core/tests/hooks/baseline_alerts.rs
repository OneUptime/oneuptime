//! "Enable Baseline Alerts" of a list of hosts: the Dashboard's one click creates a monitor for
//! each rule, and the next time it asks which of the rules exist (#17463).
//!
//! What it creates and asks is what its own code writes to `recommended_monitors.json.gz`, and
//! `packages/Common/Tests/App/Dashboard/FleetBaselineAlerts.test.tsx` holds the panel to that.

use crate::api::{id_of, ok, Api, Res};
use axum::http::Method;
use flate2::read::GzDecoder;
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use std::io::Read;
use uuid::Uuid;

const RECOMMENDED: &[u8] = include_bytes!("../fixtures/recommended_monitors.json.gz");

/// The ids the rules carry there: where the Dashboard is open, those of the project.
const OPERATIONAL: Uuid = Uuid::from_u128(0x1000_0000_0000_4000_8000_0000_0000_0001);
const OFFLINE: Uuid = Uuid::from_u128(0x1000_0000_0000_4000_8000_0000_0000_0002);
const INCIDENT_SEVERITY: Uuid = Uuid::from_u128(0x1000_0000_0000_4000_8000_0000_0000_0003);
const ALERT_SEVERITY: Uuid = Uuid::from_u128(0x1000_0000_0000_4000_8000_0000_0000_0004);

/// The project's statuses and severities, which the rules' criteria name.
async fn statuses_and_severities(api: &Api) -> Res<()> {
    for (id, name, priority) in [(OPERATIONAL, "Operational", 1), (OFFLINE, "Offline", 2)] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus"
                 (_id, version, "projectId", name, slug, color, priority, "isOperationalState", "isOfflineState")
               VALUES ($1, 1, $2, $3, lower($3), '#2ab57d', $4, $4 = 1, $4 = 2)"#,
        )
        .bind(id)
        .bind(api.project)
        .bind(name)
        .bind(priority)
        .execute(&api.pool)
        .await?;
    }
    for (table, id) in [
        ("IncidentSeverity", INCIDENT_SEVERITY),
        ("AlertSeverity", ALERT_SEVERITY),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r##"INSERT INTO "{table}" (_id, version, "projectId", name, slug, color, "order")
                VALUES ($1, 1, $2, 'Critical', 'critical', '#e25c5c', 1)"##
        )))
        .bind(id)
        .bind(api.project)
        .execute(&api.pool)
        .await?;
    }
    Ok(())
}

/// Which of the rules exist, and the monitor of each.
async fn covered(api: &Api, rules: &[Value]) -> Res<Value> {
    let question = |rule: &Value| {
        json!({
            "key": rule["key"],
            "monitorType": rule["monitorType"],
            "fingerprints": rule["fingerprints"],
        })
    };
    let questions: Vec<Value> = rules.iter().map(question).collect();
    let uri = "/api/monitor/recommendation-coverage";
    let asked = Some(json!({ "questions": questions }));
    Ok(ok(api.ask(Method::POST, uri, asked).await?)["covered"].take())
}

#[tokio::test]
async fn baseline_alerts_are_active_once_they_are_enabled() -> Res<()> {
    let api = or_skip!(Api::start(|_| Ok(())).await?).with_domain_routes();
    statuses_and_severities(&api).await?;

    let mut text = String::new();
    GzDecoder::new(RECOMMENDED).read_to_string(&mut text)?;
    let mut rules: Vec<Value> = serde_json::from_str::<Value>(&text)?["recommended"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    rules.retain(|rule| {
        let key = rule["key"].as_str();
        key.is_some_and(|key| key.starts_with("fleet Host:"))
    });
    assert_eq!(rules.len(), 4);

    assert_eq!(covered(&api, &rules).await?, json!({}));
    let mut made = Map::new();
    for rule in &rules {
        let monitor = json!({
            "name": rule["key"],
            "monitorType": rule["monitorType"],
            "monitorSteps": rule["monitorSteps"],
            "currentMonitorStatusId": OPERATIONAL,
        });
        let monitor = ok(api.create("monitor", monitor).await?);
        let key = rule["key"].as_str().unwrap_or_default();
        made.insert(key.to_string(), json!(id_of(&monitor)));
    }
    assert_eq!(covered(&api, &rules).await?, Value::Object(made));
    Ok(())
}
