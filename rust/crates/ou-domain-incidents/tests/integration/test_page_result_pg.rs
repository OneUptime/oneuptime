//! What became of a test page, as its result says it and as Ask AI reads it for whoever asks
//! about one that was sent from an answer (#18768): who was reached and through what, each level
//! with the messages of its own, who acknowledged it and from where, and who may read all this.

use crate::on_call_world::{
    member, run_sql, Kind, Level, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, PROJECT,
};
use axum::http::{Method, StatusCode};
use ou_ai::incidents_tool_reads::IncidentsToolReader;
use ou_db_pg::rbac::plan_required_message;
use ou_db_pg::{
    DbError, InteractionProps, PermissionScope, PlanType, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::ai_tool_reads::IncidentsAiToolReader;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// What says nothing of who may read a test page.
const READS_NO_RUNS: &[&str] = &["ReadProjectIncident"];

/// What a test page's result is, or why it is not told.
type Read = Result<Map<String, Value>, DbError>;

/// What whoever may read no on-call run at all is answered.
fn not_allowed() -> Read {
    let why = "You are not authorized to access this project's data.";
    Err(DbError::NotAuthorized(why.to_string()))
}

/// What everybody is answered of a test page that is not there, or not for them.
fn no_test_page() -> Read {
    Err(DbError::BadData("Test page not found.".to_string()))
}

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
async fn read_as(w: &OnCallWorld, person: Uuid, permissions: &[&str], run: Uuid) -> Read {
    read_by(w, &member(person, permissions), run).await
}

/// What Ask AI reads of the test page `run` for `reader`.
async fn read_by(w: &OnCallWorld, reader: &InteractionProps, run: Uuid) -> Read {
    IncidentsAiToolReader::new(w.state())
        .test_page_result(PROJECT, reader, run)
        .await
}

/// Cat, whose roles in the project are `roles`.
fn cat_with(roles: Vec<UserPermission>) -> InteractionProps {
    let mut cat = member(CAT, &[]);
    cat.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: roles,
            is_sso_sign_in_awaited: false,
        },
    );
    cat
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
    assert_eq!(read_as(&w, CAT, READS_NO_RUNS, run).await, not_allowed());

    // Nor is it one of another project: not of one Ada has no part in, nor of one she owns.
    let reader = IncidentsAiToolReader::new(w.state());
    let another = Uuid::new_v4();
    let mut ada = member(ADA, &["ProjectOwner"]);
    assert_eq!(
        reader.test_page_result(another, &ada, run).await,
        not_allowed()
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
        no_test_page()
    );

    // A page about an incident is no test page.
    let incident = w
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    let paged = w.runs(Kind::Incident, incident).await?;
    let paged = paged.first().ok_or("the incident paged nobody")?;
    assert_eq!(
        read_as(&w, ADA, &["ProjectOwner"], paged.id).await,
        no_test_page()
    );
    Ok(())
}

/// Cat neither sent a test page nor was paged by one, so she reads the results of those whose
/// runs she finds in the Execution Logs: with a role limited to Owned or to a label, of the
/// policies it reaches, and with a block with a label, of those that do not carry it. Any other
/// one is to her as one that does not exist.
#[tokio::test]
async fn a_result_is_read_by_whoever_finds_its_run_in_the_execution_logs() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[BOB], 5)]).await?;
    let security = w.policy("Security", &[(&[BOB], 5)]).await?;
    let label = Uuid::new_v4();
    let setup = format!(
        r#"INSERT INTO "OnCallDutyPolicyOwnerUser" ("version", "projectId", "onCallDutyPolicyId", "userId")
           VALUES (1, '{PROJECT}', '{payments}', '{CAT}');
           INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ('{label}', 1, '{PROJECT}', 'Checkout', 'checkout', '#22c55e');
           INSERT INTO "OnCallDutyPolicyLabel" ("onCallDutyPolicyId", "labelId")
           VALUES ('{payments}', '{label}');"#
    );
    run_sql(&w.pool, setup).await?;
    let path = "/on-call-test-page/page-policy";
    let of_payments = send_test(&w, path, json!({ "policyId": payments })).await?;
    let of_security = send_test(&w, path, json!({ "policyId": security })).await?;
    let to_bob = send_test(
        &w,
        "/on-call-test-page/page-person",
        json!({ "userId": BOB }),
    )
    .await?;

    let viewer = UserPermission::allow("OnCallViewer");
    let owned = viewer.clone().with_scope(PermissionScope::Owned);
    let labelled = viewer.clone().with_labels([label.to_string()]);
    let block = UserPermission::block("OnCallViewer").with_labels([label.to_string()]);
    // The roles, and what they read of the tests of Payments and Security and of the one to Bob.
    for (said, roles, reads) in [
        ("every policy", vec![viewer.clone()], [true, true, true]),
        ("the ones she owns", vec![owned], [true, false, false]),
        ("those with a label", vec![labelled], [true, false, false]),
        ("all but a label", vec![viewer, block], [false, true, true]),
    ] {
        let cat = cat_with(roles);
        let mut told = Vec::new();
        for (run, is_read) in [of_payments, of_security, to_bob].into_iter().zip(reads) {
            let read = read_by(&w, &cat, run).await;
            if !is_read {
                assert_eq!(read, no_test_page(), "{said}");
            }
            told.push(read.is_ok());
        }
        assert_eq!(told, reads, "{said}");
        assert_eq!(
            read_by(&w, &cat, Uuid::new_v4()).await,
            no_test_page(),
            "{said}"
        );
    }
    Ok(())
}

/// Execution Logs need a plan that has them. Who sent a test page and who it paged read its
/// result on every plan; anybody else is told which plan they need.
#[tokio::test]
async fn who_sent_a_test_page_and_who_it_paged_read_its_result_on_every_plan() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Website", &[(&[BOB], 5)]).await?;
    let test = json!({ "policyId": policy });
    let run = send_test(&w, "/on-call-test-page/page-policy", test).await?;
    let on = |plan: PlanType, person: Uuid| InteractionProps {
        current_plan: Some(plan),
        ..member(person, &["OnCallViewer"])
    };
    for plan in [PlanType::Free, PlanType::Growth] {
        for person in [ADA, BOB] {
            let read = read_by(&w, &on(plan, person), run).await?;
            assert_eq!(read.get("policyName"), Some(&json!("Website")), "{plan:?}");
        }
    }
    assert!(read_by(&w, &on(PlanType::Growth, CAT), run).await.is_ok());
    let needed = plan_required_message(PlanType::Growth);
    assert_eq!(
        read_by(&w, &on(PlanType::Free, CAT), run).await,
        Err(DbError::PaymentRequired(needed))
    );
    Ok(())
}
