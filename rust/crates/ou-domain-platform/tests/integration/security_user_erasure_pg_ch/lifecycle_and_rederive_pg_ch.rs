//! Additional live PG + ClickHouse integration tests for `#16239` (`security_user_erasure`):
//! 1. Multi-valued correlation discovery across `SecurityDetection`, `Alert`, `Incident`, and
//!    `SecurityEntityRisk`, AI action withdrawal/unnaming, entity-risk & detection fingerprint
//!    rewriting (`eventUid`, `recentFiringKeys`, `entity-risk:`), and `erased_tokens` caching.
//! 2. Priority & severity re-derivation (`rederive_case_priorities`, `rederive_series_severity`)
//!    for Cases, Alerts, and Incidents (including SLA recalculation, feed rewrites, and
//!    human-chosen / manual / explicit-feed-severity preservation).
//! 3. Threat-intel Detection Findings, correlation Detection Findings (`on_changes_found` &
//!    `on_progress`), multi-stretch ClickHouse tell/check (`events_per_read: 1`), target-user &
//!    scrubbed threat-intel stamps, `Pending` settle wait, legacy `"Running"` status, retry
//!    backoff, re-tell on dirty ClickHouse, `scan_findings` deadline pause, and terminal
//!    `Failed` owner-email notification delivery.

use super::{
    base_security_event, fresh_ch, seed_project, seed_severity, seed_state, TestResult, TEST_SECRET,
};
use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_crypto::encrypt;
use ou_db_ch::{format_clickhouse_datetime, QuerySettings, Statement};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_data_hooks::security_record_hooks::get_erasure_tokens;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_event_alerting::SecurityRecordKind;
use ou_domain_platform::security_signals::{
    detection_fingerprint, entity_risk_fingerprint, erased_indicator_id_of,
    DetectionFingerprintKind, DETECTION_FINDING_CLASS_NAME, DETECTION_GROUP_VALUE_ATTRIBUTE,
    DETECTION_SUMMARY_ATTRIBUTE, ENRICHMENT_CONFIDENCE_ATTRIBUTE,
    ENRICHMENT_INDICATOR_ID_ATTRIBUTE, ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE,
    THREAT_CONFIDENCE_ATTRIBUTE, THREAT_FEED_NAME_ATTRIBUTE, THREAT_INDICATOR_ID_ATTRIBUTE,
    THREAT_INDICATOR_VALUE_ATTRIBUTE,
};
use ou_domain_platform::security_user_erasure::erased_tokens::{
    clear_cache, forget_project, get_erased_tokens,
};
use ou_domain_platform::security_user_erasure::findings::scan_findings;
use ou_domain_platform::security_user_erasure::progress::{
    iso_millis, SecurityUserErasureFindingsPass, SecurityUserErasureProgress,
};
use ou_domain_platform::security_user_erasure::records::{
    find_correlation_values, unname_records, withdraw_ai_actions,
};
use ou_domain_platform::security_user_erasure::rederive::{
    created_severity_line, rederive_case_priorities, rederive_series_severity, MatchSeriesRecord,
    ALERT_SEVERITY_CHANGE_MARKER, ERASED_CASE_PRIORITY_LINE_START, INCIDENT_SEVERITY_CHANGE_MARKER,
};
use ou_domain_platform::security_user_erasure::unnaming::ErasedName;
use ou_domain_platform::security_user_erasure::{
    process_open_requests_with_options, SecurityUserErasureOptions, MAX_ERASURE_ATTEMPTS,
};
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_security::log_parsers::scrubbed::USER_ERASED_ON_REQUEST;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

#[derive(Debug, Default)]
struct Mailbox(Mutex<Vec<EmailMessage>>);

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

async fn build_pg_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    )))
}

async fn seed_project_owner_and_smtp(pool: &PgPool, project_id: Uuid) -> TestResult<String> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
               "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                   'security@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType",
               "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort",
               "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;

    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Owners', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team)
    .bind(project_id)
    .bind(format!("owners-{}", team.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (
               "_id", "projectId", "teamId", "permission", "scope", "isBlockPermission",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'ProjectOwner', 'All', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team)
    .execute(pool)
    .await?;
    let user = Uuid::new_v4();
    let email = format!("owner-{}@acme.example.com", user.simple());
    sqlx::query(
        r#"INSERT INTO "User" (
               "_id", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'Owner', $2, $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(user)
    .bind(&email)
    .bind(format!("owner-{}", user.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (
               "_id", "projectId", "teamId", "userId", "hasAcceptedInvitation",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(email)
}

#[tokio::test]
async fn erasure_correlation_values_ai_actions_and_entity_risk_fingerprints_pg() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let project_str = project_id.to_string();
    let service = build_pg_service(&pool).await?;
    let now = Utc::now();

    let victim = "correl.victim@acme.com";
    let victim_tokens = get_erasure_tokens(&project_str, victim, TEST_SECRET);
    let token = victim_tokens.first().cloned().ok_or("expected token")?;
    let names = vec![ErasedName {
        named: victim.to_string(),
        hashed: token.clone(),
    }];

    // Status + Priority + Case for AI actions & Detections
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
    let prio_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isHighPriority", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 2, true, NOW(), NOW())"#,
    )
    .bind(prio_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "title", "groupingKey",
               "securityCaseStatusId", "securityCasePriorityId", "source",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Corr case', 'case:corr', $3, $4, 'Detection Rule', 'System', NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(status_id)
    .bind(prio_id)
    .execute(&pool)
    .await?;

    let rule_id = Uuid::new_v4();
    let det_pair = format!("{victim} / 198.51.100.7");
    let det_pair_old_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::DetectionRule,
        &det_pair,
    );
    let det_pair_new_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::DetectionRule,
        &format!("{token} / 198.51.100.7"),
    );

    // 1. SecurityDetection with multi-valued groupValue, eventUid, and recentFiringKeys
    let det_multi = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "source", "title",
               "severity", "firstSeenAt", "lastSeenAt", "eventCount",
               "groupValue", "fingerprint", "eventUid", "recentFiringKeys",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Detection Rule', $4, 'High', NOW(), NOW(), 2,
                     $5, $6, $7, $8, 'System', NOW(), NOW())"#,
    )
    .bind(det_multi)
    .bind(project_id)
    .bind(case_id)
    .bind(format!("Lateral movement — {det_pair}"))
    .bind(&det_pair)
    .bind(format!("detection-rule:{rule_id}:{det_pair_old_fp}"))
    .bind(format!(
        "detection:{rule_id}:detection-rule:{rule_id}:{det_pair_old_fp}:1700000000000"
    ))
    .bind(json!([
        format!("run:1700000000000:each:{det_pair_old_fp}"),
        format!("run:1700000000000:each:{det_pair_old_fp}")
    ]))
    .execute(&pool)
    .await?;

    // 2. SecurityDetection with entity-risk:<victim> fingerprint
    let det_risk = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "source", "title",
               "severity", "firstSeenAt", "lastSeenAt", "eventCount",
               "fingerprint", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Entity Risk', 'Entity risk surge', 'High', NOW(), NOW(), 1,
                     $4, 'System', NOW(), NOW())"#,
    )
    .bind(det_risk)
    .bind(project_id)
    .bind(case_id)
    .bind(entity_risk_fingerprint(victim))
    .execute(&pool)
    .await?;

    // 2b. Threat-Intel SecurityDetection with description + matchedEvents stamp + entities JSON
    //     and uppercase victim name (exercises with_lower_cased_names & unname_detections TI branch)
    let det_ti = Uuid::new_v4();
    let ti_desc = format!(
        "Indicator `{victim}` (email-addr, confidence 95) matched.\n\nIndicator name: Leaked list\n\nSTIX indicator: indicator--deadbeef-1111"
    );
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "source", "title",
               "description", "severity", "firstSeenAt", "lastSeenAt", "eventCount",
               "groupValue", "fingerprint", "matchedEvents", "entities", "recentFiringKeys",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Threat Intel', $4, $5, 'Critical', NOW(), NOW(), 1,
                     $6, $7, $8, $9, $10, 'System', NOW(), NOW())"#,
    )
    .bind(det_ti)
    .bind(project_id)
    .bind(case_id)
    .bind(format!("Threat Intel Match — {victim}"))
    .bind(&ti_desc)
    .bind(victim)
    .bind(format!(
        "threat-intel:{rule_id}:{}",
        detection_fingerprint(
            TEST_SECRET,
            &project_str,
            DetectionFingerprintKind::ThreatIntel,
            victim
        )
    ))
    .bind(json!({
        "events": [{
            "attributes": {
                ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE: victim,
                ENRICHMENT_INDICATOR_ID_ATTRIBUTE: "indicator--deadbeef-1111",
                ENRICHMENT_CONFIDENCE_ATTRIBUTE: "95"
            }
        }]
    }))
    .bind(json!([{ "entityType": "User", "value": victim }]))
    .bind(json!(["unrelated-firing-key"]))
    .execute(&pool)
    .await?;

    // Also exercise empty names early return & uppercase mixed-case name normalization
    let empty_counts = unname_records(
        &pool,
        &service,
        TEST_SECRET,
        project_id,
        &[],
        now,
        &JobDeadline::none(),
    )
    .await?;
    assert_eq!(empty_counts.cases, 0);

    // 3. Alert & Incident with multi-valued correlation title + seriesFingerprint
    let alert_sev = seed_severity(&pool, "AlertSeverity", project_id, "High", 2).await?;
    let alert_state = seed_state(&pool, "AlertState", project_id, "Created", 1).await?;
    let series_pair = format!("{victim} / 203.0.113.9");
    let series_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::DetectionRule,
        &series_pair,
    );
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "version", "projectId", "title", "currentAlertStateId",
               "alertSeverityId", "alertNumber", "seriesFingerprint", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, 1, $6, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("Brute Force — {series_pair}"))
    .bind(alert_state)
    .bind(alert_sev)
    .bind(format!("detection-rule:{rule_id}:{series_fp}"))
    .execute(&pool)
    .await?;

    // 4. SecurityEntityRisk co-entity correlation discovery + firingKeys rewrite
    let risk_pair = format!("{victim} / web-prod-01");
    let risk_pair_old_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::DetectionRule,
        &risk_pair,
    );
    let risk_pair_new_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::DetectionRule,
        &format!("{token} / web-prod-01"),
    );
    let shared_contrib = json!([{
        "sourceKey": format!("rule:{rule_id}"),
        "firingKeys": [format!("run:1700000000000:each:{risk_pair_old_fp}")]
    }]);
    sqlx::query(
        r#"INSERT INTO "SecurityEntityRisk" (
               "_id", "version", "projectId", "entityType", "entityValue", "entityKey",
               "riskScore", "contributorCount", "contributions",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $2, 'User', $3, lower($3), 50, 1, $4, 'System', NOW(), NOW()),
           ($5, 1, $2, 'Host', 'web-prod-01', 'web-prod-01', 40, 1, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(victim)
    .bind(&shared_contrib)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    // 5. SecurityCaseAiAction: one Asked (withdrawn to Left/PersonErased), one Done (unnamed in place)
    let ai_asked = Uuid::new_v4();
    let ai_done = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "version", "projectId", "securityCaseId", "kind", "status", "reason",
               "target", "evidence", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, $4, 'ContainUser', 'Asked', 'SettingAsks', $5, $6, NOW(), NOW()),
           ($2, 1, $3, $4, 'ContainUser', 'Done', 'OnItsOwn', $5, $6, NOW(), NOW())"#,
    )
    .bind(ai_asked)
    .bind(ai_done)
    .bind(project_id)
    .bind(case_id)
    .bind(victim)
    .bind(json!({ "summary": format!("Suspicious session for {victim}") }))
    .execute(&pool)
    .await?;

    // Verify find_correlation_values discovers all 3 correlation values (Detection, Alert, EntityRisk)
    let corr = find_correlation_values(&pool, TEST_SECRET, project_id, &names).await?;
    assert!(corr.iter().any(|c| c.named == det_pair));
    assert!(corr.iter().any(|c| c.named == series_pair));
    assert!(corr.iter().any(|c| c.named == risk_pair));

    // Verify unname_records runs end-to-end across all tables including newly discovered corr values
    let mut all_names = names.clone();
    all_names.push(ErasedName {
        named: "Correl.Victim@Acme.com".to_string(),
        hashed: token.clone(),
    });
    all_names.extend(corr);
    let counts = unname_records(
        &pool,
        &service,
        TEST_SECRET,
        project_id,
        &all_names,
        now,
        &JobDeadline::none(),
    )
    .await?;
    assert_eq!(counts.proposals, 1);

    // Check SecurityCaseAiAction transitions
    let asked_row = sqlx::query(
        r#"SELECT "status", "reason", "target", "decidedAt", "evidence"
           FROM "SecurityCaseAiAction" WHERE "_id" = $1"#,
    )
    .bind(ai_asked)
    .fetch_one(&pool)
    .await?;
    assert_eq!(asked_row.try_get::<String, _>("status")?, "Left");
    assert_eq!(asked_row.try_get::<String, _>("reason")?, "PersonErased");
    assert_eq!(asked_row.try_get::<String, _>("target")?, token);
    assert!(asked_row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("decidedAt")?
        .is_some());

    let done_row =
        sqlx::query(r#"SELECT "status", "target" FROM "SecurityCaseAiAction" WHERE "_id" = $1"#)
            .bind(ai_done)
            .fetch_one(&pool)
            .await?;
    assert_eq!(done_row.try_get::<String, _>("status")?, "Done");
    assert_eq!(done_row.try_get::<String, _>("target")?, token);
    // Second call to withdraw_ai_actions is idempotent (0 withdrawn)
    assert_eq!(
        withdraw_ai_actions(&pool, project_id, &names, now).await?,
        0
    );

    // Check SecurityDetection eventUid, recentFiringKeys (deduped!), and entity-risk fingerprint
    let dm = sqlx::query(
        r#"SELECT "eventUid", "recentFiringKeys" FROM "SecurityDetection" WHERE "_id" = $1"#,
    )
    .bind(det_multi)
    .fetch_one(&pool)
    .await?;
    assert!(dm
        .try_get::<String, _>("eventUid")?
        .contains(&det_pair_new_fp));
    let rf_keys: Value = dm.try_get("recentFiringKeys")?;
    assert_eq!(
        rf_keys,
        json!([format!("run:1700000000000:each:{det_pair_new_fp}")])
    );

    let dr_fp: String =
        sqlx::query_scalar(r#"SELECT "fingerprint" FROM "SecurityDetection" WHERE "_id" = $1"#)
            .bind(det_risk)
            .fetch_one(&pool)
            .await?;
    assert_eq!(dr_fp, entity_risk_fingerprint(&token));

    // Check co-entity SecurityEntityRisk firingKeys rewritten while victim row deleted
    let co_contribs: Value = sqlx::query_scalar(
        r#"SELECT "contributions" FROM "SecurityEntityRisk"
           WHERE "projectId" = $1 AND "entityKey" = 'web-prod-01'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(co_contribs.to_string().contains(&risk_pair_new_fp));

    // Exercise erased_tokens cache hit + clear_cache
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" (
               "_id", "version", "projectId", "tokens", "status", "requestedAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Pending', NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!(victim_tokens))
    .execute(&pool)
    .await?;
    clear_cache();
    let first_toks = get_erased_tokens(&pool, project_id)
        .await
        .ok_or("expected tokens")?;
    assert!(first_toks.contains(&token));
    let second_toks = get_erased_tokens(&pool, project_id)
        .await
        .ok_or("expected cached tokens")?;
    assert_eq!(first_toks, second_toks);
    forget_project(project_id);
    Ok(())
}

#[tokio::test]
async fn erasure_rederive_case_priorities_and_series_severity_pg() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let service = build_pg_service(&pool).await?;
    let now = Utc::now();

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isNewStatus", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Open', 'open', '#3b82f6', 1, true, NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let prio_high = Uuid::new_v4();
    let prio_med = Uuid::new_v4();
    let prio_low = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isHighPriority", "isMediumPriority", "isLowPriority",
               "acknowledgeWithinInMinutes", "containWithinInMinutes",
               "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $4, 'High', 'high', '#ef4444', 2, TRUE, FALSE, FALSE, 30, 120, NOW(), NOW()),
           ($2, 1, $4, 'Medium', 'medium', '#f59e0b', 3, FALSE, TRUE, FALSE, 120, 480, NOW(), NOW()),
           ($3, 1, $4, 'Low', 'low', '#10b981', 4, FALSE, FALSE, TRUE, 480, 1440, NOW(), NOW())"#,
    )
    .bind(prio_high)
    .bind(prio_med)
    .bind(prio_low)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let insert_case = |source: &'static str,
                       prio: Uuid,
                       notified: Option<Uuid>,
                       key: &'static str| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "SecurityCase" (
                       "_id", "version", "projectId", "title", "groupingKey", "source",
                       "securityCaseStatusId", "securityCasePriorityId", "notifiedSecurityCasePriorityId",
                       "createdByActorType", "createdAt", "updatedAt"
                   ) VALUES ($1, 1, $2, $3, $3, $4, $5, $6, $7, 'System', NOW(), NOW())"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(key)
            .bind(source)
            .bind(status_id)
            .bind(prio)
            .bind(notified)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };

    // Case A: automatic High -> Medium downgrade (even with an automatic priority-rise feed line!)
    let case_move = insert_case("Detection Rule", prio_high, Some(prio_high), "case-move").await?;
    // Case B: Manual source -> must not re-derive
    let case_manual = insert_case("Manual", prio_high, Some(prio_high), "case-manual").await?;
    // Case C: Human-chosen PriorityChanged feed -> must not re-derive
    let case_human =
        insert_case("Detection Rule", prio_high, Some(prio_high), "case-human").await?;
    // Case D: Already Medium -> no-op
    let case_same = insert_case("Detection Rule", prio_med, Some(prio_med), "case-same").await?;

    for cid in [case_move, case_manual, case_human, case_same] {
        sqlx::query(
            r#"INSERT INTO "SecurityDetection" (
                   "_id", "version", "projectId", "securityCaseId", "source", "title",
                   "severity", "firstSeenAt", "lastSeenAt", "eventCount", "fingerprint",
                   "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, 'Threat Intel', 'Match', 'Medium', NOW(), NOW(), 1, $4, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(cid)
        .bind(format!("fp-{cid}"))
        .execute(&pool)
        .await?;
    }

    // Automatic rise feed on case_move (allowed to re-derive) vs user-chosen feed on case_human (blocked)
    let human_uid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Alice', $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(human_uid)
    .bind(format!("alice-{}@acme.com", human_uid.simple()))
    .bind(format!("alice-{}", human_uid.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCaseFeed" (
               "_id", "version", "projectId", "securityCaseId", "securityCaseFeedEventType",
               "feedInfoInMarkdown", "displayColor", "userId", "postedAt", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, $4, 'PriorityChanged', '🚩 Priority changed from **Low** to **High**.', '#6b7280', NULL, NOW(), NOW(), NOW()),
           ($2, 1, $3, $5, 'PriorityChanged', '🚩 Priority changed from **Low** to **High**.', '#6b7280', $6, NOW(), NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_move)
    .bind(case_human)
    .bind(human_uid)
    .execute(&pool)
    .await?;

    // Empty slice -> 0
    assert_eq!(
        rederive_case_priorities(&pool, &service, project_id, &[], now).await,
        0
    );

    let moved = rederive_case_priorities(
        &pool,
        &service,
        project_id,
        &[case_move, case_move, case_manual, case_human, case_same],
        now,
    )
    .await;
    assert_eq!(moved, 1);

    let moved_row = sqlx::query(
        r#"SELECT "securityCasePriorityId", "notifiedSecurityCasePriorityId"
           FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case_move)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        moved_row.try_get::<Option<Uuid>, _>("securityCasePriorityId")?,
        Some(prio_med)
    );
    assert_eq!(
        moved_row.try_get::<Option<Uuid>, _>("notifiedSecurityCasePriorityId")?,
        Some(prio_med)
    );
    let erasure_feed: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 AND strpos("feedInfoInMarkdown", $2) > 0"#,
    )
    .bind(case_move)
    .bind(ERASED_CASE_PRIORITY_LINE_START)
    .fetch_one(&pool)
    .await?;
    assert!(erasure_feed.contains("**Medium**"));

    // --- Series severity re-derivation (Alert + Incident + manual change + explicit feed severity) ---
    let a_crit = seed_severity(&pool, "AlertSeverity", project_id, "Critical", 1).await?;
    let a_med = seed_severity(&pool, "AlertSeverity", project_id, "Medium", 3).await?;
    let a_state = seed_state(&pool, "AlertState", project_id, "Created", 1).await?;

    let i_crit = seed_severity(&pool, "IncidentSeverity", project_id, "Critical", 1).await?;
    let i_med = seed_severity(&pool, "IncidentSeverity", project_id, "Medium", 3).await?;
    let i_state = seed_state(&pool, "IncidentState", project_id, "Created", 1).await?;

    let explicit_feed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ThreatIntelFeed" (
               "_id", "version", "projectId", "name", "feedType", "isEnabled",
               "minimumConfidence", "alertSeverityId", "incidentSeverityId",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Fixed Sev Feed', 'PlainList', true, 0, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(explicit_feed)
    .bind(project_id)
    .bind(a_crit)
    .bind(i_crit)
    .execute(&pool)
    .await?;

    let alert_move = Uuid::new_v4();
    let alert_manual = Uuid::new_v4();
    for (aid, num) in [(alert_move, 10), (alert_manual, 11)] {
        sqlx::query(
            r#"INSERT INTO "Alert" (
                   "_id", "version", "projectId", "title", "currentAlertStateId",
                   "alertSeverityId", "alertNumber", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, 'TI Alert', $3, $4, $5, NOW(), NOW())"#,
        )
        .bind(aid)
        .bind(project_id)
        .bind(a_state)
        .bind(a_crit)
        .bind(num)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertFeed" (
               "_id", "version", "projectId", "alertId", "alertFeedEventType",
               "feedInfoInMarkdown", "displayColor", "postedAt", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, $4, $6, $8, '#6b7280', NOW(), NOW(), NOW()),
           ($2, 1, $3, $5, $7, $9, '#6b7280', NOW(), NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(alert_move)
    .bind(alert_manual)
    .bind(AlertFeedEventType::ALERT_CREATED.as_str())
    .bind(AlertFeedEventType::ALERT_UPDATED.as_str())
    .bind(format!(
        "Alert created.\n\n{}",
        created_severity_line("Critical")
    ))
    .bind(format!(
        "Changed {ALERT_SEVERITY_CHANGE_MARKER} to Critical"
    ))
    .execute(&pool)
    .await?;

    let inc_move = Uuid::new_v4();
    let inc_manual = Uuid::new_v4();
    for (iid, num, slug) in [(inc_move, 10, "inc-m1"), (inc_manual, 11, "inc-m2")] {
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
                   "incidentSeverityId", "incidentNumber", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, 'TI Incident', $3, $4, $5, $6, NOW(), NOW())"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(slug)
        .bind(i_state)
        .bind(i_crit)
        .bind(num)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" (
               "_id", "version", "projectId", "incidentId", "incidentFeedEventType",
               "feedInfoInMarkdown", "displayColor", "postedAt", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, $4, $6, $8, '#6b7280', NOW(), NOW(), NOW()),
           ($2, 1, $3, $5, $7, $9, '#6b7280', NOW(), NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_move)
    .bind(inc_manual)
    .bind(IncidentFeedEventType::INCIDENT_CREATED.as_str())
    .bind(IncidentFeedEventType::INCIDENT_UPDATED.as_str())
    .bind(format!(
        "Incident created.\n\n{}",
        created_severity_line("Critical")
    ))
    .bind(format!(
        "Changed {INCIDENT_SEVERITY_CHANGE_MARKER} to Critical"
    ))
    .execute(&pool)
    .await?;

    let crit_desc = Some("Indicator `x` (email-addr, confidence 95) matched.".to_string());
    // Explicit feed severity -> from_band == unscored -> false
    assert!(
        !rederive_series_severity(
            &pool,
            &service,
            project_id,
            SecurityRecordKind::Alert,
            &MatchSeriesRecord {
                id: alert_move,
                feed_id: Some(explicit_feed),
                description: crit_desc.clone(),
            },
            now,
        )
        .await
    );
    // Manual severity change on Alert -> false
    assert!(
        !rederive_series_severity(
            &pool,
            &service,
            project_id,
            SecurityRecordKind::Alert,
            &MatchSeriesRecord {
                id: alert_manual,
                feed_id: None,
                description: crit_desc.clone(),
            },
            now,
        )
        .await
    );
    // Eligible Alert -> true, ALERT_CREATED rewritten to Medium!
    assert!(
        rederive_series_severity(
            &pool,
            &service,
            project_id,
            SecurityRecordKind::Alert,
            &MatchSeriesRecord {
                id: alert_move,
                feed_id: None,
                description: crit_desc.clone(),
            },
            now,
        )
        .await
    );
    let alert_created_md: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "AlertFeed"
           WHERE "alertId" = $1 AND "alertFeedEventType" = $2"#,
    )
    .bind(alert_move)
    .bind(AlertFeedEventType::ALERT_CREATED.as_str())
    .fetch_one(&pool)
    .await?;
    assert!(alert_created_md.contains(&created_severity_line("Medium")));
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>(r#"SELECT "alertSeverityId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_move)
            .fetch_one(&pool)
            .await?,
        a_med
    );

    // Manual Incident -> false; Eligible Incident -> true, INCIDENT_CREATED rewritten!
    assert!(
        !rederive_series_severity(
            &pool,
            &service,
            project_id,
            SecurityRecordKind::Incident,
            &MatchSeriesRecord {
                id: inc_manual,
                feed_id: None,
                description: crit_desc.clone(),
            },
            now,
        )
        .await
    );
    assert!(
        rederive_series_severity(
            &pool,
            &service,
            project_id,
            SecurityRecordKind::Incident,
            &MatchSeriesRecord {
                id: inc_move,
                feed_id: None,
                description: crit_desc,
            },
            now,
        )
        .await
    );
    let inc_created_md: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = $2"#,
    )
    .bind(inc_move)
    .bind(IncidentFeedEventType::INCIDENT_CREATED.as_str())
    .fetch_one(&pool)
    .await?;
    assert!(inc_created_md.contains(&created_severity_line("Medium")));
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "incidentSeverityId" FROM "Incident" WHERE "_id" = $1"#
        )
        .bind(inc_move)
        .fetch_one(&pool)
        .await?,
        i_med
    );
    Ok(())
}

#[tokio::test]
async fn erasure_findings_threat_intel_multi_stretch_stamps_and_owner_failure_email_pg_ch(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let project_id = seed_project(&pool).await?;
    let project_str = project_id.to_string();
    let owner_email = seed_project_owner_and_smtp(&pool, project_id).await?;
    let service = build_pg_service(&pool).await?;

    let mailbox = Arc::new(Mailbox::default());
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(ToMailbox(Arc::clone(&mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache)
        .with_clickhouse(ch.clone())
        .with_mail_service(Arc::clone(&mail));

    let now = Utc::now();
    let h1 = now - Duration::hours(2);
    let h2 = now - Duration::hours(1);
    let victim = "multi.stretch@acme.com";
    let victim_tokens = get_erasure_tokens(&project_str, victim, TEST_SECRET);
    let token = victim_tokens.first().cloned().ok_or("expected token")?;
    let expected_ind_id = erased_indicator_id_of(TEST_SECRET, &project_str, &token);
    let feed_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    let old_ti_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::ThreatIntel,
        victim,
    );
    let corr_val = format!("{victim} / 198.51.100.7");
    let old_corr_fp = detection_fingerprint(
        TEST_SECRET,
        &project_str,
        DetectionFingerprintKind::DetectionRule,
        &corr_val,
    );

    // Seed ClickHouse vault row + events across 2 hours (forces multi-stretch tell & check when events_per_read = 1!):
    // (a) Target-role vault-named event with threat stamp at hour 1
    // (b) Already-tokenized stamp still carrying threat.confidence at hour 2
    // (c) Erased-scrubbed user event still carrying plaintext threat.indicator_value at hour 2
    // (d) Threat-Intel Detection Finding
    // (e) Multi-valued Correlation Detection Finding (exercises on_changes_found + mark_names + on_progress rewrite_fingerprints!)
    ch.insert_json_each_row_bytes(
        "SecurityUserVaultV1",
        format!(
            "{}\n",
            json!({
                "projectId": project_str,
                "token": token,
                "userValue": victim,
                "firstSeenAt": format_clickhouse_datetime(h1),
                "lastSeenAt": format_clickhouse_datetime(h2),
            })
        )
        .as_bytes(),
    )
    .await?;

    let mut ev_target = base_security_event(project_id, h1, "ev-target-stamp");
    ev_target.insert("targetUser".to_string(), json!(victim));
    ev_target.insert(
        "attributes".to_string(),
        json!({
            "oneuptime.target_user_hashed_as": token,
            ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE: victim,
            ENRICHMENT_INDICATOR_ID_ATTRIBUTE: "indicator--target-1",
            ENRICHMENT_CONFIDENCE_ATTRIBUTE: "90",
        }),
    );

    let mut ev_tok_conf = base_security_event(project_id, h2, "ev-tok-conf");
    ev_tok_conf.insert(
        "attributes".to_string(),
        json!({
            "oneuptime.principal_user_hashed_as": token,
            ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE: token,
            ENRICHMENT_INDICATOR_ID_ATTRIBUTE: "indicator--tok-conf",
            ENRICHMENT_CONFIDENCE_ATTRIBUTE: "85",
        }),
    );

    let mut ev_erased_scrubbed = base_security_event(project_id, h2, "ev-erased-scrubbed");
    ev_erased_scrubbed.insert("principalUser".to_string(), json!(token));
    ev_erased_scrubbed.insert(
        "attributes".to_string(),
        json!({
            "oneuptime.principal_user_erased": USER_ERASED_ON_REQUEST,
            "oneuptime.principal_user_scrubbed": token,
            ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE: victim,
            ENRICHMENT_INDICATOR_ID_ATTRIBUTE: "indicator--scrubbed",
            ENRICHMENT_CONFIDENCE_ATTRIBUTE: "80",
        }),
    );

    let mut ti_finding = base_security_event(
        project_id,
        h2,
        &format!(
            "threat-intel:{feed_id}:{old_ti_fp}:{}",
            h2.timestamp_millis()
        ),
    );
    ti_finding.insert("vendorName".to_string(), json!("OneUptime"));
    ti_finding.insert("classUid".to_string(), json!(2004));
    ti_finding.insert("className".to_string(), json!(DETECTION_FINDING_CLASS_NAME));
    ti_finding.insert("ruleId".to_string(), json!("indicator--orig-ti"));
    ti_finding.insert("ruleName".to_string(), json!("Orig Indicator Name"));
    ti_finding.insert("severityName".to_string(), json!("Critical"));
    ti_finding.insert("observables".to_string(), json!([victim]));
    ti_finding.insert(
        "message".to_string(),
        json!(format!("Threat intel match — {victim}")),
    );
    ti_finding.insert(
        "attributes".to_string(),
        json!({
            THREAT_INDICATOR_VALUE_ATTRIBUTE: victim,
            THREAT_INDICATOR_ID_ATTRIBUTE: "indicator--orig-ti",
            THREAT_FEED_NAME_ATTRIBUTE: "EvilFeed",
            THREAT_CONFIDENCE_ATTRIBUTE: "95",
        }),
    );

    let mut corr_finding = base_security_event(
        project_id,
        h2,
        &format!(
            "detection:{rule_id}:detection-rule:{rule_id}:{old_corr_fp}:{}",
            h2.timestamp_millis()
        ),
    );
    corr_finding.insert("vendorName".to_string(), json!("OneUptime"));
    corr_finding.insert("classUid".to_string(), json!(2004));
    corr_finding.insert("className".to_string(), json!(DETECTION_FINDING_CLASS_NAME));
    corr_finding.insert("ruleId".to_string(), json!(rule_id.to_string()));
    corr_finding.insert("ruleName".to_string(), json!("Corr Rule"));
    corr_finding.insert("observables".to_string(), json!([victim, "198.51.100.7"]));
    corr_finding.insert(
        "message".to_string(),
        json!(format!("Corr Rule — {corr_val}")),
    );
    corr_finding.insert(
        "attributes".to_string(),
        json!({
            DETECTION_GROUP_VALUE_ATTRIBUTE: corr_val,
            DETECTION_SUMMARY_ATTRIBUTE: format!("Matched {victim} and 198.51.100.7"),
        }),
    );

    ch.insert_json_each_row_bytes(
        "SecurityEventItemV1",
        format!(
            "{}\n{}\n{}\n{}\n{}\n",
            Value::Object(ev_target),
            Value::Object(ev_tok_conf),
            Value::Object(ev_erased_scrubbed),
            Value::Object(ti_finding),
            Value::Object(corr_finding),
        )
        .as_bytes(),
    )
    .await?;

    // Test scan_findings early exits (empty names + passed deadline)
    let empty_scan = scan_findings(
        &ch,
        "oneuptime",
        TEST_SECRET,
        project_id,
        &[],
        &victim_tokens,
        None,
        &JobDeadline::none(),
        true,
        |_| async { Ok(()) },
        |_| async { Ok(()) },
    )
    .await?;
    assert!(empty_scan.is_at_end);

    let expired_deadline = JobDeadline::new(Some(Utc::now() - Duration::seconds(5)));
    expired_deadline.end(DeadlineReason::Timeout("test deadline passed".to_string()));
    let paused_scan = scan_findings(
        &ch,
        "oneuptime",
        TEST_SECRET,
        project_id,
        &[ErasedName {
            named: victim.to_string(),
            hashed: token.clone(),
        }],
        &victim_tokens,
        None,
        &expired_deadline,
        true,
        |_| async { Ok(()) },
        |_| async { Ok(()) },
    )
    .await?;
    assert_eq!(paused_scan.stopped_by, Some("deadline"));

    // Seed Pending request: first tick with 10-minute settle wait does NOT claim it!
    let req_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" (
               "_id", "version", "projectId", "userToErase", "tokens", "status", "requestedAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, 'Pending', $5, 'System', $5, $5)"#,
    )
    .bind(req_id)
    .bind(project_id)
    .bind(encrypt(victim, TEST_SECRET))
    .bind(json!(victim_tokens))
    .bind(now)
    .execute(&pool)
    .await?;

    let settle_opts = SecurityUserErasureOptions {
        now,
        suppression_settle_ms: 600_000,
        events_per_read: 1,
        sync_mutations: true,
        ..SecurityUserErasureOptions::default()
    };
    let waited = process_open_requests_with_options(&deps, &settle_opts).await?;
    assert_eq!(waited.requests_processed, 1);
    assert_eq!(waited.requests_completed, 0);
    let status_still_pending: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityUserErasureRequest" WHERE "_id" = $1"#)
            .bind(req_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status_still_pending, "Pending");

    // Drive to Completed with events_per_read = 1 (multi-stretch tell + multi-stretch check!)
    let run_opts = SecurityUserErasureOptions {
        now,
        suppression_settle_ms: 0,
        detection_turn_settle_ms: 0,
        retry_backoff_ms: 0,
        events_per_read: 1,
        sync_mutations: true,
        ..SecurityUserErasureOptions::default()
    };
    let mut completed = 0u64;
    for _ in 0..8 {
        let tick = process_open_requests_with_options(&deps, &run_opts).await?;
        completed += tick.requests_completed;
        if completed > 0 {
            break;
        }
    }
    assert_eq!(completed, 1);

    // Verify Threat-Intel Detection Finding had ruleId/ruleName/severityName/confidence rewritten!
    let ti_check = ch
        .query_statement_json_values(
            &Statement::from_sql(format!(
                "SELECT ruleId, ruleName, severityName, attributes FROM {}.SecurityEventItemV1 \
                 WHERE projectId = '{}' AND className = '{}' AND ruleName = 'EvilFeed'",
                ch.database(),
                project_str,
                DETECTION_FINDING_CLASS_NAME
            )),
            &QuerySettings::background(),
        )
        .await?;
    assert_eq!(ti_check.len(), 1);
    assert_eq!(
        ti_check[0].get("ruleId").and_then(Value::as_str),
        Some(expected_ind_id.as_str())
    );
    assert_eq!(
        ti_check[0].get("severityName").and_then(Value::as_str),
        Some("Medium")
    );
    let ti_attrs = ti_check[0]
        .get("attributes")
        .and_then(Value::as_object)
        .ok_or("missing ti finding attrs")?;
    assert!(!ti_attrs.contains_key(THREAT_CONFIDENCE_ATTRIBUTE));

    // Verify legacy "Running" status + dirty ClickHouse + is_time_to_tell_again re-tell path,
    // plus token-only erasure (names.is_empty()), findings settle wait (can_start_final_pass == false),
    // and finish_request NotClean re-check reset!
    let tok_only_user = "tokonly@acme.com";
    let tok_only_tokens = get_erasure_tokens(&project_str, tok_only_user, TEST_SECRET);
    let tok_only_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" (
               "_id", "version", "projectId", "userToErase", "tokens", "status", "progress",
               "requestedAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, NULL, $3, 'InProgress', $4, $5, 'System', $5, $5)"#,
    )
    .bind(tok_only_id)
    .bind(project_id)
    .bind(json!(tok_only_tokens))
    .bind(serde_json::to_value(&SecurityUserErasureProgress {
        told_at: Some(iso_millis(now)),
        ..SecurityUserErasureProgress::default()
    })?)
    .bind(now - Duration::hours(1))
    .execute(&pool)
    .await?;
    let tok_tick = process_open_requests_with_options(&deps, &run_opts).await?;
    assert_eq!(tok_tick.requests_completed, 1);

    // Findings pass 1 ended + detection_turn_settle_ms wait -> skips final pass cleanly (0 completed),
    // then once settled and already-final pass.changed == 0 -> finishes cleanly!
    let settle_fin_user = "settle.findings@acme.com";
    let settle_fin_tokens = get_erasure_tokens(&project_str, settle_fin_user, TEST_SECRET);
    let settle_fin_id = Uuid::new_v4();
    let ended_pass_prog = SecurityUserErasureProgress {
        told_at: Some(iso_millis(now)),
        findings: Some(SecurityUserErasureFindingsPass {
            number: 1,
            started_at: iso_millis(now - Duration::minutes(2)),
            after: None,
            changed: 0,
            unnamed: 0,
            is_final: false,
            ended_at: Some(iso_millis(now - Duration::minutes(1))),
        }),
        ..SecurityUserErasureProgress::default()
    };
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" (
               "_id", "version", "projectId", "userToErase", "tokens", "status", "progress",
               "requestedAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, 'InProgress', $5, $6, 'System', $6, $6)"#,
    )
    .bind(settle_fin_id)
    .bind(project_id)
    .bind(encrypt(settle_fin_user, TEST_SECRET))
    .bind(json!(settle_fin_tokens))
    .bind(serde_json::to_value(&ended_pass_prog)?)
    .bind(now - Duration::hours(1))
    .execute(&pool)
    .await?;

    let wait_final_opts = SecurityUserErasureOptions {
        now,
        detection_turn_settle_ms: 600_000,
        ..run_opts.clone()
    };
    let wait_tick = process_open_requests_with_options(&deps, &wait_final_opts).await?;
    assert_eq!(wait_tick.requests_completed, 0);

    // Now mark the pass final + inject a dirty vault row so finish_request's should_confirm_clean
    // hits ErasureCheck::NotClean and resets clean_since, then clean it and complete!
    let sf_tok = settle_fin_tokens.first().cloned().ok_or("sf tok")?;
    let mut final_prog = ended_pass_prog;
    if let Some(ref mut fp) = final_prog.findings {
        fp.is_final = true;
    }
    final_prog.clean_since = Some(iso_millis(now - Duration::minutes(10)));
    final_prog.told_at = Some(iso_millis(now - Duration::hours(2)));
    sqlx::query(r#"UPDATE "SecurityUserErasureRequest" SET "progress" = $2 WHERE "_id" = $1"#)
        .bind(settle_fin_id)
        .bind(serde_json::to_value(&final_prog)?)
        .execute(&pool)
        .await?;
    ch.insert_json_each_row_bytes(
        "SecurityUserVaultV1",
        format!(
            "{}\n",
            json!({
                "projectId": project_str,
                "token": sf_tok,
                "userValue": settle_fin_user,
                "firstSeenAt": format_clickhouse_datetime(now),
                "lastSeenAt": format_clickhouse_datetime(now),
            })
        )
        .as_bytes(),
    )
    .await?;
    let dirty_confirm = process_open_requests_with_options(&deps, &run_opts).await?;
    assert_eq!(dirty_confirm.requests_completed, 0);

    // Next ticks re-tell ClickHouse (since told_at was 2h ago), clean vault, and complete settle_fin_id
    let mut sf_done = 0u64;
    for _ in 0..8 {
        let t = process_open_requests_with_options(&deps, &run_opts).await?;
        sf_done += t.requests_completed;
        if sf_done > 0 {
            break;
        }
    }
    assert_eq!(sf_done, 1);

    let retell_user = "retell.user@acme.com";
    let retell_tokens = get_erasure_tokens(&project_str, retell_user, TEST_SECRET);
    let retell_tok = retell_tokens
        .first()
        .cloned()
        .ok_or("expected retell tok")?;
    ch.insert_json_each_row_bytes(
        "SecurityUserVaultV1",
        format!(
            "{}\n",
            json!({
                "projectId": project_str,
                "token": retell_tok,
                "userValue": retell_user,
                "firstSeenAt": format_clickhouse_datetime(now),
                "lastSeenAt": format_clickhouse_datetime(now),
            })
        )
        .as_bytes(),
    )
    .await?;
    let stale_prog = SecurityUserErasureProgress {
        told_at: Some(iso_millis(now - Duration::hours(2))),
        ..SecurityUserErasureProgress::default()
    };
    let retell_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" (
               "_id", "version", "projectId", "userToErase", "tokens", "status", "progress",
               "requestedAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, 'Running', $5, $6, 'System', $6, $6)"#,
    )
    .bind(retell_id)
    .bind(project_id)
    .bind(encrypt(retell_user, TEST_SECRET))
    .bind(json!(retell_tokens))
    .bind(serde_json::to_value(&stale_prog)?)
    .bind(now - Duration::hours(2))
    .execute(&pool)
    .await?;

    let mut retell_done = 0u64;
    for _ in 0..8 {
        let tick = process_open_requests_with_options(&deps, &run_opts).await?;
        retell_done += tick.requests_completed;
        if retell_done > 0 {
            break;
        }
    }
    assert_eq!(retell_done, 1);

    // Verify retry backoff skips a recently-failed request, then terminal failure emails project owner!
    let fail_id = Uuid::new_v4();
    let fail_tokens = get_erasure_tokens(&project_str, "fail@acme.com", TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" (
               "_id", "version", "projectId", "userToErase", "tokens", "status",
               "attempts", "failureReason", "requestedAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, 'InProgress', $5, 'prior transient error', $6, 'System', $6, $6)"#,
    )
    .bind(fail_id)
    .bind(project_id)
    .bind(encrypt("fail@acme.com", TEST_SECRET))
    .bind(json!(fail_tokens))
    .bind(MAX_ERASURE_ATTEMPTS - 1)
    .bind(now)
    .execute(&pool)
    .await?;

    let deps_no_ch = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(64)),
    )
    .with_mail_service(Arc::clone(&mail));

    // With positive retry_backoff_ms, is_backing_off skips the request cleanly (0 failures)
    let backoff_opts = SecurityUserErasureOptions {
        now,
        retry_backoff_ms: 600_000,
        ..SecurityUserErasureOptions::default()
    };
    let skipped = process_open_requests_with_options(&deps_no_ch, &backoff_opts).await?;
    assert_eq!(skipped.requests_failed, 0);

    // Once backoff elapses, final attempt hits MAX_ERASURE_ATTEMPTS -> Failed + emails ProjectOwner!
    let final_tick = process_open_requests_with_options(&deps_no_ch, &run_opts).await?;
    assert_eq!(final_tick.requests_failed, 1);
    let mut notices = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut notices, &deps_no_ch);
    let failures = run_owed_notices(&notices, &pool).await?;
    assert!(failures.is_empty(), "{failures:?}");
    let sent = mailbox.0.lock().clone();
    assert!(
        sent.iter().any(|m| {
            m.to == owner_email
                && m.subject
                    .contains("Security Events erasure request could not be completed")
        }),
        "expected terminal failure email to project owner {owner_email}; got {:?}",
        sent.iter().map(|m| (&m.to, &m.subject)).collect::<Vec<_>>()
    );
    Ok(())
}
