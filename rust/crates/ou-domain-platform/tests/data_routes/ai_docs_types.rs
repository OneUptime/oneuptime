//! Live PostgreSQL + mock-LLM integration tests for the 8 Data Security AI routes and 5 newly
//! ported proposal actions (`Part of #14516`):
//!
//! - `POST /api/data-security-custom-data-type/draft-with-ai`
//! - `POST /api/data-security/audit-evidence`, `/draft`, `/edit`
//! - `POST /api/data-store/:id/draft-record`
//! - `POST /api/data-store/:id/impact-assessment`, `/draft`, `/edit`
//! - `POST /api/data-security-ai-proposal/:id/{approve,undo}` for `ConfirmFindings`,
//!   `TurnOffDataType`, `AddScanExclusion`, `AddDataType`, and `FixTelemetryLeaksInCode`.

use crate::common::TestResult;
use crate::issue_group_ai::insert_gitlab_repo;
use crate::support::{refused, Caller, Platform};
use async_trait::async_trait;
use axum::http::StatusCode;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::DbError;
use ou_domain_platform::data_security::ai::audit_evidence::{
    EVIDENCE_CHANGE_REFUSED_MESSAGE, EVIDENCE_NOTHING_TO_DRAFT_MESSAGE,
};
use ou_domain_platform::data_security::ai::data_type_action::ADD_DATA_TYPE_FROM_FORM_MESSAGE;
use ou_domain_platform::data_security::ai::data_types::{
    DESCRIBE_EXAMPLES_NOT_SHAPES_MESSAGE, DESCRIBE_SENTENCE_MISSING_MESSAGE,
};
use ou_domain_platform::data_security::ai::impact_assessment::NOT_NEEDED_MESSAGE;
use ou_domain_platform::data_security::ai::telemetry_fixes::TELEMETRY_FIX_UNDO_REFUSED_MESSAGE;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Scripted `ProjectLlm` returning per-feature JSON answers and recording every `AiLogRequest`.
#[derive(Debug, Default)]
struct ScriptedModel {
    answers: HashMap<&'static str, String>,
    calls: Mutex<Vec<AiLogRequest>>,
    /// What a person writes, in SQL, that is not seen before the next answer is being saved.
    as_it_is_saved: Mutex<Option<(PgPool, String)>>,
}

impl ScriptedModel {
    fn with_answers(entries: &[(&'static str, Value)]) -> Arc<Self> {
        let mut answers = HashMap::new();
        for (feature, val) in entries {
            answers.insert(*feature, val.to_string());
        }
        Arc::new(Self {
            answers,
            ..Self::default()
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
        let content = if request.feature == "AI Data Security Audit Evidence" {
            // Read the requirements and their exact fact ids from the prompt, as a real LLM does.
            let prompt_data: Value = request
                .messages
                .get(1)
                .and_then(|m| serde_json::from_str(&m.content).ok())
                .unwrap_or(Value::Null);
            let paragraphs: Vec<Value> = prompt_data["requirements"]
                .as_array()
                .map(|reqs| {
                    reqs.iter()
                        .filter_map(|req| {
                            let code = req["requirement"].as_str()?;
                            let facts = req["facts"].clone();
                            Some(json!({
                                "requirement": code,
                                "text": format!("No store in scope has been read yet for {code}."),
                                "facts": facts
                            }))
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "paragraphs": paragraphs }).to_string()
        } else {
            self.answers
                .get(request.feature.as_str())
                .cloned()
                .unwrap_or_else(|| "{}".to_string())
        };
        self.calls.lock().push(request);
        let as_it_is_saved = self.as_it_is_saved.lock().take();
        if let Some((pool, sql)) = as_it_is_saved {
            commit_once_waited_for(pool, sql)
                .await
                .map_err(|error| DbError::BadData(error.to_string()))?;
        }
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

/// Runs `sql` in a transaction that is committed once another write waits for it.
async fn commit_once_waited_for(pool: PgPool, sql: String) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(&mut *transaction)
        .await?;
    tokio::spawn(async move {
        for _ in 0..1_000 {
            let is_waited_for: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                    WHERE datname = current_database() AND wait_event_type = 'Lock')"#,
            )
            .fetch_one(&pool)
            .await?;
            if is_waited_for {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        transaction.commit().await
    });
    Ok(())
}

/// Asserts that every Data Security AI call suppresses content previews, error details, and
/// telemetry content recording.
fn assert_privacy_flags(call: &AiLogRequest, expected_feature: &str, expected_fast: bool) {
    assert_eq!(call.feature, expected_feature);
    assert!(!call.store_content_previews);
    assert!(!call.store_error_details);
    assert_eq!(call.record_content_in_telemetry, Some(false));
    assert_eq!(call.use_fast_model, expected_fast);
}

#[tokio::test]
async fn custom_data_type_draft_with_ai_validates_shapes_and_returns_form_values_without_saving(
) -> TestResult {
    let model = ScriptedModel::with_answers(&[(
        "AI Data Security Data Type Describe",
        json!({
            "dataType": {
                "name": "Employee Badge ID",
                "description": "Internal badge code formatted as EMP followed by 6 digits.",
                "category": "Contact and identity",
                "sensitivity": "Confidential",
                "pattern": r"\bEMP-?\d{6}\b",
                "ignoreCase": false,
                "keywords": ["employee", "badge"],
                "nameHints": ["employee badge", "badge id"],
                "validator": "None"
            },
            "reason": "Matches EMP followed by six digits with an optional dash."
        }),
    )]);
    let Some(platform) = Platform::start_asking(Arc::clone(&model) as Arc<dyn ProjectLlm>).await?
    else {
        return Ok(());
    };
    platform
        .run(&[r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#])
        .await?;
    let creator = platform.member("ProjectAdmin").await?;

    // Raw example values (not shapes!) must be refused before any LLM call.
    let (status, answer) = platform
        .post_api(
            &creator,
            "/data-security-custom-data-type/draft-with-ai",
            json!({
                "sentence": "Our employee badge IDs look like EMP-123456",
                "exampleShapes": ["EMP-123456"]
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer, refused(DESCRIBE_EXAMPLES_NOT_SHAPES_MESSAGE));
    assert!(model.calls().is_empty());

    // Too-short sentence must be refused before any LLM call.
    let (status, answer) = platform
        .post_api(
            &creator,
            "/data-security-custom-data-type/draft-with-ai",
            json!({ "sentence": "ok" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer, refused(DESCRIBE_SENTENCE_MISSING_MESSAGE));
    assert!(model.calls().is_empty());

    // Valid sentence + shapes returns form values and saves nothing in Postgres.
    let (status, answer) = platform
        .post_api(
            &creator,
            "/data-security-custom-data-type/draft-with-ai",
            json!({
                "sentence": "Our employee badge IDs start with EMP and 6 digits",
                "exampleShapes": ["AAA-999999", "AAA999999"]
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["dataType"]["name"], json!("Employee Badge ID"));
    assert_eq!(answer["dataType"]["pattern"], json!(r"\bEMP-?\d{6}\b"));
    assert_eq!(answer["dataType"]["sensitivity"], json!("Confidential"));
    assert_eq!(
        answer["reason"],
        json!("Matches EMP followed by six digits with an optional dash.")
    );

    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    assert_privacy_flags(&calls[0], "AI Data Security Data Type Describe", false);

    let saved = platform
        .read(r#"SELECT "_id" FROM "DataSecurityCustomDataType" WHERE "projectId" = '{project}'"#)
        .await?;
    assert!(saved.is_empty(), "draft-with-ai must never save a row");
    Ok(())
}

#[tokio::test]
async fn store_draft_record_route_drafts_fields_without_overwriting_person_columns() -> TestResult {
    let model = ScriptedModel::with_answers(&[(
        "AI Data Security Record Draft Request",
        json!({
            "purpose": {
                "text": "Holds customer orders and contact emails for the checkout service.",
                "facts": ["F1", "F2"]
            },
            "retention": null,
            "legalBasis": {
                "value": "Contract",
                "reason": "Order records are needed to fulfil customer purchases.",
                "facts": ["F1", "F2"]
            },
            "people": {
                "value": ["Customers"],
                "reason": "The store holds customer email addresses for checkout.",
                "facts": ["F2"]
            }
        }),
    )]);
    let Some(platform) = Platform::start_asking(Arc::clone(&model) as Arc<dyn ProjectLlm>).await?
    else {
        return Ok(());
    };
    let store_id = Uuid::new_v4();
    let finding_id = Uuid::new_v4();
    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#,
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                       "provider", "family", "environment", "region", "sensitivity", "retention",
                       "dataTypeIds", "dataCategories", "isArchived")
                   VALUES ('{store_id}', 1, '{{project}}', 'checkout-orders', 'pg:checkout-orders',
                       'PostgreSQL', 'aws', 'Database', 'Production', 'eu-west-1', 'Confidential',
                       '30 days', '["email-address"]'::jsonb, '["Contact and identity"]'::jsonb, false)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                       "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                       "location", "locationKind", "confidence", "matchCount", "isConfirmed",
                       "isSuppressed")
                   VALUES ('{finding_id}', 1, '{{project}}', '{store_id}',
                       'email-address:public.orders.customer_email', 'email-address',
                       'Email address', 'Contact and identity', 'Confidential',
                       'public.orders.customer_email', 'Column', 'High', 120, true, false)"#
            ),
        ])
        .await?;

    let member = platform.member("SecurityMember").await?;
    let (status, answer) = platform
        .post_api(
            &member,
            &format!("/data-store/{store_id}/draft-record"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let drafted_fields = answer["draftedFields"]
        .as_array()
        .ok_or("expected draftedFields array")?;
    assert!(!drafted_fields.is_empty(), "{answer}");
    assert_eq!(
        answer["row"]["fields"][0]["status"],
        json!("Drafted"),
        "{answer}"
    );

    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    assert_privacy_flags(&calls[0], "AI Data Security Record Draft Request", false);

    // Person-facing columns remain NULL until a person confirms; drafts sit in recordDrafts.
    let stored = platform
        .read(&format!(
            r#"SELECT "purpose", "legalBasis", "recordDrafts" IS NOT NULL AS "hasDrafts"
               FROM "DataStore" WHERE "_id" = '{store_id}'"#
        ))
        .await?;
    assert_eq!(stored[0]["purpose"], Value::Null);
    assert_eq!(stored[0]["legalBasis"], Value::Null);
    assert_eq!(stored[0]["hasDrafts"], json!(true));

    // Re-calling without force returns nothingDraftedBecause = nothing-to-draft with no new LLM call.
    let (status, second) = platform
        .post_api(
            &member,
            &format!("/data-store/{store_id}/draft-record"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(
        second["nothingDraftedBecause"],
        json!("nothing-to-draft"),
        "{second}"
    );
    assert_eq!(model.calls().len(), 1);
    Ok(())
}

#[tokio::test]
async fn impact_assessment_read_draft_edit_and_redraft_preserves_person_edits() -> TestResult {
    let model = ScriptedModel::with_answers(&[(
        "AI Data Security Impact Assessment",
        json!({
            "processing": { "markdown": "Stores patient health records in PostgreSQL.", "facts": ["F1", "F2"] },
            "necessity": { "markdown": "Why processing is necessary is not known from what OneUptime sees and is for the team to complete.", "facts": ["F1"] },
            "risks": { "markdown": "Unauthorised access to health records poses high risk to patients.", "facts": ["F2"] },
            "measures": { "markdown": "Review encryption and access controls; additional safeguards are for the team to complete.", "facts": ["F1"] }
        }),
    )]);
    let Some(platform) = Platform::start_asking(Arc::clone(&model) as Arc<dyn ProjectLlm>).await?
    else {
        return Ok(());
    };
    let simple_store = Uuid::new_v4();
    let simple_finding_id = Uuid::new_v4();
    let health_store = Uuid::new_v4();
    let finding_id = Uuid::new_v4();
    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#,
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                       "provider", "family", "environment", "region", "sensitivity", "dataTypeIds",
                       "dataCategories", "isArchived")
                   VALUES ('{simple_store}', 1, '{{project}}', 'contact-list', 'pg:contact-list',
                       'PostgreSQL', 'aws', 'Database', 'Production', 'eu-west-1', 'Confidential',
                       '["email-address"]'::jsonb, '["Contact and identity"]'::jsonb, false),
                       ('{health_store}', 1, '{{project}}', 'patient-ehr', 'pg:patient-ehr',
                       'PostgreSQL', 'aws', 'Database', 'Production', 'eu-west-1', 'Restricted',
                       '["health-record-id"]'::jsonb, '["Health"]'::jsonb, false)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                       "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                       "location", "locationKind", "confidence", "matchCount", "isConfirmed",
                       "isSuppressed")
                   VALUES ('{simple_finding_id}', 1, '{{project}}', '{simple_store}',
                       'email-address:public.contacts.email', 'email-address',
                       'Email address', 'Contact and identity', 'Confidential',
                       'public.contacts.email', 'Column', 'High', 10, true, false),
                       ('{finding_id}', 1, '{{project}}', '{health_store}',
                       'health-record-id:public.patients.mrn', 'health-record-id',
                       'Health record ID', 'Health', 'Restricted',
                       'public.patients.mrn', 'Column', 'High', 250, true, false)"#
            ),
        ])
        .await?;

    let member = platform.member("SecurityMember").await?;

    // Store without any DPIA trigger refuses /draft with NOT_NEEDED_MESSAGE.
    let (status, answer) = platform
        .post_api(
            &member,
            &format!("/data-store/{simple_store}/impact-assessment/draft"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer, refused(NOT_NEEDED_MESSAGE));
    assert!(model.calls().is_empty());

    // Read on the special-category store reports status = Needed.
    let (status, read_res) = platform
        .post_api(
            &member,
            &format!("/data-store/{health_store}/impact-assessment"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{read_res}");
    assert_eq!(read_res["status"], json!("Needed"), "{read_res}");

    // Draft writes all 4 sections and posts a DataStoreFeed timeline item.
    let (status, drafted) = platform
        .post_api(
            &member,
            &format!("/data-store/{health_store}/impact-assessment/draft"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{drafted}");
    assert_eq!(
        drafted["assessment"]["sections"]["processing"]["source"],
        json!("Drafted"),
        "{drafted}"
    );
    assert_eq!(
        drafted["assessment"]["sections"]["risks"]["source"],
        json!("Drafted"),
        "{drafted}"
    );
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    assert_privacy_flags(&calls[0], "AI Data Security Impact Assessment", false);

    // Edit 'risks' in a person's own words.
    let (status, edited) = platform
        .post_api(
            &member,
            &format!("/data-store/{health_store}/impact-assessment/edit"),
            json!({
                "part": "risks",
                "markdown": "Our privacy team reviewed the EHR risks and added encryption."
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(
        edited["assessment"]["sections"]["risks"]["source"],
        json!("Edited"),
        "{edited}"
    );
    assert_eq!(
        edited["assessment"]["sections"]["risks"]["markdown"],
        json!("Our privacy team reviewed the EHR risks and added encryption.")
    );

    // Re-draft asks only for unedited parts and keeps the person's edited 'risks' untouched!
    let (status, redrafted) = platform
        .post_api(
            &member,
            &format!("/data-store/{health_store}/impact-assessment/draft"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{redrafted}");
    assert_eq!(
        redrafted["assessment"]["sections"]["risks"]["source"],
        json!("Edited"),
        "{redrafted}"
    );
    assert_eq!(
        redrafted["assessment"]["sections"]["risks"]["markdown"],
        json!("Our privacy team reviewed the EHR risks and added encryption.")
    );
    let calls = model.calls();
    assert_eq!(calls.len(), 2);
    let sent_parts: Value = serde_json::from_str(&calls[1].messages[1].content)?;
    let asked_keys: Vec<&str> = sent_parts["parts"]
        .as_array()
        .ok_or("parts array")?
        .iter()
        .filter_map(|p| p["part"].as_str())
        .collect();
    assert!(
        !asked_keys.contains(&"risks"),
        "edited part must not be asked again: {asked_keys:?}"
    );

    let feeds = platform
        .read(&format!(
            r#"SELECT "dataStoreFeedEventType" FROM "DataStoreFeed" WHERE "dataStoreId" = '{health_store}'"#
        ))
        .await?;
    assert!(feeds.len() >= 2, "expected timeline items for draft + edit");
    Ok(())
}

#[tokio::test]
async fn audit_evidence_read_draft_edit_and_redraft_preserves_edited_paragraphs() -> TestResult {
    // Draft answers covering all GDPR requirements (using fact id E1 which every requirement has).
    let model = ScriptedModel::with_answers(&[(
        "AI Data Security Audit Evidence",
        json!({
            "paragraphs": [
                { "requirement": "Art. 5(1)(e)", "text": "Retention checks cover the stores in scope with 0 open issues in 90 days.", "facts": ["E1"] },
                { "requirement": "Art. 30", "text": "OneUptime Data Security keeps a record of processing for every store in scope.", "facts": ["E1"] },
                { "requirement": "Art. 32", "text": "Security checks cover the stores in scope over the 90 day period.", "facts": ["E1"] },
                { "requirement": "Art. 44", "text": "Residency checks cover the stores in scope over the 90 day period.", "facts": ["E1"] }
            ]
        }),
    )]);
    let Some(platform) = Platform::start_asking(Arc::clone(&model) as Arc<dyn ProjectLlm>).await?
    else {
        return Ok(());
    };
    platform
        .run(&[r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#])
        .await?;
    let admin = platform.member("ProjectAdmin").await?;

    // Invalid framework is refused with exact sentence.
    let (status, bad_fw) = platform
        .post_api(
            &admin,
            "/data-security/audit-evidence",
            json!({ "framework": "UNKNOWN" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_fw}");

    // Read GDPR evidence.
    let (status, read_res) = platform
        .post_api(
            &admin,
            "/data-security/audit-evidence",
            json!({ "framework": "GDPR", "periodInDays": 90 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{read_res}");
    assert_eq!(read_res["framework"], json!("GDPR"));
    assert_eq!(read_res["periodInDays"], json!(90));

    let req_codes: Vec<String> = read_res["requirements"]
        .as_array()
        .ok_or("requirements array")?
        .iter()
        .filter_map(|r| r["requirement"].as_str().map(str::to_string))
        .collect();
    assert!(!req_codes.is_empty());

    // Draft writes paragraphs into DataSecuritySetting.auditEvidence.
    let (status, drafted) = platform
        .post_api(
            &admin,
            "/data-security/audit-evidence/draft",
            json!({ "framework": "GDPR", "periodInDays": 90 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{drafted}");
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    assert_privacy_flags(&calls[0], "AI Data Security Audit Evidence", false);

    // Edit every requirement in a person's own words.
    for code in &req_codes {
        let (status, edited) = platform
            .post_api(
                &admin,
                "/data-security/audit-evidence/edit",
                json!({
                    "framework": "GDPR",
                    "periodInDays": 90,
                    "requirement": code,
                    "text": format!("Auditor note written by privacy lead for {code}.")
                }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{edited}");
    }

    // Now every paragraph is Edited, so /draft refuses with EVIDENCE_NOTHING_TO_DRAFT_MESSAGE and
    // makes no LLM call!
    let (status, refused_draft) = platform
        .post_api(
            &admin,
            "/data-security/audit-evidence/draft",
            json!({ "framework": "GDPR", "periodInDays": 90 }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused_draft}");
    assert_eq!(refused_draft, refused(EVIDENCE_NOTHING_TO_DRAFT_MESSAGE));
    assert_eq!(model.calls().len(), 1);
    Ok(())
}

/// What the evidence's Art. 32 says.
fn paragraph_of(evidence: &Value) -> Option<&str> {
    evidence["requirements"]
        .as_array()?
        .iter()
        .find(|requirement| requirement["requirement"] == "Art. 32")?["paragraph"]["text"]
        .as_str()
}

#[tokio::test]
async fn evidence_paragraphs_are_for_who_may_read_every_store_they_are_about() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    // Both stores hold email addresses, so GDPR is about both. Each carries Company, and one
    // carries Shop as well.
    let (company, shop) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let (orders, payroll) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{company}', 1, '{{project}}', 'Company', 'company', '#000000'),
                          ('{shop}', 1, '{{project}}', 'Shop', 'shop', '#000000')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                       "dataTypeIds", "contentScannedAt")
                   VALUES ('{orders}', 1, '{{project}}', 'orders-db', 'a', 'PostgreSQL',
                           '["email-address"]', now()),
                          ('{payroll}', 1, '{{project}}', 'payroll-db', 'b', 'PostgreSQL',
                           '["email-address"]', now())"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                   VALUES ('{orders}', '{company}'), ('{payroll}', '{company}'),
                          ('{orders}', '{shop}')"#
            ),
        ])
        .await?;
    let admin = platform.member("ProjectAdmin").await?;
    let (of_the_company, _) = platform
        .member_with(&[("SecurityAdmin", &[company.clone()][..])])
        .await?;
    let (of_the_shop, _) = platform
        .member_with(&[("SecurityAdmin", &[shop.clone()][..])])
        .await?;

    let read = json!({ "framework": "GDPR", "periodInDays": 90 });
    let edit = |text: &str| json!({ "framework": "GDPR", "periodInDays": 90, "requirement": "Art. 32", "text": text });
    let written = "Both orders-db and payroll-db are encrypted.";
    let (status, answer) = platform
        .post_api(&admin, "/data-security/audit-evidence/edit", edit(written))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // Who reads both stores reads the paragraph and may change it, limited to a label or not.
    for caller in [&admin, &of_the_company] {
        let (status, evidence) = platform
            .post_api(caller, "/data-security/audit-evidence", read.clone())
            .await?;
        assert_eq!(status, StatusCode::OK, "{evidence}");
        assert_eq!(paragraph_of(&evidence), Some(written), "{evidence}");
        assert_eq!(evidence["canEdit"], true, "{evidence}");
    }

    // Who reads one of them gets the evidence of that one, and leaves the words to others.
    let (status, evidence) = platform
        .post_api(&of_the_shop, "/data-security/audit-evidence", read.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{evidence}");
    assert!(evidence["requirements"]
        .as_array()
        .is_some_and(|requirements| !requirements.is_empty()));
    assert_eq!(paragraph_of(&evidence), None, "{evidence}");
    assert_eq!(evidence["canEdit"], false, "{evidence}");
    assert!(!evidence.to_string().contains("payroll-db"), "{evidence}");
    let (status, refusal) = platform
        .post_api(
            &of_the_shop,
            "/data-security/audit-evidence/edit",
            edit("orders-db is encrypted."),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refusal}");
    assert_eq!(refusal, refused(EVIDENCE_CHANGE_REFUSED_MESSAGE));
    let (_, evidence) = platform
        .post_api(&admin, "/data-security/audit-evidence", read)
        .await?;
    assert_eq!(paragraph_of(&evidence), Some(written), "{evidence}");
    Ok(())
}

#[tokio::test]
async fn proposal_actions_approve_and_undo_for_scan_tuning_custom_type_confirm_and_telemetry_fix(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let admin = platform.member("ProjectAdmin").await?;
    let store_id = Uuid::new_v4();
    let finding_id = Uuid::new_v4();
    let custom_type_id = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                       "provider", "sensitivity", "isArchived")
                   VALUES ('{store_id}', 1, '{{project}}', 'orders-db', 'pg:orders-db',
                       'PostgreSQL', 'aws', 'Confidential', false)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                       "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                       "location", "locationKind", "confidence", "matchCount", "isConfirmed",
                       "isSuppressed")
                   VALUES ('{finding_id}', 1, '{{project}}', '{store_id}',
                       'email-address:public.orders.email', 'email-address',
                       'Email address', 'Contact and identity', 'Confidential',
                       'public.orders.email', 'Column', 'Low', 10, false, false)"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityCustomDataType" ("_id", "version", "projectId", "name",
                       "category", "sensitivity", "pattern", "isEnabled")
                   VALUES ('{custom_type_id}', 1, '{{project}}', 'Employee Badge',
                       'Contact and identity', 'Confidential', '\bEMP-\d{{6}}\b', true)"#
            ),
        ])
        .await?;

    let make_proposal = |kind: &str, plan: Value, status: &str, result: Option<Value>| {
        let id = Uuid::new_v4();
        let res_sql = result.map_or_else(
            || "NULL".to_string(),
            |v| format!("'{}'::jsonb", v.to_string().replace('\'', "''")),
        );
        let sql = format!(
            r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "kind", "work",
                   "safety", "status", "title", "plan", "planKey", "planFingerprint", "riskScore",
                   "autonomy", "dataStoreId", "result")
               VALUES ('{id}', 1, '{{project}}', '{kind}', 'Judge', 'ChangesWhatScansLookFor',
                   '{status}', 'Test {kind}', '{}'::jsonb, 'key:{id}', '0000000000000000',
                   0, 'Suggest', '{store_id}', {res_sql})"#,
            plan.to_string().replace('\'', "''")
        );
        (id, sql)
    };

    // 1. TurnOffDataType approve + undo
    let (turn_off_id, sql) = make_proposal(
        "TurnOffDataType",
        json!({
            "dataTypeId": "ip-address",
            "dataTypeName": "IP address",
            "dismissedFindings": 4,
            "dismissedStores": 2,
            "dismissedShare": 0.9
        }),
        "Proposed",
        None,
    );
    platform.run(&[&sql]).await?;
    let (status, ans) = platform
        .post_api(
            &admin,
            &format!("/data-security-ai-proposal/{turn_off_id}/approve"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    let setting = platform
        .read(r#"SELECT "disabledDataTypeIds" FROM "DataSecuritySetting" WHERE "projectId" = '{project}'"#)
        .await?;
    assert_eq!(setting[0]["disabledDataTypeIds"], json!(["ip-address"]));

    let (status, ans) = platform
        .post_api(
            &admin,
            &format!("/data-security-ai-proposal/{turn_off_id}/undo"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    let setting = platform
        .read(r#"SELECT "disabledDataTypeIds" FROM "DataSecuritySetting" WHERE "projectId" = '{project}'"#)
        .await?;
    assert_eq!(setting[0]["disabledDataTypeIds"], json!([]));

    // 2. AddScanExclusion approve + undo
    let (excl_id, sql) = make_proposal(
        "AddScanExclusion",
        json!({
            "dataStoreId": store_id.to_string(),
            "dataStoreName": "orders-db",
            "exclusion": "public.audit_log",
            "dismissedFindings": 3
        }),
        "Proposed",
        None,
    );
    platform.run(&[&sql]).await?;
    let (status, ans) = platform
        .post_api(
            &admin,
            &format!("/data-security-ai-proposal/{excl_id}/approve"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    let store_row = platform
        .read(&format!(
            r#"SELECT "scanExclusions" FROM "DataStore" WHERE "_id" = '{store_id}'"#
        ))
        .await?;
    assert_eq!(store_row[0]["scanExclusions"], json!(["public.audit_log"]));

    let (status, ans) = platform
        .post_api(
            &admin,
            &format!("/data-security-ai-proposal/{excl_id}/undo"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    let store_row = platform
        .read(&format!(
            r#"SELECT "scanExclusions" FROM "DataStore" WHERE "_id" = '{store_id}'"#
        ))
        .await?;
    assert_eq!(store_row[0]["scanExclusions"], json!([]));

    // 3. ConfirmFindings approve + undo
    let (confirm_id, sql) = make_proposal(
        "ConfirmFindings",
        json!({
            "dataStoreId": store_id.to_string(),
            "storeName": "orders-db",
            "findings": [{
                "findingId": finding_id.to_string(),
                "dataTypeId": "email-address",
                "dataTypeName": "Email address",
                "location": "public.orders.email",
                "reason": "Column name says email."
            }]
        }),
        "Proposed",
        None,
    );
    platform.run(&[&sql]).await?;
    let (status, ans) = platform
        .post_api(
            &admin,
            &format!("/data-security-ai-proposal/{confirm_id}/approve"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    let finding = platform
        .read(&format!(
            r#"SELECT "isConfirmed", "confidence" FROM "DataStoreFinding" WHERE "_id" = '{finding_id}'"#
        ))
        .await?;
    assert_eq!(finding[0]["isConfirmed"], json!(true));
    assert_eq!(finding[0]["confidence"], json!("High"));

    let (status, ans) = platform
        .post_api(
            &admin,
            &format!("/data-security-ai-proposal/{confirm_id}/undo"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    let finding = platform
        .read(&format!(
            r#"SELECT "isConfirmed", "confidence" FROM "DataStoreFinding" WHERE "_id" = '{finding_id}'"#
        ))
        .await?;
    assert_eq!(finding[0]["isConfirmed"], json!(false));
    assert_eq!(finding[0]["confidence"], json!("Low"));

    // 4. AddDataType refuses without customDataTypeId (wrapping apply error as Node does),
    //    succeeds when approved with { customDataTypeId }, and undo deletes the type.
    let (add_type_missing_id, sql) = make_proposal("AddDataType", json!({}), "Proposed", None);
    platform.run(&[&sql]).await?;
    let (status, ans) = platform
        .post_api(
            &admin,
            &format!("/data-security-ai-proposal/{add_type_missing_id}/approve"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{ans}");
    assert_eq!(
        ans,
        refused(&format!(
            "The change could not be made, and nothing changed. {ADD_DATA_TYPE_FROM_FORM_MESSAGE}"
        ))
    );

    let (add_type_id, sql) = make_proposal("AddDataType", json!({}), "Proposed", None);
    platform.run(&[&sql]).await?;
    let (status, ans) = platform
        .post_api(
            &admin,
            &format!("/data-security-ai-proposal/{add_type_id}/approve"),
            json!({ "changes": { "customDataTypeId": custom_type_id.to_string() } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");

    let (status, ans) = platform
        .post_api(
            &admin,
            &format!("/data-security-ai-proposal/{add_type_id}/undo"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    let remaining_types = platform
        .read(&format!(
            r#"SELECT "_id" FROM "DataSecurityCustomDataType"
               WHERE "_id" = '{custom_type_id}' AND "deletedAt" IS NULL"#
        ))
        .await?;
    assert!(remaining_types.is_empty());

    // 5. FixTelemetryLeaksInCode undo is always refused (PR must be closed on code host).
    let (telem_fix_id, sql) = make_proposal(
        "FixTelemetryLeaksInCode",
        json!({ "serviceId": Uuid::new_v4().to_string() }),
        "Applied",
        Some(json!({ "aiRunId": Uuid::new_v4().to_string() })),
    );
    platform.run(&[&sql]).await?;
    let (status, ans) = platform
        .post_api(
            &admin,
            &format!("/data-security-ai-proposal/{telem_fix_id}/undo"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{ans}");
    assert_eq!(ans, refused(TELEMETRY_FIX_UNDO_REFUSED_MESSAGE));
    Ok(())
}

/// GitLab, whose repositories each hold one file: the code of the bucket `patient-files`.
#[derive(Debug)]
struct GitLab;

#[async_trait]
impl CodeHostTransport for GitLab {
    async fn send(
        &self,
        _request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let tree = json!([{ "path": "stores/patient-files.tf", "type": "blob" }]);
        let headers = BTreeMap::new();
        Ok(CodeHostHttpResponse::new(200, tree.to_string(), headers))
    }
}

/// A project with a connected repository, and a bucket of patients' files with `tags`.
async fn a_bucket_of_patients(
    model: &Arc<ScriptedModel>,
    tags: &str,
) -> TestResult<Option<(Platform, Uuid)>> {
    let llm = Arc::clone(model) as Arc<dyn ProjectLlm>;
    let Some(platform) =
        Platform::start_full(None, Some(llm), Some(Arc::new(GitLab)), None).await?
    else {
        return Ok(None);
    };
    insert_gitlab_repo(&platform, "https://gitlab.example.com", "infra", "101").await?;
    let store = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "family", "cloudTags", "dataCategories")
               VALUES ('{store}', 1, '{{project}}', 'patient-files', 's3:patient-files',
                   'AWS S3 Bucket', 'aws', 'Object storage', '{tags}', '["Health"]')"#
        )])
        .await?;
    Ok(Some((platform, store)))
}

/// The fact of the code that declares the bucket, as it is kept and shown.
fn the_code() -> Value {
    json!({
        "id": "F3",
        "key": "store:code",
        "kind": "DeclaredCode",
        "repository": "acme/infra",
        "paths": ["stores/patient-files.tf"],
        "codeKind": "Terraform"
    })
}

#[tokio::test]
async fn a_stores_paperwork_names_the_code_that_declares_it() -> TestResult {
    let text = "Holds the files that patients send before a visit.";
    for (tags, code) in [
        (r#"{"terraform": "true"}"#, vec![the_code()]),
        (r#"{"team": "care"}"#, Vec::new()),
    ] {
        let model = ScriptedModel::with_answers(&[
            (
                "AI Data Security Record Draft Request",
                json!({ "purpose": { "text": text, "facts": ["F1"] } }),
            ),
            (
                "AI Data Security Impact Assessment",
                json!({ "processing": { "markdown": text, "facts": ["F1"] } }),
            ),
        ]);
        let Some((platform, store)) = a_bucket_of_patients(&model, tags).await? else {
            return Ok(());
        };
        let member = platform.member("SecurityMember").await?;
        for (path, facts) in [
            ("draft-record", "/row/facts"),
            ("impact-assessment", "/facts"),
            ("impact-assessment/draft", "/facts"),
        ] {
            let path = format!("/data-store/{store}/{path}");
            let (status, answer) = platform.post_api(&member, &path, json!({})).await?;
            assert_eq!(status, StatusCode::OK, "{path}: {answer}");
            let facts = answer.pointer(facts).and_then(Value::as_array);
            let mut named = facts.cloned().ok_or("an answer without its facts")?;
            named.retain(|fact| fact["key"] == "store:code");
            for fact in &mut named {
                // Its number in the list, which another fact before it changes.
                fact["id"] = json!("F3");
            }
            assert_eq!(named, code, "{path} with {tags}");
        }
        assert_eq!(model.calls().len(), 2);
    }
    Ok(())
}

#[tokio::test]
async fn a_field_confirmed_on_the_code_that_declares_a_store_stands() -> TestResult {
    let model = ScriptedModel::with_answers(&[]);
    let tags = r#"{"terraform": "true"}"#;
    let Some((platform, store)) = a_bucket_of_patients(&model, tags).await? else {
        return Ok(());
    };
    // As Node kept it, with its hashes of the value and of the fact.
    let kept = json!({
        "version": 1,
        "facts": [the_code()],
        "fields": { "retention": { "confirmed": {
            "valueHash": "8519b359f23d7163af5cca29a6cfd445e0544d20e6a528404c2201dc6725186b",
            "factKeys": ["store:code"],
            "factsHash": "5bc0862958541ed1c3f17532a0c4fb40710b55978f073a83ff0e304e96cf46db",
            "facts": [the_code()],
            "confirmedAt": "2026-10-01T08:00:00.000Z"
        } } }
    });
    platform
        .run(&[&format!(
            r#"UPDATE "DataStore" SET "purpose" = 'The files of patients.',
                   "retention" = 'Kept for ten years, as the code of its bucket says.',
                   "legalBasis" = 'Legal obligation', "dataSubjects" = '["Patients"]',
                   "recordDrafts" = '{kept}'
               WHERE "_id" = '{store}'"#
        )])
        .await?;
    let member = platform.member("SecurityMember").await?;
    let path = format!("/data-store/{store}/draft-record");
    let (status, answer) = platform.post_api(&member, &path, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["nothingDraftedBecause"], "nothing-to-draft");
    let fields = answer["row"]["fields"].as_array().ok_or("no fields")?;
    assert!(fields.iter().any(|field| field["status"] == "Confirmed"));
    assert!(model.calls().is_empty());
    Ok(())
}

/// What `POST /api{path}` answers `caller`, answered 200.
async fn press(platform: &Platform, caller: &Caller, path: &str, body: Value) -> TestResult<Value> {
    let (status, answer) = platform.post_api(caller, path, body).await?;
    if status == StatusCode::OK {
        Ok(answer)
    } else {
        Err(format!("{path} answered {status}: {answer}").into())
    }
}

/// A statement that writes these columns of a record of `table` again, as they are stored now.
async fn written_again(
    platform: &Platform,
    (table, id, columns): (&str, &str, &[&str]),
) -> TestResult<String> {
    let read: Vec<String> = columns
        .iter()
        .map(|column| format!(r#"quote_nullable("{column}") AS "{column}""#))
        .collect();
    let stored = platform
        .read(&format!(
            r#"SELECT {} FROM "{table}" WHERE "_id" = '{id}'"#,
            read.join(", ")
        ))
        .await?;
    let written: Vec<String> = columns
        .iter()
        .map(|column| {
            let value = stored[0][*column].as_str().unwrap_or("NULL");
            format!(r#""{column}" = {value}"#)
        })
        .collect();
    Ok(format!(
        r#"UPDATE "{table}" SET {} WHERE "_id" = '{id}'"#,
        written.join(", ")
    ))
}

/// Has a person press `path`, which writes `record`, and has what they wrote seen only as the
/// model's next draft is being saved.
async fn press_as_a_draft_is_saved(
    (platform, model, caller): (&Platform, &ScriptedModel, &Caller),
    record: (&str, &str, &[&str]),
    path: &str,
    body: Value,
) -> TestResult {
    let before = written_again(platform, record).await?;
    press(platform, caller, path, body).await?;
    let after = written_again(platform, record).await?;
    platform.run(&[&before]).await?;
    *model.as_it_is_saved.lock() = Some((platform.pool.clone(), after));
    Ok(())
}

/// What a person writes in the very moment OneUptime AI's draft of the same document is saved
/// stays: the draft is put beside it.
#[tokio::test]
async fn a_draft_takes_back_nothing_a_person_wrote_as_it_was_being_saved() -> TestResult {
    let model = ScriptedModel::with_answers(&[
        (
            "AI Data Security Impact Assessment",
            json!({
                "processing": { "markdown": "Stores patient health records in PostgreSQL.", "facts": ["F1"] },
                "risks": { "markdown": "Unauthorised access to health records poses high risk to patients.", "facts": ["F1"] },
            }),
        ),
        (
            "AI Data Security Record Draft Request",
            json!({
                "purpose": { "text": "Holds the health records of the patients.", "facts": ["F1"] },
                "legalBasis": {
                    "value": "Contract",
                    "reason": "The records are needed to treat the patients.",
                    "facts": ["F1"]
                },
            }),
        ),
    ]);
    let Some(platform) = Platform::start_asking(Arc::clone(&model) as Arc<dyn ProjectLlm>).await?
    else {
        return Ok(());
    };
    let store = Uuid::new_v4().to_string();
    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#,
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                       "provider", "family", "environment", "region", "sensitivity", "dataTypeIds",
                       "dataCategories", "isArchived")
                   VALUES ('{store}', 1, '{{project}}', 'patient-ehr', 'pg:patient-ehr',
                       'PostgreSQL', 'aws', 'Database', 'Production', 'eu-west-1', 'Restricted',
                       '["health-record-id"]'::jsonb, '["Health"]'::jsonb, false)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                       "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                       "location", "locationKind", "confidence", "matchCount", "isConfirmed",
                       "isSuppressed")
                   VALUES (gen_random_uuid(), 1, '{{project}}', '{store}',
                       'health-record-id:public.patients.mrn', 'health-record-id',
                       'Health record ID', 'Health', 'Restricted',
                       'public.patients.mrn', 'Column', 'High', 250, true, false)"#
            ),
        ])
        .await?;
    let member = platform.member("SecurityMember").await?;
    let on_store = |path: &str| format!("/data-store/{store}/{path}");
    let words = "Our privacy team reviewed this and added encryption.";

    // A part of the store's impact assessment. Its timeline says what the draft left alone.
    press_as_a_draft_is_saved(
        (&platform, &model, &member),
        ("DataStore", &store, &["impactAssessment"]),
        &on_store("impact-assessment/edit"),
        json!({ "part": "risks", "markdown": words }),
    )
    .await?;
    let path = on_store("impact-assessment/draft");
    let drafted = press(&platform, &member, &path, json!({})).await?;
    let sections = &drafted["assessment"]["sections"];
    assert_eq!(sections["processing"]["source"], "Drafted", "{drafted}");
    assert_eq!(sections["risks"]["source"], "Edited", "{drafted}");
    assert_eq!(sections["risks"]["markdown"], words, "{drafted}");
    let said = platform
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown" AS said FROM "DataStoreFeed"
                WHERE "dataStoreId" = '{store}' AND "dataStoreFeedEventType" = 'AiProposed'"#
        ))
        .await?;
    assert_eq!(
        said,
        [
            json!({ "said": "OneUptime AI drafted this store's data protection impact assessment, for you to review and edit: **The Processing and Its Purposes**. Your team edited this in the meantime, so it stays as you wrote it: **Risks to the People It Is About**." })
        ]
    );

    // A draft of its record of processing, confirmed.
    let path = on_store("draft-record");
    press(&platform, &member, &path, json!({})).await?;
    let purpose = format!(
        r#"SELECT "purpose", "recordDrafts"->'fields'->'purpose' AS "drafts"
             FROM "DataStore" WHERE "_id" = '{store}'"#
    );
    let shown = platform.read(&purpose).await?[0]["drafts"]["draft"]["draftedAt"].clone();
    press_as_a_draft_is_saved(
        (&platform, &model, &member),
        ("DataStore", &store, &["purpose", "recordDrafts"]),
        &on_store("record-field"),
        json!({ "field": "purpose", "action": "Confirm", "shownDraftedAt": shown }),
    )
    .await?;
    let drafted = press(&platform, &member, &path, json!({ "force": true })).await?;
    assert_eq!(drafted["draftedFields"], json!(["legalBasis"]), "{drafted}");
    let kept = platform.read(&purpose).await?;
    assert_eq!(
        kept[0]["purpose"],
        "Holds the health records of the patients."
    );
    assert!(kept[0]["drafts"]["confirmed"].is_object(), "{kept:?}");

    // A paragraph of the project's audit evidence.
    let admin = platform.member("ProjectAdmin").await?;
    let gdpr = json!({ "framework": "GDPR", "periodInDays": 90 });
    let path = "/data-security/audit-evidence/draft";
    let drafted = press(&platform, &admin, path, gdpr.clone()).await?;
    let setting = platform
        .read(r#"SELECT "_id" FROM "DataSecuritySetting" WHERE "projectId" = '{project}'"#)
        .await?;
    let setting = setting[0]["_id"].as_str().ok_or("no setting")?;
    press_as_a_draft_is_saved(
        (&platform, &model, &admin),
        ("DataSecuritySetting", setting, &["auditEvidence"]),
        "/data-security/audit-evidence/edit",
        json!({
            "framework": "GDPR",
            "periodInDays": 90,
            "requirement": drafted["requirements"][0]["requirement"],
            "text": words,
        }),
    )
    .await?;
    press(&platform, &admin, path, gdpr).await?;
    let kept = platform
        .read(&format!(
            r#"SELECT "auditEvidence"::text LIKE '%{words}%' AS "isKept"
                 FROM "DataSecuritySetting" WHERE "_id" = '{setting}'"#
        ))
        .await?;
    assert_eq!(kept, [json!({ "isKept": true })]);
    Ok(())
}
