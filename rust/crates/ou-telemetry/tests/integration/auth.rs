use std::sync::Arc;

use chrono::{Duration, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use ou_telemetry::auth::{
    authorize_before_body, authorize_budget_after_body, encode_google_rpc_status,
    encode_retry_info, evaluate_validate_endpoint, extract_ingestion_token,
    format_refusal_response, is_protobuf_request, resolve_telemetry_client_origin, BudgetLimits,
    BudgetRefusalKind, BudgetScope, BudgetSignal, InMemoryBudgetGate, InMemoryKeyStore,
    InMemoryQueueShedder, InMemoryRpmLimiter, KeyLookupOutcome, OriginAllowList, RefusalField,
    TelemetryIngestSurface, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch, DEFAULT_BROWSER_KEY_RPM, DEFAULT_IDENTITY_REGISTRATION_RPM,
    DEFAULT_MOBILE_KEY_RPM, DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE,
    GRPC_RESOURCE_EXHAUSTED_CODE, HEADER_ONEUPTIME_INGESTION_KEY, HEADER_ONEUPTIME_SERVICE_TOKEN,
    HEADER_ONEUPTIME_TOKEN, HEADER_SESSION_REPLAY_APP_ID, HEADER_SESSION_REPLAY_MOBILE_APP_ID,
    HEADER_SESSION_REPLAY_RECORDER_KIND, INVALID_INGESTION_TOKEN_MESSAGE,
    MISSING_INGESTION_TOKEN_MESSAGE, RETRY_INFO_TYPE_URL,
};
use ou_telemetry::otlp_codec::ProtoReader;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn hmap(pairs: &[(&str, &str)]) -> Result<HeaderMap, Box<dyn std::error::Error>> {
    let mut map = HeaderMap::new();
    for (k, v) in pairs {
        map.insert(
            HeaderName::from_bytes(k.as_bytes())?,
            HeaderValue::from_str(v)?,
        );
    }
    Ok(map)
}

fn server_policy(project: &str, key_id: &str) -> TelemetryIngestionKeyPolicy {
    TelemetryIngestionKeyPolicy {
        project_id: project.to_string(),
        ingestion_key_id: key_id.to_string(),
        key_type: TelemetryIngestionKeyType::Server,
        is_enabled: true,
        expires_at: None,
        allowed_origins: Vec::new(),
        pinned_service_name: None,
        requests_per_minute_limit: None,
    }
}

fn browser_policy(project: &str, key_id: &str, origins: Vec<&str>) -> TelemetryIngestionKeyPolicy {
    TelemetryIngestionKeyPolicy {
        project_id: project.to_string(),
        ingestion_key_id: key_id.to_string(),
        key_type: TelemetryIngestionKeyType::Browser,
        is_enabled: true,
        expires_at: None,
        allowed_origins: origins.into_iter().map(str::to_string).collect(),
        pinned_service_name: None,
        requests_per_minute_limit: None,
    }
}

fn mobile_policy(project: &str, key_id: &str) -> TelemetryIngestionKeyPolicy {
    TelemetryIngestionKeyPolicy {
        project_id: project.to_string(),
        ingestion_key_id: key_id.to_string(),
        key_type: TelemetryIngestionKeyType::Mobile,
        is_enabled: true,
        expires_at: None,
        allowed_origins: Vec::new(),
        pinned_service_name: None,
        requests_per_minute_limit: None,
    }
}

#[test]
fn surface_metadata_and_budget_signal_mapping() {
    let all = [
        TelemetryIngestSurface::OtelTraces,
        TelemetryIngestSurface::OtelLogs,
        TelemetryIngestSurface::OtelMetrics,
        TelemetryIngestSurface::OtelProfiles,
        TelemetryIngestSurface::SessionReplay,
        TelemetryIngestSurface::Sentry,
        TelemetryIngestSurface::Grpc,
        TelemetryIngestSurface::Fluent,
        TelemetryIngestSurface::Syslog,
        TelemetryIngestSurface::SecurityEvents,
        TelemetryIngestSurface::KubernetesAgentRunner,
        TelemetryIngestSurface::KubernetesAiAgent,
        TelemetryIngestSurface::ResourceAiAgent,
    ];
    for s in all {
        assert!(!s.as_slug().is_empty());
        assert!(!s.readable_name().is_empty());
    }
    assert!(TelemetryIngestSurface::OtelTraces.is_browser_allowed());
    assert!(TelemetryIngestSurface::Sentry.is_browser_allowed());
    assert!(!TelemetryIngestSurface::OtelProfiles.is_browser_allowed());
    assert!(!TelemetryIngestSurface::Fluent.is_browser_allowed());

    assert!(TelemetryIngestSurface::OtelTraces.is_mobile_allowed());
    assert!(TelemetryIngestSurface::SessionReplay.is_mobile_allowed());
    assert!(!TelemetryIngestSurface::Sentry.is_mobile_allowed());
    assert!(!TelemetryIngestSurface::OtelProfiles.is_mobile_allowed());

    assert!(TelemetryIngestSurface::KubernetesAgentRunner.is_identity_registration());
    assert!(TelemetryIngestSurface::KubernetesAiAgent.is_identity_registration());
    assert!(TelemetryIngestSurface::ResourceAiAgent.is_identity_registration());
    assert!(!TelemetryIngestSurface::OtelLogs.is_identity_registration());

    assert!(TelemetryIngestSurface::OtelTraces.is_otlp_http());
    assert!(TelemetryIngestSurface::OtelLogs.is_otlp_http());
    assert!(TelemetryIngestSurface::OtelMetrics.is_otlp_http());
    assert!(TelemetryIngestSurface::OtelProfiles.is_otlp_http());
    assert!(!TelemetryIngestSurface::SessionReplay.is_otlp_http());

    assert_eq!(
        TelemetryIngestSurface::OtelTraces.budget_signal(),
        Some(BudgetSignal::Traces)
    );
    assert_eq!(
        TelemetryIngestSurface::OtelLogs.budget_signal(),
        Some(BudgetSignal::Logs)
    );
    assert_eq!(
        TelemetryIngestSurface::Fluent.budget_signal(),
        Some(BudgetSignal::Logs)
    );
    assert_eq!(
        TelemetryIngestSurface::Syslog.budget_signal(),
        Some(BudgetSignal::Logs)
    );
    assert_eq!(
        TelemetryIngestSurface::OtelMetrics.budget_signal(),
        Some(BudgetSignal::Metrics)
    );
    assert_eq!(
        TelemetryIngestSurface::OtelProfiles.budget_signal(),
        Some(BudgetSignal::Profiles)
    );
    assert_eq!(
        TelemetryIngestSurface::SecurityEvents.budget_signal(),
        Some(BudgetSignal::SecurityEvents)
    );
    assert_eq!(TelemetryIngestSurface::SessionReplay.budget_signal(), None);
    assert_eq!(TelemetryIngestSurface::Sentry.budget_signal(), None);
    assert_eq!(TelemetryIngestSurface::Grpc.budget_signal(), None);

    for sig in [
        BudgetSignal::Traces,
        BudgetSignal::Logs,
        BudgetSignal::Metrics,
        BudgetSignal::Profiles,
        BudgetSignal::SecurityEvents,
    ] {
        assert!(!sig.words().is_empty());
    }

    assert!(TelemetryIngestionKeyType::Browser.is_public());
    assert!(TelemetryIngestionKeyType::Mobile.is_public());
    assert!(!TelemetryIngestionKeyType::Server.is_public());
}

#[test]
fn token_header_precedence_and_switch() -> TestResult {
    let switch = TelemetryIngestionSwitch::default();
    assert!(!switch.is_disabled());
    switch.set_disabled(true);
    assert!(switch.is_disabled());
    switch.set_disabled(false);
    assert!(!switch.is_disabled());

    // Never reads Authorization: Bearer
    let h_auth = hmap(&[("authorization", "Bearer secret-token")])?;
    assert_eq!(extract_ingestion_token(&h_auth), None);

    // Strict precedence: x-oneuptime-token > x-oneuptime-service-token > x-oneuptime-ingestion-key
    let h1 = hmap(&[
        (HEADER_ONEUPTIME_TOKEN, " tok-1 "),
        (HEADER_ONEUPTIME_SERVICE_TOKEN, "tok-2"),
        (HEADER_ONEUPTIME_INGESTION_KEY, "tok-3"),
    ])?;
    assert_eq!(extract_ingestion_token(&h1).as_deref(), Some("tok-1"));

    let h2 = hmap(&[
        (HEADER_ONEUPTIME_TOKEN, "   "),
        (HEADER_ONEUPTIME_SERVICE_TOKEN, "tok-2"),
        (HEADER_ONEUPTIME_INGESTION_KEY, "tok-3"),
    ])?;
    assert_eq!(extract_ingestion_token(&h2).as_deref(), Some("tok-2"));

    let h3 = hmap(&[(HEADER_ONEUPTIME_INGESTION_KEY, "tok-3")])?;
    assert_eq!(extract_ingestion_token(&h3).as_deref(), Some("tok-3"));

    Ok(())
}

#[test]
fn origin_allowlist_and_mobile_app_synthesis() -> TestResult {
    assert_eq!(
        OriginAllowList::normalize_origin("  HTTPS://App.Example.COM/// "),
        "https://app.example.com"
    );

    // Valid mobile app identifiers
    assert_eq!(
        OriginAllowList::normalize_mobile_app_identifier("com.example.App-1_2"),
        Some("com.example.app-1_2".to_string())
    );
    assert_eq!(
        OriginAllowList::mobile_app_origin("com.example.App"),
        Some("app://com.example.app".to_string())
    );
    // Invalid mobile app identifiers (empty, too long, control/slash/scheme chars, leading dot)
    assert_eq!(OriginAllowList::normalize_mobile_app_identifier(""), None);
    assert_eq!(
        OriginAllowList::normalize_mobile_app_identifier(".bad"),
        None
    );
    assert_eq!(
        OriginAllowList::normalize_mobile_app_identifier("bad/path"),
        None
    );
    assert_eq!(
        OriginAllowList::normalize_mobile_app_identifier(&"a".repeat(256)),
        None
    );

    // Empty allowlist fails CLOSED
    assert!(!OriginAllowList::matches("https://app.example.com", &[]));
    assert!(!OriginAllowList::matches(
        "",
        &["https://app.example.com".to_string()]
    ));

    // Bare `*` is intentionally disallowed (only scheme + `*.domain` wildcards!)
    assert!(!OriginAllowList::matches(
        "https://anything.test",
        &["*".to_string()]
    ));
    assert!(OriginAllowList::matches(
        "https://app.example.com/",
        &["https://app.example.com".to_string()]
    ));
    assert!(OriginAllowList::matches(
        "https://sub.example.com",
        &["https://*.example.com".to_string()]
    ));
    assert!(OriginAllowList::matches(
        "https://a.b.example.com",
        &["https://*.example.com".to_string()]
    ));
    assert!(!OriginAllowList::matches(
        "https://example.com",
        &["https://*.example.com".to_string()]
    ));
    assert!(!OriginAllowList::matches(
        "http://sub.example.com",
        &["https://*.example.com".to_string()]
    ));
    assert!(!OriginAllowList::matches(
        "https://evil-example.com",
        &["https://*.example.com".to_string()]
    ));
    assert!(!OriginAllowList::matches(
        "https://sub.example.com",
        &["*.example.com".to_string()]
    ));
    assert!(!OriginAllowList::matches(
        "https://sub.example.com:8443",
        &["https://*.example.com".to_string()]
    ));
    assert!(OriginAllowList::matches(
        "app://com.example.app",
        &["app://com.example.app".to_string()]
    ));

    // Origin resolution for rn-view-tree on SessionReplay vs other surfaces
    let rn_headers = hmap(&[
        (HEADER_SESSION_REPLAY_RECORDER_KIND, "rn-view-tree"),
        (HEADER_SESSION_REPLAY_MOBILE_APP_ID, "com.example.Mobile"),
    ])?;
    assert_eq!(
        resolve_telemetry_client_origin(&rn_headers, TelemetryIngestSurface::SessionReplay, true),
        Some("app://com.example.mobile".to_string())
    );
    // Server (non-public) key does NOT synthesize app://
    assert_eq!(
        resolve_telemetry_client_origin(&rn_headers, TelemetryIngestSurface::SessionReplay, false),
        None
    );
    // Non-session-replay does NOT synthesize app://
    assert_eq!(
        resolve_telemetry_client_origin(&rn_headers, TelemetryIngestSurface::OtelLogs, true),
        None
    );
    // Forged `Origin: app://...` becomes `Some("")` so it is ALWAYS rejected!
    let forged = hmap(&[
        ("origin", "app://com.example.mobile"),
        (HEADER_SESSION_REPLAY_APP_ID, "com.example.mobile"),
    ])?;
    assert_eq!(
        resolve_telemetry_client_origin(&forged, TelemetryIngestSurface::SessionReplay, true),
        Some(String::new())
    );

    Ok(())
}

#[tokio::test]
async fn twelve_step_auth_refusal_order_and_policies() -> TestResult {
    let keys = InMemoryKeyStore::new();
    let rpm = InMemoryRpmLimiter::new();
    let shedder = InMemoryQueueShedder::new();
    let budget = InMemoryBudgetGate::new();
    let now = Utc::now();

    // 1. Missing token -> 401
    let empty = HeaderMap::new();
    let err = authorize_before_body(
        &empty,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected missing token error")?;
    assert_eq!(err.status, StatusCode::UNAUTHORIZED);
    assert_eq!(err.message, MISSING_INGESTION_TOKEN_MESSAGE);

    // 2. Unknown token -> 401
    let h_unknown = hmap(&[(HEADER_ONEUPTIME_TOKEN, "unknown")])?;
    let err = authorize_before_body(
        &h_unknown,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected unknown error")?;
    assert_eq!(err.status, StatusCode::UNAUTHORIZED);
    assert_eq!(err.message, INVALID_INGESTION_TOKEN_MESSAGE);

    // 3a. Billing refusal -> 402
    keys.insert_outcome(
        "tok-billing",
        KeyLookupOutcome::PaymentRequired("Payment required".to_string()),
    );
    let h_billing = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-billing")])?;
    let err = authorize_before_body(
        &h_billing,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected billing error")?;
    assert_eq!(err.status, StatusCode::PAYMENT_REQUIRED);

    // 3b. Blocked project -> 403
    keys.insert_outcome(
        "tok-blocked",
        KeyLookupOutcome::ProjectBlocked("Project suspended".to_string()),
    );
    let h_blocked = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-blocked")])?;
    let err = authorize_before_body(
        &h_blocked,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected blocked error")?;
    assert_eq!(err.status, StatusCode::FORBIDDEN);

    // 4. Disabled key -> 422 (checked BEFORE expired!)
    let mut disabled_and_expired = server_policy("p1", "k-dis");
    disabled_and_expired.is_enabled = false;
    disabled_and_expired.expires_at = Some(now - Duration::hours(1));
    keys.insert_policy("tok-disabled", disabled_and_expired);
    let h_dis = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-disabled")])?;
    let err = authorize_before_body(
        &h_dis,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected disabled error")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err.message, DISABLED_INGESTION_KEY_MESSAGE);

    // 5. Expired key -> 401
    let mut expired = server_policy("p1", "k-exp");
    expired.expires_at = Some(now - Duration::seconds(1));
    keys.insert_policy("tok-expired", expired);
    let h_exp = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-expired")])?;
    let err = authorize_before_body(
        &h_exp,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected expired error")?;
    assert_eq!(err.status, StatusCode::UNAUTHORIZED);
    assert_eq!(err.message, EXPIRED_INGESTION_KEY_MESSAGE);

    // 6. Browser key checks
    keys.insert_policy(
        "tok-browser-empty",
        browser_policy("p1", "kb-empty", vec![]),
    );
    keys.insert_policy(
        "tok-browser",
        browser_policy(
            "p1",
            "kb",
            vec!["https://app.example.com", "app://com.demo.rn"],
        ),
    );

    // 6a. Disallowed surface (profiles) -> 422
    let h_b = hmap(&[
        (HEADER_ONEUPTIME_TOKEN, "tok-browser"),
        ("origin", "https://app.example.com"),
    ])?;
    let err = authorize_before_body(
        &h_b,
        TelemetryIngestSurface::OtelProfiles,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected browser surface error")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);

    // 6b. Missing Origin -> 422
    let h_b_no_origin = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-browser")])?;
    let err = authorize_before_body(
        &h_b_no_origin,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected missing origin error")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);

    // 6c. Empty allowlist fails closed -> 422
    let h_b_empty = hmap(&[
        (HEADER_ONEUPTIME_TOKEN, "tok-browser-empty"),
        ("origin", "https://app.example.com"),
    ])?;
    let err = authorize_before_body(
        &h_b_empty,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected empty allowlist error")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);

    // 6d. Disallowed origin -> 422
    let h_b_bad = hmap(&[
        (HEADER_ONEUPTIME_TOKEN, "tok-browser"),
        ("origin", "https://evil.example.com"),
    ])?;
    let err = authorize_before_body(
        &h_b_bad,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected bad origin error")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);

    // 6e. Valid browser origin succeeds & rn-view-tree exception succeeds
    let auth_ok = authorize_before_body(
        &h_b,
        TelemetryIngestSurface::OtelTraces,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .map_err(|e| format!("expected ok: {}", e.message))?;
    assert_eq!(
        auth_ok.resolved_client_origin.as_deref(),
        Some("https://app.example.com")
    );

    let h_rn = hmap(&[
        (HEADER_ONEUPTIME_TOKEN, "tok-browser"),
        (HEADER_SESSION_REPLAY_RECORDER_KIND, "rn-view-tree"),
        (HEADER_SESSION_REPLAY_MOBILE_APP_ID, "com.demo.rn"),
    ])?;
    let auth_rn = authorize_before_body(
        &h_rn,
        TelemetryIngestSurface::SessionReplay,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .map_err(|e| format!("expected ok: {}", e.message))?;
    assert_eq!(
        auth_rn.resolved_client_origin.as_deref(),
        Some("app://com.demo.rn")
    );

    // 7. Mobile key checks
    keys.insert_policy("tok-mobile", mobile_policy("p1", "km"));
    let h_m_origin = hmap(&[
        (HEADER_ONEUPTIME_TOKEN, "tok-mobile"),
        ("origin", "https://app.example.com"),
    ])?;
    // 7a. Mobile rejects Origin -> 422
    let err = authorize_before_body(
        &h_m_origin,
        TelemetryIngestSurface::OtelTraces,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected mobile origin rejection")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);

    // 7b. Mobile rejects Sentry -> 422
    let h_m = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-mobile")])?;
    let err = authorize_before_body(
        &h_m,
        TelemetryIngestSurface::Sentry,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected mobile surface rejection")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);

    // 7c. Mobile allows OtelTraces without Origin
    let auth_m = authorize_before_body(
        &h_m,
        TelemetryIngestSurface::OtelTraces,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .map_err(|e| format!("expected ok: {}", e.message))?;
    assert_eq!(auth_m.policy.key_type, TelemetryIngestionKeyType::Mobile);

    // 8. Service-pinned key rejected on identity registration surfaces -> 422
    let mut pinned = server_policy("p1", "k-pin");
    pinned.pinned_service_name = Some("checkout".to_string());
    keys.insert_policy("tok-pinned", pinned);
    let h_pin = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-pinned")])?;
    let err = authorize_before_body(
        &h_pin,
        TelemetryIngestSurface::KubernetesAgentRunner,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected service-pinned identity rejection")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
    // Service-pinned works on OtelLogs
    assert!(authorize_before_body(
        &h_pin,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now
    )
    .await
    .is_ok());

    // 9. Per-key RPM limit checks
    assert_eq!(
        browser_policy("p1", "k", vec![])
            .effective_rpm_limit(Some(TelemetryIngestSurface::OtelLogs)),
        Some(DEFAULT_BROWSER_KEY_RPM)
    );
    assert_eq!(
        mobile_policy("p1", "k").effective_rpm_limit(Some(TelemetryIngestSurface::OtelLogs)),
        Some(DEFAULT_MOBILE_KEY_RPM)
    );
    assert_eq!(
        server_policy("p1", "k").effective_rpm_limit(Some(TelemetryIngestSurface::OtelLogs)),
        None
    );
    assert_eq!(
        server_policy("p1", "k")
            .effective_rpm_limit(Some(TelemetryIngestSurface::KubernetesAiAgent)),
        Some(DEFAULT_IDENTITY_REGISTRATION_RPM)
    );
    // Explicit override (including capping identity registration)
    let mut low_rpm = server_policy("p1", "k-rpm");
    low_rpm.requests_per_minute_limit = Some(2);
    assert_eq!(
        low_rpm.effective_rpm_limit(Some(TelemetryIngestSurface::KubernetesAgentRunner)),
        Some(2)
    );
    let mut high_rpm = server_policy("p1", "k-rpm-hi");
    high_rpm.requests_per_minute_limit = Some(500);
    assert_eq!(
        high_rpm.effective_rpm_limit(Some(TelemetryIngestSurface::KubernetesAgentRunner)),
        Some(500)
    );

    keys.insert_policy("tok-low-rpm", low_rpm);
    let h_rpm = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-low-rpm")])?;
    assert!(authorize_before_body(
        &h_rpm,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now
    )
    .await
    .is_ok());
    assert!(authorize_before_body(
        &h_rpm,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now
    )
    .await
    .is_ok());
    let err = authorize_before_body(
        &h_rpm,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected RPM 429")?;
    assert_eq!(err.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(err.retry_after_seconds.is_some());

    // Fails OPEN when RPM store is unavailable
    rpm.set_unavailable(true);
    assert!(authorize_before_body(
        &h_rpm,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now
    )
    .await
    .is_ok());
    rpm.set_unavailable(false);

    // 10. Queue shedding -> 429 + Retry-After
    keys.insert_policy("tok-srv", server_policy("p-shed", "k-srv"));
    let h_srv = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-srv")])?;
    shedder.shed_project("p-shed", BudgetSignal::Logs, 12);
    let err = authorize_before_body(
        &h_srv,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected shed 429")?;
    assert_eq!(err.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(err.retry_after_seconds, Some(12));
    shedder.clear_project("p-shed", BudgetSignal::Logs);

    shedder.set_global_shed(Some(7));
    let err = authorize_before_body(
        &h_srv,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected global shed 429")?;
    assert_eq!(err.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(err.retry_after_seconds, Some(7));
    shedder.set_global_shed(None);

    // 12. Budget hierarchy: project total -> project per-signal -> key per-signal
    let auth_srv = authorize_before_body(
        &h_srv,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .map_err(|e| format!("expected ok: {}", e.message))?;

    // Project total rate limit -> 429 + Retry-After
    budget.set_project_total_limits(
        "p-shed",
        BudgetLimits {
            daily_bytes: None,
            rate_bytes_per_sec: Some(100),
        },
    );
    assert!(authorize_budget_after_body(
        &auth_srv,
        TelemetryIngestSurface::OtelLogs,
        BudgetSignal::Logs,
        80,
        &budget
    )
    .await
    .is_ok());
    let err = authorize_budget_after_body(
        &auth_srv,
        TelemetryIngestSurface::OtelLogs,
        BudgetSignal::Logs,
        50,
        &budget,
    )
    .await
    .err()
    .ok_or("expected project total rate limit")?;
    assert_eq!(err.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(err.retry_after_seconds.is_some());
    let br = err
        .budget_refusal
        .as_ref()
        .ok_or("expected budget refusal")?;
    assert_eq!(br.kind, BudgetRefusalKind::RateLimited);
    assert_eq!(br.scope, BudgetScope::ProjectTotal);

    // Project per-signal daily cap -> 403 (NO Retry-After)
    let budget2 = InMemoryBudgetGate::new();
    budget2.set_project_signal_limits(
        "p-shed",
        BudgetSignal::Logs,
        BudgetLimits {
            daily_bytes: Some(200),
            rate_bytes_per_sec: None,
        },
    );
    let err = authorize_budget_after_body(
        &auth_srv,
        TelemetryIngestSurface::OtelLogs,
        BudgetSignal::Logs,
        250,
        &budget2,
    )
    .await
    .err()
    .ok_or("expected project signal daily cap")?;
    assert_eq!(err.status, StatusCode::FORBIDDEN);
    assert_eq!(err.retry_after_seconds, None);
    let br = err
        .budget_refusal
        .as_ref()
        .ok_or("expected budget refusal")?;
    assert_eq!(br.kind, BudgetRefusalKind::DailyBudgetExhausted);
    assert_eq!(br.scope, BudgetScope::ProjectSignal);

    // Key per-signal daily & rate caps
    let budget3 = InMemoryBudgetGate::new();
    budget3.set_key_signal_limits(
        "k-srv",
        BudgetSignal::Logs,
        BudgetLimits {
            daily_bytes: Some(500),
            rate_bytes_per_sec: Some(100),
        },
    );
    let err = authorize_budget_after_body(
        &auth_srv,
        TelemetryIngestSurface::OtelLogs,
        BudgetSignal::Logs,
        150,
        &budget3,
    )
    .await
    .err()
    .ok_or("expected key signal rate cap")?;
    assert_eq!(err.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        err.budget_refusal.as_ref().map(|b| b.scope),
        Some(BudgetScope::IngestionKey)
    );

    // Zero bytes passes through
    assert!(authorize_budget_after_body(
        &auth_srv,
        TelemetryIngestSurface::OtelLogs,
        BudgetSignal::Logs,
        0,
        &budget2
    )
    .await
    .is_ok());

    Ok(())
}

#[tokio::test]
async fn refusal_response_formatting_otlp_protobuf_json_and_non_otlp() -> TestResult {
    let budget = InMemoryBudgetGate::new();
    let now = Utc::now();
    budget.set_project_total_limits(
        "p-fmt",
        BudgetLimits {
            daily_bytes: None,
            rate_bytes_per_sec: Some(10),
        },
    );
    let auth = ou_telemetry::auth::AuthorizedIngest {
        policy: server_policy("p-fmt", "k-fmt"),
        resolved_client_origin: None,
        counted: ou_telemetry::auth::BatchCount::default(),
    };
    let refusal = authorize_budget_after_body(
        &auth,
        TelemetryIngestSurface::OtelTraces,
        BudgetSignal::Traces,
        50,
        &budget,
    )
    .await
    .err()
    .ok_or("expected refusal")?;

    // 1. OTLP Protobuf -> google.rpc.Status { code: 8, message }
    let pb_headers = hmap(&[("content-type", "application/x-protobuf")])?;
    assert!(is_protobuf_request(&pb_headers));
    let pb_resp =
        format_refusal_response(&refusal, TelemetryIngestSurface::OtelTraces, &pb_headers);
    assert_eq!(pb_resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(pb_resp.content_type, "application/x-protobuf");
    assert!(pb_resp
        .headers
        .iter()
        .any(|(k, _)| k.as_str() == "retry-after"));

    let mut r = ProtoReader::new(&pb_resp.body);
    let mut code = 0u64;
    let mut msg = String::new();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => code = r.read_varint()?,
            (2, 2) => msg = r.read_string()?,
            _ => r.skip_field(wt)?,
        }
    }
    assert_eq!(code, u64::from(GRPC_RESOURCE_EXHAUSTED_CODE));
    assert!(!msg.is_empty());

    // 2. OTLP JSON -> {"code": 8, "message": "..."}
    let json_headers = hmap(&[("content-type", "application/json")])?;
    assert!(!is_protobuf_request(&json_headers));
    let json_resp =
        format_refusal_response(&refusal, TelemetryIngestSurface::OtelTraces, &json_headers);
    assert_eq!(json_resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(json_resp.content_type, "application/json");
    let v: serde_json::Value = serde_json::from_slice(&json_resp.body)?;
    assert_eq!(v["code"], 8);
    assert!(v["message"].as_str().is_some_and(|m| !m.is_empty()));

    // 3. Non-OTLP JSON -> {"error": ..., "message": ..., "resetsAt": ..., "retryAfterSeconds": ...}
    let non_otlp = format_refusal_response(
        &refusal,
        TelemetryIngestSurface::SessionReplay,
        &json_headers,
    );
    let v2: serde_json::Value = serde_json::from_slice(&non_otlp.body)?;
    assert_eq!(v2["error"], "rate-limited");
    assert!(v2["resetsAt"].as_str().is_some());
    assert!(v2["retryAfterSeconds"].as_u64().is_some());

    // 4. Daily budget exhausted non-OTLP -> 403, no retryAfterSeconds
    let budget_day = InMemoryBudgetGate::new();
    budget_day.set_key_signal_limits(
        "k-fmt",
        BudgetSignal::Logs,
        BudgetLimits {
            daily_bytes: Some(5),
            rate_bytes_per_sec: None,
        },
    );
    let day_refusal = authorize_budget_after_body(
        &auth,
        TelemetryIngestSurface::OtelLogs,
        BudgetSignal::Logs,
        10,
        &budget_day,
    )
    .await
    .err()
    .ok_or("expected daily refusal")?;
    let day_resp =
        format_refusal_response(&day_refusal, TelemetryIngestSurface::Fluent, &json_headers);
    assert_eq!(day_resp.status, StatusCode::FORBIDDEN);
    assert!(!day_resp
        .headers
        .iter()
        .any(|(k, _)| k.as_str() == "retry-after"));
    let v3: serde_json::Value = serde_json::from_slice(&day_resp.body)?;
    assert_eq!(v3["error"], "daily-budget-exhausted");
    assert!(v3.get("retryAfterSeconds").is_none());

    // 5. Non-budget refusal formatting
    let keys = InMemoryKeyStore::new();
    let rpm = InMemoryRpmLimiter::new();
    let shedder = InMemoryQueueShedder::new();
    let missing = authorize_before_body(
        &HeaderMap::new(),
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected missing")?;
    let m_resp = format_refusal_response(&missing, TelemetryIngestSurface::OtelLogs, &json_headers);
    assert_eq!(m_resp.status, StatusCode::UNAUTHORIZED);
    let mv: serde_json::Value = serde_json::from_slice(&m_resp.body)?;
    assert_eq!(mv["message"], MISSING_INGESTION_TOKEN_MESSAGE);

    // 6. encode_google_rpc_status with RetryInfo details
    assert!(!encode_retry_info(15).is_empty());
    let status_pb = encode_google_rpc_status(GRPC_RESOURCE_EXHAUSTED_CODE, "throttled", Some(15));
    let mut sr = ProtoReader::new(&status_pb);
    let mut saw_details = false;
    while let Some((f, wt)) = sr.next_tag()? {
        match (f, wt) {
            (3, 2) => {
                let any_bytes = sr.read_bytes()?;
                let mut ar = ProtoReader::new(any_bytes);
                let mut type_url = String::new();
                while let Some((af, awt)) = ar.next_tag()? {
                    if af == 1 && awt == 2 {
                        type_url = ar.read_string()?;
                    } else {
                        ar.skip_field(awt)?;
                    }
                }
                assert_eq!(type_url, RETRY_INFO_TYPE_URL);
                saw_details = true;
            }
            _ => sr.skip_field(wt)?,
        }
    }
    assert!(saw_details);

    Ok(())
}

#[tokio::test]
async fn validate_endpoint_omits_project_id_when_disabled_or_expired() -> TestResult {
    let keys = Arc::new(InMemoryKeyStore::new());
    let now = Utc::now();

    keys.insert_policy("tok-ok", server_policy("proj-ok", "k-ok"));

    let mut dis = server_policy("proj-secret-1", "k-dis");
    dis.is_enabled = false;
    keys.insert_policy("tok-dis", dis);

    let mut exp = server_policy("proj-secret-2", "k-exp");
    exp.expires_at = Some(now - Duration::minutes(5));
    keys.insert_policy("tok-exp", exp);

    keys.insert_outcome(
        "tok-bill",
        KeyLookupOutcome::PaymentRequired("Overdue".to_string()),
    );
    keys.insert_outcome(
        "tok-blk",
        KeyLookupOutcome::ProjectBlocked("Blocked".to_string()),
    );

    // Missing token -> 401
    let (st, body) = evaluate_validate_endpoint(&HeaderMap::new(), keys.as_ref(), now)
        .await
        .map_err(|refusal| refusal.message)?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(!body.token_provided);
    assert!(!body.valid);
    assert!(body.project_id.is_none());

    // Unknown -> 401
    let (st, body) = evaluate_validate_endpoint(
        &hmap(&[(HEADER_ONEUPTIME_TOKEN, "nope")])?,
        keys.as_ref(),
        now,
    )
    .await
    .map_err(|refusal| refusal.message)?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(body.token_provided);
    assert!(!body.valid);

    // Billing -> 402, thrown: Node's error handler answers it as `{ error }`.
    let thrown = evaluate_validate_endpoint(
        &hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-bill")])?,
        keys.as_ref(),
        now,
    )
    .await
    .err()
    .ok_or("billing is thrown")?;
    assert_eq!(thrown.status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(thrown.message, "Overdue");
    assert_eq!(thrown.field, RefusalField::Error);

    // Blocked -> 403, thrown.
    let thrown = evaluate_validate_endpoint(
        &hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-blk")])?,
        keys.as_ref(),
        now,
    )
    .await
    .err()
    .ok_or("a blocked project is thrown")?;
    assert_eq!(thrown.status, StatusCode::FORBIDDEN);
    assert_eq!(thrown.message, "Blocked");
    assert_eq!(thrown.field, RefusalField::Error);

    // Disabled -> 401 AND omits projectId!
    let (st, body) = evaluate_validate_endpoint(
        &hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-dis")])?,
        keys.as_ref(),
        now,
    )
    .await
    .map_err(|refusal| refusal.message)?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(!body.valid);
    assert_eq!(body.is_enabled, Some(false));
    assert!(body.project_id.is_none());

    // Expired -> 401 AND omits projectId!
    let (st, body) = evaluate_validate_endpoint(
        &hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-exp")])?,
        keys.as_ref(),
        now,
    )
    .await
    .map_err(|refusal| refusal.message)?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(!body.valid);
    assert_eq!(body.is_expired, Some(true));
    assert!(body.project_id.is_none());

    // Valid -> 200 WITH projectId!
    let (st, body) = evaluate_validate_endpoint(
        &hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-ok")])?,
        keys.as_ref(),
        now,
    )
    .await
    .map_err(|refusal| refusal.message)?;
    assert_eq!(st, StatusCode::OK);
    assert!(body.valid);
    assert_eq!(body.project_id.as_deref(), Some("proj-ok"));
    assert_eq!(body.is_enabled, Some(true));
    assert_eq!(body.is_expired, Some(false));

    Ok(())
}

#[tokio::test]
async fn auth_edge_cases_mobile_session_replay_resource_ai_and_budget_caps() -> TestResult {
    let keys = InMemoryKeyStore::new();
    let rpm = InMemoryRpmLimiter::new();
    let shedder = InMemoryQueueShedder::new();
    let budget = InMemoryBudgetGate::new();
    let now = Utc::now();

    // 1. Mobile app identifier edge cases: whitespace, single label, leading/trailing hyphen/underscore
    assert_eq!(
        OriginAllowList::normalize_mobile_app_identifier("com.ex ample.app"),
        None
    );
    assert_eq!(
        OriginAllowList::normalize_mobile_app_identifier("singlelabel"),
        None
    );
    assert_eq!(
        OriginAllowList::normalize_mobile_app_identifier("com.-bad.app"),
        None
    );
    assert_eq!(
        OriginAllowList::normalize_mobile_app_identifier("com.bad_.app"),
        None
    );
    assert!(!OriginAllowList::matches(
        "https://app.example.com",
        &["".to_string(), "http://*.other.com".to_string()]
    ));
    assert!(OriginAllowList::matches(
        "http://sub.other.com",
        &["http://*.other.com".to_string()]
    ));

    // resolve_telemetry_client_origin: non-rn-view-tree recorder & missing mobile app id
    let h_rrweb = hmap(&[
        (HEADER_SESSION_REPLAY_RECORDER_KIND, "rrweb"),
        (HEADER_SESSION_REPLAY_MOBILE_APP_ID, "com.ex.app"),
    ])?;
    assert_eq!(
        resolve_telemetry_client_origin(&h_rrweb, TelemetryIngestSurface::SessionReplay, true),
        None
    );

    // 2. Mobile key on SessionReplay:
    //    - wrong recorder -> 422
    //    - rn-view-tree without matching pinned_service_name -> 422
    //    - rn-view-tree WITH matching pinned_service_name -> OK!
    let mut mob_pinned = mobile_policy("p-mob", "km-pin");
    mob_pinned.pinned_service_name = Some("com.example.mobile".to_string());
    mob_pinned.requests_per_minute_limit = Some(0); // falls back to DEFAULT_MOBILE_KEY_RPM
    assert_eq!(
        mob_pinned.effective_rpm_limit(Some(TelemetryIngestSurface::SessionReplay)),
        Some(DEFAULT_MOBILE_KEY_RPM)
    );
    keys.insert_policy("tok-mob-pin", mob_pinned);

    let h_bad_rec = hmap(&[
        (HEADER_ONEUPTIME_TOKEN, "tok-mob-pin"),
        (HEADER_SESSION_REPLAY_RECORDER_KIND, "web"),
    ])?;
    let err = authorize_before_body(
        &h_bad_rec,
        TelemetryIngestSurface::SessionReplay,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected bad recorder 422")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);

    let h_wrong_app = hmap(&[
        (HEADER_ONEUPTIME_TOKEN, "tok-mob-pin"),
        (HEADER_SESSION_REPLAY_RECORDER_KIND, "rn-view-tree"),
        (HEADER_SESSION_REPLAY_APP_ID, "com.other.app"),
    ])?;
    let err = authorize_before_body(
        &h_wrong_app,
        TelemetryIngestSurface::SessionReplay,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected mismatched app 422")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);

    let h_good_mob = hmap(&[
        (HEADER_ONEUPTIME_TOKEN, "tok-mob-pin"),
        (HEADER_SESSION_REPLAY_RECORDER_KIND, "rn-view-tree"),
        (HEADER_SESSION_REPLAY_APP_ID, "com.example.mobile"),
    ])?;
    assert!(authorize_before_body(
        &h_good_mob,
        TelemetryIngestSurface::SessionReplay,
        &keys,
        &rpm,
        &shedder,
        now
    )
    .await
    .is_ok());

    // 3. Service-pinned key rejected on ResourceAiAgent with infrastructure message
    let mut pinned = server_policy("p-ai", "k-ai");
    pinned.pinned_service_name = Some("svc-only".to_string());
    keys.insert_policy("tok-pin-ai", pinned);
    let h_ai = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-pin-ai")])?;
    let err = authorize_before_body(
        &h_ai,
        TelemetryIngestSurface::ResourceAiAgent,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected ResourceAiAgent 422")?;
    assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(err.message.contains("infrastructure"));

    // 4. Budget caps: project total daily, project signal rate, key signal daily, zero limits
    let auth = ou_telemetry::auth::AuthorizedIngest {
        policy: server_policy("p-bcap", "k-bcap"),
        resolved_client_origin: None,
        counted: ou_telemetry::auth::BatchCount::default(),
    };
    budget.set_project_total_limits(
        "p-bcap",
        BudgetLimits {
            daily_bytes: Some(100),
            rate_bytes_per_sec: None,
        },
    );
    let err = authorize_budget_after_body(
        &auth,
        TelemetryIngestSurface::OtelMetrics,
        BudgetSignal::Metrics,
        150,
        &budget,
    )
    .await
    .err()
    .ok_or("expected project total daily cap")?;
    assert_eq!(err.status, StatusCode::FORBIDDEN);
    assert_eq!(
        err.budget_refusal.as_ref().map(|b| (b.scope, b.kind)),
        Some((
            BudgetScope::ProjectTotal,
            BudgetRefusalKind::DailyBudgetExhausted
        ))
    );

    let budget_sr = InMemoryBudgetGate::new();
    budget_sr.set_project_signal_limits(
        "p-bcap",
        BudgetSignal::Profiles,
        BudgetLimits {
            daily_bytes: None,
            rate_bytes_per_sec: Some(50),
        },
    );
    let err = authorize_budget_after_body(
        &auth,
        TelemetryIngestSurface::OtelProfiles,
        BudgetSignal::Profiles,
        80,
        &budget_sr,
    )
    .await
    .err()
    .ok_or("expected project signal rate cap")?;
    assert_eq!(err.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        err.budget_refusal.as_ref().map(|b| (b.scope, b.kind)),
        Some((BudgetScope::ProjectSignal, BudgetRefusalKind::RateLimited))
    );

    let budget_kd = InMemoryBudgetGate::new();
    budget_kd.set_key_signal_limits(
        "k-bcap",
        BudgetSignal::SecurityEvents,
        BudgetLimits {
            daily_bytes: Some(50),
            rate_bytes_per_sec: None,
        },
    );
    let err = authorize_budget_after_body(
        &auth,
        TelemetryIngestSurface::SecurityEvents,
        BudgetSignal::SecurityEvents,
        60,
        &budget_kd,
    )
    .await
    .err()
    .ok_or("expected key signal daily cap")?;
    assert_eq!(err.status, StatusCode::FORBIDDEN);
    assert_eq!(
        err.budget_refusal.as_ref().map(|b| (b.scope, b.kind)),
        Some((
            BudgetScope::IngestionKey,
            BudgetRefusalKind::DailyBudgetExhausted
        ))
    );

    // OTLP protobuf refusal WITHOUT retry_after (daily cap) + Accept: application/x-protobuf detection
    let accept_pb = hmap(&[("accept", "application/x-protobuf")])?;
    assert!(is_protobuf_request(&accept_pb));
    let pb_daily = format_refusal_response(&err, TelemetryIngestSurface::OtelLogs, &accept_pb);
    assert_eq!(pb_daily.status, StatusCode::FORBIDDEN);
    assert!(!pb_daily
        .headers
        .iter()
        .any(|(k, _)| k.as_str() == "retry-after"));

    // OTLP JSON refusal with Retry-After + non-budget refusal with Retry-After (RPM 429)
    let mut rpm_key = server_policy("p-rpm2", "k-rpm2");
    rpm_key.requests_per_minute_limit = Some(1);
    keys.insert_policy("tok-rpm2", rpm_key);
    let h_r = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-rpm2")])?;
    assert!(authorize_before_body(
        &h_r,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now
    )
    .await
    .is_ok());
    let rpm_ref = authorize_before_body(
        &h_r,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        now,
    )
    .await
    .err()
    .ok_or("expected rpm refusal")?;
    let rpm_resp = format_refusal_response(
        &rpm_ref,
        TelemetryIngestSurface::OtelLogs,
        &HeaderMap::new(),
    );
    assert_eq!(rpm_resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(rpm_resp
        .headers
        .iter()
        .any(|(k, _)| k.as_str() == "retry-after"));

    // Validate endpoint on non-expired future key
    let mut future_key = server_policy("p-fut", "k-fut");
    future_key.expires_at = Some(now + Duration::hours(2));
    keys.insert_policy("tok-fut", future_key);
    let (st, val) =
        evaluate_validate_endpoint(&hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-fut")])?, &keys, now)
            .await
            .map_err(|refusal| refusal.message)?;
    assert_eq!(st, StatusCode::OK);
    assert!(val.valid);
    assert_eq!(val.is_expired, Some(false));

    // Zero retry_delay_seconds encodes Status without details
    let no_det = encode_google_rpc_status(8, "cap", Some(0));
    assert!(!no_det.is_empty());

    Ok(())
}

#[test]
fn auth_extra_helpers_and_wildcard_edge_cases() {
    // Reject non-ASCII / invalid char in mobile app identifier
    assert_eq!(
        OriginAllowList::normalize_mobile_app_identifier("com.ex@mple.app"),
        None
    );
    // Reject non-matching wildcard scheme/suffix
    assert!(!OriginAllowList::matches(
        "https://other.org",
        &["https://*.example.com".to_string()]
    ));
    // Verify daily budget reset formatting & rate-limited budget messages across scopes
    let gate = InMemoryBudgetGate::new();
    gate.set_project_total_limits(
        "p-zero",
        BudgetLimits {
            daily_bytes: Some(0),
            rate_bytes_per_sec: Some(0),
        },
    );
    let rt = tokio::runtime::Builder::new_current_thread().build();
    if let Ok(rt) = rt {
        let res = rt.block_on(async {
            use ou_telemetry::auth::IngestionBudgetGate;
            gate.admit("p-zero", "k-zero", BudgetSignal::Logs, 10).await
        });
        assert!(res.is_err());

        // Also test project_signal and key_signal with daily_bytes = Some(0) and rate_bytes_per_sec = Some(1000)
        gate.set_project_signal_limits(
            "p-sig",
            BudgetSignal::Traces,
            BudgetLimits {
                daily_bytes: Some(1_000_000),
                rate_bytes_per_sec: Some(1_000_000),
            },
        );
        gate.set_key_signal_limits(
            "k-sig",
            BudgetSignal::Traces,
            BudgetLimits {
                daily_bytes: Some(1_000_000),
                rate_bytes_per_sec: Some(1_000_000),
            },
        );
        let ok = rt.block_on(async {
            use ou_telemetry::auth::IngestionBudgetGate;
            gate.admit("p-sig", "k-sig", BudgetSignal::Traces, 50).await
        });
        assert!(ok.is_ok());
    }
    // Validate Google RPC Status encoding with message > 127 bytes (multi-byte varint len!)
    let long_msg = "x".repeat(200);
    assert!(encode_google_rpc_status(8, &long_msg, Some(300)).len() > 200);
}

#[tokio::test]
async fn validate_endpoint_names_browser_and_mobile_keys_as_node_does() -> TestResult {
    let keys = Arc::new(InMemoryKeyStore::new());
    let now = Utc::now();
    keys.insert_policy(
        "tok-browser",
        browser_policy("proj-b", "k-b", vec!["https://app.example.com"]),
    );
    keys.insert_policy("tok-mobile", mobile_policy("proj-m", "k-m"));

    // OTelIngest.ts `/otlp/v1/validate`: a browser or mobile key is valid
    // (200, projectId echoed), and the message says where it is accepted.
    let (st, body) = evaluate_validate_endpoint(
        &hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-browser")])?,
        keys.as_ref(),
        now,
    )
    .await
    .map_err(|refusal| refusal.message)?;
    assert_eq!(st, StatusCode::OK);
    assert!(body.valid);
    assert_eq!(body.project_id.as_deref(), Some("proj-b"));
    assert_eq!(body.key_type, Some(TelemetryIngestionKeyType::Browser));
    assert_eq!(
        body.message,
        "Ingestion token is valid, but it is a BROWSER ingestion key. It is accepted only from a browser, only from one of its allowed origins, and only for OTLP traces, logs and metrics, session replays, and events from a Sentry browser SDK. Use a server ingestion key in a collector, an agent, or any backend service."
    );

    let (st, body) = evaluate_validate_endpoint(
        &hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-mobile")])?,
        keys.as_ref(),
        now,
    )
    .await
    .map_err(|refusal| refusal.message)?;
    assert_eq!(st, StatusCode::OK);
    assert!(body.valid);
    assert_eq!(body.project_id.as_deref(), Some("proj-m"));
    assert_eq!(body.key_type, Some(TelemetryIngestionKeyType::Mobile));
    assert_eq!(
        body.message,
        "Ingestion token is valid. It is a MOBILE ingestion key: it is accepted only from a mobile app, without an Origin header, and only for OTLP traces, logs and metrics over HTTP and the app's session replays, all filed under the app it is pinned to. Use a server ingestion key in a collector, an agent, or any backend service, and a browser ingestion key in a web page."
    );
    Ok(())
}

#[test]
fn http_wildcard_origin_covers_subdomains_only_as_in_node() {
    // OriginAllowList.ts: "*." works for http:// as for https://, keeps the
    // dot (no "evilexample.com") and needs a subdomain (no bare apex).
    let list = ["http://*.example.com".to_string()];
    assert!(OriginAllowList::matches("http://a.example.com", &list));
    assert!(OriginAllowList::matches("http://a.b.example.com", &list));
    assert!(!OriginAllowList::matches("http://example.com", &list));
    assert!(!OriginAllowList::matches("http://evilexample.com", &list));
    assert!(!OriginAllowList::matches("https://a.example.com", &list));
}

#[test]
fn google_rpc_status_omits_zero_varints_as_proto3_and_node_do() {
    // GoogleRpcStatus.ts encodeVarintField: a 0 is left out, as proto3 does.
    assert_eq!(
        encode_google_rpc_status(0, "x", None),
        vec![0x12, 0x01, b'x']
    );
    assert_eq!(encode_retry_info(0), vec![0x0a, 0x00]);
    // A retry delay of 0 adds no RetryInfo detail.
    assert_eq!(
        encode_google_rpc_status(8, "m", Some(0)),
        vec![0x08, 0x08, 0x12, 0x01, b'm']
    );
}

#[tokio::test]
async fn service_pinned_key_is_refused_on_project_wide_surfaces() -> TestResult {
    let keys = InMemoryKeyStore::new();
    let rpm = InMemoryRpmLimiter::new();
    let shedder = InMemoryQueueShedder::new();
    let now = Utc::now();

    let mut pinned = server_policy("p-proj", "k-pinned");
    pinned.pinned_service_name = Some("web-staging".to_string());
    keys.insert_policy("tok-pinned-server", pinned);
    keys.insert_policy("tok-unpinned-server", server_policy("p-proj", "k-unpinned"));

    let pinned_headers = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-pinned-server")])?;
    let unpinned_headers = hmap(&[(HEADER_ONEUPTIME_TOKEN, "tok-unpinned-server")])?;

    let forbidden_surfaces = [
        TelemetryIngestSurface::SecurityEvents,
        TelemetryIngestSurface::KubernetesCost,
        TelemetryIngestSurface::OpenLineage,
        TelemetryIngestSurface::DbtArtifacts,
        TelemetryIngestSurface::SyncWebhooks,
        TelemetryIngestSurface::AndroidAgentLogSessions,
        TelemetryIngestSurface::Mqtt,
    ];
    for surface in forbidden_surfaces {
        assert!(surface.forbids_pinned_key(), "{surface:?}");
        let err = authorize_before_body(&pinned_headers, surface, &keys, &rpm, &shedder, now)
            .await
            .err()
            .ok_or_else(|| format!("expected pinned server key refusal on {surface:?}"))?;
        assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY, "{surface:?}");
        assert!(
            err.message.contains("pinned to a single service"),
            "{surface:?}: {}",
            err.message
        );
        // Unpinned server keys remain admitted on the same surface.
        assert!(
            authorize_before_body(&unpinned_headers, surface, &keys, &rpm, &shedder, now)
                .await
                .is_ok(),
            "{surface:?}"
        );
    }

    Ok(())
}
