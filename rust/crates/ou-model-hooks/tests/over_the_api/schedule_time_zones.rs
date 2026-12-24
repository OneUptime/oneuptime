//! An on-call schedule hands over in a time zone there is (#17823). The Dashboard offers them;
//! here it is an API client, Terraform or a workflow that is told.

use crate::server::{allow, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};

const PATH: &str = "/on-call-duty-policy-schedule";

#[tokio::test]
async fn a_schedule_is_saved_only_with_a_time_zone_there_is() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let refused = |typed: &str| {
        let refusal = format!("\"{typed}\" is not a time zone. Use an IANA time zone, such as Europe/London or America/New_York.");
        (StatusCode::BAD_REQUEST, json!({ "error": refusal }))
    };
    let nights = |zone: &str| json!({ "name": "Nights", "timezone": zone });

    let new_one = json!({ "data": nights("Berlin") });
    let answer = server.ask(&owner, Method::POST, PATH, new_one).await?;
    assert_eq!(answer, refused("Berlin"));

    let id = server
        .create(&owner, PATH, nights(" europe/berlin "))
        .await?;
    let schedule = format!("{PATH}/{id}");
    let change = |data: Value| server.ask(&owner, Method::PUT, &schedule, json!({ "data": data }));
    let kept = r#"SELECT count(*) FROM "OnCallDutyPolicySchedule"
                   WHERE "projectId" = $1::uuid AND "timezone" = 'europe/berlin'"#;
    assert_eq!(
        change(json!({ "timezone": "CET+1" })).await?,
        refused("CET+1")
    );
    assert_eq!(server.count(kept).await?, 1);
    for zone in [json!("America/New_York"), json!(""), Value::Null] {
        let (status, answer) = change(json!({ "timezone": zone })).await?;
        assert_eq!(status, StatusCode::OK, "{zone}: {answer}");
    }

    // One that was saved so before keeps it while something else of it is changed.
    server
        .run(
            r#"UPDATE "OnCallDutyPolicySchedule" SET "timezone" = 'Berlin' WHERE "_id" = $1::uuid"#,
            &[&id],
        )
        .await?;
    let (status, answer) = change(json!({ "name": "Night shift", "timezone": "Berlin" })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        change(json!({ "timezone": "Paris" })).await?,
        refused("Paris")
    );
    Ok(())
}
