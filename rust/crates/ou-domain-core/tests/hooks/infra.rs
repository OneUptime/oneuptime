//! Infrastructure tables written through the generic CRUD API with the server's hooks.

use crate::api::{id_of, message_of, Api, Res};
use axum::http::StatusCode;
use ou_domain_core::infra_hooks::register_infra_hooks;
use ou_testkit::or_skip;
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

type TestResult = Res<()>;

#[tokio::test]
async fn vmware_health_thresholds_are_whole_numbers_in_range_and_empty_ones_are_off() -> TestResult
{
    let api = or_skip!(Api::start(|registry| register_infra_hooks(registry, None)).await?);
    let path = "vmware-health-setting";

    for (data, message) in [
        (
            json!({ "hostCpuWarningPercent": 120 }),
            "A percent threshold is a whole number from 0 to 100, or empty to turn its rule off.",
        ),
        (
            json!({ "vmSwappedWarningMebibytes": 10.5 }),
            "A threshold is a whole number from 0, or empty to turn its rule off.",
        ),
        (
            json!({ "datastoreEvaluationMinutes": 45 }),
            "A wait is a whole number of minutes from 0 to 30. 0 judges the latest report.",
        ),
    ] {
        let (status, body) = api.create(path, data.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
        assert_eq!(message_of(&body), message, "{data}");
    }

    // An empty threshold is saved as off, an empty wait as 0.
    let (status, created) = api
        .create(
            path,
            json!({ "hostCpuWarningPercent": "", "datastoreWarningPercent": "75", "hostEvaluationMinutes": "", "vmSwapEvaluationMinutes": null }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = Uuid::parse_str(&id_of(&created))?;
    let row = sqlx::query(
        r#"SELECT "hostCpuWarningPercent", "datastoreWarningPercent", "hostEvaluationMinutes", "vmSwapEvaluationMinutes"
           FROM "VMwareHealthSetting" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<i32>, _>("hostCpuWarningPercent")?,
        None
    );
    assert_eq!(
        row.try_get::<Option<i32>, _>("datastoreWarningPercent")?,
        Some(75)
    );
    assert_eq!(
        row.try_get::<Option<i32>, _>("hostEvaluationMinutes")?,
        Some(0)
    );
    assert_eq!(
        row.try_get::<Option<i32>, _>("vmSwapEvaluationMinutes")?,
        Some(0)
    );

    // An edit is held to the same rules.
    let (status, body) = api
        .update(
            path,
            &id.to_string(),
            json!({ "vmCpuReadyWarningPercent": -1 }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "A percent threshold is a whole number from 0 to 100, or empty to turn its rule off."
    );
    let (status, body) = api
        .update(
            path,
            &id.to_string(),
            json!({ "datastoreWarningPercent": "", "datastoreEvaluationMinutes": "" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = sqlx::query(
        r#"SELECT "datastoreWarningPercent", "datastoreEvaluationMinutes" FROM "VMwareHealthSetting" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<i32>, _>("datastoreWarningPercent")?,
        None
    );
    assert_eq!(
        row.try_get::<Option<i32>, _>("datastoreEvaluationMinutes")?,
        Some(0)
    );
    Ok(())
}

/// A host of the project with `os_type`.
async fn host(api: &Api, os_type: &str) -> Res<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "osType", "version")
           VALUES ($1, $2, $3, $4, $5, $6, 1)"#,
    )
    .bind(id)
    .bind(api.project)
    .bind(format!("{os_type}-device"))
    .bind(format!("host-{id}"))
    .bind(format!("device-{id}"))
    .bind(os_type)
    .execute(&api.pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn an_android_log_session_is_asked_for_once_with_a_note_the_device_may_show() -> TestResult {
    let api = or_skip!(Api::start(|registry| register_infra_hooks(registry, None)).await?);
    let android = host(&api, "android").await?;
    let linux = host(&api, "linux").await?;
    let path = "host-log-session";
    for (data, message) in [
        (
            json!({ "hostId": linux }),
            "Log sessions are for Android devices that run the OneUptime Android agent. This host is not one.",
        ),
        (
            json!({ "hostId": android, "durationMinutes": 45 }),
            "A log session runs for 15, 30, 60, 120, 240 minutes. Pick one of those.",
        ),
        (
            json!({ "hostId": android, "minimumLevel": "error" }),
            "A log session sends info, debug or verbose lines and above. Pick one of those.",
        ),
        (
            json!({ "hostId": android, "note": "x".repeat(201) }),
            "A note says why you ask in at most 200 characters. Shorten it.",
        ),
    ] {
        let (status, body) = api.create(path, data.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
        assert_eq!(message_of(&body), message, "{data}");
    }

    let (status, created) = api
        .create(
            path,
            json!({ "hostId": android, "note": "  Checking the\npayment app  for card 4111 1111 1111 1111 and jane@example.com " }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let session = Uuid::parse_str(&id_of(&created))?;
    let row = sqlx::query(
        r#"SELECT "status", "durationMinutes", "minimumLevel", "note", "expiresAt" FROM "HostLogSession" WHERE "_id" = $1"#,
    )
    .bind(session)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Requested");
    assert_eq!(row.try_get::<i32, _>("durationMinutes")?, 30);
    assert_eq!(row.try_get::<String, _>("minimumLevel")?, "info");
    assert_eq!(
        row.try_get::<Option<String>, _>("note")?.as_deref(),
        Some("Checking the payment app for card [card number] and [email]")
    );
    let expires: chrono::DateTime<chrono::Utc> = row.try_get("expiresAt")?;
    let minutes = (expires - chrono::Utc::now()).num_minutes();
    assert!((58..=60).contains(&minutes), "{minutes}");

    let (status, body) = api.create(path, json!({ "hostId": android })).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "This device already has a log session waiting or running. Cancel it, or wait for it to end, before you ask for another."
    );

    // A person's only change is to cancel it.
    let (status, body) = api
        .update(
            path,
            &session.to_string(),
            json!({ "status": "Collecting" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "A log session can only be cancelled. The device moves it on by itself."
    );
    let (status, body) = api
        .update(path, &session.to_string(), json!({ "status": "Cancelled" }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = sqlx::query(
        r#"SELECT "status", "statusMessage", "endedAt" FROM "HostLogSession" WHERE "_id" = $1"#,
    )
    .bind(session)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Cancelled");
    assert_eq!(
        row.try_get::<Option<String>, _>("statusMessage")?
            .as_deref(),
        Some("Cancelled in OneUptime.")
    );
    assert!(row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("endedAt")?
        .is_some());
    let (status, body) = api
        .update(path, &session.to_string(), json!({ "status": "Cancelled" }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "This log session is already over, so there is nothing to cancel."
    );

    // A session the device went quiet on does not hold it, and is ended once a new one is asked.
    sqlx::query(
        r#"INSERT INTO "HostLogSession" ("_id", "projectId", "hostId", "status", "durationMinutes", "minimumLevel", "expiresAt", "createdAt", "version")
           VALUES ($1, $2, $3, 'Requested', 30, 'info', now() - interval '2 hours', now() - interval '3 hours', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(api.project)
    .bind(android)
    .execute(&api.pool)
    .await?;
    let (status, body) = api
        .create(path, json!({ "hostId": android, "durationMinutes": 60 }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let expired: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "HostLogSession" WHERE "hostId" = $1 AND "status" = 'Expired'
           AND "statusMessage" = 'The device did not fetch it before it expired. It may be switched off or offline.'"#,
    )
    .bind(android)
    .fetch_one(&api.pool)
    .await?;
    assert_eq!(expired, 1);
    Ok(())
}
