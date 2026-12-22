//! `ListenToModelEvent`'s `modelType` as the dashboard (Common/UI/Utils/Realtime.ts) and
//! `@oneuptime/sdk` send it: `DatabaseType.ts`'s values, `"Database"` and `"AnalyticsDatabase"`.

use ou_realtime::{DatabaseType, ListenToModelEventPayload};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TENANT: &str = "6f2a0c1e-3b4d-4e5f-8a9b-0c1d2e3f4a5b";

#[test]
fn model_type_reads_the_typescript_names_and_the_old_rust_ones() -> TestResult {
    for (wire, expected) in [
        ("Database", DatabaseType::Postgres),
        ("AnalyticsDatabase", DatabaseType::Clickhouse),
        ("Postgres", DatabaseType::Postgres),
        ("Clickhouse", DatabaseType::Clickhouse),
    ] {
        let payload: ListenToModelEventPayload = serde_json::from_value(json!({
            "modelName": "Incident",
            "modelType": wire,
            "eventType": "Create",
            "tenantId": TENANT,
        }))?;
        assert_eq!(payload.model_type, expected, "{wire}");
        assert_eq!(
            payload.target_room_id(),
            Some(format!("{TENANT}-Incident-Create"))
        );
    }
    assert!(serde_json::from_value::<DatabaseType>(json!("Mongo")).is_err());
    Ok(())
}

#[test]
fn model_type_is_written_with_the_typescript_names() -> TestResult {
    assert_eq!(
        serde_json::to_value(DatabaseType::Postgres)?,
        json!("Database")
    );
    assert_eq!(
        serde_json::to_value(DatabaseType::Clickhouse)?,
        json!("AnalyticsDatabase")
    );
    Ok(())
}
