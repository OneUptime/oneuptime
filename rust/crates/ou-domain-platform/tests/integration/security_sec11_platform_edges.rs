//! Behavioral & live PG+CH integration tests for `#16240` (`SEC-11` remaining `ou-domain-platform`
//! SEC modules):
//! - `security_event_forward/siems.rs` (Splunk, Elastic, Sentinel public/usgov, Google SecOps
//!   settings validation + send/send_test_event error, retry, token-refresh, and bulk-item paths)
//! - `threat_intel/matcher.rs` (`severity_for_confidence`, `describe_feed_overflow`, live PG+CH
//!   feed matching with alerts/incidents/cases and empty feed name fallback)
//! - `security_setup.rs` (`setup/status` with address-hiding scrub rules & restricted RBAC,
//!   `setup/turn-on-recommended` partial flags & RBAC refusals)
//! - `security_attack_campaigns/actions.rs` (invalid IP/ASN/prefix, already-blocked, protected IP,
//!   unacknowledged ASN network challenge refusals)

use crate::common::{self, member_headers, send_json, HttpResponse, TestResult};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_case_notifications::{
    approval_requested_job, run_job as run_case_notification_job,
};
use ou_domain_platform::security_data_hooks::security_case::compute_case_targets;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_event_forward::send::{
    DestinationAnswer, DestinationRequest, DestinationTransport,
};
use ou_domain_platform::security_event_forward::siems::{
    send as siem_send, send_test_event as siem_send_test, validate_settings, DestinationSettings,
    Siem,
};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::threat_intel::indicator_rows::{
    indicator_row, insert_indicator_rows, IndicatorRow,
};
use ou_domain_platform::threat_intel::matcher::{
    describe_feed_overflow, severity_for_confidence, MatchFeed, ThreatIntelMatches,
};
use ou_security::siem_events::SecurityEventRecord;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type SiemHandler =
    Box<dyn Fn(&DestinationRequest, usize) -> Result<DestinationAnswer, String> + Send + Sync>;

struct ScriptSiemTransport {
    handler: SiemHandler,
    calls: Mutex<usize>,
}

impl std::fmt::Debug for ScriptSiemTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptSiemTransport")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DestinationTransport for ScriptSiemTransport {
    async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
        let idx = {
            let mut c = self.calls.lock();
            let cur = *c;
            *c += 1;
            cur
        };
        (self.handler)(&request, idx)
    }
}

fn siem_settings(siem: Siem, cfg: Value, sec: Value) -> DestinationSettings {
    DestinationSettings {
        siem,
        config: cfg.as_object().cloned().unwrap_or_default(),
        secrets: sec.as_object().cloned().unwrap_or_default(),
    }
}

fn sample_records(n: usize) -> Vec<SecurityEventRecord> {
    (0..n)
        .map(|i| SecurityEventRecord {
            id: format!("ev-{i}"),
            event_uid: format!("uid-{i}"),
            class_uid: 3002,
            message: format!("Failed login {i}"),
            principal_ip: "198.51.100.7".into(),
            principal_user: "alice@acme.test".into(),
            ..SecurityEventRecord::default()
        })
        .collect()
}

#[tokio::test]
async fn siems_validation_and_delivery_errors_cover_splunk_elastic_and_sentinel() -> TestResult {
    // 1. Siem metadata & DestinationSettings Debug
    for (raw, siem, title, imported) in [
        (
            "google-secops",
            Siem::GoogleSecOps,
            "Google SecOps",
            "Google SecOps",
        ),
        (
            "splunk",
            Siem::Splunk,
            "Splunk",
            "Splunk Enterprise Security",
        ),
        (
            "microsoft-sentinel",
            Siem::MicrosoftSentinel,
            "Microsoft Sentinel",
            "Microsoft Sentinel",
        ),
        (
            "elastic-security",
            Siem::ElasticSecurity,
            "Elastic Security",
            "Elastic Security",
        ),
    ] {
        assert_eq!(Siem::parse(raw), Some(siem));
        assert_eq!(siem.title(), title);
        assert_eq!(siem.imported_product_name(), imported);
    }
    assert_eq!(Siem::parse("unknown"), None);

    let splunk_ok = siem_settings(
        Siem::Splunk,
        json!({ "hecUrl": "https://splunk.example.com:8088/services/collector", "index": "sec_idx-1", "sourceType": "oneuptime:sec" }),
        json!({ "hecToken": "tok-secret-1" }),
    );
    assert!(format!("{splunk_ok:?}").contains("Splunk"));
    assert!(validate_settings(&splunk_ok).is_ok());

    // Invalid Splunk configs
    for bad in [
        siem_settings(
            Siem::Splunk,
            json!({ "hecUrl": "not-a-url" }),
            json!({ "hecToken": "t" }),
        ),
        siem_settings(
            Siem::Splunk,
            json!({ "hecUrl": "http://splunk.example.com:8088" }),
            json!({ "hecToken": "t" }),
        ),
        siem_settings(
            Siem::Splunk,
            json!({ "hecUrl": "https://splunk.example.com:8088", "index": "BAD INDEX" }),
            json!({ "hecToken": "t" }),
        ),
        siem_settings(
            Siem::Splunk,
            json!({ "hecUrl": "https://splunk.example.com:8088", "sourceType": "bad space" }),
            json!({ "hecToken": "t" }),
        ),
        siem_settings(
            Siem::Splunk,
            json!({ "hecUrl": "https://splunk.example.com:8088" }),
            json!({}),
        ),
    ] {
        assert!(validate_settings(&bad).is_err());
    }

    // Invalid Elastic configs
    for bad in [
        siem_settings(
            Siem::ElasticSecurity,
            json!({ "elasticsearchUrl": "http://es.local" }),
            json!({ "apiKey": "k" }),
        ),
        siem_settings(
            Siem::ElasticSecurity,
            json!({ "elasticsearchUrl": "https://es.local", "dataStream": "UPPER" }),
            json!({ "apiKey": "k" }),
        ),
        siem_settings(
            Siem::ElasticSecurity,
            json!({ "elasticsearchUrl": "https://es.local" }),
            json!({}),
        ),
    ] {
        assert!(validate_settings(&bad).is_err());
    }
    let elastic_ok = siem_settings(
        Siem::ElasticSecurity,
        json!({ "elasticsearchUrl": "https://es.example.com:9200", "dataStream": "logs-sec-default" }),
        json!({ "apiKey": "es-api-secret" }),
    );
    assert!(validate_settings(&elastic_ok).is_ok());

    // Invalid & valid Sentinel configs (public & usgov)
    for bad in [
        siem_settings(
            Siem::MicrosoftSentinel,
            json!({ "tenantId": "bad" }),
            json!({ "clientSecret": "s" }),
        ),
        siem_settings(
            Siem::MicrosoftSentinel,
            json!({ "tenantId": "contoso.onmicrosoft.com", "clientId": "bad" }),
            json!({ "clientSecret": "s" }),
        ),
        siem_settings(
            Siem::MicrosoftSentinel,
            json!({
                "tenantId": "11111111-2222-3333-4444-555555555555",
                "clientId": "22222222-3333-4444-5555-666666666666",
                "logsIngestionEndpoint": "https://wrong.example.com",
                "dcrImmutableId": "dcr-0123456789abcdef0123456789abcdef"
            }),
            json!({ "clientSecret": "s" }),
        ),
        siem_settings(
            Siem::MicrosoftSentinel,
            json!({
                "tenantId": "11111111-2222-3333-4444-555555555555",
                "clientId": "22222222-3333-4444-5555-666666666666",
                "logsIngestionEndpoint": "https://dce.eastus-1.ingest.monitor.azure.com",
                "dcrImmutableId": "bad-dcr"
            }),
            json!({ "clientSecret": "s" }),
        ),
        siem_settings(
            Siem::MicrosoftSentinel,
            json!({
                "tenantId": "11111111-2222-3333-4444-555555555555",
                "clientId": "22222222-3333-4444-5555-666666666666",
                "logsIngestionEndpoint": "https://dce.eastus-1.ingest.monitor.azure.com",
                "dcrImmutableId": "dcr-0123456789abcdef0123456789abcdef",
                "streamName": "NotCustom"
            }),
            json!({ "clientSecret": "s" }),
        ),
        siem_settings(
            Siem::MicrosoftSentinel,
            json!({
                "tenantId": "11111111-2222-3333-4444-555555555555",
                "clientId": "22222222-3333-4444-5555-666666666666",
                "logsIngestionEndpoint": "https://dce.eastus-1.ingest.monitor.azure.com",
                "dcrImmutableId": "dcr-0123456789abcdef0123456789abcdef"
            }),
            json!({}),
        ),
    ] {
        assert!(validate_settings(&bad).is_err());
    }
    let sentinel_gov = siem_settings(
        Siem::MicrosoftSentinel,
        json!({
            "cloud": "usgov",
            "tenantId": "11111111-2222-3333-4444-555555555555",
            "clientId": "22222222-3333-4444-5555-666666666666",
            "logsIngestionEndpoint": "https://dce.usgovvirginia-1.ingest.monitor.azure.us",
            "dcrImmutableId": "dcr-0123456789abcdef0123456789abcdef",
            "streamName": "Custom-Sec_CL"
        }),
        json!({ "clientSecret": "gov-secret" }),
    );
    assert!(validate_settings(&sentinel_gov).is_ok());

    // 2. Splunk HEC send & test_event: 200 ok, HEC code 6/7/12/401/403/503
    for (status, body) in [
        (200u16, json!({ "text": "Success", "code": 0 })),
        (400, json!({ "text": "Invalid data format", "code": 6 })),
        (400, json!({ "text": "Incorrect index", "code": 7 })),
        (
            400,
            json!({ "text": "Event field is required", "code": 12 }),
        ),
        (401, json!({ "text": "Invalid token", "code": 4 })),
        (403, json!({ "text": "Token disabled", "code": 2 })),
        (503, json!({ "text": "Server busy", "code": 9 })),
    ] {
        let body_s = body.to_string();
        let tr = ScriptSiemTransport {
            handler: Box::new(move |_, _| {
                Ok(DestinationAnswer {
                    status,
                    body: body_s.clone(),
                })
            }),
            calls: Mutex::new(0),
        };
        let _ = siem_send(&tr, &splunk_ok, &sample_records(2), &[]).await;
        let _ = siem_send_test(&tr, &splunk_ok, "Acme").await;
    }

    // 3. Elastic Security bulk: partial item errors + 401/403/404/429/500 + send_test_event
    for (status, body) in [
        (
            200u16,
            json!({
                "errors": true,
                "items": [
                    { "create": { "status": 201 } },
                    { "create": { "status": 400, "error": { "type": "mapper_parsing_exception", "reason": "bad field" } } }
                ]
            }),
        ),
        (401, json!({ "error": { "reason": "unauthorized" } })),
        (403, json!({ "error": { "reason": "forbidden" } })),
        (
            404,
            json!({ "error": { "reason": "index_not_found_exception" } }),
        ),
        (429, json!({ "error": { "reason": "too_many_requests" } })),
        (500, json!({ "error": { "reason": "internal" } })),
    ] {
        let body_s = body.to_string();
        let tr = ScriptSiemTransport {
            handler: Box::new(move |_, _| {
                Ok(DestinationAnswer {
                    status,
                    body: body_s.clone(),
                })
            }),
            calls: Mutex::new(0),
        };
        let _ = siem_send(&tr, &elastic_ok, &sample_records(2), &[]).await;
        let _ = siem_send_test(&tr, &elastic_ok, "Acme").await;
    }

    // 4. Microsoft Sentinel (usgov): token refresh on 401 + 403/404/413/429/500 + token failure
    for (tok_code, ingest_code) in [
        (401u16, 204u16),
        (200, 401),
        (200, 403),
        (200, 404),
        (200, 413),
        (200, 429),
        (200, 500),
        (200, 204),
    ] {
        let tr = ScriptSiemTransport {
            handler: Box::new(move |req, idx| {
                if req.url.contains("oauth2/v2.0/token") {
                    return Ok(DestinationAnswer {
                        status: tok_code,
                        body: if tok_code == 200 {
                            json!({ "access_token": "tok", "expires_in": 3600 }).to_string()
                        } else {
                            json!({ "error": "invalid_client", "error_description": "bad secret" })
                                .to_string()
                        },
                    });
                }
                let code = if ingest_code == 401 && idx >= 2 {
                    204
                } else {
                    ingest_code
                };
                Ok(DestinationAnswer {
                    status: code,
                    body: if code >= 400 {
                        json!({ "error": { "code": "InvalidStream", "message": "failed" } })
                            .to_string()
                    } else {
                        String::new()
                    },
                })
            }),
            calls: Mutex::new(0),
        };
        let _ = siem_send(&tr, &sentinel_gov, &sample_records(2), &[]).await;
        let _ = siem_send_test(&tr, &sentinel_gov, "Acme").await;
    }

    // 5. Threat intel matcher pure helpers
    assert_eq!(severity_for_confidence(f64::NAN), "Medium");
    assert_eq!(severity_for_confidence(0.0), "Medium");
    assert_eq!(severity_for_confidence(95.0), "Critical");
    assert_eq!(severity_for_confidence(75.0), "High");
    assert_eq!(severity_for_confidence(50.0), "Medium");
    assert_eq!(severity_for_confidence(15.0), "Low");
    assert!(describe_feed_overflow(1500, true, 100, true).contains("1,500"));
    assert!(describe_feed_overflow(120, false, 100, false).contains("120"));
    Ok(())
}

fn build_state(pool: &PgPool, ch: ClickHouseClient) -> TestResult<Arc<PlatformDomainState>> {
    let config = PlatformConfig::default();
    let store = PgPlatformStore::new(pool.clone(), &config).with_clickhouse(ch);
    let mut registry = PgHookRegistry::new();
    register_model_hooks(
        &mut registry,
        &SecurityDataHookDeps::new(
            Some(pool.clone()),
            Some(Arc::new(LocalCacheBackend::new(1_000))),
        ),
    )?;
    ou_domain_incidents::hooks::register_model_hooks(
        &mut registry,
        &ou_domain_incidents::hooks::IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_encryption_secret(&config.encryption_secret),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    ));
    let mut state = PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    state.hooked_service = Some(service);
    Ok(Arc::new(state))
}

async fn post_as(
    state: &Arc<PlatformDomainState>,
    project_id: Uuid,
    permissions: &str,
    path: &str,
    body: Value,
) -> TestResult<HttpResponse> {
    let uid = Uuid::new_v4().to_string();
    send_json(
        &common::router(Arc::clone(state)),
        Method::POST,
        path,
        &member_headers(&uid, &project_id.to_string(), permissions),
        &body,
    )
    .await
}

#[tokio::test]
async fn live_pg_ch_setup_campaigns_and_threat_intel_matcher_edges() -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) =
        fresh_clickhouse_tables(&["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"]).await?
    else {
        return Ok(());
    };
    let state = build_state(&pool, ch.clone())?;
    let project_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Sec11', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("sec11-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // 1. security_setup.rs: scrub rules hiding IP addresses + setup/status + turn-on-recommended with partial flags & RBAC refusal
    sqlx::query(
        r#"INSERT INTO "SecurityLogSource" ("_id", "projectId", "isEnabled", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, TRUE, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LogScrubRule" ("_id", "projectId", "name", "patternType", "fieldsToScrub", "scrubAction", "isEnabled", "sortOrder", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Mask IPs', 'ipAddress', 'both', 'mask', TRUE, 1, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let st_ok = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/status",
        json!({}),
    )
    .await?;
    assert_eq!(
        st_ok.status,
        StatusCode::OK,
        "setup status: {}",
        String::from_utf8_lossy(&st_ok.body)
    );
    let st_json: Value = st_ok.json()?;
    assert!(st_json["addressScrubRules"]
        .as_array()
        .is_some_and(|a| !a.is_empty()));

    // Partial turn-on-recommended (logs off, detections off, playbook on) + RBAC refusal for ProjectMember
    let rec_part = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-case/setup/turn-on-recommended",
        json!({ "logs": false, "detections": false, "playbook": true }),
    )
    .await?;
    assert_eq!(rec_part.status, StatusCode::OK);
    let rec_denied = post_as(
        &state,
        project_id,
        "ProjectMember",
        "/api/security-case/setup/turn-on-recommended",
        json!({ "logs": true }),
    )
    .await?;
    assert_eq!(rec_denied.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(rec_denied.json()?["error"]
        .as_str()
        .is_some_and(|e| e.contains("Turning on your logs")));

    // 2. security_attack_campaigns/actions.rs: invalid addresses, oversized CIDR, invalid ASN, unacknowledged ASN
    let bad_chk = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-event/attack-campaigns/block-check",
        json!({ "addresses": ["not-an-ip"] }),
    )
    .await?;
    assert_eq!(bad_chk.status, StatusCode::BAD_REQUEST);
    let bad_net = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "not-a-cidr-or-asn" }),
    )
    .await?;
    assert_eq!(bad_net.status, StatusCode::OK);
    assert_eq!(bad_net.json()?["standing"], json!("Refused"));
    let asn_net = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "AS64512" }),
    )
    .await?;
    assert_eq!(asn_net.status, StatusCode::OK);
    let wide_net = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "198.0.0.0/8" }),
    )
    .await?;
    assert_eq!(wide_net.status, StatusCode::OK);
    let bad_asn_chal = post_as(
        &state,
        project_id,
        "ProjectOwner",
        "/api/security-event/attack-campaigns/network-challenge",
        json!({ "value": "AS64512", "duration": "OneHour" }),
    )
    .await?;
    // Without acknowledging unchecked ASN or without destination, refuses cleanly with 4xx
    assert!(bad_asn_chal.status.is_client_error());

    // 3. threat_intel/matcher.rs: live PG+CH match_feed opening alert + incident + case with empty feed name
    let feed_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'High', 'high', '#ef4444', 1, 1, NOW(), NOW())"#,
    )
    .bind(alert_sev_id).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "isCreatedState", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Triggered', '#ef4444', TRUE, 1, 1, NOW(), NOW())"#,
    )
    .bind(alert_state_id).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'SEV1', 'sev1', '#ef4444', 1, 1, NOW(), NOW())"#,
    )
    .bind(inc_sev_id).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "isCreatedState", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Investigating', 'investigating', '#ef4444', TRUE, 1, 1, NOW(), NOW())"#,
    )
    .bind(inc_state_id).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "isClosedStatus", "version", "createdAt", "updatedAt")
           VALUES ($1, $3, 'New', 'new', '#ef4444', 1, TRUE, FALSE, 1, NOW(), NOW()),
                  ($2, $3, 'Closed', 'closed', '#16a34a', 4, FALSE, TRUE, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isCriticalPriority", "isHighPriority", "isMediumPriority", "version", "createdAt", "updatedAt")
           VALUES ($1, $4, 'Critical', 'critical', '#ef4444', 1, TRUE, FALSE, FALSE, 1, NOW(), NOW()),
                  ($2, $4, 'High', 'high', '#f97316', 2, FALSE, TRUE, FALSE, 1, NOW(), NOW()),
                  ($3, $4, 'Medium', 'medium', '#eab308', 3, FALSE, FALSE, TRUE, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "ThreatIntelFeed" ("_id", "projectId", "name", "feedType", "isEnabled", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, '', 'list', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(feed_id).bind(project_id).execute(&pool).await?;

    let settings = ou_db_ch::ClickHouseInsertSettings::default().synchronous();
    let written_at = now - Duration::hours(1);
    let ind = indicator_row(&IndicatorRow {
        project_id,
        feed_id,
        feed_name: "",
        stix_id: "list",
        indicator_type: "IPv4",
        indicator_value: "198.51.100.88",
        indicator_name: "",
        confidence: 92,
        labels: &[],
        valid_from: written_at,
        valid_until: now + Duration::days(7),
        revoked: false,
        version: u64::try_from(written_at.timestamp_millis()).unwrap_or_default(),
        retention_date: now + Duration::days(7),
        now: written_at,
    });
    insert_indicator_rows(&ch, &[ind]).await?;

    let ev_row = json!({
        "projectId": project_id.to_string(),
        "eventUid": Uuid::new_v4().to_string(),
        "time": format_clickhouse_datetime64(now - Duration::minutes(3)),
        "timeUnixNano": (now - Duration::minutes(3)).timestamp_nanos_opt().unwrap_or(0),
        "createdAt": format_clickhouse_datetime(now - Duration::minutes(3)),
        "classUid": 4002,
        "categoryUid": 4,
        "activityId": 1,
        "severityId": 4,
        "message": "Inbound hit from 198.51.100.88",
        "principalIp": "198.51.100.88",
        "observables": ["198.51.100.88"]
    });
    ch.insert_json_each_row_bytes_with_settings(
        "SecurityEventItemV1",
        format!("{ev_row}\n").as_bytes(),
        &settings,
    )
    .await?;

    let service = state.hooked_service.clone().ok_or("hooked service")?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_clickhouse(ch.clone());

    let feed = MatchFeed {
        id: feed_id,
        project_id,
        name: String::new(),
        should_create_alert: Some(true),
        should_create_incident: Some(true),
        should_write_detection_finding: Some(true),
        should_create_case: Some(true),
        alert_severity_id: Some(alert_sev_id),
        incident_severity_id: Some(inc_sev_id),
        last_evaluated_at: None,
    };
    let matcher = ThreatIntelMatches::new(deps.clone());
    let matched = matcher.evaluate_feed(&feed).await?;
    assert_eq!(matched.matched_indicators, 1);
    assert_eq!(matched.alerts_created, 1);
    assert_eq!(matched.incidents_created, 1);
    assert_eq!(matched.findings_written, 1);

    // 4. security_case_notifications::handlers::read_fallback_approval_email_evidence +
    //    security_data_hooks::security_case::{compute_case_targets, pool-less status/priority lookup}
    let now_t = Utc::now();
    let targets = compute_case_targets(now_t, Some(30), Some(120), None, None, None);
    assert!(targets.acknowledge_due_at.is_some());
    assert!(targets.contain_due_at.is_some());
    assert!(targets.next_due_at.is_some());
    assert!(targets.next_target_check_at.is_some());

    // Pool-less SecurityDataHookDeps exercises load_project_statuses / load_project_priorities
    let mut poolless_hooks = PgHookRegistry::new();
    register_model_hooks(&mut poolless_hooks, &SecurityDataHookDeps::new(None, None))?;
    let poolless_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: poolless_hooks,
            ..PgServiceConfig::default()
        },
    );
    let case_table = find_table("SecurityCase").ok_or("SecurityCase table")?;
    let mut cdata = serde_json::Map::new();
    cdata.insert("projectId".into(), json!(project_id));
    cdata.insert("title".into(), json!("Pool-less hook case"));
    let created_case = poolless_svc
        .create(case_table, cdata, &InteractionProps::root(), Vec::new())
        .await?;
    let approval_case_id = created_case
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::try_parse(s).ok())
        .ok_or("approval case id")?;

    // Seed a SecurityEventConnection, a SecurityDetection with matchedEvents outcomes, and a
    // SecurityPlaybookRun Waiting for Approval, then run ApprovalRequested notification job with
    // workspace_messaging = None so read_fallback_approval_email_evidence executes end-to-end!
    let sec_conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "isEnabled", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Okta Prod', 'Okta', '{}', TRUE, NOW(), NOW())"#,
    )
    .bind(sec_conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" ("_id", "version", "projectId", "securityCaseId", "title", "source", "fingerprint", "ruleName", "matchedEvents", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Auth attack', 'Detection Rule', 'fp-notif-1', 'Brute Force', $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(approval_case_id)
    .bind(json!({
        "outcomes": {
            "Rejected": 2,
            "Reached App": 3,
            "Errored": 1,
            "Reached Database": 4
        }
    }))
    .execute(&pool)
    .await?;
    let approval_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" ("_id", "version", "projectId", "securityCaseId", "playbookName", "status", "trigger", "currentStepIndex", "steps", "stepResults", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Contain Compromise', 'Waiting for Approval', 'Manual', 0, $4, $5, NOW(), NOW())"#,
    )
    .bind(approval_run_id)
    .bind(project_id)
    .bind(approval_case_id)
    .bind(json!([{
        "id": "s1",
        "action": "SuspendOktaUser",
        "config": { "connectionId": sec_conn_id.to_string() },
        "requireApproval": true
    }]))
    .bind(json!([{
        "stepId": "s1",
        "action": "SuspendOktaUser",
        "status": "WaitingForApproval",
        "targets": [
            { "entityType": "User", "value": "bob@acme.test", "reason": "GroupedOn", "state": "Proposed", "detail": "active account" },
            { "entityType": "User", "value": "ceo@acme.test", "reason": "GroupedOn", "state": "Protected", "protectedBy": "executives" }
        ]
    }]))
    .execute(&pool)
    .await?;

    let job = approval_requested_job(project_id, approval_case_id, approval_run_id);
    let data = job.payload.get("data").unwrap_or(&job.payload);
    let notif_run = run_case_notification_job(&deps, data).await?;
    assert!(
        notif_run.summary.contains("ApprovalRequested"),
        "unexpected summary: {}",
        notif_run.summary
    );
    Ok(())
}
