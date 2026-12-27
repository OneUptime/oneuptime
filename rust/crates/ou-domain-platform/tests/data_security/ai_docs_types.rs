//! Live PostgreSQL + mock-LLM integration tests for the 8 Data Security AI worker jobs
//! (`Part of #14516`):
//!
//! - `DataSecurity:DraftRecordsOfProcessing` & `DataSecurity:DraftRecords`
//! - `DataSecurity:DecideDataTypes` & `DataSecurity:DiscoverDataTypes`
//! - `DataSecurity:SuggestFieldTypes`
//! - `DataSecurity:JudgeFindings` (including `ConfirmFindings` without asking)
//! - `DataSecurity:TuneScans` (`TurnOffDataType` + `AddScanExclusion`)
//! - `DataSecurity:ProposeTelemetryFixes` (`FixTelemetryLeaksInCode` + `OpenPullRequestCap`)

use crate::support::{Harness, TestResult};
use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_data_classifier::shadow_count::{ShadowDraftCount, ShadowFieldCount};
use ou_data_classifier::unplaced_fields::{UnplacedField, UnplacedValueShape};
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_pg::DbError;
use ou_domain_platform::data_security::ai::executor::{
    register_executors, DataSecurityAiExecutor, JOBS,
};
use ou_domain_platform::data_security::content_scan::sampler::ContentScanResult;
use ou_domain_platform::data_security::data_type_proposal::DataTypeDraftVariant;
use ou_domain_platform::data_security::data_type_proving::{record_store_scan, shadow_key};
use ou_workers::catalog::{
    find_job_spec, is_run_by_a_domain_crate, DomainExecutorRegistry, DomainJobExecutor,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::sync::Semaphore;
use uuid::Uuid;

#[derive(Debug, Default)]
struct ScriptedModel {
    answers: HashMap<&'static str, String>,
    calls: Mutex<Vec<AiLogRequest>>,
}

impl ScriptedModel {
    fn with_answers(entries: &[(&'static str, Value)]) -> Arc<Self> {
        let mut answers = HashMap::new();
        for (feature, val) in entries {
            answers.insert(*feature, val.to_string());
        }
        Arc::new(Self {
            answers,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<AiLogRequest> {
        self.calls.lock().clone()
    }
}

#[async_trait]
impl ProjectLlm for ScriptedModel {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.feature = Some(request.feature.clone());
        let content = self
            .answers
            .get(request.feature.as_str())
            .cloned()
            .unwrap_or_else(|| "{}".to_string());
        self.calls.lock().push(request);
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

fn jobs_of<'a>(jobs: &'a [(String, Value)], name: &str) -> Vec<&'a Value> {
    jobs.iter()
        .filter(|(job, _)| job == name)
        .map(|(_, data)| data)
        .collect()
}

fn assert_privacy(call: &AiLogRequest, feature: &str, fast: bool) {
    assert_eq!(call.feature, feature);
    assert!(!call.store_content_previews);
    assert!(!call.store_error_details);
    assert_eq!(call.record_content_in_telemetry, Some(false));
    assert_eq!(call.use_fast_model, fast);
}

/// Nobody waits for the call: a slow model has the Response Timeout set on its provider.
fn assert_has_its_providers_time(call: &AiLogRequest) {
    let seconds = [None, Some(900)].map(|response_timeout| call.seconds_on(response_timeout));
    assert_eq!(seconds, [90, 900]);
}

#[tokio::test]
async fn all_fourteen_data_security_ai_jobs_are_registered_and_out_of_not_ported() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let llm = ScriptedModel::with_answers(&[]);
    let workers_only = DomainExecutorRegistry::all_ported(&h.deps);
    let mut composed = DomainExecutorRegistry::all_ported(&h.deps);
    register_executors(&mut composed, &h.deps, llm);

    assert_eq!(JOBS.len(), 14);
    for job in JOBS {
        let spec = find_job_spec(job, false).ok_or(job)?;
        assert!(is_run_by_a_domain_crate(job), "{job}");
        assert!(!workers_only.runs(spec), "{job}");
        assert!(composed.runs(spec), "{job}");
    }

    for ported in [
        "DataSecurity:DecideDataTypes",
        "DataSecurity:DiscoverDataTypes",
        "DataSecurity:DraftRecords",
        "DataSecurity:DraftRecordsOfProcessing",
        "DataSecurity:JudgeFindings",
        "DataSecurity:ProposeTelemetryFixes",
        "DataSecurity:SuggestFieldTypes",
        "DataSecurity:TuneScans",
    ] {
        assert!(
            !ou_workers::not_ported::is_not_run(ported),
            "{ported} must not be in NOT_PORTED_JOBS"
        );
    }
    Ok(())
}

#[tokio::test]
async fn draft_records_schedule_queues_project_and_draft_records_job_writes_record_drafts(
) -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store_id = Uuid::new_v4();
    let finding_id = Uuid::new_v4();
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
           WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "family", "environment", "region", "sensitivity", "dataTypeIds",
                   "dataCategories", "isArchived")
               VALUES ('{store_id}', 1, '{{project}}', 'billing-db', 'pg:billing-db',
                   'PostgreSQL', 'aws', 'Database', 'Production', 'eu-central-1', 'Confidential',
                   '["email-address"]'::jsonb, '["Contact and identity"]'::jsonb, false)"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                   "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                   "location", "locationKind", "confidence", "matchCount", "isConfirmed",
                   "isSuppressed")
               VALUES ('{finding_id}', 1, '{{project}}', '{store_id}',
                   'email-address:public.invoices.email', 'email-address',
                   'Email address', 'Contact and identity', 'Confidential',
                   'public.invoices.email', 'Column', 'High', 42, true, false)"#
        ),
    ])
    .await?;

    let llm = ScriptedModel::with_answers(&[(
        "AI Data Security Record Draft",
        json!({
            "purpose": { "text": "Holds billing emails for customer invoicing.", "facts": ["F1", "F2"] },
            "retention": null,
            "legalBasis": { "value": "Contract", "reason": "Invoices fulfil customer contracts.", "facts": ["F1", "F2"] },
            "people": { "value": ["Customers"], "reason": "Invoicing records belong to customers.", "facts": ["F2"] }
        }),
    )]);

    // 1. Schedule queues DataSecurity:DraftRecords for the automatic-AI project.
    h.ai_job(
        "DataSecurity:DraftRecordsOfProcessing",
        json!({}),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
    )
    .await?;
    let queued = h.take_jobs().await?;
    assert_eq!(
        jobs_of(&queued, "DataSecurity:DraftRecords"),
        vec![&json!({ "projectId": h.project.to_string() })]
    );

    // 2. Per-project job drafts the store's record into recordDrafts without touching person cols.
    h.ai_job(
        "DataSecurity:DraftRecords",
        json!({ "projectId": h.project.to_string() }),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
    )
    .await?;

    let calls = llm.calls();
    assert_eq!(calls.len(), 1);
    assert_privacy(&calls[0], "AI Data Security Record Draft", false);

    let rows = h
        .read(&format!(
            r#"SELECT "purpose", "recordDrafts" IS NOT NULL AS "hasDrafts"
               FROM "DataStore" WHERE "_id" = '{store_id}'"#
        ))
        .await?;
    assert_eq!(rows[0]["purpose"], Value::Null);
    assert_eq!(rows[0]["hasDrafts"], json!(true));
    Ok(())
}

#[tokio::test]
async fn suggest_field_types_writes_ai_suggested_findings_preserves_detector_and_removes_stale(
) -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store_id = Uuid::new_v4();
    let detector_finding_id = Uuid::new_v4();
    let stale_ai_id = Uuid::new_v4();
    let field_state = json!({
        "version": 1,
        "pending": [
            {
                "location": "public.customers.kundennr",
                "locationKind": "Column",
                "neighbours": ["email", "created_at"],
                "shapes": [{ "shape": "aaaa@aaaa.aaa", "share": 1.0 }],
                "valueCount": 40,
                "averageLength": 14.0
            },
            {
                "location": "public.customers.misc_note",
                "locationKind": "Column",
                "neighbours": ["created_at"],
                "shapes": [{ "shape": "aaaa", "share": 1.0 }],
                "valueCount": 20,
                "averageLength": 4.0
            }
        ],
        "answers": {}
    });
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
           WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "sensitivity", "isArchived", "fieldSuggestionState")
               VALUES ('{store_id}', 1, '{{project}}', 'crm-db', 'pg:crm-db', 'PostgreSQL',
                   'aws', 'Confidential', false, '{}'::jsonb)"#,
            field_state.to_string().replace('\'', "''")
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                   "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                   "location", "locationKind", "confidence", "matchCount", "isAiSuggested",
                   "isConfirmed", "isSuppressed")
               VALUES
                 ('{detector_finding_id}', 1, '{{project}}', '{store_id}',
                  'email-address:public.customers.email', 'email-address',
                  'Email address', 'Contact and identity', 'Confidential',
                  'public.customers.email', 'Column', 'High', 100, false, false, false),
                 ('{stale_ai_id}', 1, '{{project}}', '{store_id}',
                  'phone-number:public.customers.misc_note', 'phone-number',
                  'Phone number', 'Contact and identity', 'Confidential',
                  'public.customers.misc_note', 'Column', 'Low', 0, true, false, false)"#
        ),
    ])
    .await?;

    let llm = ScriptedModel::with_answers(&[(
        "AI Data Security Field Suggestion",
        json!({
            "fields": [
                { "ref": "F1", "dataTypeId": "email-address", "reason": "Shape and neighbour indicate email." },
                { "ref": "F2", "dataTypeId": null, "reason": "Generic note column." }
            ]
        }),
    )]);

    h.ai_job(
        "DataSecurity:SuggestFieldTypes",
        json!({
            "projectId": h.project.to_string(),
            "dataStoreId": store_id.to_string()
        }),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
    )
    .await?;

    let calls = llm.calls();
    assert_eq!(calls.len(), 1);
    assert_privacy(&calls[0], "AI Data Security Field Suggestion", true);
    assert_has_its_providers_time(&calls[0]);

    let findings = h
        .read(&format!(
            r#"SELECT "location", "dataTypeId", "confidence", "isAiSuggested", "deletedAt" IS NOT NULL AS "deleted"
               FROM "DataStoreFinding" WHERE "dataStoreId" = '{store_id}' ORDER BY "location""#
        ))
        .await?;
    // Detector finding untouched, new Low AI-suggested finding written, stale AI suggestion deleted.
    assert!(findings.iter().any(|r| {
        r["location"] == "public.customers.email"
            && r["isAiSuggested"] == false
            && r["deleted"] == false
    }));
    assert!(findings.iter().any(|r| {
        r["location"] == "public.customers.kundennr"
            && r["dataTypeId"] == "email-address"
            && r["confidence"] == "Low"
            && r["isAiSuggested"] == true
            && r["deleted"] == false
    }));
    assert!(findings
        .iter()
        .any(|r| { r["location"] == "public.customers.misc_note" && r["deleted"] == true }));

    let queued = h.take_jobs().await?;
    assert!(!jobs_of(&queued, "DataSecurity:EvaluateProject").is_empty());
    assert!(!jobs_of(&queued, "DataSecurity:JudgeFindings").is_empty());
    Ok(())
}

/// A model that takes its time over every call.
#[derive(Debug)]
struct SlowModel {
    /// One for each time it was asked.
    asked: Semaphore,
    /// Closed until it answers.
    answers: Semaphore,
}

#[async_trait]
impl ProjectLlm for SlowModel {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        self.asked.add_permits(1);
        let _answers = self.answers.acquire().await;
        Err(DbError::BadData("It has nothing to say.".to_string()))
    }
}

/// Each of these jobs may wait for its model for an hour, in the queue of many others (#20555).
#[tokio::test]
async fn a_project_has_twenty_jobs_at_its_model_and_the_next_one_goes_back_to_the_queue(
) -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store_id = Uuid::new_v4();
    let field = json!({
        "location": "public.customers.number", "locationKind": "Column", "neighbours": [],
        "shapes": [{ "shape": "aaaa", "share": 1.0 }], "valueCount": 40, "averageLength": 14.0
    });
    let field_state = json!({ "version": 1, "pending": [field], "answers": {} });
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "isArchived", "fieldSuggestionState")
               VALUES ('{store_id}', 1, '{{project}}', 'crm-db', 'pg:crm-db', 'PostgreSQL',
                   'aws', false, '{field_state}'::jsonb)"#
        ),
    ])
    .await?;
    let model = Arc::new(SlowModel {
        asked: Semaphore::new(0),
        answers: Semaphore::new(0),
    });
    let llm = Arc::clone(&model) as Arc<dyn ProjectLlm>;
    let executor = Arc::new(DataSecurityAiExecutor::new(h.deps.clone(), llm));
    let spec = find_job_spec("DataSecurity:SuggestFieldTypes", false).ok_or("no job")?;
    let run_for = |project_id: Uuid| {
        let executor = Arc::clone(&executor);
        let names = json!({
            "projectId": project_id.to_string(),
            "dataStoreId": store_id.to_string(),
        });
        async move {
            let ctx = WorkerJobContext::new(spec.name, spec.queue, names, JobDeadline::none());
            executor.execute(spec, &ctx).await
        }
    };
    let waiting: Vec<_> = (0..20).map(|_| tokio::spawn(run_for(h.project))).collect();
    let a_minute = std::time::Duration::from_secs(60);
    let _asked = tokio::time::timeout(a_minute, model.asked.acquire_many(20)).await??;

    let next = run_for(h.project).await;
    assert!(
        matches!(&next, Err(HandlerError::NotItsTurn { wait, .. }) if wait.as_secs() == 30),
        "{next:?}"
    );
    // Another project's is done meanwhile.
    run_for(Uuid::new_v4()).await?;

    model.answers.add_permits(1);
    for job in waiting {
        job.await??;
    }
    run_for(h.project).await?;
    Ok(())
}

/// What a telemetry scan keeps of the attributes no detector placed is what the jobs after it
/// read: one groups those of several services, one asks about each service's.
#[tokio::test]
async fn attributes_no_detector_placed_are_grouped_and_asked_about() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let h = h.with_clickhouse(clickhouse.clone());
    h.run(&[r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#])
        .await?;
    let at = Utc::now() - Duration::minutes(5);
    let mut logs: Vec<String> = Vec::new();
    for name in ["checkout", "billing", "returns"] {
        let service = Uuid::new_v4();
        h.run(&[&format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "lastSeenAt")
               VALUES ('{service}', 1, '{{project}}', '{name}', '{name}', now())"#
        )])
        .await?;
        logs.extend((1..=5).map(|number| {
            json!({
                "projectId": h.project.to_string(),
                "primaryEntityId": service.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "time": format_clickhouse_datetime64(at),
                "timeUnixNano": at.timestamp_nanos_opt().unwrap_or(0),
                "severityText": "INFO",
                "severityNumber": 9,
                "attributes": { "crm.kundennr": format!("K-{number}00") },
                "body": "Order shipped",
                "retentionDate": format_clickhouse_datetime(at + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(),
                "createdAt": format_clickhouse_datetime(at),
            })
            .to_string()
        }));
    }
    clickhouse
        .insert_json_each_row_bytes("LogItemV3Local", logs.join("\n").as_bytes())
        .await?;

    let project = json!({ "projectId": h.project.to_string() });
    h.job("DataSecurity:ScanProjectTelemetry", project.clone())
        .await?;
    let queued = h.take_jobs().await?;
    let asking = jobs_of(&queued, "DataSecurity:SuggestFieldTypes");
    assert_eq!(asking.len(), 3, "{queued:?}");
    assert_eq!(
        jobs_of(&queued, "DataSecurity:DiscoverDataTypes"),
        [&project]
    );

    let reason = "Its name is German for a customer's number.";
    let llm = ScriptedModel::with_answers(&[
        (
            "AI Data Security Data Type Draft",
            json!({
                "dataType": {
                    "name": "Customer number",
                    "description": "A customer's number, such as A-999.",
                    "category": "Contact and identity",
                    "sensitivity": "Confidential",
                    "pattern": r"\b[A-Z]-\d{3}\b",
                    "nameHints": ["kundennr"]
                },
                "reason": reason
            }),
        ),
        (
            "AI Data Security Field Suggestion",
            json!({ "fields": [{ "ref": "F1", "dataTypeId": "username", "reason": reason }] }),
        ),
    ]);
    let model = || Arc::clone(&llm) as Arc<dyn ProjectLlm>;
    h.ai_job("DataSecurity:DiscoverDataTypes", project, model())
        .await?;
    let drafted = h
        .read(
            r#"SELECT "status", "plan"->'storeCount' AS "stores",
                      jsonb_path_query_array("plan", '$.fields[*].location') AS "places"
               FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' AND "kind" = 'AddDataType'"#,
        )
        .await?;
    let place = "attributes.crm.kundennr";
    assert_eq!(
        drafted,
        [json!({ "status": "Proving", "stores": 3, "places": [place, place, place] })]
    );

    for data in &asking {
        h.ai_job("DataSecurity:SuggestFieldTypes", (*data).clone(), model())
            .await?;
    }
    let calls = llm.calls();
    assert_eq!(calls.len(), 4);
    for call in &calls[1..] {
        assert_privacy(call, "AI Data Security Field Suggestion", true);
        let asked = format!("{:?}", call.messages);
        assert!(asked.contains(place) && !asked.contains("K-100"), "{asked}");
    }
    let found = h
        .read(
            r#"SELECT s."kind", f."location", f."locationKind", f."dataTypeId", f."confidence",
                      f."isAiSuggested", f."aiReason"
               FROM "DataStoreFinding" f JOIN "DataStore" s ON s."_id" = f."dataStoreId"
               WHERE f."projectId" = '{project}' AND f."deletedAt" IS NULL"#,
        )
        .await?;
    let suggested = json!({
        "kind": "Logs", "location": place, "locationKind": "Attribute", "dataTypeId": "username",
        "confidence": "Low", "isAiSuggested": true, "aiReason": reason
    });
    assert_eq!(found, vec![suggested; 3]);
    Ok(())
}

#[tokio::test]
async fn judge_findings_writes_verdict_caches_by_hash_and_confirms_without_asking_under_rule(
) -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store_id = Uuid::new_v4();
    let finding_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
           WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "environment", "sensitivity", "isArchived")
               VALUES ('{store_id}', 1, '{{project}}', 'users-db', 'pg:users-db', 'PostgreSQL',
                   'aws', 'Production', 'Confidential', false)"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                   "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                   "location", "locationKind", "confidence", "valueCount", "matchPercent",
                   "matchCount", "distinctValues", "testValueCount", "isFreeText", "isNameHinted",
                   "isFoundByName", "isAiSuggested", "isScrubbed", "isSuppressed", "isConfirmed")
               VALUES ('{finding_id}', 1, '{{project}}', '{store_id}',
                   'email-address:public.users.email', 'email-address',
                   'Email address', 'Contact and identity', 'Confidential',
                   'public.users.email', 'Column', 'Low', 100, 95.0, 95, 90, 0,
                   false, true, false, false, false, false, false)"#
        ),
        &format!(
            r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "isEnabled",
                   "triggerEntityType", "dataSecurityAnalyze", "dataSecurityContain",
                   "dataSecurityFix", "dataSecurityJudge")
               VALUES ('{rule_id}', 1, '{{project}}', 'Auto confirm named findings', true,
                   'DataSecurityIssue', 'On', 'Off', 'Suggest', 'WithoutAsking')"#
        ),
    ])
    .await?;

    let llm = ScriptedModel::with_answers(&[(
        "AI Data Security Finding Verdicts",
        json!({
            "findings": [{
                "ref": "F1",
                "verdict": "Confirm",
                "reason": "The column is named email and 95% of values matched email addresses.",
                "precedent": [],
                "draft": null
            }]
        }),
    )]);

    // First run judges the finding and confirms it without asking (isNameHinted = true + rule).
    h.ai_job(
        "DataSecurity:JudgeFindings",
        json!({
            "projectId": h.project.to_string(),
            "dataStoreId": store_id.to_string()
        }),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
    )
    .await?;

    let calls = llm.calls();
    assert_eq!(calls.len(), 1);
    assert_privacy(&calls[0], "AI Data Security Finding Verdicts", false);
    assert_has_its_providers_time(&calls[0]);

    let findings = h
        .read(&format!(
            r#"SELECT "aiVerdict", "aiVerdictInputHash" IS NOT NULL AS "hasHash",
                      "isConfirmed", "isConfirmedByAi", "confidence"
               FROM "DataStoreFinding" WHERE "_id" = '{finding_id}'"#
        ))
        .await?;
    assert_eq!(findings[0]["aiVerdict"], json!("Confirm"));
    assert_eq!(findings[0]["hasHash"], json!(true));
    assert_eq!(findings[0]["isConfirmed"], json!(true));
    assert_eq!(findings[0]["isConfirmedByAi"], json!(true));
    assert_eq!(findings[0]["confidence"], json!("High"));

    let proposals = h
        .read(
            r#"SELECT "kind", "status" FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' AND "kind" = 'ConfirmFindings'"#,
        )
        .await?;
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0]["status"], json!("AppliedWithoutAsking"));

    // Second run makes ZERO LLM calls because the finding is now confirmed (and hash cached).
    h.ai_job(
        "DataSecurity:JudgeFindings",
        json!({
            "projectId": h.project.to_string(),
            "dataStoreId": store_id.to_string()
        }),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
    )
    .await?;
    assert_eq!(llm.calls().len(), 1);
    Ok(())
}

/// Findings are judged as the rules that match them say: on their LLM provider and after their
/// notes, which the store's timeline names. Rules without notes read none, the project's neither.
#[tokio::test]
async fn findings_are_judged_on_the_provider_and_with_the_notes_of_their_own_rules() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (store_id, provider) = (Uuid::new_v4(), Uuid::new_v4());
    let finding = |data_type: &str, category: &str, matches: u32| {
        format!(
            r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId",
                   "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                   "location", "locationKind", "confidence", "valueCount", "matchPercent",
                   "matchCount", "distinctValues", "testValueCount", "isFreeText", "isNameHinted",
                   "isFoundByName", "isAiSuggested", "isScrubbed", "isSuppressed", "isConfirmed")
               VALUES (1, '{{project}}', '{store_id}', '{data_type}:public.visits.payer',
                   '{data_type}', '{data_type}', '{category}', 'Confidential',
                   'public.visits.payer', 'Column', 'Low', 100, {matches}, {matches}, 5, 0,
                   false, false, false, false, false, false, false)"#
        )
    };
    let rule = |category: &str, provider: &str, notes: &str| {
        format!(
            r#"INSERT INTO "AutoRemediationRule" ("version", "projectId", "name", "isEnabled",
                   "triggerEntityType", "dataCategories", "dataSecurityAnalyze",
                   "dataSecurityContain", "dataSecurityFix", "dataSecurityJudge",
                   "llmProviderId", "aiContext")
               VALUES (1, '{{project}}', 'Judge {category}', true, 'DataSecurityIssue',
                   '["{category}"]', 'Off', 'Off', 'Off', 'Suggest', {provider}, {notes})"#
        )
    };
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true,
               "aiContext" = 'Visitors come from our shops.' WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType")
               VALUES ('{provider}', 1, '{{project}}', 'Our own', 'our-own', 'OpenAI')"#
        ),
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "environment", "sensitivity", "isArchived")
               VALUES ('{store_id}', 1, '{{project}}', 'visits-db', 'pg:visits-db', 'PostgreSQL',
                   'aws', 'Production', 'Confidential', false)"#
        ),
        &finding("email-address", "Contact and identity", 95),
        &finding("iban", "Financial", 10),
        &rule(
            "Contact and identity",
            &format!("'{provider}'"),
            "'Addresses here are of test shops.'",
        ),
        &rule("Financial", "NULL", "NULL"),
    ])
    .await?;

    let llm = ScriptedModel::with_answers(&[(
        "AI Data Security Finding Verdicts",
        json!({ "findings": [{ "ref": "F1", "verdict": "NotSensitive", "reason": "Test data." }] }),
    )]);
    h.ai_job(
        "DataSecurity:JudgeFindings",
        json!({ "projectId": h.project.to_string(), "dataStoreId": store_id.to_string() }),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
    )
    .await?;

    let calls = llm.calls();
    let [contacts, accounts] = &calls[..] else {
        return Err(format!("one call for each rule was expected: {}", calls.len()).into());
    };
    assert_eq!(contacts.llm_provider_id, Some(provider));
    let system = &contacts.messages[0].content;
    assert!(
        system.contains("\nVisitors come from our shops.\n")
            && system.contains("\nAddresses here are of test shops.\n"),
        "{system}"
    );
    assert_eq!(accounts.llm_provider_id, None);
    let system = &accounts.messages[0].content;
    assert!(!system.contains("project_ai_context"), "{system}");
    let judged = h
        .read(r#"SELECT "aiVerdict" FROM "DataStoreFinding" WHERE "projectId" = '{project}'"#)
        .await?;
    assert_eq!(judged, vec![json!({ "aiVerdict": "NotSensitive" }); 2]);

    let lines = h
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown" AS "line" FROM "DataStoreFeed"
               WHERE "dataStoreId" = '{store_id}' AND "dataStoreFeedEventType" = 'AiContext'"#
        ))
        .await?;
    let [line] = &lines[..] else {
        return Err(format!("the notes are said once: {lines:?}").into());
    };
    let line = line["line"].as_str().unwrap_or_default();
    assert!(
        line.starts_with(
            "**AI Data Security Finding Verdicts:** Read the project's AI context and the AI context of AI rule \"Judge Contact and identity\" (about "
        ),
        "{line}"
    );
    Ok(())
}

#[tokio::test]
async fn tune_scans_proposes_turn_off_data_type_and_scan_exclusion_waiting_for_person() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let s1 = Uuid::new_v4();
    let s2 = Uuid::new_v4();
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
           WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "sensitivity", "isArchived")
               VALUES
                 ('{s1}', 1, '{{project}}', 'orders-db', 'pg:orders', 'PostgreSQL', 'aws', 'Internal', false),
                 ('{s2}', 1, '{{project}}', 'ledger-db', 'pg:ledger', 'PostgreSQL', 'aws', 'Internal', false)"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                   "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                   "location", "locationKind", "confidence", "matchCount", "isSuppressed",
                   "isAiSuggested")
               VALUES
                 ('{}', 1, '{{project}}', '{s1}', 'ip-address:public.audit_log.payload',
                  'ip-address', 'IP address', 'Network', 'Internal',
                  'public.audit_log.payload', 'Column', 'Medium', 10, true, false),
                 ('{}', 1, '{{project}}', '{s1}', 'phone-number:public.audit_log.payload',
                  'phone-number', 'Phone number', 'Contact and identity', 'Confidential',
                  'public.audit_log.payload', 'Column', 'Medium', 10, true, false),
                 ('{}', 1, '{{project}}', '{s1}', 'ip-address:public.audit_log.dst_ip',
                  'ip-address', 'IP address', 'Network', 'Internal',
                  'public.audit_log.dst_ip', 'Column', 'Medium', 10, true, false),
                 ('{}', 1, '{{project}}', '{s2}', 'ip-address:public.events.host_ip',
                  'ip-address', 'IP address', 'Network', 'Internal',
                  'public.events.host_ip', 'Column', 'Medium', 10, true, false)"#,
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4()
        ),
    ])
    .await?;

    let llm = ScriptedModel::with_answers(&[]);
    h.ai_job(
        "DataSecurity:TuneScans",
        json!({ "projectId": h.project.to_string() }),
        llm,
    )
    .await?;

    let proposals = h
        .read(
            r#"SELECT "kind", "status", "safety" FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' ORDER BY "kind""#,
        )
        .await?;
    assert!(
        proposals
            .iter()
            .any(|p| p["kind"] == "TurnOffDataType" && p["status"] == "Proposed"),
        "expected TurnOffDataType proposal: {proposals:?}"
    );
    assert!(
        proposals
            .iter()
            .any(|p| p["kind"] == "AddScanExclusion" && p["status"] == "Proposed"),
        "expected AddScanExclusion proposal: {proposals:?}"
    );
    Ok(())
}

#[tokio::test]
async fn discover_and_decide_data_types_starts_proving_queues_hourly_and_promotes_when_proven(
) -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let s1 = Uuid::new_v4();
    let s2 = Uuid::new_v4();
    let state1 = json!({
        "version": 1,
        "pending": [
            {
                "location": "public.staff.badge_code",
                "locationKind": "Column",
                "neighbours": ["email", "department"],
                "shapes": [{ "shape": "AAA-999999", "share": 1.0 }],
                "valueCount": 50,
                "averageLength": 10.0
            },
            {
                "location": "public.shifts.badge_code",
                "locationKind": "Column",
                "neighbours": ["shift_start", "team"],
                "shapes": [{ "shape": "AAA-999999", "share": 1.0 }],
                "valueCount": 45,
                "averageLength": 10.0
            }
        ],
        "answers": {}
    });
    let state2 = json!({
        "version": 1,
        "pending": [{
            "location": "hr.directory.badge_code",
            "locationKind": "Column",
            "neighbours": ["email", "team"],
            "shapes": [{ "shape": "AAA-999999", "share": 1.0 }],
            "valueCount": 60,
            "averageLength": 10.0
        }],
        "answers": {}
    });
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
           WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "sensitivity", "isArchived", "fieldSuggestionState")
               VALUES
                 ('{s1}', 1, '{{project}}', 'staff-db', 'pg:staff', 'PostgreSQL', 'aws', 'Confidential', false, '{}'::jsonb),
                 ('{s2}', 1, '{{project}}', 'hr-db', 'pg:hr', 'PostgreSQL', 'aws', 'Confidential', false, '{}'::jsonb)"#,
            state1.to_string().replace('\'', "''"),
            state2.to_string().replace('\'', "''")
        ),
    ])
    .await?;

    let llm = ScriptedModel::with_answers(&[(
        "AI Data Security Data Type Draft",
        json!({
            "dataType": {
                "name": "Staff Badge Code",
                "description": "Internal staff badge identifier formatted like AAA-999999.",
                "category": "Contact and identity",
                "sensitivity": "Confidential",
                "pattern": r"\b[A-Z]{3}-\d{6}\b",
                "ignoreCase": false,
                "keywords": ["badge", "staff"],
                "nameHints": ["badge code"],
                "validator": "None"
            },
            "reason": "Consistent AAA-999999 shape in badge_code columns across two stores."
        }),
    )]);

    // 1. DiscoverDataTypes groups the unplaced fields and creates an AddDataType in Proving.
    h.ai_job(
        "DataSecurity:DiscoverDataTypes",
        json!({ "projectId": h.project.to_string() }),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
    )
    .await?;

    let calls = llm.calls();
    assert_eq!(calls.len(), 1);
    assert_privacy(&calls[0], "AI Data Security Data Type Draft", false);
    assert_has_its_providers_time(&calls[0]);

    let proving = h
        .read(
            r#"SELECT "_id", "status", "plan" FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' AND "kind" = 'AddDataType'"#,
        )
        .await?;
    assert_eq!(proving.len(), 1);
    assert_eq!(proving[0]["status"], json!("Proving"));
    let proposal_id = proving[0]["_id"]
        .as_str()
        .ok_or("missing proving proposal id")?;

    // 2. Hourly DecideDataTypes schedule finds the Proving project and queues DiscoverDataTypes.
    h.ai_job(
        "DataSecurity:DecideDataTypes",
        json!({}),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
    )
    .await?;
    let queued = h.take_jobs().await?;
    assert_eq!(
        jobs_of(&queued, "DataSecurity:DiscoverDataTypes"),
        vec![&json!({ "projectId": h.project.to_string() })]
    );

    // 3. Record real shadow scan counts on both stores via record_store_scan, then expire the
    //    proving window and run DiscoverDataTypes -> promotes proposal from Proving to Proposed!
    let proposal_uuid = Uuid::parse_str(proposal_id)?;
    let key_drafted = shadow_key(proposal_uuid, DataTypeDraftVariant::AsDrafted);
    let make_scan = |locations: &[(&str, usize)]| {
        let mut matched_fields: BTreeMap<String, ShadowFieldCount> = BTreeMap::new();
        let mut unplaced: Vec<UnplacedField> = Vec::new();
        let mut total_values = 0u64;
        for (loc, count) in locations {
            let n = u64::try_from(*count).unwrap_or(0);
            total_values += n;
            matched_fields.insert(
                (*loc).to_string(),
                ShadowFieldCount {
                    values: n,
                    matched: n,
                },
            );
            unplaced.push(UnplacedField {
                location: (*loc).to_string(),
                location_kind: "Column".to_string(),
                neighbours: vec!["email".to_string()],
                shapes: vec![UnplacedValueShape {
                    shape: "AAA-999999".to_string(),
                    share: 1.0,
                }],
                value_count: *count,
                average_length: 10.0,
            });
        }
        let mut shadow_counts = BTreeMap::new();
        shadow_counts.insert(
            key_drafted.clone(),
            ShadowDraftCount {
                fields: u64::try_from(locations.len()).unwrap_or(0) + 10,
                values: total_values + 500,
                matched: total_values,
                matched_fields,
            },
        );
        ContentScanResult {
            locations: Vec::new(),
            read_log: Vec::new(),
            objects_read: u64::try_from(locations.len()).unwrap_or(0),
            rows_read: total_values,
            bytes_read: 1024,
            warnings: Vec::new(),
            fingerprints: BTreeMap::new(),
            plaintext_password_fields: Vec::new(),
            estimated_records: Some(100),
            is_complete: true,
            next_state: None,
            posture: None,
            unplaced_fields: unplaced,
            shadow_counts,
            ..ContentScanResult::default()
        }
    };
    let scan_time = Utc::now();
    assert_eq!(
        record_store_scan(
            &h.pool,
            h.project,
            s1,
            &make_scan(&[
                ("public.staff.badge_code", 50),
                ("public.shifts.badge_code", 45),
            ]),
            scan_time,
        )
        .await,
        1
    );
    assert_eq!(
        record_store_scan(
            &h.pool,
            h.project,
            s2,
            &make_scan(&[("hr.directory.badge_code", 60)]),
            scan_time,
        )
        .await,
        1
    );

    let mut updated_plan = proving[0]["plan"].clone();
    updated_plan["provingUntil"] = json!("2020-01-01T00:00:00.000Z");
    h.run(&[&format!(
        r#"UPDATE "DataSecurityAiProposal" SET "plan" = '{}'::jsonb WHERE "_id" = '{proposal_id}'"#,
        updated_plan.to_string().replace('\'', "''")
    )])
    .await?;

    h.ai_job(
        "DataSecurity:DiscoverDataTypes",
        json!({ "projectId": h.project.to_string() }),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
    )
    .await?;

    let decided = h
        .read(&format!(
            r#"SELECT "status" FROM "DataSecurityAiProposal" WHERE "_id" = '{proposal_id}'"#
        ))
        .await?;
    assert_eq!(decided[0]["status"], json!("Proposed"));
    Ok(())
}

#[tokio::test]
async fn propose_telemetry_fixes_creates_code_fix_proposal_for_leaking_service() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let service_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let issue_id = Uuid::new_v4();
    let finding_id = Uuid::new_v4();
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
           WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{service_id}', 1, '{{project}}', 'checkout-api', 'checkout-api')"#
        ),
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "family", "environment", "sensitivity", "serviceId", "isArchived")
               VALUES ('{store_id}', 1, '{{project}}', 'checkout-api logs',
                   'telemetry:{service_id}:Logs', 'Logs', 'oneuptime', 'Telemetry', 'Production',
                   'Confidential', '{service_id}', false)"#
        ),
        &format!(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "checkGroup", "title", "severity", "riskScore", "status",
                   "dataTypeIds")
               VALUES ('{issue_id}', 1, '{{project}}', '{store_id}',
                   '{store_id}:sensitive-data-in-telemetry', 'sensitive-data-in-telemetry',
                   'Telemetry', 'Sensitive data in logs', 'High', 75, 'Open',
                   '["email-address"]'::jsonb)"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                   "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                   "location", "locationKind", "confidence", "matchCount", "isConfirmed",
                   "isSuppressed", "isScrubbed", "lastSeenAt")
               VALUES ('{finding_id}', 1, '{{project}}', '{store_id}',
                   'email-address:attributes.user.email', 'email-address',
                   'Email address', 'Contact and identity', 'Confidential',
                   'attributes.user.email', 'Attribute', 'High', 25, true, false, false, now())"#
        ),
    ])
    .await?;

    let llm = ScriptedModel::with_answers(&[]);
    h.ai_job(
        "DataSecurity:ProposeTelemetryFixes",
        json!({ "projectId": h.project.to_string() }),
        llm,
    )
    .await?;

    let proposals = h
        .read(
            r#"SELECT "kind", "status", "safety", "dataSecurityIssueId", "plan"
               FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' AND "kind" = 'FixTelemetryLeaksInCode'"#,
        )
        .await?;
    assert_eq!(proposals.len(), 1, "{proposals:?}");
    assert_eq!(proposals[0]["status"], json!("Proposed"));
    assert_eq!(proposals[0]["safety"], json!("OpensPullRequest"));
    assert_eq!(
        proposals[0]["dataSecurityIssueId"],
        json!(issue_id.to_string())
    );
    assert_eq!(
        proposals[0]["plan"]["serviceId"],
        json!(service_id.to_string())
    );
    Ok(())
}

/// A server that stops while it makes a change leaves the change's proposal as approved. An hour on
/// it is ended, and the timelines of its issue and its store say, once, that nobody knows whether
/// the change was made.
#[tokio::test]
async fn a_change_that_nobody_works_on_any_more_is_ended_after_an_hour() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (store, issue) = (Uuid::new_v4(), Uuid::new_v4());
    h.run(&[
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "sensitivity", "cloudTags", "isArchived")
               VALUES ('{store}', 1, '{{project}}', 'Example Store', 'example-store',
                   'AWS S3 Bucket', 'aws', 'Restricted', '{{}}'::jsonb, false)"#
        ),
        &format!(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "severity", "status")
               VALUES ('{issue}', 1, '{{project}}', '{store}', 'i1', 'no-owner',
                   'Nobody owns this sensitive store', 'High', 'Open')"#
        ),
    ])
    .await?;
    for (title, status, approved_at) in [
        ("Left", "Approved", "now() - interval '61 minutes'"),
        ("Under way", "Approved", "now() - interval '50 minutes'"),
        ("Waiting", "Proposed", "NULL"),
    ] {
        h.run(&[&format!(
            r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "kind", "work",
                   "safety", "status", "title", "changeMarkdown", "plan", "planKey",
                   "planFingerprint", "riskScore", "autonomy", "dataStoreId",
                   "dataSecurityIssueId", "approvedAt")
               VALUES ('{}', 1, '{{project}}', 'SetStoreOwners', 'Judge', 'ChangesWhoIsTold',
                   '{status}', '{title}', 'Adds Example Team.', '{{}}'::jsonb, 'owners:{title}',
                   '0000000000000000', 50, 'Suggest', '{store}', '{issue}', {approved_at})"#,
            Uuid::new_v4()
        )])
        .await?;
    }

    let llm: Arc<dyn ProjectLlm> = ScriptedModel::with_answers(&[]);
    for _ in 0..2 {
        let job = "DataSecurity:DecideDataTypes";
        h.ai_job(job, json!({}), Arc::clone(&llm)).await?;
    }
    let proposals = h
        .read(
            r#"SELECT "title", "status", "failedAt" IS NOT NULL AS "isEnded", "failureMessage"
               FROM "DataSecurityAiProposal" WHERE "projectId" = '{project}' ORDER BY "title""#,
        )
        .await?;
    let why = "It is not known whether this change was made: the server stopped while it was being made, or could not save what came of it. Check whether it is in place before you make it yourself.";
    assert_eq!(
        proposals,
        [
            json!({ "title": "Left", "status": "Failed", "isEnded": true, "failureMessage": why }),
            json!({ "title": "Under way", "status": "Approved", "isEnded": false, "failureMessage": null }),
            json!({ "title": "Waiting", "status": "Proposed", "isEnded": false, "failureMessage": null }),
        ]
    );
    for (feed, event) in [
        ("DataSecurityIssueFeed", "dataSecurityIssueFeedEventType"),
        ("DataStoreFeed", "dataStoreFeedEventType"),
    ] {
        let lines = h
            .read(&format!(
                r#"SELECT "{event}" AS "event", "feedInfoInMarkdown" AS "says",
                          "moreInformationInMarkdown" AS "change"
                   FROM "{feed}" WHERE "projectId" = '{{project}}'"#
            ))
            .await?;
        assert_eq!(
            lines,
            [json!({
                "event": "AiChangeFailed",
                "says": "It is not known whether OneUptime AI's change **Left** was made: the server stopped while it was being made, or could not save what came of it. Check whether it is in place before you make it yourself.",
                "change": "Adds Example Team.",
            })],
            "{feed}"
        );
    }
    Ok(())
}
