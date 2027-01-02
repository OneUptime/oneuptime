//! How the log of a monitor names an incident or alert that not everybody may open who reads the
//! log (#18807).

use crate::complete_monitoring::{
    build_evaluator_and_store, seed_monitor, seed_project_fixture, single_criteria_steps,
};
use crate::wave3_monitor_turn2::RecordingLogWriter;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// Gives the one record in `table` its number, and says whether it is private, or leaves that
/// unset.
async fn number_record(
    pool: &PgPool,
    table: &str,
    named: &str,
    is_private: Option<bool>,
) -> TestResult {
    let column = table.to_lowercase();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table}" SET "{column}Number" = 7, "{column}NumberWithPrefix" = $1,
               "isPrivate" = $2"#
    )))
    .bind(named)
    .bind(is_private)
    .execute(pool)
    .await?;
    Ok(())
}

/// What the log's last row says of incidents and alerts.
fn said_of_records(log: &RecordingLogWriter) -> TestResult<Vec<String>> {
    let rows = log.rows.lock();
    let row = rows.last().ok_or("a row of the log")?;
    let body: Value = serde_json::from_str(row["logBody"].as_str().ok_or("a body")?)?;
    let events = body["evaluationSummary"]["events"].as_array();
    let is_of_a_record = |event: &&Value| {
        event["relatedIncidentId"].is_string() || event["relatedAlertId"].is_string()
    };
    let titles = events.into_iter().flatten().filter(is_of_a_record);
    Ok(titles
        .filter_map(|event| event["title"].as_str())
        .map(str::to_string)
        .collect())
}

/// An email that comes again names what it opened, and a reply what it was added to.
#[tokio::test]
async fn what_an_email_opened_is_named_by_its_number_when_it_is_private() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let log = RecordingLogWriter::default();
    let evaluator = evaluator.with_monitor_log_writer(Arc::new(log.clone()));

    let failed = json!([{
        "checkOn": "Email Subject", "filterType": "Contains", "value": "failed",
    }]);
    let mut steps = single_criteria_steps("step", "failed", &seeded, failed, None);
    let criteria = &mut steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
        ["value"]["monitorCriteriaInstanceArray"][0]["value"];
    criteria["openForEveryEmail"] = json!(true);
    criteria["incidents"][0]["title"] = json!("The payroll export failed");
    criteria["createAlerts"] = json!(true);
    criteria["alerts"] = json!([{
        "id": "alert", "title": "Run the payroll export again", "description": "",
    }]);
    let monitor = seed_monitor(&pool, &store, &seeded, "Incoming Email", steps, None, true).await?;

    let start = Utc::now();
    let mut emails = 0;
    let mut email = |id: &str, answers: &str| {
        emails += 1;
        let at = start + Duration::seconds(5 * emails);
        let email = json!({
            "monitorId": monitor, "emailFrom": "payroll@example.com",
            "emailTo": "monitor@example.com", "emailSubject": "The export failed",
            "emailBody": "See the log.", "emailReceivedAt": at,
            "emailHeaders": { "message-id": id, "in-reply-to": answers },
        });
        (email, at)
    };
    let (first, at) = email("<export@example.com>", "");
    let opened = evaluator.evaluate_incoming_email(&first, None, at).await?;
    assert_eq!(
        (opened.incidents_opened.len(), opened.alerts_opened.len()),
        (1, 1)
    );

    for (private, reply, incident, alert) in [
        (
            (Some(true), Some(false)),
            "<reply-1@example.com>",
            "private incident INC-7",
            "Run the payroll export again",
        ),
        (
            (Some(false), Some(true)),
            "<reply-2@example.com>",
            "The payroll export failed",
            "private alert ALT-7",
        ),
        (
            (None, None),
            "<reply-3@example.com>",
            "The payroll export failed",
            "Run the payroll export again",
        ),
    ] {
        number_record(&pool, "Incident", "INC-7", private.0).await?;
        number_record(&pool, "Alert", "ALT-7", private.1).await?;

        let (again, at) = email("<export@example.com>", "");
        evaluator.evaluate_incoming_email(&again, None, at).await?;
        assert_eq!(
            said_of_records(&log)?,
            [
                format!("Incident already opened for this email: {incident}"),
                format!("Alert already opened for this email: {alert}"),
            ]
        );

        let (answer, at) = email(reply, "<export@example.com>");
        evaluator.evaluate_incoming_email(&answer, None, at).await?;
        assert_eq!(
            said_of_records(&log)?,
            [
                format!("Reply added to the incident as a note: {incident}"),
                format!("Reply added to the alert as a note: {alert}"),
            ]
        );
    }
    Ok(())
}
