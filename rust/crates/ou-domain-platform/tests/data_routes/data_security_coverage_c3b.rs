//! Wave 3B behavioral integration tests (Part 1) against real PostgreSQL, ClickHouse, scripted
//! mock LLMs, and local mock AWS HTTP endpoints:
//! - `ai/finding_verdicts`
//! - `fix_verification/telemetry_leak_watch` & `telemetry_leak_reads`
//! - `exposure/reader` & `exposure/s3_access_logs`
//! - `ai/data_types`, `data_type_proving`, `ai/field_suggestion`, `data_type_candidates`

use crate::common::TestResult;
use crate::support::Platform;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use chrono::{Duration, SecondsFormat, TimeZone, Utc};
use ou_ai::code_fix::fix_production::check::{FixProductionCheck, FixProductionStatus};
use ou_ai::code_fix::fix_production::data_security_target::DataSecurityFixTargetRead;
use ou_ai::code_fix::fix_production::verifier::{
    FixProductionVerifier, FollowedFix, ShippedFix, VerifierRun,
};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm, INTERACTIVE_AI_GENERATION_TIMEOUT_MS};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_data_classifier::content_fields::{DataStoreLocationKind, LocationFindings};
use ou_data_classifier::field_classifier::classify_field;
use ou_data_classifier::shadow_count::{ShadowDraftCount, ShadowFieldCount};
use ou_data_classifier::text_scanner::Scanner;
use ou_data_classifier::unplaced_fields::{UnplacedField, UnplacedValueShape};
use ou_data_classifier::FieldValue;
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{DbError, InteractionProps, UserPermission, UserTenantAccessPermission};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_security::ai::data_types::{
    build_describe_data_type_prompt, build_draft_data_type_prompt, discover_data_types_for_project,
    draft_data_type_from_sentence, draft_problem_words, get_group_name_hints, is_group_taken,
    read_data_type_draft_answer, read_describe_sentence, read_example_shapes, to_data_type_plan,
    DataTypeDraftAnswer, DraftRetry, DraftedGroup, DESCRIBE_EXAMPLES_NOT_SHAPES_MESSAGE,
    DESCRIBE_NO_ANSWER_MESSAGE, DESCRIBE_SENTENCE_MISSING_MESSAGE,
    DESCRIBE_SENTENCE_TOO_LONG_MESSAGE, DESCRIBE_UNUSABLE_MESSAGE,
};
use ou_domain_platform::data_security::ai::field_suggestion::{
    build_field_suggestion_prompt, field_suggestion_instructions, get_field_reference,
    parse_field_suggestion_response, suggest_fields_for_store, FieldSuggestionDataType,
    FieldSuggestionSkip,
};
use ou_domain_platform::data_security::ai::finding_verdicts::{
    apply_confirm_findings, build_finding_verdict_prompt, can_confirm_on_its_own,
    confirm_findings_approve_refusal, confirm_findings_undo_refusal, finding_verdict_data,
    finding_verdict_instructions, get_finding_reference, get_precedent_reference,
    hold_finding_verdict_to_facts, judge_findings_for_store, match_share_bucket,
    parse_finding_verdict_response, person_text, plan_confirm_findings, read_confirm_findings_plan,
    undo_confirm_findings, AiFindingPrecedent, AiFindingToJudge, ConfirmFindingEntry,
    ConfirmFindingsPlan, FindingVerdictAnswer, FindingVerdictSkip, VerdictFindingRow,
    CONFIRM_FINDINGS_PERMISSION_MESSAGE, UNDO_CONFIRMED_FINDINGS_PERMISSION_MESSAGE,
};
use ou_domain_platform::data_security::ai::input::{DataTypeNamer, Marks, StoreRecord};
use ou_domain_platform::data_security::ai::owners::actions::Maker;
use ou_domain_platform::data_security::ai::owners::reader::OwnerStore;
use ou_domain_platform::data_security::checks::SENSITIVE_DATA_IN_TELEMETRY;
use ou_domain_platform::data_security::content_scan::sampler::ContentScanResult;
use ou_domain_platform::data_security::data_type_candidates::{
    find_data_type_candidates, CandidateInputField,
};
use ou_domain_platform::data_security::data_type_proposal::{
    DataTypeDraftProblem, DataTypeDraftVariant,
};
use ou_domain_platform::data_security::data_type_proving::{
    describe_data_type_proposal, finish_if_decided, finish_proofs, get_shadow_detectors_for_store,
    get_shadow_drafts_for_store, get_telemetry_shadow_detectors, list_proving_project_ids,
    read_proving, read_scanned_values, record_store_scan, shadow_key, start_proving,
};
use ou_domain_platform::data_security::exposure::breach_laws::BreachPlace;
use ou_domain_platform::data_security::exposure::log_reads::{
    LogReadStatus, LogStop, LogUnreadReason,
};
use ou_domain_platform::data_security::exposure::reader::{
    connected_accounts, may_change, may_read, may_read_access, read_access_logs, read_checklist,
    read_scope, read_view, Said,
};
use ou_domain_platform::data_security::exposure::s3_access_logs::{
    account_of_principal, classify_s3_requester, connection_data_security_level,
    is_s3_log_object_past_window, parse_s3_access_log_line, parse_s3_log_time,
    read_s3_access_logs_for_window, read_s3_logging_target, s3_log_listing, s3_log_object_time,
    s3_log_stamp, split_s3_log_fields, AccessLogTally, S3LogListPage, S3LogReadLimits,
    S3LogReadLimitsInTime, S3LogReader, S3LoggingTarget, S3RequesterKind, WindowLogReadParams,
    PERSON_LOG_READ_LIMITS,
};
use ou_domain_platform::data_security::exposure::window::{Window, WindowEndKind, WindowStartKind};
use ou_domain_platform::data_security::finding_verdict::{
    DataStoreFindingDecision, DataStoreFindingPrecedent, DataStoreFindingVerdict,
    FindingWrongMatchSign,
};
use ou_domain_platform::data_security::fix_verification::telemetry_leak_reads::{
    count_records, pick_value_count_rows, read_values_changed, sum_value_count_rows,
    ScrubRuleValueCountRow, TelemetryLeakFixMetricRule, TelemetryLeakFixPlace,
    METRIC_RULE_REDACT_ATTRIBUTE,
};
use ou_domain_platform::data_security::fix_verification::telemetry_leak_watch::{
    finding_ids_of, issue_ids_of, measure, places_by_source, read_baseline, rule_ids_of,
    uncovered_places_of, verify_telemetry_leak, watch_verified_fix, watch_verified_fixes,
    TelemetryLeakFixBaseline, TelemetryLeakFixStore,
};
use ou_domain_platform::data_security::kinds::{environment, kind, telemetry_store_key};
use ou_domain_platform::data_security::telemetry::scanner::TelemetrySampleSource;
use ou_domain_platform::data_security::telemetry::scrub_it::METRIC_REDACT_REPLACEMENT;
use ou_workers::executors::support::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Debug, Default)]
struct ScriptedLlm {
    answers: Mutex<Vec<Result<String, String>>>,
    /// How long each request may take.
    given_ms: Mutex<Vec<Option<u64>>>,
}

impl ScriptedLlm {
    fn from_results(items: Vec<Result<String, String>>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(items),
            ..Self::default()
        })
    }

    fn answering(answers: &[&str]) -> Arc<Self> {
        Self::from_results(answers.iter().map(|s| Ok((*s).to_string())).collect())
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        self.given_ms.lock().push(request.request_timeout_in_ms);
        let next = {
            let mut list = self.answers.lock();
            if list.is_empty() {
                Ok("{}".to_string())
            } else {
                list.remove(0)
            }
        };
        let content = match next {
            Ok(c) => c,
            Err(msg) => return Err(DbError::BadData(msg)),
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

fn build_deps(
    platform: &Platform,
    clickhouse: Option<ClickHouseClient>,
) -> TestResult<ExecutorDeps> {
    let service = platform
        .state
        .hooked_service
        .clone()
        .ok_or("hooked_service missing")?;
    let mut deps = ExecutorDeps::new(
        platform.pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(500)),
    )
    .with_env(Arc::new(EnvSource::from_pairs([
        ("HOST", "app.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ])));
    if let Some(ch) = clickhouse {
        deps = deps.with_clickhouse(ch);
    }
    Ok(deps)
}

fn test_aws_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "AKIATEST000000000001".to_string(),
        secret_access_key: "test-secret-key-for-sigv4".to_string(),
        session_token: None,
    }
}

fn props_with_perms(project_id: &str, user_id: Uuid, perms: &[&str]) -> InteractionProps {
    let mut props = InteractionProps {
        user_id: Some(user_id.to_string()),
        tenant_id: Some(project_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms
                .iter()
                .map(|p| UserPermission {
                    permission: (*p).to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                })
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn store_ch(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let lines: Vec<String> = rows.iter().map(Value::to_string).collect();
    ch.insert_json_each_row_bytes(table, lines.join("\n").as_bytes())
        .await?;
    Ok(())
}

// ============================================================================
// Test 1: ai/finding_verdicts.rs (pure helpers, LLM judging, ConfirmFindings)
// ============================================================================

#[tokio::test]
async fn finding_verdicts_judge_confirm_and_undo_lifecycle() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let now = Utc::now();

    // 1. Pure helpers across every branch
    assert_eq!(get_finding_reference(0), "F1");
    assert_eq!(get_precedent_reference(2), "P3");
    assert_eq!(match_share_bucket(Some(75.0)), "60% or more");
    assert_eq!(match_share_bucket(Some(30.0)), "25% to 60%");
    assert_eq!(match_share_bucket(Some(15.0)), "10% to 25%");
    assert_eq!(match_share_bucket(Some(2.0)), "under 10%");
    assert_eq!(match_share_bucket(Some(0.0)), "none");
    assert_eq!(match_share_bucket(None), "none");

    let mut marks = Marks::default();
    assert_eq!(person_text("", 100, "r", &mut marks), "");
    let cleaned = person_text(
        "Order 12-34-5678 and short 1234 with alice@acme.io",
        200,
        "r",
        &mut marks,
    );
    assert!(cleaned.contains("[a number]"));
    assert!(cleaned.contains("1234"));
    assert!(!cleaned.contains("alice@acme.io"));
    assert!(finding_verdict_instructions("en").contains("Confirm"));

    // Build prompt & verdict data & parse response
    let owner_store = OwnerStore {
        id: Uuid::new_v4(),
        record: StoreRecord {
            id: Uuid::new_v4().to_string(),
            name: Some("Orders DB".to_string()),
            kind: Some(kind::POSTGRESQL.to_string()),
            provider: Some("aws".to_string()),
            environment: Some(environment::PRODUCTION.to_string()),
            ..StoreRecord::default()
        },
        cloud_tags: None,
        service_id: None,
        cloud_resource_id: None,
        provider_resource_id: None,
        label_ids: Vec::new(),
        created_by_actor_type: None,
        created_by_user_id: None,
    };
    let sample_item = AiFindingToJudge {
        reference: "F1".to_string(),
        finding: VerdictFindingRow {
            id: Uuid::new_v4(),
            data_type_id: "credit-card-number".to_string(),
            data_type_name: Some("Credit Card Number".to_string()),
            data_category: Some("Financial".to_string()),
            sensitivity: Some("Restricted".to_string()),
            location: "public.orders.order_number".to_string(),
            location_kind: Some("Column".to_string()),
            confidence: Some("Low".to_string()),
            value_count: 500,
            match_percent: Some(40.0),
            match_count: 20,
            distinct_values: 18,
            test_value_count: 25,
            is_free_text: false,
            is_name_hinted: false,
            is_found_by_name: false,
            is_ai_suggested: false,
            is_scrubbed: true,
            is_suppressed: false,
            is_confirmed: false,
            ai_verdict_input_hash: None,
        },
        signs: vec![
            FindingWrongMatchSign::IdFieldWithLuhnNumbers,
            FindingWrongMatchSign::MostlyTestValues,
        ],
        name_says_instead: vec!["Order ID".to_string()],
        precedent: vec![AiFindingPrecedent {
            reference: "P1".to_string(),
            decision: DataStoreFindingDecision::NotSensitive,
            location: "public.invoices.order_number".to_string(),
            is_same_name: true,
            reason: "Internal sequential ID".to_string(),
            store_kind: Some(kind::POSTGRESQL.to_string()),
            store_environment: Some(environment::PRODUCTION.to_string()),
            is_same_store: false,
        }],
    };
    let namer = DataTypeNamer::new(HashMap::new());
    let vd = finding_verdict_data(&owner_store, &sample_item, &namer);
    assert!(vd.get("finding").is_some());
    let prompt = build_finding_verdict_prompt(
        &owner_store,
        std::slice::from_ref(&sample_item),
        "en",
        &namer,
    );
    assert!(prompt
        .data
        .to_json_text()
        .contains("more than real matches"));

    let refs: HashSet<String> = ["F1".to_string(), "F2".to_string()].into_iter().collect();
    assert!(parse_finding_verdict_response("not json", &refs).is_none());
    let parsed = parse_finding_verdict_response(
        &json!({
            "findings": [
                {"ref": "F1", "verdict": "Confirm", "reason": "Matches real email addresses.", "precedent": ["P1"], "draft": null},
                {"ref": "F1", "verdict": "CannotTell", "reason": "dup ignored"},
                {"ref": "F99", "verdict": "Confirm", "reason": "unknown ignored"}
            ]
        })
        .to_string(),
        &refs,
    )
    .ok_or("parsed verdicts")?;
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed["F1"].verdict, DataStoreFindingVerdict::Confirm);

    // hold_finding_verdict_to_facts: empty reason demotes to CannotTell; explicit draft kept; Confirm checks precedent
    let empty_reason = hold_finding_verdict_to_facts(
        &FindingVerdictAnswer {
            verdict: DataStoreFindingVerdict::Confirm,
            reason: "   ".to_string(),
            precedent_refs: vec!["P1".to_string(), "bad".to_string()],
            draft: String::new(),
        },
        &[],
        &[],
        "en",
        now,
    );
    assert_eq!(empty_reason.verdict, DataStoreFindingVerdict::CannotTell);
    let ns_explicit = hold_finding_verdict_to_facts(
        &FindingVerdictAnswer {
            verdict: DataStoreFindingVerdict::NotSensitive,
            reason: "Synthetic order numbers.".to_string(),
            precedent_refs: Vec::new(),
            draft: "Internal order identifier".to_string(),
        },
        &[],
        &[],
        "en",
        now,
    );
    assert_eq!(ns_explicit.draft, "Internal order identifier");
    let ns_fallback = hold_finding_verdict_to_facts(
        &FindingVerdictAnswer {
            verdict: DataStoreFindingVerdict::NotSensitive,
            reason: "Synthetic numbers only.".to_string(),
            precedent_refs: Vec::new(),
            draft: String::new(),
        },
        &[],
        &[],
        "en",
        now,
    );
    assert_eq!(ns_fallback.draft, "Synthetic numbers only.");
    let p_conf = DataStoreFindingPrecedent {
        finding_id: "pf-1".to_string(),
        data_store_id: "ps-1".to_string(),
        location: "users.email".to_string(),
        decision: DataStoreFindingDecision::Confirmed,
        reason: String::new(),
        is_same_name: true,
        decided_at: None,
    };
    let conf_rec = hold_finding_verdict_to_facts(
        &FindingVerdictAnswer {
            verdict: DataStoreFindingVerdict::Confirm,
            reason: "Confirmed in another store.".to_string(),
            precedent_refs: vec!["P1".to_string(), "P1".to_string()],
            draft: String::new(),
        },
        &[p_conf],
        &[],
        "en",
        now,
    );
    assert!(can_confirm_on_its_own(&conf_rec, false));

    // ConfirmFindings plan + permission refusals
    assert!(read_confirm_findings_plan(None).is_none());
    assert!(
        read_confirm_findings_plan(Some(&json!({"dataStoreId": "", "findings": []}))).is_none()
    );
    assert!(read_confirm_findings_plan(Some(&json!({
        "dataStoreId": Uuid::new_v4().to_string(),
        "findings": [{"findingId": "not-a-uuid"}]
    })))
    .is_none());
    let plan1 = ConfirmFindingsPlan {
        data_store_id: Uuid::new_v4().to_string(),
        store_name: String::new(),
        findings: vec![ConfirmFindingEntry {
            finding_id: Uuid::new_v4().to_string(),
            data_type_id: "email-address".to_string(),
            data_type_name: String::new(),
            location: "users.email".to_string(),
            reason: "Name says email.".to_string(),
        }],
    };
    let planned1 = plan_confirm_findings(&plan1);
    assert_eq!(planned1.title, "Confirm 1 finding of a data store");
    let plan2 = ConfirmFindingsPlan {
        data_store_id: plan1.data_store_id.clone(),
        store_name: "CRM".to_string(),
        findings: vec![
            plan1.findings[0].clone(),
            ConfirmFindingEntry {
                finding_id: Uuid::new_v4().to_string(),
                data_type_id: "phone-number".to_string(),
                data_type_name: "Phone Number".to_string(),
                location: "users.phone".to_string(),
                reason: "Confirmed elsewhere.".to_string(),
            },
        ],
    };
    let planned2 = plan_confirm_findings(&plan2);
    assert_eq!(planned2.title, "Confirm 2 findings of CRM");
    let roundtrip = read_confirm_findings_plan(Some(&planned2.plan)).ok_or("roundtrip")?;
    assert_eq!(roundtrip.findings.len(), 2);

    let anon = InteractionProps::default();
    assert_eq!(
        confirm_findings_approve_refusal(&anon).as_deref(),
        Some(CONFIRM_FINDINGS_PERMISSION_MESSAGE)
    );
    assert_eq!(
        confirm_findings_undo_refusal(&anon).as_deref(),
        Some(UNDO_CONFIRMED_FINDINGS_PERMISSION_MESSAGE)
    );
    assert!(confirm_findings_approve_refusal(&InteractionProps::root()).is_none());

    // 2. Live judge_findings_for_store skip states + full judging + auto-confirm + undo
    let dummy_llm = ScriptedLlm::answering(&[]);
    let off =
        judge_findings_for_store(&deps, dummy_llm.as_ref(), project_id, Uuid::new_v4(), now).await;
    assert_eq!(off.skipped, Some(FindingVerdictSkip::AiOff));

    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#)
        .bind(project_id).execute(&platform.pool).await?;

    let gone =
        judge_findings_for_store(&deps, dummy_llm.as_ref(), project_id, Uuid::new_v4(), now).await;
    assert_eq!(gone.skipped, Some(FindingVerdictSkip::StoreGone));

    let store_id = Uuid::new_v4();
    let other_store_id = Uuid::new_v4();
    for (sid, name, sk) in [
        (store_id, "Orders PG", "pg:orders"),
        (other_store_id, "Archive PG", "pg:archive"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "environment", "sensitivity", "isArchived")
               VALUES ($1, 1, $2, $3, $4, $5, 'aws', 'Production', 'Confidential', false)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(sk).bind(kind::POSTGRESQL)
        .execute(&platform.pool).await?;
    }

    let empty =
        judge_findings_for_store(&deps, dummy_llm.as_ref(), project_id, store_id, now).await;
    assert_eq!(empty.skipped, Some(FindingVerdictSkip::NothingWaits));

    // Seed precedent on other_store (1 human-confirmed email + 1 suppressed credit-card order_number)
    for (dt, loc, conf, supp, reason) in [
        ("email-address", "public.customers.email", true, false, ""),
        (
            "credit-card-number",
            "public.orders.order_number",
            false,
            true,
            "Internal order number",
        ),
    ] {
        let pfid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName",
                   "dataCategory", "sensitivity", "location", "locationKind", "confidence", "matchCount", "valueCount",
                   "isConfirmed", "isConfirmedByAi", "isSuppressed", "suppressedReason", "decidedAt", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $5, 'Contact and identity', 'Confidential', $6, 'Column', 'High', 10, 20, $7, false, $8, $9, $10, $10)"#,
        )
        .bind(pfid).bind(project_id).bind(other_store_id).bind(format!("fk:{pfid}")).bind(dt).bind(loc)
        .bind(conf).bind(supp).bind(reason).bind(now)
        .execute(&platform.pool).await?;
    }

    // Seed 2 Low-confidence waiting findings on store_id
    let f_email = Uuid::new_v4();
    let f_order = Uuid::new_v4();
    for (fid, dt, loc, sens, hinted) in [
        (
            f_email,
            "email-address",
            "public.customers.email",
            "Confidential",
            true,
        ),
        (
            f_order,
            "credit-card-number",
            "public.orders.order_number",
            "Restricted",
            false,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName",
                   "dataCategory", "sensitivity", "location", "locationKind", "confidence", "matchCount", "valueCount",
                   "matchPercent", "distinctValues", "testValueCount", "isNameHinted", "isFoundByName", "isAiSuggested",
                   "isFreeText", "isScrubbed", "isSuppressed", "isConfirmed", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $5, 'Contact and identity', $6, $7, 'Column', 'Low', 10, 50, 20, 10, 2, $8, false, false, false, false, false, false, $9)"#,
        )
        .bind(fid).bind(project_id).bind(store_id).bind(format!("fk:{fid}")).bind(dt).bind(sens).bind(loc).bind(hinted).bind(now)
        .execute(&platform.pool).await?;
    }

    // Rule setting Judge = Off -> JudgeOff
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "isEnabled", "triggerEntityType", "dataSecurityJudge", "dataSecurityFix")
           VALUES ($1, 1, $2, 'Judge Off', true, 'DataSecurityIssue', 'Off', 'Off')"#,
    )
    .bind(rule_id).bind(project_id).execute(&platform.pool).await?;
    let off_rule =
        judge_findings_for_store(&deps, dummy_llm.as_ref(), project_id, store_id, now).await;
    assert_eq!(off_rule.skipped, Some(FindingVerdictSkip::JudgeOff));

    // Switch rule to Judge = WithoutAsking
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "dataSecurityJudge" = 'WithoutAsking' WHERE "_id" = $1"#)
        .bind(rule_id).execute(&platform.pool).await?;

    // LLM failure & invalid JSON -> NoAnswer
    let err_llm = ScriptedLlm::from_results(vec![Err("provider down".to_string())]);
    let no_ans1 =
        judge_findings_for_store(&deps, err_llm.as_ref(), project_id, store_id, now).await;
    assert_eq!(no_ans1.skipped, Some(FindingVerdictSkip::NoAnswer));
    let bad_llm = ScriptedLlm::answering(&["not valid json"]);
    let no_ans2 =
        judge_findings_for_store(&deps, bad_llm.as_ref(), project_id, store_id, now).await;
    assert_eq!(no_ans2.skipped, Some(FindingVerdictSkip::NoAnswer));

    // Valid LLM answer: F1 (Restricted order_number, sorted first!) = NotSensitive; F2 (email) = Confirm!
    let answer = json!({
        "findings": [
            {"ref": "F1", "verdict": "NotSensitive", "reason": "Team marked order_number not sensitive.", "precedent": ["P1"], "draft": "Internal order number"},
            {"ref": "F2", "verdict": "Confirm", "reason": "Field name and precedent confirm emails.", "precedent": ["P1"], "draft": null}
        ]
    })
    .to_string();

    // What somebody dismissed, or how many changes were made in this hour, cannot be read:
    // nothing is confirmed without asking then (#18860).
    let dismissed_and_unreadable = format!(
        r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "kind", "work",
               "safety", "status", "title", "plan", "planKey", "planFingerprint", "riskScore",
               "autonomy", "dataStoreId")
           VALUES (gen_random_uuid(), 1, '{{project}}', 'ConfirmFindings', 'Judge',
               'RecordsJudgement', 'Dismissed', 'Confirm 1 finding', '{{"findings": 1e999}}'::jsonb,
               'dismissed', '0000000000000000', 0, 'Suggest', '{store_id}')"#
    );
    for (unread, read_again) in [
        (
            dismissed_and_unreadable.as_str(),
            r#"DELETE FROM "DataSecurityAiProposal" WHERE "planKey" = 'dismissed'"#,
        ),
        (
            r#"ALTER TABLE "DataSecurityAiProposal" ALTER "appliedAt" TYPE text"#,
            r#"ALTER TABLE "DataSecurityAiProposal" ALTER "appliedAt" TYPE timestamptz
               USING "appliedAt"::timestamptz"#,
        ),
    ] {
        platform.run(&[unread]).await?;
        let llm = ScriptedLlm::answering(&[&answer]);
        let kept = judge_findings_for_store(&deps, llm.as_ref(), project_id, store_id, now).await;
        assert_eq!((kept.judged, kept.confirmed_on_its_own), (2, 0), "{unread}");
        let judge_again = format!(
            r#"UPDATE "DataStoreFinding" SET "aiVerdictInputHash" = NULL
               WHERE "dataStoreId" = '{store_id}'"#
        );
        platform.run(&[read_again, &judge_again]).await?;
    }

    let ok_llm = ScriptedLlm::answering(&[&answer]);
    let done = judge_findings_for_store(&deps, ok_llm.as_ref(), project_id, store_id, now).await;
    assert_eq!(done.waiting, 2);
    assert_eq!(done.judged, 2);
    assert_eq!(done.confirmed_on_its_own, 1);

    // Re-running with same facts sees unchanged (f_order still waits, f_email now confirmed!)
    let rerun =
        judge_findings_for_store(&deps, dummy_llm.as_ref(), project_id, store_id, now).await;
    assert_eq!(rerun.waiting, 1);
    assert_eq!(rerun.unchanged, 1);
    assert_eq!(rerun.judged, 0);

    // Direct apply_confirm_findings + undo_confirm_findings (invalid plan, AI apply/undo, already-decided skip)
    let root = InteractionProps::root();
    let ai_maker = Maker {
        service: deps.service.as_ref(),
        pool: &platform.pool,
        project_id,
        props: &root,
        user_id: "",
    };
    assert!(apply_confirm_findings(&ai_maker, None, now).await.is_err());
    assert!(apply_confirm_findings(
        &ai_maker,
        Some(&json!({"dataStoreId": "bad", "findings": [{"findingId": f_order.to_string()}]})),
        now
    )
    .await
    .is_err());

    let confirm_plan = json!({
        "dataStoreId": store_id.to_string(),
        "storeName": "Orders PG",
        "findings": [
            {"findingId": f_order.to_string(), "dataTypeId": "credit-card-number", "dataTypeName": "Credit Card", "location": "public.orders.order_number", "reason": "ok"},
            {"findingId": f_email.to_string(), "dataTypeId": "email-address", "dataTypeName": "Email", "location": "public.customers.email", "reason": "already confirmed"}
        ]
    });
    let applied = apply_confirm_findings(&ai_maker, Some(&confirm_plan), now).await?;
    assert!(applied
        .summary_markdown
        .contains("Confirmed, and counted as High"));
    // Second apply finds all already decided
    let applied2 = apply_confirm_findings(&ai_maker, Some(&confirm_plan), now).await?;
    assert!(applied2.summary_markdown.contains("decided already"));

    // Undo AI confirmation resets confidence to Low
    let undone = undo_confirm_findings(&ai_maker, Some(&applied.result)).await?;
    assert!(undone.contains("taken back"));
    let undone2 = undo_confirm_findings(&ai_maker, Some(&applied.result)).await?;
    assert!(undone2.contains("decided since"));

    Ok(())
}

// ============================================================================
// Test 2: fix_verification/telemetry_leak_watch.rs + telemetry_leak_reads.rs
// ============================================================================

#[tokio::test]
async fn telemetry_leak_watch_and_reads_verify_ship_regress_and_come_back() -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.clone().ok_or("service")?;
    let verifier = FixProductionVerifier::new(platform.pool.clone(), service, ch.clone());
    let now = Utc::now();
    let merged_at = now - Duration::hours(30);
    let deployed_at = now - Duration::hours(26) - Duration::minutes(15);

    // 1. Pure helpers in telemetry_leak_watch & telemetry_leak_reads
    let sample_store = TelemetryLeakFixStore {
        data_store_id: Uuid::new_v4().to_string(),
        kind: kind::TELEMETRY_LOGS.to_string(),
        issue_ids: vec![Uuid::new_v4().to_string()],
        places: vec![
            TelemetryLeakFixPlace {
                finding_id: Uuid::new_v4().to_string(),
                data_type_id: "email-address".to_string(),
                location: "body".to_string(),
                scrub_rule_ids: vec!["r1".to_string(), "r1".to_string()],
                last_seen_at: None,
                metric_rule: None,
                is_found_by_model: None,
            },
            TelemetryLeakFixPlace {
                finding_id: Uuid::new_v4().to_string(),
                data_type_id: "email-address".to_string(),
                location: "attributes.user.email".to_string(),
                scrub_rule_ids: Vec::new(),
                last_seen_at: None,
                metric_rule: None,
                is_found_by_model: None,
            },
        ],
        records_before: 10,
        records_before_hour: None,
    };
    assert_eq!(rule_ids_of(std::slice::from_ref(&sample_store)), vec!["r1"]);
    assert_eq!(uncovered_places_of(&sample_store).len(), 1);
    let bs_pure = TelemetryLeakFixBaseline {
        service_id: Uuid::new_v4().to_string(),
        stores: vec![sample_store.clone()],
        task_id: None,
        values_changed_before: 5,
        from: (merged_at - Duration::days(7)).to_rfc3339_opts(SecondsFormat::Millis, true),
        to: merged_at.to_rfc3339_opts(SecondsFormat::Millis, true),
    };
    assert_eq!(issue_ids_of(&bs_pure).len(), 1);
    assert_eq!(finding_ids_of(&bs_pure).len(), 2);
    assert_eq!(
        places_by_source(kind::TELEMETRY_LOGS, &uncovered_places_of(&sample_store)).len(),
        1
    );

    let vc_rows = vec![
        ScrubRuleValueCountRow {
            scrub_rule_id: "r1".to_string(),
            service_id: "svc-1".to_string(),
            service_version: "1.0.0".to_string(),
            hour: Some(now - Duration::hours(2)),
            value_count: 5,
            last_changed_at: Some(now - Duration::minutes(30)),
        },
        ScrubRuleValueCountRow {
            scrub_rule_id: "r1".to_string(),
            service_id: "svc-1".to_string(),
            service_version: "1.0.1".to_string(),
            hour: Some(now - Duration::hours(1)),
            value_count: 9,
            last_changed_at: Some(now - Duration::minutes(10)),
        },
        ScrubRuleValueCountRow {
            scrub_rule_id: "r1".to_string(),
            service_id: "other".to_string(),
            service_version: "1.0.0".to_string(),
            hour: Some(now),
            value_count: 100,
            last_changed_at: Some(now),
        },
    ];
    let picked = pick_value_count_rows(&vc_rows, "svc-1", now - Duration::minutes(90), None);
    let summed = sum_value_count_rows(&picked);
    assert_eq!(summed.values_changed, 14);
    assert_eq!(summed.versions, vec!["1.0.1", "1.0.0"]);

    // 2. Missing issue -> verify_telemetry_leak settles Unverifiable
    let linked_missing = Uuid::new_v4();
    let dummy_issue = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Checkout', 'checkout')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    let log_store_id = Uuid::new_v4();
    let met_store_id = Uuid::new_v4();
    for (sid, k, name) in [
        (log_store_id, kind::TELEMETRY_LOGS, "Checkout Logs"),
        (met_store_id, kind::TELEMETRY_METRICS, "Checkout Metrics"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId", "isArchived")
               VALUES ($1, 1, $2, $3, $4, $5, $6, false)"#,
        )
        .bind(sid).bind(project_id).bind(name)
        .bind(telemetry_store_key(&svc_id.to_string(), k)).bind(k).bind(svc_id)
        .execute(&platform.pool).await?;
    }
    let issue_log = Uuid::new_v4();
    let issue_met = Uuid::new_v4();
    for (iid, sid, title) in [
        (issue_log, log_store_id, "Email in Checkout logs"),
        (issue_met, met_store_id, "Email in Checkout metrics"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "status", "severity", "riskScore")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Open', 'High', 80)"#,
        )
        .bind(iid).bind(project_id).bind(sid).bind(format!("ik:{iid}"))
        .bind(SENSITIVE_DATA_IN_TELEMETRY).bind(title)
        .execute(&platform.pool).await?;
    }

    // Missing issue on linked PR -> Unverifiable
    let mut fix_missing = FollowedFix {
        id: linked_missing,
        project_id,
        ai_run_id: None,
        data_security_issue_id: Some(dummy_issue),
        created_by_user_id: None,
        code_repository_id: None,
        created_at: Some(merged_at),
        merge_commit_sha: Some("abc1234".to_string()),
        merged_at: Some(merged_at),
        production_status: Some(FixProductionStatus::AwaitingDeploy.as_str().to_string()),
        production_status_at: None,
        production_summary: None,
        production_check: Some(FixProductionCheck::TelemetryLeak.as_str().to_string()),
        production_baseline: Map::new(),
        pull_request_number: Some(42),
        pull_request_url: Some("https://github.com/acme/app/pull/42".to_string()),
        deployed_at: None,
        deployed_version: None,
        deployed_commit_sha: None,
        repo_organization_name: Some("acme".to_string()),
        repo_name: Some("app".to_string()),
        repository: None,
        linked_fix_shown_written: false,
    };
    let mut run = VerifierRun::new(now);
    verify_telemetry_leak(&verifier, &mut fix_missing, &mut run).await?;
    assert_eq!(
        fix_missing.production_status.as_deref(),
        Some(FixProductionStatus::Unverifiable.as_str())
    );

    // 3. Seed covering LogScrubRule + MetricPipelineRule (RedactAttribute) + findings (1 covered, 1 uncovered, 1 metric redacted)
    let scrub_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LogScrubRule" ("_id", "version", "projectId", "serviceId", "name", "patternType", "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder")
           VALUES ($1, 1, $2, $3, 'Mask emails', 'email', 'mask', 'body', true, 0)"#,
    )
    .bind(scrub_rule_id).bind(project_id).bind(svc_id)
    .execute(&platform.pool).await?;

    let metric_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MetricPipelineRule" ("_id", "version", "projectId", "serviceId", "name", "ruleType", "addAttributeKey", "redactReplacement", "filterCondition", "filters", "isEnabled", "sortOrder")
           VALUES ($1, 1, $2, $3, 'Redact email attr', 'RedactAttribute', 'user.email', $4, 'All', '[]'::jsonb, true, 0)"#,
    )
    .bind(metric_rule_id).bind(project_id).bind(svc_id).bind(METRIC_REDACT_REPLACEMENT)
    .execute(&platform.pool).await?;

    let f_covered = Uuid::new_v4();
    let f_uncovered = Uuid::new_v4();
    let f_metric = Uuid::new_v4();
    for (fid, sid, loc, scrubbed) in [
        (f_covered, log_store_id, "body", true),
        (
            f_uncovered,
            log_store_id,
            "attributes.customer.email",
            false,
        ),
        (f_metric, met_store_id, "attributes.user.email", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName",
                   "dataCategory", "sensitivity", "location", "locationKind", "confidence", "matchCount", "valueCount",
                   "isScrubbed", "isSuppressed", "isConfirmed", "isAiSuggested", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, 'email-address', 'Email Address', 'Contact and identity', 'Confidential', $5, 'Body', 'High', 10, 20, $6, false, false, false, $7)"#,
        )
        .bind(fid).bind(project_id).bind(sid).bind(format!("fk:{fid}")).bind(loc).bind(scrubbed).bind(merged_at - Duration::minutes(30))
        .execute(&platform.pool).await?;
    }

    // Seed ClickHouse pre-merge traffic + scrub rule count + post-deploy clean traffic for version "2.0.0"
    let svc_str = svc_id.to_string();
    store_ch(
        &ch,
        "LogItemV3",
        &[
            // Pre-merge leaky log
            json!({
                "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
                "time": format_clickhouse_datetime64(merged_at - Duration::minutes(20)),
                "timeUnixNano": 1u64, "severityText": "INFO", "severityNumber": 9,
                "attributes": {"customer.email": "alice@acme.io", "resource.service.version": "1.0.0"},
                "body": "Contact alice@acme.io", "traceId": "t1", "spanId": "s1",
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
            }),
            // Post-deploy CLEAN logs on version "2.0.0" (more traffic than pre-merge)
            json!({
                "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
                "time": format_clickhouse_datetime64(deployed_at + Duration::hours(2)),
                "timeUnixNano": 2u64, "severityText": "INFO", "severityNumber": 9,
                "attributes": {"customer.email": "clean-no-email", "resource.service.version": "2.0.0"},
                "body": "Order processed cleanly", "traceId": "t2", "spanId": "s2",
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
            }),
            json!({
                "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
                "time": format_clickhouse_datetime64(deployed_at + Duration::hours(3)),
                "timeUnixNano": 3u64, "severityText": "INFO", "severityNumber": 9,
                "attributes": {"customer.email": "clean-again", "resource.service.version": "2.0.0"},
                "body": "Order processed cleanly 2", "traceId": "t3", "spanId": "s3",
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
            }),
        ],
    )
    .await?;

    store_ch(
        &ch,
        "MetricItemV3",
        &[
            json!({
                "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
                "time": format_clickhouse_datetime64(merged_at - Duration::minutes(20)),
                "timeUnixNano": 1u64, "name": "orders.total", "metricPointType": "Sum",
                "attributes": {"user.email": METRIC_REDACT_REPLACEMENT, "resource.service.version": "1.0.0"},
                "attributeKeys": ["user.email", "resource.service.version"], "value": 1.0,
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
            }),
            json!({
                "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
                "time": format_clickhouse_datetime64(deployed_at + Duration::hours(2)),
                "timeUnixNano": 2u64, "name": "orders.total", "metricPointType": "Sum",
                "attributes": {"user.email": "ok", "resource.service.version": "2.0.0"},
                "attributeKeys": ["user.email", "resource.service.version"], "value": 1.0,
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
            }),
        ],
    )
    .await?;

    store_ch(
        &ch,
        "ScrubRuleValueCountV1",
        &[json!({
            "projectId": platform.project,
            "scrubRuleId": scrub_rule_id.to_string(),
            "serviceId": svc_str,
            "serviceVersion": "1.0.0",
            "hour": format_clickhouse_datetime(merged_at - Duration::hours(1)),
            "valueCount": 7u64,
            "lastChangedAt": format_clickhouse_datetime64(merged_at - Duration::minutes(15)),
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
        })],
    )
    .await?;

    // Check read_baseline directly!
    let target = DataSecurityFixTargetRead {
        check: FixProductionCheck::TelemetryLeak,
        issue_ids: vec![issue_log, issue_met],
        task_id: None,
        asked_by_user_id: None,
    };
    let baseline = read_baseline(&platform.pool, &ch, project_id, &target, merged_at, now)
        .await
        .map_err(|e| format!("read_baseline err: {e}"))?
        .map_err(|v| format!("unexpected unverifiable: {:?}", v.summary))?;
    assert_eq!(baseline.service_id, svc_str);
    assert_eq!(baseline.stores.len(), 2);
    assert_eq!(baseline.values_changed_before, 7);
    assert!(
        count_records(
            &ch,
            project_id,
            kind::TELEMETRY_LOGS,
            Some(TelemetrySampleSource::Logs),
            &svc_str,
            deployed_at,
            now,
            Some("2.0.0"),
        )
        .await?
            >= 2
    );
    let vc_direct = read_values_changed(
        &ch,
        project_id,
        &svc_str,
        &[scrub_rule_id.to_string()],
        merged_at - Duration::hours(2),
        Some(merged_at),
        None,
    )
    .await?;
    assert_eq!(vc_direct.values_changed, 7);

    // 4. Full verify_telemetry_leak with linked PR row + shipped Deployment -> Verified -> mark_fixed!
    let linked_pr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssuePullRequest" ("_id", "version", "projectId", "dataSecurityIssueId",
               "pullRequestUrl", "pullRequestNumber", "productionCheck", "productionStatus", "mergedAt", "mergeCommitSha")
           VALUES ($1, 1, $2, $3, 'https://github.com/acme/app/pull/99', 99, 'TelemetryLeak', 'Pending', $4, 'deadbeef')"#,
    )
    .bind(linked_pr_id).bind(project_id).bind(issue_log).bind(merged_at)
    .execute(&platform.pool).await?;

    let mut fix = FollowedFix {
        id: linked_pr_id,
        project_id,
        ai_run_id: None,
        data_security_issue_id: Some(issue_log),
        created_by_user_id: None,
        code_repository_id: None,
        created_at: Some(merged_at),
        merge_commit_sha: Some("deadbeef".to_string()),
        merged_at: Some(merged_at),
        production_status: Some(FixProductionStatus::Watching.as_str().to_string()),
        production_status_at: None,
        production_summary: None,
        production_check: Some(FixProductionCheck::TelemetryLeak.as_str().to_string()),
        production_baseline: Map::new(),
        pull_request_number: Some(99),
        pull_request_url: Some("https://github.com/acme/app/pull/99".to_string()),
        deployed_at: Some(deployed_at),
        deployed_version: Some("2.0.0".to_string()),
        deployed_commit_sha: Some("deadbeef".to_string()),
        repo_organization_name: Some("acme".to_string()),
        repo_name: Some("app".to_string()),
        repository: None,
        linked_fix_shown_written: false,
    };
    let shipped = ShippedFix {
        deployed_at,
        deployed_version: Some("2.0.0".to_string()),
        deployed_commit_sha: Some("deadbeef".to_string()),
        is_new: false,
    };
    let measured = measure(&verifier, &fix, &baseline, &shipped, now).await?;
    assert_eq!(measured.values_changed, 0);
    assert_eq!(measured.records_with_data, 0);

    // Run verify_telemetry_leak -> captures baseline, verifies deployed fix, marks issue FixedInCode!
    let mut run2 = VerifierRun::new(now);
    verify_telemetry_leak(&verifier, &mut fix, &mut run2).await?;
    assert_eq!(
        fix.production_status.as_deref(),
        Some(FixProductionStatus::Verified.as_str())
    );
    let issue_status: (String, Option<String>) = sqlx::query_as(
        r#"SELECT "status", "resolution" FROM "DataSecurityIssue" WHERE "_id" = $1"#,
    )
    .bind(issue_log)
    .fetch_one(&platform.pool)
    .await?;
    assert_eq!(issue_status.0, "Resolved");
    assert_eq!(issue_status.1.as_deref(), Some("FixedInCode"));

    // 5. watch_verified_fixes: simulate regression coming back via (a) ScrubRuleValueCountV1 after verified_at,
    //    and (b) scanner lastSeenAt > fixedAt -> mark_came_back!
    let later = now + Duration::hours(2);
    store_ch(
        &ch,
        "ScrubRuleValueCountV1",
        &[json!({
            "projectId": platform.project,
            "scrubRuleId": scrub_rule_id.to_string(),
            "serviceId": svc_str,
            "serviceVersion": "2.1.0",
            "hour": format_clickhouse_datetime(later - Duration::minutes(30)),
            "valueCount": 4u64,
            "lastChangedAt": format_clickhouse_datetime64(later - Duration::minutes(10)),
            "retentionDate": format_clickhouse_datetime(later + Duration::days(15)),
        })],
    )
    .await?;
    let mut run_watch = VerifierRun::new(later);
    watch_verified_fixes(&verifier, &mut run_watch, Instant::now(), &|| false).await;

    let regressed_details: Option<Value> = sqlx::query_scalar(
        r#"SELECT "resolutionDetails" FROM "DataSecurityIssue" WHERE "_id" = $1"#,
    )
    .bind(issue_log)
    .fetch_one(&platform.pool)
    .await?;
    assert!(regressed_details
        .as_ref()
        .and_then(|v| v.get("regression"))
        .is_some());

    // Also test metric RedactAttribute + scanner lastSeenAt > fixedAt branches of watch_verified_fix!
    let met_fix_id = Uuid::new_v4();
    let met_verified_at = now - Duration::hours(1);
    sqlx::query(
        r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved', "resolution" = 'FixedInCode',
               "resolutionDetails" = $2 WHERE "_id" = $1"#,
    )
    .bind(issue_met)
    .bind(json!({
        "at": met_verified_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "fix": {"pullRequestId": met_fix_id.to_string(), "pullRequestNumber": 100},
    }))
    .execute(&platform.pool)
    .await?;
    store_ch(
        &ch,
        "MetricItemV3",
        &[json!({
            "projectId": platform.project, "primaryEntityId": svc_str, "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(now - Duration::minutes(10)),
            "timeUnixNano": 9u64, "name": "orders.total", "metricPointType": "Sum",
            "attributes": {"user.email": METRIC_REDACT_REPLACEMENT, "resource.service.version": "2.2.0"},
            "attributeKeys": ["user.email", "resource.service.version"], "value": 1.0,
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(), "createdAt": format_clickhouse_datetime(now),
        })],
    )
    .await?;
    let met_baseline = TelemetryLeakFixBaseline {
        service_id: svc_str.clone(),
        stores: vec![TelemetryLeakFixStore {
            data_store_id: met_store_id.to_string(),
            kind: kind::TELEMETRY_METRICS.to_string(),
            issue_ids: vec![issue_met.to_string()],
            places: vec![TelemetryLeakFixPlace {
                finding_id: f_metric.to_string(),
                data_type_id: "email-address".to_string(),
                location: "attributes.user.email".to_string(),
                scrub_rule_ids: Vec::new(),
                last_seen_at: None,
                metric_rule: Some(TelemetryLeakFixMetricRule {
                    id: metric_rule_id.to_string(),
                    rule_type: METRIC_RULE_REDACT_ATTRIBUTE.to_string(),
                    replacement: Some(METRIC_REDACT_REPLACEMENT.to_string()),
                }),
                is_found_by_model: None,
            }],
            records_before: 1,
            records_before_hour: None,
        }],
        task_id: None,
        values_changed_before: 0,
        from: met_verified_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        to: now.to_rfc3339_opts(SecondsFormat::Millis, true),
    };
    watch_verified_fix(&verifier, met_fix_id, project_id, &met_baseline, now).await?;
    let met_details: Option<Value> = sqlx::query_scalar(
        r#"SELECT "resolutionDetails" FROM "DataSecurityIssue" WHERE "_id" = $1"#,
    )
    .bind(issue_met)
    .fetch_one(&platform.pool)
    .await?;
    assert!(met_details
        .as_ref()
        .and_then(|v| v.get("regression"))
        .is_some());

    // And test scanner-seen-again branch (`lastSeenAt > fixedAt` with no scrub/metric rule)
    let seen_fix_id = Uuid::new_v4();
    sqlx::query(
        r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved', "resolution" = 'FixedInCode',
               "resolutionDetails" = $2 WHERE "_id" = $1"#,
    )
    .bind(issue_log)
    .bind(json!({
        "at": met_verified_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "fix": {"pullRequestId": seen_fix_id.to_string(), "pullRequestNumber": 101},
    }))
    .execute(&platform.pool)
    .await?;
    sqlx::query(
        r#"UPDATE "DataStoreFinding" SET "fixedAt" = $2, "lastSeenAt" = $3 WHERE "_id" = $1"#,
    )
    .bind(f_uncovered)
    .bind(met_verified_at)
    .bind(now - Duration::minutes(5))
    .execute(&platform.pool)
    .await?;
    let seen_baseline = TelemetryLeakFixBaseline {
        service_id: svc_str.clone(),
        stores: vec![TelemetryLeakFixStore {
            data_store_id: log_store_id.to_string(),
            kind: kind::TELEMETRY_LOGS.to_string(),
            issue_ids: vec![issue_log.to_string()],
            places: vec![TelemetryLeakFixPlace {
                finding_id: f_uncovered.to_string(),
                data_type_id: "email-address".to_string(),
                location: "attributes.customer.email".to_string(),
                scrub_rule_ids: Vec::new(),
                last_seen_at: None,
                metric_rule: None,
                is_found_by_model: None,
            }],
            records_before: 1,
            records_before_hour: None,
        }],
        task_id: None,
        values_changed_before: 0,
        from: met_verified_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        to: now.to_rfc3339_opts(SecondsFormat::Millis, true),
    };
    watch_verified_fix(&verifier, seen_fix_id, project_id, &seen_baseline, now).await?;
    let seen_details: Option<Value> = sqlx::query_scalar(
        r#"SELECT "resolutionDetails" FROM "DataSecurityIssue" WHERE "_id" = $1"#,
    )
    .bind(issue_log)
    .fetch_one(&platform.pool)
    .await?;
    assert!(seen_details
        .as_ref()
        .and_then(|v| v.get("regression"))
        .is_some());

    Ok(())
}

// ============================================================================
// Test 3: exposure/reader.rs + exposure/s3_access_logs.rs
// ============================================================================

#[derive(Debug)]
struct FakeS3LogReader {
    target: Result<Option<S3LoggingTarget>, String>,
    pages: Vec<Result<S3LogListPage, String>>,
    objects: HashMap<String, Result<Vec<u8>, String>>,
}

#[async_trait]
impl S3LogReader for FakeS3LogReader {
    async fn read_logging_target(&self) -> Result<Option<S3LoggingTarget>, String> {
        self.target.clone()
    }

    async fn list_log_objects(
        &self,
        _bucket: &str,
        _prefix: &str,
        _start_after: Option<&str>,
        next_token: Option<&str>,
    ) -> Result<S3LogListPage, String> {
        let idx = next_token
            .and_then(|t| t.parse::<usize>().ok())
            .unwrap_or(0);
        self.pages
            .get(idx)
            .cloned()
            .unwrap_or_else(|| Ok(S3LogListPage::default()))
    }

    async fn read_log_object(
        &self,
        _bucket: &str,
        key: &str,
        _max_bytes: usize,
    ) -> Result<Vec<u8>, String> {
        self.objects
            .get(key)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()))
    }
}

#[tokio::test]
async fn exposure_reader_and_s3_access_logs_cover_scope_view_checklist_and_local_s3() -> TestResult
{
    // 1. Pure S3 access log parsing & tallying across all requester kinds, months, stops
    assert_eq!(
        connection_data_security_level(Some(&json!({"dataSecurity": "content"}))),
        "content"
    );
    assert_eq!(
        connection_data_security_level(Some(&json!({"dataSecurity": "configuration"}))),
        "configuration"
    );
    assert_eq!(connection_data_security_level(None), "off");
    for mon in [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ] {
        assert!(parse_s3_log_time(&format!("[15/{mon}/2025:12:30:00 +0000]")).is_some());
    }
    assert!(parse_s3_log_time("15/Feb/2025:12:30:00 -0500").is_some());
    assert!(parse_s3_log_time("[bad]").is_none());
    assert!(parse_s3_log_time("[15/Foo/2025:12:30:00 +0000]").is_none());
    assert!(parse_s3_log_time("[15/Jan/2025:12:30:00 +2500]").is_none());

    let fields = split_s3_log_fields(
        r#"owner bkt [15/Jan/2025:12:30:00 +0000] 1.2.3.4 - req REST.GET.OBJECT k "GET /k \"q\"" 200 - 128"#,
    );
    assert_eq!(fields.len(), 12);
    assert_eq!(fields[8], r#"GET /k "q""#);
    assert!(split_s3_log_fields("[unclosed").len() == 1);
    assert!(parse_s3_access_log_line("too short").is_none());
    assert!(parse_s3_access_log_line(
        "o b [15/Jan/2025:12:30:00 +0000] 1.2.3.4 - r OP k \"req\" abc - 10"
    )
    .is_none());

    assert_eq!(
        account_of_principal("arn:aws:iam::111122223333:role/App"),
        "111122223333"
    );
    assert_eq!(
        account_of_principal("arn:aws-us-gov:sts::444455556666:assumed-role/R/s"),
        "444455556666"
    );
    assert_eq!(account_of_principal("arn:aws:s3:::bucket"), "");
    assert_eq!(account_of_principal("not-an-arn"), "");

    let own_accts: HashSet<String> = ["111122223333".to_string()].into_iter().collect();
    let owner_hex = "a".repeat(64);
    let other_hex = "b".repeat(64);
    assert_eq!(
        classify_s3_requester("-", &owner_hex, &own_accts),
        S3RequesterKind::Anonymous
    );
    assert_eq!(
        classify_s3_requester("svc:cloudtrail.amazonaws.com", &owner_hex, &own_accts),
        S3RequesterKind::AwsService
    );
    assert_eq!(
        classify_s3_requester("arn:aws:iam::111122223333:user/u", &owner_hex, &own_accts),
        S3RequesterKind::Own
    );
    assert_eq!(
        classify_s3_requester("arn:aws:iam::999988887777:user/ext", &owner_hex, &own_accts),
        S3RequesterKind::Outside
    );
    assert_eq!(
        classify_s3_requester(&owner_hex, &owner_hex, &own_accts),
        S3RequesterKind::Own
    );
    assert_eq!(
        classify_s3_requester(&other_hex, &owner_hex, &own_accts),
        S3RequesterKind::Unknown
    );
    assert_eq!(
        classify_s3_requester("weird", &owner_hex, &own_accts),
        S3RequesterKind::Unknown
    );

    let ws = Utc
        .with_ymd_and_hms(2025, 3, 10, 10, 0, 0)
        .single()
        .ok_or("ws")?;
    let we = Utc
        .with_ymd_and_hms(2025, 3, 10, 14, 0, 0)
        .single()
        .ok_or("we")?;
    assert_eq!(s3_log_stamp(ws), "2025-03-10-10-00-00");
    assert!(s3_log_object_time("logs/2025-03-10-12-00-00-ABCD").is_some());
    assert!(s3_log_object_time("logs/not-a-stamp").is_none());
    assert!(is_s3_log_object_past_window(
        "logs/2025-03-12-00-00-00-ABCD",
        we
    ));
    assert!(!is_s3_log_object_past_window(
        "logs/2025-03-10-15-00-00-ABCD",
        we
    ));

    let unpart = s3_log_listing(
        &S3LoggingTarget {
            bucket: "logs-bkt".to_string(),
            prefix: "s3/".to_string(),
            is_partitioned: false,
        },
        "111122223333",
        "us-east-1",
        "data-bkt",
        ws,
        we,
    );
    assert_eq!(unpart.len(), 1);
    let part = s3_log_listing(
        &S3LoggingTarget {
            bucket: "logs-bkt".to_string(),
            prefix: "s3/".to_string(),
            is_partitioned: true,
        },
        "111122223333",
        "us-east-1",
        "data-bkt",
        ws,
        we,
    );
    assert!(
        part.len() >= 2
            && part[0]
                .prefix
                .contains("111122223333/us-east-1/data-bkt/2025/03/10/")
    );

    assert!(read_s3_logging_target("<BucketLoggingStatus/>").is_none());
    let parsed_tgt = read_s3_logging_target(
        "<BucketLoggingStatus><LoggingEnabled><TargetBucket>logs-bkt</TargetBucket><TargetPrefix>p/</TargetPrefix><TargetObjectKeyFormat><PartitionedPrefix/></TargetObjectKeyFormat></LoggingEnabled></BucketLoggingStatus>",
    )
    .ok_or("target")?;
    assert!(parsed_tgt.is_partitioned);

    // Exercise AccessLogTally + read_s3_access_logs_for_window (complete, file limit, byte limit, error cases)
    let log_text = [
        format!("{owner_hex} data-bkt [10/Mar/2025:11:00:00 +0000] 203.0.113.10 - r1 REST.GET.OBJECT a.csv \"GET\" 200 - 500"),
        format!("{owner_hex} data-bkt [10/Mar/2025:11:05:00 +0000] 10.0.0.1 arn:aws:iam::999988887777:role/Ext r2 REST.GET.OBJECT b.csv \"GET\" 206 - 300"),
        format!("{owner_hex} data-bkt [10/Mar/2025:11:06:00 +0000] 10.0.0.1 arn:aws:iam::999988887777:role/Ext r3 REST.GET.OBJECT c.csv \"GET\" 200 - 200"),
        format!("{owner_hex} data-bkt [10/Mar/2025:11:07:00 +0000] 10.0.0.2 - r4 REST.GET.BUCKET - \"GET\" 200 - 0"),
        format!("{owner_hex} data-bkt [10/Mar/2025:11:08:00 +0000] 10.0.0.3 svc:athena.amazonaws.com r5 REST.GET.OBJECT a.csv \"GET\" 200 - 100"),
        format!("{owner_hex} data-bkt [10/Mar/2025:11:09:00 +0000] 10.0.0.4 {other_hex} r6 REST.GET.OBJECT d.csv \"GET\" 200 - 50"),
        format!("{owner_hex} data-bkt [10/Mar/2025:11:10:00 +0000] 10.0.0.5 {owner_hex} r7 REST.GET.OBJECT e.csv \"GET\" 200 - 25"),
        format!("{owner_hex} data-bkt [10/Mar/2025:11:11:00 +0000] 10.0.0.5 - r8 REST.GET.OBJECT x.csv \"GET\" 403 - 0"),
        format!("{owner_hex} other-bkt [10/Mar/2025:11:11:00 +0000] 10.0.0.5 - r9 REST.GET.OBJECT x.csv \"GET\" 200 - 99"),
        format!("{owner_hex} data-bkt [10/Mar/2025:09:00:00 +0000] 10.0.0.5 - r10 REST.GET.OBJECT x.csv \"GET\" 200 - 99"),
    ]
    .join("\n");
    let mut tally = AccessLogTally::new("data-bkt".to_string(), ws, we, own_accts.clone());
    tally.add_file(&log_text);
    let summary = tally.to_read(
        we,
        "s3://logs-bkt/p/".to_string(),
        ws.to_rfc3339(),
        we.to_rfc3339(),
        true,
        None,
        None,
    );
    assert_eq!(summary.anonymous.reads, 1);
    assert_eq!(summary.outside.reads, 2);
    assert_eq!(summary.outside_accounts, 1);
    assert_eq!(summary.services.reads, 1);
    assert_eq!(summary.unknown.reads, 1);
    assert_eq!(summary.own.reads, 1);
    assert_eq!(summary.listings_from_outside, 1);

    // Stop because max_files & max_bytes & target=None & logging error & list error
    let fake_cap = FakeS3LogReader {
        target: Ok(Some(S3LoggingTarget {
            bucket: "logs-bkt".to_string(),
            prefix: "p/".to_string(),
            is_partitioned: false,
        })),
        pages: vec![Ok(S3LogListPage {
            keys: vec![
                "p/2025-03-10-11-00-00-A".to_string(),
                "p/2025-03-10-11-30-00-B".to_string(),
            ],
            next_token: None,
        })],
        objects: HashMap::from([
            (
                "p/2025-03-10-11-00-00-A".to_string(),
                Ok(log_text.as_bytes().to_vec()),
            ),
            (
                "p/2025-03-10-11-30-00-B".to_string(),
                Ok(log_text.as_bytes().to_vec()),
            ),
        ]),
    };
    let capped_files = read_s3_access_logs_for_window(
        WindowLogReadParams {
            reader: &fake_cap,
            source_bucket: "data-bkt",
            source_account_id: "111122223333",
            source_region: "us-east-1",
            window_start: ws,
            window_end: we,
            own_account_ids: own_accts.clone(),
            limits: S3LogReadLimits {
                deadline_at: we.timestamp_millis() + 60_000,
                max_files: 1,
                max_bytes: 1_000_000,
                max_bytes_per_file: 100_000,
                concurrency: 1,
            },
        },
        || we,
    )
    .await;
    assert_eq!(capped_files.stopped_because, Some(LogStop::FileLimit));

    let capped_bytes = read_s3_access_logs_for_window(
        WindowLogReadParams {
            reader: &fake_cap,
            source_bucket: "data-bkt",
            source_account_id: "111122223333",
            source_region: "us-east-1",
            window_start: ws,
            window_end: we,
            own_account_ids: own_accts.clone(),
            limits: S3LogReadLimits {
                deadline_at: we.timestamp_millis() + 60_000,
                max_files: 10,
                max_bytes: 10,
                max_bytes_per_file: 100_000,
                concurrency: 1,
            },
        },
        || we,
    )
    .await;
    assert_eq!(capped_bytes.stopped_because, Some(LogStop::ByteLimit));

    let fake_off = FakeS3LogReader {
        target: Ok(None),
        pages: Vec::new(),
        objects: HashMap::new(),
    };
    let off_res = read_s3_access_logs_for_window(
        WindowLogReadParams {
            reader: &fake_off,
            source_bucket: "data-bkt",
            source_account_id: "111122223333",
            source_region: "us-east-1",
            window_start: ws,
            window_end: we,
            own_account_ids: own_accts.clone(),
            limits: PERSON_LOG_READ_LIMITS.with_deadline_from(we.timestamp_millis()),
        },
        || we,
    )
    .await;
    assert_eq!(off_res.reason, Some(LogUnreadReason::LoggingOff));

    // 2. Local mock AWS STS + S3 server for live `read_access_logs` + live PG/CH `exposure::reader`
    let log_text_clone = log_text.clone();
    let app = Router::new()
        .route(
            "/aws/sts/{region}/",
            any(|body: Bytes| async move {
                let text = String::from_utf8_lossy(&body);
                if text.contains("Policy=") || !text.contains("ExternalId=") {
                    return (
                        StatusCode::FORBIDDEN,
                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>ExtId</Message></Error></ErrorResponse>",
                    );
                }
                (
                    StatusCode::OK,
                    "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
                     <AccessKeyId>AKIA1</AccessKeyId><SecretAccessKey>SEC1</SecretAccessKey>\
                     <SessionToken>TOK1</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration>\
                     </Credentials></AssumeRoleResult></AssumeRoleResponse>",
                )
            }),
        )
        .route(
            "/aws/s3/{region}/{bucket}",
            any(move |Path((_r, bucket)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>| async move {
                if q.contains_key("logging") {
                    return (
                        StatusCode::OK,
                        "<BucketLoggingStatus><LoggingEnabled><TargetBucket>logs-bkt</TargetBucket><TargetPrefix>p/</TargetPrefix></LoggingEnabled></BucketLoggingStatus>",
                    )
                        .into_response();
                }
                if bucket == "logs-bkt" && q.get("list-type").map(String::as_str) == Some("2") {
                    if q.get("continuation-token").map(String::as_str) == Some("tok2") {
                        return (
                            StatusCode::OK,
                            "<ListBucketResult><EncodingType>url</EncodingType><IsTruncated>false</IsTruncated>\
                             <Contents><Key>p/2025-03-15-00-00-00-PAST</Key></Contents></ListBucketResult>",
                        )
                            .into_response();
                    }
                    return (
                        StatusCode::OK,
                        "<ListBucketResult><EncodingType>url</EncodingType><IsTruncated>true</IsTruncated><NextContinuationToken>tok2</NextContinuationToken>\
                         <Contents><Key>p/2025-03-10-11-00-00-A</Key></Contents></ListBucketResult>",
                    )
                        .into_response();
                }
                (StatusCode::NOT_FOUND, "").into_response()
            }),
        )
        .route(
            "/aws/s3/{region}/{bucket}/{*key}",
            any(move |Path((_r, _b, _k)): Path<(String, String, String)>| {
                let body = log_text_clone.clone();
                async move { (StatusCode::OK, body).into_response() }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clouds = Arc::new(Clouds::local(&format!("http://{addr}"), test_aws_keys())?);

    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) =
        Platform::start_full(Some(ch.clone()), None, None, Some(Arc::clone(&clouds))).await?
    else {
        server.abort();
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.as_ref().ok_or("service")?;
    let root = InteractionProps::root();

    // Permissions helpers
    let viewer_id = Uuid::new_v4();
    let full_reader = props_with_perms(
        platform.project,
        viewer_id,
        &[
            "ReadSecurityCase",
            "ReadDataStore",
            "ReadDataStoreFinding",
            "ReadDataStoreAccess",
        ],
    );
    let partial_reader = props_with_perms(platform.project, viewer_id, &["ReadSecurityCase"]);
    assert!(may_read(&root) && may_read(&full_reader) && !may_read(&partial_reader));
    assert!(
        may_read_access(&root)
            && may_read_access(&full_reader)
            && !may_read_access(&partial_reader)
    );

    // Seed CloudConnection (content), CloudAccount, DataStore (S3 with logging on), DataStore (non-S3), SecurityCase, Issues, Feeds, Grants, Secrets, Tasks
    let conn_id = Uuid::new_v4();
    let enc_empty = ou_crypto::encrypt("{}", service.encryption_secret());
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2, 'AWS Content', 'aws', $3, $4, true)"#,
    )
    .bind(conn_id).bind(project_id)
    .bind(json!({"roleArn": "arn:aws:iam::111122223333:role/Read", "dataSecurity": "content"}))
    .bind(&enc_empty)
    .execute(&platform.pool).await?;

    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "provider", "accountId", "name", "cloudConnectionId")
           VALUES ($1, 1, $2, 'aws', '111122223333', 'Prod AWS', $3)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(conn_id)
    .execute(&platform.pool).await?;
    assert_eq!(
        connected_accounts(&platform.pool, project_id, "aws").await?,
        vec!["111122223333"]
    );

    let custom_dt_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityCustomDataType" ("_id", "version", "projectId", "name", "category", "sensitivity", "pattern", "isEnabled")
           VALUES ($1, 1, $2, 'Member Code', 'Contact and identity', 'Confidential', 'MEM-\\d{6}', true)"#,
    )
    .bind(custom_dt_id).bind(project_id).execute(&platform.pool).await?;
    let custom_dt_key = format!("custom:{custom_dt_id}");

    let s3_store_id = Uuid::new_v4();
    let pg_store_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "region",
               "environment", "sensitivity", "exposure", "isPublicByDesign", "posture", "dataTypeIds", "dataCategories",
               "subjectCountries", "estimatedRecords", "dataSubjects", "firstSeenAt", "providerResourceId",
               "cloudConnectionId", "cloudAccountNumber", "isArchived")
           VALUES ($1, 1, $2, 'data-bkt', 'aws:s3:data-bkt', $3, 'aws', 'eu-west-1', 'Production', 'Restricted', 'Public',
               false, $4, $5, $6, $7, 5000, $8, $9, 'arn:aws:s3:::data-bkt', $10, '111122223333', false)"#,
    )
    .bind(s3_store_id).bind(project_id).bind(kind::AWS_S3_BUCKET)
    .bind(json!({"accessLogging": true, "publicRead": true}))
    .bind(json!(["email-address", custom_dt_key]))
    .bind(json!(["Contact and identity"]))
    .bind(json!(["DE"]))
    .bind(json!(["Customers"]))
    .bind(ws - Duration::days(10))
    .bind(conn_id)
    .execute(&platform.pool).await?;

    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "isArchived")
           VALUES ($1, 1, $2, 'Orders PG', 'pg:orders', $3, false)"#,
    )
    .bind(pg_store_id).bind(project_id).bind(kind::POSTGRESQL)
    .execute(&platform.pool).await?;

    let case_id = Uuid::new_v4();
    let case_status_id = Uuid::new_v4();
    let case_priority_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "isNewStatus")
           VALUES ($1, 1, $2, 'New', $3, '#ef4444', 1, true)"#,
    )
    .bind(case_status_id).bind(project_id).bind(format!("new-{case_status_id}"))
    .execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order", "isMediumPriority")
           VALUES ($1, 1, $2, 'Medium', $3, '#eab308', 3, true)"#,
    )
    .bind(case_priority_id).bind(project_id).bind(format!("med-{case_priority_id}"))
    .execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId", "entities", "exposureAssessment")
           VALUES ($1, 1, $2, 'Public S3 Bucket', $3, $4, $5, $6)"#,
    )
    .bind(case_id).bind(project_id).bind(case_status_id).bind(case_priority_id)
    .bind(json!([{"type": "Data Store", "value": "data-store:aws:s3:data-bkt"}]))
    .bind(json!({"version": 1, "dataStoreId": pg_store_id.to_string(), "startedAt": ws.to_rfc3339()}))
    .execute(&platform.pool).await?;

    assert!(may_change(service, case_id, &root).await?);
    assert!(!may_change(service, case_id, &partial_reader).await?);
    assert!(!may_change(service, case_id, &full_reader).await?);
    assert!(read_scope(
        service,
        &platform.pool,
        project_id,
        case_id,
        &partial_reader
    )
    .await
    .is_err());
    assert!(
        read_scope(service, &platform.pool, project_id, Uuid::new_v4(), &root)
            .await
            .is_err()
    );

    let scope = read_scope(service, &platform.pool, project_id, case_id, &root).await?;
    assert_eq!(scope.stores.len(), 2); // entity store + stored assessment's store!
    assert!(!scope.stores[0].to_json().is_null());

    // Exposure issue + issue timeline + store response feed + grants + secret findings + ChangeEventV1 + checklist task
    let exp_issue_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "securityCaseId",
               "issueKey", "checkId", "title", "status", "severity", "firstDetectedAt", "resolvedAt")
           VALUES ($1, 1, $2, $3, $4, 'ik:exp', 'public-read', 'Bucket publicly readable', 'Resolved', 'Critical', $5, $6)"#,
    )
    .bind(exp_issue_id).bind(project_id).bind(s3_store_id).bind(case_id).bind(ws).bind(we)
    .execute(&platform.pool).await?;
    for (ev, at) in [("IssueOpened", ws), ("Resolved", we)] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssueFeed" ("_id", "version", "projectId", "dataSecurityIssueId",
                   "dataSecurityIssueFeedEventType", "feedInfoInMarkdown", "displayColor", "postedAt")
               VALUES ($1, 1, $2, $3, $4, 'event', '#ef4444', $5)"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(exp_issue_id).bind(ev).bind(at)
        .execute(&platform.pool).await?;
    }
    sqlx::query(
        r#"INSERT INTO "DataStoreFeed" ("_id", "version", "projectId", "dataStoreId",
               "dataStoreFeedEventType", "feedInfoInMarkdown", "displayColor", "postedAt")
           VALUES ($1, 1, $2, $3, 'ResponseActionTaken', 'Ran **Block public access** on bucket.', '#22c55e', $4)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(s3_store_id).bind(we)
    .execute(&platform.pool).await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreAccess" ("_id", "version", "projectId", "dataStoreId", "accessKey", "principal",
               "isExternal", "isPublic", "isSeenInTraces", "lastUsedAt")
           VALUES ($1, 1, $2, $3, 'ak:pub', '*', true, true, false, $4)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(s3_store_id).bind(ws + Duration::hours(1))
    .execute(&platform.pool).await?;
    let sec_fid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName",
               "dataCategory", "sensitivity", "location", "locationKind", "confidence", "matchCount", "valueCount", "isSuppressed", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, 'aws-access-key-id', 'AWS Access Key', 'Secrets and credentials', 'Restricted', 'keys.env', 'File', 'High', 1, 1, false, $5)"#,
    )
    .bind(sec_fid).bind(project_id).bind(s3_store_id).bind(format!("fk:{sec_fid}")).bind(ws)
    .execute(&platform.pool).await?;

    // Seed ChangeEventV1 in ClickHouse
    store_ch(
        &ch,
        "ChangeEventV1",
        &[json!({
            "projectId": platform.project,
            "time": format_clickhouse_datetime64(ws - Duration::minutes(10)),
            "timeUnixNano": 1u64,
            "eventId": Uuid::new_v4().to_string(),
            "eventType": "cloud.change",
            "title": "PutBucketPolicy",
            "attributes": {
                "oneuptime.change.source": "cloud",
                "oneuptime.cloud.operation": "s3:PutBucketPolicy",
                "cloud.provider": "aws",
                "cloud.account.id": "111122223333",
                "cloud.resource_id": "arn:aws:s3:::data-bkt"
            },
            "retentionDate": format_clickhouse_datetime(Utc::now() + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(Utc::now()),
        })],
    )
    .await?;

    // Live read_access_logs: all unread reasons + real local mock S3 read!
    let r_no_win = read_access_logs(
        &platform.pool,
        Some(&clouds),
        (service.encryption_secret(), None),
        project_id,
        s3_store_id,
        None,
        PERSON_LOG_READ_LIMITS,
        we,
    )
    .await;
    assert_eq!(r_no_win.reason, Some(LogUnreadReason::NoWindow));

    let win = Window {
        found_at: ws.to_rfc3339_opts(SecondsFormat::Millis, true),
        start: ws.to_rfc3339_opts(SecondsFormat::Millis, true),
        start_kind: WindowStartKind::Change,
        start_operation: Some("s3:PutBucketPolicy".to_string()),
        end: Some(we.to_rfc3339_opts(SecondsFormat::Millis, true)),
        end_kind: WindowEndKind::ResponseAction,
        end_operation: None,
        is_still_open: false,
        hours: 4,
        days: 0,
        earlier_periods: Vec::new(),
    };
    let r_pg = read_access_logs(
        &platform.pool,
        Some(&clouds),
        (service.encryption_secret(), None),
        project_id,
        pg_store_id,
        Some(&win),
        PERSON_LOG_READ_LIMITS,
        we,
    )
    .await;
    assert_eq!(r_pg.reason, Some(LogUnreadReason::NotSupported));
    let r_missing = read_access_logs(
        &platform.pool,
        Some(&clouds),
        (service.encryption_secret(), None),
        project_id,
        Uuid::new_v4(),
        Some(&win),
        PERSON_LOG_READ_LIMITS,
        we,
    )
    .await;
    assert_eq!(r_missing.reason, Some(LogUnreadReason::NotSupported));
    let r_no_clouds = read_access_logs(
        &platform.pool,
        None,
        (service.encryption_secret(), None),
        project_id,
        s3_store_id,
        Some(&win),
        PERSON_LOG_READ_LIMITS,
        we,
    )
    .await;
    assert_eq!(r_no_clouds.reason, Some(LogUnreadReason::LogsUnreadable));

    let live_logs = read_access_logs(
        &platform.pool,
        Some(&clouds),
        (service.encryption_secret(), None),
        project_id,
        s3_store_id,
        Some(&win),
        S3LogReadLimitsInTime {
            time_in_ms: 25_000,
            max_files: 100,
            max_bytes: 1_000_000,
            max_bytes_per_file: 100_000,
            concurrency: 2,
        },
        we,
    )
    .await;
    assert_eq!(live_logs.status, LogReadStatus::Read);
    assert_eq!(live_logs.anonymous.reads, 1);
    assert_eq!(live_logs.outside.reads, 2);

    // Live read_view with ClickHouse + places_named + log_read
    let places = [BreachPlace::Eea, BreachPlace::UnitedStates];
    let exposure = read_view(
        &platform.pool,
        Some(&ch),
        project_id,
        case_id,
        s3_store_id,
        Said {
            places_named: Some(&places),
            holds_for_another: Some(false),
            log_read: Some(&live_logs),
        },
        we,
    )
    .await?;
    assert_eq!(exposure.view.store.name, "data-bkt");
    assert_eq!(exposure.view.secrets_to_rotate.len(), 1);
    assert!(read_view(
        &platform.pool,
        None,
        project_id,
        case_id,
        Uuid::new_v4(),
        Said::default(),
        we
    )
    .await
    .is_err());

    // read_checklist with task + unauthorized fallback
    sqlx::query(
        r#"INSERT INTO "SecurityCaseTask" ("_id", "version", "projectId", "securityCaseId", "title", "responseStepKey", "isDone")
           VALUES ($1, 1, $2, $3, 'Rotate keys', 'rotate-secrets', true)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(case_id)
    .execute(&platform.pool).await?;
    let cl_root = read_checklist(service, project_id, case_id, &root).await?;
    assert!(!cl_root.is_empty());
    let cl_unauth = read_checklist(service, project_id, case_id, &partial_reader).await?;
    assert!(!cl_unauth.is_empty());

    server.abort();
    Ok(())
}

// ============================================================================
// Test 4: ai/data_types.rs + data_type_proving.rs + ai/field_suggestion.rs
// ============================================================================

#[tokio::test]
async fn ai_data_types_proving_and_field_suggestion_cover_sentence_discovery_and_shadow_proofs(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let deps = build_deps(&platform, None)?;
    let now = Utc::now();

    // 1. Pure data_types validators & prompt builders
    assert_eq!(
        read_describe_sentence(Some(&json!("x")))
            .err()
            .map(|e| e.to_string())
            .as_deref(),
        Some(DESCRIBE_SENTENCE_MISSING_MESSAGE)
    );
    assert_eq!(
        read_describe_sentence(Some(&json!("a".repeat(1005))))
            .err()
            .map(|e| e.to_string())
            .as_deref(),
        Some(DESCRIBE_SENTENCE_TOO_LONG_MESSAGE)
    );
    assert_eq!(
        read_example_shapes(Some(&json!("not-array")))
            .err()
            .map(|e| e.to_string())
            .as_deref(),
        Some(DESCRIBE_EXAMPLES_NOT_SHAPES_MESSAGE)
    );
    assert_eq!(
        read_example_shapes(Some(&json!(["EMP-123456"])))
            .err()
            .map(|e| e.to_string())
            .as_deref(),
        Some(DESCRIBE_EXAMPLES_NOT_SHAPES_MESSAGE)
    );
    for p in [
        DataTypeDraftProblem::PatternUnusable,
        DataTypeDraftProblem::FindsPlainWords,
        DataTypeDraftProblem::MissesItsShapes,
    ] {
        assert!(!draft_problem_words(p).is_empty());
    }
    let _p_desc = build_describe_data_type_prompt(
        "Employee IDs like EMP-123456",
        &["AAA-999999".to_string()],
        &["Email address".to_string()],
        Some(&DraftRetry {
            pattern: "[".to_string(),
            problem: "bad",
        }),
    );
    assert!(matches!(
        read_data_type_draft_answer(Some(
            &json!({"dataType": null, "reason": "built in"}).to_string()
        )),
        Some(DataTypeDraftAnswer::None { .. })
    ));
    assert!(matches!(
        read_data_type_draft_answer(Some(&json!({
            "dataType": {"name": "Bad", "category": "Bogus", "sensitivity": "Low", "pattern": "x"},
            "reason": "invalid category"
        }).to_string())),
        Some(DataTypeDraftAnswer::Unusable { .. })
    ));

    // draft_data_type_from_sentence: AI disabled -> BadData, then AI enabled: bad JSON, None, retry->success, double unusable
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    let llm_off = ScriptedLlm::answering(&[]);
    assert!(draft_data_type_from_sentence(
        &platform.pool,
        llm_off.as_ref(),
        project_id,
        None,
        Some(&json!("Policy numbers like POL-123456")),
        None
    )
    .await
    .is_err());

    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;

    let llm_bad = ScriptedLlm::answering(&["not json"]);
    assert_eq!(
        draft_data_type_from_sentence(
            &platform.pool,
            llm_bad.as_ref(),
            project_id,
            None,
            Some(&json!("Policy numbers like POL-123456")),
            None
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(DESCRIBE_NO_ANSWER_MESSAGE)
    );
    let llm_none = ScriptedLlm::answering(&[
        &json!({"dataType": null, "reason": "Already built in."}).to_string(),
    ]);
    assert!(draft_data_type_from_sentence(
        &platform.pool,
        llm_none.as_ref(),
        project_id,
        None,
        Some(&json!("Email addresses")),
        None
    )
    .await
    .is_err());

    let valid_draft_json = json!({
        "dataType": {
            "name": "Insurance policy number",
            "description": "Policy number formatted like AAA-999999.",
            "category": "Financial",
            "sensitivity": "Confidential",
            "pattern": "\\bPOL-\\d{6}\\b",
            "ignoreCase": false,
            "keywords": ["policy"],
            "nameHints": ["policy no"],
            "validator": "None"
        },
        "reason": "Matches the POL prefix and six digits."
    })
    .to_string();
    let bad_pattern_json = json!({
        "dataType": {
            "name": "Insurance policy number",
            "description": "Bad regex.",
            "category": "Financial",
            "sensitivity": "Confidential",
            "pattern": "[unclosed",
            "ignoreCase": false,
            "keywords": [],
            "nameHints": [],
            "validator": "None"
        },
        "reason": "retry test"
    })
    .to_string();
    let llm_retry_ok = ScriptedLlm::answering(&[&bad_pattern_json, &valid_draft_json]);
    let described = draft_data_type_from_sentence(
        &platform.pool,
        llm_retry_ok.as_ref(),
        project_id,
        None,
        Some(&json!("Insurance policy numbers like POL-123456")),
        Some(&json!(["AAA-999999"])),
    )
    .await?;
    assert_eq!(described.draft.name, "Insurance policy number");
    // A person waits for it as long as for anything else OneUptime AI writes (#18799).
    assert_eq!(
        *llm_retry_ok.given_ms.lock(),
        [Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS); 2]
    );

    let llm_always_bad = ScriptedLlm::answering(&[&bad_pattern_json, &bad_pattern_json]);
    assert_eq!(
        draft_data_type_from_sentence(
            &platform.pool,
            llm_always_bad.as_ref(),
            project_id,
            None,
            Some(&json!("Insurance policy numbers like POL-123456")),
            None,
        )
        .await
        .err()
        .map(|e| e.to_string())
        .as_deref(),
        Some(DESCRIBE_UNUSABLE_MESSAGE)
    );

    // 2. Autonomous discovery (`discover_data_types_for_project`) + shadow proving (`data_type_proving.rs`)
    let empty_disc =
        discover_data_types_for_project(&deps, llm_off.as_ref(), project_id, now).await;
    assert_eq!(empty_disc.skipped, Some("nothing-to-group"));

    // Seed 3 pairs of unplaced fields across 2 stores (one drafted -> Proving, one dropped NotADataType, one dropped DraftUnusable)
    let svc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'PolicySvc', 'policy-svc')"#)
        .bind(svc_id).bind(project_id).execute(&platform.pool).await?;
    let s1 = Uuid::new_v4();
    let s2 = Uuid::new_v4();
    let mk_field = |loc: &str, shape: &str| UnplacedField {
        location: loc.to_string(),
        location_kind: "Column".to_string(),
        neighbours: vec!["created_at".to_string(), "customer_id".to_string()],
        shapes: vec![UnplacedValueShape {
            shape: shape.to_string(),
            share: 0.95,
        }],
        value_count: 50,
        average_length: 10.0,
    };
    let f_pol_1 = mk_field("public.policies.policy_number", "AAA-999999");
    let f_pol_2 = mk_field("public.claims.policy_number", "AAA-999999");
    let f_pol_3 = mk_field("public.invoices.policy_number", "AAA-999999");
    let f_ord_1 = mk_field("public.orders.tracking_code", "AA-99999999");
    let f_ord_2 = mk_field("public.shipments.tracking_code", "AA-99999999");
    let f_ord_3 = mk_field("public.returns.tracking_code", "AA-99999999");
    let f_bad_1 = mk_field("public.hr.badge_ref", "AAAA-99999");
    let f_bad_2 = mk_field("public.access.badge_ref", "AAAA-99999");
    let f_bad_3 = mk_field("public.security.badge_ref", "AAAA-99999");

    // Verify pure candidate grouping + helpers
    let cands = find_data_type_candidates(&[
        CandidateInputField {
            data_store_id: s1.to_string(),
            store_name: "S1".to_string(),
            store_kind: kind::POSTGRESQL.to_string(),
            service_id: Some(svc_id.to_string()),
            field: f_pol_1.clone(),
        },
        CandidateInputField {
            data_store_id: s1.to_string(),
            store_name: "S1".to_string(),
            store_kind: kind::POSTGRESQL.to_string(),
            service_id: Some(svc_id.to_string()),
            field: f_pol_3.clone(),
        },
        CandidateInputField {
            data_store_id: s2.to_string(),
            store_name: "S2".to_string(),
            store_kind: kind::POSTGRESQL.to_string(),
            service_id: Some(svc_id.to_string()),
            field: f_pol_2.clone(),
        },
    ]);
    assert_eq!(cands.len(), 1);
    assert!(!get_group_name_hints(&cands[0].fields).is_empty());
    let _p_draft = build_draft_data_type_prompt(&[(kind::POSTGRESQL, &f_pol_1)], 2, &[], None);
    let test_plan = to_data_type_plan(&cands[0], &described.draft, "Policy number", now, 25);
    assert!(!describe_data_type_proposal(&test_plan).title.is_empty());
    let expired_old = DraftedGroup {
        plan_key: cands[0].key.clone(),
        status: "Expired".to_string(),
        expired_at: Some(now - Duration::days(120)),
        fields: HashSet::new(),
    };
    assert!(!is_group_taken(&cands[0], &[expired_old], now));
    let active_same = DraftedGroup {
        plan_key: cands[0].key.clone(),
        status: "Proving".to_string(),
        expired_at: None,
        fields: HashSet::new(),
    };
    assert!(is_group_taken(&cands[0], &[active_same], now));

    for (sid, name, sk, pending) in [
        (
            s1,
            "Store One",
            "pg:s1",
            vec![f_pol_1.clone(), f_pol_3, f_ord_1, f_ord_3, f_bad_1, f_bad_3],
        ),
        (
            s2,
            "Store Two",
            "pg:s2",
            vec![f_pol_2.clone(), f_ord_2, f_bad_2],
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId", "fieldSuggestionState", "isArchived")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, false)"#,
        )
        .bind(sid).bind(project_id).bind(name).bind(sk).bind(kind::POSTGRESQL).bind(svc_id)
        .bind(json!({"version": 1, "pending": pending, "answers": {}}))
        .execute(&platform.pool).await?;
    }

    // Script answers for the 3 candidate groups: 1 valid (for whichever group comes first/policy), 1 None, 1 Unusable!
    // Use pattern matching ANY 2-4 uppercase letters + dash + 5-8 digits so whichever group receives valid_draft_json passes check_data_type_draft!
    let universal_valid = json!({
        "dataType": {
            "name": "Company Reference ID",
            "description": "Internal identifier formatted like AAA-999999.",
            "category": "Contact and identity",
            "sensitivity": "Confidential",
            "pattern": "\\b[A-Z]{2,4}-\\d{5,8}\\b",
            "ignoreCase": false,
            "keywords": ["policy", "badge", "tracking"],
            "nameHints": ["policy number"],
            "validator": "None"
        },
        "reason": "Consistent prefix and digits across two stores."
    })
    .to_string();
    let none_ans = json!({"dataType": null, "reason": "Not sensitive."}).to_string();
    let unusable_ans = json!({
        "dataType": {"name": "Bad", "category": "Invalid", "sensitivity": "Invalid", "pattern": "x"},
        "reason": "bad"
    })
    .to_string();
    let disc_llm = ScriptedLlm::answering(&[&universal_valid, &none_ans, &unusable_ans]);
    let disc_out = discover_data_types_for_project(&deps, disc_llm.as_ref(), project_id, now).await;
    assert_eq!(disc_out.candidates, 3);
    assert_eq!(disc_out.drafted, 1);
    assert_eq!(disc_out.dropped, 2);

    // Exercise data_type_proving on the newly created Proving proposal!
    assert!(list_proving_project_ids(&platform.pool)
        .await?
        .contains(&project_id));
    let proving_list = read_proving(&platform.pool, project_id).await?;
    assert_eq!(proving_list.len(), 1);
    let prov = &proving_list[0];
    assert_eq!(
        get_shadow_drafts_for_store(&platform.pool, project_id, s1)
            .await
            .len(),
        2
    );
    assert_eq!(
        get_shadow_detectors_for_store(&platform.pool, project_id, s1, &HashSet::new())
            .await
            .len(),
        2
    );
    let tel_shadows =
        get_telemetry_shadow_detectors(&platform.pool, project_id, &HashSet::new()).await;
    assert!(!tel_shadows.is_empty());

    // Record shadow counts for store s1 (still waiting for s2), then s2 -> finishes & transitions to Proposed!
    let loc1 = prov
        .plan
        .fields
        .iter()
        .find(|f| f.data_store_id == s1.to_string())
        .map(|f| f.location.clone())
        .unwrap_or_default();
    let loc2 = prov
        .plan
        .fields
        .iter()
        .find(|f| f.data_store_id == s2.to_string())
        .map(|f| f.location.clone())
        .unwrap_or_default();
    let make_scan = |loc: &str, group_hits: u64, elsewhere_hits: u64| {
        let mut shadow_counts = BTreeMap::new();
        for variant in [
            DataTypeDraftVariant::AsDrafted,
            DataTypeDraftVariant::Narrowed,
        ] {
            let mut matched_fields = BTreeMap::new();
            matched_fields.insert(
                loc.to_string(),
                ShadowFieldCount {
                    values: 50,
                    matched: group_hits,
                },
            );
            let else_hits = if variant == DataTypeDraftVariant::AsDrafted {
                elsewhere_hits
            } else {
                0
            };
            if else_hits > 0 {
                matched_fields.insert(
                    "public.other.notes".to_string(),
                    ShadowFieldCount {
                        values: 150,
                        matched: else_hits,
                    },
                );
            }
            shadow_counts.insert(
                shadow_key(prov.id, variant),
                ShadowDraftCount {
                    fields: 2,
                    values: 200,
                    matched: group_hits + else_hits,
                    matched_fields,
                },
            );
        }
        let classifications = classify_field(
            "public.other.email",
            &[FieldValue::from("alice@acme.io")],
            Scanner::built_in(),
        );
        ContentScanResult {
            locations: vec![LocationFindings {
                location: "public.other.email".to_string(),
                location_kind: DataStoreLocationKind::Column,
                classifications,
                sample_records: None,
            }],
            unplaced_fields: vec![UnplacedField {
                location: loc.to_string(),
                location_kind: "Column".to_string(),
                neighbours: Vec::new(),
                shapes: vec![UnplacedValueShape {
                    shape: "AAA-999999".to_string(),
                    share: 1.0,
                }],
                value_count: 50,
                average_length: 10.0,
            }],
            shadow_counts,
            ..ContentScanResult::default()
        }
    };
    let scan1 = make_scan(&loc1, 45, 50); // AsDrafted noisy elsewhere -> forces Narrowed variant!
    assert_eq!(read_scanned_values(&scan1, &loc1), 50);
    assert_eq!(read_scanned_values(&scan1, "public.other.email"), 1);
    assert_eq!(
        record_store_scan(&platform.pool, project_id, s1, &scan1, now).await,
        1
    );
    assert_eq!(
        finish_if_decided(&platform.pool, project_id, prov.id, now).await?,
        Some("waiting")
    );

    let scan2 = make_scan(&loc2, 48, 50);
    assert_eq!(
        record_store_scan(&platform.pool, project_id, s2, &scan2, now).await,
        1
    );
    let new_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityAiProposal" WHERE "_id" = $1"#)
            .bind(prov.id)
            .fetch_one(&platform.pool)
            .await?;
    assert_eq!(new_status, "Proposed");

    // Start another proving proposal and let its window expire -> finish_proofs drops it!
    let p_drop_id = start_proving(deps.service.as_ref(), project_id, &test_plan)
        .await?
        .ok_or("drop proposal id")?;
    let decided = finish_proofs(&platform.pool, project_id, now + Duration::hours(100)).await;
    assert_eq!(decided, 1);
    let drop_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityAiProposal" WHERE "_id" = $1"#)
            .bind(p_drop_id)
            .fetch_one(&platform.pool)
            .await?;
    assert_eq!(drop_status, "Expired");

    // 3. Field suggestions (`ai/field_suggestion.rs`)
    assert_eq!(get_field_reference(0), "F1");
    assert!(field_suggestion_instructions("en").contains("dataTypes"));
    let fs_prompt = build_field_suggestion_prompt(
        kind::POSTGRESQL,
        &[FieldSuggestionDataType {
            id: "email-address".to_string(),
            name: "Email Address".to_string(),
        }],
        std::slice::from_ref(&f_pol_1),
        "en",
    );
    assert!(fs_prompt.data.to_json_text().contains("policy_number"));
    let fs_refs: HashSet<String> = ["F1".to_string()].into_iter().collect();
    assert!(parse_field_suggestion_response("bad", &fs_refs, |_| true).is_none());
    let fs_parsed = parse_field_suggestion_response(
        &json!({"fields": [{"ref": "F1", "dataTypeId": "email-address", "reason": "looks like email"}]}).to_string(),
        &fs_refs,
        |id| id == "email-address",
    )
    .ok_or("fs_parsed")?;
    assert_eq!(
        fs_parsed["F1"].data_type_id.as_deref(),
        Some("email-address")
    );

    // suggest_fields_for_store skip states + live suggestion writing & stale removal
    let fs_gone = suggest_fields_for_store(
        deps.service.as_ref(),
        &platform.pool,
        llm_off.as_ref(),
        project_id,
        Uuid::new_v4(),
        now,
    )
    .await;
    assert_eq!(fs_gone.skipped, Some(FieldSuggestionSkip::StoreGone));

    // Seed an open stale AI suggestion on s1 that will be removed when AI returns null for that field
    let stale_fid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName",
               "dataCategory", "sensitivity", "location", "locationKind", "confidence", "matchCount", "valueCount",
               "isAiSuggested", "isConfirmed", "isSuppressed", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, 'phone-number', 'Phone', 'Contact and identity', 'Confidential', 'public.orders.tracking_code',
               'Column', 'Low', 1, 10, true, false, false, $5)"#,
    )
    .bind(stale_fid).bind(project_id).bind(s1).bind(format!("fk:{stale_fid}")).bind(now)
    .execute(&platform.pool).await?;

    let fs_bad = ScriptedLlm::answering(&["not json"]);
    let fs_no_ans = suggest_fields_for_store(
        deps.service.as_ref(),
        &platform.pool,
        fs_bad.as_ref(),
        project_id,
        s1,
        now,
    )
    .await;
    assert_eq!(fs_no_ans.skipped, Some(FieldSuggestionSkip::NoAnswer));

    let fs_ok = ScriptedLlm::answering(&[&json!({
        "fields": [
            {"ref": "F1", "dataTypeId": "email-address", "reason": "Holds customer contact identifier."},
            {"ref": "F2", "dataTypeId": "email-address", "reason": "Holds invoice email."},
            {"ref": "F3", "dataTypeId": null, "reason": "Just a tracking code."},
            {"ref": "F4", "dataTypeId": null, "reason": "Return tracking code."},
            {"ref": "F5", "dataTypeId": "person-name", "reason": "Badge reference names staff."},
            {"ref": "F6", "dataTypeId": null, "reason": "Internal code."}
        ]
    }).to_string()]);
    let fs_res = suggest_fields_for_store(
        deps.service.as_ref(),
        &platform.pool,
        fs_ok.as_ref(),
        project_id,
        s1,
        now,
    )
    .await;
    assert_eq!(fs_res.asked, 6);
    assert!(fs_res.written >= 1);
    assert_eq!(fs_res.removed, 1);

    // Clear pending -> NothingPending
    sqlx::query(r#"UPDATE "DataStore" SET "fieldSuggestionState" = '{"version":1,"pending":[],"answers":{}}'::jsonb WHERE "_id" = $1"#)
        .bind(s1).execute(&platform.pool).await?;
    let fs_none = suggest_fields_for_store(
        deps.service.as_ref(),
        &platform.pool,
        llm_off.as_ref(),
        project_id,
        s1,
        now,
    )
    .await;
    assert_eq!(fs_none.skipped, Some(FieldSuggestionSkip::NothingPending));

    // AI off -> AiOff
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    let fs_ai_off = suggest_fields_for_store(
        deps.service.as_ref(),
        &platform.pool,
        llm_off.as_ref(),
        project_id,
        s2,
        now,
    )
    .await;
    assert_eq!(fs_ai_off.skipped, Some(FieldSuggestionSkip::AiOff));
    let disc_ai_off =
        discover_data_types_for_project(&deps, llm_off.as_ref(), project_id, now).await;
    assert_eq!(disc_ai_off.skipped, Some("ai-off"));

    Ok(())
}
