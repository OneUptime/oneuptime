//! Comprehensive behavioral tests for Data Security telemetry scrub proof, occurrence reading,
//! leak locating, leak fixing, Scrub It, and Drop This Metric against real local PostgreSQL and
//! ClickHouse.

use crate::common::TestResult;
use crate::support::Platform;
use axum::http::StatusCode;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_ai::code_fix::rule_notes::StartedByRules;
use ou_data_classifier::content_fields::FindingSampleRecord;
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{InteractionProps, PlanType, UserPermission, UserTenantAccessPermission};
use ou_domain_core::metric_readers::MetricNameReference;
use ou_domain_platform::data_security::checks::{
    SECRETS_IN_TELEMETRY, SENSITIVE_DATA_IN_TELEMETRY,
};
use ou_domain_platform::data_security::content_scan::setup::scan_setup;
use ou_domain_platform::data_security::kinds::{kind, telemetry_store_key};
use ou_domain_platform::data_security::telemetry::leak_fix::{
    find_fix_on_its_way, owner_of_issue, plan_for_issue, plan_of_issue, plan_rum_application,
    plan_service, read_source_map_sources, run_for_issue, start_telemetry_leak_fix, to_plan_json,
    to_task_context, TelemetryLeakFixDeps, TELEMETRY_FIX_CHANGED_MESSAGE,
    TELEMETRY_FIX_NOTHING_TO_FIX_MESSAGE, TELEMETRY_FIX_NOT_A_SERVICE_MESSAGE,
    TELEMETRY_FIX_ON_ITS_WAY_MESSAGE,
};
use ou_domain_platform::data_security::telemetry::leak_locator::{
    build_leak_record_statement, locate_finding, locate_findings, TelemetryLeakFindingToLocate,
};
use ou_domain_platform::data_security::telemetry::leak_types::TelemetryLeakFixOwnerKind;
use ou_domain_platform::data_security::telemetry::metric_drop::{
    build_dropped_name_matcher, build_metric_drop_filters, build_metric_drop_rule, drop_metric,
    find_metric_scrub_rule_readers, get_drop_metric_impact, get_metric_drop_unavailable_reason,
    is_reference_dropped, DropMetricUnavailableReason, CONFIRM_DATA_LOSS_MESSAGE,
};
use ou_domain_platform::data_security::telemetry::occurrences::{
    append_record_version, build_telemetry_occurrence_statement,
    find_telemetry_finding_occurrences, get_finding_occurrences, plan_occurrence_read,
    telemetry_store_owner_id, OccurrenceRecordKind, OccurrenceStatementInput, OccurrencesSource,
    OccurrencesUnavailableReason, OCCURRENCES_READ_FAILED_MESSAGE,
};
use ou_domain_platform::data_security::telemetry::scanner::{
    TelemetryReadWindow, TelemetrySampleCaps, TelemetrySampleSource,
};
use ou_domain_platform::data_security::telemetry::scrub_it::{
    cut_text, get_scrub_impact, plan_proven_scrub_it_rule_with_candidates, read_finding_service_id,
    scrub_finding, ScrubRuleOrigin, TelemetryFindingRow, METRIC_NAME_NOT_SCRUBBABLE,
    NO_PROVEN_RULE_MESSAGE, SCRUB_SERVICE_GONE, SESSION_DETAILS_NOT_SCRUBBABLE,
};
use ou_domain_platform::data_security::telemetry::scrub_proof::{
    attribute_key_of_target, build_context_shape_pattern, built_in_pattern_type_of_data_type,
    can_merge_scrub_rules, combine_scrub_rule_proofs, describe_scrub_rule_proof,
    fields_to_scrub_of_target, get_scrub_overreach, is_address_lost_to_security_events,
    is_scrub_placeholder, is_secret_finding, merge_scrub_rule_keys, metric_scrub_rule_fingerprint,
    pick_unproven_scrub_rule_candidate, plan_proven_scrub_rule,
    plan_proven_scrub_rule_with_candidates, plan_scrub_rule_candidates, prove_metric_scrub_rule,
    prove_scrub_rule, read_as_sent_number, read_project_data_type_pattern, read_scrub_place_values,
    read_scrub_plan_finding_record, scrub_action_of_category, scrub_finding_category,
    scrub_overreach_share, to_pipeline_metric_filter, to_scrub_pattern_of_project_type,
    ProjectDataTypePattern, ProofRowCache, ScrubOverreach, ScrubPlanFinding,
    ScrubPlanFindingRecord, ScrubProofFailure, ScrubProofFinding, ScrubProofRule,
    ScrubProofSummary, ScrubRuleCandidate, ScrubRuleSource, StoredScrubRuleProof,
    StoredScrubRuleProofPlace, SCRUB_RULE_PROOF_VERSION,
};
use ou_domain_platform::data_security::telemetry_scrub_target::{
    scrub_target, ScrubRuleSignal, ScrubTarget, ScrubbedField, METRIC_NAME_LOCATION,
};
use ou_model_hooks::telemetry_source_map::compress_source_map_brotli;
use ou_model_hooks::DashboardUrl;
use ou_telemetry::pipelines::{
    MetricFilterCheckOn, MetricFilterCombinator, MetricFilterConditionType,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

async fn store_ch_rows(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let payload: Vec<String> = rows.iter().map(Value::to_string).collect();
    ch.insert_json_each_row_bytes(table, payload.join("\n").as_bytes())
        .await?;
    Ok(())
}

fn log_row(
    project: &str,
    service: &str,
    body: &str,
    attributes: Value,
    time: DateTime<Utc>,
    log_id: Option<&str>,
    is_rum: bool,
) -> Value {
    let mut obj = json!({
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": if is_rum { "RealUserMonitor" } else { "OpenTelemetry" },
        "time": format_clickhouse_datetime64(time),
        "timeUnixNano": u64::try_from(time.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "severityText": "INFO",
        "severityNumber": 9,
        "attributes": attributes,
        "body": body,
        "traceId": "0123456789abcdef0123456789abcdef",
        "spanId": "0123456789abcdef",
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": log_id.map(str::to_string).unwrap_or_else(|| Uuid::now_v7().to_string()),
        "createdAt": format_clickhouse_datetime(time),
    });
    if is_rum {
        if let Some(m) = obj.as_object_mut() {
            m.insert("sessionId".to_string(), json!("sess-rum-1"));
        }
    }
    obj
}

#[allow(clippy::too_many_arguments)]
fn span_row(
    project: &str,
    service: &str,
    name: &str,
    attributes: Value,
    events: Value,
    is_llm_span: bool,
    is_rum: bool,
    time: DateTime<Utc>,
) -> Value {
    let mut obj = json!({
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": if is_rum { "RealUserMonitor" } else { "OpenTelemetry" },
        "startTime": format_clickhouse_datetime64(time),
        "endTime": format_clickhouse_datetime64(time + Duration::milliseconds(20)),
        "startTimeUnixNano": u64::try_from(time.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "endTimeUnixNano": u64::try_from((time + Duration::milliseconds(20)).timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "traceId": Uuid::new_v4().simple().to_string(),
        "spanId": Uuid::new_v4().simple().to_string()[..16].to_string(),
        "name": name,
        "kind": "SpanKindServer",
        "isLlmSpan": if is_llm_span { 1 } else { 0 },
        "attributes": attributes,
        "events": events.to_string(),
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    });
    if is_rum {
        if let Some(m) = obj.as_object_mut() {
            m.insert("sessionId".to_string(), json!("sess-rum-1"));
        }
    }
    obj
}

fn exception_row(
    project: &str,
    service: &str,
    message: &str,
    stack: &str,
    attributes: Value,
    time: DateTime<Utc>,
) -> Value {
    json!({
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "time": format_clickhouse_datetime64(time),
        "timeUnixNano": u64::try_from(time.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "exceptionType": "PaymentError",
        "message": message,
        "stackTrace": stack,
        "parsedFrames": json!([{"fileName": "src/payments/charge.ts", "functionName": "chargeCard", "lineNumber": 42, "inApp": true}]).to_string(),
        "fingerprint": Uuid::new_v4().simple().to_string(),
        "attributes": attributes,
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    })
}

fn metric_row(
    project: &str,
    service: &str,
    name: &str,
    attributes: Value,
    time: DateTime<Utc>,
) -> Value {
    let attr_keys: Vec<String> = attributes
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    json!({
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "name": name,
        "metricPointType": "Sum",
        "time": format_clickhouse_datetime64(time),
        "timeUnixNano": u64::try_from(time.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "attributeKeys": attr_keys,
        "attributes": attributes,
        "value": 1.0,
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    })
}

#[allow(clippy::too_many_arguments)]
fn rum_session_row(
    project: &str,
    rum_app_id: &str,
    session_id: &str,
    tags: Value,
    label: &str,
    traits: Value,
    entry_url: &str,
    app_version: &str,
    time: DateTime<Utc>,
) -> Value {
    json!({
        "projectId": project,
        "rumApplicationId": rum_app_id,
        "primaryEntityId": rum_app_id,
        "primaryEntityType": "RumApplication",
        "startTime": format_clickhouse_datetime64(time),
        "endTime": format_clickhouse_datetime64(time + Duration::seconds(30)),
        "clientReportedStartTime": format_clickhouse_datetime64(time),
        "sessionId": session_id,
        "version": 1,
        "isFinalized": true,
        "tags": tags,
        "attributes": {},
        "identifiedUserLabel": label,
        "identifiedUserTraits": traits,
        "entryUrl": entry_url,
        "appVersion": app_version,
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    })
}

async fn insert_service(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!(
        "{}-{}",
        name.to_lowercase().replace(' ', "-"),
        &id.simple().to_string()[..8]
    );
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(slug)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_telemetry_store(
    pool: &PgPool,
    project_id: Uuid,
    store_kind: &str,
    owner_id: Uuid,
    is_service: bool,
    name: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let store_key = telemetry_store_key(&owner_id.to_string(), store_kind);
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "serviceId", "sensitivity", "isArchived")
           VALUES ($1, 1, $2, $3, $4, $5, 'OneUptime', $6, 'Confidential', false)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(store_key)
    .bind(store_kind)
    .bind(is_service.then_some(owner_id))
    .execute(pool)
    .await?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn insert_finding(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
    data_type_id: &str,
    data_type_name: &str,
    category: &str,
    location: &str,
    sample_records: Option<Value>,
    last_seen_at: Option<DateTime<Utc>>,
    is_found_by_model: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
               "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "location",
               "confidence", "matchCount", "isConfirmed", "isSuppressed", "isScrubbed",
               "sampleRecords", "lastSeenAt", "isFoundByModel")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'High', 10, true, false, false, $9, $10, $11)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(store_id)
    .bind(format!("fk:{id}"))
    .bind(data_type_id)
    .bind(data_type_name)
    .bind(category)
    .bind(location)
    .bind(sample_records)
    .bind(last_seen_at)
    .bind(is_found_by_model)
    .execute(pool)
    .await?;
    Ok(id)
}

#[test]
fn scrub_proof_pure_helpers_and_candidate_planner_cover_all_branches() {
    // Overreach buckets and share
    assert_eq!(get_scrub_overreach(0.0), ScrubOverreach::None);
    assert_eq!(get_scrub_overreach(0.05), ScrubOverreach::Some);
    assert_eq!(get_scrub_overreach(0.06), ScrubOverreach::TooMuch);

    let now = Utc::now();
    let p_single = StoredScrubRuleProof {
        version: SCRUB_RULE_PROOF_VERSION,
        proven_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        fingerprint: "abcdef0123456789".to_string(),
        places: vec![StoredScrubRuleProofPlace {
            data_type_id: "email-address".to_string(),
            location: "body".to_string(),
            kind: kind::TELEMETRY_LOGS.to_string(),
            finding_id: Some("f-1".to_string()),
        }],
        finding_records_read: 0,
        records_read: 1,
        values_with_data: 1,
        values_still_with_data: 0,
        other_values: 0,
        other_values_changed: 0,
    };
    assert_eq!(scrub_overreach_share(&p_single), 0.0);
    let d1 = describe_scrub_rule_proof(&p_single);
    assert!(d1.contains("1 record: it hid the data in the 1 value that held it"));
    assert!(d1.contains("no other values at its place"));

    let p_multi = StoredScrubRuleProof {
        finding_records_read: 2,
        records_read: 10,
        values_with_data: 4,
        values_still_with_data: 0,
        other_values: 20,
        other_values_changed: 1,
        ..p_single.clone()
    };
    assert!((scrub_overreach_share(&p_multi) - 0.05).abs() < 1e-9);
    let d2 = describe_scrub_rule_proof(&p_multi);
    assert!(d2.contains("10 records, 2 of them the finding's own"));
    assert!(d2.contains("all 4 values"));
    assert!(d2.contains("also changed 1 of the 20 other values"));

    let p_left = StoredScrubRuleProof {
        values_still_with_data: 2,
        other_values: 1,
        other_values_changed: 0,
        ..p_multi.clone()
    };
    let d3 = describe_scrub_rule_proof(&p_left);
    assert!(d3.contains("left the data in 2 of the 4 values"));
    assert!(d3.contains("changed none of the 1 other value"));
    let summary = ScrubProofSummary::from(&p_multi);
    assert_eq!(summary.records_read, 10);
    assert_eq!(summary.other_values_changed, 1);

    // Failures unprovable vs provable
    assert!(ScrubProofFailure::NotProvable.is_unprovable());
    assert!(ScrubProofFailure::CouldNotRead.is_unprovable());
    assert!(ScrubProofFailure::NothingToProveOn.is_unprovable());
    assert!(ScrubProofFailure::ModelUnavailable.is_unprovable());
    assert!(!ScrubProofFailure::RuleScrubsNothing.is_unprovable());

    // Placeholders & hash tokens (16-hex, legacy 8-hex, non-ASCII prefix, invalid)
    assert!(!is_scrub_placeholder(""));
    assert!(is_scrub_placeholder("prefix [REDACTED] suffix"));
    assert!(is_scrub_placeholder("a***@acme.io"));
    assert!(is_scrub_placeholder("ip [HASHED:0123456789abcdef] ok"));
    assert!(is_scrub_placeholder("é[HASHED:deadbeef]"));
    assert!(!is_scrub_placeholder("[HASHED:ZZZZZZZZ] [HASHED:short]"));

    // Categories, actions, fields, keys, patterns
    let target_log_body = ScrubTarget {
        signal: ScrubRuleSignal::Log,
        field: ScrubbedField::Body,
        key: None,
    };
    let target_log_attr = ScrubTarget {
        signal: ScrubRuleSignal::Log,
        field: ScrubbedField::Attributes,
        key: Some("password".to_string()),
    };
    let target_log_corr = ScrubTarget {
        signal: ScrubRuleSignal::Log,
        field: ScrubbedField::Attributes,
        key: Some("session.id".to_string()),
    };
    let target_trace_ev = ScrubTarget {
        signal: ScrubRuleSignal::Trace,
        field: ScrubbedField::Events,
        key: Some("authorization".to_string()),
    };
    let target_trace_name = ScrubTarget {
        signal: ScrubRuleSignal::Trace,
        field: ScrubbedField::Name,
        key: None,
    };
    let target_metric = ScrubTarget {
        signal: ScrubRuleSignal::Metric,
        field: ScrubbedField::Attributes,
        key: Some("user.email".to_string()),
    };
    assert_eq!(fields_to_scrub_of_target(&target_log_body), "body");
    assert_eq!(fields_to_scrub_of_target(&target_log_attr), "attributes");
    assert_eq!(fields_to_scrub_of_target(&target_trace_ev), "events");
    assert_eq!(fields_to_scrub_of_target(&target_trace_name), "name");
    assert_eq!(fields_to_scrub_of_target(&target_metric), "attributes");
    assert_eq!(attribute_key_of_target(&target_log_body), None);
    assert_eq!(attribute_key_of_target(&target_log_corr), None);
    assert_eq!(attribute_key_of_target(&target_log_attr), Some("password"));
    assert_eq!(
        attribute_key_of_target(&target_trace_ev),
        Some("authorization")
    );

    assert_eq!(scrub_action_of_category("Contact and identity"), "mask");
    assert_eq!(
        scrub_action_of_category("Secrets and credentials"),
        "redact"
    );
    assert_eq!(
        built_in_pattern_type_of_data_type("email-address"),
        Some("email")
    );
    assert_eq!(
        built_in_pattern_type_of_data_type("credit-card-number"),
        Some("creditCard")
    );
    assert_eq!(built_in_pattern_type_of_data_type("us-ssn"), Some("ssn"));
    assert_eq!(
        built_in_pattern_type_of_data_type("phone-number"),
        Some("phoneNumber")
    );
    assert_eq!(
        built_in_pattern_type_of_data_type("ip-address"),
        Some("ipAddress")
    );
    assert_eq!(
        built_in_pattern_type_of_data_type("postal-code"),
        Some("postalCode")
    );
    assert_eq!(
        built_in_pattern_type_of_data_type("geolocation"),
        Some("coordinates")
    );
    assert_eq!(built_in_pattern_type_of_data_type("unknown-type"), None);

    assert!(!is_address_lost_to_security_events(
        ScrubRuleSignal::Log,
        "attributes",
        None,
        &[]
    ));
    assert!(!is_address_lost_to_security_events(
        ScrubRuleSignal::Metric,
        "attributes",
        None,
        &["src"]
    ));

    // Project custom data type patterns
    assert_eq!(to_scrub_pattern_of_project_type(None), None);
    assert_eq!(
        to_scrub_pattern_of_project_type(Some(&ProjectDataTypePattern {
            category: None,
            pattern: Some("   ".to_string()),
            ignore_case: false,
        })),
        None
    );
    assert_eq!(
        to_scrub_pattern_of_project_type(Some(&ProjectDataTypePattern {
            category: Some("Internal".to_string()),
            pattern: Some(r"EMP-\d{6}".to_string()),
            ignore_case: true,
        })),
        Some(r"(?i:EMP-\d{6})".to_string())
    );
    assert_eq!(
        to_scrub_pattern_of_project_type(Some(&ProjectDataTypePattern {
            category: None,
            pattern: Some("[unclosed".to_string()),
            ignore_case: false,
        })),
        None
    );
    assert_eq!(
        to_scrub_pattern_of_project_type(Some(&ProjectDataTypePattern {
            category: None,
            pattern: Some(".*".to_string()),
            ignore_case: false,
        })),
        None
    );

    // Context shape pattern
    assert!(build_context_shape_pattern("email-address").is_none());
    let _ = build_context_shape_pattern("date-of-birth");
    let _ = build_context_shape_pattern("bank-account-number");

    // Candidate planning across every source branch
    let metric_plan = plan_scrub_rule_candidates(
        &ScrubPlanFinding {
            data_type_id: "email-address",
            data_category: None,
            location: "attributes.user.email",
            target: &target_metric,
            project_type: None,
        },
        &[],
        None,
    );
    assert!(metric_plan.is_empty());

    let biz_plan = plan_scrub_rule_candidates(
        &ScrubPlanFinding {
            data_type_id: "email-address",
            data_category: Some("Business confidential"),
            location: "body",
            target: &target_log_body,
            project_type: None,
        },
        &[],
        None,
    );
    assert!(biz_plan.is_empty());

    let custom_pt = ProjectDataTypePattern {
        category: Some("Secrets and credentials".to_string()),
        pattern: Some(r"TOK-[A-Z0-9]{8}".to_string()),
        ignore_case: false,
    };
    let custom_finding = ScrubPlanFinding {
        data_type_id: "custom:11111111-2222-3333-4444-555555555555",
        data_category: None,
        location: "attributes.password",
        target: &target_log_attr,
        project_type: Some(&custom_pt),
    };
    assert_eq!(
        scrub_finding_category(&custom_finding),
        "Secrets and credentials"
    );
    assert!(is_secret_finding(&custom_finding));
    let custom_cands = plan_scrub_rule_candidates(&custom_finding, &[], None);
    assert!(custom_cands
        .iter()
        .any(|c| c.source == ScrubRuleSource::ProjectTypePattern));
    assert!(custom_cands
        .iter()
        .any(|c| c.source == ScrubRuleSource::NamedKeys));
    assert!(custom_cands
        .iter()
        .any(|c| c.source == ScrubRuleSource::SensitiveKeys));
    assert_eq!(
        pick_unproven_scrub_rule_candidate(&custom_cands, &custom_finding).map(|c| c.source),
        Some(ScrubRuleSource::NamedKeys)
    );

    // Non-built-in-pattern built-in shape (AWS key) + Trace events SensitiveKeys
    let aws_finding = ScrubPlanFinding {
        data_type_id: "aws-access-key-id",
        data_category: None,
        location: "events.auth.authorization",
        target: &target_trace_ev,
        project_type: None,
    };
    let aws_cands = plan_scrub_rule_candidates(&aws_finding, &[], None);
    assert!(aws_cands
        .iter()
        .any(|c| c.source == ScrubRuleSource::TypePattern));
    assert!(aws_cands
        .iter()
        .any(|c| c.source == ScrubRuleSource::SensitiveKeys && c.fields_to_scrub == "all"));

    // Context-shape candidate
    let dob_finding = ScrubPlanFinding {
        data_type_id: "date-of-birth",
        data_category: None,
        location: "attributes.dob",
        target: &ScrubTarget {
            signal: ScrubRuleSignal::Log,
            field: ScrubbedField::Attributes,
            key: Some("dob".to_string()),
        },
        project_type: None,
    };
    let dob_cands = plan_scrub_rule_candidates(&dob_finding, &[], None);
    assert!(dob_cands
        .iter()
        .any(|c| c.source == ScrubRuleSource::NamedKeys));

    // read_as_sent_number edge cases
    assert!(read_as_sent_number("").is_none());
    assert!(read_as_sent_number(&"1".repeat(95)).is_none());
    assert!(read_as_sent_number("-").is_none());
    assert!(read_as_sent_number("01").is_none());
    assert!(read_as_sent_number("1.").is_none());
    assert!(read_as_sent_number("1e").is_none());
    assert!(read_as_sent_number("1e999").is_none());
    assert!(read_as_sent_number("abc").is_none());
    assert!(read_as_sent_number(&"1".repeat(45)).is_none());
    assert!(read_as_sent_number(&format!("1.{}", "2".repeat(42))).is_none());
    assert!(read_as_sent_number("1e1234").is_none());
    assert!(read_as_sent_number("0").is_some());
    assert!(read_as_sent_number("42").is_some());
    assert!(read_as_sent_number("-123").is_some());
    assert!(read_as_sent_number("3.14").is_some());

    // metric_scrub_rule_fingerprint order invariance
    let f1 = metric_scrub_rule_fingerprint(
        "SVC-1",
        " user.email ",
        &[
            json!({"checkOn": "Attribute", "attributeKey": "b", "conditionType": "Is Present", "value": ""}),
            json!({"checkOn": "Attribute", "attributeKey": "a", "conditionType": "Equals", "value": "x"}),
        ],
        "All",
        "[REDACTED]",
    );
    let f2 = metric_scrub_rule_fingerprint(
        "svc-1",
        "user.email",
        &[
            json!({"checkOn": "Attribute", "attributeKey": "a", "conditionType": "Equals", "value": "x"}),
            json!({"checkOn": "Attribute", "attributeKey": "b", "conditionType": "Is Present", "value": ""}),
        ],
        "All",
        "[REDACTED]",
    );
    assert_eq!(f1, f2);
    assert_eq!(f1.len(), 16);

    // combine_scrub_rule_proofs, can_merge_scrub_rules, merge_scrub_rule_keys
    let combined =
        combine_scrub_rule_proofs(&[p_single, p_multi], "mergedfp00000001".to_string(), now);
    assert_eq!(combined.records_read, 11);
    assert_eq!(combined.values_with_data, 5);
    assert_eq!(combined.places.len(), 2);

    let c_a = ScrubRuleCandidate {
        source: ScrubRuleSource::NamedKeys,
        signal: ScrubRuleSignal::Log,
        pattern_type: "namedKeys".to_string(),
        custom_regex: None,
        attribute_keys: vec!["user.email".to_string()],
        scrub_action: "mask".to_string(),
        fields_to_scrub: "attributes".to_string(),
        hashes_for_security_events: false,
    };
    let c_b = ScrubRuleCandidate {
        attribute_keys: vec!["billing.email".to_string()],
        ..c_a.clone()
    };
    let c_overlap = ScrubRuleCandidate {
        attribute_keys: vec!["user".to_string()],
        ..c_a.clone()
    };
    let c_empty = ScrubRuleCandidate {
        attribute_keys: Vec::new(),
        ..c_a.clone()
    };
    assert!(can_merge_scrub_rules(&c_a, &c_b, Some("S1"), Some("s1")));
    assert!(!can_merge_scrub_rules(&c_a, &c_b, Some("s1"), Some("s2")));
    assert!(!can_merge_scrub_rules(
        &c_a,
        &c_overlap,
        Some("s1"),
        Some("s1")
    ));
    assert!(!can_merge_scrub_rules(
        &c_a,
        &c_empty,
        Some("s1"),
        Some("s1")
    ));
    // `user.email` names the resource's too.
    let c_of_resource = ScrubRuleCandidate {
        attribute_keys: vec!["resource.user.email".to_string()],
        ..c_a.clone()
    };
    assert!(!can_merge_scrub_rules(&c_a, &c_of_resource, None, None));
    assert!(can_merge_scrub_rules(&c_empty, &c_empty, None, None));
    assert_eq!(
        merge_scrub_rule_keys(
            &["user.email".to_string(), "".to_string()],
            &["USER.EMAIL".to_string(), "billing.email".to_string()]
        ),
        vec!["user.email".to_string(), "billing.email".to_string()]
    );

    // to_pipeline_metric_filter covering all 13 condition types + both check_on + invalid
    assert!(to_pipeline_metric_filter("Invalid", None, "Equals", None).is_none());
    assert!(to_pipeline_metric_filter("Metric Name", None, "Bogus", None).is_none());
    for (cond, expected) in [
        (
            "Matches Pattern Type",
            MetricFilterConditionType::MatchesPatternType,
        ),
        ("Matches Regex", MetricFilterConditionType::MatchesRegex),
        ("Equals", MetricFilterConditionType::Equals),
        ("Not Equals", MetricFilterConditionType::NotEquals),
        ("Contains", MetricFilterConditionType::Contains),
        ("Not Contains", MetricFilterConditionType::NotContains),
        ("Starts With", MetricFilterConditionType::StartsWith),
        ("Ends With", MetricFilterConditionType::EndsWith),
        (
            "Does Not Match Regex",
            MetricFilterConditionType::DoesNotMatchRegex,
        ),
        ("Is Present", MetricFilterConditionType::IsPresent),
        ("Is Not Present", MetricFilterConditionType::IsNotPresent),
        ("Is Empty", MetricFilterConditionType::IsEmpty),
        ("Is Not Empty", MetricFilterConditionType::IsNotEmpty),
    ] {
        let f = to_pipeline_metric_filter("Attribute", Some("user.email"), cond, Some("x"));
        assert_eq!(
            f.as_ref().map(|x| x.check_on),
            Some(MetricFilterCheckOn::Attribute)
        );
        assert_eq!(f.as_ref().map(|x| x.condition_type), Some(expected));
    }
    let mn = to_pipeline_metric_filter("Metric Name", Some(""), "Contains", Some("email"));
    assert_eq!(mn.as_ref().and_then(|x| x.attribute_key.as_deref()), None);

    // Metric drop pure helpers
    assert!(build_metric_drop_filters("custom:11111111-2222-3333-4444-555555555555").is_none());
    let email_filters = build_metric_drop_filters("email-address");
    assert!(email_filters.is_some());
    let matcher = build_dropped_name_matcher(email_filters.as_deref().unwrap_or(&[]));
    assert!(matcher("orders.alice@acme.io.total"));
    assert!(!matcher("orders.total"));
    let bad_matcher = build_dropped_name_matcher(&[json!({"value": "[unclosed"})]);
    assert!(!bad_matcher("orders.alice@acme.io.total"));
    assert!(!is_reference_dropped(
        &MetricNameReference {
            metric_name: "orders.alice@acme.io.total".to_string(),
            service_ids: Some(vec!["other-svc".to_string()]),
            attributes: None,
        },
        "target-svc",
        matcher.as_ref()
    ));
    assert!(is_reference_dropped(
        &MetricNameReference {
            metric_name: "orders.alice@acme.io.total".to_string(),
            service_ids: None,
            attributes: None,
        },
        "target-svc",
        matcher.as_ref()
    ));
    for reason in [
        DropMetricUnavailableReason::NotAMetricName,
        DropMetricUnavailableReason::NoPattern,
        DropMetricUnavailableReason::NoService,
    ] {
        assert!(!reason.sentence().is_empty());
    }
    assert!(build_metric_drop_rule(
        kind::TELEMETRY_METRICS,
        METRIC_NAME_LOCATION,
        "email-address",
        None,
        Some(false),
        Some(false)
    )
    .is_err());
    assert_eq!(
        get_metric_drop_unavailable_reason(
            kind::TELEMETRY_METRICS,
            METRIC_NAME_LOCATION,
            "person-name",
            Some(Uuid::new_v4()),
            Some(false),
            Some(false)
        ),
        Some(DropMetricUnavailableReason::NoPattern)
    );
    assert_eq!(cut_text("hello", 10), "hello");
    assert_eq!(cut_text("abcdefghij", 5), "abcd…");
}

#[tokio::test]
async fn scrub_proof_live_clickhouse_proves_logs_traces_exceptions_rum_metrics_and_plans(
) -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let svc_id = insert_service(&platform.pool, project_id, "Checkout").await?;
    let svc_str = svc_id.to_string();
    let rum_app_id = Uuid::new_v4();
    let rum_str = rum_app_id.to_string();
    let now = Utc::now();
    let t1 = now - Duration::minutes(5);
    let t2 = now - Duration::minutes(3);
    let secret = platform
        .state
        .hooked_service
        .as_ref()
        .ok_or("missing service")?
        .encryption_secret()
        .to_string();

    // Seed ClickHouse across Logs, Traces (with events), Exceptions, Metrics, RumSessions
    let log1_id = Uuid::now_v7().to_string();
    store_ch_rows(
        &ch,
        "LogItemV3",
        &[
            log_row(
                platform.project,
                &svc_str,
                "Contact alice@acme.io for receipt",
                json!({
                    "user.email": "alice@acme.io",
                    "user.phone": "+1 415-202-5309",
                    "customer_name": "Alice Johnson",
                    "password": "super-secret-value-99",
                    "client.ip": "104.21.45.88",
                    "resource.service.version": "2.1.0"
                }),
                t1,
                Some(&log1_id),
                false,
            ),
            log_row(
                platform.project,
                &svc_str,
                "Normal system startup completed",
                json!({
                    "user.email": "clean-status-label",
                    "user.phone": "not-a-phone",
                    "password": "normal-other-value",
                    "client.ip": "healthcheck-ok"
                }),
                t2,
                None,
                false,
            ),
        ],
    )
    .await?;

    store_ch_rows(
        &ch,
        "SpanItemV3",
        &[
            span_row(
                platform.project,
                &svc_str,
                "POST /checkout",
                json!({"customer.email": "bob@acme.io", "customer.code": "1234567890"}),
                json!([{"name": "login", "attributes": {"email": "bob@acme.io", "status": "ok"}}]),
                false,
                false,
                t1,
            ),
            span_row(
                platform.project,
                &svc_str,
                "GET /health",
                json!({"customer.email": "ok-health"}),
                json!([{"name": "login", "attributes": {"email": "none"}}]),
                false,
                false,
                t2,
            ),
        ],
    )
    .await?;

    store_ch_rows(
        &ch,
        "ExceptionItemV3",
        &[exception_row(
            platform.project,
            &svc_str,
            "Failed for carol@acme.io",
            "Error: carol@acme.io\n at src/pay.ts:10",
            json!({"user.email": "carol@acme.io", "password": "raw-password-xyz"}),
            t1,
        )],
    )
    .await?;

    store_ch_rows(
        &ch,
        "MetricItemV3",
        &[
            metric_row(
                platform.project,
                &svc_str,
                "checkout.requests",
                json!({"user.email": "dave@acme.io"}),
                t1,
            ),
            metric_row(
                platform.project,
                &svc_str,
                "checkout.requests",
                json!({"user.email": "anonymous"}),
                t2,
            ),
        ],
    )
    .await?;

    store_ch_rows(
        &ch,
        "RumSessionV1",
        &[
            rum_session_row(
                platform.project,
                &rum_str,
                "sess-1",
                json!({"user.email": "eve@acme.io", "pin": "123456789"}),
                "eve@acme.io",
                json!({"email": "eve@acme.io"}),
                "https://shop.io/checkout",
                "3.0.0",
                t1,
            ),
            rum_session_row(
                platform.project,
                &rum_str,
                "sess-2",
                json!({"user.email": "guest-session"}),
                "guest",
                json!({}),
                "https://shop.io/home",
                "3.0.0",
                t2,
            ),
        ],
    )
    .await?;

    let setup = scan_setup(&platform.pool, project_id, "", now).await?;
    let mut cache = ProofRowCache::default();

    // 1. Logs body with kept sample_records + ProofRowCache reuse
    let sample_rec = FindingSampleRecord {
        time: t1.to_rfc3339_opts(SecondsFormat::Millis, true),
        trace_id: Some("0123456789abcdef0123456789abcdef".to_string()),
        span_id: Some("0123456789abcdef".to_string()),
        log_id: Some(log1_id.clone()),
        session_id: None,
        metric_name: None,
    };
    let log_finding = ScrubProofFinding {
        finding_id: Some("f-log-body"),
        kind: kind::TELEMETRY_LOGS,
        data_type_id: "email-address",
        location: "body",
        sample_records: std::slice::from_ref(&sample_rec),
        last_seen_at: Some(now),
        is_found_by_model: false,
    };
    let log_rule = ScrubProofRule {
        signal: ScrubRuleSignal::Log,
        pattern_type: "email",
        custom_regex: None,
        attribute_keys: &[],
        scrub_action: "mask",
        fields_to_scrub: "body",
        service_id: &svc_str,
    };
    let out1 = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &log_rule,
        &log_finding,
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert!(out1.covers, "expected email body rule to prove: {out1:?}");
    assert_eq!(out1.failure, None);
    assert!(out1.proof.finding_records_read >= 1);
    assert!(out1.proof.values_with_data >= 1);
    assert_eq!(out1.proof.values_still_with_data, 0);
    // Second call hits ProofRowCache
    let out1_cached = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &log_rule,
        &log_finding,
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert!(out1_cached.covers);

    // Log attribute with found-by-name placeholder (`person-name` on `customer_name`)
    let pw_finding = ScrubProofFinding {
        finding_id: Some("f-pw"),
        kind: kind::TELEMETRY_LOGS,
        data_type_id: "person-name",
        location: "attributes.customer_name",
        sample_records: &[],
        last_seen_at: Some(now),
        is_found_by_model: false,
    };
    let pw_out = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            signal: ScrubRuleSignal::Log,
            pattern_type: "namedKeys",
            custom_regex: None,
            attribute_keys: &["customer_name".to_string()],
            scrub_action: "redact",
            fields_to_scrub: "attributes",
            service_id: &svc_str,
        },
        &pw_finding,
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert!(
        pw_out.covers,
        "namedKeys should cover person-name: {pw_out:?}"
    );

    let phone_out = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            signal: ScrubRuleSignal::Log,
            pattern_type: "phoneNumber",
            custom_regex: None,
            attribute_keys: &[],
            scrub_action: "mask",
            fields_to_scrub: "attributes",
            service_id: &svc_str,
        },
        &ScrubProofFinding {
            finding_id: None,
            kind: kind::TELEMETRY_LOGS,
            data_type_id: "phone-number",
            location: "attributes.user.phone",
            sample_records: &[],
            last_seen_at: Some(now),
            is_found_by_model: false,
        },
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert_eq!(phone_out.failure, None);

    // 2. Traces attributes + span events
    let trace_ev_out = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            signal: ScrubRuleSignal::Trace,
            pattern_type: "email",
            custom_regex: None,
            attribute_keys: &[],
            scrub_action: "mask",
            fields_to_scrub: "events",
            service_id: &svc_str,
        },
        &ScrubProofFinding {
            finding_id: Some("f-ev"),
            kind: kind::TELEMETRY_TRACES,
            data_type_id: "email-address",
            location: "events.login.email",
            sample_records: &[],
            last_seen_at: Some(now),
            is_found_by_model: false,
        },
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert!(
        trace_ev_out.covers,
        "trace event email should prove: {trace_ev_out:?}"
    );

    // 3. Exceptions: Attributes target does not apply; Events target proves message
    let exc_finding = ScrubProofFinding {
        finding_id: Some("f-exc"),
        kind: kind::TELEMETRY_EXCEPTIONS,
        data_type_id: "email-address",
        location: "message",
        sample_records: &[],
        last_seen_at: Some(now),
        is_found_by_model: false,
    };
    let exc_no_apply = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            signal: ScrubRuleSignal::Trace,
            pattern_type: "email",
            custom_regex: None,
            attribute_keys: &[],
            scrub_action: "mask",
            fields_to_scrub: "attributes",
            service_id: &svc_str,
        },
        &exc_finding,
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert!(!exc_no_apply.covers);
    let exc_apply = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            signal: ScrubRuleSignal::Trace,
            pattern_type: "email",
            custom_regex: None,
            attribute_keys: &[],
            scrub_action: "mask",
            fields_to_scrub: "events",
            service_id: &svc_str,
        },
        &exc_finding,
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert!(
        exc_apply.covers,
        "exception events rule should prove: {exc_apply:?}"
    );

    // 4. RumSessions tags provable vs identifiedUserLabel NotProvable
    let rum_tag_out = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            signal: ScrubRuleSignal::Log,
            pattern_type: "email",
            custom_regex: None,
            attribute_keys: &[],
            scrub_action: "mask",
            fields_to_scrub: "attributes",
            service_id: "",
        },
        &ScrubProofFinding {
            finding_id: Some("f-rum"),
            kind: kind::TELEMETRY_SESSION_REPLAYS,
            data_type_id: "email-address",
            location: "sessions.tags.user.email",
            sample_records: &[],
            last_seen_at: Some(now),
            is_found_by_model: false,
        },
        &setup,
        Some(&rum_str),
        &secret,
        now,
    )
    .await;
    assert!(
        rum_tag_out.covers,
        "RUM session tag rule should prove: {rum_tag_out:?}"
    );

    let rum_label_out = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &log_rule,
        &ScrubProofFinding {
            finding_id: None,
            kind: kind::TELEMETRY_SESSION_REPLAYS,
            data_type_id: "email-address",
            location: "sessions.identifiedUserLabel",
            sample_records: &[],
            last_seen_at: Some(now),
            is_found_by_model: false,
        },
        &setup,
        Some(&rum_str),
        &secret,
        now,
    )
    .await;
    assert_eq!(rum_label_out.failure, Some(ScrubProofFailure::NotProvable));

    // Invalid rule, empty owner, nothing-to-prove-on, and model unavailable
    let bad_rule_out = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            pattern_type: "not_a_real_pattern",
            ..log_rule
        },
        &log_finding,
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert_eq!(
        bad_rule_out.failure,
        Some(ScrubProofFailure::RuleScrubsNothing)
    );

    let no_owner_out = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            service_id: "",
            ..log_rule
        },
        &log_finding,
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert_eq!(no_owner_out.failure, Some(ScrubProofFailure::NotProvable));

    let empty_svc = Uuid::new_v4().to_string();
    let nothing_out = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &ScrubProofRule {
            service_id: &empty_svc,
            ..log_rule
        },
        &ScrubProofFinding {
            sample_records: &[],
            ..log_finding
        },
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert_eq!(
        nothing_out.failure,
        Some(ScrubProofFailure::NothingToProveOn)
    );

    let model_unavail_out = prove_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &log_rule,
        &ScrubProofFinding {
            is_found_by_model: true,
            ..log_finding
        },
        &setup,
        None,
        &secret,
        now,
    )
    .await;
    assert_eq!(
        model_unavail_out.failure,
        Some(ScrubProofFailure::ModelUnavailable)
    );

    // 5. prove_metric_scrub_rule (All, Any, NotProvable, RuleScrubsNothing)
    let metric_finding = ScrubProofFinding {
        finding_id: Some("f-met"),
        kind: kind::TELEMETRY_METRICS,
        data_type_id: "email-address",
        location: "attributes.user.email",
        sample_records: &[],
        last_seen_at: Some(now),
        is_found_by_model: false,
    };
    let m_filter = to_pipeline_metric_filter("Attribute", Some("user.email"), "Is Present", None)
        .ok_or("metric filter")?;
    let m_all = prove_metric_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &svc_str,
        "user.email",
        std::slice::from_ref(&m_filter),
        MetricFilterCombinator::All,
        "[REDACTED]",
        &metric_finding,
        &setup,
        now,
    )
    .await;
    assert!(m_all.covers, "metric All rule should prove: {m_all:?}");
    let m_any = prove_metric_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &svc_str,
        "user.email",
        std::slice::from_ref(&m_filter),
        MetricFilterCombinator::Any,
        "[REDACTED]",
        &metric_finding,
        &setup,
        now,
    )
    .await;
    assert!(m_any.covers);
    let m_bad_kind = prove_metric_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        &svc_str,
        "user.email",
        &[],
        MetricFilterCombinator::All,
        "[REDACTED]",
        &log_finding,
        &setup,
        now,
    )
    .await;
    assert_eq!(m_bad_kind.failure, Some(ScrubProofFailure::NotProvable));
    let m_bad_key = prove_metric_scrub_rule(
        &ch,
        &mut cache,
        project_id,
        "not-a-uuid",
        "",
        &[],
        MetricFilterCombinator::All,
        "[REDACTED]",
        &metric_finding,
        &setup,
        now,
    )
    .await;
    assert_eq!(
        m_bad_key.failure,
        Some(ScrubProofFailure::RuleScrubsNothing)
    );

    // 6. read_scrub_place_values (holding + others, plus ModelUnavailable -> None)
    let split = read_scrub_place_values(&ch, project_id, &log_finding, &svc_str, &setup, now).await;
    let (holding, others) = split.ok_or("expected split values")?;
    assert!(!holding.is_empty());
    assert!(!others.is_empty());
    assert!(read_scrub_place_values(
        &ch,
        project_id,
        &ScrubProofFinding {
            is_found_by_model: true,
            ..log_finding
        },
        &svc_str,
        &setup,
        now
    )
    .await
    .is_none());

    // 7. read_project_data_type_pattern + read_scrub_plan_finding_record + plan_proven_scrub_rule
    let custom_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityCustomDataType" ("_id", "version", "projectId", "name",
               "category", "sensitivity", "pattern", "ignoreCase")
           VALUES ($1, 1, $2, 'Order Token', 'Internal', 'Internal', 'ORD-[0-9]{6}', true)"#,
    )
    .bind(custom_id)
    .bind(project_id)
    .execute(&platform.pool)
    .await?;
    let custom_dt_id = format!("custom:{custom_id}");
    let pt = read_project_data_type_pattern(&platform.pool, project_id, &custom_dt_id).await;
    assert_eq!(
        pt.as_ref().and_then(|p| p.pattern.as_deref()),
        Some("ORD-[0-9]{6}")
    );
    assert!(pt.as_ref().is_some_and(|p| p.ignore_case));
    assert!(
        read_project_data_type_pattern(&platform.pool, project_id, "email-address")
            .await
            .is_none()
    );

    let log_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_LOGS,
        svc_id,
        true,
        "Checkout Logs",
    )
    .await?;
    let f_id = insert_finding(
        &platform.pool,
        project_id,
        log_store,
        "email-address",
        "Email Address",
        "Contact and identity",
        "body",
        Some(json!([{"time": t1.to_rfc3339_opts(SecondsFormat::Millis, true), "logId": log1_id}])),
        Some(now),
        false,
    )
    .await?;
    let target = scrub_target(Some(kind::TELEMETRY_LOGS), "body").ok_or("target")?;
    let rec = read_scrub_plan_finding_record(
        &platform.pool,
        project_id,
        f_id,
        kind::TELEMETRY_LOGS,
        target.clone(),
    )
    .await
    .ok_or("expected record")?;
    assert_eq!(rec.sample_records.len(), 1);

    // Without ClickHouse -> not proven, chosen=None
    let no_ch = plan_proven_scrub_rule(
        &platform.pool,
        None,
        project_id,
        &rec,
        &svc_str,
        None,
        &setup,
        &secret,
        now,
    )
    .await;
    assert!(!no_ch.is_proven && no_ch.chosen.is_none());

    // With ClickHouse -> proven
    let proven = plan_proven_scrub_rule(
        &platform.pool,
        Some(&ch),
        project_id,
        &rec,
        &svc_str,
        None,
        &setup,
        &secret,
        now,
    )
    .await;
    assert!(proven.is_proven && proven.chosen.is_some());

    // Unprovable service -> falls back to pick_unproven_scrub_rule_candidate
    let unproven = plan_proven_scrub_rule(
        &platform.pool,
        Some(&ch),
        project_id,
        &rec,
        &empty_svc,
        None,
        &setup,
        &secret,
        now,
    )
    .await;
    assert!(!unproven.is_proven && unproven.chosen.is_some());

    // Explicit failing custom regex -> chosen=None
    let bad_cand = ScrubRuleCandidate {
        source: ScrubRuleSource::OneUptimeAi,
        signal: ScrubRuleSignal::Log,
        pattern_type: "custom".to_string(),
        custom_regex: Some("NEVER_MATCHES_XYZ_999".to_string()),
        attribute_keys: Vec::new(),
        scrub_action: "redact".to_string(),
        fields_to_scrub: "body".to_string(),
        hashes_for_security_events: false,
    };
    let failed_plan = plan_proven_scrub_rule_with_candidates(
        &platform.pool,
        Some(&ch),
        project_id,
        &rec,
        &svc_str,
        None,
        Some(vec![bad_cand]),
        &setup,
        &secret,
        now,
    )
    .await;
    assert!(!failed_plan.is_proven && failed_plan.chosen.is_none());

    // IP address with SecurityLogSource enabled -> hashes for Security Events
    sqlx::query(
        r#"INSERT INTO "SecurityLogSource" ("_id", "version", "projectId", "isEnabled")
           VALUES ($1, 1, $2, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&platform.pool)
    .await?;
    let ip_rec = ScrubPlanFindingRecord {
        finding_id: Uuid::new_v4().to_string(),
        kind: kind::TELEMETRY_LOGS.to_string(),
        data_type_id: "ip-address".to_string(),
        data_category: Some("Contact and identity".to_string()),
        location: "attributes.client.ip".to_string(),
        target: scrub_target(Some(kind::TELEMETRY_LOGS), "attributes.client.ip")
            .ok_or("ip target")?,
        sample_records: Vec::new(),
        last_seen_at: Some(now),
        project_type: None,
        is_found_by_model: false,
        is_found_by_context: None,
        ai_scrub_rule_input_hash: None,
        ai_scrub_rules: None,
    };
    let ip_plan = plan_proven_scrub_rule(
        &platform.pool,
        Some(&ch),
        project_id,
        &ip_rec,
        &svc_str,
        None,
        &setup,
        &secret,
        now,
    )
    .await;
    assert!(ip_plan.is_proven);
    assert!(ip_plan
        .chosen
        .as_ref()
        .is_some_and(|c| c.candidate.scrub_action == "hash"));

    Ok(())
}

#[tokio::test]
async fn telemetry_occurrences_covers_all_eight_clickhouse_sources_prefilters_and_unavailable_gates(
) -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let svc_id = insert_service(&platform.pool, project_id, "Billing").await?;
    let svc_str = svc_id.to_string();
    let rum_id = Uuid::new_v4();
    let rum_str = rum_id.to_string();
    let now = Utc::now();
    let t1 = now - Duration::minutes(4);
    let t2 = now - Duration::minutes(2);

    let log_id = Uuid::now_v7().to_string();
    store_ch_rows(
        &ch,
        "LogItemV3",
        &[
            log_row(
                platform.project,
                &svc_str,
                "Invoice sent to alice@acme.io",
                json!({
                    "items.0.email": "alice@acme.io",
                    "resource.service.version": "1.2.3"
                }),
                t1,
                Some(&log_id),
                false,
            ),
            log_row(
                platform.project,
                &rum_str,
                "Browser log bob@acme.io",
                json!({"user.email": "bob@acme.io"}),
                t1,
                None,
                true,
            ),
        ],
    )
    .await?;

    store_ch_rows(
        &ch,
        "SpanItemV3",
        &[
            span_row(
                platform.project,
                &svc_str,
                "POST /invoice",
                json!({"user.email": "carol@acme.io"}),
                json!([{"name": "user_login", "attributes": {"email": "carol@acme.io"}}]),
                false,
                false,
                t1,
            ),
            span_row(
                platform.project,
                &svc_str,
                "llm.chat",
                json!({"gen_ai.prompt.0.content": "My email is dave@acme.io"}),
                json!([]),
                true,
                false,
                t1,
            ),
            span_row(
                platform.project,
                &rum_str,
                "click checkout",
                json!({"user.email": "eve@acme.io"}),
                json!([]),
                false,
                true,
                t1,
            ),
        ],
    )
    .await?;

    store_ch_rows(
        &ch,
        "ExceptionItemV3",
        &[exception_row(
            platform.project,
            &svc_str,
            "Failed for frank@acme.io",
            "at charge (src/charge.ts:10) frank@acme.io",
            json!({"customer.email": "frank@acme.io"}),
            t1,
        )],
    )
    .await?;

    store_ch_rows(
        &ch,
        "MetricItemV3",
        &[
            metric_row(
                platform.project,
                &svc_str,
                "billing.grace@acme.io.count",
                json!({"user.email": "grace@acme.io"}),
                t1,
            ),
            // Duplicate series deduplicated by read_occurrence_rows
            metric_row(
                platform.project,
                &svc_str,
                "billing.grace@acme.io.count",
                json!({"user.email": "grace@acme.io"}),
                t2,
            ),
        ],
    )
    .await?;

    store_ch_rows(
        &ch,
        "RumSessionV1",
        &[
            rum_session_row(
                platform.project,
                &rum_str,
                "dup-sess",
                json!({"email": "heidi@acme.io"}),
                "heidi@acme.io",
                json!({"email": "heidi@acme.io"}),
                "https://shop.io/account",
                "4.0.0",
                t1,
            ),
            // Duplicate sessionId deduplicated
            rum_session_row(
                platform.project,
                &rum_str,
                "dup-sess",
                json!({"email": "heidi@acme.io"}),
                "heidi@acme.io",
                json!({"email": "heidi@acme.io"}),
                "https://shop.io/account",
                "4.0.0",
                t2,
            ),
        ],
    )
    .await?;

    // Check statement building with version filter + prefix/pattern attributes + events
    let long_key = format!("attributes.{}", "k".repeat(260));
    let log_prefix_plan =
        plan_occurrence_read(Some(kind::TELEMETRY_LOGS), Some(&long_key)).ok_or("prefix plan")?;
    let log_pattern_plan =
        plan_occurrence_read(Some(kind::TELEMETRY_LOGS), Some("attributes.items[].email"))
            .ok_or("pattern plan")?;
    let mut ver_stmt = ou_db_ch::Statement::new();
    append_record_version(&mut ver_stmt, TelemetrySampleSource::Logs);
    assert!(ver_stmt.sql.contains("resource.service.version") || !ver_stmt.params.is_empty());
    let mut rum_ver_stmt = ou_db_ch::Statement::new();
    append_record_version(&mut rum_ver_stmt, TelemetrySampleSource::RumSessions);
    assert!(rum_ver_stmt.sql.contains("appVersion"));
    let stmt_with_ver = build_telemetry_occurrence_statement(&OccurrenceStatementInput {
        window: TelemetryReadWindow {
            project_id,
            since: now - Duration::hours(1),
            until: now,
        },
        plan: &log_prefix_plan,
        owner_id: &svc_str,
        limit: 10,
        caps: TelemetrySampleCaps::for_source(TelemetrySampleSource::Logs, None),
        records: &[],
        prefilter: Some("@"),
        service_version: Some("1.2.3"),
        reads_service_version: true,
    });
    assert!(stmt_with_ver.sql.contains("startsWith"));
    let stmt_with_pat = build_telemetry_occurrence_statement(&OccurrenceStatementInput {
        window: TelemetryReadWindow {
            project_id,
            since: now - Duration::hours(1),
            until: now,
        },
        plan: &log_pattern_plan,
        owner_id: &svc_str,
        limit: 10,
        caps: TelemetrySampleCaps::for_source(TelemetrySampleSource::Logs, None),
        records: &[],
        prefilter: None,
        service_version: None,
        reads_service_version: false,
    });
    assert!(stmt_with_pat.sql.contains("match("));

    let setup = scan_setup(&platform.pool, project_id, "", now).await?;
    let cases: Vec<(&str, &str, &str, OccurrenceRecordKind)> = vec![
        (
            kind::TELEMETRY_LOGS,
            "body",
            &svc_str,
            OccurrenceRecordKind::Log,
        ),
        (
            kind::TELEMETRY_LOGS,
            "attributes.items[].email",
            &svc_str,
            OccurrenceRecordKind::Log,
        ),
        (
            kind::TELEMETRY_TRACES,
            "attributes.user.email",
            &svc_str,
            OccurrenceRecordKind::Span,
        ),
        (
            kind::TELEMETRY_TRACES,
            "events.user_login.email",
            &svc_str,
            OccurrenceRecordKind::Span,
        ),
        (
            kind::TELEMETRY_AI_CONVERSATIONS,
            "gen_ai.prompt[].content",
            &svc_str,
            OccurrenceRecordKind::AiCall,
        ),
        (
            kind::TELEMETRY_EXCEPTIONS,
            "message",
            &svc_str,
            OccurrenceRecordKind::Exception,
        ),
        (
            kind::TELEMETRY_EXCEPTIONS,
            "stackTrace",
            &svc_str,
            OccurrenceRecordKind::Exception,
        ),
        (
            kind::TELEMETRY_EXCEPTIONS,
            "attributes.customer.email",
            &svc_str,
            OccurrenceRecordKind::Exception,
        ),
        (
            kind::TELEMETRY_METRICS,
            "attributes.user.email",
            &svc_str,
            OccurrenceRecordKind::Metric,
        ),
        (
            kind::TELEMETRY_METRICS,
            METRIC_NAME_LOCATION,
            &svc_str,
            OccurrenceRecordKind::Metric,
        ),
        (
            kind::TELEMETRY_SESSION_REPLAYS,
            "logs.attributes.user.email",
            &rum_str,
            OccurrenceRecordKind::Log,
        ),
        (
            kind::TELEMETRY_SESSION_REPLAYS,
            "spans.attributes.user.email",
            &rum_str,
            OccurrenceRecordKind::Span,
        ),
        (
            kind::TELEMETRY_SESSION_REPLAYS,
            "sessions.tags.email",
            &rum_str,
            OccurrenceRecordKind::Session,
        ),
        (
            kind::TELEMETRY_SESSION_REPLAYS,
            "sessions.identifiedUserLabel",
            &rum_str,
            OccurrenceRecordKind::Session,
        ),
        (
            kind::TELEMETRY_SESSION_REPLAYS,
            "sessions.identifiedUserTraits.email",
            &rum_str,
            OccurrenceRecordKind::Session,
        ),
    ];
    for (store_kind, loc, owner, expected_kind) in cases {
        let plan = plan_occurrence_read(Some(store_kind), Some(loc))
            .ok_or_else(|| format!("missing plan for {store_kind} @ {loc}"))?;
        let res = find_telemetry_finding_occurrences(
            &ch,
            project_id,
            &plan,
            owner,
            loc,
            "email-address",
            &setup,
            &[],
            Some(now),
            now,
            false,
        )
        .await?;
        assert!(
            !res.occurrences.is_empty(),
            "expected occurrence for {store_kind} @ {loc}, got {res:?}"
        );
        assert_eq!(res.occurrences[0].record_kind, expected_kind);
        assert_eq!(res.source, Some(OccurrencesSource::SampleWindow));
        // Metric & Session dedup yields 1
        if store_kind == kind::TELEMETRY_METRICS || loc.starts_with("sessions.") {
            assert_eq!(res.occurrences.len(), 1, "dedup for {store_kind} @ {loc}");
        }
    }

    // Recent source (neither sample_records nor last_seen_at) + SampledRecords source + ModelUnavailable
    let log_plan = plan_occurrence_read(Some(kind::TELEMETRY_LOGS), Some("body")).ok_or("plan")?;
    let recent = find_telemetry_finding_occurrences(
        &ch,
        project_id,
        &log_plan,
        &svc_str,
        "body",
        "email-address",
        &setup,
        &[],
        None,
        now,
        false,
    )
    .await?;
    assert_eq!(recent.source, Some(OccurrencesSource::Recent));
    assert!(!recent.occurrences.is_empty());

    let sampled = find_telemetry_finding_occurrences(
        &ch,
        project_id,
        &log_plan,
        &svc_str,
        "body",
        "email-address",
        &setup,
        &[FindingSampleRecord {
            time: t1.to_rfc3339_opts(SecondsFormat::Millis, true),
            trace_id: None,
            span_id: None,
            log_id: Some(log_id),
            session_id: None,
            metric_name: None,
        }],
        Some(now),
        now,
        false,
    )
    .await?;
    assert_eq!(sampled.source, Some(OccurrencesSource::SampledRecords));
    assert_eq!(sampled.occurrences.len(), 1);

    let model_unavail = find_telemetry_finding_occurrences(
        &ch,
        project_id,
        &log_plan,
        &svc_str,
        "body",
        "person-name",
        &setup,
        &[],
        Some(now),
        now,
        true,
    )
    .await?;
    assert_eq!(
        model_unavail.unavailable_reason,
        Some(OccurrencesUnavailableReason::ModelUnavailable)
    );

    // Top-level get_finding_occurrences unavailable & error branches
    assert_eq!(
        telemetry_store_owner_id(
            Some(kind::TELEMETRY_SESSION_REPLAYS),
            None,
            Some(&telemetry_store_key(
                &rum_str,
                kind::TELEMETRY_SESSION_REPLAYS
            ))
        ),
        Some(rum_str.clone())
    );
    let root = InteractionProps::root();
    assert!(get_finding_occurrences(
        &platform.pool,
        Some(&ch),
        project_id,
        Uuid::new_v4(),
        &root,
        now
    )
    .await
    .is_err());

    let s3_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::AWS_S3_BUCKET,
        svc_id,
        false,
        "S3",
    )
    .await?;
    let s3_f = insert_finding(
        &platform.pool,
        project_id,
        s3_store,
        "email-address",
        "Email",
        "Contact and identity",
        "a.csv",
        None,
        Some(now),
        false,
    )
    .await?;
    assert!(
        get_finding_occurrences(&platform.pool, Some(&ch), project_id, s3_f, &root, now)
            .await
            .is_err()
    );

    let log_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_LOGS,
        svc_id,
        true,
        "Logs",
    )
    .await?;
    let unreadable_f = insert_finding(
        &platform.pool,
        project_id,
        log_store,
        "email-address",
        "Email",
        "Contact and identity",
        "not_a_real_place",
        None,
        Some(now),
        false,
    )
    .await?;
    let u1 = get_finding_occurrences(
        &platform.pool,
        Some(&ch),
        project_id,
        unreadable_f,
        &root,
        now,
    )
    .await?;
    assert_eq!(
        u1.unavailable_reason,
        Some(OccurrencesUnavailableReason::UnreadableLocation)
    );

    let no_owner_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
           VALUES ($1, 1, $2, 'Orphan Logs', 'orphan:logs', $3)"#,
    )
    .bind(no_owner_store)
    .bind(project_id)
    .bind(kind::TELEMETRY_LOGS)
    .execute(&platform.pool)
    .await?;
    let no_owner_f = insert_finding(
        &platform.pool,
        project_id,
        no_owner_store,
        "email-address",
        "Email",
        "Contact and identity",
        "body",
        None,
        Some(now),
        false,
    )
    .await?;
    let u2 = get_finding_occurrences(
        &platform.pool,
        Some(&ch),
        project_id,
        no_owner_f,
        &root,
        now,
    )
    .await?;
    assert_eq!(
        u2.unavailable_reason,
        Some(OccurrencesUnavailableReason::NoOwner)
    );

    // NoTelemetryAccess for caller without log read permission
    let ok_f = insert_finding(
        &platform.pool,
        project_id,
        log_store,
        "email-address",
        "Email",
        "Contact and identity",
        "body",
        None,
        Some(now),
        false,
    )
    .await?;
    let no_perms = InteractionProps {
        is_root: false,
        is_master_admin: false,
        user_id: Some(Uuid::new_v4().to_string()),
        tenant_id: Some(platform.project.to_string()),
        ..InteractionProps::default()
    };
    let u3 = get_finding_occurrences(&platform.pool, Some(&ch), project_id, ok_f, &no_perms, now)
        .await?;
    assert_eq!(
        u3.unavailable_reason,
        Some(OccurrencesUnavailableReason::NoTelemetryAccess)
    );

    // ClickHouse = None: non-model returns BadData; model returns ModelUnavailable
    let err_no_ch = get_finding_occurrences(&platform.pool, None, project_id, ok_f, &root, now)
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(err_no_ch.contains(OCCURRENCES_READ_FAILED_MESSAGE));
    let model_f = insert_finding(
        &platform.pool,
        project_id,
        log_store,
        "person-name",
        "Person Name",
        "Contact and identity",
        "body",
        None,
        Some(now),
        true,
    )
    .await?;
    let u4 = get_finding_occurrences(&platform.pool, None, project_id, model_f, &root, now).await?;
    assert_eq!(
        u4.unavailable_reason,
        Some(OccurrencesUnavailableReason::ModelUnavailable)
    );

    Ok(())
}

/// The records of a finding in recorded sessions show on a plan that opens those sessions, and
/// on a lower one the answer says that it is the plan. The other telemetry's show on every plan,
/// the browser's log lines too. (There is no ClickHouse here, so a read that is let through ends
/// at the missing store.)
#[tokio::test]
async fn records_in_recorded_sessions_show_on_a_plan_that_opens_them() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let pool = &platform.pool;
    let project_id = Uuid::parse_str(platform.project)?;
    let service = insert_service(pool, project_id, "shop-api").await?;
    let application = Uuid::new_v4();
    let logs = kind::TELEMETRY_LOGS;
    let replays = kind::TELEMETRY_SESSION_REPLAYS;
    let logs = insert_telemetry_store(pool, project_id, logs, service, true, "Logs").await?;
    let replays =
        insert_telemetry_store(pool, project_id, replays, application, false, "Shop").await?;
    let person = |plan: Option<PlanType>| {
        let mut props =
            InteractionProps::for_user(Uuid::new_v4().to_string(), Some(platform.project));
        props.user_tenant_access_permission.insert(
            platform.project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        props.current_plan = plan;
        props
    };
    let now = Utc::now();
    for (store, location, needs_a_plan) in [
        (replays, "sessions.identifiedUserLabel", true),
        (replays, "sessions.tags.customer", true),
        (replays, "logs.attributes.user.email", false),
        (logs, "body", false),
    ] {
        let finding = insert_finding(
            pool,
            project_id,
            store,
            "email-address",
            "Email",
            "Contact and identity",
            location,
            None,
            Some(now),
            false,
        )
        .await?;
        for (plan, opens_replays) in [
            (Some(PlanType::Free), false),
            (Some(PlanType::Growth), true),
            (None, true),
        ] {
            let caller = person(plan);
            let shown =
                get_finding_occurrences(pool, None, project_id, finding, &caller, now).await;
            if needs_a_plan && !opens_replays {
                let shown = shown?;
                assert!(shown.occurrences.is_empty(), "{location} on {plan:?}");
                assert_eq!(
                    shown.unavailable_reason,
                    Some(OccurrencesUnavailableReason::SessionReplayNotInPlan),
                    "{location} on {plan:?}"
                );
            } else {
                let read = shown.err().map(|error| error.to_string());
                assert!(
                    read.is_some_and(|error| error.contains(OCCURRENCES_READ_FAILED_MESSAGE)),
                    "{location} on {plan:?}"
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn telemetry_leak_locator_and_leak_fix_cover_service_rum_source_maps_and_code_tasks(
) -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start_full(Some(ch.clone()), None, None, None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.as_ref().ok_or("service")?;
    let code_tasks = platform.state.code_tasks.as_ref().ok_or("code_tasks")?;
    let now = Utc::now();
    let t1 = now - Duration::minutes(5);
    let dashboard = DashboardUrl::new(true, "app.example.com");

    // Pure source map parsing
    let sm_json = json!({
        "version": 3,
        "sources": [
            "webpack:///./src/checkout/pay.ts",
            "webpack:///./node_modules/lodash/index.js",
            "webpack/bootstrap",
            "(webpack)/buildin/global.js",
            "src/checkout/pay.ts"
        ]
    })
    .to_string();
    assert_eq!(
        read_source_map_sources(&sm_json),
        vec!["src/checkout/pay.ts"]
    );
    assert!(read_source_map_sources("not json").is_empty());

    // Build leak record statements across all 8 sources
    let rec = FindingSampleRecord {
        time: t1.to_rfc3339_opts(SecondsFormat::Millis, true),
        trace_id: Some("t1".to_string()),
        span_id: Some("s1".to_string()),
        log_id: Some("l1".to_string()),
        session_id: Some("sess1".to_string()),
        metric_name: Some("m1".to_string()),
    };
    let svc_id = insert_service(&platform.pool, project_id, "orders-api").await?;
    let svc_str = svc_id.to_string();
    assert!(build_leak_record_statement(
        project_id,
        TelemetrySampleSource::Logs,
        false,
        &svc_str,
        &[]
    )
    .is_none());
    for src in [
        TelemetrySampleSource::Logs,
        TelemetrySampleSource::Traces,
        TelemetrySampleSource::AiConversations,
        TelemetrySampleSource::Exceptions,
        TelemetrySampleSource::Metrics,
        TelemetrySampleSource::RumLogs,
        TelemetrySampleSource::RumSpans,
        TelemetrySampleSource::RumSessions,
    ] {
        let stmt = build_leak_record_statement(
            project_id,
            src,
            true,
            &svc_str,
            std::slice::from_ref(&rec),
        );
        assert!(stmt.is_some(), "expected statement for {src:?}");
    }

    // Seed ClickHouse rows for service + RUM app
    let rum_app_id = Uuid::new_v4();
    let rum_str = rum_app_id.to_string();
    let rum_sm_svc = insert_service(&platform.pool, project_id, "web-storefront").await?;
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier")
           VALUES ($1, 1, $2, 'Web Storefront', 'web-storefront', 'web-storefront')"#,
    )
    .bind(rum_app_id)
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    // One map kept by its hash, and one that holds its JSON
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMapContent" ("_id", "version", "projectId", "serviceId", "contentHash", "sizeInBytes", "compressedContent")
           VALUES ($1, 1, $2, $3, 'hash-sm-1', $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(rum_sm_svc)
    .bind(i32::try_from(sm_json.len())?)
    .bind(compress_source_map_brotli(&sm_json)?)
    .execute(&platform.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMap" ("_id", "version", "projectId", "serviceId", "serviceVersion", "bundlePath", "contentHash", "sizeInBytes")
           VALUES ($1, 1, $2, $3, '1.0.0', 'app.js.map', 'hash-sm-1', 256)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(rum_sm_svc)
    .execute(&platform.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMap" ("_id", "version", "projectId", "serviceId", "serviceVersion", "bundlePath", "content", "sizeInBytes")
           VALUES ($1, 1, $2, $3, '1.0.0', 'inline.js.map', $4, 128)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(rum_sm_svc)
    .bind(json!({"version": 3, "sources": ["src/cart/drawer.ts"]}).to_string())
    .execute(&platform.pool)
    .await?;

    let log_id = Uuid::now_v7().to_string();
    store_ch_rows(
        &ch,
        "LogItemV3",
        &[
            log_row(
                platform.project,
                &svc_str,
                "Order receipt emailed to alice@acme.io",
                json!({
                    "code.filepath": "src/orders/receipt.ts",
                    "code.function": "sendReceipt",
                    "code.lineno": "88",
                    "scope.name": "orders.logger",
                    "user.email": "alice@acme.io"
                }),
                t1,
                Some(&log_id),
                false,
            ),
            log_row(
                platform.project,
                &rum_str,
                "Checkout clicked by bob@acme.io",
                json!({
                    "user.email": "bob@acme.io",
                    "url.path": "/checkout",
                    "resource.service.version": "1.0.0",
                    "exception.stacktrace": "Error: boom\n    at fn (https://cdn.shop.io/app.min.js:1:42)"
                }),
                t1,
                None,
                true,
            ),
        ],
    )
    .await?;

    store_ch_rows(
        &ch,
        "ExceptionItemV3",
        &[exception_row(
            platform.project,
            &svc_str,
            "Card failed for alice@acme.io",
            "at chargeCard (src/payments/charge.ts:42)",
            json!({}),
            t1,
        )],
    )
    .await?;

    // Locate findings (including ClickHouse=None, non-UUID owner, empty sample_records fallback, and RumLogs)
    let setup = scan_setup(&platform.pool, project_id, "", now).await?;
    let name_of = |id: &str| id.to_string();
    let f_loc_log = TelemetryLeakFindingToLocate {
        finding_id: "loc-1".to_string(),
        store_kind: kind::TELEMETRY_LOGS.to_string(),
        owner_id: svc_str.clone(),
        source_map_service_id: None,
        location: "body".to_string(),
        data_type_id: "email-address".to_string(),
        sample_records: Vec::new(), // triggers find_records fallback
        last_seen_at: Some(now),
        is_found_by_model: false,
    };
    let f_loc_rum = TelemetryLeakFindingToLocate {
        finding_id: "loc-2".to_string(),
        store_kind: kind::TELEMETRY_SESSION_REPLAYS.to_string(),
        owner_id: rum_str.clone(),
        source_map_service_id: Some(rum_sm_svc.to_string()),
        location: "logs.attributes.user.email".to_string(),
        data_type_id: "email-address".to_string(),
        sample_records: Vec::new(),
        last_seen_at: Some(now),
        is_found_by_model: false,
    };
    let f_loc_bad = TelemetryLeakFindingToLocate {
        finding_id: "loc-bad".to_string(),
        owner_id: "not-a-uuid".to_string(),
        ..f_loc_log.clone()
    };
    assert_eq!(
        locate_finding(
            &platform.pool,
            None,
            project_id,
            &f_loc_log,
            &setup,
            &name_of,
            now
        )
        .await
        .records_read,
        0
    );
    let located = locate_findings(
        &platform.pool,
        Some(&ch),
        project_id,
        &[f_loc_log, f_loc_rum, f_loc_bad],
        &setup,
        &name_of,
        now,
    )
    .await;
    assert!(located
        .get("loc-1")
        .is_some_and(|l| l.records_read >= 1 && !l.places.is_empty()));
    assert!(located.get("loc-2").is_some_and(|l| l.records_read >= 1));
    assert_eq!(located.get("loc-bad").map(|l| l.records_read), Some(0));

    // Seed stores, issues, findings, and 1 linked CodeRepository for leak_fix
    let log_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_LOGS,
        svc_id,
        true,
        "orders-api Logs",
    )
    .await?;
    let exc_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_EXCEPTIONS,
        svc_id,
        true,
        "orders-api Exceptions",
    )
    .await?;
    let rum_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_SESSION_REPLAYS,
        rum_app_id,
        false,
        "Web Storefront Replays",
    )
    .await?;
    let s3_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::AWS_S3_BUCKET,
        svc_id,
        false,
        "Bucket",
    )
    .await?;

    let issue_log = Uuid::new_v4();
    let issue_exc = Uuid::new_v4();
    let issue_rum = Uuid::new_v4();
    let issue_s3 = Uuid::new_v4();
    for (id, store_id, check_id, title, risk) in [
        (
            issue_log,
            log_store,
            SENSITIVE_DATA_IN_TELEMETRY,
            "Email in orders-api logs",
            80,
        ),
        (
            issue_exc,
            exc_store,
            SECRETS_IN_TELEMETRY,
            "Secret in orders-api exceptions",
            95,
        ),
        (
            issue_rum,
            rum_store,
            SENSITIVE_DATA_IN_TELEMETRY,
            "Email in storefront browser logs",
            75,
        ),
        (issue_s3, s3_store, "public-read", "Public S3 bucket", 90),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "status", "severity", "riskScore")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Open', 'High', $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(store_id)
        .bind(format!("ik:{id}"))
        .bind(check_id)
        .bind(title)
        .bind(risk)
        .execute(&platform.pool)
        .await?;
    }

    let _f1 = insert_finding(
        &platform.pool,
        project_id,
        log_store,
        "email-address",
        "Email Address",
        "Contact and identity",
        "body",
        Some(json!([{"time": t1.to_rfc3339_opts(SecondsFormat::Millis, true), "logId": log_id}])),
        Some(now),
        false,
    )
    .await?;
    let _f2 = insert_finding(
        &platform.pool,
        project_id,
        exc_store,
        "aws-access-key-id",
        "AWS Access Key",
        "Secrets and credentials",
        "message",
        None,
        Some(now),
        false,
    )
    .await?;
    let _f3 = insert_finding(
        &platform.pool,
        project_id,
        rum_store,
        "email-address",
        "Email Address",
        "Contact and identity",
        "logs.attributes.user.email",
        None,
        Some(now),
        false,
    )
    .await?;

    // owner_of_issue across Service, RumApplication, non-telemetry
    assert_eq!(
        owner_of_issue(
            &platform.pool,
            project_id,
            SENSITIVE_DATA_IN_TELEMETRY,
            Some(log_store)
        )
        .await?,
        Some((TelemetryLeakFixOwnerKind::Service, svc_id))
    );
    assert_eq!(
        owner_of_issue(
            &platform.pool,
            project_id,
            SENSITIVE_DATA_IN_TELEMETRY,
            Some(rum_store)
        )
        .await?,
        Some((TelemetryLeakFixOwnerKind::RumApplication, rum_app_id))
    );
    assert_eq!(
        owner_of_issue(&platform.pool, project_id, "public-read", Some(s3_store)).await?,
        None
    );

    // Connect a CodeRepository matching orders-api (with bound GitHub App installation so it is Connected)
    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = '12345' WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&platform.pool)
        .await?;
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'orders-repo', 'orders-repo', 'GitHub', 'acme', 'orders-api', 'main', '12345')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    let deps = TelemetryLeakFixDeps {
        service: service.as_ref(),
        pool: &platform.pool,
        clickhouse: Some(&ch),
        code_tasks: Some(code_tasks.as_ref()),
        dashboard: &dashboard,
        encryption_secret: service.encryption_secret(),
        now,
    };

    // plan_service + plan_rum_application + plan_of_issue + to_task_context
    let svc_plans = plan_service(&deps, project_id, svc_id).await?;
    assert_eq!(svc_plans.len(), 1);
    let svc_plan = &svc_plans[0];
    assert!(svc_plan.has_secrets);
    assert_eq!(svc_plan.repository.as_ref().map(|r| r.id), Some(repo_id));
    assert!(plan_of_issue(&svc_plans, &issue_log.to_string()).is_some());
    let task_ctx = to_task_context(&dashboard, project_id, svc_plan);
    assert_eq!(task_ctx.get("serviceName"), Some(&json!("orders-api")));
    assert_eq!(task_ctx.get("hasSecrets"), Some(&json!(true)));

    let rum_plans = plan_rum_application(&deps, project_id, rum_app_id).await?;
    assert_eq!(rum_plans.len(), 1);
    let rum_ctx = to_task_context(&dashboard, project_id, &rum_plans[0]);
    assert_eq!(rum_ctx.get("ownerKind"), Some(&json!("RumApplication")));

    // plan_for_issue: non-telemetry -> message; valid service issue -> plan JSON
    let root = InteractionProps::root();
    let (s3_resp, s3_plan) = plan_for_issue(&deps, project_id, issue_s3, &root).await?;
    assert!(s3_plan.is_none());
    assert_eq!(
        s3_resp["message"],
        json!(TELEMETRY_FIX_NOT_A_SERVICE_MESSAGE)
    );

    let (plan_resp, maybe_plan) = plan_for_issue(&deps, project_id, issue_log, &root).await?;
    let plan = maybe_plan.ok_or("expected plan")?;
    assert_eq!(plan_resp["plan"]["serviceName"], json!("orders-api"));
    to_plan_json(&deps, project_id, &plan, &root).await?;

    // run_for_issue: fingerprint mismatch returns TELEMETRY_FIX_CHANGED_MESSAGE
    let mismatch = run_for_issue(
        &deps,
        project_id,
        issue_log,
        &root,
        Some(&repo_id.to_string()),
        Some("wrong-fp"),
    )
    .await?;
    assert_eq!(mismatch["message"], json!(TELEMETRY_FIX_CHANGED_MESSAGE));

    // run_for_issue with no repo picked & root (askable=[]) -> asks to connect repository
    let no_repo = run_for_issue(&deps, project_id, issue_rum, &root, None, None).await?;
    assert!(no_repo["message"]
        .as_str()
        .is_some_and(|m| m.contains("Connect the repository")));

    // start_telemetry_leak_fix without code_tasks -> BadData
    let deps_no_ct = TelemetryLeakFixDeps {
        code_tasks: None,
        ..deps
    };
    assert!(start_telemetry_leak_fix(
        &deps_no_ct,
        project_id,
        &plan,
        &root,
        Some(&repo_id.to_string()),
        &StartedByRules::default(),
        None
    )
    .await
    .is_err());

    // Insert an active AIRun so find_fix_on_its_way + start_telemetry_leak_fix return was_already_asked=true
    let existing_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeRepositoryId", "codeFixTaskType", "taskContext")
           VALUES ($1, 1, $2, 'CodeFix', 'Running', $3, 'FixSensitiveDataInTelemetry', $4)"#,
    )
    .bind(existing_run_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(json!({"telemetryLeakFix": {"serviceId": svc_str.to_lowercase()}}))
    .execute(&platform.pool)
    .await?;
    assert_eq!(
        find_fix_on_its_way(&platform.pool, project_id, &svc_str, &repo_id.to_string()).await?,
        Some(existing_run_id)
    );
    let (res_dup, was_already) = start_telemetry_leak_fix(
        &deps,
        project_id,
        &plan,
        &root,
        Some(&repo_id.to_string()),
        &StartedByRules::default(),
        None,
    )
    .await?;
    assert!(was_already);
    assert_eq!(res_dup.message, TELEMETRY_FIX_ON_ITS_WAY_MESSAGE);
    assert_eq!(
        res_dup.ai_run_id.as_deref(),
        Some(existing_run_id.to_string().as_str())
    );

    // Issue on service with no leaks returns TELEMETRY_FIX_NOTHING_TO_FIX_MESSAGE
    let clean_svc = insert_service(&platform.pool, project_id, "clean-svc").await?;
    let clean_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_LOGS,
        clean_svc,
        true,
        "clean Logs",
    )
    .await?;
    let clean_issue = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
               "issueKey", "checkId", "title", "status", "severity")
           VALUES ($1, 1, $2, $3, $4, $5, 'Empty', 'Open', 'Low')"#,
    )
    .bind(clean_issue)
    .bind(project_id)
    .bind(clean_store)
    .bind(format!("ik:{clean_issue}"))
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&platform.pool)
    .await?;
    let (empty_resp, empty_plan) = plan_for_issue(&deps, project_id, clean_issue, &root).await?;
    assert!(empty_plan.is_none());
    assert_eq!(
        empty_resp["message"],
        json!(TELEMETRY_FIX_NOTHING_TO_FIX_MESSAGE)
    );

    Ok(())
}

#[tokio::test]
async fn a_leak_fix_covers_the_leaks_whose_issues_its_caller_reads() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let label = Uuid::new_v4().to_string();
    let everywhere = platform.member("SecurityMember").await?;
    let (limited, _) = platform
        .member_with(&[("SecurityMember", &[label.clone()][..])])
        .await?;
    let service = insert_service(&platform.pool, project_id, "orders-api").await?;
    let mut stores = Vec::new();
    for (store_kind, name) in [
        (kind::TELEMETRY_LOGS, "orders-api Logs"),
        (kind::TELEMETRY_EXCEPTIONS, "orders-api Exceptions"),
    ] {
        let store =
            insert_telemetry_store(&platform.pool, project_id, store_kind, service, true, name);
        stores.push(store.await?);
    }
    let [logs, exceptions] = stores[..] else {
        return Err("two stores".into());
    };
    let (in_logs, in_exceptions) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label}', 1, '{{project}}', 'logs', 'logs', '#000000')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{logs}', '{label}')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                       "issueKey", "checkId", "title", "status", "severity", "riskScore")
                   VALUES ('{in_logs}', 1, '{{project}}', '{logs}', 'i1', '{SENSITIVE_DATA_IN_TELEMETRY}',
                           'Emails in the logs of orders-api', 'Open', 'High', 80),
                          ('{in_exceptions}', 1, '{{project}}', '{exceptions}', 'i2',
                           '{SECRETS_IN_TELEMETRY}', 'A key in the exceptions of orders-api', 'Open',
                           'Critical', 95)"#
            ),
        ])
        .await?;
    for (store, data_type, name, category, location) in [
        (
            logs,
            "email-address",
            "Email Address",
            "Contact and identity",
            "body",
        ),
        (
            exceptions,
            "aws-access-key-id",
            "AWS Access Key",
            "Secrets and credentials",
            "message",
        ),
    ] {
        insert_finding(
            &platform.pool,
            project_id,
            store,
            data_type,
            name,
            category,
            location,
            None,
            Some(Utc::now()),
            false,
        )
        .await?;
    }

    let path = format!("/data-security-issue/{in_logs}/fix-plan");
    for (caller, issues) in [
        (&everywhere, vec![in_exceptions, in_logs]),
        (&limited, vec![in_logs]),
    ] {
        let (status, answer) = platform.post_api(caller, &path, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let plan = &answer["plan"];
        let told = |list: &str| -> Vec<String> {
            let mut ids: Vec<String> = plan[list]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|entry| entry["issueId"].as_str().map(str::to_string))
                .collect();
            ids.sort_unstable();
            ids
        };
        let mut expected: Vec<String> = issues.iter().map(Uuid::to_string).collect();
        expected.sort_unstable();
        assert_eq!(told("issues"), expected, "{answer}");
        assert_eq!(told("leaks"), expected, "{answer}");
        assert_eq!(plan["hasSecrets"], json!(issues.len() == 2), "{answer}");
    }
    Ok(())
}

#[tokio::test]
async fn a_leak_fix_names_the_file_of_a_leak_whatever_script_its_folders_are_named_in() -> TestResult
{
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let caller = platform.member("SecurityMember").await?;
    let service = insert_service(&platform.pool, project_id, "orders-api").await?;
    let exceptions = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_EXCEPTIONS,
        service,
        true,
        "orders-api Exceptions",
    )
    .await?;
    let issue = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "status", "severity", "riskScore")
               VALUES ('{issue}', 1, '{{project}}', '{exceptions}', 'i1',
                       '{SENSITIVE_DATA_IN_TELEMETRY}', 'Emails in the exceptions of orders-api',
                       'Open', 'High', 80)"#
        )])
        .await?;
    insert_finding(
        &platform.pool,
        project_id,
        exceptions,
        "email-address",
        "Email Address",
        "Contact and identity",
        "message",
        None,
        Some(Utc::now()),
        false,
    )
    .await?;
    // .NET names the folder the program was built in.
    let mut exception = exception_row(
        platform.project,
        &service.to_string(),
        "Card failed for alice@acme.io",
        r"   at Orders.Api.Charge(String card) in C:\ビルド\Orders\Api.cs:line 12",
        json!({}),
        Utc::now() - Duration::minutes(5),
    );
    exception["parsedFrames"] = json!("[]");
    store_ch_rows(&ch, "ExceptionItemV3", &[exception]).await?;

    let path = format!("/data-security-issue/{issue}/fix-plan");
    let (status, answer) = platform.post_api(&caller, &path, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let place = &answer["plan"]["leaks"][0]["places"][0];
    assert_eq!(
        (&place["filePath"], &place["lineNumber"]),
        (&json!("ビルド/Orders/Api.cs"), &json!(12)),
        "{answer}"
    );
    Ok(())
}

#[tokio::test]
async fn telemetry_scrub_it_and_metric_drop_cover_impact_readers_rules_and_error_paths(
) -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let Some(platform) = Platform::start(Some(ch.clone())).await? else {
        return Ok(());
    };
    let project_id = Uuid::parse_str(platform.project)?;
    let service = platform.state.hooked_service.as_ref().ok_or("service")?;
    let owner = platform.member("ProjectOwner").await?;
    let root = InteractionProps::root();
    let now = Utc::now();
    let t1 = now - Duration::minutes(5);
    let secret = service.encryption_secret().to_string();

    let svc_id = insert_service(&platform.pool, project_id, "Payments").await?;
    let svc_str = svc_id.to_string();
    let deleted_svc = Uuid::new_v4();
    let rum_id = Uuid::new_v4();

    // Seed ClickHouse logs + metrics (MetricItemV3 feeds MetricItemAggMV1m too)
    store_ch_rows(
        &ch,
        "LogItemV3",
        &[log_row(
            platform.project,
            &svc_str,
            "Paid by alice@acme.io from 203.0.113.5",
            json!({"client.ip": "203.0.113.5"}),
            t1,
            None,
            false,
        )],
    )
    .await?;
    store_ch_rows(
        &ch,
        "MetricItemV3",
        &[
            metric_row(
                platform.project,
                &svc_str,
                "payments.alice@acme.io.total",
                json!({"user.email": "alice@acme.io"}),
                t1,
            ),
            metric_row(
                platform.project,
                &svc_str,
                "payments.ok.total",
                json!({"user.email": "bob@acme.io"}),
                t1,
            ),
        ],
    )
    .await?;

    // Seed SecurityLogSource so IP address scrubs with `hash`
    sqlx::query(
        r#"INSERT INTO "SecurityLogSource" ("_id", "version", "projectId", "isEnabled")
           VALUES ($1, 1, $2, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&platform.pool)
    .await?;

    // Seed MetricRecordingRule reading our dropped metric name
    sqlx::query(
        r#"INSERT INTO "MetricRecordingRule" ("_id", "version", "projectId", "name", "outputMetricName", "definition", "isEnabled")
           VALUES ($1, 1, $2, 'Rollup Emails', 'payments.rollup.total', $3, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "sources": [{"alias": "A", "metricName": "payments.alice@acme.io.total"}],
        "expression": "A"
    }))
    .execute(&platform.pool)
    .await?;

    let log_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_LOGS,
        svc_id,
        true,
        "Payments Logs",
    )
    .await?;
    let met_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_METRICS,
        svc_id,
        true,
        "Payments Metrics",
    )
    .await?;
    let dead_log_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_LOGS,
        deleted_svc,
        false,
        "Dead Logs",
    )
    .await?;
    let rum_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::TELEMETRY_SESSION_REPLAYS,
        rum_id,
        false,
        "RUM Replays",
    )
    .await?;
    let s3_store = insert_telemetry_store(
        &platform.pool,
        project_id,
        kind::AWS_S3_BUCKET,
        svc_id,
        false,
        "Bucket",
    )
    .await?;

    let f_log_email = insert_finding(
        &platform.pool,
        project_id,
        log_store,
        "email-address",
        "Email Address",
        "Contact and identity",
        "body",
        None,
        Some(now),
        false,
    )
    .await?;
    let f_log_ip = insert_finding(
        &platform.pool,
        project_id,
        log_store,
        "ip-address",
        "IP Address",
        "Contact and identity",
        "attributes.client.ip",
        None,
        Some(now),
        false,
    )
    .await?;
    let f_met_attr = insert_finding(
        &platform.pool,
        project_id,
        met_store,
        "email-address",
        "Email Address",
        "Contact and identity",
        "attributes.user.email",
        None,
        Some(now),
        false,
    )
    .await?;
    let f_met_name = insert_finding(
        &platform.pool,
        project_id,
        met_store,
        "email-address",
        "Email Address",
        "Contact and identity",
        METRIC_NAME_LOCATION,
        None,
        Some(now),
        false,
    )
    .await?;
    let f_log_dead = insert_finding(
        &platform.pool,
        project_id,
        dead_log_store,
        "email-address",
        "Email Address",
        "Contact and identity",
        "body",
        None,
        Some(now),
        false,
    )
    .await?;
    let f_rum_details = insert_finding(
        &platform.pool,
        project_id,
        rum_store,
        "email-address",
        "Email Address",
        "Contact and identity",
        "sessions.identifiedUserLabel",
        None,
        Some(now),
        false,
    )
    .await?;
    let f_s3 = insert_finding(
        &platform.pool,
        project_id,
        s3_store,
        "email-address",
        "Email Address",
        "Contact and identity",
        "a.csv",
        None,
        Some(now),
        false,
    )
    .await?;

    // read_finding_service_id fallback via storeKey & None for SessionReplays
    assert_eq!(
        read_finding_service_id(kind::TELEMETRY_SESSION_REPLAYS, Some(svc_id), None),
        None
    );
    assert_eq!(
        read_finding_service_id(
            kind::TELEMETRY_METRICS,
            None,
            Some(&telemetry_store_key(&svc_str, kind::TELEMETRY_METRICS))
        ),
        Some(svc_id)
    );

    // 1. scrub-impact unavailable reasons: RUM session details, metric name, deleted service, S3 error
    let imp_rum = get_scrub_impact(
        &platform.state,
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_rum_details,
        &root,
        &secret,
        now,
    )
    .await?;
    assert!(!imp_rum.is_available);
    assert_eq!(
        imp_rum.unavailable_reason.as_deref(),
        Some(SESSION_DETAILS_NOT_SCRUBBABLE)
    );

    let imp_mname = get_scrub_impact(
        &platform.state,
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_met_name,
        &root,
        &secret,
        now,
    )
    .await?;
    assert!(!imp_mname.is_available);
    assert_eq!(
        imp_mname.unavailable_reason.as_deref(),
        Some(METRIC_NAME_NOT_SCRUBBABLE)
    );

    let imp_dead = get_scrub_impact(
        &platform.state,
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_log_dead,
        &root,
        &secret,
        now,
    )
    .await?;
    assert!(!imp_dead.is_available);
    assert_eq!(
        imp_dead.unavailable_reason.as_deref(),
        Some(SCRUB_SERVICE_GONE)
    );

    assert!(get_scrub_impact(
        &platform.state,
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_s3,
        &root,
        &secret,
        now
    )
    .await
    .is_err());

    // 2. scrub-impact + scrub on Log body (proven!), IP address (hashes for Security Events!), and Metric attribute (RedactAttribute!)
    let (st_imp, body_imp) = platform
        .post_api(
            &owner,
            &format!("/data-store-finding/{f_log_email}/scrub-impact"),
            json!({}),
        )
        .await?;
    assert_eq!(st_imp, StatusCode::OK, "scrub-impact: {body_imp}");
    assert_eq!(body_imp["isAvailable"], json!(true));
    assert!(body_imp["rule"]["proof"].is_object());

    let (st_sc, body_sc) = platform
        .post_api(
            &owner,
            &format!("/data-store-finding/{f_log_email}/scrub"),
            json!({}),
        )
        .await?;
    assert_eq!(st_sc, StatusCode::OK, "scrub: {body_sc}");
    assert_eq!(body_sc["signal"], json!("log"));
    let created_rule_id = body_sc["scrubRuleId"]
        .as_str()
        .ok_or("scrubRuleId")?
        .to_string();

    // Second scrub-impact & scrub sees existing_rule and reuses it
    let imp_again = get_scrub_impact(
        &platform.state,
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_log_email,
        &root,
        &secret,
        now,
    )
    .await?;
    assert_eq!(
        imp_again.existing_rule.as_ref().map(|r| r.id.as_str()),
        Some(created_rule_id.as_str())
    );
    let sc_again = scrub_finding(
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_log_email,
        &root,
        &secret,
        now,
    )
    .await?;
    assert_eq!(sc_again.scrub_rule_id, created_rule_id);

    // IP address impact reports hashesForSecurityEvents = true
    let imp_ip = get_scrub_impact(
        &platform.state,
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_log_ip,
        &root,
        &secret,
        now,
    )
    .await?;
    assert!(imp_ip.is_available);
    assert_eq!(
        imp_ip
            .rule
            .as_ref()
            .and_then(|r| r.hashes_for_security_events),
        Some(true)
    );

    // Metric attribute impact + scrub + find_metric_scrub_rule_readers
    let imp_ma = get_scrub_impact(
        &platform.state,
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_met_attr,
        &root,
        &secret,
        now,
    )
    .await?;
    assert!(imp_ma.is_available);
    assert_eq!(
        imp_ma.rule.as_ref().map(|r| r.signal.as_str()),
        Some("metric")
    );
    let sc_ma = scrub_finding(
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_met_attr,
        &root,
        &secret,
        now,
    )
    .await?;
    assert_eq!(sc_ma.signal, "metric");

    let reader_counts = find_metric_scrub_rule_readers(
        &platform.pool,
        Some(&ch),
        service,
        project_id,
        &svc_str,
        "user.email",
        &root,
        now,
    )
    .await
    .ok_or("expected metric reader counts")?;
    assert!(reader_counts.get("RecordingRule").copied().unwrap_or(0) >= 1);
    assert!(find_metric_scrub_rule_readers(
        &platform.pool,
        None,
        service,
        project_id,
        &svc_str,
        "user.email",
        &root,
        now,
    )
    .await
    .is_none());

    // plan_proven_scrub_it_rule_with_candidates explicit-only without ClickHouse -> NO_PROVEN_RULE_MESSAGE
    let row_ip = TelemetryFindingRow {
        id: f_log_ip,
        data_store_id: log_store,
        data_type_id: "ip-address".to_string(),
        data_type_name: Some("IP Address".to_string()),
        location: "attributes.client.ip".to_string(),
        store_kind: kind::TELEMETRY_LOGS.to_string(),
        service_id: Some(svc_id),
        store_key: None,
        is_found_by_context: None,
        is_found_by_model: Some(false),
    };
    let ip_target =
        scrub_target(Some(kind::TELEMETRY_LOGS), "attributes.client.ip").ok_or("target")?;
    let err_no_ch = plan_proven_scrub_it_rule_with_candidates(
        &platform.pool,
        None,
        project_id,
        &row_ip,
        &ip_target,
        Some(Vec::new()),
        ScrubRuleOrigin::OneUptimeAi,
        &secret,
        now,
    )
    .await
    .err()
    .map(|e| e.to_string())
    .unwrap_or_default();
    assert!(err_no_ch.contains(NO_PROVEN_RULE_MESSAGE));

    // 3. drop-metric-impact + drop-metric (refusal without confirmDataLoss, unavailable on attribute, create & reuse Drop rule)
    let imp_drop_attr = get_drop_metric_impact(
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_met_attr,
        &root,
        now,
    )
    .await?;
    assert!(!imp_drop_attr.is_available);
    assert_eq!(
        imp_drop_attr.unavailable_reason,
        Some(DropMetricUnavailableReason::NotAMetricName)
    );

    let imp_drop = get_drop_metric_impact(
        &platform.pool,
        service,
        Some(&ch),
        project_id,
        f_met_name,
        &root,
        now,
    )
    .await?;
    assert!(imp_drop.is_available);
    assert!(imp_drop.metrics_counted);
    assert!(imp_drop
        .recording_rules
        .iter()
        .any(|r| r.name == "Rollup Emails"));

    let err_unconfirmed = drop_metric(
        &platform.pool,
        service,
        project_id,
        f_met_name,
        false,
        &root,
    )
    .await
    .err()
    .map(|e| e.to_string())
    .unwrap_or_default();
    assert!(err_unconfirmed.contains(CONFIRM_DATA_LOSS_MESSAGE));

    let dropped = drop_metric(&platform.pool, service, project_id, f_met_name, true, &root).await?;
    assert!(!dropped.rule_id.is_empty());
    // Second drop reuses existing Drop rule
    let dropped_again =
        drop_metric(&platform.pool, service, project_id, f_met_name, true, &root).await?;
    assert_eq!(dropped_again.rule_id, dropped.rule_id);
    let imp_drop_after = get_drop_metric_impact(
        &platform.pool,
        service,
        None,
        project_id,
        f_met_name,
        &root,
        now,
    )
    .await?;
    assert_eq!(
        imp_drop_after.existing_rule.as_ref().map(|r| r.id.as_str()),
        Some(dropped.rule_id.as_str())
    );
    assert!(!imp_drop_after.metrics_counted);

    Ok(())
}
