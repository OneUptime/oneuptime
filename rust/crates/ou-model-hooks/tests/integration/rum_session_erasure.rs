//! A request to erase session replays says which, and keeps who asked for it (#17149).

use crate::support::{refusal, TestResult, World};
use serde_json::{json, Value};

const TABLE: &str = "RumSessionErasureRequest";

#[tokio::test]
async fn a_request_that_does_not_say_what_to_erase_is_refused() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    for (request, sentence) in [
        (
            json!({"targetValue": "session-1"}),
            "requestType is required on a session replay erasure request.",
        ),
        (
            json!({"requestType": "BySessionId"}),
            "targetValue is required for a BySessionId erasure request.",
        ),
        (
            json!({"requestType": "ByIdentifiedUserKey", "targetValue": "  "}),
            "targetValue is required for a ByIdentifiedUserKey erasure request.",
        ),
        (
            json!({"requestType": "ByRumApplication"}),
            "targetValue is required for a ByRumApplication erasure request.",
        ),
        (
            json!({"requestType": "ByDateRange", "startDate": "2026-03-01T00:00:00.000Z"}),
            "startDate and endDate are required for a ByDateRange erasure request.",
        ),
        (
            json!({
                "requestType": "ByDateRange",
                "startDate": "2026-03-02T00:00:00.000Z",
                "endDate": "2026-03-01T00:00:00.000Z",
            }),
            "startDate must not be after endDate on a ByDateRange erasure request.",
        ),
    ] {
        let refused = world.create(TABLE, request.clone(), &owner).await;
        assert_eq!(refusal(refused), sentence, "{request}");
    }
    Ok(())
}

#[tokio::test]
async fn a_request_to_erase_waits_and_keeps_who_asked_for_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (owner, api_key) = (world.as_owner(), world.as_api_key());
    let application = json!({"name": "Shop", "slug": "shop", "appIdentifier": "shop"});
    let application = world.insert("RumApplication", application).await?;
    let day = json!({"_type": "DateTime", "value": "2026-03-01T00:00:00.000Z"});
    for (request, props, target, asked_by) in [
        (
            json!({"requestType": "BySessionId", "targetValue": "session-1"}),
            &owner,
            json!("session-1"),
            json!(world.owner),
        ),
        (
            json!({"requestType": "ByDateRange", "startDate": day, "endDate": day}),
            &api_key,
            Value::Null,
            Value::Null,
        ),
        // The application alone says what to erase.
        (
            json!({"requestType": "ByRumApplication", "rumApplicationId": application}),
            &owner,
            json!(application),
            json!(world.owner),
        ),
    ] {
        let id = world.create(TABLE, request.clone(), props).await?;
        let row = world.row(TABLE, id).await?;
        assert_eq!(row["targetValue"], target, "{request}");
        assert_eq!(row["requestedByUserId"], asked_by, "{request}");
        assert_eq!(row["status"], "Pending", "{request}");
        assert!(row["requestedAt"].is_string(), "{request}");
        for count in [
            "sessionsDeleted",
            "chunksDeleted",
            "productAnalyticsRowsDeleted",
        ] {
            assert_eq!(row[count], 0, "{count} of {request}");
        }
    }
    Ok(())
}
