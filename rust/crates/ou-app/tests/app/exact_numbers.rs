//! A number comes back as it was sent, to its last digit, as it did from the Node release.

use std::time::Duration;

use axum::http::StatusCode;
use axum::Router;
use chrono::Utc;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::relation_id;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, Services,
    TestResult, LIMIT,
};

/// The threshold of a recommended monitor, "File System Near Full": 0.1 * 1.1 in a browser.
const THRESHOLD: f64 = 0.11000000000000001;

/// An average, which seldom ends before its seventeenth digit.
const AVERAGE: f64 = 1234.5678901234567;

/// The project's owner in a browser.
struct Owner<'a> {
    server: &'a Router,
    headers: [(&'a str, &'a str); 2],
}

impl Owner<'_> {
    /// What the API answers to `body` at `path`.
    async fn ask(&self, path: &str, body: Value) -> TestResult<Value> {
        let answer = post_json(self.server, path, &body, &self.headers).await?;
        assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
        answer.json()
    }

    /// Creates a record and reads its `column` back.
    async fn kept(&self, path: &str, record: Value, column: &str) -> TestResult<Value> {
        let made = self.ask(path, json!({ "data": record })).await?;
        let id = made["_id"].as_str().ok_or("the record has no id")?;
        let select = json!({ "select": { column: true } });
        let mut read = self.ask(&format!("{path}/{id}/get-item"), select).await?;
        Ok(read[column].take())
    }

    /// The value of the first point of the metric `name`, once there is one.
    async fn measured(&self, name: &str) -> TestResult<Value> {
        let asked = json!({ "query": { "name": name }, "select": { "value": true } });
        let arrives = async {
            loop {
                let mut read = self.ask("/api/metrics/get-list", asked.clone()).await?;
                if let Some(point) = read["data"].get_mut(0) {
                    return Ok(point["value"].take());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(LIMIT, arrives).await?
    }
}

#[test]
fn a_threshold_and_a_metric_come_back_to_their_last_digit() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let Some((clickhouse, _)) = fresh_clickhouse_tables(&["MetricItemV3"]).await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[("CLICKHOUSE_DATABASE", clickhouse.database())]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus"
                 ("version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES (1, $1, 'Operational', $1::text, '#00ff00', 1, TRUE)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        let project = project.to_string();
        let owner = Owner {
            server: &server.router,
            headers: [("cookie", &cookie), ("tenantid", &project)],
        };

        let filter = json!({
            "checkOn": "Metric Value", "filterType": "Greater Than Or Equal To", "value": THRESHOLD,
        });
        let criteria = json!({ "id": "healthy", "filterCondition": "Any", "filters": [filter] });
        let criteria = json!({ "_type": "MonitorCriteriaInstance", "value": criteria });
        let criteria = json!({
            "_type": "MonitorCriteria",
            "value": { "monitorCriteriaInstanceArray": [criteria] },
        });
        let step = json!({ "id": "step", "monitorCriteria": criteria });
        let steps = json!([{ "_type": "MonitorStep", "value": step }]);
        let monitor = json!({
            "projectId": project,
            "name": "File System Near Full",
            "monitorType": "Storage Array",
            "monitorSteps": {
                "_type": "MonitorSteps",
                "value": { "monitorStepsInstanceArray": steps },
            },
        });
        let steps = owner.kept("/api/monitor", monitor, "monitorSteps").await?;
        let threshold = steps
            .pointer("/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value/filters/0/value")
            .ok_or_else(|| format!("no threshold in {steps}"))?;

        let key = json!({ "projectId": project, "name": "Collector" });
        let path = "/api/telemetry-ingestion-key";
        let key = owner.kept(path, key, "secretKey").await?;
        let key = relation_id::read(&key).ok_or("the owner is not shown the key")?;
        let now = Utc::now().timestamp_nanos_opt().ok_or("no time")?;
        let point = json!({ "timeUnixNano": now.to_string(), "asDouble": AVERAGE });
        let metric = json!({ "name": "queue.wait", "gauge": { "dataPoints": [point] } });
        let sent = json!({ "resourceMetrics": [{ "scopeMetrics": [{ "metrics": [metric] }] }] });
        let token = [("x-oneuptime-token", key.as_str())];
        let taken = post_json(&server.router, "/otlp/v1/metrics", &sent, &token).await?;
        assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
        let average = owner.measured("queue.wait").await?;

        assert_eq!((threshold, &average), (&json!(THRESHOLD), &json!(AVERAGE)));
        Ok(())
    })
}
