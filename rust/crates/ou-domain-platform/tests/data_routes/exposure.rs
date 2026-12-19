//! A security case's exposure assessment, read, started and answered through
//! `POST /api/security-case/:id/exposure-assessment` and `.../{assess,people,held-for}`, against a
//! real PostgreSQL;
//! and started on its own by `DataSecurity:AssessExposure` for a Critical exposure of sensitive
//! data. Plain code works the assessment out every time it is read: the case keeps which store it
//! is about and who started it, and its timeline says when - never what it says.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_security::exposure::assessment::Desk;
use ou_domain_platform::data_security::exposure::run::{run, RunOutcome, RunSkip};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A store of the project, keyed `key`, holding email addresses, open to the internet.
async fn store(platform: &Platform, key: &str, sensitivity: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                   "region", "sensitivity", "exposure", "isArchived", "estimatedRecords", "dataTypeIds",
                   "firstSeenAt")
               VALUES ('{id}', 1, '{{project}}', 'Example Store {key}', '{key}', 'AWS S3 Bucket', 'aws',
                   'eu-west-1', '{sensitivity}', 'Public', false, 1200, '["email-address"]'::jsonb,
                   now() - interval '30 days')"#
        )])
        .await?;
    Ok(id)
}

/// A case of the project about the stores keyed `store_keys`.
async fn case(platform: &Platform, store_keys: &[&str]) -> TestResult<Uuid> {
    let (id, status, priority) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let entities: Value = store_keys
        .iter()
        .map(|key| json!({ "type": "Data Store", "value": format!("data-store:{key}") }))
        .chain([json!({ "type": "Host", "value": "example.com" })])
        .collect();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "isNewStatus")
                   VALUES ('{status}', 1, '{{project}}', 'New', 'new-{status}', '#ef4444', 1, true)"#
            ),
            &format!(
                r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order", "isMediumPriority")
                   VALUES ('{priority}', 1, '{{project}}', 'Medium', 'medium-{priority}', '#eab308', 3, true)"#
            ),
            &format!(
                r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId",
                       "securityCasePriorityId", "entities")
                   VALUES ('{id}', 1, '{{project}}', 'Example Store is open to the internet', '{status}', '{priority}',
                       '{entities}'::jsonb)"#
            ),
        ])
        .await?;
    Ok(id)
}

/// An open exposure issue of `check` on `store`, found two days ago, held by `case`.
async fn issue(
    platform: &Platform,
    store: Uuid,
    case: Uuid,
    check: &str,
    severity: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                   "title", "severity", "status", "firstDetectedAt", "securityCaseId")
               VALUES ('{id}', 1, '{{project}}', '{store}', '{id}', '{check}', 'Example Store is open to the internet',
                   '{severity}', 'Open', now() - interval '2 days', '{case}')"#
        )])
        .await?;
    Ok(id)
}

async fn ask(
    platform: &Platform,
    caller: &crate::support::Caller,
    case: &str,
    action: &str,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    platform
        .post_api(
            caller,
            &format!("/security-case/{case}/exposure-assessment{action}"),
            body,
        )
        .await
}

/// What the case keeps, and the lines its timeline says of the assessment.
async fn kept(platform: &Platform, case: Uuid) -> TestResult<(Value, Vec<String>)> {
    let assessment = platform
        .read(&format!(
            r#"SELECT "exposureAssessment" AS "kept" FROM "SecurityCase" WHERE "_id" = '{case}'"#
        ))
        .await?
        .into_iter()
        .next()
        .map(|row| row["kept"].clone())
        .unwrap_or(Value::Null);
    let lines = platform
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown" AS "line" FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = '{case}' AND "securityCaseFeedEventType" = 'ExposureAssessment'
               ORDER BY "createdAt""#
        ))
        .await?
        .iter()
        .filter_map(|row| row["line"].as_str().map(str::to_string))
        .collect();
    Ok((assessment, lines))
}

#[tokio::test]
async fn a_person_assesses_a_case_s_exposure_and_its_readers_read_what_plain_code_works_out(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let (member, member_id) = platform.member_with(&[("SecurityMember", &[])]).await?;
    let viewer = platform.member("SecurityViewer").await?;
    let bucket = store(&platform, "example-bucket", "Restricted").await?;
    let case = case(&platform, &["example-bucket"]).await?;
    issue(&platform, bucket, case, "public-read", "Critical").await?;
    let case_text = case.to_string();

    // Not assessed yet: the stores it is about, and nothing worked out.
    let (status, before) = ask(&platform, &member, &case_text, "", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before["securityCaseId"], json!(case_text));
    assert_eq!(
        before["stores"],
        json!([{ "dataStoreId": bucket.to_string(), "name": "Example Store example-bucket",
                 "kind": "AWS S3 Bucket", "sensitivity": "Restricted" }])
    );
    assert_eq!(before["assessment"], Value::Null);
    assert_eq!(before["view"], Value::Null);
    assert_eq!(before["facts"], json!([]));
    assert_eq!(before["checklist"], json!([]));
    assert!(before.get("dataStoreId").is_none());
    assert_eq!(
        (
            &before["isAiEnabled"],
            &before["canChange"],
            &before["canDraft"]
        ),
        (&json!(true), &json!(true), &json!(true))
    );
    // A reader who may not edit the case may not change it.
    let (status, read_only) = ask(&platform, &viewer, &case_text, "", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{read_only}");
    assert_eq!(
        (&read_only["canChange"], &read_only["canDraft"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(kept(&platform, case).await?, (Value::Null, Vec::new()));

    // The person starts it: the case keeps the store and who started it, and its timeline says so.
    let (status, assessed) = ask(&platform, &member, &case_text, "/assess", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{assessed}");
    assert_eq!(assessed["dataStoreId"], json!(bucket.to_string()));
    assert_eq!(assessed["assessment"]["startedBy"], json!("Person"));
    assert_eq!(assessed["assessment"]["startedByUserId"], json!(member_id));
    assert_eq!(assessed["assessment"]["language"], json!("en"));
    assert_eq!(assessed["editors"], json!({ member_id: "Ada" }));
    let view = &assessed["view"];
    assert_eq!(view["store"]["name"], json!("Example Store example-bucket"));
    assert_eq!(view["store"]["exposure"], json!("Public"));
    assert_eq!(view["exposureIssues"][0]["checkId"], json!("public-read"));
    assert_eq!(view["window"]["isStillOpen"], json!(true));
    assert_eq!(view["whose"]["dataTypes"][0]["id"], json!("email-address"));
    assert!(
        assessed["facts"]
            .as_array()
            .is_some_and(|facts| !facts.is_empty()),
        "{assessed}"
    );
    // The playbook's checklist, each line without a task: the case has none.
    assert_eq!(assessed["checklist"].as_array().map(Vec::len), Some(4));
    let (stored, lines) = kept(&platform, case).await?;
    assert_eq!(stored["dataStoreId"], json!(bucket.to_string()));
    assert_eq!(stored["startedBy"], json!("Person"));
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].ends_with("** assessed this exposure: how long the store was open, who could read it, whose data it was and which breach laws may apply. It is on the case's Overview, under Was It a Breach?"),
        "{}",
        lines[0]
    );
    assert!(lines[0].starts_with("**[Ada]("), "{}", lines[0]);

    // Asking again for the same store changes nothing.
    let (status, again) = ask(&platform, &member, &case_text, "/assess", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["assessment"], assessed["assessment"]);
    assert_eq!(kept(&platform, case).await?.1.len(), 1);

    // Where the people live, and whose data it is, as the person says: the timeline says they said.
    let (status, placed) = ask(
        &platform,
        &member,
        &case_text,
        "/people",
        json!({ "places": ["US-CA", "EEA", "US-CA", "Nowhere"] }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{placed}");
    assert_eq!(
        placed["assessment"]["peopleLiveIn"]["places"],
        json!(["US-CA", "EEA"])
    );
    assert_eq!(
        placed["assessment"]["peopleLiveIn"]["saidByUserId"],
        json!(member_id)
    );
    let (status, held) = ask(
        &platform,
        &member,
        &case_text,
        "/held-for",
        json!({ "forAnother": true }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{held}");
    assert_eq!(held["assessment"]["dataHeldFor"]["forAnother"], json!(true));
    let (status, taken_back) = ask(
        &platform,
        &member,
        &case_text,
        "/held-for",
        json!({ "forAnother": null }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{taken_back}");
    assert!(taken_back["assessment"].get("dataHeldFor").is_none());
    let lines = kept(&platform, case).await?.1;
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert!(lines[1].ends_with("** said where the people the exposed data is about live. The exposure assessment's breach laws follow it."));
    assert!(lines[2].ends_with("** said the organization holds the exposed data for another organization. The exposure assessment adds the notices owed to the data's owner."));
    assert!(lines[3].ends_with("** took back the answer to whose data the exposed store holds."));
    for (action, body, why) in [
        ("/people", json!({ "places": "US-CA" }), "Say where the people the data is about live, as a list of places."),
        ("/held-for", json!({ "forAnother": "yes" }), "Say whether your organization holds this data for another organization: true, false, or null to take the answer back."),
        ("/held-for", json!({}), "Say whether your organization holds this data for another organization: true, false, or null to take the answer back."),
    ] {
        let (status, answer) = ask(&platform, &member, &case_text, action, body).await?;
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused(why)));
    }

    // Its readers read it as it is now.
    let (status, read) = ask(&platform, &viewer, &case_text, "", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["assessment"], taken_back["assessment"]);
    assert_eq!(read["view"]["store"], assessed["view"]["store"]);
    Ok(())
}

#[tokio::test]
async fn a_case_about_two_stores_is_assessed_for_the_one_a_person_picks_and_refusals_say_why(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember").await?;
    store(&platform, "example-one", "Confidential").await?;
    let two = store(&platform, "example-two", "Internal").await?;
    let case = case(&platform, &["example-one", "example-two"]).await?;
    let case_text = case.to_string();

    let (status, answer) = ask(&platform, &member, &case_text, "/assess", json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("This case is about more than one data store. Say which store to assess.")
        )
    );
    let (status, answer) = ask(
        &platform,
        &member,
        &case_text,
        "/assess",
        json!({ "dataStoreId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::NOT_FOUND,
            refused("This security case is about no data store you may read, so there is no exposure to assess.")
        )
    );
    let (status, answer) = ask(
        &platform,
        &member,
        &case_text,
        "/assess",
        json!({ "dataStoreId": 7 }),
    )
    .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("Say which data store to assess by its ID.")
        )
    );
    assert_eq!(kept(&platform, case).await?, (Value::Null, Vec::new()));

    // Nothing to say of an exposure not assessed yet.
    let (status, answer) = ask(
        &platform,
        &member,
        &case_text,
        "/people",
        json!({ "places": ["EEA"] }),
    )
    .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("This case has no exposure assessment yet. Assess the exposure first.")
        )
    );

    let (status, assessed) = ask(
        &platform,
        &member,
        &case_text,
        "/assess",
        json!({ "dataStoreId": two.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{assessed}");
    assert_eq!(assessed["dataStoreId"], json!(two.to_string()));
    // A store with no exposure issue: no window to count from.
    assert_eq!(assessed["view"]["exposureIssues"], json!([]));
    // Once one is assessed, it is the one assessed again.
    let (status, again) = ask(&platform, &member, &case_text, "/assess", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["dataStoreId"], json!(two.to_string()));

    // A case that is no case, and one of no project of the caller's.
    let (status, answer) = ask(&platform, &member, "not-a-case", "", json!({})).await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused("Not found."))
    );
    let (status, answer) = ask(
        &platform,
        &member,
        &Uuid::new_v4().to_string(),
        "",
        json!({}),
    )
    .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::NOT_FOUND, refused("Security case not found."))
    );

    // Who may read the store's findings but not the case is refused in the assessment's words,
    // and who may edit cases but not read the store may not change it: Node's NotAuthorized, 422.
    let findings_only = platform.member("ReadDataStoreFinding").await?;
    let (status, answer) = ask(&platform, &findings_only, &case_text, "", json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            refused("An exposure assessment names what a data store holds, so it takes reading the security case, the data store and the store's findings. Ask a Project Admin for a role that reads all three.")
        )
    );
    let editor_only = platform.member("EditSecurityCase").await?;
    let (status, answer) = ask(&platform, &editor_only, &case_text, "/assess", json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            refused("Changing an exposure assessment takes permission to edit the security case, and to read the data store and its findings.")
        )
    );
    // A viewer is refused by the route itself.
    let viewer = platform.member("SecurityViewer").await?;
    let (status, answer) = ask(&platform, &viewer, &case_text, "/assess", json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            refused("You do not have permission to do this in Data Security.")
        )
    );
    // The assessment's other actions are not served yet.
    let (status, answer) = ask(&platform, &member, &case_text, "/draft", json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("Data Security is not served by this OneUptime server yet.")
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_critical_exposure_of_sensitive_data_is_assessed_on_its_own_once() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(platform.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let dashboard = DashboardUrl::new(true, "oneuptime.example.com");
    let project_id = Uuid::parse_str(platform.project)?;
    let desk = Desk {
        service: &service,
        pool: &platform.pool,
        clickhouse: None,
        dashboard: &dashboard,
        project_id,
        now: chrono::Utc::now(),
    };
    let restricted = store(&platform, "example-restricted", "Restricted").await?;
    let opened = case(&platform, &["example-restricted"]).await?;
    let critical = issue(&platform, restricted, opened, "public-read", "Critical").await?;

    assert_eq!(
        run(&desk, opened, critical).await,
        RunOutcome {
            started: true,
            skipped: None
        }
    );
    let (stored, lines) = kept(&platform, opened).await?;
    assert_eq!(stored["dataStoreId"], json!(restricted.to_string()));
    assert_eq!(stored["startedBy"], json!("DataSecurity"));
    assert!(stored.get("startedByUserId").is_none());
    assert_eq!(
        lines,
        vec!["Data Security assessed this exposure: how long the store was open, who could read it, whose data it was and which breach laws may apply. It is on the case's Overview, under Was It a Breach?".to_string()]
    );
    // Once per case: never over one already started.
    assert_eq!(
        run(&desk, opened, critical).await.skipped,
        Some(RunSkip::AlreadyAssessed)
    );
    assert_eq!(kept(&platform, opened).await?.1.len(), 1);

    // A High exposure, or one of Internal data, is assessed only when a person asks.
    let other = case(&platform, &["example-restricted"]).await?;
    let high = issue(&platform, restricted, other, "public-read", "High").await?;
    assert_eq!(
        run(&desk, other, high).await.skipped,
        Some(RunSkip::NotAssessedOnItsOwn)
    );
    let internal = store(&platform, "example-internal", "Internal").await?;
    let internal_case = case(&platform, &["example-internal"]).await?;
    let internal_issue = issue(
        &platform,
        internal,
        internal_case,
        "public-read",
        "Critical",
    )
    .await?;
    assert_eq!(
        run(&desk, internal_case, internal_issue).await.skipped,
        Some(RunSkip::NotAssessedOnItsOwn)
    );
    assert_eq!(kept(&platform, other).await?, (Value::Null, Vec::new()));
    // An issue that is gone, or of an archived store.
    assert_eq!(
        run(&desk, other, Uuid::new_v4()).await.skipped,
        Some(RunSkip::IssueGone)
    );
    platform
        .run(&[&format!(
            r#"UPDATE "DataStore" SET "isArchived" = true WHERE "_id" = '{restricted}'"#
        )])
        .await?;
    let archived = case(&platform, &["example-restricted"]).await?;
    let on_archived = issue(&platform, restricted, archived, "public-read", "Critical").await?;
    assert_eq!(
        run(&desk, archived, on_archived).await.skipped,
        Some(RunSkip::IssueGone)
    );
    Ok(())
}
