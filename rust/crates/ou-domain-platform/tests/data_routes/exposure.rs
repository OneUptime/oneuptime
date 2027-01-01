//! A security case's exposure assessment, read, started, written up by OneUptime AI and edited
//! through `POST /api/security-case/:id/exposure-assessment` and
//! `.../{assess,people,held-for,draft,edit}`, against a real PostgreSQL; and started - and written
//! up as the project's Data Security AI rules allow - on its own by `DataSecurity:AssessExposure`
//! for a Critical exposure of sensitive data. Plain code works the assessment out every time it is
//! read: the case keeps which store it is about, who started it and the write-up, and its timeline
//! says when - never what it says.

use crate::common::TestResult;
use crate::support::{refused, Limit, Platform};
use async_trait::async_trait;
use axum::extract::{Path as AxumPath, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::Router;
use chrono::{Duration, Utc};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::caller_guard::AI_UNAVAILABLE;
use ou_domain_platform::data_security::exposure::assessment::{Desk, DraftOutcome, DraftSkip};
use ou_domain_platform::data_security::exposure::reader::{
    NOT_ABOUT_A_STORE_MESSAGE, READ_REFUSED_MESSAGE,
};
use ou_domain_platform::data_security::exposure::run::{run, RunAiSkip, RunOutcome, RunSkip};
use ou_domain_platform::data_security::exposure::stored::DraftPart;
use ou_domain_platform::state::PlatformConfig;
use ou_model_hooks::DashboardUrl;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

/// OneUptime AI as a test scripts it: every call answered with `answer`, what it was asked kept,
/// and work on its own stopped by `blocker`, when there is one.
#[derive(Debug)]
struct Model {
    answer: String,
    blocker: Option<&'static str>,
    calls: Mutex<Vec<AiLogRequest>>,
}

impl Model {
    fn answering(answer: &str) -> Arc<Self> {
        Self::blocked_by(answer, None)
    }

    fn blocked_by(answer: &str, blocker: Option<&'static str>) -> Arc<Self> {
        Arc::new(Self {
            answer: answer.to_string(),
            blocker,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<AiLogRequest> {
        self.calls.lock().clone()
    }
}

#[async_trait]
impl ProjectLlm for Model {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.feature = Some(request.feature.clone());
        self.calls.lock().push(request);
        Ok(AiLogResponse {
            content: self.answer.clone(),
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }

    async fn automatic_work_blocker(
        &self,
        _project_id: Uuid,
        _llm_provider_id: Option<Uuid>,
    ) -> Result<Option<&'static str>, DbError> {
        Ok(self.blocker)
    }
}

/// OneUptime AI's write-up of an exposure, as a model writes it: every part held to the facts it
/// cites but the summary, which says a number none of them holds.
fn write_up() -> String {
    json!({
        "explanation": { "markdown": "Example Store was open to anyone on the internet. Treat its email addresses as read, and close it first.", "facts": ["F1", "F2"] },
        "regulatorNotice": { "markdown": "We write to tell you that one of our data stores was open to the internet. Contact: [contact details of your data protection officer].", "facts": ["F1"] },
        "peopleNotice": { "markdown": "Your email address was in a data store anyone on the internet could open. Watch for phishing emails (F2).", "facts": ["F2"] },
        "internalSummary": { "markdown": "Example Store held about 99,999 email addresses and was open to the internet.", "facts": ["F1", "F2"] },
    })
    .to_string()
}

/// The parts a call asked the model to write.
fn asked(call: &AiLogRequest) -> TestResult<Vec<String>> {
    let sent: Value = serde_json::from_str(&call.messages[1].content)?;
    Ok(sent["write"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part["part"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default())
}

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

/// A permission to read findings may reach those of some stores alone. Of a case's stores, each
/// person sees and assesses those whose findings they may read, and reads the assessment of none
/// other.
#[tokio::test]
async fn a_stores_exposure_is_assessed_and_read_by_who_may_read_its_findings() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let (one, two) = (
        store(&platform, "example-one", "Restricted").await?,
        store(&platform, "example-two", "Internal").await?,
    );
    let case = case(&platform, &["example-one", "example-two"]).await?;
    issue(&platform, one, case, "public-read", "Critical").await?;
    let label = platform.label().await?;
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{one}', '{label}')"#
        )])
        .await?;
    let case_text = case.to_string();
    let of_one = json!({ "dataStoreId": one.to_string() });
    // The stores whose findings each may read: Example One carries the label, and the last but
    // one owns it.
    let mut readers = Vec::new();
    for (limits, is_owner, read) in [
        (vec![Limit::Project], false, vec![one, two]),
        (vec![Limit::Label(label)], false, vec![one]),
        (
            vec![Limit::Project, Limit::BlockedOn(label)],
            false,
            vec![two],
        ),
        (vec![Limit::Owned], true, vec![one]),
        (vec![Limit::Owned], false, Vec::new()),
    ] {
        let mut grants = vec![
            ("ReadSecurityCase", Limit::Project),
            ("EditSecurityCase", Limit::Project),
            ("ReadDataStore", Limit::Project),
        ];
        grants.extend(
            limits
                .into_iter()
                .map(|limit| ("ReadDataStoreFinding", limit)),
        );
        let (reader, user) = platform.limited_member(&grants).await?;
        if is_owner {
            platform
                .run(&[&format!(
                    r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId")
                       VALUES (1, '{{project}}', '{user}', '{one}')"#
                )])
                .await?;
        }
        readers.push((reader, read));
    }

    for (at, (reader, read)) in readers.iter().enumerate() {
        let (status, answer) = ask(&platform, reader, &case_text, "", json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{at}: {answer}");
        let mut shown: Vec<String> = answer["stores"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|store| store["dataStoreId"].as_str().map(str::to_string))
            .collect();
        let mut expected: Vec<String> = read.iter().map(Uuid::to_string).collect();
        shown.sort();
        expected.sort();
        assert_eq!(shown, expected, "{at}");
        if !read.contains(&one) {
            let asked = ask(&platform, reader, &case_text, "/assess", of_one.clone()).await?;
            let not_about = (StatusCode::NOT_FOUND, refused(NOT_ABOUT_A_STORE_MESSAGE));
            assert_eq!(asked, not_about, "{at}");
        }
    }
    assert_eq!(kept(&platform, case).await?, (Value::Null, Vec::new()));

    let (status, assessed) = ask(&platform, &readers[0].0, &case_text, "/assess", of_one).await?;
    assert_eq!(status, StatusCode::OK, "{assessed}");
    let stored = kept(&platform, case).await?;
    for (at, (reader, read)) in readers.iter().enumerate() {
        let (status, mut answer) = ask(&platform, reader, &case_text, "", json!({})).await?;
        if read.contains(&one) {
            assert_eq!(status, StatusCode::OK, "{at}: {answer}");
            // Each answer says when it was given.
            answer["view"]["now"] = assessed["view"]["now"].clone();
            assert_eq!(answer["view"], assessed["view"], "{at}");
            continue;
        }
        let refusal = (
            StatusCode::UNPROCESSABLE_ENTITY,
            refused(READ_REFUSED_MESSAGE),
        );
        assert_eq!((status, answer), refusal, "{at}");
        for (action, body) in [
            ("/assess", json!({})),
            ("/people", json!({ "places": ["EEA"] })),
            ("/held-for", json!({ "forAnother": true })),
        ] {
            let asked = ask(&platform, reader, &case_text, action, body).await?;
            assert_eq!(asked, refusal, "{at}: {action}");
        }
    }
    assert_eq!(kept(&platform, case).await?, stored);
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
    // Without OneUptime AI on the server, no write-up is served.
    let (status, answer) = ask(&platform, &member, &case_text, "/draft", json!({})).await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused(AI_UNAVAILABLE)),
        "/draft"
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
        clouds: None,
        secrets: ("", None),
        project_id,
        now: chrono::Utc::now(),
    };
    let restricted = store(&platform, "example-restricted", "Restricted").await?;
    let opened = case(&platform, &["example-restricted"]).await?;
    let critical = issue(&platform, restricted, opened, "public-read", "Critical").await?;
    // The project's OneUptime AI does not work on its own: the assessment is started all the same.
    let model = Model::answering(&write_up());
    let model = model.as_ref();

    assert_eq!(
        run(&desk, model, opened, critical).await,
        RunOutcome {
            started: true,
            skipped: None,
            ai_skipped: Some(RunAiSkip::AiOff),
            drafted: None,
        }
    );
    assert!(model.calls().is_empty());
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
        run(&desk, model, opened, critical).await.skipped,
        Some(RunSkip::AlreadyAssessed)
    );
    assert_eq!(kept(&platform, opened).await?.1.len(), 1);

    // A High exposure, or one of Internal data, is assessed only when a person asks.
    let other = case(&platform, &["example-restricted"]).await?;
    let high = issue(&platform, restricted, other, "public-read", "High").await?;
    assert_eq!(
        run(&desk, model, other, high).await.skipped,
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
        run(&desk, model, internal_case, internal_issue)
            .await
            .skipped,
        Some(RunSkip::NotAssessedOnItsOwn)
    );
    assert_eq!(kept(&platform, other).await?, (Value::Null, Vec::new()));
    // An issue that is gone, or of an archived store.
    assert_eq!(
        run(&desk, model, other, Uuid::new_v4()).await.skipped,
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
        run(&desk, model, archived, on_archived).await.skipped,
        Some(RunSkip::IssueGone)
    );
    Ok(())
}

#[tokio::test]
async fn a_person_has_oneuptime_ai_write_up_a_case_s_exposure_and_writes_a_part_themselves(
) -> TestResult {
    let model = Model::answering(&write_up());
    let Some(platform) = Platform::start_asking(Arc::clone(&model) as Arc<dyn ProjectLlm>).await?
    else {
        return Ok(());
    };
    let (member, member_id) = platform.member_with(&[("SecurityMember", &[])]).await?;
    let bucket = store(&platform, "example-bucket", "Restricted").await?;
    let unassessed = case(&platform, &["example-bucket"]).await?;
    let case = case(&platform, &["example-bucket"]).await?;
    issue(&platform, bucket, case, "public-read", "Critical").await?;
    let case_text = case.to_string();

    // Not assessed yet: asking for the write-up assesses it first.
    let (status, drafted) = ask(&platform, &member, &case_text, "/draft", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{drafted}");
    assert_eq!(drafted["assessment"]["startedBy"], json!("Person"));
    let sections = &drafted["assessment"]["sections"];
    assert_eq!(
        sections["explanation"]["markdown"],
        json!("Example Store was open to anyone on the internet. Treat its email addresses as read, and close it first.")
    );
    assert_eq!(sections["explanation"]["source"], json!("Drafted"));
    assert!(
        sections["explanation"]["factsHash"].is_string(),
        "{sections}"
    );
    // The ids it cited are taken out of its words.
    assert_eq!(
        sections["peopleNotice"]["markdown"],
        json!("Your email address was in a data store anyone on the internet could open. Watch for phishing emails.")
    );
    assert!(sections["regulatorNotice"]["markdown"]
        .as_str()
        .is_some_and(
            |notice| notice.ends_with("[contact details of your data protection officer].")
        ));
    // The summary said a number none of the facts holds, and the notice to the data's owner is
    // no part of this assessment: neither is kept.
    assert!(sections.get("internalSummary").is_none(), "{sections}");
    assert!(sections.get("ownerNotice").is_none(), "{sections}");
    assert!(drafted["assessment"]["draftedAt"].is_string());
    assert_eq!(drafted["staleParts"], json!([]));
    assert_eq!(drafted["canDraft"], json!(true));

    // OneUptime AI was asked once, as the person, under the request's own label, for every part.
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.feature, "AI Data Security Exposure Assessment Request");
    assert_eq!(
        call.user_id.map(|id| id.to_string()).as_deref(),
        Some(member_id)
    );
    assert_eq!(call.max_tokens, Some(5000));
    assert_eq!(call.temperature, Some(0.0));
    assert!(!call.protect_request_parameters);
    assert!(!call.store_content_previews);
    assert_eq!(call.llm_provider_id, None);
    assert_eq!(
        asked(call)?,
        vec![
            "explanation",
            "regulatorNotice",
            "peopleNotice",
            "internalSummary"
        ]
    );

    // The case keeps it, and its timeline says it was written up - never what it says.
    let (stored, lines) = kept(&platform, case).await?;
    assert_eq!(stored["sections"], drafted["assessment"]["sections"]);
    assert_eq!(stored["language"], json!("en"));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(
        lines[1],
        "OneUptime AI wrote up the exposure assessment, for a person to review and edit: **What This Means, Notice to the Regulator, Notice to the People Affected**. Nothing was sent."
    );

    // A person writes the regulator's notice themselves: cleaned, and theirs from then on.
    let (status, edited) = ask(
        &platform,
        &member,
        &case_text,
        "/edit",
        json!({ "part": "regulatorNotice", "markdown": "## Our notice\nWe tell the regulator ourselves, today." }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{edited}");
    let notice = edited["assessment"]["sections"]["regulatorNotice"].clone();
    assert_eq!(
        notice["markdown"],
        json!("We tell the regulator ourselves, today.")
    );
    assert_eq!(notice["source"], json!("Edited"));
    assert_eq!(notice["editedByUserId"], json!(member_id));
    assert_eq!(notice["factKeys"], json!([]));
    assert_eq!(edited["editors"], json!({ member_id: "Ada" }));
    let lines = kept(&platform, case).await?.1;
    assert!(
        lines[2].starts_with(
            "The exposure assessment's **Notice to the Regulator** was edited by **[Ada]("
        ),
        "{}",
        lines[2]
    );

    // Written up again: the part a person wrote is not asked for, and stands.
    let (status, again) = ask(&platform, &member, &case_text, "/draft", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["assessment"]["sections"]["regulatorNotice"], notice);
    let calls = model.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        asked(&calls[1])?,
        vec!["explanation", "peopleNotice", "internalSummary"]
    );

    // Every part a person's: nothing is left for OneUptime AI to draft.
    let mut last = Value::Null;
    for part in ["explanation", "peopleNotice", "internalSummary"] {
        let (status, answer) = ask(
            &platform,
            &member,
            &case_text,
            "/edit",
            json!({ "part": part, "markdown": "Our own words for this part." }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        last = answer;
    }
    assert_eq!(last["canDraft"], json!(false));
    let (status, answer) = ask(&platform, &member, &case_text, "/draft", json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("A person wrote every part of this assessment's write-up, so there is nothing for OneUptime AI to draft.")
        )
    );
    assert_eq!(model.calls().len(), 2);

    // A part whose words are taken out is OneUptime AI's to draft again.
    let (status, cleared) = ask(
        &platform,
        &member,
        &case_text,
        "/edit",
        json!({ "part": "explanation", "markdown": "  " }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(cleared["assessment"]["sections"]
        .get("explanation")
        .is_none());
    assert_eq!(cleared["canDraft"], json!(true));

    // Refusals, in Node's words.
    for (body, why) in [
        (
            json!({ "part": "closingNote", "markdown": "Words." }),
            "Say which part of the assessment to save, and its words.",
        ),
        (
            json!({ "part": "explanation" }),
            "Say which part of the assessment to save, and its words.",
        ),
        (
            json!({ "part": "explanation", "markdown": "x".repeat(20_001) }),
            "This draft is longer than an assessment keeps. Shorten it, then save it again.",
        ),
    ] {
        let (status, answer) = ask(&platform, &member, &case_text, "/edit", body).await?;
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused(why)));
    }
    let editor_only = platform.member("EditSecurityCase").await?;
    for (action, body) in [
        ("/draft", json!({})),
        (
            "/edit",
            json!({ "part": "explanation", "markdown": "Words." }),
        ),
    ] {
        let (status, answer) = ask(&platform, &editor_only, &case_text, action, body).await?;
        assert_eq!(
            (status, answer),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                refused("Changing an exposure assessment takes permission to edit the security case, and to read the data store and its findings.")
            ),
            "{action}"
        );
    }
    let viewer = platform.member("SecurityViewer").await?;
    let (status, answer) = ask(&platform, &viewer, &case_text, "/draft", json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            refused("You do not have permission to do this in Data Security.")
        )
    );
    // A case not assessed yet has no part to save.
    let (status, answer) = ask(
        &platform,
        &member,
        &unassessed.to_string(),
        "/edit",
        json!({ "part": "explanation", "markdown": "Words." }),
    )
    .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("This case has no exposure assessment yet. Assess the exposure first.")
        )
    );
    assert_eq!(model.calls().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_write_up_that_holds_to_none_of_its_facts_keeps_nothing() -> TestResult {
    let model = Model::answering("Sorry, I cannot help with that.");
    let Some(platform) = Platform::start_asking(Arc::clone(&model) as Arc<dyn ProjectLlm>).await?
    else {
        return Ok(());
    };
    let (member, _) = platform.member_with(&[("SecurityMember", &[])]).await?;
    let bucket = store(&platform, "example-bucket", "Restricted").await?;
    let case = case(&platform, &["example-bucket"]).await?;
    issue(&platform, bucket, case, "public-read", "Critical").await?;

    let (status, answer) = ask(&platform, &member, &case.to_string(), "/draft", json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("OneUptime AI's write-up did not hold to the assessment's facts, so none of it was kept. Try again in a moment, or write the notices yourself.")
        )
    );
    assert_eq!(model.calls().len(), 1);
    // It was assessed first, and that stands; nothing of the answer is kept, nor said.
    let (stored, lines) = kept(&platform, case).await?;
    assert_eq!(stored["dataStoreId"], json!(bucket.to_string()));
    assert_eq!(stored["sections"], json!({}));
    assert!(stored.get("draftedAt").is_none());
    assert_eq!(lines.len(), 1, "{lines:?}");
    Ok(())
}

#[tokio::test]
async fn oneuptime_ai_writes_up_a_critical_exposure_on_its_own_as_the_project_s_rules_allow(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
               WHERE "_id" = '{project}'"#,
        ])
        .await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(platform.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let dashboard = DashboardUrl::new(true, "oneuptime.example.com");
    let desk = Desk {
        service: &service,
        pool: &platform.pool,
        clickhouse: None,
        dashboard: &dashboard,
        clouds: None,
        secrets: ("", None),
        project_id: Uuid::parse_str(platform.project)?,
        now: chrono::Utc::now(),
    };
    let restricted = store(&platform, "example-restricted", "Restricted").await?;
    let model = Model::answering(&write_up());
    let opened = case(&platform, &["example-restricted"]).await?;
    let critical = issue(&platform, restricted, opened, "public-read", "Critical").await?;

    assert_eq!(
        run(&desk, model.as_ref(), opened, critical).await,
        RunOutcome {
            started: true,
            skipped: None,
            ai_skipped: None,
            drafted: Some(DraftOutcome::Drafted(vec![
                DraftPart::Explanation,
                DraftPart::RegulatorNotice,
                DraftPart::PeopleNotice
            ])),
        }
    );
    // On its own: under the autonomous label, as no person, its call's bounds kept.
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].feature, "AI Data Security Exposure Assessment");
    assert_eq!(calls[0].user_id, None);
    assert!(calls[0].protect_request_parameters);
    assert_eq!(calls[0].llm_provider_id, None);
    assert_eq!(
        asked(&calls[0])?,
        vec![
            "explanation",
            "regulatorNotice",
            "peopleNotice",
            "internalSummary"
        ]
    );
    let (stored, lines) = kept(&platform, opened).await?;
    assert_eq!(stored["startedBy"], json!("DataSecurity"));
    assert_eq!(
        stored["sections"]["explanation"]["source"],
        json!("Drafted")
    );
    assert_eq!(stored["language"], json!("en"));
    assert_eq!(
        lines,
        vec![
            "Data Security assessed this exposure: how long the store was open, who could read it, whose data it was and which breach laws may apply. It is on the case's Overview, under Was It a Breach?".to_string(),
            "OneUptime AI wrote up the exposure assessment, for a person to review and edit: **What This Means, Notice to the Regulator, Notice to the People Affected**. Nothing was sent.".to_string(),
        ]
    );

    // No provider it could use: started, and nothing written - a person can still ask.
    let unprovided = Model::blocked_by(&write_up(), Some("provider_missing"));
    let second = case(&platform, &["example-restricted"]).await?;
    let second_issue = issue(&platform, restricted, second, "public-read", "Critical").await?;
    assert_eq!(
        run(&desk, unprovided.as_ref(), second, second_issue)
            .await
            .drafted,
        Some(DraftOutcome::Skipped(DraftSkip::NoLlmProvider))
    );
    assert!(unprovided.calls().is_empty());
    assert!(kept(&platform, second).await?.0["sections"]
        .as_object()
        .is_some_and(serde_json::Map::is_empty));

    // A rule that turns the issue's Analyze work off: started, not written up.
    platform
        .run(&[
            r#"INSERT INTO "AutoRemediationRule" ("version", "projectId", "name", "isEnabled",
                   "triggerEntityType", "dataSecurityChecks", "dataSecurityAnalyze",
                   "dataSecurityContain", "dataSecurityFix", "dataSecurityJudge")
               VALUES (1, '{project}', 'Exposures', true, 'DataSecurityIssue', '["public-read"]',
                   'Off', 'Off', 'Off', 'Off')"#,
        ])
        .await?;
    let third = case(&platform, &["example-restricted"]).await?;
    let third_issue = issue(&platform, restricted, third, "public-read", "Critical").await?;
    let outcome = run(&desk, model.as_ref(), third, third_issue).await;
    assert_eq!(
        (outcome.started, outcome.ai_skipped, outcome.drafted),
        (true, Some(RunAiSkip::AnalyzeOff), None)
    );
    // ...and with rules that match none of its issues, none is written up either.
    platform
        .run(&[
            r#"UPDATE "AutoRemediationRule" SET "dataSecurityChecks" = '["no-owner"]'
               WHERE "projectId" = '{project}'"#,
        ])
        .await?;
    let fourth = case(&platform, &["example-restricted"]).await?;
    let fourth_issue = issue(&platform, restricted, fourth, "public-read", "Critical").await?;
    assert_eq!(
        run(&desk, model.as_ref(), fourth, fourth_issue)
            .await
            .ai_skipped,
        Some(RunAiSkip::NoMatchingRule)
    );
    assert_eq!(model.calls().len(), 1);

    // A rule that has the issue analyzed: written up after its notes, which the case's timeline
    // names.
    platform
        .run(&[
            r#"UPDATE "AutoRemediationRule" SET "dataSecurityChecks" = '["public-read"]',
                   "dataSecurityAnalyze" = 'WithoutAsking', "aiContext" = 'Restricted: Example Bank.'
               WHERE "projectId" = '{project}'"#,
        ])
        .await?;
    let fifth = case(&platform, &["example-restricted"]).await?;
    let fifth_issue = issue(&platform, restricted, fifth, "public-read", "Critical").await?;
    let outcome = run(&desk, model.as_ref(), fifth, fifth_issue).await;
    assert!(
        matches!(outcome.drafted, Some(DraftOutcome::Drafted(_))),
        "{outcome:?}"
    );
    let calls = model.calls();
    assert_eq!(calls.len(), 2);
    let notes_in = |call: &AiLogRequest| {
        call.messages[0].content.contains(
            "<project_ai_context source=\"ai_rule\" rule=\"Exposures\">\nRestricted: Example Bank.\n</project_ai_context>",
        )
    };
    assert!(!notes_in(&calls[0]));
    assert!(notes_in(&calls[1]), "{}", calls[1].messages[0].content);
    let said = platform
        .read(
            r#"SELECT "securityCaseId", "feedInfoInMarkdown" AS "line" FROM "SecurityCaseFeed"
               WHERE "projectId" = '{project}' AND "securityCaseFeedEventType" = 'AiContext'"#,
        )
        .await?;
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0]["securityCaseId"], json!(fifth));
    let line = said[0]["line"].as_str().unwrap_or_default();
    assert!(
        line.starts_with(
            "**AI Data Security Exposure Assessment:** Read the AI context of AI rule \"Exposures\" (about "
        ),
        "{line}"
    );
    Ok(())
}

/// Formats a UTC timestamp in S3 server access log format (`[06/Feb/2019:00:00:38 +0000]`).
fn s3_log_time(at: chrono::DateTime<Utc>) -> String {
    at.format("[%d/%b/%Y:%H:%M:%S +0000]").to_string()
}

/// Formats a UTC timestamp in S3 server access log object key stamp format.
fn s3_key_stamp(at: chrono::DateTime<Utc>) -> String {
    at.format("%Y-%m-%d-%H-%M-%S").to_string()
}

/// Starts a local mock S3 HTTP server answering `GetBucketLogging`, `ListObjectsV2`, and
/// `GetObject`, asserting that every request carries AWS SigV4 headers.
async fn start_mock_s3(
    source_bucket: String,
    target_bucket: String,
    prefix: String,
    objects: HashMap<String, String>,
) -> TestResult<(String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>)> {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let objects = Arc::new(objects);
    let seen_bucket = Arc::clone(&seen);
    let objects_list = Arc::clone(&objects);
    let seen_object = Arc::clone(&seen);
    let objects_get = Arc::clone(&objects);

    let app = Router::new()
        .route(
            "/aws/s3/{region}/{bucket}",
            get(
                move |AxumPath((region, bucket)): AxumPath<(String, String)>,
                      Query(query): Query<HashMap<String, String>>,
                      headers: HeaderMap| {
                    let seen = Arc::clone(&seen_bucket);
                    let objects = Arc::clone(&objects_list);
                    let source_bucket = source_bucket.clone();
                    let target_bucket = target_bucket.clone();
                    let prefix = prefix.clone();
                    async move {
                        let has_sigv4 = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(|v| v.starts_with("AWS4-HMAC-SHA256 "))
                            && headers.contains_key("x-amz-date")
                            && headers.contains_key("x-amz-content-sha256");
                        if !has_sigv4 {
                            return (StatusCode::FORBIDDEN, "Missing SigV4 headers".to_string());
                        }
                        if query.contains_key("logging") {
                            seen.lock()
                                .push(format!("GetBucketLogging:{region}/{bucket}"));
                            if bucket != source_bucket {
                                return (StatusCode::NOT_FOUND, String::new());
                            }
                            let xml = format!(
                                r#"<?xml version="1.0" encoding="UTF-8"?>
<BucketLoggingStatus xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
  <LoggingEnabled>
    <TargetBucket>{target_bucket}</TargetBucket>
    <TargetPrefix>{prefix}</TargetPrefix>
  </LoggingEnabled>
</BucketLoggingStatus>"#
                            );
                            return (StatusCode::OK, xml);
                        }
                        if query.get("list-type").map(String::as_str) == Some("2") {
                            seen.lock().push(format!("ListObjectsV2:{region}/{bucket}"));
                            if bucket != target_bucket {
                                return (StatusCode::NOT_FOUND, String::new());
                            }
                            let requested_prefix =
                                query.get("prefix").map(String::as_str).unwrap_or("");
                            let start_after =
                                query.get("start-after").map(String::as_str).unwrap_or("");
                            let mut keys: Vec<&String> = objects
                                .keys()
                                .filter(|k| {
                                    k.starts_with(requested_prefix)
                                        && (start_after.is_empty() || k.as_str() > start_after)
                                })
                                .collect();
                            keys.sort();
                            let entries: String = keys
                                .into_iter()
                                .map(|k| format!("<Contents><Key>{k}</Key></Contents>"))
                                .collect();
                            let xml = format!(
                                r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult><IsTruncated>false</IsTruncated>{entries}</ListBucketResult>"#
                            );
                            return (StatusCode::OK, xml);
                        }
                        (StatusCode::BAD_REQUEST, "Unexpected S3 query".to_string())
                    }
                },
            ),
        )
        .route(
            "/aws/s3/{region}/{bucket}/{*key}",
            get(
                move |AxumPath((region, bucket, key)): AxumPath<(String, String, String)>,
                      headers: HeaderMap| {
                    let seen = Arc::clone(&seen_object);
                    let objects = Arc::clone(&objects_get);
                    async move {
                        if !headers.contains_key("authorization") {
                            return (StatusCode::FORBIDDEN, "Missing SigV4".to_string());
                        }
                        let trimmed = key.trim_start_matches('/').to_string();
                        seen.lock()
                            .push(format!("GetObject:{region}/{bucket}/{trimmed}"));
                        match objects.get(&trimmed) {
                            Some(body) => (StatusCode::OK, body.clone()),
                            None => (StatusCode::NOT_FOUND, String::new()),
                        }
                    }
                },
            ),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), seen, handle))
}

/// Inserts an AWS `CloudConnection` (`aws-keys`), `CloudAccount`, and a logged S3 `DataStore`.
async fn seed_logged_s3_store(
    platform: &Platform,
    bucket_name: &str,
    store_key: &str,
    data_security_level: &str,
    account_number: &str,
) -> TestResult<(Uuid, Uuid)> {
    let connection_id = Uuid::new_v4();
    let account_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let secret = PlatformConfig::default().encryption_secret;
    let encrypted_secrets = ou_crypto::encrypt(
        &json!({
            "accessKeyId": "AKIATESTKEY000000001",
            "secretAccessKey": "super-secret-aws-test-key-value",
        })
        .to_string(),
        &secret,
    );
    let config = json!({
        "authMethod": "aws-access-key",
        "dataSecurity": data_security_level,
        "regions": "eu-west-1",
    });
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2, 'AWS Prod', 'aws', $3, $4, true)"#,
    )
    .bind(connection_id)
    .bind(Uuid::parse_str(platform.project)?)
    .bind(config)
    .bind(encrypted_secrets)
    .execute(&platform.pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "cloudConnectionId", "environment")
           VALUES ($1, 1, $2, 'Prod AWS', 'aws', $3, $4, 'Production')"#,
    )
    .bind(account_id)
    .bind(Uuid::parse_str(platform.project)?)
    .bind(account_number)
    .bind(connection_id)
    .execute(&platform.pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "providerResourceId", "storeKey",
               "kind", "provider", "region", "sensitivity", "exposure", "isArchived", "estimatedRecords",
               "dataTypeIds", "posture", "cloudConnectionId", "cloudAccountNumber", "firstSeenAt")
           VALUES ($1, 1, $2, 'What people call it', $3, $4, 'AWS S3 Bucket', 'aws',
               'eu-west-1', 'Restricted', 'Public', false, 500, '["email-address"]'::jsonb,
               '{"accessLogging": true}'::jsonb, $5, $6, now() - interval '30 days')"#,
    )
    .bind(store_id)
    .bind(Uuid::parse_str(platform.project)?)
    .bind(format!("arn:aws:s3:::{bucket_name}"))
    .bind(store_key)
    .bind(connection_id)
    .bind(account_number)
    .execute(&platform.pool)
    .await?;

    Ok((store_id, connection_id))
}

#[tokio::test]
async fn a_person_reads_s3_access_logs_for_an_exposure_and_outside_principals_stay_behind_access_permission(
) -> TestResult {
    let now = Utc::now();
    let in_window_1 = now - Duration::hours(12);
    let in_window_2 = now - Duration::hours(6);
    let before_window = now - Duration::days(10);

    let key_1 = format!(
        "logs/{}-AAA",
        s3_key_stamp(in_window_1 + Duration::minutes(10))
    );
    let key_2 = format!(
        "logs/{}-BBB",
        s3_key_stamp(in_window_2 + Duration::minutes(10))
    );
    let log_1 = [
        // Anonymous read inside the exposure window.
        format!(
            "owner123 customer-exports {} 198.51.100.7 - REQ1 REST.GET.OBJECT customers.csv \"GET /customers.csv HTTP/1.1\" 200 - 4096 4096 10 5 \"-\" \"curl/8\"",
            s3_log_time(in_window_1)
        ),
        // Outside AWS account read + listing inside the window.
        format!(
            "owner123 customer-exports {} 203.0.113.5 arn:aws:iam::999988887777:role/ExternalReader REQ2 REST.GET.OBJECT export-2.csv \"GET /export-2.csv HTTP/1.1\" 200 - 8192 8192 12 4 \"-\" \"aws-cli\"",
            s3_log_time(in_window_1 + Duration::minutes(1))
        ),
        format!(
            "owner123 customer-exports {} 203.0.113.5 arn:aws:iam::999988887777:role/ExternalReader REQ3 REST.GET.BUCKET - \"GET / HTTP/1.1\" 200 - 1024 1024 8 3 \"-\" \"aws-cli\"",
            s3_log_time(in_window_1 + Duration::minutes(2))
        ),
        // Line outside the exposure window: ignored.
        format!(
            "owner123 customer-exports {} 198.51.100.9 - REQ4 REST.GET.OBJECT old.csv \"GET /old.csv HTTP/1.1\" 200 - 512 512 4 2 \"-\" \"curl\"",
            s3_log_time(before_window)
        ),
    ]
    .join("\n");
    let log_2 = [
        // Own-account read inside the exposure window.
        format!(
            "owner123 customer-exports {} 10.0.0.12 arn:aws:iam::111122223333:role/AppWorker REQ5 REST.GET.OBJECT customers.csv \"GET /customers.csv HTTP/1.1\" 200 - 4096 4096 9 3 \"-\" \"aws-sdk\"",
            s3_log_time(in_window_2)
        ),
    ]
    .join("\n");

    let mut objects = HashMap::new();
    objects.insert(key_1.clone(), log_1);
    objects.insert(key_2.clone(), log_2);

    let (base, seen_calls, server_handle) = start_mock_s3(
        "customer-exports".to_string(),
        "access-logs-bucket".to_string(),
        "logs/".to_string(),
        objects,
    )
    .await?;

    let clouds = Arc::new(Clouds::local(
        &base,
        AwsKeys {
            access_key_id: "SERVERKEY".to_string(),
            secret_access_key: "SERVERSECRET".to_string(),
            session_token: None,
        },
    )?);
    let Some(platform) = Platform::start_with_clouds(clouds).await? else {
        server_handle.abort();
        return Ok(());
    };

    let (member, _) = platform.member_with(&[("SecurityMember", &[])]).await?;
    let (bucket_id, connection_id) = seed_logged_s3_store(
        &platform,
        "customer-exports",
        "aws:s3:111122223333:customer-exports",
        "content",
        "111122223333",
    )
    .await?;
    let case_id = case(&platform, &["aws:s3:111122223333:customer-exports"]).await?;
    issue(&platform, bucket_id, case_id, "public-read", "Critical").await?;
    let case_text = case_id.to_string();

    // Start the assessment first, then read S3 server access logs.
    let (status, _) = ask(&platform, &member, &case_text, "/assess", json!({})).await?;
    assert_eq!(status, StatusCode::OK);

    let (status, read_resp) = ask(&platform, &member, &case_text, "/read-logs", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{read_resp}");

    let log_read = &read_resp["view"]["reads"]["fromLogs"];
    assert_eq!(log_read["status"], json!("Read"), "{read_resp}");
    assert_eq!(log_read["isComplete"], json!(true));
    assert_eq!(log_read["logFilesRead"], json!(2));
    assert_eq!(log_read["anonymous"]["reads"], json!(1));
    assert_eq!(log_read["anonymous"]["addresses"], json!(1));
    assert_eq!(log_read["outside"]["reads"], json!(1));
    assert_eq!(log_read["outside"]["accounts"], json!(1));
    assert_eq!(log_read["own"]["reads"], json!(1));
    assert_eq!(log_read["listingsFromOutside"], json!(1));
    assert_eq!(read_resp["view"]["reads"]["isFromLogsCurrent"], json!(true));
    assert_eq!(read_resp["view"]["reads"]["isReadFromOutside"], json!(true));

    // SecurityMember has ReadDataStoreAccess, so outsidePrincipals names the outside caller.
    let principals = log_read["outsidePrincipals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(principals.len(), 1, "{log_read}");
    assert_eq!(
        principals[0]["principal"],
        json!("arn:aws:iam::999988887777:role/ExternalReader")
    );
    assert_eq!(principals[0]["reads"], json!(1));

    // ReadDataStoreAccess may reach who can reach other stores alone. Who may not read it of this
    // very store still sees counts, never outsidePrincipals names.
    let label = platform.label().await?;
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{bucket_id}', '{label}')"#
        )])
        .await?;
    for (at, (access, is_named)) in [
        (vec![Limit::Project], true),
        (vec![Limit::Label(label)], true),
        (Vec::new(), false),
        (vec![Limit::Label(Uuid::new_v4())], false),
        (vec![Limit::Project, Limit::BlockedOn(label)], false),
        (vec![Limit::Owned], false),
    ]
    .into_iter()
    .enumerate()
    {
        let mut grants = vec![
            ("ReadSecurityCase", Limit::Project),
            ("ReadDataStore", Limit::Project),
            ("ReadDataStoreFinding", Limit::Project),
        ];
        grants.extend(
            access
                .into_iter()
                .map(|limit| ("ReadDataStoreAccess", limit)),
        );
        let (reader, _) = platform.limited_member(&grants).await?;
        let (status, shown) = ask(&platform, &reader, &case_text, "", json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{at}: {shown}");
        let from_logs = &shown["view"]["reads"]["fromLogs"];
        assert_eq!(from_logs["outside"]["reads"], json!(1), "{at}");
        for read in [from_logs, &shown["assessment"]["logRead"]] {
            let names_somebody = read["outsidePrincipals"]
                .as_array()
                .is_some_and(|principals| !principals.is_empty());
            assert_eq!(names_somebody, is_named, "{at}: {read}");
        }
    }

    // Persisted on SecurityCase.exposureAssessment + SecurityCaseFeed timeline written without raw secrets/ARNs.
    let (stored, lines) = kept(&platform, case_id).await?;
    assert_eq!(stored["logRead"]["status"], json!("Read"));
    assert_eq!(stored["logRead"]["logFilesRead"], json!(2));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[1].contains("read the store's access logs"),
        "{lines:?}"
    );
    assert!(lines[1].contains("2 reads from outside"), "{lines:?}");
    assert!(!lines[1].contains("999988887777"), "{lines:?}");
    assert!(!lines[1].contains("customers.csv"), "{lines:?}");

    // Mock S3 received GetBucketLogging, ListObjectsV2, and both GetObject calls.
    let calls = seen_calls.lock().clone();
    assert!(
        calls
            .iter()
            .any(|c| c == "GetBucketLogging:eu-west-1/customer-exports"),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c == "ListObjectsV2:eu-west-1/access-logs-bucket"),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c == &format!("GetObject:eu-west-1/access-logs-bucket/{key_1}")),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c == &format!("GetObject:eu-west-1/access-logs-bucket/{key_2}")),
        "{calls:?}"
    );

    // Downgrading CloudConnection.config.dataSecurity to "configuration" yields NotReadable/NoContentAccess.
    sqlx::query(
        r#"UPDATE "CloudConnection"
           SET "config" = jsonb_set("config", '{dataSecurity}', '"configuration"')
           WHERE "_id" = $1"#,
    )
    .bind(connection_id)
    .execute(&platform.pool)
    .await?;
    let (status, no_access) = ask(&platform, &member, &case_text, "/read-logs", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{no_access}");
    assert_eq!(
        no_access["view"]["reads"]["fromLogs"]["status"],
        json!("NotReadable")
    );
    assert_eq!(
        no_access["view"]["reads"]["fromLogs"]["reason"],
        json!("NoContentAccess")
    );

    server_handle.abort();
    Ok(())
}

#[tokio::test]
async fn assess_exposure_job_reads_s3_access_logs_before_oneuptime_ai_writes_up_the_exposure(
) -> TestResult {
    let now = Utc::now();
    let in_window = now - Duration::hours(8);
    let key = format!(
        "logs/{}-OWN",
        s3_key_stamp(in_window + Duration::minutes(5))
    );
    let own_only_log = format!(
        "owner123 auto-exports {} 10.0.1.4 arn:aws:iam::111122223333:role/InternalBatch REQ9 REST.GET.OBJECT data.parquet \"GET /data.parquet HTTP/1.1\" 200 - 2048 2048 6 2 \"-\" \"aws-sdk\"",
        s3_log_time(in_window)
    );
    let mut objects = HashMap::new();
    objects.insert(key, own_only_log);

    let (base, _seen, server_handle) = start_mock_s3(
        "auto-exports".to_string(),
        "auto-access-logs".to_string(),
        "logs/".to_string(),
        objects,
    )
    .await?;
    let clouds = Clouds::local(
        &base,
        AwsKeys {
            access_key_id: "SERVERKEY".to_string(),
            secret_access_key: "SERVERSECRET".to_string(),
            session_token: None,
        },
    )?;

    let Some(platform) = Platform::start(None).await? else {
        server_handle.abort();
        return Ok(());
    };
    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
               WHERE "_id" = '{project}'"#,
        ])
        .await?;
    let (bucket_id, _) = seed_logged_s3_store(
        &platform,
        "auto-exports",
        "aws:s3:111122223333:auto-exports",
        "content",
        "111122223333",
    )
    .await?;
    let opened = case(&platform, &["aws:s3:111122223333:auto-exports"]).await?;
    let critical = issue(&platform, bucket_id, opened, "public-read", "Critical").await?;

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(platform.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let dashboard = DashboardUrl::new(true, "oneuptime.example.com");
    let secret = PlatformConfig::default().encryption_secret;
    let desk = Desk {
        service: &service,
        pool: &platform.pool,
        clickhouse: None,
        dashboard: &dashboard,
        clouds: Some(&clouds),
        secrets: (&secret, None),
        project_id: Uuid::parse_str(platform.project)?,
        now,
    };
    let model = Model::answering(&write_up());
    let outcome = run(&desk, model.as_ref(), opened, critical).await;
    assert!(outcome.started);
    assert_eq!(outcome.ai_skipped, None);

    // OneUptime AI received the S3 access log read fact in its prompt before drafting.
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    let prompt_json: Value = serde_json::from_str(&calls[0].messages[1].content)?;
    let facts_text = prompt_json["facts"].to_string();
    assert!(
        facts_text.contains("no read from outside") || facts_text.contains("access logs"),
        "expected access log fact in AI prompt, got: {facts_text}"
    );

    // Stored assessment has logRead + timeline has all 3 steps in exact order.
    let (stored, lines) = kept(&platform, opened).await?;
    assert_eq!(stored["logRead"]["status"], json!("Read"));
    assert_eq!(stored["logRead"]["own"]["reads"], json!(1));
    assert_eq!(stored["logRead"]["outside"]["reads"], json!(0));
    assert_eq!(stored["logRead"]["anonymous"]["reads"], json!(0));
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(
        lines[0].contains("Data Security assessed this exposure"),
        "{lines:?}"
    );
    assert!(
        lines[1].contains("Data Security read the store's access logs")
            && lines[1].contains("no read from outside"),
        "{lines:?}"
    );
    assert!(lines[2].contains("OneUptime AI wrote up"), "{lines:?}");

    server_handle.abort();
    Ok(())
}
