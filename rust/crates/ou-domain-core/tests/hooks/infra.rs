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
    let api = or_skip!(Api::start(register_infra_hooks).await?);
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
