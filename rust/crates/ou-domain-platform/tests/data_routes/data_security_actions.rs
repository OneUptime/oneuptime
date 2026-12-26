//! `POST /api/data-security-actions/run` against real PostgreSQL: all ten Ask AI Data Security
//! actions, their gates (validation, read-only connections, API key refusal on mutations, missing
//! permissions, team blocks, server product switches, schema argument filtering), always-ask
//! refusals with exact Dashboard page URLs and zero DB mutations, and real persisted effects for
//! `query_data_security_proposals`, `draft_data_security_rule`, `change_data_security_issue`,
//! `judge_data_security_finding`, `scrub_data_security_finding`, and
//! `fix_data_security_issue_with_ai`.

use crate::common::{api_key_headers, TestResult};
use crate::support::{Caller, Platform};
use async_trait::async_trait;
use axum::http::StatusCode;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_db_pg::server_products::{ProductKey, ServerProductOffReason};
use ou_db_pg::DbError;
use ou_domain_platform::data_security::actions::words::ASKS_IN_EVERY_MODE_REFUSAL_PREFIX;
use ou_domain_platform::data_security::actions::{
    api_key_refusal, NO_ACTION_NAMED, READ_ONLY_DATA_SECURITY_CONNECTION_REFUSAL,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// Test LLM returning canned responses in order and recording every prompt sent.
#[derive(Debug, Default)]
struct ScriptedModel {
    answers: Mutex<Vec<String>>,
    asked: Mutex<Vec<AiLogRequest>>,
}

impl ScriptedModel {
    fn answering(answers: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.iter().map(|s| (*s).to_string()).collect()),
            asked: Mutex::new(Vec::new()),
        })
    }

    fn asked_count(&self) -> usize {
        self.asked.lock().len()
    }
}

#[async_trait]
impl ProjectLlm for ScriptedModel {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        self.asked.lock().push(request);
        let content = {
            let mut answers = self.answers.lock();
            if answers.is_empty() {
                String::new()
            } else {
                answers.remove(0)
            }
        };
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(project_id, LlmLogStatus::Success),
        })
    }
}

async fn run_action(
    platform: &Platform,
    caller: &Caller,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    platform
        .post_api(caller, "/data-security-actions/run", body)
        .await
}

async fn insert_store(
    platform: &Platform,
    name: &str,
    kind: &str,
    provider: &str,
    region: &str,
    service_id: Option<Uuid>,
    cloud_connection_id: Option<Uuid>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let svc_sql = service_id.map_or_else(|| "NULL".to_string(), |s| format!("'{s}'"));
    let conn_sql = cloud_connection_id.map_or_else(|| "NULL".to_string(), |c| format!("'{c}'"));
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "region", "sensitivity", "serviceId", "cloudConnectionId", "isArchived")
               VALUES ('{id}', 1, '{{project}}', '{name}', 'test:{id}', '{kind}',
                   '{provider}', '{region}', 'Restricted', {svc_sql}, {conn_sql}, false)"#
        )])
        .await?;
    Ok(id)
}

async fn insert_issue(
    platform: &Platform,
    store_id: Uuid,
    check_id: &str,
    title: &str,
    status: &str,
    severity: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "status", "severity")
               VALUES ('{id}', 1, '{{project}}', '{store_id}',
                   'key:{id}', '{check_id}', '{title}', '{status}', '{severity}')"#
        )])
        .await?;
    Ok(id)
}

#[tokio::test]
async fn request_validation_auth_gates_team_blocks_and_product_switches() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember,ProjectMember").await?;
    let viewer = platform.member("SecurityViewer,ProjectMember").await?;
    let blocked = platform
        .member_with_blocked("SecurityMember", "EditDataSecurityIssue")
        .await?;
    let ro_mcp = platform.read_only_mcp_member("SecurityMember").await?;
    let key = api_key_headers(platform.project);

    // 1. Missing action, unknown action, and non-object arguments -> 400.
    let (status, body) = run_action(&platform, &member, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!(NO_ACTION_NAMED));

    let (status, body) = run_action(
        &platform,
        &member,
        json!({ "action": "nonexistent_action" }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"]
        .as_str()
        .is_some_and(|e| e.contains("Unknown Data Security action")));

    let (status, body) = run_action(
        &platform,
        &member,
        json!({ "action": "query_data_security_proposals", "arguments": [1, 2] }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"]
        .as_str()
        .is_some_and(|e| e.contains("must be a JSON object")));

    // 2. Read-only MCP connection refused on mutations, allowed on reads.
    let (status, body) = run_action(
        &platform,
        &ro_mcp,
        json!({ "action": "set_data_store_owners", "arguments": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"],
        json!(READ_ONLY_DATA_SECURITY_CONNECTION_REFUSAL)
    );

    let (status, _) = run_action(
        &platform,
        &ro_mcp,
        json!({ "action": "query_data_security_proposals", "arguments": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    // 3. Project API key refused on mutations, allowed on reads.
    let (status, body) = run_action(
        &platform,
        &key,
        json!({ "action": "change_data_security_issue", "arguments": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"],
        json!(api_key_refusal("change_data_security_issue"))
    );

    let (status, _) = run_action(
        &platform,
        &key,
        json!({ "action": "query_data_security_proposals", "arguments": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    // 4. Missing permission (SecurityViewer cannot edit issues) -> 403.
    let (status, body) = run_action(
        &platform,
        &viewer,
        json!({ "action": "change_data_security_issue", "arguments": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["error"]
        .as_str()
        .is_some_and(|e| e.contains("does not have permission to use change_data_security_issue")));

    // 5. Team block refuses even when another role grants the permission -> 403.
    let (status, body) = run_action(
        &platform,
        &blocked,
        json!({ "action": "change_data_security_issue", "arguments": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["error"]
        .as_str()
        .is_some_and(|e| e.contains("a team they belong to blocks")));

    // 6. Server product switches: Code off blocks ONLY fix_data_security_issue_with_ai;
    //    DataSecurity off blocks every action.
    platform
        .state
        .set_product_off(ProductKey::Code, ServerProductOffReason::SwitchedOff);
    let (status, _) = run_action(
        &platform,
        &member,
        json!({ "action": "fix_data_security_issue_with_ai", "arguments": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = run_action(
        &platform,
        &member,
        json!({ "action": "query_data_security_proposals", "arguments": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    platform.state.clear_disabled_products();
    platform.state.set_product_off(
        ProductKey::DataSecurity,
        ServerProductOffReason::SwitchedOff,
    );
    let (status, _) = run_action(
        &platform,
        &member,
        json!({ "action": "query_data_security_proposals", "arguments": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    platform.state.clear_disabled_products();
    Ok(())
}

#[tokio::test]
async fn query_data_security_proposals_lists_waiting_and_data_types() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let viewer = platform.member("SecurityViewer,ProjectMember").await?;
    let store_id = insert_store(
        &platform,
        "billing-bucket",
        "AWS S3 Bucket",
        "aws",
        "us-east-1",
        None,
        None,
    )
    .await?;
    let issue_a = insert_issue(
        &platform,
        store_id,
        "public-read",
        "Public read",
        "Open",
        "Critical",
    )
    .await?;
    let issue_b = insert_issue(&platform, store_id, "no-owner", "No owner", "Open", "High").await?;

    let high_prop = Uuid::new_v4();
    let low_prop = Uuid::new_v4();
    let dt_prop = Uuid::new_v4();
    let proving_dt = Uuid::new_v4();
    let approved_prop = Uuid::new_v4();

    let dt_plan = json!({
        "groupKey": "loyalty-card-number",
        "draft": {
            "name": "Loyalty card number",
            "pattern": "LOY-[0-9]{8}",
            "validator": "None",
            "category": "Financial",
            "sensitivity": "Confidential"
        },
        "fields": [{
            "dataStoreId": store_id.to_string(),
            "storeName": "billing-bucket",
            "location": "orders.loyalty_no"
        }],
        "fieldCount": 1,
        "storeCount": 1,
        "proof": {
            "variant": "AsDrafted",
            "fieldsCounted": 1,
            "groupValues": 20,
            "groupMatched": 18,
            "elsewhereValues": 100,
            "elsewhereMatched": 0,
            "fields": [{
                "dataStoreId": store_id.to_string(),
                "storeName": "billing-bucket",
                "location": "orders.loyalty_no"
            }],
            "samples": ["SECRET-SHOULD-NEVER-APPEAR"]
        }
    });

    platform
        .run(&[&format!(
            r#"INSERT INTO "DataSecurityAiProposal"
                   ("_id", "version", "projectId", "kind", "work", "safety", "status", "title",
                    "plan", "planKey", "planFingerprint", "riskScore", "autonomy",
                    "dataStoreId", "dataSecurityIssueId")
               VALUES
                   ('{high_prop}', 1, '{{project}}', 'SetStoreOwners', 'Judge', 'ChangesWhoIsTold',
                    'Proposed', 'Assign Payments to billing-bucket', '{{}}'::jsonb, 'k1', 'fp1', 85,
                    'Suggest', '{store_id}', '{issue_a}'),
                   ('{low_prop}', 1, '{{project}}', 'ScrubFinding', 'Judge', 'ChangesTelemetry',
                    'Proposed', 'Scrub email in logs', '{{}}'::jsonb, 'k2', 'fp2', 40,
                    'Suggest', '{store_id}', '{issue_b}'),
                   ('{dt_prop}', 1, '{{project}}', 'AddDataType', 'Judge', 'ChangesWhatIsFound',
                    'Proposed', 'Add Loyalty card number', '{}'::jsonb, 'k3', 'fp3', 95,
                    'Suggest', '{store_id}', NULL),
                   ('{proving_dt}', 1, '{{project}}', 'AddDataType', 'Judge', 'ChangesWhatIsFound',
                    'Proving', 'Add Member badge', '{{}}'::jsonb, 'k4', 'fp4', 10,
                    'Suggest', '{store_id}', NULL),
                   ('{approved_prop}', 1, '{{project}}', 'SetStoreOwners', 'Judge', 'ChangesWhoIsTold',
                    'Approved', 'Already approved', '{{}}'::jsonb, 'k5', 'fp5', 99,
                    'Suggest', '{store_id}', '{issue_a}')"#,
            dt_plan.to_string().replace('\'', "''"),
        )])
        .await?;

    // 1. Default (`waiting`): lists only non-AddDataType Proposed rows sorted by riskScore DESC.
    let (status, body) = run_action(
        &platform,
        &viewer,
        json!({ "action": "query_data_security_proposals", "arguments": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("title").is_none());
    assert_eq!(
        body["record"]["params"]["path"],
        json!("/dashboard/:projectId/data-security/ai")
    );
    let msg = body["message"].as_str().unwrap_or_default();
    let high_pos = msg
        .find(&high_prop.to_string())
        .ok_or("missing high_prop")?;
    let low_pos = msg.find(&low_prop.to_string()).ok_or("missing low_prop")?;
    assert!(
        high_pos < low_pos,
        "expected riskScore DESC ordering: {msg}"
    );
    assert!(!msg.contains(&dt_prop.to_string()));
    assert!(!msg.contains(&approved_prop.to_string()));

    // 2. Filter by `dataSecurityIssueId`.
    let (status, body) = run_action(
        &platform,
        &viewer,
        json!({
            "action": "query_data_security_proposals",
            "arguments": { "dataSecurityIssueId": issue_b.to_string() }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let msg = body["message"].as_str().unwrap_or_default();
    assert!(msg.contains(&low_prop.to_string()));
    assert!(!msg.contains(&high_prop.to_string()));

    // 3. `which: "data-types"`: lists AddDataType proposals with proof & counts Proving drafts,
    //    never leaking any sample value.
    let (status, body) = run_action(
        &platform,
        &viewer,
        json!({
            "action": "query_data_security_proposals",
            "arguments": { "which": "data-types" }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["record"]["params"]["path"],
        json!("/dashboard/:projectId/data-security/settings/data-types")
    );
    let msg = body["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains("Loyalty card number"),
        "missing data type: {msg}"
    );
    assert!(msg.contains("orders.loyalty_no"), "missing location: {msg}");
    assert!(
        msg.contains("1 more data type draft(s) are still being checked"),
        "missing proving count: {msg}"
    );
    assert!(
        !msg.contains("SECRET-SHOULD-NEVER-APPEAR"),
        "must never leak sample values: {msg}"
    );
    Ok(())
}

#[tokio::test]
async fn draft_data_security_rule_retries_invalid_json_and_previews_stores() -> TestResult {
    let valid_residency = json!({
        "rule": {
            "kind": "residency",
            "name": "EU personal data in EU",
            "description": "Keep EU personal data in EU regions.",
            "dataCategories": ["Contact and identity"],
            "subjectCountries": ["FR", "DE"],
            "allowedRegions": ["eu-west-1"]
        },
        "reason": "Drafted a residency rule."
    })
    .to_string();
    let valid_owner = json!({
        "rule": {
            "kind": "owner",
            "name": "Payments owns payments stores",
            "description": "Assign Payments team.",
            "nameRegexPattern": "^payments-",
            "owners": ["Payments", "Ghost Team"]
        },
        "reason": "Drafted an owner rule."
    })
    .to_string();
    let refused_none = json!({
        "rule": null,
        "reason": "The sentence does not describe a residency, owner, or label rule."
    })
    .to_string();

    let model = ScriptedModel::answering(&[
        "not json at all",
        &valid_residency,
        &valid_owner,
        &refused_none,
    ]);
    let Some(platform) = Platform::start_asking(model.clone()).await? else {
        return Ok(());
    };
    let viewer = platform.member("SecurityViewer,ProjectMember").await?;

    let eu_store = insert_store(
        &platform,
        "eu-customers",
        "AWS S3 Bucket",
        "aws",
        "eu-west-1",
        None,
        None,
    )
    .await?;
    let us_store = insert_store(
        &platform,
        "payments-us-ledger",
        "AWS S3 Bucket",
        "aws",
        "us-east-1",
        None,
        None,
    )
    .await?;
    let team_id = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"UPDATE "DataStore"
                   SET "dataCategories" = '["Contact and identity"]'::jsonb,
                       "subjectCountries" = '["FR"]'::jsonb
                   WHERE "_id" IN ('{eu_store}', '{us_store}')"#
            ),
            &format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{team_id}', 1, '{{project}}', 'Payments', 'payments-{team_id}')"#
            ),
        ])
        .await?;

    // 1. Residency rule: retries invalid JSON once, previews matched & breaking stores, saves nothing.
    let (status, body) = run_action(
        &platform,
        &viewer,
        json!({
            "action": "draft_data_security_rule",
            "arguments": { "sentence": "EU personal data must stay in Ireland" }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(model.asked_count(), 2);
    let msg = body["message"].as_str().unwrap_or_default();
    assert!(msg.contains("EU personal data in EU"), "msg={msg}");
    assert!(msg.contains("eu-customers"), "msg={msg}");
    assert!(msg.contains("payments-us-ledger"), "msg={msg}");
    let saved_rules = platform
        .read(r#"SELECT "_id" FROM "DataSecurityResidencyRule" WHERE "projectId" = '{project}'"#)
        .await?;
    assert!(saved_rules.is_empty(), "draft must never save a rule");

    // 2. Owner rule: matches `payments-us-ledger` by regex, resolves Payments, flags Ghost Team.
    let (status, body) = run_action(
        &platform,
        &viewer,
        json!({
            "action": "draft_data_security_rule",
            "arguments": { "sentence": "Payments owns stores starting with payments-" }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let msg = body["message"].as_str().unwrap_or_default();
    assert!(msg.contains("payments-us-ledger"), "msg={msg}");
    assert!(msg.contains("Ghost Team"), "msg={msg}");

    // 3. `rule: null` -> 400 with the model's reason.
    let (status, body) = run_action(
        &platform,
        &viewer,
        json!({
            "action": "draft_data_security_rule",
            "arguments": { "sentence": "Hello world" }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"]
        .as_str()
        .is_some_and(|e| e.contains("does not describe a residency, owner, or label rule")));
    Ok(())
}

#[tokio::test]
async fn always_ask_actions_refuse_with_page_url_and_write_nothing() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let owner = platform.member("ProjectOwner").await?;
    let team_id = Uuid::new_v4();
    let conn_enabled = Uuid::new_v4();
    let conn_disabled = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{team_id}', 1, '{{project}}', 'Security Ops', 'secops-{team_id}')"#
            ),
            &format!(
                r#"INSERT INTO "CloudConnection"
                       ("_id", "version", "projectId", "name", "provider", "isEnabled", "config", "secrets")
                   VALUES
                       ('{conn_enabled}', 1, '{{project}}', 'AWS Prod', 'AWS', true, '{{"dataSecurityResponse": "block"}}'::jsonb, '{{}}'),
                       ('{conn_disabled}', 1, '{{project}}', 'AWS ReadOnly', 'AWS', true, '{{}}'::jsonb, '{{}}')"#
            ),
        ])
        .await?;

    let store_id = insert_store(
        &platform,
        "public-assets",
        "AWS S3 Bucket",
        "aws",
        "us-east-1",
        None,
        Some(conn_enabled),
    )
    .await?;
    let readonly_store_id = insert_store(
        &platform,
        "readonly-assets",
        "AWS S3 Bucket",
        "aws",
        "us-east-1",
        None,
        Some(conn_disabled),
    )
    .await?;
    let issue_id = insert_issue(
        &platform,
        store_id,
        "public-read",
        "Bucket is publicly readable",
        "Open",
        "Critical",
    )
    .await?;

    // 1. `set_data_store_owners` -> 403 with store owners page URL, zero owner rows written.
    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "set_data_store_owners",
            "arguments": { "dataStoreId": store_id.to_string(), "add": ["Security Ops"] }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let err = body["error"].as_str().unwrap_or_default();
    assert!(
        err.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX),
        "err={err}"
    );
    assert!(
        err.contains(&format!(
            "/dashboard/{}/data-security/stores/{store_id}/owners",
            platform.project
        )),
        "err={err}"
    );
    assert!(platform
        .read(&format!(
            r#"SELECT "_id" FROM "DataStoreOwnerTeam" WHERE "dataStoreId" = '{store_id}'"#
        ))
        .await?
        .is_empty());

    // 2. `save_data_security_rule` -> 403 with residency rules page URL, zero rules written.
    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "save_data_security_rule",
            "arguments": {
                "kind": "residency",
                "name": "EU stays in EU",
                "dataCategories": ["Contact and identity"],
                "subjectCountries": ["FR"],
                "allowedRegions": ["eu-west-1"]
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let err = body["error"].as_str().unwrap_or_default();
    assert!(
        err.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX),
        "err={err}"
    );
    assert!(
        err.contains(&format!(
            "/dashboard/{}/data-security/settings/residency",
            platform.project
        )),
        "err={err}"
    );
    assert!(platform
        .read(r#"SELECT "_id" FROM "DataSecurityResidencyRule" WHERE "projectId" = '{project}'"#)
        .await?
        .is_empty());

    // 3a. `respond_on_data_store` when connection response is OFF -> 400 before always-ask.
    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "respond_on_data_store",
            "arguments": {
                "dataStoreId": readonly_store_id.to_string(),
                "action": "Block public access"
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body={body}");

    // 3b. `respond_on_data_store` when connection response is ON -> 403 with issue page URL.
    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "respond_on_data_store",
            "arguments": {
                "dataStoreId": store_id.to_string(),
                "action": "Block public access",
                "dataSecurityIssueId": issue_id.to_string()
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let err = body["error"].as_str().unwrap_or_default();
    assert!(
        err.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX),
        "err={err}"
    );
    assert!(
        err.contains(&format!(
            "/dashboard/{}/data-security/issues/{issue_id}",
            platform.project
        )),
        "err={err}"
    );

    // 4. `decide_data_security_proposal`: approve on AddDataType -> 400; approve/dismiss on
    //    SetStoreOwners -> 403 with AI page URL, proposal status untouched.
    let owners_prop = Uuid::new_v4();
    let add_dt_prop = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataSecurityAiProposal"
                   ("_id", "version", "projectId", "kind", "work", "safety", "status", "title",
                    "plan", "planKey", "planFingerprint", "riskScore", "autonomy", "dataStoreId")
               VALUES
                   ('{owners_prop}', 1, '{{project}}', 'SetStoreOwners', 'Judge', 'ChangesWhoIsTold',
                    'Proposed', 'Assign Security Ops', '{{}}'::jsonb, 'p1', 'f1', 50, 'Suggest', '{store_id}'),
                   ('{add_dt_prop}', 1, '{{project}}', 'AddDataType', 'Judge', 'ChangesWhatIsFound',
                    'Proposed', 'Add Badge ID', '{{}}'::jsonb, 'p2', 'f2', 50, 'Suggest', '{store_id}')"#
        )])
        .await?;

    let (status, _) = run_action(
        &platform,
        &owner,
        json!({
            "action": "decide_data_security_proposal",
            "arguments": { "dataSecurityAiProposalId": add_dt_prop.to_string(), "decision": "approve" }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "decide_data_security_proposal",
            "arguments": { "dataSecurityAiProposalId": owners_prop.to_string(), "decision": "approve" }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let err = body["error"].as_str().unwrap_or_default();
    assert!(
        err.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX),
        "err={err}"
    );
    assert!(
        err.contains(&format!("/dashboard/{}/data-security/ai", platform.project)),
        "err={err}"
    );
    let prop_status = platform
        .read(&format!(
            r#"SELECT "status" FROM "DataSecurityAiProposal" WHERE "_id" = '{owners_prop}'"#
        ))
        .await?;
    assert_eq!(prop_status[0]["status"], json!("Proposed"));

    // 5. `change_data_security_issue` with `accept-risk` and `not-an-issue` -> 403, issue stays Open.
    for change in ["accept-risk", "not-an-issue"] {
        let (status, body) = run_action(
            &platform,
            &owner,
            json!({
                "action": "change_data_security_issue",
                "arguments": {
                    "dataSecurityIssueId": issue_id.to_string(),
                    "change": change,
                    "reason": "Public by design for static downloads."
                }
            }),
        )
        .await?;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "change={change}, body={body}"
        );
        assert!(body["error"]
            .as_str()
            .is_some_and(|e| e.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX)));
    }
    let issue_rows = platform
        .read(&format!(
            r#"SELECT "status" FROM "DataSecurityIssue" WHERE "_id" = '{issue_id}'"#
        ))
        .await?;
    assert_eq!(issue_rows[0]["status"], json!("Open"));

    // 6. `judge_data_security_finding`: `not-sensitive` always asks, and `confirm` asks when
    //    `DataSecuritySetting.raiseAlertsForCriticalIssues = true`.
    let finding_id = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStoreFinding"
                       ("_id", "version", "projectId", "dataStoreId", "findingKey", "location",
                        "locationKind", "dataTypeId", "dataTypeName", "matchCount", "isConfirmed", "isSuppressed")
                   VALUES ('{finding_id}', 1, '{{project}}', '{store_id}', 'f-1', 'public.users.email',
                        'Column', 'email-address', 'Email address', 5, false, false)"#
            ),
            r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "raiseAlertsForCriticalIssues")
               VALUES (1, '{project}', true)"#,
        ])
        .await?;

    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "judge_data_security_finding",
            "arguments": {
                "dataStoreFindingId": finding_id.to_string(),
                "decision": "not-sensitive",
                "reason": "Synthetic test data."
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["error"]
        .as_str()
        .is_some_and(|e| e.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX)
            && e.contains(&format!("/data-security/stores/{store_id}/inside"))));

    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "judge_data_security_finding",
            "arguments": {
                "dataStoreFindingId": finding_id.to_string(),
                "decision": "confirm"
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["error"]
        .as_str()
        .is_some_and(|e| e.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX)));

    let finding_rows = platform
        .read(&format!(
            r#"SELECT "isConfirmed", "isSuppressed" FROM "DataStoreFinding" WHERE "_id" = '{finding_id}'"#
        ))
        .await?;
    assert_eq!(finding_rows[0]["isConfirmed"], json!(false));
    assert_eq!(finding_rows[0]["isSuppressed"], json!(false));

    // 7. `scrub_data_security_finding` when a Monitor reads the attribute -> 403, zero rules written.
    let svc_id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{svc_id}', 1, '{{project}}', 'checkout', 'checkout-{svc_id}')"#
        )])
        .await?;
    let logs_store = insert_store(
        &platform,
        "checkout-logs",
        "Logs",
        "oneuptime",
        "us-east-1",
        Some(svc_id),
        None,
    )
    .await?;
    let log_finding = Uuid::new_v4();
    let monitor_status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let monitor_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "data": {
                        "logMonitor": {
                            "attributes": { "user.email": "alice@example.com" }
                        }
                    }
                }
            }]
        }
    });
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
                   VALUES ('{monitor_status_id}', 1, '{{project}}', 'Operational', 'op-{monitor_status_id}', '#00ff00', true, 1)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding"
                       ("_id", "version", "projectId", "dataStoreId", "findingKey", "location",
                        "locationKind", "dataTypeId", "dataTypeName", "matchCount", "isScrubbed", "isSuppressed")
                   VALUES ('{log_finding}', 1, '{{project}}', '{logs_store}', 'lf-1', 'attributes.user.email',
                        'Attribute', 'email-address', 'Email address', 10, false, false)"#
            ),
            &format!(
                r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "monitorSteps", "currentMonitorStatusId", "disableActiveMonitoring")
                   VALUES ('{monitor_id}', 1, '{{project}}', 'Email alert', 'email-alert-{monitor_id}',
                           'Logs', '{}'::jsonb, '{monitor_status_id}', false)"#,
                monitor_steps.to_string().replace('\'', "''"),
            ),
        ])
        .await?;

    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "scrub_data_security_finding",
            "arguments": { "dataStoreFindingId": log_finding.to_string() }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "body={body}");
    let err = body["error"].as_str().unwrap_or_default();
    assert!(
        err.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX),
        "err={err}"
    );
    assert!(
        err.contains("something reads what it hides"),
        "expected reader warning in refusal: {err}"
    );
    assert!(platform
        .read(r#"SELECT "_id" FROM "LogScrubRule" WHERE "projectId" = '{project}'"#)
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn change_data_security_issue_reopens_assigns_and_unassigns_with_schema_filtering(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember,ProjectMember").await?;
    let store_id = insert_store(
        &platform,
        "orders-db",
        "PostgreSQL",
        "aws",
        "us-east-1",
        None,
        None,
    )
    .await?;
    let issue_id = insert_issue(
        &platform,
        store_id,
        "no-encryption",
        "Database is unencrypted",
        "Accepted",
        "High",
    )
    .await?;

    let grace_id = Uuid::new_v4();
    let other_user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
                   VALUES
                       ('{grace_id}', 1, 'grace@example.com', 'Grace Hopper', 'grace-{grace_id}'),
                       ('{other_user_id}', 1, 'other@example.com', 'Other Person', 'other-{other_user_id}')"#
            ),
            &format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{team_id}', 1, '{{project}}', 'Platform Team', 'platform-{team_id}')"#
            ),
            &format!(
                r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES (gen_random_uuid(), 1, '{{project}}', '{team_id}', '{grace_id}', true)"#
            ),
            &format!(
                r#"UPDATE "DataSecurityIssue"
                   SET "acceptedReason" = 'Temporary exception', "acceptedUntil" = NOW() + INTERVAL '30 days'
                   WHERE "_id" = '{issue_id}'"#
            ),
        ])
        .await?;

    // 1. Reopen clears Accepted state and moves issue back to Open.
    let (status, body) = run_action(
        &platform,
        &member,
        json!({
            "action": "change_data_security_issue",
            "arguments": { "dataSecurityIssueId": issue_id.to_string(), "change": "reopen" }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert!(body["title"].as_str().is_some_and(|t| t.contains("Reopen")));
    assert_eq!(
        body["record"]["params"]["dataSecurityIssueId"],
        json!(issue_id.to_string())
    );
    let rows = platform
        .read(&format!(
            r#"SELECT "status", "acceptedReason", "acceptedUntil" FROM "DataSecurityIssue" WHERE "_id" = '{issue_id}'"#
        ))
        .await?;
    assert_eq!(rows[0]["status"], json!("Open"));
    assert!(rows[0]["acceptedReason"].is_null());
    assert!(rows[0]["acceptedUntil"].is_null());

    // 2. Assign to Grace by email, sending a forged `assigneeUserId` to verify schema filtering drops it!
    let (status, body) = run_action(
        &platform,
        &member,
        json!({
            "action": "change_data_security_issue",
            "arguments": {
                "dataSecurityIssueId": issue_id.to_string(),
                "change": "assign",
                "assignee": "grace@example.com",
                "assigneeUserId": other_user_id.to_string()
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let rows = platform
        .read(&format!(
            r#"SELECT "assignedToUserId", "assignedToTeamId" FROM "DataSecurityIssue" WHERE "_id" = '{issue_id}'"#
        ))
        .await?;
    assert_eq!(rows[0]["assignedToUserId"], json!(grace_id.to_string()));
    assert!(rows[0]["assignedToTeamId"].is_null());

    // 3. Assign to team by name.
    let (status, body) = run_action(
        &platform,
        &member,
        json!({
            "action": "change_data_security_issue",
            "arguments": {
                "dataSecurityIssueId": issue_id.to_string(),
                "change": "assign",
                "assignee": "Platform Team"
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let rows = platform
        .read(&format!(
            r#"SELECT "assignedToUserId", "assignedToTeamId" FROM "DataSecurityIssue" WHERE "_id" = '{issue_id}'"#
        ))
        .await?;
    assert!(rows[0]["assignedToUserId"].is_null());
    assert_eq!(rows[0]["assignedToTeamId"], json!(team_id.to_string()));

    // 4. Unassign clears both user and team.
    let (status, body) = run_action(
        &platform,
        &member,
        json!({
            "action": "change_data_security_issue",
            "arguments": { "dataSecurityIssueId": issue_id.to_string(), "change": "unassign" }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let rows = platform
        .read(&format!(
            r#"SELECT "assignedToUserId", "assignedToTeamId" FROM "DataSecurityIssue" WHERE "_id" = '{issue_id}'"#
        ))
        .await?;
    assert!(rows[0]["assignedToUserId"].is_null());
    assert!(rows[0]["assignedToTeamId"].is_null());
    Ok(())
}

#[tokio::test]
async fn judge_data_security_finding_confirms_primary_and_similar_and_drops_forged_ids(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember,ProjectMember").await?;
    let store_a = insert_store(
        &platform,
        "orders-db",
        "PostgreSQL",
        "aws",
        "us-east-1",
        None,
        None,
    )
    .await?;
    let store_b = insert_store(
        &platform,
        "billing-db",
        "PostgreSQL",
        "aws",
        "us-east-1",
        None,
        None,
    )
    .await?;
    let primary = Uuid::new_v4();
    let similar = Uuid::new_v4();
    let unrelated = Uuid::new_v4();

    platform
        .run(&[
            r#"INSERT INTO "DataSecuritySetting"
                   ("version", "projectId", "raiseAlertsForCriticalIssues", "declareIncidentsForCriticalIssues")
               VALUES (1, '{project}', false, false)"#,
            &format!(
                r#"INSERT INTO "DataStoreFinding"
                       ("_id", "version", "projectId", "dataStoreId", "findingKey", "location",
                        "locationKind", "dataTypeId", "dataTypeName", "matchCount", "isConfirmed", "isSuppressed")
                   VALUES
                       ('{primary}', 1, '{{project}}', '{store_a}', 'f1', 'public.orders.card_number',
                        'Column', 'credit-card-number', 'Credit card number', 4, false, false),
                       ('{similar}', 1, '{{project}}', '{store_b}', 'f2', 'public.refunds.card_number',
                        'Column', 'credit-card-number', 'Credit card number', 4, false, false),
                       ('{unrelated}', 1, '{{project}}', '{store_b}', 'f3', 'public.users.phone',
                        'Column', 'phone-number', 'Phone number', 4, false, false)"#
            ),
        ])
        .await?;

    let (status, body) = run_action(
        &platform,
        &member,
        json!({
            "action": "judge_data_security_finding",
            "arguments": {
                "dataStoreFindingId": primary.to_string(),
                "decision": "confirm",
                "alsoSimilar": true,
                "similarFindingIds": [unrelated.to_string()]
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");

    let rows = platform
        .read(&format!(
            r#"SELECT "_id", "isConfirmed" FROM "DataStoreFinding"
               WHERE "_id" IN ('{primary}', '{similar}', '{unrelated}')"#
        ))
        .await?;
    let confirmed = |id: Uuid| {
        rows.iter()
            .find(|r| r["_id"] == json!(id.to_string()))
            .and_then(|r| r["isConfirmed"].as_bool())
    };
    assert_eq!(confirmed(primary), Some(true));
    assert_eq!(confirmed(similar), Some(true));
    assert_eq!(
        confirmed(unrelated),
        Some(false),
        "forged similarFindingIds must be stripped before prepare/execute"
    );
    Ok(())
}

#[tokio::test]
async fn scrub_data_security_finding_creates_log_scrub_rule_and_is_idempotent() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let owner = platform.member("ProjectOwner").await?;
    let svc_id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{svc_id}', 1, '{{project}}', 'auth-api', 'auth-api-{svc_id}')"#
        )])
        .await?;
    let logs_store = insert_store(
        &platform,
        "auth-logs",
        "Logs",
        "oneuptime",
        "us-east-1",
        Some(svc_id),
        None,
    )
    .await?;
    let finding_id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStoreFinding"
                   ("_id", "version", "projectId", "dataStoreId", "findingKey", "location",
                    "locationKind", "dataTypeId", "dataTypeName", "matchCount", "isScrubbed", "isSuppressed")
               VALUES ('{finding_id}', 1, '{{project}}', '{logs_store}', 'lf-email', 'attributes.user.email',
                    'Attribute', 'email-address', 'Email address', 6, false, false)"#
        )])
        .await?;

    // First call: creates a real enabled LogScrubRule and sets DataStoreFinding.isScrubbed = true.
    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "scrub_data_security_finding",
            "arguments": { "dataStoreFindingId": finding_id.to_string() }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");

    let rules = platform
        .read(r#"SELECT "_id", "name", "patternType", "scrubAction", "isEnabled" FROM "LogScrubRule" WHERE "projectId" = '{project}' AND "deletedAt" IS NULL"#)
        .await?;
    assert_eq!(rules.len(), 1, "expected 1 LogScrubRule, got: {rules:?}");
    assert_eq!(rules[0]["patternType"], json!("email"));
    assert_eq!(rules[0]["scrubAction"], json!("mask"));
    assert_eq!(rules[0]["isEnabled"], json!(true));

    let finding_rows = platform
        .read(&format!(
            r#"SELECT "isScrubbed" FROM "DataStoreFinding" WHERE "_id" = '{finding_id}'"#
        ))
        .await?;
    assert_eq!(finding_rows[0]["isScrubbed"], json!(true));

    // Second call: detects the existing covering rule and does NOT create a duplicate.
    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "scrub_data_security_finding",
            "arguments": { "dataStoreFindingId": finding_id.to_string() }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert!(
        body["changes"].as_array().is_some_and(|arr| arr
            .iter()
            .any(|c| c.as_str().is_some_and(|s| s.contains("hides it already")))),
        "expected existing-rule change line, body={body}"
    );
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("Scrubbed:")),
        "body={body}"
    );
    let rules_after = platform
        .read(r#"SELECT "_id" FROM "LogScrubRule" WHERE "projectId" = '{project}' AND "deletedAt" IS NULL"#)
        .await?;
    assert_eq!(rules_after.len(), 1);
    Ok(())
}

#[tokio::test]
async fn fix_data_security_issue_with_ai_chooses_repo_and_starts_infra_and_telemetry_fixes(
) -> TestResult {
    let Some(platform) = Platform::start_with_code_tasks().await? else {
        return Ok(());
    };
    let owner = platform.member("ProjectOwner").await?;
    let infra_repo = Uuid::new_v4();
    let app_repo = Uuid::new_v4();
    let svc_id = Uuid::new_v4();

    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true, "gitHubAppInstallationId" = '4242' WHERE "_id" = '{project}'"#,
            &format!(
                r#"INSERT INTO "LlmProvider" ("_id", "projectId", "name", "slug", "llmType", "isGlobalLlm", "version")
                   VALUES (gen_random_uuid(), NULL, 'OneUptime AI', 'oneuptime-ai-{infra_repo}', 'OpenAI', true, 1)"#
            ),
            &format!(
                r#"INSERT INTO "Runner" ("_id", "projectId", "name", "slug", "key", "lastAlive", "isProjectDefault", "version")
                   VALUES (gen_random_uuid(), '{{project}}', 'build-box', 'build-box-{infra_repo}', 'runner-key', NOW(), true, 1)"#
            ),
            &format!(
                r#"INSERT INTO "CodeRepository"
                       ("_id", "version", "projectId", "name", "slug", "organizationName",
                        "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName")
                   VALUES
                       ('{infra_repo}', 1, '{{project}}', 'infra-terraform', 'infra-{infra_repo}',
                        'acme', 'infra-terraform', 'GitHub', '4242', 'main'),
                       ('{app_repo}', 1, '{{project}}', 'checkout-api', 'app-{app_repo}',
                        'acme', 'checkout-api', 'GitHub', '4242', 'main')"#
            ),
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{svc_id}', 1, '{{project}}', 'checkout <!channel>', 'checkout-{svc_id}')"#
            ),
        ])
        .await?;

    let s3_store = insert_store(
        &platform,
        "prod-uploads",
        "AWS S3 Bucket",
        "aws",
        "us-east-1",
        None,
        None,
    )
    .await?;
    let logs_store = insert_store(
        &platform,
        "checkout-logs",
        "Logs",
        "oneuptime",
        "us-east-1",
        Some(svc_id),
        None,
    )
    .await?;
    let infra_issue = insert_issue(
        &platform,
        s3_store,
        "public-read",
        "S3 bucket allows public read",
        "Open",
        "Critical",
    )
    .await?;
    let telemetry_issue = insert_issue(
        &platform,
        logs_store,
        "secrets-in-telemetry",
        "Secrets in logs of checkout-api",
        "Open",
        "Critical",
    )
    .await?;

    // What the telemetry issue stands on: with nothing found, there is nothing to fix.
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStoreFinding"
                   ("version", "projectId", "dataStoreId", "findingKey", "location", "locationKind",
                    "dataTypeId", "dataTypeName", "confidence", "matchCount", "isSuppressed",
                    "isScrubbed", "lastSeenAt")
               VALUES (1, '{{project}}', '{logs_store}', 'token-in-logs', 'attributes.api.token',
                    'Attribute', 'github-token', 'GitHub token', 'High', 4, false, false, NOW())"#
        )])
        .await?;

    // 1. Without codeRepositoryId when 2 repos exist -> returns pick list and creates NO AIRun.
    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "fix_data_security_issue_with_ai",
            "arguments": { "dataSecurityIssueId": infra_issue.to_string() }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let msg = body["message"].as_str().unwrap_or_default();
    assert!(msg.contains("infra-terraform"), "msg={msg}");
    assert!(msg.contains("checkout-api"), "msg={msg}");
    assert!(platform
        .read(r#"SELECT "_id" FROM "AIRun" WHERE "projectId" = '{project}'"#)
        .await?
        .is_empty());

    // 2. With codeRepositoryId on infra issue -> creates AIRun, updates issue.codeFixTaskId,
    //    writes DataSecurityIssueFeed.
    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "fix_data_security_issue_with_ai",
            "arguments": {
                "dataSecurityIssueId": infra_issue.to_string(),
                "codeRepositoryId": infra_repo.to_string()
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let infra_runs = platform
        .read(&format!(
            r#"SELECT "_id", "triggeredByDataSecurityIssueId" FROM "AIRun"
               WHERE "projectId" = '{{project}}' AND "triggeredByDataSecurityIssueId" = '{infra_issue}'"#
        ))
        .await?;
    assert_eq!(
        infra_runs.len(),
        1,
        "expected 1 AIRun for infra issue, body={body}"
    );
    let run_id = infra_runs[0]["_id"]
        .as_str()
        .ok_or("missing run id")?
        .to_string();
    let updated_issue = platform
        .read(&format!(
            r#"SELECT "codeFixTaskId" FROM "DataSecurityIssue" WHERE "_id" = '{infra_issue}'"#
        ))
        .await?;
    assert_eq!(updated_issue[0]["codeFixTaskId"], json!(run_id));
    let feed_rows = platform
        .read(&format!(
            r#"SELECT "dataSecurityIssueFeedEventType" FROM "DataSecurityIssueFeed"
               WHERE "dataSecurityIssueId" = '{infra_issue}'"#
        ))
        .await?;
    assert!(
        feed_rows
            .iter()
            .any(|r| r["dataSecurityIssueFeedEventType"] == json!("AiFixRequested")),
        "expected AiFixRequested feed row, got: {feed_rows:?}"
    );

    // 3. Starting a second fix on the same issue refuses because a fix is already on its way.
    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "fix_data_security_issue_with_ai",
            "arguments": {
                "dataSecurityIssueId": infra_issue.to_string(),
                "codeRepositoryId": infra_repo.to_string()
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body={body}");
    assert!(body["error"]
        .as_str()
        .is_some_and(|e| e.contains("a fix of this issue is already on its way")));

    // 4. Telemetry leak issue -> creates AIRun with FixSensitiveDataInTelemetry and updates issue.
    let (status, body) = run_action(
        &platform,
        &owner,
        json!({
            "action": "fix_data_security_issue_with_ai",
            "arguments": {
                "dataSecurityIssueId": telemetry_issue.to_string(),
                "codeRepositoryId": app_repo.to_string()
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let tel_runs = platform
        .read(r#"SELECT "_id", "codeFixTaskType" FROM "AIRun" WHERE "projectId" = '{project}' AND "codeFixTaskType" = 'FixSensitiveDataInTelemetry'"#)
        .await?;
    assert_eq!(
        tel_runs.len(),
        1,
        "expected 1 FixSensitiveDataInTelemetry AIRun"
    );
    let updated_tel_issue = platform
        .read(&format!(
            r#"SELECT "codeFixTaskId" FROM "DataSecurityIssue" WHERE "_id" = '{telemetry_issue}'"#
        ))
        .await?;
    assert_eq!(updated_tel_issue[0]["codeFixTaskId"], tel_runs[0]["_id"]);
    // The service's name comes from its telemetry: it mentions nobody.
    let told = platform
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown" FROM "DataSecurityIssueFeed"
               WHERE "dataSecurityIssueId" = '{telemetry_issue}'
                 AND "dataSecurityIssueFeedEventType" = 'AiFixRequested'"#
        ))
        .await?;
    assert_eq!(told.len(), 1, "{told:?}");
    let told = told[0]["feedInfoInMarkdown"].as_str().unwrap_or_default();
    assert!(told.contains("checkout"), "{told}");
    assert!(!told.contains("<!channel>"), "{told}");
    Ok(())
}

/// The person, the team and the labels asked for are older than a thousand others.
#[tokio::test]
async fn people_teams_and_labels_are_found_by_name_however_many_there_are() -> TestResult {
    let label_rule = json!({
        "rule": {
            "kind": "label",
            "name": "Orders are personal data",
            "description": "Label the stores of orders.",
            "nameRegexPattern": "^orders-",
            "matchLabels": ["In Production"],
            "labelsToAdd": ["personal data", "Ghost Label"]
        },
        "reason": "Drafted a label rule."
    })
    .to_string();
    let model = ScriptedModel::answering(&[&label_rule]);
    let Some(platform) = Platform::start_asking(model).await? else {
        return Ok(());
    };
    let member = platform.member("SecurityMember,ProjectMember").await?;
    let store = insert_store(
        &platform,
        "orders-db",
        "PostgreSQL",
        "aws",
        "us-east-1",
        None,
        None,
    )
    .await?;
    let issue = insert_issue(
        &platform,
        store,
        "no-encryption",
        "Database is unencrypted",
        "Open",
        "High",
    )
    .await?;
    let grace = Uuid::new_v4();
    let team = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
                   VALUES ('{grace}', 1, 'grace@example.com', 'Grace Hopper', 'grace-{grace}')"#
            ),
            &format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt")
                   VALUES ('{team}', 1, '{{project}}', 'Platform Team', 'platform-{team}',
                           NOW() - INTERVAL '1 year')"#
            ),
            &format!(
                r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                       "hasAcceptedInvitation", "createdAt")
                   VALUES (gen_random_uuid(), 1, '{{project}}', '{team}', '{grace}', TRUE,
                           NOW() - INTERVAL '1 year')"#
            ),
            r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt")
                VALUES (gen_random_uuid(), 1, '{project}', 'In production', 'in-production', '#00ff00',
                        NOW() - INTERVAL '1 year'),
                       (gen_random_uuid(), 1, '{project}', 'Personal data', 'personal-data', '#ff0000',
                        NOW() - INTERVAL '1 year')"##,
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               SELECT md5('user' || n)::uuid, 1, 'person-' || n || '@example.com', 'Person ' || n,
                      'person-' || n
               FROM generate_series(1, 1100) n"#,
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               SELECT md5('team' || n)::uuid, 1, '{project}', 'Team ' || n, 'team-of-many-' || n
               FROM generate_series(1, 1100) n"#,
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               SELECT gen_random_uuid(), 1, '{project}', md5('team' || n)::uuid,
                      md5('user' || n)::uuid, TRUE
               FROM generate_series(1, 1100) n"#,
            r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                SELECT gen_random_uuid(), 1, '{project}', 'Label ' || n, 'label-' || n, '#0000ff'
                FROM generate_series(1, 1100) n"##,
        ])
        .await?;

    for (assignee, column, id) in [
        ("grace hopper", "assignedToUserId", grace),
        ("Platform team", "assignedToTeamId", team),
        ("GRACE@example.com", "assignedToUserId", grace),
    ] {
        let (status, body) = run_action(
            &platform,
            &member,
            json!({
                "action": "change_data_security_issue",
                "arguments": {
                    "dataSecurityIssueId": issue.to_string(),
                    "change": "assign",
                    "assignee": assignee
                }
            }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{assignee}: {body}");
        let rows = platform
            .read(&format!(
                r#"SELECT "{column}" FROM "DataSecurityIssue" WHERE "_id" = '{issue}'"#
            ))
            .await?;
        assert_eq!(rows[0][column], json!(id.to_string()), "{assignee}");
    }

    let (status, body) = run_action(
        &platform,
        &member,
        json!({
            "action": "draft_data_security_rule",
            "arguments": { "sentence": "The stores of orders in production hold personal data" }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let told = body["message"].as_str().unwrap_or_default();
    let missing = told
        .lines()
        .find(|line| line.starts_with("Not found in the project"))
        .unwrap_or_default();
    assert!(missing.contains("Ghost Label"), "{told}");
    for label in ["In Production", "personal data"] {
        assert!(!missing.contains(label), "{label}: {told}");
    }
    Ok(())
}
