//! What became of a test page, as its result says it and as Ask AI reads it for whoever asks
//! about one that was sent from an answer (#18768): who was reached and through what, each level
//! with the messages of its own, who acknowledged it and from where, and who may read all this.

use crate::on_call_world::{
    member, run_sql, Kind, Level, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, PROJECT,
};
use axum::http::{Method, StatusCode};
use ou_ai::incidents_tool_reads::IncidentsToolReader;
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::ai_tool_reads::IncidentsAiToolReader;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// What says nothing of who may read a test page.
const READS_NO_RUNS: &[&str] = &["ReadProjectIncident"];

const NOT_ALLOWED: &str = "You are not authorized to access this project's data.";
const NO_TEST_PAGE: &str = "Test page not found.";

/// Has Ada send the test page that `test` describes, of a critical incident. Answers its run.
async fn send_test(w: &OnCallWorld, path: &str, mut test: Value) -> TestResult<Uuid> {
    test["recordKind"] = json!("Incident");
    test["severityId"] = json!(Kind::Incident.severity(Severity::Critical));
    let (status, sent) = w.send(ADA, Method::POST, path, Some(&test)).await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    w.settle().await;
    Ok(serde_json::from_value(sent["executionLogId"].clone())?)
}

/// What Ask AI reads of the test page `run` for `person`, who holds `permissions`.
async fn read_as(
    w: &OnCallWorld,
    person: Uuid,
    permissions: &[&str],
    run: Uuid,
) -> Result<Map<String, Value>, String> {
    IncidentsAiToolReader::new(w.state())
        .test_page_result(PROJECT, &member(person, permissions), run)
        .await
}

/// The steps of a result.
fn steps(result: &Value) -> Vec<&Value> {
    result["steps"].as_array().into_iter().flatten().collect()
}

/// Whom a test paged: the level, the person, the team they were paged through, and each message
/// by its way and how it stands. In the order of the levels and the names.
fn told(result: &Value) -> Vec<(i64, &str, &str, Vec<String>)> {
    let mut told: Vec<(i64, &str, &str, Vec<String>)> = steps(result)
        .into_iter()
        .map(|step| {
            let messages = step["deliveries"].as_array().into_iter().flatten();
            (
                step["levelOrder"].as_i64().unwrap_or_default(),
                step["userName"].as_str().unwrap_or_default(),
                step["teamName"].as_str().unwrap_or_default(),
                messages
                    .map(|message| format!("{} {}", message["channel"], message["status"]))
                    .collect(),
            )
        })
        .collect();
    told.sort_unstable();
    told
}

/// A test of every level pages Bob on the first, and him and Cat through their team on the
/// second. Each line has the messages of its own, and the result names the way of the message
/// that Bob answered. Ask AI reads the same.
#[tokio::test]
async fn each_level_has_its_own_messages_and_the_way_it_was_acknowledged_is_named() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let nights = w.team("Nights", &[BOB, CAT]).await?;
    let policy = w
        .policy_of(
            "Website",
            &[
                Level {
                    people: &[BOB],
                    minutes: 1,
                    ..Level::default()
                },
                Level {
                    teams: &[nights],
                    minutes: 5,
                    ..Level::default()
                },
            ],
        )
        .await?;
    let test = json!({ "policyId": policy, "walksEscalation": true });
    let run = send_test(&w, "/on-call-test-page/page-policy", test).await?;
    w.run_job(2).await?;
    w.settle().await;

    let path = format!("/on-call-test-page/result/{run}");
    let paging = w.request(ADA, Method::GET, &path).await?;
    let sent = || vec![r#""Email" "Sent""#.to_string()];
    assert_eq!(
        told(&paging),
        [
            (1, "Bob Kahn", "", sent()),
            (2, "Bob Kahn", "Nights", sent()),
            (2, "Cat Stevens", "Nights", sent()),
        ],
        "{paging}"
    );
    assert_eq!(paging["status"], "Paging", "{paging}");
    assert_eq!(paging["acknowledgedChannel"], Value::Null);
    let read = read_as(&w, ADA, READS_NO_RUNS, run).await?;
    assert_eq!(Value::Object(read), paging);

    let on_the_second = steps(&paging)
        .into_iter()
        .find(|step| step["levelOrder"] == 2 && step["userName"] == "Bob Kahn")
        .and_then(|step| step["deliveries"][0]["id"].as_str())
        .ok_or("no message of the second level")?;
    let acknowledge = format!("/on-call-test-page/acknowledge/{on_the_second}");
    w.request(BOB, Method::POST, &acknowledge).await?;
    let answered = Value::Object(read_as(&w, ADA, READS_NO_RUNS, run).await?);
    assert_eq!(answered["status"], "Acknowledged", "{answered}");
    assert_eq!(answered["acknowledgedByName"], "Bob Kahn");
    assert_eq!(answered["acknowledgedChannel"], "Email");
    assert!(
        answered["acknowledgedAfterSeconds"]
            .as_i64()
            .is_some_and(|seconds| (0..60).contains(&seconds)),
        "{answered}"
    );
    assert!(
        told(&answered).contains(&(
            2,
            "Bob Kahn",
            "Nights",
            vec![r#""Email" "Acknowledged""#.to_string()]
        )),
        "{answered}"
    );
    Ok(())
}

/// Bob confirmed no way to reach him: the test page to him says that it reached nobody.
#[tokio::test]
async fn a_test_page_that_reached_nobody_says_so() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    run_sql(
        &w.pool,
        format!(r#"UPDATE "UserEmail" SET "isVerified" = false WHERE "userId" = '{BOB}'"#),
    )
    .await?;
    let test = json!({ "userId": BOB });
    let run = send_test(&w, "/on-call-test-page/page-person", test).await?;
    let read = Value::Object(read_as(&w, ADA, READS_NO_RUNS, run).await?);
    assert_eq!(read["kind"], "Member", "{read}");
    assert_eq!(read["status"], "Ended", "{read}");
    assert_eq!(
        read["statusMessage"],
        "Test page reached nobody. Each person's line says why."
    );
    let people: Vec<(&Value, &Value)> = steps(&read)
        .into_iter()
        .map(|step| (&step["userName"], &step["status"]))
        .collect();
    assert_eq!(people, [(&json!("Bob Kahn"), &json!("Failed"))], "{read}");
    assert_eq!(read["acknowledgedByName"], Value::Null);
    Ok(())
}

/// Ask AI reads a test page for who sent it, who it paged, and who may read the project's
/// on-call runs, in the project of the question alone.
#[tokio::test]
async fn a_test_page_is_read_as_whoever_asks_may_read_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Website", &[(&[BOB], 5)]).await?;
    let test = json!({ "policyId": policy });
    let run = send_test(&w, "/on-call-test-page/page-policy", test).await?;

    // Ada sent it, and Bob was paged.
    for (person, permissions) in [
        (ADA, READS_NO_RUNS),
        (BOB, READS_NO_RUNS),
        (CAT, &["OnCallViewer"][..]),
    ] {
        let read = read_as(&w, person, permissions, run).await?;
        assert_eq!(read.get("policyName"), Some(&json!("Website")), "{person}");
    }
    let refused = |why: &str| Err(why.to_string());
    assert_eq!(
        read_as(&w, CAT, READS_NO_RUNS, run).await,
        refused(NOT_ALLOWED)
    );

    // Nor is it one of another project: not of one Ada has no part in, nor of one she owns.
    let reader = IncidentsAiToolReader::new(w.state());
    let another = Uuid::new_v4();
    let mut ada = member(ADA, &["ProjectOwner"]);
    assert_eq!(
        reader.test_page_result(another, &ada, run).await,
        refused(NOT_ALLOWED)
    );
    ada.user_tenant_access_permission.insert(
        another.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    assert_eq!(
        reader.test_page_result(another, &ada, run).await,
        refused(NO_TEST_PAGE)
    );

    // A page about an incident is no test page.
    let incident = w
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    let paged = w.runs(Kind::Incident, incident).await?;
    let paged = paged.first().ok_or("the incident paged nobody")?;
    assert_eq!(
        read_as(&w, ADA, &["ProjectOwner"], paged.id).await,
        refused(NO_TEST_PAGE)
    );
    Ok(())
}
