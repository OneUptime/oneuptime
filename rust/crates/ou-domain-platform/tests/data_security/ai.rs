//! OneUptime AI's work on a Data Security issue, against a real PostgreSQL: an issue that opens
//! is analyzed when the project's switches say so, the analysis is kept on the issue with its
//! timeline's line and the record of what each kind of work did, and the owners' email waits for
//! it and carries what each owner may read of it. With AI off the email waits for nothing; with no provider the record says so, and the email goes without an analysis.

use crate::support::{at, Harness, TestResult};
use async_trait::async_trait;
use chrono::{Duration, SecondsFormat, Utc};
use ou_ai::run_queue::PROVIDER_MISSING;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_db_pg::DbError;
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_workers::cron::HandlerError;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What the model answers, as a provider would: one JSON object of the shape it was asked for.
const ANSWER: &str = r#"```json
{"verdict": "Real",
 "reason": {"text": "The bucket policy lets anyone on the internet read it (S2).", "facts": ["S2"]},
 "risk": {"text": "About 5000 records with card numbers can be read by anyone.", "facts": ["S1", "R0"]},
 "breaks": {"text": "Nothing OneUptime can see uses the store.", "facts": ["N1"]},
 "path": {"text": "Block public access on the bucket, then review who can reach it.", "facts": ["R0"]},
 "draft": {"text": "It is not by design.", "facts": ["S2"]}}
```"#;

/// A model that answers every call with [`ANSWER`] and keeps what it was asked; with no provider,
/// one the project cannot use.
#[derive(Debug, Default)]
struct Model {
    calls: Mutex<Vec<AiLogRequest>>,
    has_no_provider: bool,
}

impl Model {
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
            content: ANSWER.to_string(),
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
        Ok(self.has_no_provider.then_some(PROVIDER_MISSING))
    }
}

/// A public S3 bucket that holds card numbers, its two owners - Ada, who may read everything,
/// and Bo, who may read the project's issues and stores but not who can reach them - and the
/// project's AI switches as `automatic` says. The store's id, Ada's and Bo's.
async fn bucket(h: &Harness, automatic: bool) -> TestResult<(Uuid, Uuid, Uuid)> {
    let store = Uuid::new_v4();
    let (ada, bo) = (Uuid::new_v4(), Uuid::new_v4());
    let (owners, readers) = (Uuid::new_v4(), Uuid::new_v4());
    h.run(&[
        &format!(
            r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = {automatic}
               WHERE "_id" = '{{project}}'"#
        ),
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "family", "environment", "region", "estimatedRecords",
                   "configurationReadAt", "posture")
               VALUES ('{store}', 1, '{{project}}', 'invoices', 'cloud:aws:invoices', 'AWS S3 Bucket', 'aws',
                   'Object storage', 'Production', 'us-east-1', 5000, '2026-12-17T07:00:00Z',
                   '{{"readAt": "2026-12-17T07:00:00.000Z", "publicRead": true,
                      "publicReason": "its bucket policy allows everyone", "blockPublicAccess": false,
                      "encryptedAtRest": true, "accessLogging": true, "versioning": true}}')"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "location", "confidence", "matchCount", "lastSeenAt",
                   "maskedSamples", "sampleRecords")
               VALUES (1, '{{project}}', '{store}', 'a', 'credit-card-number', 'invoices.csv', 'High', 12,
                   '2026-12-16T07:00:00Z', '["4111 **** **** 1111"]', '[{{"card": "4111111111111111"}}]')"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreAccess" ("version", "projectId", "dataStoreId", "accessKey", "principal",
                   "principalType", "accessLevel", "grantedVia", "isPublic")
               VALUES (1, '{{project}}', '{store}', 'everyone', 'Everyone', 'Public', 'Read', 'Bucket policy', true)"#
        ),
        &format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified")
               VALUES ('{ada}', 1, 'ada@example.com', 'Ada', '{ada}', true),
                      ('{bo}', 1, 'bo@example.com', 'Bo', '{bo}', true)"#
        ),
        &format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{owners}', 1, '{{project}}', 'Owners', 'owners'),
                      ('{readers}', 1, '{{project}}', 'Readers', 'readers')"#
        ),
        &format!(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, '{{project}}', '{owners}', '{ada}', true), (1, '{{project}}', '{readers}', '{bo}', true)"#
        ),
        &format!(
            r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
               VALUES (1, '{{project}}', '{owners}', 'ProjectOwner', false, 'All'),
                      (1, '{{project}}', '{readers}', 'ReadDataSecurityIssue', false, 'All'),
                      (1, '{{project}}', '{readers}', 'ReadDataStore', false, 'All')"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId", "isOwnerNotified")
               VALUES (1, '{{project}}', '{ada}', '{store}', true), (1, '{{project}}', '{bo}', '{store}', true)"#
        ),
    ])
    .await?;
    Ok((store, ada, bo))
}

/// The issue of `check`'s id.
async fn issue_of(h: &Harness, check: &str) -> TestResult<Uuid> {
    let found = h
        .read(&format!(
            r#"SELECT "_id" FROM "DataSecurityIssue" WHERE "checkId" = '{check}'"#
        ))
        .await?;
    Ok(Uuid::parse_str(
        found
            .first()
            .and_then(|row| row["_id"].as_str())
            .ok_or_else(|| format!("no issue of {check}"))?,
    )?)
}

/// The jobs of `name` queued so far, what each is about.
fn of<'a>(jobs: &'a [(String, Value)], name: &str) -> Vec<&'a Value> {
    jobs.iter()
        .filter(|(job, _)| job == name)
        .map(|(_, data)| data)
        .collect()
}

fn evaluate_job(h: &Harness, issue: Uuid) -> Value {
    json!({ "projectId": h.project.to_string(), "dataSecurityIssueId": issue.to_string() })
}

/// The record of each evaluation of `issue`: its flags and its entries, oldest first.
async fn decisions(h: &Harness, issue: Uuid) -> TestResult<Vec<Value>> {
    h.read(&format!(
        r#"SELECT "didAct", "didAnalyze", "skipReason", "entries", "issueReopenCount"
           FROM "DataSecurityAiDecision" WHERE "dataSecurityIssueId" = '{issue}' ORDER BY "createdAt""#
    ))
    .await
}

#[tokio::test]
async fn a_new_issue_is_analyzed_and_its_owners_email_waits_for_it_and_carries_it() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (store, _, _) = bucket(&h, true).await?;
    let model = Arc::new(Model::default());
    let opened_at = Utc::now();
    evaluate_project(&h.deps, h.project, opened_at).await?;

    // The email waits for OneUptime AI's work, which is queued, one job per issue.
    assert!(h.mailbox.sent().is_empty(), "{:?}", h.mailbox.sent());
    let jobs = h.take_jobs().await?;
    let notices = of(&jobs, "DataSecurity:EmailOwners");
    assert_eq!(notices.len(), 1, "{jobs:?}");
    assert_eq!(notices[0]["dataStoreId"], json!(store.to_string()));
    let evaluations = of(&jobs, "DataSecurity:AiEvaluateIssue");
    let open = h
        .read(r#"SELECT "_id", "severity" FROM "DataSecurityIssue" WHERE "status" = 'Open' ORDER BY "_id""#)
        .await?;
    assert_eq!(evaluations.len(), open.len(), "{jobs:?}");
    let notice = notices[0].clone();

    // Nothing is done yet: the email waits a minute more.
    let Err(waits) = h.job("DataSecurity:EmailOwners", notice.clone()).await else {
        return Err("the email did not wait".into());
    };
    assert!(
        matches!(
            waits.downcast_ref::<HandlerError>(),
            Some(HandlerError::NotItsTurn { wait, .. }) if wait.as_secs() == 60
        ),
        "{waits}"
    );
    assert!(h.mailbox.sent().is_empty());

    // The Critical issue is analyzed; the rest are worked on as the defaults say.
    let public = issue_of(&h, "public-read").await?;
    let said = h
        .ai_job(
            "DataSecurity:AiEvaluateIssue",
            evaluate_job(&h, public),
            model.clone(),
        )
        .await?;
    assert_eq!(
        said,
        format!("Issue {public}: Analyze Analyzed, Contain NoActionForIssue, Fix NoActionForIssue, Judge NoActionForIssue")
    );
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.feature, "AI Data Security Issue Analysis");
    assert!(!call.store_content_previews && !call.store_error_details);
    assert_eq!(call.record_content_in_telemetry, Some(false));
    assert_eq!((call.max_tokens, call.temperature), (Some(1500), Some(0.2)));
    assert!(call.protect_request_parameters);
    let sent: Vec<String> = call
        .messages
        .iter()
        .map(|message| format!("{message:?}"))
        .collect();
    assert!(sent[0].contains("You are OneUptime's data security analyst."));
    assert!(sent[1].contains("invoices") && sent[1].contains("\\\"id\\\":\\\"S2\\\""));
    // Never a sample of the data.
    assert!(!sent.iter().any(|message| message.contains("4111")));

    // The analysis is kept on the issue, held to its facts.
    let kept = h
        .read(&format!(
            r#"SELECT "aiVerdict", "aiAnalysis", "aiAnalysisInputHash", "aiAnalysisLlmLogId" IS NOT NULL AS "logged"
               FROM "DataSecurityIssue" WHERE "_id" = '{public}'"#
        ))
        .await?;
    let kept = &kept[0];
    assert_eq!(kept["aiVerdict"], "Real");
    assert_eq!(kept["logged"], true);
    assert_eq!(kept["aiAnalysisInputHash"].as_str().map(str::len), Some(64));
    let analysis = &kept["aiAnalysis"];
    assert_eq!(
        (
            &analysis["version"],
            &analysis["verdict"],
            &analysis["language"]
        ),
        (&json!(1), &json!("Real"), &json!("en"))
    );
    assert_eq!(
        analysis["lines"]["reason"],
        json!({ "text": "The bucket policy lets anyone on the internet read it.", "facts": ["S2"] })
    );
    // The reason a person could give is kept only for a verdict that says by design.
    assert!(analysis["lines"].get("draft").is_none(), "{analysis}");
    // Written from every record OneUptime keeps of the store: its grants and its owners too.
    let facts = analysis["facts"].as_array().cloned().unwrap_or_default();
    let kind_of = |id: &str| {
        facts
            .iter()
            .find(|fact| fact["id"] == id)
            .map(|fact| fact["kind"].clone())
            .unwrap_or_default()
    };
    assert_eq!(
        [
            kind_of("S2"),
            kind_of("R0"),
            kind_of("R1"),
            kind_of("N1"),
            kind_of("O1")
        ],
        [
            json!("StoreExposure"),
            json!("Reach"),
            json!("Grant"),
            json!("NothingUsesIt"),
            json!("Owners")
        ],
        "{analysis}"
    );
    assert!(facts
        .iter()
        .any(|fact| fact["kind"] == "Grant" && fact["principal"] == "Everyone"));
    let timeline = h
        .read(&format!(
            r#"SELECT "dataSecurityIssueFeedEventType" AS "type", "feedInfoInMarkdown" AS "said"
               FROM "DataSecurityIssueFeed" WHERE "dataSecurityIssueId" = '{public}' ORDER BY "createdAt""#
        ))
        .await?;
    assert!(timeline.iter().any(|line| line["type"] == "AiAnalysis"
        && line["said"] == "OneUptime AI analyzed this issue: **Real**."));
    let record = decisions(&h, public).await?;
    assert_eq!(record.len(), 1);
    assert_eq!(
        (
            &record[0]["didAct"],
            &record[0]["didAnalyze"],
            &record[0]["skipReason"]
        ),
        (&json!(true), &json!(true), &Value::Null)
    );
    assert_eq!(
        record[0]["entries"],
        json!([
            { "work": "Analyze", "reason": "Analyzed" },
            { "work": "Contain", "reason": "NoActionForIssue" },
            { "work": "Fix", "reason": "NoActionForIssue" },
            { "work": "Judge", "reason": "NoActionForIssue" },
        ])
    );
    for issue in &open {
        let id = Uuid::parse_str(issue["_id"].as_str().unwrap_or_default())?;
        if id != public {
            h.ai_job(
                "DataSecurity:AiEvaluateIssue",
                evaluate_job(&h, id),
                model.clone(),
            )
            .await?;
        }
    }

    // Asked again with nothing changed: no model call, and the record says why.
    h.ai_job(
        "DataSecurity:AiEvaluateIssue",
        evaluate_job(&h, public),
        model.clone(),
    )
    .await?;
    let analyzed = open
        .iter()
        .filter(|issue| {
            ["Critical", "High"].contains(&issue["severity"].as_str().unwrap_or_default())
        })
        .count();
    assert_eq!(model.calls().len(), analyzed);
    let record = decisions(&h, public).await?;
    assert_eq!(record[1]["entries"][0]["reason"], "AlreadyAnalyzed");
    assert_eq!(record[1]["skipReason"], "NothingToDo");

    // Every issue worked on: the email goes, each owner reading what they may.
    let said = h.job("DataSecurity:EmailOwners", notice).await?;
    assert_eq!(said, format!("Emailed 2 owners of store {store}"));
    let sent = h.mailbox.sent();
    let to = |email: &str| {
        sent.iter()
            .find(|(to, _, _)| to == email)
            .map(|(_, _, html)| html.clone())
            .unwrap_or_default()
    };
    let (ada, bo) = (to("ada@example.com"), to("bo@example.com"));
    for html in [&ada, &bo] {
        assert!(html.contains("OneUptime AI: <strong>Real</strong>. The bucket policy lets anyone on the internet read it."), "{html}");
        assert!(
            html.contains(&format!("/{}/data-security/ai", h.project)),
            "{html}"
        );
        assert!(
            html.contains("OneUptime AI looks at new issues as your AI rules allow."),
            "{html}"
        );
    }
    // The shortest path rests on who can reach the store, which Bo may not read.
    assert!(ada.contains("Shortest path to fixed: Block public access on the bucket, then review who can reach it."), "{ada}");
    assert!(!bo.contains("Shortest path to fixed"), "{bo}");
    Ok(())
}

#[tokio::test]
async fn with_no_provider_the_record_says_so_and_the_email_goes_without_an_analysis() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (store, _, _) = bucket(&h, true).await?;
    let model = Arc::new(Model {
        has_no_provider: true,
        ..Model::default()
    });
    evaluate_project(&h.deps, h.project, Utc::now()).await?;
    let jobs = h.take_jobs().await?;
    let notice = of(&jobs, "DataSecurity:EmailOwners")[0].clone();
    for job in of(&jobs, "DataSecurity:AiEvaluateIssue") {
        h.ai_job("DataSecurity:AiEvaluateIssue", job.clone(), model.clone())
            .await?;
    }
    assert!(model.calls().is_empty());
    let public = issue_of(&h, "public-read").await?;
    let record = decisions(&h, public).await?;
    assert_eq!(
        (
            &record[0]["didAct"],
            &record[0]["skipReason"],
            &record[0]["entries"][0]
        ),
        (
            &json!(false),
            &json!("NothingToDo"),
            &json!({ "work": "Analyze", "reason": "NoLlmProvider" })
        )
    );
    let kept = h
        .read(&format!(
            r#"SELECT "aiVerdict", "aiAnalysis" FROM "DataSecurityIssue" WHERE "_id" = '{public}'"#
        ))
        .await?;
    assert_eq!(
        (&kept[0]["aiVerdict"], &kept[0]["aiAnalysis"]),
        (&Value::Null, &Value::Null)
    );
    let said = h.job("DataSecurity:EmailOwners", notice).await?;
    assert_eq!(said, format!("Emailed 2 owners of store {store}"));
    let sent = h.mailbox.sent();
    assert_eq!(sent.len(), 2);
    assert!(sent
        .iter()
        .all(|(_, _, html)| !html.contains("OneUptime AI:")
            && html.contains("OneUptime AI looks at new issues as your AI rules allow.")));
    Ok(())
}

#[tokio::test]
async fn with_ai_off_the_email_goes_at_once_and_nothing_is_worked_on() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (store, _, _) = bucket(&h, false).await?;
    let model = Arc::new(Model::default());
    h.evaluate(at("2026-12-17T08:00:00Z")).await?;
    let sent = h.mailbox.sent();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent
        .iter()
        .all(|(_, _, html)| !html.contains("OneUptime AI")));
    let jobs = h.take_jobs().await?;
    assert!(
        of(&jobs, "DataSecurity:AiEvaluateIssue").is_empty(),
        "{jobs:?}"
    );
    // Asked anyway, it does nothing and writes nothing.
    let public = issue_of(&h, "public-read").await?;
    let said = h
        .ai_job(
            "DataSecurity:AiEvaluateIssue",
            evaluate_job(&h, public),
            model.clone(),
        )
        .await?;
    assert!(said.contains("off"), "{said}");
    assert!(model.calls().is_empty());
    assert!(decisions(&h, public).await?.is_empty());
    let _ = store;
    Ok(())
}

#[tokio::test]
async fn the_projects_ai_rules_decide_what_is_worked_on_and_on_which_provider() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    bucket(&h, true).await?;
    let provider = Uuid::new_v4();
    h.run(&[
        &format!(
            r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType")
               VALUES ('{provider}', 1, '{{project}}', 'Our own', 'our-own', 'OpenAI')"#
        ),
        &format!(
            r#"INSERT INTO "AutoRemediationRule" ("version", "projectId", "name", "isEnabled",
               "triggerEntityType", "llmProviderId", "dataSecurityChecks", "dataSecurityAnalyze",
               "dataSecurityContain", "dataSecurityFix", "dataSecurityJudge")
           VALUES (1, '{{project}}', 'Exposures', true, 'DataSecurityIssue', '{provider}',
               '["public-read"]', 'WithoutAsking', 'Off', 'Off', 'Suggest')"#
        ),
    ])
    .await?;
    let model = Arc::new(Model::default());
    evaluate_project(&h.deps, h.project, Utc::now()).await?;
    h.take_jobs().await?;
    let public = issue_of(&h, "public-read").await?;
    h.ai_job(
        "DataSecurity:AiEvaluateIssue",
        evaluate_job(&h, public),
        model.clone(),
    )
    .await?;
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].llm_provider_id, Some(provider));
    let record = decisions(&h, public).await?;
    let entries = record[0]["entries"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        entries
            .iter()
            .map(|entry| format!(
                "{} {} {}",
                entry["work"].as_str().unwrap_or_default(),
                entry["reason"].as_str().unwrap_or_default(),
                entry["ruleName"].as_str().unwrap_or_default()
            ))
            .collect::<Vec<_>>(),
        [
            "Analyze Analyzed Exposures",
            "Contain WorkOff ",
            "Fix WorkOff ",
            "Judge NoActionForIssue Exposures"
        ]
    );
    // An issue no rule matches is not worked on, and the record says why.
    let other = h
        .read(r#"SELECT "_id" FROM "DataSecurityIssue" WHERE "checkId" <> 'public-read' AND "status" = 'Open' LIMIT 1"#)
        .await?;
    let other = Uuid::parse_str(other[0]["_id"].as_str().unwrap_or_default())?;
    h.ai_job(
        "DataSecurity:AiEvaluateIssue",
        evaluate_job(&h, other),
        model.clone(),
    )
    .await?;
    assert_eq!(model.calls().len(), 1);
    let record = decisions(&h, other).await?;
    assert_eq!(
        (&record[0]["skipReason"], &record[0]["entries"]),
        (&json!("NoRuleMatched"), &json!([]))
    );
    Ok(())
}

/// An analysis reads the project's notes and then those of the rules that have the issue
/// analyzed, and the issue's timeline says so. A rule that only contains adds none.
#[tokio::test]
async fn an_analysis_reads_the_notes_of_the_rules_that_have_the_issue_analyzed() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    bucket(&h, true).await?;
    let rule = |name: &str, analyzes: &str, contains: &str| {
        format!(
            r#"INSERT INTO "AutoRemediationRule" ("version", "projectId", "name", "isEnabled",
                   "triggerEntityType", "dataSecurityChecks", "dataSecurityAnalyze",
                   "dataSecurityContain", "dataSecurityFix", "dataSecurityJudge", "aiContext")
               VALUES (1, '{{project}}', '{name}', true, 'DataSecurityIssue', '["public-read"]',
                   '{analyzes}', '{contains}', 'Off', 'Off', 'Notes of {name}')"#
        )
    };
    h.run(&[
        r#"UPDATE "Project" SET "aiContext" = 'Invoices go out on Mondays.'
           WHERE "_id" = '{project}'"#,
        &rule("Exposures", "WithoutAsking", "Off"),
        &rule("Containment", "Off", "Suggest"),
    ])
    .await?;
    let model = Arc::new(Model::default());
    evaluate_project(&h.deps, h.project, Utc::now()).await?;
    h.take_jobs().await?;
    let public = issue_of(&h, "public-read").await?;
    let analyze = || {
        h.ai_job(
            "DataSecurity:AiEvaluateIssue",
            evaluate_job(&h, public),
            model.clone(),
        )
    };
    analyze().await?;
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    let system = &calls[0].messages[0].content;
    let notes = "<project_ai_context source=\"project\">\nInvoices go out on Mondays.\n</project_ai_context>\n\n<project_ai_context source=\"ai_rule\" rule=\"Exposures\">\nNotes of Exposures\n</project_ai_context>\n\n---\n\n";
    assert!(system.contains(notes), "{system}");
    assert!(!system.contains("Containment"), "{system}");
    // The timeline names the rules whose notes were read, and does not repeat the notes.
    let timeline = format!(
        r#"SELECT "feedInfoInMarkdown" AS "line" FROM "DataSecurityIssueFeed"
           WHERE "dataSecurityIssueId" = '{public}' AND "dataSecurityIssueFeedEventType" = 'AiContext'"#
    );
    let lines = h.read(&timeline).await?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line = lines[0]["line"].as_str().unwrap_or_default();
    assert!(
        line.starts_with(
            "**AI Data Security Issue Analysis:** Read the project's AI context and the AI context of AI rule \"Exposures\" (about "
        ),
        "{line}"
    );
    // Notes changed since ask nothing again of an issue that is as it was.
    h.run(&[r#"UPDATE "AutoRemediationRule" SET "aiContext" = 'Changed since.'"#])
        .await?;
    analyze().await?;
    assert_eq!(model.calls().len(), 1);
    assert_eq!(h.read(&timeline).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_held_email_goes_after_ten_minutes_whatever_is_still_worked_on() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (store, _, _) = bucket(&h, true).await?;
    evaluate_project(&h.deps, h.project, Utc::now()).await?;
    let jobs = h.take_jobs().await?;
    let mut notice = of(&jobs, "DataSecurity:EmailOwners")[0].clone();
    notice["openedAt"] =
        json!((Utc::now() - Duration::minutes(11)).to_rfc3339_opts(SecondsFormat::Millis, true));
    let said = h.job("DataSecurity:EmailOwners", notice).await?;
    assert_eq!(said, format!("Emailed 2 owners of store {store}"));
    Ok(())
}
