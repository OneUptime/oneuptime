//! Live PostgreSQL + ClickHouse integration tests for `SecurityEvents:EraseUsers`
//! (`security_user_erasure`, `#14511`):
//!
//! Verifies end-to-end Node parity across ClickHouse and PostgreSQL:
//! 1. Vault token restoration (`principalUser`, `observables`, `enduser.id`,
//!    `oneuptime.principal_user_erased = erasure-request`) + `SecurityUserVaultV1` deletion
//! 2. Threat-intel stamp rewrite (`threat.indicator_value` -> token,
//!    `threat.indicator_id` -> `[INDICATOR:<16hex>]`, `threat.confidence` removed)
//! 3. Detection Findings rewrite in ClickHouse (`className = 'Detection Finding'`,
//!    `eventUid`, `observables`, `oneuptime.detection_group_value`, `oneuptime.detection_summary`)
//! 4. PostgreSQL rewrites: `SecurityDetection`, `SecurityCase`, `SecurityEntityRisk`,
//!    `Alert`, `Incident` (including fingerprint transitions, STIX indicator neutralization,
//!    confidence removal, and alert/incident severity re-derivation to Medium)
//! 5. Erased tokens lookup suppresses tokens immediately while request is Pending
//! 6. Retry counting & marking `Failed` after `MAX_ERASURE_ATTEMPTS` when ClickHouse is unavailable

mod lifecycle_and_rederive_pg_ch;
mod run_time_pg_ch;

use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_crypto::encrypt;
use ou_db_ch::{
    apply_clickhouse_baseline, format_clickhouse_datetime, format_clickhouse_datetime64,
    ClickHouseBaseline, ClickHouseClient, ClickHouseConfig, ClusterTarget, QuerySettings,
    Statement,
};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_data_hooks::security_record_hooks::get_erasure_tokens;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_signals::{
    detection_fingerprint, entity_risk_fingerprint, erased_indicator_id_of,
    DetectionFingerprintKind, DETECTION_FINDING_CLASS_NAME, DETECTION_GROUP_VALUE_ATTRIBUTE,
    DETECTION_SUMMARY_ATTRIBUTE, ENRICHMENT_CONFIDENCE_ATTRIBUTE,
    ENRICHMENT_INDICATOR_ID_ATTRIBUTE, ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE,
};
use ou_domain_platform::security_user_erasure::events::unname_events;
use ou_domain_platform::security_user_erasure::records::{
    withdraw_playbook_runs, RUN_CANCELLED_FOR_ERASURE_MARKDOWN,
};
use ou_domain_platform::security_user_erasure::unnaming::ErasedName;
use ou_domain_platform::security_user_erasure::{
    process_open_requests_with_options, SecurityUserErasureOptions, MAX_ERASURE_ATTEMPTS,
};
use ou_security::log_parsers::scrubbed::USER_ERASED_ON_REQUEST;
use ou_telemetry::security_vault::{forget_erased_tokens, get_erased_tokens};
use ou_testkit::TestClickHouseDatabase;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(super) const TEST_SECRET: &str = "test-erasure-full-parity-secret-32b!";

fn ch_client_for(db: &TestClickHouseDatabase) -> TestResult<ClickHouseClient> {
    let srv = db.server();
    let mut cfg = ClickHouseConfig::new(&srv.base_url);
    cfg.database = db.database().to_string();
    cfg.username = srv.username.clone();
    cfg.password = srv.password.clone();
    Ok(ClickHouseClient::new(cfg)?)
}

pub(super) async fn fresh_ch() -> TestResult<Option<(TestClickHouseDatabase, ClickHouseClient)>> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let ch = ch_client_for(&db)?;
    let target = ClusterTarget::new(db.database(), "oneuptime", None)?;
    apply_clickhouse_baseline(&ch, ClickHouseBaseline::embedded()?, &target).await?;
    Ok(Some((db, ch)))
}

pub(super) async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!("erase-{}", &id.to_string()[..8]);
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Erasure Parity Project', $2, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(&slug)
    .execute(pool)
    .await?;
    Ok(id)
}

pub(super) async fn seed_severity(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    name: &str,
    order: i32,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!("{}-{}", name.to_ascii_lowercase(), &id.to_string()[..6]);
    let sql = format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "order", "color", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, '#ff0000', NOW(), NOW())"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(&slug)
        .bind(order)
        .execute(pool)
        .await?;
    Ok(id)
}

pub(super) async fn seed_state(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    name: &str,
    order: i32,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    if table == "AlertState" {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "order", "color", "isCreatedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', true, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(order)
        .execute(pool)
        .await?;
    } else {
        let slug = format!("{}-{}", name.to_ascii_lowercase(), &id.to_string()[..6]);
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "order", "color", "isCreatedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, '#ff0000', true, NOW(), NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(project_id)
            .bind(name)
            .bind(&slug)
            .bind(order)
            .execute(pool)
            .await?;
    }
    Ok(id)
}

pub(super) fn base_security_event(
    project_id: Uuid,
    now: chrono::DateTime<Utc>,
    event_uid: &str,
) -> serde_json::Map<String, Value> {
    let mut ev = serde_json::Map::new();
    ev.insert("_id".to_string(), json!(Uuid::new_v4().to_string()));
    ev.insert("projectId".to_string(), json!(project_id.to_string()));
    ev.insert("primaryEntityId".to_string(), json!("svc-auth"));
    ev.insert("primaryEntityType".to_string(), json!("Service"));
    ev.insert("time".to_string(), json!(format_clickhouse_datetime64(now)));
    ev.insert("eventUid".to_string(), json!(event_uid));
    ev.insert("categoryUid".to_string(), json!(3));
    ev.insert("categoryName".to_string(), json!("IAM"));
    ev.insert("classUid".to_string(), json!(3002));
    ev.insert("className".to_string(), json!("Authentication"));
    ev.insert("activityName".to_string(), json!("Logon"));
    ev.insert("severityId".to_string(), json!(4));
    ev.insert("severityName".to_string(), json!("High"));
    ev.insert("statusName".to_string(), json!("Success"));
    ev.insert("message".to_string(), json!("Sign in"));
    ev.insert("vendorName".to_string(), json!("Okta"));
    ev.insert("productName".to_string(), json!("SSO"));
    ev.insert("ruleId".to_string(), json!(""));
    ev.insert("ruleName".to_string(), json!(""));
    ev.insert("mitreTactics".to_string(), json!([]));
    ev.insert("mitreTechniques".to_string(), json!([]));
    ev.insert("principalUser".to_string(), json!(""));
    ev.insert("principalHost".to_string(), json!("host-auth-1"));
    ev.insert("principalIp".to_string(), json!("198.51.100.10"));
    ev.insert("principalProcess".to_string(), json!(""));
    ev.insert("processName".to_string(), json!(""));
    ev.insert("processPath".to_string(), json!(""));
    ev.insert("processCommandLine".to_string(), json!(""));
    ev.insert("parentProcessName".to_string(), json!(""));
    ev.insert("parentProcessPath".to_string(), json!(""));
    ev.insert("parentProcessCommandLine".to_string(), json!(""));
    ev.insert("targetUser".to_string(), json!(""));
    ev.insert("targetHost".to_string(), json!(""));
    ev.insert("targetIp".to_string(), json!(""));
    ev.insert("targetPort".to_string(), json!(0));
    ev.insert("targetResource".to_string(), json!(""));
    ev.insert("observables".to_string(), json!([]));
    ev.insert("traceId".to_string(), json!(""));
    ev.insert("spanId".to_string(), json!(""));
    ev.insert("sessionId".to_string(), json!(""));
    ev.insert("requestOutcome".to_string(), json!(""));
    ev.insert("attributes".to_string(), json!({}));
    ev.insert(
        "retentionDate".to_string(),
        json!(format_clickhouse_datetime(now + Duration::days(90))),
    );
    ev.insert(
        "createdAt".to_string(),
        json!(format_clickhouse_datetime(now)),
    );
    ev
}

#[tokio::test]
async fn security_user_erasure_rewrites_vault_events_stamps_findings_fingerprints_and_alerts_incidents(
) -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let project_id = seed_project(&pool).await?;
    let project_str = project_id.to_string();
    let cache = Arc::new(LocalCacheBackend::new(1024));

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&svc), cache).with_clickhouse(ch.clone());

    let alert_sev_critical =
        seed_severity(&pool, "AlertSeverity", project_id, "Critical", 1).await?;
    let alert_sev_medium = seed_severity(&pool, "AlertSeverity", project_id, "Medium", 3).await?;
    let alert_state_created = seed_state(&pool, "AlertState", project_id, "Created", 1).await?;

    let inc_sev_critical =
        seed_severity(&pool, "IncidentSeverity", project_id, "Critical", 1).await?;
    let inc_sev_medium = seed_severity(&pool, "IncidentSeverity", project_id, "Medium", 3).await?;
    let inc_state_created = seed_state(&pool, "IncidentState", project_id, "Created", 1).await?;

    let now = Utc::now();
    let victim = "alice.erasure@example.com";
    let victim_tokens = get_erasure_tokens(&project_str, victim, TEST_SECRET);
    let victim_token = victim_tokens
        .first()
        .cloned()
        .ok_or("expected scrub hash token")?;
    let expected_erased_ind_id = erased_indicator_id_of(TEST_SECRET, &project_str, &victim_token);

    let rule_id = Uuid::new_v4();
    let feed_id = Uuid::new_v4();
    let old_rule_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::DetectionRule,
        victim,
    );
    let new_rule_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::DetectionRule,
        &victim_token,
    );
    let old_ti_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::ThreatIntel,
        victim,
    );
    let new_ti_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::ThreatIntel,
        &victim_token,
    );
    let finding_ts = now.timestamp_millis();
    let old_finding_uid =
        format!("detection:{rule_id}:detection-rule:{rule_id}:{old_rule_fp}:{finding_ts}");
    let new_finding_uid =
        format!("detection:{rule_id}:detection-rule:{rule_id}:{new_rule_fp}:{finding_ts}");

    // 1. Seed ClickHouse SecurityUserVaultV1
    ch.insert_json_each_row_bytes(
        "SecurityUserVaultV1",
        format!(
            "{}\n",
            json!({
                "projectId": project_str,
                "token": victim_token,
                "userValue": victim,
                "firstSeenAt": format_clickhouse_datetime(now),
                "lastSeenAt": format_clickhouse_datetime(now),
            })
        )
        .as_bytes(),
    )
    .await?;

    // 2. Seed ClickHouse SecurityEventItemV1 (vault-named user + threat-intel stamp)
    let mut user_ev = base_security_event(project_id, now, "ev-user-stamp-1");
    user_ev.insert("principalUser".to_string(), json!(victim));
    user_ev.insert("observables".to_string(), json!([victim, "198.51.100.10"]));
    user_ev.insert(
        "attributes".to_string(),
        json!({
            "oneuptime.principal_user_hashed_as": victim_token,
            "enduser.id": victim,
            ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE: victim,
            ENRICHMENT_INDICATOR_ID_ATTRIBUTE: "ind-orig-123",
            ENRICHMENT_CONFIDENCE_ATTRIBUTE: "95",
        }),
    );

    // 3. Seed ClickHouse Detection Finding row referencing victim + rule fingerprint
    let mut finding_ev = base_security_event(project_id, now, &old_finding_uid);
    finding_ev.insert("vendorName".to_string(), json!("OneUptime"));
    finding_ev.insert("productName".to_string(), json!("OneUptime Detections"));
    finding_ev.insert("classUid".to_string(), json!(2004));
    finding_ev.insert("className".to_string(), json!(DETECTION_FINDING_CLASS_NAME));
    finding_ev.insert("ruleId".to_string(), json!(rule_id.to_string()));
    finding_ev.insert("ruleName".to_string(), json!("Suspicious user login"));
    finding_ev.insert(
        "message".to_string(),
        json!(format!("Suspicious user login — {victim}")),
    );
    finding_ev.insert("observables".to_string(), json!([victim]));
    finding_ev.insert(
        "attributes".to_string(),
        json!({
            DETECTION_GROUP_VALUE_ATTRIBUTE: victim,
            DETECTION_SUMMARY_ATTRIBUTE: format!("Login burst: {victim}"),
        }),
    );

    ch.insert_json_each_row_bytes(
        "SecurityEventItemV1",
        format!(
            "{}\n{}\n",
            Value::Object(user_ev),
            Value::Object(finding_ev)
        )
        .as_bytes(),
    )
    .await?;

    // 4. Seed PostgreSQL DetectionRule, SecurityDetection, SecurityCase, SecurityEntityRisk,
    //    Alert (threat intel match), Incident (threat intel match)
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
               "evaluationIntervalInMinutes", "matchCountThreshold",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, 'Suspicious user login',
               E'title: Suspicious user login\nid: cfdf6ad4-7138-4201-8a1c-6bf962335cee\nlevel: high\ndetection:\n  selection:\n    className: Authentication\n  condition: selection\n',
               true, false, 5, 1, 'System', NOW(), NOW()
           )"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let case_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isNewStatus", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1, true, NOW(), NOW())"#,
    )
    .bind(case_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let case_priority_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 2, NOW(), NOW())"#,
    )
    .bind(case_priority_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "title", "description", "groupingKey",
               "entities", "securityCaseStatusId", "securityCasePriorityId", "source",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, $4, $5, $6, $7, $8, 'Detection Rule',
               'System', NOW(), NOW()
           )"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(format!("Suspicious login — {victim}"))
    .bind(format!(
        "Observed `{victim}` authenticating from 198.51.100.10"
    ))
    .bind(format!("entity:{victim}"))
    .bind(json!([{"type": "User", "value": victim}]))
    .bind(case_status_id)
    .bind(case_priority_id)
    .execute(&pool)
    .await?;

    let detection_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "source", "detectionRuleId",
               "title", "description", "severity", "firstSeenAt", "lastSeenAt", "eventCount",
               "groupValue", "matchedEvents", "fingerprint",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, 'Detection Rule', $4,
               $5, $6, 'High', NOW(), NOW(), 3,
               $7, $8, $9,
               'System', NOW(), NOW()
           )"#,
    )
    .bind(detection_id)
    .bind(project_id)
    .bind(case_id)
    .bind(rule_id)
    .bind(format!("Suspicious user login — {victim}"))
    .bind(format!("Repeated failures for `{victim}`"))
    .bind(victim)
    .bind(json!([{"principalUser": victim, "eventUid": "ev-user-stamp-1"}]))
    .bind(format!("detection-rule:{rule_id}:{old_rule_fp}"))
    .execute(&pool)
    .await?;

    let risk_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityEntityRisk" (
               "_id", "version", "projectId", "entityType", "entityValue", "entityKey",
               "riskScore", "contributorCount", "contributions",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'User', $3, lower($3), 65, 1, $4, 'System', NOW(), NOW())"#,
    )
    .bind(risk_id)
    .bind(project_id)
    .bind(victim)
    .bind(json!([{"fingerprint": entity_risk_fingerprint(victim), "label": format!("Match for `{victim}`")}]))
    .execute(&pool)
    .await?;

    let victim_step_check_id = Uuid::new_v4();
    let other_step_check_id = Uuid::new_v4();
    for (sc_id, step_key, sentence) in [
        (
            victim_step_check_id,
            format!("contain:user:{victim}"),
            format!("Okta has no account {victim}"),
        ),
        (
            other_step_check_id,
            "contain:user:bob@stay.example".to_string(),
            "Okta suspended bob@stay.example".to_string(),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityCaseStepCheck" (
                   "_id", "version", "projectId", "securityCaseId", "stepKey",
                   "state", "evidence", "checkedAt", "stateSince",
                   "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, $3, $4,
                   'CannotTell', $5, NOW(), NOW(),
                   'System', NOW(), NOW()
               )"#,
        )
        .bind(sc_id)
        .bind(project_id)
        .bind(case_id)
        .bind(step_key)
        .bind(json!({ "sentence": sentence, "facts": [sentence] }))
        .execute(&pool)
        .await?;
    }

    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "version", "projectId", "title", "description",
               "currentAlertStateId", "alertSeverityId", "alertNumber",
               "seriesFingerprint", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, $4,
               $5, $6, 1,
               $7, NOW(), NOW()
           )"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind("Threat intel match")
    .bind(format!(
        "Indicator {victim} (email-addr, confidence 95) matched.\n\nSTIX indicator: indicator--11111111-2222-3333-4444-555555555555"
    ))
    .bind(alert_state_created)
    .bind(alert_sev_critical)
    .bind(format!("threat-intel:{feed_id}:{old_ti_fp}"))
    .execute(&pool)
    .await?;

    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "description",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
               "seriesFingerprint", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, 'threat-intel-incident-1', $4,
               $5, $6, 1,
               $7, NOW(), NOW()
           )"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind("Threat intel incident")
    .bind(format!(
        "Indicator {victim} (email-addr, confidence 95) matched.\n\nSTIX indicator: indicator--22222222-3333-4444-5555-666666666666"
    ))
    .bind(inc_state_created)
    .bind(inc_sev_critical)
    .bind(format!("threat-intel:{feed_id}:{old_ti_fp}"))
    .execute(&pool)
    .await?;

    // 5. File SecurityUserErasureRequest
    let req_id = Uuid::new_v4();
    let enc_user = encrypt(victim, TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" (
               "_id", "version", "projectId", "userToErase", "tokens", "status", "requestedAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, 'Pending', NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(req_id)
    .bind(project_id)
    .bind(&enc_user)
    .bind(json!(victim_tokens))
    .execute(&pool)
    .await?;

    // The token is refused at once, while the request is Pending
    forget_erased_tokens(&project_id.to_string());
    let erased_set = get_erased_tokens(&pool, &project_id.to_string())
        .await
        .ok_or("expected erased tokens set")?;
    assert!(
        erased_set.contains(&victim_token),
        "Pending erasure request must suppress vault lookups immediately"
    );

    // 6. Drive SecurityUserErasure through Pending -> InProgress -> Completed
    let opts = SecurityUserErasureOptions {
        suppression_settle_ms: 0,
        detection_turn_settle_ms: 0,
        retry_backoff_ms: 0,
        sync_mutations: true,
        ..SecurityUserErasureOptions::default()
    };
    let mut completed = 0u64;
    for _ in 0..8 {
        let tick = process_open_requests_with_options(&deps, &opts).await?;
        completed += tick.requests_completed;
        if completed > 0 {
            break;
        }
    }
    assert_eq!(completed, 1, "Erasure request should reach Completed");

    // 7. Verify SecurityUserErasureRequest row is Completed and wiped
    let req_row = sqlx::query(
        r#"SELECT "status", "userToErase", "namesToErase", "vaultEntriesDeleted", "eventsUnnamed"
           FROM "SecurityUserErasureRequest" WHERE "_id" = $1"#,
    )
    .bind(req_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(req_row.try_get::<String, _>("status")?, "Completed");
    assert!(req_row
        .try_get::<Option<String>, _>("userToErase")?
        .is_none());
    assert!(req_row
        .try_get::<Option<String>, _>("namesToErase")?
        .is_none());
    assert_eq!(req_row.try_get::<i32, _>("vaultEntriesDeleted")?, 1);
    assert!(req_row.try_get::<i32, _>("eventsUnnamed")? >= 1);

    // 8. Verify ClickHouse vault is deleted
    let vault_stmt = Statement::from_sql(format!(
        "SELECT token FROM {}.SecurityUserVaultV1 WHERE projectId = '{}' AND token = '{}'",
        ch.database(),
        project_str,
        victim_token
    ));
    let vault_left = ch
        .query_statement_json_values(&vault_stmt, &QuerySettings::background())
        .await?;
    assert!(vault_left.is_empty(), "Vault entry must be deleted");

    // 9. Verify ClickHouse SecurityEventItemV1 restored Hash token AND rewrote threat-intel stamp
    let ev_stmt = Statement::from_sql(format!(
        "SELECT principalUser, observables, attributes FROM {}.SecurityEventItemV1 WHERE projectId = '{}' AND eventUid = 'ev-user-stamp-1'",
        ch.database(),
        project_str
    ));
    let ev_rows = ch
        .query_statement_json_values(&ev_stmt, &QuerySettings::background())
        .await?;
    assert_eq!(ev_rows.len(), 1);
    let ev = &ev_rows[0];
    assert_eq!(
        ev.get("principalUser").and_then(Value::as_str),
        Some(victim_token.as_str())
    );
    let ev_attrs = ev
        .get("attributes")
        .and_then(Value::as_object)
        .ok_or("missing event attributes")?;
    assert_eq!(
        ev_attrs
            .get("oneuptime.principal_user_erased")
            .and_then(Value::as_str),
        Some(USER_ERASED_ON_REQUEST)
    );
    assert_eq!(
        ev_attrs.get("enduser.id").and_then(Value::as_str),
        Some(victim_token.as_str())
    );
    assert_eq!(
        ev_attrs
            .get(ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE)
            .and_then(Value::as_str),
        Some(victim_token.as_str())
    );
    assert_eq!(
        ev_attrs
            .get(ENRICHMENT_INDICATOR_ID_ATTRIBUTE)
            .and_then(Value::as_str),
        Some(expected_erased_ind_id.as_str())
    );
    assert!(
        !ev_attrs.contains_key(ENRICHMENT_CONFIDENCE_ATTRIBUTE),
        "Confidence attribute must be removed from erased threat-intel stamp"
    );

    // 10. Verify ClickHouse Detection Finding row was unnamed & fingerprint updated
    let finding_stmt = Statement::from_sql(format!(
        "SELECT eventUid, message, observables, attributes FROM {}.SecurityEventItemV1 WHERE projectId = '{}' AND className = '{}'",
        ch.database(),
        project_str,
        DETECTION_FINDING_CLASS_NAME
    ));
    let finding_rows = ch
        .query_statement_json_values(&finding_stmt, &QuerySettings::background())
        .await?;
    assert_eq!(finding_rows.len(), 1);
    let f = &finding_rows[0];
    assert_eq!(
        f.get("eventUid").and_then(Value::as_str),
        Some(new_finding_uid.as_str())
    );
    assert!(
        !f.get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .contains(victim),
        "Detection Finding message must not retain erased username"
    );
    let f_attrs = f
        .get("attributes")
        .and_then(Value::as_object)
        .ok_or("missing finding attributes")?;
    assert_eq!(
        f_attrs
            .get(DETECTION_GROUP_VALUE_ATTRIBUTE)
            .and_then(Value::as_str),
        Some(victim_token.as_str())
    );
    assert!(f_attrs
        .get(DETECTION_SUMMARY_ATTRIBUTE)
        .and_then(Value::as_str)
        .unwrap_or("")
        .contains(&victim_token));

    // 11. Verify Postgres SecurityDetection, SecurityCase, SecurityEntityRisk
    let det_row = sqlx::query(
        r#"SELECT "title", "description", "groupValue", "fingerprint" FROM "SecurityDetection" WHERE "_id" = $1"#,
    )
    .bind(detection_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(det_row.try_get::<String, _>("groupValue")?, victim_token);
    assert!(!det_row.try_get::<String, _>("title")?.contains(victim));
    assert!(!det_row
        .try_get::<String, _>("description")?
        .contains(victim));
    assert_eq!(
        det_row.try_get::<String, _>("fingerprint")?,
        format!("detection-rule:{rule_id}:{new_rule_fp}")
    );

    let case_row = sqlx::query(
        r#"SELECT "title", "description", "groupingKey" FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert!(!case_row.try_get::<String, _>("title")?.contains(victim));
    assert!(case_row
        .try_get::<String, _>("title")?
        .contains(&victim_token));
    assert!(!case_row
        .try_get::<String, _>("description")?
        .contains(victim));
    assert_eq!(
        case_row.try_get::<String, _>("groupingKey")?,
        format!("entity:{}", victim_token.to_ascii_lowercase())
    );

    let risk_row = sqlx::query(
        r#"SELECT "entityValue", "entityKey" FROM "SecurityEntityRisk" WHERE "_id" = $1"#,
    )
    .bind(risk_id)
    .fetch_optional(&pool)
    .await?;
    assert!(
        risk_row.is_none(),
        "Erased user's SecurityEntityRisk row must be deleted"
    );

    let victim_step_check =
        sqlx::query(r#"SELECT "stepKey" FROM "SecurityCaseStepCheck" WHERE "_id" = $1"#)
            .bind(victim_step_check_id)
            .fetch_optional(&pool)
            .await?;
    assert!(
        victim_step_check.is_none(),
        "Erased user's SecurityCaseStepCheck row must be deleted"
    );
    let other_step_check =
        sqlx::query(r#"SELECT "stepKey" FROM "SecurityCaseStepCheck" WHERE "_id" = $1"#)
            .bind(other_step_check_id)
            .fetch_optional(&pool)
            .await?;
    assert!(
        other_step_check.is_some(),
        "Unrelated user's SecurityCaseStepCheck row must remain intact"
    );

    // 12. Verify Postgres Alert & Incident: STIX neutralized, confidence removed,
    //     fingerprint rewritten, AND severity re-derived from Critical -> Medium!
    let alert_row = sqlx::query(
        r#"SELECT "description", "seriesFingerprint", "alertSeverityId" FROM "Alert" WHERE "_id" = $1"#,
    )
    .bind(alert_id)
    .fetch_one(&pool)
    .await?;
    let alert_desc = alert_row.try_get::<String, _>("description")?;
    assert!(!alert_desc.contains("confidence 95"));
    assert!(alert_desc.contains("(email-addr)"));
    assert!(!alert_desc.contains("indicator--11111111-2222-3333-4444-555555555555"));
    assert!(alert_desc.contains(&expected_erased_ind_id));
    assert_eq!(
        alert_row.try_get::<String, _>("seriesFingerprint")?,
        format!("threat-intel:{feed_id}:{new_ti_fp}")
    );
    assert_eq!(
        alert_row.try_get::<Uuid, _>("alertSeverityId")?,
        alert_sev_medium,
        "Alert severity must be re-derived to Medium after threat-intel confidence removal"
    );

    let inc_row = sqlx::query(
        r#"SELECT "description", "seriesFingerprint", "incidentSeverityId" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    let inc_desc = inc_row.try_get::<String, _>("description")?;
    assert!(!inc_desc.contains("confidence 95"));
    assert!(inc_desc.contains("(email-addr)"));
    assert!(!inc_desc.contains("indicator--22222222-3333-4444-5555-666666666666"));
    assert!(inc_desc.contains(&expected_erased_ind_id));
    assert_eq!(
        inc_row.try_get::<String, _>("seriesFingerprint")?,
        format!("threat-intel:{feed_id}:{new_ti_fp}")
    );
    assert_eq!(
        inc_row.try_get::<Uuid, _>("incidentSeverityId")?,
        inc_sev_medium,
        "Incident severity must be re-derived to Medium after threat-intel confidence removal"
    );

    Ok(())
}

/// An event may list its user among its observables in other upper and lower case than it names
/// them. Either spelling leaves with the name, in every script.
#[tokio::test]
async fn a_name_leaves_an_events_observables_in_upper_and_lower_case() -> TestResult {
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let (project_id, now) = (Uuid::new_v4(), Utc::now());
    let token = "[HASHED:0123456789abcdef]";
    let mut events = String::new();
    for (event_uid, user, listed) in [
        ("ev-latin", "Alice", "ALICE"),
        ("ev-cyrillic", "Ольга", "ольга"),
        ("ev-accents", "Zoë Müller", "ZOË MÜLLER"),
    ] {
        let mut event = base_security_event(project_id, now, event_uid);
        event.insert("principalUser".to_string(), json!(user));
        event.insert("observables".to_string(), json!([listed, "198.51.100.10"]));
        event.insert(
            "attributes".to_string(),
            json!({ "oneuptime.principal_user_hashed_as": token }),
        );
        events.push_str(&format!("{}\n", Value::Object(event)));
    }
    ch.insert_json_each_row_bytes("SecurityEventItemV1", events.as_bytes())
        .await?;

    unname_events(&ch, "oneuptime", project_id, &[token.to_string()], true).await?;

    let stmt = Statement::from_sql(format!(
        "SELECT eventUid, principalUser, observables FROM {}.SecurityEventItemV1 WHERE projectId = '{project_id}'",
        ch.database(),
    ));
    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await?;
    assert_eq!(rows.len(), 3);
    for row in rows {
        assert_eq!(row["principalUser"], token, "{row:?}");
        assert_eq!(
            row["observables"],
            json!(["198.51.100.10", token]),
            "{row:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn security_user_erasure_marks_failed_after_max_attempts_without_clickhouse() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = seed_project(&pool).await?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let deps_no_ch = ExecutorDeps::new(pool.clone(), svc, cache);

    let victim = "retry.victim@example.com";
    let tokens = get_erasure_tokens(&project_id.to_string(), victim, TEST_SECRET);
    let req_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" (
               "_id", "version", "projectId", "userToErase", "tokens", "status", "requestedAt",
               "attempts", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, 'InProgress', NOW(), 0, 'System', NOW(), NOW())"#,
    )
    .bind(req_id)
    .bind(project_id)
    .bind(encrypt(victim, TEST_SECRET))
    .bind(json!(tokens))
    .execute(&pool)
    .await?;

    let opts = SecurityUserErasureOptions {
        suppression_settle_ms: 0,
        detection_turn_settle_ms: 0,
        retry_backoff_ms: 0,
        sync_mutations: true,
        ..SecurityUserErasureOptions::default()
    };

    for attempt in 1..=MAX_ERASURE_ATTEMPTS {
        let tick = process_open_requests_with_options(&deps_no_ch, &opts).await?;
        assert_eq!(tick.requests_failed, 1);
        assert_eq!(tick.requests_completed, 0);

        let row = sqlx::query(
            r#"SELECT "status", "attempts", "userToErase", "failureReason"
               FROM "SecurityUserErasureRequest" WHERE "_id" = $1"#,
        )
        .bind(req_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row.try_get::<i32, _>("attempts")?, attempt);
        if attempt < MAX_ERASURE_ATTEMPTS {
            assert_eq!(row.try_get::<String, _>("status")?, "InProgress");
            assert!(row.try_get::<Option<String>, _>("userToErase")?.is_some());
        } else {
            assert_eq!(row.try_get::<String, _>("status")?, "Failed");
            assert!(
                row.try_get::<Option<String>, _>("userToErase")?.is_none(),
                "Terminal Failed status must still wipe userToErase PII"
            );
            assert!(row.try_get::<Option<String>, _>("failureReason")?.is_some());
        }
    }

    Ok(())
}

#[tokio::test]
async fn withdraw_playbook_runs_cancels_waiting_approval_and_waiting_ai_runs_and_writes_feeds(
) -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = seed_project(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isNewStatus", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1, true, NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let priority_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 2, NOW(), NOW())"#,
    )
    .bind(priority_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "title", "groupingKey",
               "securityCaseStatusId", "securityCasePriorityId", "source",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Containment case', 'user:erasure-test', $3, $4, 'Detection Rule', 'System', NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(status_id)
    .bind(priority_id)
    .execute(&pool)
    .await?;

    let victim = "alice.erased@example.com";
    let victim_tokens = get_erasure_tokens(&project_id.to_string(), victim, TEST_SECRET);
    let victim_token = victim_tokens
        .first()
        .cloned()
        .ok_or("expected erasure token")?;
    let other_user = "bob.untouched@example.com";
    let now = Utc::now();

    let run_waiting_approval = Uuid::new_v4();
    let run_waiting_ai = Uuid::new_v4();
    let run_succeeded = Uuid::new_v4();
    let run_other_user = Uuid::new_v4();

    let insert_run = |id: Uuid,
                      name: &'static str,
                      status: &'static str,
                      step_results: Value,
                      completed_at: Option<chrono::DateTime<Utc>>| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "SecurityPlaybookRun" (
                       "_id", "version", "projectId", "securityCaseId", "playbookName",
                       "trigger", "status", "stepResults", "completedAt",
                       "createdByActorType", "createdAt", "updatedAt"
                   ) VALUES ($1, 1, $2, $3, $4, 'Manual', $5, $6, $7, 'System', NOW(), NOW())"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(case_id)
            .bind(name)
            .bind(status)
            .bind(step_results)
            .bind(completed_at)
            .execute(&pool)
            .await
        }
    };

    insert_run(
        run_waiting_approval,
        "Suspend Okta User",
        "Waiting for Approval",
        json!([{
            "stepId": "s1",
            "action": "Suspend Okta User",
            "status": "Waiting for Approval",
            "targets": [{ "type": "User", "value": victim }],
            "message": format!("Waiting to suspend `{victim}`.")
        }]),
        None,
    )
    .await?;
    insert_run(
        run_waiting_ai,
        "Page On-Call",
        "Waiting for OneUptime AI",
        json!([{
            "stepId": "s2",
            "action": "Page On-Call",
            "status": "Waiting for OneUptime AI",
            "message": format!("Held while AI reviews `{victim}`.")
        }]),
        None,
    )
    .await?;
    let earlier_completed = now - Duration::minutes(10);
    insert_run(
        run_succeeded,
        "Check Threat Intel",
        "Succeeded",
        json!([{
            "stepId": "s3",
            "action": "Check Threat Intel",
            "status": "Succeeded",
            "message": format!("1 entity is known-bad: `{victim}`.")
        }]),
        Some(earlier_completed),
    )
    .await?;
    insert_run(
        run_other_user,
        "Suspend Other User",
        "Waiting for Approval",
        json!([{
            "stepId": "s4",
            "action": "Suspend Okta User",
            "status": "Waiting for Approval",
            "targets": [{ "type": "User", "value": other_user }]
        }]),
        None,
    )
    .await?;

    let names = vec![ErasedName {
        named: victim.to_string(),
        hashed: victim_token.clone(),
    }];

    let cancelled = withdraw_playbook_runs(&pool, &service, project_id, &names, now)
        .await
        .map_err(|e| format!("withdraw_playbook_runs failed: {e}"))?;
    assert_eq!(
        cancelled, 2,
        "both Waiting for Approval and Waiting for OneUptime AI runs must be cancelled"
    );

    // Both waiting runs for victim are Cancelled with completedAt stamped and PII unnamed.
    for run_id in [run_waiting_approval, run_waiting_ai] {
        let row = sqlx::query(
            r#"SELECT "status", "completedAt", "stepResults"
               FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
        )
        .bind(run_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row.try_get::<String, _>("status")?, "Cancelled");
        assert!(
            row.try_get::<Option<chrono::DateTime<Utc>>, _>("completedAt")?
                .is_some(),
            "cancelled run {run_id} must have completedAt stamped"
        );
        let results_str = row.try_get::<Value, _>("stepResults")?.to_string();
        assert!(!results_str.contains(victim));
        assert!(results_str.contains(&victim_token));
    }

    // Succeeded control run stays Succeeded (completedAt preserved) while its stepResults is unnamed.
    let succ_row = sqlx::query(
        r#"SELECT "status", "completedAt", "stepResults"
           FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
    )
    .bind(run_succeeded)
    .fetch_one(&pool)
    .await?;
    assert_eq!(succ_row.try_get::<String, _>("status")?, "Succeeded");
    let succ_results = succ_row.try_get::<Value, _>("stepResults")?.to_string();
    assert!(!succ_results.contains(victim));
    assert!(succ_results.contains(&victim_token));

    // Unrelated user's waiting run stays Waiting for Approval untouched.
    let other_row = sqlx::query(
        r#"SELECT "status", "completedAt", "stepResults"
           FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
    )
    .bind(run_other_user)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        other_row.try_get::<String, _>("status")?,
        "Waiting for Approval"
    );
    assert!(other_row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("completedAt")?
        .is_none());
    assert!(other_row
        .try_get::<Value, _>("stepResults")?
        .to_string()
        .contains(other_user));

    // Two SecurityCaseFeed entries were written explaining the erasure cancellations.
    let feeds = sqlx::query(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown"
           FROM "SecurityCaseFeed"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "securityCaseFeedEventType" = 'PlaybookRun'"#,
    )
    .bind(project_id)
    .bind(case_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(feeds.len(), 2);
    for feed in &feeds {
        assert_eq!(
            feed.try_get::<Option<String>, _>("moreInformationInMarkdown")?
                .as_deref(),
            Some(RUN_CANCELLED_FOR_ERASURE_MARKDOWN)
        );
    }

    // Idempotent second call cancels 0 runs and writes no extra feed rows.
    let second = withdraw_playbook_runs(&pool, &service, project_id, &names, now)
        .await
        .map_err(|e| format!("second withdraw_playbook_runs failed: {e}"))?;
    assert_eq!(second, 0);

    Ok(())
}
