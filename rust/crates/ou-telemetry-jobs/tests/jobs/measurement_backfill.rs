//! `Measurement:Backfill`: the measurements a project asks for are worked out for the records
//! it has already, as the Dashboard writes them, and the recorded ones are metrics.

use crate::common::{clickhouse_with, deps, run_job, write_unchecked, AnyError, TestResult};
use chrono::{DateTime, Utc};
use ou_telemetry_jobs::measurement_backfill::MEASUREMENT_BACKFILL_JOB;
use ou_telemetry_jobs::register_executors;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::execution::JobDeadline;
use ou_workers::not_ported::NOT_PORTED_JOBS;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A row of `table`, with its id.
async fn row(pool: &PgPool, table: &str, mut data: Value) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    data["_id"] = json!(id);
    data["version"] = json!(1);
    let columns: Vec<String> = data
        .as_object()
        .into_iter()
        .flat_map(|row| row.keys())
        .map(|column| format!("\"{column}\""))
        .collect();
    let columns = columns.join(", ");
    let data = data.to_string().replace('\'', "''");
    let sql = format!(
        r#"INSERT INTO "{table}" ({columns})
           SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", '{data}')"#
    );
    write_unchecked(pool, &sql).await?;
    Ok(id)
}

async fn run(deps: &ExecutorDeps) -> Result<u64, AnyError> {
    let mut registry = DomainExecutorRegistry::ported_only();
    register_executors(&mut registry, deps);
    let spec = find_job_spec(MEASUREMENT_BACKFILL_JOB, false).ok_or("the job's spec")?;
    assert!(registry.runs(spec));
    let executor = registry.resolve(spec);
    let outcome = run_job(
        executor.as_ref(),
        MEASUREMENT_BACKFILL_JOB,
        JobDeadline::none(),
    )
    .await??;
    Ok(outcome.records_processed)
}

/// What each measurement of the incident titled `title` came to, by the measurement's name: its
/// status, its seconds and what it says.
async fn values(
    pool: &PgPool,
    title: &str,
) -> Result<Vec<(String, String, Option<i32>, Option<String>)>, AnyError> {
    Ok(sqlx::query_as(
        r#"SELECT m."name"::text, v."status"::text, v."valueInSeconds", v."statusMessage"::text
           FROM "IncidentMeasurementValue" v
           JOIN "IncidentMeasurement" m ON m."_id" = v."incidentMeasurementId"
           JOIN "Incident" i ON i."_id" = v."incidentId"
           WHERE i."title" = $1 ORDER BY 1"#,
    )
    .bind(title)
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn measurements_are_worked_out_for_the_records_a_project_has() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse_with(&["MutableMetricItem"]).await?);
    let deps = deps(&pool).with_clickhouse(clickhouse.clone());
    assert!(NOT_PORTED_JOBS
        .iter()
        .all(|entry| entry.job != MEASUREMENT_BACKFILL_JOB));

    let project = row(&pool, "Project", json!({ "name": "Acme", "slug": "acme" })).await?;
    let severity = json!({
        "projectId": project, "name": "Critical", "slug": "critical", "color": "#ef4444", "order": 1,
    });
    let severity = row(&pool, "IncidentSeverity", severity).await?;
    let mut states = Vec::new();
    // A state of the project's own between Acknowledged and Resolved, and one nobody is in.
    for (order, name, flag) in [
        (1, "Identified", Some("isCreatedState")),
        (2, "Acknowledged", Some("isAcknowledgedState")),
        (3, "Mitigated", None),
        (4, "Resolved", Some("isResolvedState")),
        (5, "Reviewed", None),
    ] {
        let mut state = json!({
            "projectId": project, "name": name, "slug": name.to_lowercase(), "color": "#22c55e",
            "order": order,
        });
        if let Some(flag) = flag {
            state[flag] = json!(true);
        }
        states.push(row(&pool, "IncidentState", state).await?);
    }
    let label = json!({
        "projectId": project, "name": "team: Payments", "slug": "payments", "color": "#3b82f6",
    });
    let label = row(&pool, "Label", label).await?;
    let at = |minute: u32| format!("2026-12-01T10:{minute:02}:00Z");
    let incident = |title: &str, more: Value| {
        let mut data = json!({
            "projectId": project, "title": title, "slug": title.to_lowercase(),
            "incidentSeverityId": severity, "currentIncidentStateId": states[0],
            "createdAt": at(0), "declaredAt": at(0),
        });
        if let (Some(data), Some(more)) = (data.as_object_mut(), more.as_object()) {
            data.extend(more.clone());
        }
        let pool = &pool;
        async move { row(pool, "Incident", data).await }
    };
    let outage = incident(
        "Outage",
        json!({ "impactStartedAt": at(20), "customFields": { "Root Cause": "Deploy" } }),
    )
    .await?;
    let open = incident("Open", json!({})).await?;
    write_unchecked(
        &pool,
        &format!(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ('{outage}', '{label}')"#),
    )
    .await?;
    // Acknowledged, mitigated, resolved, opened again and resolved again.
    for (of, state, minute) in [
        (outage, 0, 0),
        (outage, 1, 5),
        (outage, 2, 8),
        (outage, 3, 12),
        (outage, 1, 30),
        (outage, 3, 45),
        (open, 0, 0),
    ] {
        let entry = json!({
            "projectId": project, "incidentId": of, "incidentStateId": states[state],
            "startsAt": at(minute),
        });
        row(&pool, "IncidentStateTimeline", entry).await?;
    }
    let measurement = |name: &'static str, start: Value, end: Value| {
        let mut data = json!({
            "projectId": project, "name": name, "key": name, "unit": "minutes",
            "metricName": format!("oneuptime.incident.measurement.{name}"),
            "backfillRequestedAt": at(59),
        });
        for (which, end) in [("start", start), ("end", end)] {
            for (column, value) in end.as_object().into_iter().flatten() {
                data[format!("{which}{column}")] = value.clone();
            }
        }
        let pool = &pool;
        async move { row(pool, "IncidentMeasurement", data).await }
    };
    let moment = |name: &str| json!({ "AnchorType": name });
    let role = |role: &str, which: &str| {
        json!({
            "AnchorType": "State Role Entered", "IncidentStateRole": role, "StateOccurrence": which,
        })
    };
    let state = |id: Option<Uuid>| json!({ "AnchorType": "State Entered", "IncidentStateId": id });
    let declared = moment("Declared At");
    let acknowledge = measurement(
        "acknowledge",
        declared.clone(),
        role("Acknowledged", "First"),
    )
    .await?;
    measurement("gone", declared.clone(), state(None)).await?;
    measurement(
        "impact",
        moment("Impact Started At"),
        role("Resolved", "First"),
    )
    .await?;
    measurement("mitigate", declared.clone(), state(Some(states[2]))).await?;
    measurement("paged", moment("First Paged At"), role("Resolved", "First")).await?;
    measurement("resolve", declared.clone(), role("Resolved", "Last")).await?;
    measurement("review", declared, state(Some(states[4]))).await?;

    assert_eq!(run(&deps).await?, 14);
    let came_to = |name: &str, status: &str, seconds: Option<i32>, message: Option<&str>| {
        (
            name.to_string(),
            status.to_string(),
            seconds,
            message.map(str::to_string),
        )
    };
    assert_eq!(
        values(&pool, "Outage").await?,
        [
            came_to("acknowledge", "Recorded", Some(300), None),
            came_to(
                "gone",
                "Not Applicable",
                None,
                Some(
                    "The state this measurement's \"The chosen state\" pointed at has been deleted"
                ),
            ),
            came_to(
                "impact",
                "Invalid",
                None,
                Some("The resolved state precedes Impact Started At by 8m"),
            ),
            came_to("mitigate", "Recorded", Some(480), None),
            came_to(
                "paged",
                "Pending",
                None,
                Some("First Paged At has not been recorded yet"),
            ),
            came_to("resolve", "Recorded", Some(2_700), None),
            came_to(
                "review",
                "Pending",
                None,
                Some("Reviewed has not been reached yet"),
            ),
        ]
    );
    let of_open = values(&pool, "Open").await?;
    assert_eq!(
        of_open[0],
        came_to(
            "acknowledge",
            "Pending",
            None,
            Some("The acknowledged state has not been reached yet"),
        )
    );

    // The recorded ones are metrics of the incident, in the measurement's unit.
    let metrics = || async {
        let sql = format!(
            "SELECT name, value, attributes['oneuptime.measurement.key'] AS key, \
                    attributes['incidentSeverityName'] AS severity, \
                    attributes['oneuptime.label.team'] AS team, \
                    attributes['oneuptime.customField.root_cause'] AS cause \
             FROM (SELECT name, argMax(value, version) AS value, \
                          argMax(attributes, version) AS attributes, \
                          argMax(isDeleted, version) AS isDeleted \
                   FROM MutableMetricItem WHERE primaryEntityId = '{outage}' \
                   GROUP BY name, metricPointId) \
             WHERE NOT isDeleted ORDER BY name"
        );
        clickhouse
            .query_readonly_json_rows::<Value>(&sql, 60)
            .await
            .map(|rows| {
                rows.into_iter()
                    .map(|mut row| {
                        // ClickHouse writes a whole value without its point: compare it as a number.
                        if let Some(value) = row.get("value").and_then(Value::as_f64) {
                            row["value"] = json!(value);
                        }
                        row
                    })
                    .collect::<Vec<_>>()
            })
    };
    let metric = |name: &str, value: f64| {
        json!({
            "name": format!("oneuptime.incident.measurement.{name}"), "value": value, "key": name,
            "severity": "Critical", "team": "Payments", "cause": "Deploy",
        })
    };
    assert_eq!(
        metrics().await?,
        [
            metric("acknowledge", 5.0),
            metric("mitigate", 8.0),
            metric("resolve", 45.0),
        ]
    );
    let unit: Option<String> = sqlx::query_scalar(
        r#"SELECT "unit"::text FROM "MetricType" WHERE "name" = 'oneuptime.incident.measurement.resolve'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(unit.as_deref(), Some("minutes"));

    // Done, so nothing is left to do; asked for again after a time was corrected, the value
    // and its metric go.
    assert_eq!(run(&deps).await?, 0);
    sqlx::query(r#"UPDATE "Incident" SET "declaredAt" = $2 WHERE "_id" = $1"#)
        .bind(outage)
        .bind("2026-12-01T11:00:00Z".parse::<DateTime<Utc>>()?)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "IncidentMeasurement" SET "backfillRequestedAt" = now(),
               "backfillCompletedAt" = NULL, "backfillCursorCreatedAt" = NULL,
               "backfillCursorId" = NULL
           WHERE "_id" = $1"#,
    )
    .bind(acknowledge)
    .execute(&pool)
    .await?;
    assert_eq!(run(&deps).await?, 14);
    assert_eq!(
        values(&pool, "Outage").await?[0],
        came_to(
            "acknowledge",
            "Invalid",
            None,
            Some("The acknowledged state precedes Declared At by 55m"),
        )
    );
    assert!(metrics().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn backfill_missing_telemetry_exceptions_inserts_from_clickhouse_idempotently() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let bare_deps = deps(&pool);
    // Without ClickHouse configured, returns 0 immediately.
    assert_eq!(
        ou_telemetry_jobs::measurement_backfill::backfill_missing_telemetry_exceptions(
            &bare_deps, None,
        )
        .await?,
        0
    );

    let Some((_ch_db, ch)) = clickhouse_with(&["ExceptionItemV3"]).await? else {
        return Ok(());
    };
    let deps = bare_deps.with_clickhouse(ch.clone());

    let project_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let now = Utc::now();
    let time_str = now.format("%Y-%m-%d %H:%M:%S%.6f").to_string();

    // Seed two valid ExceptionItemV3 occurrences for one fingerprint + one invalid-UUID row.
    let valid_row = json!({
        "projectId": project_id.to_string(),
        "primaryEntityId": service_id.to_string(),
        "primaryEntityType": "OpenTelemetry",
        "time": time_str,
        "timeUnixNano": u64::try_from(now.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "exceptionType": "TypeError",
        "stackTrace": "at app.js:10",
        "message": "cannot read property",
        "fingerprint": "fp-backfill-01",
        "release": "1.2.3",
        "environment": "production",
        "retentionDate": (now + chrono::Duration::days(15)).format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    let mut second_row = valid_row.clone();
    second_row["release"] = json!("1.2.4");
    let mut bad_row = valid_row.clone();
    bad_row["projectId"] = json!("not-a-uuid");
    bad_row["fingerprint"] = json!("fp-bad");

    let ndjson = format!(
        "{}\n{}\n{}\n",
        serde_json::to_string(&valid_row)?,
        serde_json::to_string(&second_row)?,
        serde_json::to_string(&bad_row)?,
    );
    ch.insert_json_each_row_bytes("ExceptionItemV3", ndjson.as_bytes())
        .await?;

    // Backfill with `since: Some(...)` inserts 1 TelemetryException row (count = 2).
    // Need Project row or disabled FK? TelemetryException references Project; insert minimal Project!
    write_unchecked(
        &pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ('{project_id}', 'Backfill Test', 'backfill-{}', 1, NOW(), NOW())"#,
            project_id.simple()
        ),
    )
    .await?;

    let inserted = ou_telemetry_jobs::measurement_backfill::backfill_missing_telemetry_exceptions(
        &deps,
        Some(now - chrono::Duration::hours(1)),
    )
    .await?;
    assert_eq!(inserted, 1);

    // Re-running with `since: None` is idempotent (ON CONFLICT DO NOTHING -> 0 inserted).
    let repeat =
        ou_telemetry_jobs::measurement_backfill::backfill_missing_telemetry_exceptions(&deps, None)
            .await?;
    assert_eq!(repeat, 0);

    let occ: i32 = sqlx::query_scalar(
        r#"SELECT "occuranceCount" FROM "TelemetryException"
           WHERE "projectId" = $1 AND "fingerprint" = 'fp-backfill-01'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(occ, 2);

    // Also verify run_measurement_backfill honors an already-passed deadline.
    let worked = ou_telemetry_jobs::measurement_backfill::run_measurement_backfill(
        &deps,
        &crate::common::passed_deadline(),
    )
    .await?;
    assert_eq!(worked, 0);

    // Backfill with unreachable ClickHouse returns explicit error.
    let bad_ch_deps =
        crate::common::deps(&pool).with_clickhouse(crate::common::unreachable_clickhouse()?);
    assert!(
        ou_telemetry_jobs::measurement_backfill::backfill_missing_telemetry_exceptions(
            &bad_ch_deps,
            Some(Utc::now() - chrono::Duration::hours(1)),
        )
        .await
        .is_err()
    );

    // Backfill with invalid UUIDs skips them cleanly without error.
    let bad_rows = [json!({
        "projectId": "not-a-uuid",
        "primaryEntityId": "not-a-uuid",
        "fingerprint": "fp-bad-uuid",
        "time": "2026-03-01 00:00:00.000000000",
        "retentionDate": "2099-01-01 00:00:00",
        "message": "bad",
        "exceptionType": "Err",
        "stackTrace": "",
        "release": "",
        "environment": ""
    })];
    let mut bad_body = String::new();
    for r in &bad_rows {
        bad_body.push_str(&r.to_string());
        bad_body.push('\n');
    }
    ch.insert_json_each_row_bytes("ExceptionItemV3", bad_body.as_bytes())
        .await?;
    let skipped = ou_telemetry_jobs::measurement_backfill::backfill_missing_telemetry_exceptions(
        &deps,
        Some(Utc::now() - chrono::Duration::days(3650)),
    )
    .await?;
    assert_eq!(skipped, 0);
    Ok(())
}
