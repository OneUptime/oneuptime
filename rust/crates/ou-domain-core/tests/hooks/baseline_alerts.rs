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
    let status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus"
             (version, "projectId", name, slug, color, priority, "isOperationalState", "isOfflineState")
           VALUES (1, $1, 'Operational', 'operational', '#2ab57d', 1, TRUE, FALSE) RETURNING _id"#,
    )
    .bind(api.project)
    .fetch_one(&api.pool)
    .await?;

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
            "currentMonitorStatusId": status,
        });
        let monitor = ok(api.create("monitor", monitor).await?);
        let key = rule["key"].as_str().unwrap_or_default();
        made.insert(key.to_string(), json!(id_of(&monitor)));
    }
    assert_eq!(covered(&api, &rules).await?, Value::Object(made));
    Ok(())
}
