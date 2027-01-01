//! Comprehensive HTTP & unit tests for Wave 5 Status Pages, Subscribers (incl.
//! legacy non-mutating unsubscribe), Scheduled Maintenance
//! (forward-only stages, batched pause [1000] / release [8], overlapping hold),
//! and Public / Custom-Domain Forms + Staff Follow-Up.
use crate::common;
use crate::common::{member_headers, send, send_json, user_headers, TestResult};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_base_api::ProjectAuthState;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    ModelEventEmitters, PermissionScope, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::public_form::FORM_SUBMISSION_BODY_MESSAGE;
use ou_domain_platform::state::{
    AttachmentHolder, AttachmentOwner, FormFollowUpRecord, FormRecord, PlatformConfig,
    PlatformDomainState, PlatformStore, ScheduledMaintenanceRecord, StatusPageContent,
    StatusPageDomainRecord, StatusPageMasterPageRecord, StatusPageRecord,
    StatusPageSubscriberRecord, StoredFile,
};
use ou_domain_platform::status_pages_forms::{
    FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE, OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML,
};
use ou_security::{
    DistinctRefusal, FormRateLimit, FormRateLimitConfig, InMemoryRateLimitStore, RateLimitStore,
    RateLimitStoreError,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

/// Node's one answer for a follow-up request a visitor may not open
/// (`FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE`).
const FOLLOW_UP_NOT_AVAILABLE: &str = "This request is not available. The link may be out of date, or you may no longer be following it.";

/// An incident that somebody reported with the form and follows.
async fn followed_incident(
    store: &dyn PlatformStore,
    form_id: &str,
    project_id: &str,
) -> TestResult<String> {
    let record_id = Uuid::new_v4().to_string();
    let email = "alice@acme.test".to_string();
    let followers = BTreeMap::from([(Uuid::new_v4().to_string(), email.clone())]);
    store
        .create_follow_up(FormFollowUpRecord {
            record_id: record_id.clone(),
            record_type: "incident".to_string(),
            form_id: form_id.to_string(),
            project_id: project_id.to_string(),
            submitter_email: email,
            answers: json!({ "title": "Help" }),
            replies: Vec::new(),
            followers,
        })
        .await?;
    Ok(record_id)
}

/// Node opens a follow-up request only for the person the credential its
/// submission gave them, or a signed-in form session, proves. Neither is kept
/// here, so each public follow-up route under `prefix` answers as Node answers
/// a request it may not open, guessed access and all, and refuses a body that
/// names no access as Node does (`FORM_FOLLOW_UP_BODY_MESSAGE`).
async fn assert_follow_ups_not_available(
    router: &Router,
    prefix: &str,
    headers: &[(&str, &str)],
    record_id: &str,
) -> TestResult {
    for route in ["", "/reply", "/people", "/stop"] {
        let path = format!("{prefix}/follow-up{route}");
        let named = json!({ "recordId": record_id, "message": "Hi", "email": "x@acme.test" });
        let unnamed = send_json(router, Method::POST, &path, headers, &named).await?;
        assert_eq!(unnamed.status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            unnamed.json()?["message"],
            "The request must be a JSON object that says which request it is about.",
            "{path}"
        );
        let guessed = json!({
            "recordId": record_id,
            "message": "Hi",
            "email": "x@acme.test",
            "access": { "submissionId": record_id, "credential": "guessed" },
        });
        let refused = send_json(router, Method::POST, &path, headers, &guessed).await?;
        assert_eq!(refused.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(
            refused.json()?["message"],
            FOLLOW_UP_NOT_AVAILABLE,
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn status_page_data_assets_subscribers_and_legacy_unsubscribe() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    let private_page_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let sub_id = Uuid::new_v4().to_string();
    let secret_token = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

    let mut assets = BTreeMap::new();
    assets.insert("favicon".to_string(), b"ICO".to_vec());
    assets.insert("logo".to_string(), b"PNG-LOGO".to_vec());
    assets.insert("dark-theme-logo".to_string(), b"PNG-DARK".to_vec());
    assets.insert("cover-image".to_string(), b"PNG-COVER".to_vec());

    store.seed_acme_challenge("acme-tok", "acme-tok.thumbprint");

    store.seed_form(FormRecord {
        id: form_id.clone(),
        project_id: project_id.clone(),
        share_key: Uuid::new_v4().to_string(),
        title: "Report an Outage".to_string(),
        description: "Embedded status page form".to_string(),
        fields: vec![json!({ "name": "summary", "type": "text" })],
        is_enabled: true,
        require_sign_in: false,
        ip_allowlist: vec![],
        ..FormRecord::default()
    });

    store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Acme & Co <Status>".to_string(),
        description: "Live status & updates".to_string(),
        domains: vec![common::verified_domain(
            "status.acme.test",
            Some("cname-ok"),
        )],
        is_public: true,
        is_archived: false,
        is_search_engine_indexing_enabled: true,
        master_password: Some(common::hashed("correct-horse")),
        sso_enabled: true,
        oidc_enabled: true,
        show_announcements: true,
        show_scheduled_maintenance_events: true,
        embedded_form_ids: vec![form_id.clone()],
        assets,
        ..StatusPageRecord::default()
    });
    store.seed_status_page_master_page(StatusPageMasterPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Acme & Co <Status>".to_string(),
        page_description: Some("Live status & updates".to_string()),
        is_public_status_page: true,
        enable_master_password: true,
        has_master_password: true,
        show_announcements_on_status_page: true,
        show_scheduled_maintenance_events_on_status_page: true,
        allow_subscribers_to_choose_resources: true,
        has_enabled_sso: 1,
        ..StatusPageMasterPageRecord::default()
    });
    store.seed_status_page_content(
        &page_id,
        StatusPageContent {
            overall_status: "Operational".to_string(),
            uptime_percentage: 99.98,
            resources: vec![json!({ "id": "res-1", "name": "API" })],
            incidents: vec![json!({ "id": "inc-1", "title": "DB Spike & Slowdown", "description": "Investigating <500ms" })],
            episodes: vec![json!({ "id": "ep-1", "title": "Episode 1" })],
            scheduled_maintenances: vec![json!({ "id": "sm-1", "title": "Planned Upgrade" })],
            announcements: vec![json!({ "id": "ann-1", "title": "New Region", "description": "EU live" })],
        },
    );

    store.seed_status_page(StatusPageRecord {
        id: private_page_id.clone(),
        project_id: project_id.clone(),
        name: "Private Internal Page".to_string(),
        description: "Secret".to_string(),
        domains: vec![common::verified_domain("private.acme.test", None)],
        is_public: false,
        is_archived: false,
        is_search_engine_indexing_enabled: false,
        master_password: None,
        sso_enabled: false,
        oidc_enabled: false,
        show_announcements: true,
        show_scheduled_maintenance_events: true,
        embedded_form_ids: vec![],
        assets: BTreeMap::new(),
        ..StatusPageRecord::default()
    });

    state
        .store
        .upsert_subscriber(StatusPageSubscriberRecord {
            id: sub_id.clone(),
            status_page_id: page_id.clone(),
            project_id: project_id.clone(),
            subscriber_email: Some("sub@acme.test".to_string()),
            unsubscribe_token: secret_token.to_string(),
            is_confirmed: false,
            is_unsubscribed: false,
            subscribed_resource_ids: vec!["res-1".to_string()],
        })
        .await?;

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("user-1", &project_id);

    // Assets, SEO, Badge & Attachments
    for uri in [
        format!("/api/status-page/seo/{page_id}"),
        format!("/api/status-page/favicon/{page_id}"),
        format!("/api/status-page/logo/{page_id}"),
        format!("/api/status-page/dark-theme-logo/{page_id}"),
        format!("/api/status-page/cover-image/{page_id}"),
    ] {
        let resp = send(&router, Method::GET, &uri, &[], None).await?;
        assert_eq!(resp.status, StatusCode::OK, "GET {uri} failed");
    }

    // Summary, Incidents, Episodes, Maintenances, Announcements, Resources, Uptime
    for uri in [
        "/api/status-page/summary/status.acme.test".to_string(),
        format!("/api/status-page/summary/{page_id}"),
        format!("/api/status-page/incidents/{page_id}"),
        format!("/api/status-page/incidents/{page_id}/inc-1"),
        format!("/api/status-page/episodes/{page_id}"),
        format!("/api/status-page/episodes/{page_id}/ep-1"),
        format!("/api/status-page/scheduled-maintenance-events/{page_id}"),
        format!("/api/status-page/scheduled-maintenance-events/{page_id}/sm-1"),
    ] {
        let resp = send(&router, Method::GET, &uri, &[], None).await?;
        assert_eq!(resp.status, StatusCode::OK, "GET {uri} failed");
    }

    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/status-page/resources/{page_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/status-page/resources/{page_id}/{sub_id}/{secret_token}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/status-page/uptime/{page_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

    // Domains, Master Password, SSO, OIDC, CNAME, Readiness, ACME, Listing Monitors, Test Email
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/status-page/domain",
            &[],
            &json!({ "domain": "status.acme.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/master-page/{page_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    // A public page asks for no password.
    let public = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/master-password/{page_id}"),
        &[],
        &json!({ "password": "correct-horse" }),
    )
    .await?;
    assert_eq!(public.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        public.json()?["message"],
        "This status page is already visible to everyone."
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/status-page/sso/{page_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/status-page/oidc/{page_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    // StatusPageAPI's CNAME check passes only the token issued for the
    // domain the request was sent to.
    for (host, token, status, answer) in [
        (
            None,
            "cname-ok",
            StatusCode::BAD_REQUEST,
            json!({ "message": "Host not found" }),
        ),
        (
            Some("status.acme.test"),
            "cname-ok",
            StatusCode::OK,
            json!({}),
        ),
        (
            Some("status.acme.test"),
            "tok123",
            StatusCode::BAD_REQUEST,
            json!({ "message": "Invalid token." }),
        ),
        (
            Some("private.acme.test"),
            "cname-ok",
            StatusCode::BAD_REQUEST,
            json!({ "message": "Invalid token." }),
        ),
        (
            Some("elsewhere.test"),
            "cname-ok",
            StatusCode::BAD_REQUEST,
            json!({ "message": "Invalid token." }),
        ),
    ] {
        let headers: Vec<(&str, &str)> = host.map(|host| ("host", host)).into_iter().collect();
        let checked = send(
            &router,
            Method::GET,
            &format!("/api/status-page/cname-verification/{token}"),
            &headers,
            None,
        )
        .await?;
        assert_eq!(checked.status, status, "{host:?} {token}");
        assert_eq!(checked.json()?, answer, "{host:?} {token}");
    }
    // A proof this installation did not sign is refused, whichever page's
    // domain it comes through (tests/custom_domain_readiness.rs checks real ones).
    for method in [Method::GET, Method::POST] {
        let readiness = send(
            &router,
            method,
            "/api/status-page/custom-domain-readiness/proof-ok",
            &[],
            None,
        )
        .await?;
        assert_eq!(readiness.status, StatusCode::BAD_REQUEST);
        assert_eq!(readiness.json()?["message"], "Invalid proof.");
    }
    let acme_resp = send(
        &router,
        Method::GET,
        "/api/status-page/.well-known/acme-challenge/acme-tok",
        &[("host", "status.acme.test")],
        None,
    )
    .await?;
    assert_eq!(acme_resp.status, StatusCode::OK);
    assert_eq!(acme_resp.text()?, "acme-tok.thumbprint");

    // LEGACY StatusPageSubscriberAPI: NEVER mutates state and NEVER leaks token!
    let legacy = send(
        &router,
        Method::GET,
        &format!("/api/status-page-subscriber/unsubscribe/{sub_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(legacy.status, StatusCode::FOUND);
    let loc = legacy.header("location").unwrap_or("");
    assert_eq!(
        loc,
        format!("https://status.acme.test/unsubscribe/{sub_id}")
    );
    assert!(
        !loc.contains(secret_token),
        "legacy redirect MUST NOT expose token"
    );
    // StatusPageSubscriberAPI sends no X-Robots-Tag with its redirect.
    assert_eq!(legacy.header("x-robots-tag"), None);
    // Verify subscriber is STILL subscribed (zero mutation!)
    let sub_after_legacy = state
        .store
        .get_subscriber(&sub_id)
        .await?
        .ok_or("subscriber missing")?;
    assert!(!sub_after_legacy.is_unsubscribed);

    // Invalid ID on legacy unsubscribe -> 404 static HTML without echoing input!
    let legacy_bad = send(
        &router,
        Method::GET,
        "/api/status-page-subscriber/unsubscribe/not-a-uuid-xss",
        &[],
        None,
    )
    .await?;
    assert_eq!(legacy_bad.status, StatusCode::NOT_FOUND);
    assert_eq!(legacy_bad.text()?, OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML);

    // Modern subscriber flows: subscribe, manage, confirm, get, update, unsubscribe
    let sub_new = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "new@acme.test", "statusPageResources": ["res-1"] }),
    )
    .await?;
    assert_eq!(sub_new.status, StatusCode::OK);
    let made_id = sub_new.json()?["subscriberId"]
        .as_str()
        .ok_or("a subscriber id")?
        .to_string();
    let made = store
        .get_subscriber(&made_id)
        .await?
        .ok_or("the new subscriber")?;
    assert_eq!(made.unsubscribe_token.len(), 64);
    assert!(made
        .unsubscribe_token
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/manage-subscription/{page_id}"),
            &[],
            &json!({ "subscriberEmail": "sub@acme.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    // A subscription is confirmed only with the code its email carries, as Node's
    // `confirmSubscription` asked.
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/confirm-subscription/{sub_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    let code = store
        .get_subscriber_full(&made_id)
        .await?
        .and_then(|full| full.subscription_confirmation_token)
        .ok_or("the new subscriber's confirmation code")?;
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/confirm-subscription/{made_id}?verification-token={code}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/status-page/get-subscription/{page_id}/{sub_id}/{secret_token}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::PUT,
            &format!("/api/status-page/update-subscription/{page_id}/{sub_id}/{secret_token}"),
            &[],
            &json!({ "subscribedResourceIds": ["res-1", "res-2"] })
        )
        .await?
        .status,
        StatusCode::OK
    );
    let wrong_unsub = send(
        &router,
        Method::POST,
        &format!("/api/status-page/unsubscribe/{page_id}/{sub_id}/wrong-token"),
        &[],
        None,
    )
    .await?;
    assert_eq!(wrong_unsub.status, StatusCode::OK);
    assert_eq!(wrong_unsub.json()?["state"], "Invalid");
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/status-page/unsubscribe/{page_id}/{sub_id}/{secret_token}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert!(
        state
            .store
            .get_subscriber(&sub_id)
            .await?
            .ok_or("missing")?
            .is_unsubscribed
    );

    // StatusPageAnnouncementAPI: no file of an announcement that is not
    // there (attachments_are_served_as_node_serves_them reads the rest).
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page-announcement/attachment/{project_id}/ann-1/f-1"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    // Embedded forms on Status Page
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/forms/{page_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/forms/{page_id}/{form_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    let emb_sub = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/forms/{page_id}/{form_id}/submit"),
        &[],
        &json!({ "data": { "answers": {} } }),
    )
    .await?;
    assert_eq!(emb_sub.status, StatusCode::OK);
    assert_follow_ups_not_available(
        &router,
        &format!("/api/status-page/forms/{page_id}/{form_id}"),
        &[],
        &Uuid::new_v4().to_string(),
    )
    .await?;

    Ok(())
}

#[tokio::test]
async fn form_public_custom_domain_origin_guard_json_body_separate_rate_limits_and_staff_follow_up(
) -> TestResult {
    let form_cname_token = Uuid::new_v4().to_string();
    let new_cname_token = Uuid::new_v4().to_string();
    // Configure tight separate read (2) and submit (1) rate limit buckets to prove bucket isolation!
    let rl_store = Arc::new(InMemoryRateLimitStore::new());
    let cfg = FormRateLimitConfig {
        read_per_form_and_ip: 2,
        read_per_ip: 10,
        submit_per_form_and_ip: 1,
        submit_per_ip: 10,
        ..FormRateLimitConfig::default()
    };
    let form_rl = FormRateLimit::new(rl_store, cfg);

    let (platform, store) = common::platform_parts();
    let state = Arc::new(platform.with_form_rate_limit(form_rl));
    let project_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let share_key = Uuid::new_v4().to_string();

    store.seed_form(FormRecord {
        id: form_id.clone(),
        project_id: project_id.clone(),
        share_key: share_key.clone(),
        domains: vec![
            // Added last, and not live yet.
            StatusPageDomainRecord {
                full_domain: "new.acme.test".to_string(),
                cname_verification_token: new_cname_token.clone(),
                ..StatusPageDomainRecord::default()
            },
            common::verified_domain("forms.acme.test", Some(&form_cname_token)),
        ],
        title: "Support Intake".to_string(),
        description: "Report an issue".to_string(),
        fields: vec![json!({ "name": "title", "type": "text" })],
        is_enabled: true,
        require_sign_in: false,
        ip_allowlist: vec!["203.0.113.0/24".to_string()],
        ..FormRecord::default()
    });

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("staff-1", &project_id);

    // 1. Foreign-page origin guard -> 403
    let foreign_origin = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{share_key}"),
        &[
            ("origin", "https://evil.example"),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
            ("x-forwarded-for", "203.0.113.10"),
        ],
        None,
    )
    .await?;
    assert_eq!(foreign_origin.status, StatusCode::FORBIDDEN);

    let foreign_fetch = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{share_key}"),
        &[
            ("sec-fetch-site", "cross-site"),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
        ],
        None,
    )
    .await?;
    assert_eq!(foreign_fetch.status, StatusCode::FORBIDDEN);

    // 2. Missing FORM_PAGE_HEADER on GET -> 403
    let no_page_hdr = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{share_key}"),
        &[("origin", "https://oneuptime.com")],
        None,
    )
    .await?;
    assert_eq!(no_page_hdr.status, StatusCode::FORBIDDEN);

    // 3. Non-JSON Content-Type on submit -> 400
    let non_json = send(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &[
            ("origin", "https://oneuptime.com"),
            ("content-type", "text/plain"),
            ("x-forwarded-for", "203.0.113.10"),
        ],
        Some(b"hello".to_vec()),
    )
    .await?;
    assert_eq!(non_json.status, StatusCode::BAD_REQUEST);

    // 4. IP allowlist refusal -> 403
    let blocked_ip = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{share_key}"),
        &[
            ("origin", "https://oneuptime.com"),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
            ("x-forwarded-for", "198.51.100.99"),
        ],
        None,
    )
    .await?;
    assert_eq!(blocked_ip.status, StatusCode::FORBIDDEN);

    // 5. Valid submit consumes Submit bucket (limit=1), second submit gets 429 + Retry-After,
    //    while Read bucket STILL allows reads!
    let same_origin_hdrs = [
        ("origin", "https://oneuptime.com"),
        ("x-forwarded-for", "203.0.113.10"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
    ];
    let sub1 = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &same_origin_hdrs,
        &json!({ "data": { "answers": {} } }),
    )
    .await?;
    assert_eq!(sub1.status, StatusCode::OK);
    let record_id = followed_incident(store.as_ref(), &form_id, &project_id).await?;

    let sub2 = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &same_origin_hdrs,
        &json!({ "data": { "answers": {} } }),
    )
    .await?;
    assert_eq!(sub2.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(sub2.header("retry-after").is_some());

    // Read bucket is separate -> still 200!
    let read1 = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{share_key}"),
        &same_origin_hdrs,
        None,
    )
    .await?;
    assert_eq!(read1.status, StatusCode::OK);

    // Public follow-up routes & sign-in-state (use a fresh IP since `203.0.113.10`
    // spent its tight read/submit budget in the rate-limit checks above).
    let fresh_hdrs = [
        ("origin", "https://oneuptime.com"),
        ("x-forwarded-for", "203.0.113.11"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
    ];
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/form/public/{share_key}/sign-in-state"),
            &fresh_hdrs,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    // Strangers / guessed credentials are refused on all follow-up endpoints.
    for (idx, route) in ["", "/reply", "/people", "/stop"].iter().enumerate() {
        let ip = format!("203.0.113.{}", 20 + idx * 2);
        let ip2 = format!("203.0.113.{}", 21 + idx * 2);
        let h1 = [
            ("origin", "https://oneuptime.com"),
            ("x-forwarded-for", ip.as_str()),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
        ];
        let h2 = [
            ("origin", "https://oneuptime.com"),
            ("x-forwarded-for", ip2.as_str()),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
        ];
        let path = format!("/api/form/public/{share_key}/follow-up{route}");
        let named = json!({ "recordId": record_id, "message": "Hi", "email": "x@acme.test" });
        let unnamed = send_json(&router, Method::POST, &path, &h1, &named).await?;
        assert_eq!(unnamed.status, StatusCode::BAD_REQUEST, "{path}");
        let guessed = json!({
            "recordId": record_id,
            "message": "Hi",
            "email": "x@acme.test",
            "access": { "submissionId": record_id, "credential": "guessed" },
        });
        let refused = send_json(&router, Method::POST, &path, &h2, &guessed).await?;
        assert_eq!(refused.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(
            refused.json()?["message"],
            FOLLOW_UP_NOT_AVAILABLE,
            "{path}"
        );
    }
    // A form asking nobody to sign in lists nobody's requests, whatever email
    // is named.
    let mine = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{share_key}/follow-up/mine?email=alice@acme.test"),
        &fresh_hdrs,
        None,
    )
    .await?;
    assert_eq!(mine.status, StatusCode::NOT_FOUND);
    assert_eq!(mine.json()?["message"], FOLLOW_UP_NOT_AVAILABLE);

    // Custom domain routes (valid host + foreign origin check + CNAME)
    let cd_hdrs = [
        ("host", "forms.acme.test"),
        ("origin", "https://forms.acme.test"),
        ("x-forwarded-for", "203.0.113.10"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
    ];
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/form/custom-domain/sign-in-state",
            &cd_hdrs,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/form/custom-domain",
            &cd_hdrs,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    let cd_sub = send_json(
        &router,
        Method::POST,
        "/api/form/custom-domain/submit",
        &cd_hdrs,
        &json!({ "data": { "answers": {} } }),
    )
    .await?;
    assert_eq!(cd_sub.status, StatusCode::OK);
    let cd_rec_id = followed_incident(store.as_ref(), &form_id, &project_id).await?;
    for (idx, route) in ["", "/reply", "/people", "/stop"].iter().enumerate() {
        let ip = format!("203.0.113.{}", 40 + idx * 2);
        let ip2 = format!("203.0.113.{}", 41 + idx * 2);
        let h1 = [
            ("host", "forms.acme.test"),
            ("origin", "https://forms.acme.test"),
            ("x-forwarded-for", ip.as_str()),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
        ];
        let h2 = [
            ("host", "forms.acme.test"),
            ("origin", "https://forms.acme.test"),
            ("x-forwarded-for", ip2.as_str()),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
        ];
        let path = format!("/api/form/custom-domain/follow-up{route}");
        let named = json!({ "recordId": cd_rec_id, "message": "Hi", "email": "x@acme.test" });
        let unnamed = send_json(&router, Method::POST, &path, &h1, &named).await?;
        assert_eq!(unnamed.status, StatusCode::BAD_REQUEST, "{path}");
        let guessed = json!({
            "recordId": cd_rec_id,
            "message": "Hi",
            "email": "x@acme.test",
            "access": { "submissionId": cd_rec_id, "credential": "guessed" },
        });
        let refused = send_json(&router, Method::POST, &path, &h2, &guessed).await?;
        assert_eq!(refused.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(
            refused.json()?["message"],
            FOLLOW_UP_NOT_AVAILABLE,
            "{path}"
        );
    }
    let cd_mine_hdrs = [
        ("host", "forms.acme.test"),
        ("origin", "https://forms.acme.test"),
        ("x-forwarded-for", "203.0.113.60"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
    ];
    let mine = send(
        &router,
        Method::GET,
        "/api/form/custom-domain/follow-up/mine?email=cd@acme.test",
        &cd_mine_hdrs,
        None,
    )
    .await?;
    assert_eq!(mine.status, StatusCode::NOT_FOUND);
    assert_eq!(mine.json()?["message"], FOLLOW_UP_NOT_AVAILABLE);
    // FormAPI's CNAME check reads the token as a UUID and the host without
    // its port or final dot, both in lower case. Each domain has a token of its own.
    let upper_token = form_cname_token.to_ascii_uppercase();
    for (host, token, passes) in [
        ("forms.acme.test", form_cname_token.as_str(), true),
        ("FORMS.acme.test.:443", upper_token.as_str(), true),
        ("forms.acme.test", "tok", false),
        (
            "forms.acme.test",
            "00000000-0000-4000-8000-000000000000",
            false,
        ),
        ("forms.acme.test", new_cname_token.as_str(), false),
        ("new.acme.test", new_cname_token.as_str(), true),
        ("new.acme.test", form_cname_token.as_str(), false),
        ("elsewhere.test", form_cname_token.as_str(), false),
    ] {
        let checked = send(
            &router,
            Method::GET,
            &format!("/api/form/custom-domain/cname-verification/{token}"),
            &[("host", host)],
            None,
        )
        .await?;
        if passes {
            assert_eq!(checked.status, StatusCode::OK, "{host} {token}");
            assert_eq!(checked.json()?, json!({}), "{host} {token}");
        } else {
            assert_eq!(checked.status, StatusCode::BAD_REQUEST, "{host} {token}");
            assert_eq!(
                checked.json()?["message"],
                "Invalid token.",
                "{host} {token}"
            );
        }
    }

    // Staff FormFollowUpRecordAPI returns Node's FormFollowUpRecordView across all 4 routes.
    let get_view = send(
        &router,
        Method::GET,
        &format!("/api/form-follow-up/incident/{record_id}"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(get_view.status, StatusCode::OK);
    let get_json = get_view.json()?;
    assert!(get_json["submissionId"].as_str().is_some());
    assert_eq!(get_json["formId"], form_id);
    assert_eq!(get_json["formName"], "Support Intake");
    assert_eq!(get_json["isFollowUpOn"], true);
    assert_eq!(get_json["canReply"], true);
    assert!(get_json["people"].is_array());
    assert!(get_json["messages"].is_array());

    let reply_view = send_json(
        &router,
        Method::POST,
        &format!("/api/form-follow-up/incident/{record_id}/reply"),
        &auth,
        &json!({ "message": "We are on it" }),
    )
    .await?;
    assert_eq!(reply_view.status, StatusCode::OK);
    let reply_json = reply_view.json()?;
    assert_eq!(reply_json["messages"].as_array().map(Vec::len), Some(1));
    assert_eq!(reply_json["messages"][0]["author"], "Team");
    assert_eq!(reply_json["messages"][0]["text"], "We are on it");

    let added = send_json(
        &router,
        Method::POST,
        &format!("/api/form-follow-up/incident/{record_id}/people"),
        &auth,
        &json!({ "email": "mgr@acme.test" }),
    )
    .await?;
    assert_eq!(added.status, StatusCode::OK);
    let added_json = added.json()?;
    let fid = added_json["people"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|p| p["email"] == "mgr@acme.test")
                .and_then(|p| p["id"].as_str())
        })
        .ok_or("missing added follower id in people")?
        .to_string();
    let removed = send(
        &router,
        Method::POST,
        &format!("/api/form-follow-up/incident/{record_id}/people/{fid}/remove"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(removed.status, StatusCode::OK);
    assert!(!removed.json()?["people"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .any(|p| p["id"] == fid));

    Ok(())
}

#[tokio::test]
async fn status_page_maintenance_and_form_error_and_edge_branches() -> TestResult {
    let (state, store) = common::platform();
    let now = Utc::now();
    let project_id = Uuid::new_v4().to_string();
    let archived_id = Uuid::new_v4().to_string();
    let noindex_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let share_key = Uuid::new_v4().to_string();
    let maint_id = Uuid::new_v4().to_string();

    store.seed_status_page(StatusPageRecord {
        id: archived_id.clone(),
        project_id: project_id.clone(),
        name: "Archived".to_string(),
        description: "".to_string(),
        domains: vec![common::verified_domain("archived.acme.test", None)],
        is_public: true,
        is_archived: true,
        is_search_engine_indexing_enabled: false,
        master_password: None,
        sso_enabled: false,
        oidc_enabled: false,
        show_announcements: true,
        show_scheduled_maintenance_events: true,
        embedded_form_ids: vec![],
        assets: BTreeMap::new(),
        ..StatusPageRecord::default()
    });

    store.seed_status_page(StatusPageRecord {
        id: noindex_id.clone(),
        project_id: project_id.clone(),
        name: "NoIndex Page".to_string(),
        description: "Desc".to_string(),
        domains: vec![common::verified_domain("noindex.acme.test", None)],
        is_public: true,
        is_archived: false,
        is_search_engine_indexing_enabled: false,
        master_password: None,
        sso_enabled: false,
        oidc_enabled: false,
        show_announcements: true,
        show_scheduled_maintenance_events: true,
        embedded_form_ids: vec![form_id.clone()],
        assets: BTreeMap::new(),
        ..StatusPageRecord::default()
    });

    store.seed_form(FormRecord {
        id: form_id.clone(),
        project_id: project_id.clone(),
        share_key: share_key.clone(),
        domains: vec![common::verified_domain("cd-err.acme.test", None)],
        title: "Intake".to_string(),
        description: "Desc".to_string(),
        fields: vec![],
        is_enabled: true,
        require_sign_in: true,
        ip_allowlist: vec![],
        ..FormRecord::default()
    });

    store.seed_scheduled_maintenance(ScheduledMaintenanceRecord {
        id: maint_id.clone(),
        project_id: project_id.clone(),
        title: "Custom Stage Maint".to_string(),
        description: "".to_string(),
        starts_at: now,
        ends_at: now + Duration::hours(1),
        current_state_name: "Scheduled".to_string(),
        updated_at: now,
        ..ScheduledMaintenanceRecord::default()
    });

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("u1", &project_id);

    // Archived & missing status page errors
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/seo/{archived_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    // Missing favicon falls back to the default status-green PNG (200 image/png),
    // while missing logo returns 404.
    let default_fav = send(
        &router,
        Method::GET,
        &format!("/api/status-page/favicon/{noindex_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(default_fav.status, StatusCode::OK);
    assert_eq!(default_fav.header("content-type"), Some("image/png"));
    // A picture of 500 by 500 with round corners, not a single dot.
    assert_eq!(
        default_fav.body.get(16..24),
        Some(&[0, 0, 1, 0xF4, 0, 0, 1, 0xF4][..])
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/logo/{noindex_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/incident-public-note/attachment/{noindex_id}/n/f"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/incidents/{noindex_id}/missing"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/episodes/{noindex_id}/missing"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/scheduled-maintenance-events/{noindex_id}/missing"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/status-page/domain",
            &[],
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/master-password/{noindex_id}"),
            &[],
            &json!({ "password": "x" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    let missing = send(
        &router,
        Method::GET,
        "/api/status-page/.well-known/acme-challenge/missing",
        &[("host", "noindex.acme.test")],
        None,
    )
    .await?;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(missing.json()?, json!({ "message": "Challenge not found" }));
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/subscribe/{noindex_id}"),
            &[],
            &json!({ "subscriberEmail": "bad" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/manage-subscription/{noindex_id}"),
            &[],
            &json!({ "subscriberEmail": "bad" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/status-page/confirm-subscription/missing",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    let bad_unsub = send(
        &router,
        Method::POST,
        &format!("/api/status-page/unsubscribe/{noindex_id}/missing/tok"),
        &[],
        None,
    )
    .await?;
    assert_eq!(bad_unsub.status, StatusCode::OK);
    assert_eq!(bad_unsub.json()?["state"], "Invalid");
    // A project ID that is not an ID is refused before the route runs, as
    // UserMiddleware refuses it.
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/status-page-announcement/attachment/wrong-proj/a/f",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Embedded form error branches
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/forms/{noindex_id}/not-attached"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/status-page/forms/{noindex_id}/{form_id}/submit"),
            &[("content-type", "application/json")],
            Some(b"{not-json".to_vec())
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    // `form_id` has `require_sign_in: true`: a request of nobody signed in to the page is
    // answered 401 ("Sign in to open this form.") before anything it sends is read, with or
    // without its access.
    for route in ["", "/reply", "/people", "/stop"] {
        let path = format!("/api/status-page/forms/{noindex_id}/{form_id}/follow-up{route}");
        let unnamed = send_json(
            &router,
            Method::POST,
            &path,
            &[],
            &json!({ "recordId": "missing" }),
        )
        .await?;
        assert_eq!(unnamed.status, StatusCode::UNAUTHORIZED, "{path}");
        let unsigned = send_json(
            &router,
            Method::POST,
            &path,
            &[],
            &json!({ "access": { "submissionId": "missing", "credential": "guessed" } }),
        )
        .await?;
        assert_eq!(unsigned.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(
            unsigned.json()?["message"],
            "Sign in to open this form.",
            "{path}"
        );
    }

    // Scheduled maintenance: attachments that are not there.
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/scheduled-maintenance-public-note/attachment/{project_id}/missing/f"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    // Another project's notes are not the reader's: read as them, there is
    // nothing there.
    let other_project = Uuid::new_v4().to_string();
    let _ = user_headers("other-owner", &other_project);
    for kind in ["public", "internal"] {
        let missing = send(
            &router,
            Method::GET,
            &format!("/api/scheduled-maintenance-{kind}-note/attachment/{other_project}/n/f"),
            &auth,
            None,
        )
        .await?;
        assert_eq!(missing.status, StatusCode::NOT_FOUND, "{kind}");
        assert_eq!(missing.json()?["message"], "Attachment not found", "{kind}");
    }

    // Public & custom-domain form error paths + staff follow-up errors
    let ok_hdrs = [
        ("origin", "https://oneuptime.com"),
        ("content-type", "application/json"),
    ];
    for suffix in [
        "submit",
        "follow-up",
        "follow-up/reply",
        "follow-up/people",
        "follow-up/stop",
    ] {
        assert_eq!(
            send(
                &router,
                Method::POST,
                &format!("/api/form/public/{share_key}/{suffix}"),
                &ok_hdrs,
                Some(b"not-json".to_vec())
            )
            .await?
            .status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/form/public/{share_key}/follow-up/mine"),
            &[("origin", "https://oneuptime.com")],
            None
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    let cd_foreign = send(
        &router,
        Method::GET,
        "/api/form/custom-domain",
        &[
            ("host", "cd-err.acme.test"),
            ("origin", "https://evil.example"),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
        ],
        None,
    )
    .await?;
    assert_eq!(cd_foreign.status, StatusCode::FORBIDDEN);
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/form/custom-domain/follow-up/mine",
            &[
                ("host", "cd-err.acme.test"),
                ("origin", "https://cd-err.acme.test")
            ],
            None
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );

    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/form-follow-up/incident/missing",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/form-follow-up/incident/missing/reply",
            &auth,
            &json!({ "message": "" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/form-follow-up/incident/missing/reply",
            &auth,
            &json!({ "message": "hi" })
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/form-follow-up/incident/missing/people",
            &auth,
            &json!({ "email": "bad" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/form-follow-up/incident/missing/people",
            &auth,
            &json!({ "email": "a@b.c" })
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            "/api/form-follow-up/incident/missing/people/f1/remove",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );

    Ok(())
}

/// A status page that is not public in Node's words and with its master
/// password filled in, as the master-password route leaves it.
fn private_page(
    id: &str,
    project_id: &str,
    master_password: Option<&str>,
    incident_id: &str,
    episode_id: &str,
    maintenance_id: &str,
) -> (StatusPageRecord, StatusPageContent) {
    (
        StatusPageRecord {
            id: id.to_string(),
            project_id: project_id.to_string(),
            name: "Internal".to_string(),
            description: "Only for us".to_string(),
            domains: Vec::new(),
            is_public: false,
            is_archived: false,
            is_search_engine_indexing_enabled: false,
            master_password: master_password.map(common::hashed),
            sso_enabled: false,
            oidc_enabled: false,
            show_announcements: true,
            show_scheduled_maintenance_events: true,
            embedded_form_ids: vec![],
            assets: BTreeMap::from([("note-1:file-1".to_string(), b"report".to_vec())]),
            ..StatusPageRecord::default()
        },
        StatusPageContent {
            overall_status: "Degraded".to_string(),
            uptime_percentage: 97.5,
            resources: vec![json!({ "id": Uuid::new_v4().to_string(), "name": "Internal API" })],
            incidents: vec![json!({ "id": incident_id, "title": "Internal outage" })],
            episodes: vec![json!({ "id": episode_id, "title": "Episode" })],
            scheduled_maintenances: vec![json!({ "id": maintenance_id, "title": "Upgrade" })],
            announcements: vec![json!({ "id": Uuid::new_v4().to_string(), "title": "Notice" })],
        },
    )
}

/// StatusPageService.hasReadAccess: a page that is not public is read only
/// with its master password's cookie, which the master-password route sets;
/// without one it answers 401 in Node's words, and so does a private page
/// with no master password (its private users' sign-in is not held here).
async fn a_private_status_page_is_read_only_with_its_master_password() -> TestResult {
    let (state, store) = common::twin_platform();
    let project_id = Uuid::new_v4().to_string();
    let guarded = Uuid::new_v4().to_string();
    let unguarded = Uuid::new_v4().to_string();
    let (inc_id, ep_id, sm_item_id) = (
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
    );
    for page in [
        private_page(
            &guarded,
            &project_id,
            Some("correct-horse"),
            &inc_id,
            &ep_id,
            &sm_item_id,
        ),
        private_page(
            &unguarded,
            &project_id,
            None,
            &Uuid::new_v4().to_string(),
            &Uuid::new_v4().to_string(),
            &Uuid::new_v4().to_string(),
        ),
    ] {
        common::seed_twin_page(&store, page).await?;
    }
    // An event the guarded page shows, with a published note and its file.
    let (sm_id, note_id, file_id) = (
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
    );
    store
        .seed_scheduled_maintenance(ScheduledMaintenanceRecord {
            id: sm_id.clone(),
            project_id: project_id.clone(),
            title: "Upgrade".to_string(),
            status_page_ids: vec![guarded.clone()],
            is_visible_on_status_page: true,
            ..ScheduledMaintenanceRecord::default()
        })
        .await?;
    store
        .seed_file(StoredFile {
            id: file_id.clone(),
            project_id: Some(project_id.clone()),
            name: "report.png".to_string(),
            file_type: "image/png".to_string(),
            bytes: b"report".to_vec(),
        })
        .await?;
    store
        .seed_attachment_holder(AttachmentHolder {
            id: note_id.clone(),
            owner: AttachmentOwner::ScheduledMaintenancePublicNote,
            project_id: project_id.clone(),
            file_ids: vec![file_id.clone()],
            status_page_ids: Vec::new(),
            show_at: None,
            scheduled_maintenance_id: Some(sm_id.clone()),
            is_published: true,
        })
        .await?;
    let router = common::router(Arc::clone(&state));
    let reads = |id: &str| {
        [
            (Method::GET, format!("/api/status-page/overview/{id}")),
            (Method::POST, format!("/api/status-page/summary/{id}")),
            (Method::GET, format!("/api/status-page/incidents/{id}")),
            (Method::GET, format!("/api/status-page/incidents/{id}/{inc_id}")),
            (Method::GET, format!("/api/status-page/episodes/{id}")),
            (Method::GET, format!("/api/status-page/episodes/{id}/{ep_id}")),
            (Method::GET, format!("/api/status-page/scheduled-maintenance-events/{id}")),
            (Method::GET, format!("/api/status-page/scheduled-maintenance-events/{id}/{sm_item_id}")),
            (Method::GET, format!("/api/status-page/announcements/{id}")),
            (Method::GET, format!("/api/status-page/announcements/{id}/{sm_id}")),
            (Method::POST, format!("/api/status-page/resources/{id}")),
            (Method::POST, format!("/api/status-page/uptime/{id}")),
            (
                Method::GET,
                format!("/api/status-page/scheduled-maintenance-public-note/attachment/{id}/{sm_id}/{note_id}/{file_id}"),
            ),
        ]
    };

    for (page, message) in [
        (guarded.as_str(), "Master password required"),
        (
            unguarded.as_str(),
            "You do not have access to this status page. Please sign in to view it.",
        ),
    ] {
        for (method, uri) in reads(page) {
            let refused = send(&router, method, &uri, &[], None).await?;
            assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{uri}");
            assert_eq!(refused.json()?["message"], message, "{uri}");
        }
    }

    let password = |id: &str, body: serde_json::Value| {
        let router = router.clone();
        let uri = format!("/api/status-page/master-password/{id}");
        async move { send_json(&router, Method::POST, &uri, &[], &body).await }
    };
    for (id, body, message) in [
        (guarded.as_str(), json!({}), "Master password is required."),
        (
            guarded.as_str(),
            json!({ "password": "wrong" }),
            "Invalid master password. Please try again.",
        ),
        (
            unguarded.as_str(),
            json!({ "password": "anything" }),
            "Master password has not been configured for this status page.",
        ),
    ] {
        let refused = password(id, body).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{message}");
        assert_eq!(refused.json()?["message"], message);
    }

    let accepted = password(&guarded, json!({ "password": "correct-horse" })).await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(accepted.json()?, json!({}));
    let set_cookie = accepted
        .header("set-cookie")
        .ok_or("a cookie is set")?
        .to_string();
    let name = format!("status-page-master-password-{guarded}=");
    assert!(set_cookie.starts_with(&name), "{set_cookie}");
    // Sent over plain HTTP, to an address that is not the installation's
    // own, the cookie is not Secure (`RequestTransport.isHttps`).
    assert!(
        set_cookie.ends_with("; Max-Age=604800; Path=/; HttpOnly; SameSite=Lax"),
        "{set_cookie}"
    );
    // To the installation's own address while it is served over HTTPS, or
    // through a trusted proxy that says the browser used HTTPS, it is.
    let mut proxied = PlatformConfig::default();
    proxied.client_ip.trusted_proxy_hops = 1;
    let behind_proxy = common::router(Arc::new(PlatformDomainState::with_components(
        proxied,
        Arc::clone(&state.store),
        Arc::clone(&state.data_source_executor),
        Arc::clone(&state.oauth_provider),
    )));
    for (router, headers) in [
        (&router, [("host", "oneuptime.com")]),
        (&behind_proxy, [("x-forwarded-proto", "https")]),
    ] {
        let secure = send_json(
            router,
            Method::POST,
            &format!("/api/status-page/master-password/{guarded}"),
            &headers,
            &json!({ "password": "correct-horse" }),
        )
        .await?;
        let cookie = secure.header("set-cookie").ok_or("a cookie is set")?;
        assert!(cookie.ends_with("; SameSite=Lax; Secure"), "{cookie}");
    }
    let cookie = set_cookie
        .split(';')
        .next()
        .ok_or("a name and value")?
        .to_string();

    // What the page shows is read from Node's tables, which only
    // PostgreSQL holds (#14031).
    let contents = if store.pool().is_some() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    for (method, uri) in reads(&guarded) {
        let read = send(&router, method, &uri, &[("cookie", cookie.as_str())], None).await?;
        let expected = if uri.contains("/announcements/") || uri.contains("/overview/") {
            contents
        } else {
            StatusCode::OK
        };
        assert_eq!(read.status, expected, "{uri}");
    }

    // The cookie is this page's: another page's name, a token that was not
    // signed here, and one past its seven days are not.
    let token = cookie
        .split_once('=')
        .map(|(_, token)| token)
        .unwrap_or_default();
    let elsewhere = format!("status-page-master-password-{unguarded}={token}");
    let forged = format!("{name}{}x", token);
    for cookie in [elsewhere.as_str(), forged.as_str()] {
        let uri = format!("/api/status-page/overview/{guarded}");
        let refused = send(&router, Method::GET, &uri, &[("cookie", cookie)], None).await?;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{cookie}");
    }
    state.config.set_now(Some(Utc::now() + Duration::days(8)));
    let uri = format!("/api/status-page/overview/{guarded}");
    let expired = send(
        &router,
        Method::GET,
        &uri,
        &[("cookie", cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(expired.status, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// FormService.isClientIpAllowed reads the address from the trusted,
/// right-hand end of X-Forwarded-For (resolveClientIp, one proxy): an
/// allowlisted address the caller writes on the left is not theirs, and
/// with no address at all no one passes the list.
async fn a_forms_allowlist_reads_the_address_the_proxy_wrote() -> TestResult {
    let (state, store) = common::twin_platform();
    let share_key = Uuid::new_v4().to_string();
    store
        .seed_form(FormRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            share_key: share_key.clone(),
            title: "Office only".to_string(),
            description: String::new(),
            fields: vec![json!({ "name": "summary", "type": "text" })],
            is_enabled: true,
            require_sign_in: false,
            ip_allowlist: vec!["203.0.113.10".to_string()],
            ..FormRecord::default()
        })
        .await?;
    let router = common::router(state);
    for (forwarded, status) in [
        (Some("203.0.113.10, 198.51.100.99"), StatusCode::FORBIDDEN),
        (Some("198.51.100.99, 203.0.113.10"), StatusCode::OK),
        (None, StatusCode::FORBIDDEN),
    ] {
        let mut headers = vec![
            ("origin", "https://oneuptime.com"),
            (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
        ];
        headers.extend(forwarded.map(|chain| ("x-forwarded-for", chain)));
        let answer = send(
            &router,
            Method::GET,
            &format!("/api/form/public/{share_key}"),
            &headers,
            None,
        )
        .await?;
        assert_eq!(answer.status, status, "{forwarded:?}");
    }

    Ok(())
}

/// A rate-limit store that cannot be reached.
#[derive(Debug)]
struct UnreachableRateLimitStore;

#[async_trait::async_trait]
impl RateLimitStore for UnreachableRateLimitStore {
    fn now_ms(&self) -> u64 {
        0
    }
    async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
        Err(unreachable_store())
    }
    async fn increment_by(
        &self,
        _key: &str,
        _delta: u64,
        _ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(unreachable_store())
    }
    async fn decrement_by(
        &self,
        _key: &str,
        _delta: u64,
        _ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(unreachable_store())
    }
    async fn check_and_add_distinct(
        &self,
        _address_key: &str,
        _network_key: Option<&str>,
        _value: Option<&str>,
        _address_limit: u64,
        _network_limit: u64,
        _ttl_seconds: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        Err(unreachable_store())
    }
    async fn claim_once(
        &self,
        _key: &str,
        _value: &str,
        _ttl_seconds: u64,
    ) -> Result<bool, RateLimitStoreError> {
        Err(unreachable_store())
    }
}

fn unreachable_store() -> RateLimitStoreError {
    RateLimitStoreError::Unavailable("connection refused".to_string())
}

fn open_form(share_key: &str) -> FormRecord {
    FormRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        share_key: share_key.to_string(),
        title: "Intake".to_string(),
        description: String::new(),
        fields: vec![json!({ "name": "title", "type": "text" })],
        is_enabled: true,
        require_sign_in: false,
        ip_allowlist: vec![],
        ..FormRecord::default()
    }
}

/// FormRateLimit's refusals are Node's: a read over its limit "Too many
/// requests. Please try again later.", a submission "Too many submissions
/// from your network. Please wait a few minutes and try again."; with its
/// counter out of reach a form is still read, but a submission is refused
/// with 503 "Submissions cannot be accepted right now. Please try again in
/// a few minutes." and no Retry-After.
#[tokio::test]
async fn form_rate_limit_refusals_are_in_nodes_words() -> TestResult {
    let headers = [
        ("origin", "https://oneuptime.com"),
        ("x-forwarded-for", "203.0.113.10"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
    ];
    let answers = json!({ "data": { "answers": {} } });

    let tight = FormRateLimit::new(
        Arc::new(InMemoryRateLimitStore::new()),
        FormRateLimitConfig {
            read_per_form_and_ip: 1,
            submit_per_form_and_ip: 1,
            ..FormRateLimitConfig::default()
        },
    );
    let (platform, store) = common::platform_parts();
    let state = Arc::new(platform.with_form_rate_limit(tight));
    let share_key = Uuid::new_v4().to_string();
    store.seed_form(open_form(&share_key));
    let router = common::router(state);
    let read = format!("/api/form/public/{share_key}");
    let submit = format!("{read}/submit");
    for (method, uri, message) in [
        (
            Method::GET,
            &read,
            "Too many requests. Please try again later.",
        ),
        (
            Method::POST,
            &submit,
            "Too many submissions from your network. Please wait a few minutes and try again.",
        ),
    ] {
        let first = send_json(&router, method.clone(), uri, &headers, &answers).await?;
        assert_eq!(first.status, StatusCode::OK, "{uri}");
        let refused = send_json(&router, method, uri, &headers, &answers).await?;
        assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{uri}");
        assert_eq!(refused.json()?["message"], message, "{uri}");
        assert!(refused.header("retry-after").is_some(), "{uri}");
    }

    let unreachable = FormRateLimit::new(
        Arc::new(UnreachableRateLimitStore),
        FormRateLimitConfig::default(),
    );
    let (platform, store) = common::platform_parts();
    let state = Arc::new(platform.with_form_rate_limit(unreachable));
    store.seed_form(open_form(&share_key));
    let router = common::router(state);
    let read_anyway = send(&router, Method::GET, &read, &headers, None).await?;
    assert_eq!(read_anyway.status, StatusCode::OK);
    let refused = send_json(&router, Method::POST, &submit, &headers, &answers).await?;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        refused.json()?["message"],
        "Submissions cannot be accepted right now. Please try again in a few minutes."
    );
    assert_eq!(refused.header("retry-after"), None);
    Ok(())
}

/// Node's answer for a form that is not there, is off, or is not on the
/// status page named (`FORM_NOT_AVAILABLE_MESSAGE`).
const FORM_NOT_AVAILABLE: &str =
    "This form is not available. It may have been turned off, or the link may be out of date.";

fn page_record(id: &str, project_id: &str, domain: Option<&str>) -> StatusPageRecord {
    StatusPageRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: "Page".to_string(),
        description: String::new(),
        domains: domain
            .map(|domain| vec![common::verified_domain(domain, None)])
            .unwrap_or_default(),
        is_public: false,
        is_archived: false,
        is_search_engine_indexing_enabled: false,
        master_password: Some(common::hashed("correct-horse")),
        sso_enabled: false,
        oidc_enabled: false,
        show_announcements: true,
        show_scheduled_maintenance_events: true,
        embedded_form_ids: Vec::new(),
        assets: BTreeMap::new(),
        ..StatusPageRecord::default()
    }
}

fn form_record(id: &str, project_id: &str, is_enabled: bool) -> FormRecord {
    FormRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        share_key: Uuid::new_v4().to_string(),
        title: format!("Form {id}"),
        description: String::new(),
        fields: Vec::new(),
        is_enabled,
        require_sign_in: false,
        ip_allowlist: Vec::new(),
        ..FormRecord::default()
    }
}

/// A GET of `uri` that came from `peer`, as the server's listener tells it.
async fn get_from(router: &Router, uri: &str, peer: Option<[u8; 4]>) -> TestResult<StatusCode> {
    let mut request = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())?;
    if let Some(peer) = peer {
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((peer, 4000))));
    }
    Ok(router.clone().oneshot(request).await?.status())
}

/// What is not there, or not the caller's, is answered in Node's words.
#[tokio::test]
async fn what_is_missing_is_answered_as_node_answers_it() -> TestResult {
    let (mut platform, store) = common::platform_parts();
    // `CookieUtil.setCookie`: Secure only over HTTPS.
    platform.config.http_protocol = "http".to_string();
    let state = Arc::new(platform);
    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    let on_page = Uuid::new_v4().to_string();
    let turned_off = Uuid::new_v4().to_string();
    let gone = Uuid::new_v4().to_string();

    let mut page = page_record(&page_id, &project_id, Some("status.acme.test"));
    page.embedded_form_ids = vec![on_page.clone(), turned_off.clone(), gone.clone()];
    store.seed_status_page(page);
    // A page an ID names that no cookie name can carry, and one that sends
    // its subscribers to a URL no header can carry.
    store.seed_status_page(page_record("bad\u{7f}id", &project_id, None));
    let broken_id = Uuid::new_v4().to_string();
    store.seed_status_page(page_record(&broken_id, &project_id, Some("x.test/\u{7f}")));
    store.seed_form(form_record(&on_page, &project_id, true));
    store.seed_form(form_record(&turned_off, &project_id, false));
    let mut guarded = form_record(&Uuid::new_v4().to_string(), &project_id, true);
    guarded.ip_allowlist = vec!["203.0.113.7".to_string()];
    let guarded_key = guarded.share_key.clone();
    store.seed_form(guarded);
    let router = common::router(Arc::clone(&state));

    // A page that is not there.
    let unknown = send(
        &router,
        Method::GET,
        &format!("/api/status-page/forms/{}", Uuid::new_v4()),
        &[],
        None,
    )
    .await?;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.json()?["message"], "Status Page not found");

    // The page is private: its forms are read by those who may read it, here with its master
    // password.
    let reader_cookie = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/master-password/{page_id}"),
        &[],
        &json!({ "password": "correct-horse" }),
    )
    .await?
    .header("set-cookie")
    .and_then(|cookie| cookie.split(';').next())
    .map(ToString::to_string)
    .ok_or("no master password cookie")?;
    let reader = [("cookie", reader_cookie.as_str())];

    // A page lists only its forms that are on; one that is off, gone or not
    // on the page is not available.
    let listed = send(
        &router,
        Method::GET,
        &format!("/api/status-page/forms/{page_id}"),
        &reader,
        None,
    )
    .await?
    .json()?;
    assert_eq!(listed["forms"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["forms"][0]["formId"], on_page.as_str());
    for form_id in [turned_off.as_str(), gone.as_str(), "not-on-the-page"] {
        let refused = send(
            &router,
            Method::GET,
            &format!("/api/status-page/forms/{page_id}/{form_id}"),
            &reader,
            None,
        )
        .await?;
        assert_eq!(refused.status, StatusCode::NOT_FOUND, "{form_id}");
        assert_eq!(refused.json()?["message"], FORM_NOT_AVAILABLE, "{form_id}");
    }
    // What says nothing of the answers is no submission, also of a form without questions.
    let submit = format!("/api/status-page/forms/{page_id}/{on_page}/submit");
    for body in [json!({}), json!({ "answers": { "note": "ok" } })] {
        let refused = send_json(&router, Method::POST, &submit, &reader, &body).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            refused.json()?["message"],
            FORM_SUBMISSION_BODY_MESSAGE,
            "{body}"
        );
    }
    let empty = json!({ "data": {} });
    let submitted = send_json(&router, Method::POST, &submit, &reader, &empty).await?;
    assert_eq!(submitted.status, StatusCode::OK);
    assert_eq!(submitted.json()?["reference"], "#1");

    // A form link or domain that names no form.
    for (uri, host) in [
        (
            format!("/api/form/public/{}/sign-in-state", Uuid::new_v4()),
            "oneuptime.test",
        ),
        (
            "/api/form/custom-domain/sign-in-state".to_string(),
            "nowhere.test",
        ),
    ] {
        let refused = send(&router, Method::GET, &uri, &[("host", host)], None).await?;
        assert_eq!(refused.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(refused.json()?["message"], FORM_NOT_AVAILABLE, "{uri}");
    }

    // A form with an allowlist takes the address the listener saw, and
    // refuses a request whose address cannot be told.
    let guarded_uri = format!("/api/form/public/{guarded_key}/sign-in-state");
    assert_eq!(
        get_from(&router, &guarded_uri, Some([203, 0, 113, 7])).await?,
        StatusCode::OK
    );
    for peer in [Some([198, 51, 100, 9]), None] {
        assert_eq!(
            get_from(&router, &guarded_uri, peer).await?,
            StatusCode::FORBIDDEN,
            "{peer:?}"
        );
    }
    let refused = send(&router, Method::GET, &guarded_uri, &[], None).await?;
    assert_eq!(
        refused.json()?["message"],
        "This form can only be opened from an allowed network."
    );

    // The master password's cookie, over HTTP, is not Secure; a page whose ID
    // no cookie name can carry fails rather than send a broken header.
    let signed_in = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/master-password/{page_id}"),
        &[],
        &json!({ "password": "correct-horse" }),
    )
    .await?;
    assert_eq!(signed_in.status, StatusCode::OK);
    let cookie = signed_in.header("set-cookie").ok_or("no cookie")?;
    assert!(
        cookie.ends_with("; Path=/; HttpOnly; SameSite=Lax"),
        "{cookie}"
    );
    let broken = send_json(
        &router,
        Method::POST,
        "/api/status-page/master-password/bad%7Fid",
        &[],
        &json!({ "password": "correct-horse" }),
    )
    .await?;
    assert_eq!(broken.status, StatusCode::INTERNAL_SERVER_ERROR);

    // An ACME token the domain's page does not hold, or a domain no page has.
    for host in ["status.acme.test", "elsewhere.test"] {
        let challenge = send(
            &router,
            Method::GET,
            "/api/status-page/.well-known/acme-challenge/unknown",
            &[("host", host)],
            None,
        )
        .await?;
        assert_eq!(challenge.status, StatusCode::NOT_FOUND, "{host}");
        assert_eq!(
            challenge.json()?["message"],
            "Challenge not found",
            "{host}"
        );
    }

    // A subscriber who unsubscribes through their own link.
    let sub_id = Uuid::new_v4().to_string();
    let token = format!(
        "{:032x}{:032x}",
        Uuid::new_v4().as_u128(),
        Uuid::new_v4().as_u128()
    );
    let subscriber = |id: &str, status_page_id: &str| StatusPageSubscriberRecord {
        id: id.to_string(),
        status_page_id: status_page_id.to_string(),
        project_id: project_id.clone(),
        subscriber_email: Some("sub@acme.test".to_string()),
        unsubscribe_token: token.clone(),
        is_confirmed: true,
        is_unsubscribed: false,
        subscribed_resource_ids: vec!["res-1".to_string()],
    };
    state
        .store
        .upsert_subscriber(subscriber(&sub_id, &page_id))
        .await?;
    let updated = send_json(
        &router,
        Method::PUT,
        &format!("/api/status-page/update-subscription/{page_id}/{sub_id}/{token}"),
        &[],
        &json!({ "isUnsubscribed": true }),
    )
    .await?;
    assert_eq!(updated.status, StatusCode::OK);
    let kept = state
        .store
        .get_subscriber(&sub_id)
        .await?
        .ok_or("no subscriber")?;
    assert!(kept.is_unsubscribed);
    assert_eq!(kept.subscribed_resource_ids, vec!["res-1".to_string()]);

    // An old unsubscribe link sends its subscriber to their page's own
    // unsubscribe page, at the address the page's domains give - whether or
    // not the page is still there - written as Express writes a Location;
    // a link of nobody's is out of date. Neither is kept by a cache.
    let orphan = Uuid::new_v4().to_string();
    let orphan_page = Uuid::new_v4().to_string();
    state
        .store
        .upsert_subscriber(subscriber(&orphan, &orphan_page))
        .await?;
    let stranded = Uuid::new_v4().to_string();
    state
        .store
        .upsert_subscriber(subscriber(&stranded, &broken_id))
        .await?;
    let no_cache = |response: &common::HttpResponse| {
        (
            response.header("cache-control").map(str::to_string),
            response.header("pragma").map(str::to_string),
            response.header("expires").map(str::to_string),
        )
    };
    let not_cached = (
        Some("no-store, no-cache, must-revalidate".to_string()),
        Some("no-cache".to_string()),
        Some("0".to_string()),
    );
    for (id, location) in [
        (
            sub_id.clone(),
            format!("https://status.acme.test/unsubscribe/{sub_id}"),
        ),
        (
            orphan.clone(),
            format!(
                "http://{}/status-page/{orphan_page}/unsubscribe/{orphan}",
                state.config.host
            ),
        ),
        (
            stranded.clone(),
            format!("https://x.test/%7F/unsubscribe/{stranded}"),
        ),
    ] {
        let old = send(
            &router,
            Method::GET,
            &format!("/api/status-page-subscriber/unsubscribe/{id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(old.status, StatusCode::FOUND, "{id}");
        assert_eq!(old.header("location"), Some(location.as_str()), "{id}");
        assert_eq!(no_cache(&old), not_cached, "{id}");
    }
    for id in [Uuid::new_v4().to_string(), "not-a-subscriber".to_string()] {
        let old = send(
            &router,
            Method::GET,
            &format!("/api/status-page-subscriber/unsubscribe/{id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(old.status, StatusCode::NOT_FOUND, "{id}");
        assert_eq!(old.text()?, OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML, "{id}");
        assert_eq!(old.header("content-type"), Some("text/html; charset=utf-8"));
        assert_eq!(no_cache(&old), not_cached, "{id}");
    }

    // A member who may not read announcements finds no attachment of theirs.
    let refused = send(
        &router,
        Method::GET,
        &format!("/api/status-page-announcement/attachment/{project_id}/ann-1/f-1"),
        &member_headers("monitor-reader", &project_id, "ReadProjectMonitor"),
        None,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::NOT_FOUND);
    assert_eq!(refused.json()?["message"], "Attachment not found");

    // Node has no route that moves an event between states: its states
    // change through the event's own record.
    let moved = send_json(
        &router,
        Method::POST,
        &format!("/api/scheduled-maintenance/{}/transition", Uuid::new_v4()),
        &user_headers("owner", &project_id),
        &json!({ "stage": "ongoing" }),
    )
    .await?;
    assert_eq!(moved.status, StatusCode::NOT_FOUND);
    Ok(())
}

fn file_of(project_id: &str, name: &str, file_type: &str, bytes: &[u8]) -> StoredFile {
    StoredFile {
        id: Uuid::new_v4().to_string(),
        project_id: Some(project_id.to_string()),
        name: name.to_string(),
        file_type: file_type.to_string(),
        bytes: bytes.to_vec(),
    }
}

fn holder_of(
    owner: AttachmentOwner,
    project_id: &str,
    file_ids: &[&str],
    status_page_ids: &[&str],
) -> AttachmentHolder {
    AttachmentHolder {
        id: Uuid::new_v4().to_string(),
        owner,
        project_id: project_id.to_string(),
        file_ids: file_ids.iter().map(ToString::to_string).collect(),
        status_page_ids: status_page_ids.iter().map(ToString::to_string).collect(),
        show_at: None,
        scheduled_maintenance_id: None,
        is_published: true,
    }
}

/// The attachment routes serve the file a record holds, of the record's
/// own project, as Node's `sendFileResponse` sends it (#13962): the file's
/// bytes under its safe type, shown or downloaded, one range of it when
/// asked, never kept by a cache - and nothing for a file the record does
/// not hold, one of another project, or a record the reader cannot see.
async fn attachments_are_served_as_node_serves_them() -> TestResult {
    let (state, store) = common::twin_platform();
    let project_id = Uuid::new_v4().to_string();
    let other_project = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    let hidden_page = Uuid::new_v4().to_string();
    let now = Utc::now();
    let mut page = page_record(&page_id, &project_id, None);
    page.is_public = true;
    page.master_password = None;
    page.show_announcements = true;
    page.show_scheduled_maintenance_events = true;
    store.seed_status_page(page).await?;
    let mut quiet = page_record(&hidden_page, &project_id, None);
    quiet.is_public = true;
    quiet.master_password = None;
    quiet.show_announcements = false;
    quiet.show_scheduled_maintenance_events = false;
    store.seed_status_page(quiet).await?;

    let picture = file_of(&project_id, "chart.png", "image/png", b"0123456789");
    let report = file_of(&project_id, "Q3 report.pdf", "application/pdf", b"%PDF-1.7");
    let script = file_of(&project_id, "page.html", "text/html", b"<script>");
    let foreign = file_of(&other_project, "theirs.png", "image/png", b"theirs");
    for file in [&picture, &report, &script, &foreign] {
        store.seed_file(file.clone()).await?;
    }
    let mut announcement = holder_of(
        AttachmentOwner::StatusPageAnnouncement,
        &project_id,
        &[&picture.id, &report.id, &script.id, &foreign.id],
        &[&page_id, &hidden_page],
    );
    announcement.show_at = Some(now - Duration::minutes(5));
    let mut upcoming = announcement.clone();
    upcoming.id = Uuid::new_v4().to_string();
    upcoming.show_at = Some(now + Duration::hours(1));
    let elsewhere = holder_of(
        AttachmentOwner::StatusPageAnnouncement,
        &other_project,
        &[&foreign.id],
        &[],
    );
    let maintenance = ScheduledMaintenanceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.clone(),
        status_page_ids: vec![page_id.clone(), hidden_page.clone()],
        is_visible_on_status_page: true,
        ..ScheduledMaintenanceRecord::default()
    };
    let mut unannounced = maintenance.clone();
    unannounced.id = Uuid::new_v4().to_string();
    unannounced.publish_on_status_page_at = Some(now + Duration::hours(1));
    let mut public_note = holder_of(
        AttachmentOwner::ScheduledMaintenancePublicNote,
        &project_id,
        &[&picture.id],
        &[],
    );
    public_note.scheduled_maintenance_id = Some(maintenance.id.clone());
    let mut draft = public_note.clone();
    draft.id = Uuid::new_v4().to_string();
    draft.is_published = false;
    let mut later_note = public_note.clone();
    later_note.id = Uuid::new_v4().to_string();
    later_note.scheduled_maintenance_id = Some(unannounced.id.clone());
    let mut internal_note = holder_of(
        AttachmentOwner::ScheduledMaintenanceInternalNote,
        &project_id,
        &[&report.id],
        &[],
    );
    internal_note.scheduled_maintenance_id = Some(maintenance.id.clone());
    // Events before the notes on them.
    store
        .seed_scheduled_maintenance(maintenance.clone())
        .await?;
    store
        .seed_scheduled_maintenance(unannounced.clone())
        .await?;
    for holder in [
        &announcement,
        &upcoming,
        &elsewhere,
        &public_note,
        &draft,
        &later_note,
        &internal_note,
    ] {
        store.seed_attachment_holder(holder.clone()).await?;
    }
    let router = common::router(Arc::clone(&state));
    let owner = user_headers("attachment-owner", &project_id);

    // A picture is shown in the page, under Node's file headers.
    let shown = send(
        &router,
        Method::GET,
        &format!(
            "/api/status-page-announcement/attachment/{project_id}/{}/{}",
            announcement.id, picture.id
        ),
        &owner,
        None,
    )
    .await?;
    assert_eq!(shown.status, StatusCode::OK);
    assert_eq!(shown.body, b"0123456789");
    for (name, value) in [
        ("content-type", "image/png"),
        (
            "content-disposition",
            "inline; filename=\"chart.png\"; filename*=UTF-8''chart.png",
        ),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "sandbox; script-src 'none'; object-src 'none'; frame-ancestors 'none'",
        ),
        ("x-frame-options", "DENY"),
        ("accept-ranges", "bytes"),
        ("cache-control", "no-store, no-cache, must-revalidate"),
        ("pragma", "no-cache"),
        ("expires", "0"),
    ] {
        assert_eq!(shown.header(name), Some(value), "{name}");
    }

    // One range of it, and a range it cannot give.
    let ranged = [("range", "bytes=2-4")];
    let part = send(
        &router,
        Method::GET,
        &format!(
            "/api/status-page-announcement/attachment/{project_id}/{}/{}",
            announcement.id, picture.id
        ),
        &[owner.as_slice(), ranged.as_slice()].concat(),
        None,
    )
    .await?;
    assert_eq!(part.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.body, b"234");
    assert_eq!(part.header("content-range"), Some("bytes 2-4/10"));
    let beyond = [("range", "bytes=10-")];
    let refused = send(
        &router,
        Method::GET,
        &format!(
            "/api/status-page-announcement/attachment/{project_id}/{}/{}",
            announcement.id, picture.id
        ),
        &[owner.as_slice(), beyond.as_slice()].concat(),
        None,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(refused.header("content-range"), Some("bytes */10"));

    // A document is downloaded; a page is sent as bytes, never as a page.
    for (file, file_type, disposition) in [
        (
            &report,
            "application/pdf",
            "attachment; filename=\"Q3_report.pdf\"; filename*=UTF-8''Q3%20report.pdf",
        ),
        (
            &script,
            "application/octet-stream",
            "attachment; filename=\"page.html\"; filename*=UTF-8''page.html",
        ),
    ] {
        let sent = send(
            &router,
            Method::GET,
            &format!(
                "/api/status-page-announcement/attachment/{project_id}/{}/{}",
                announcement.id, file.id
            ),
            &owner,
            None,
        )
        .await?;
        assert_eq!(sent.status, StatusCode::OK, "{}", file.name);
        assert_eq!(sent.header("content-type"), Some(file_type));
        assert_eq!(sent.header("content-disposition"), Some(disposition));
    }

    // Each note's files, by the note's own route.
    for (route, note, file) in [
        ("scheduled-maintenance-public-note", &public_note, &picture),
        (
            "scheduled-maintenance-internal-note",
            &internal_note,
            &report,
        ),
    ] {
        let sent = send(
            &router,
            Method::GET,
            &format!(
                "/api/{route}/attachment/{project_id}/{}/{}",
                note.id, file.id
            ),
            &owner,
            None,
        )
        .await?;
        assert_eq!(sent.status, StatusCode::OK, "{route}");
        assert_eq!(sent.body, file.bytes, "{route}");
    }

    // Nothing for: a file of another project, a file the record does not
    // hold, a record of another project read through this one, a note read
    // by the other kind's route, or IDs that are not IDs.
    let other_member = user_headers("attachment-owner", &other_project);
    for (uri, headers) in [
        (
            format!(
                "/api/status-page-announcement/attachment/{project_id}/{}/{}",
                announcement.id, foreign.id
            ),
            &owner,
        ),
        (
            format!(
                "/api/scheduled-maintenance-public-note/attachment/{project_id}/{}/{}",
                public_note.id, report.id
            ),
            &owner,
        ),
        (
            format!(
                "/api/status-page-announcement/attachment/{project_id}/{}/{}",
                elsewhere.id, foreign.id
            ),
            &owner,
        ),
        (
            format!(
                "/api/status-page-announcement/attachment/{other_project}/{}/{}",
                announcement.id, picture.id
            ),
            &other_member,
        ),
        (
            format!(
                "/api/scheduled-maintenance-internal-note/attachment/{project_id}/{}/{}",
                public_note.id, picture.id
            ),
            &owner,
        ),
        (
            format!(
                "/api/scheduled-maintenance-internal-note/attachment/{project_id}/{}/not-a-file",
                internal_note.id
            ),
            &owner,
        ),
    ] {
        let missing = send(&router, Method::GET, &uri, headers, None).await?;
        assert_eq!(missing.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(missing.json()?["message"], "Attachment not found", "{uri}");
    }

    // On the status page: the files of an announcement it shows already,
    // and of a published note of an event it shows.
    for uri in [
        format!(
            "/api/status-page/status-page-announcement/attachment/{page_id}/{}/{}",
            announcement.id, picture.id
        ),
        format!(
            "/api/status-page/scheduled-maintenance-public-note/attachment/{page_id}/{}/{}/{}",
            maintenance.id, public_note.id, picture.id
        ),
    ] {
        let shown = send(&router, Method::GET, &uri, &[], None).await?;
        assert_eq!(shown.status, StatusCode::OK, "{uri}");
        assert_eq!(shown.body, b"0123456789", "{uri}");
    }
    // Nothing for: an announcement still to come, one on a page that shows
    // none, a file of another project, a note not published, a note of an
    // event not yet on the page or of another event, an event on a page
    // that shows none, or IDs that are not IDs.
    for uri in [
        format!(
            "/api/status-page/status-page-announcement/attachment/{page_id}/{}/{}",
            upcoming.id, picture.id
        ),
        format!(
            "/api/status-page/status-page-announcement/attachment/{hidden_page}/{}/{}",
            announcement.id, picture.id
        ),
        format!(
            "/api/status-page/status-page-announcement/attachment/{page_id}/{}/{}",
            announcement.id, foreign.id
        ),
        format!(
            "/api/status-page/status-page-announcement/attachment/{page_id}/{}/{}",
            elsewhere.id, foreign.id
        ),
        format!(
            "/api/status-page/scheduled-maintenance-public-note/attachment/{page_id}/{}/{}/{}",
            maintenance.id, draft.id, picture.id
        ),
        format!(
            "/api/status-page/scheduled-maintenance-public-note/attachment/{page_id}/{}/{}/{}",
            unannounced.id, later_note.id, picture.id
        ),
        format!(
            "/api/status-page/scheduled-maintenance-public-note/attachment/{page_id}/{}/{}/{}",
            unannounced.id, public_note.id, picture.id
        ),
        format!(
            "/api/status-page/scheduled-maintenance-public-note/attachment/{hidden_page}/{}/{}/{}",
            maintenance.id, public_note.id, picture.id
        ),
        format!(
            "/api/status-page/scheduled-maintenance-public-note/attachment/{page_id}/{}/{}/x",
            maintenance.id, public_note.id
        ),
        format!(
            "/api/status-page/status-page-announcement/attachment/{page_id}/{}/x",
            announcement.id
        ),
    ] {
        let missing = send(&router, Method::GET, &uri, &[], None).await?;
        assert_eq!(missing.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(missing.json()?["message"], "Attachment not found", "{uri}");
    }

    // Incident attachment routes now enforce full visibility & ownership checks and
    // answer 404 "Attachment not found" for unknown incidents/notes/files (#14031).
    let incident = Uuid::new_v4();
    let note = Uuid::new_v4();
    let file = Uuid::new_v4();
    for uri in [
        format!("/api/status-page/incident-public-note/attachment/{page_id}/{incident}/{note}/{file}"),
        format!("/api/status-page/incident-episode-public-note/attachment/{page_id}/{incident}/{note}/{file}"),
        format!("/api/status-page/incident/postmortem/attachment/{page_id}/{incident}/{file}"),
    ] {
        let missing = send(&router, Method::GET, &uri, &[], None).await?;
        assert_eq!(missing.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(missing.json()?["message"], "Attachment not found", "{uri}");
    }
    Ok(())
}

/// A signed-in private status page user presenting `user-token-{pageId}` can
/// read private status page routes (including when a master password is also
/// configured), while unseeded/revoked, expired, or wrong-purpose session
/// cookies are rejected with 401 (#14443).
#[tokio::test]
async fn a_private_status_page_accepts_signed_in_private_user_session_cookie() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    let session_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();

    store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Private Portal".to_string(),
        is_public: false,
        master_password: Some(common::hashed("correct-horse")),
        ..StatusPageRecord::default()
    });

    let router = common::router(Arc::clone(&state));
    let uri = format!("/api/status-page/summary/{page_id}");

    // Without any cookie: 401.
    let unauth = send(&router, Method::GET, &uri, &[], None).await?;
    assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);

    let now = state.config.now().timestamp();
    let valid_token = ou_crypto::sign_hs256_jwt(
        &json!({
            "userId": user_id,
            "email": "reader@acme.test",
            "statusPageId": page_id,
            "sessionId": session_id,
            "purpose": "status-page-session",
            "iat": now,
            "exp": now + 900,
        }),
        &state.config.token_signing_key,
    )?;
    let valid_cookie = format!("user-token-{page_id}={valid_token}");

    // Signed token whose session is NOT active in the store (revoked/unknown): 401.
    let revoked = send(
        &router,
        Method::GET,
        &uri,
        &[("cookie", &valid_cookie)],
        None,
    )
    .await?;
    assert_eq!(revoked.status, StatusCode::UNAUTHORIZED);

    // Seed active session -> 200 OK even without master password cookie!
    store.seed_status_page_private_session(&page_id, &session_id, &user_id, "reader@acme.test");
    let ok = send(
        &router,
        Method::GET,
        &uri,
        &[("cookie", &valid_cookie)],
        None,
    )
    .await?;
    assert_eq!(ok.status, StatusCode::OK);

    // Expired token -> 401.
    let expired_token = ou_crypto::sign_hs256_jwt(
        &json!({
            "userId": user_id,
            "statusPageId": page_id,
            "sessionId": session_id,
            "purpose": "status-page-session",
            "iat": now - 1000,
            "exp": now - 10,
        }),
        &state.config.token_signing_key,
    )?;
    let expired_cookie = format!("user-token-{page_id}={expired_token}");
    let exp_resp = send(
        &router,
        Method::GET,
        &uri,
        &[("cookie", &expired_cookie)],
        None,
    )
    .await?;
    assert_eq!(exp_resp.status, StatusCode::UNAUTHORIZED);

    // Wrong purpose (`status-page-session-sign-out`) -> 401.
    let wrong_purpose = ou_crypto::sign_hs256_jwt(
        &json!({
            "userId": user_id,
            "statusPageId": page_id,
            "sessionId": session_id,
            "purpose": "status-page-session-sign-out",
            "iat": now,
            "exp": now + 900,
        }),
        &state.config.token_signing_key,
    )?;
    let wrong_cookie = format!("user-token-{page_id}={wrong_purpose}");
    let wrong_resp = send(
        &router,
        Method::GET,
        &uri,
        &[("cookie", &wrong_cookie)],
        None,
    )
    .await?;
    assert_eq!(wrong_resp.status, StatusCode::UNAUTHORIZED);

    Ok(())
}

#[tokio::test]
async fn status_page_public_api_shapes_caching_and_badge_parity() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();

    let mut assets = BTreeMap::new();
    assets.insert("logo".to_string(), b"WEBPBYTES".to_vec());
    let mut asset_file_types = BTreeMap::new();
    asset_file_types.insert("logo".to_string(), "image/webp".to_string());

    store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Internal Name".to_string(),
        page_title: Some("Public Cloud Status".to_string()),
        description: "Fallback desc".to_string(),
        page_description: Some("Real-time public status".to_string()),
        default_language: Some("en".to_string()),
        theme: Some("Dark".to_string()),
        visual_theme: Some("Bold".to_string()),
        domains: vec![
            common::verified_domain("status.verified.test", None),
            StatusPageDomainRecord {
                full_domain: "status.unverified.test".to_string(),
                cname_verification_token: "tok".to_string(),
                is_cname_verified: false,
                is_ssl_provisioned: false,
                is_custom_certificate: false,
            },
        ],
        is_public: true,
        is_archived: false,
        is_search_engine_indexing_enabled: true,
        sso_enabled: true,
        oidc_enabled: true,
        sso_providers: vec![json!({ "_id": "sso-1", "name": "Okta", "description": "SAML" })],
        oidc_providers: vec![json!({ "_id": "oidc-1", "name": "Entra", "description": "OIDC" })],
        assets,
        asset_file_types,
        ..StatusPageRecord::default()
    });
    store.seed_status_page_badge(&page_id, Some("badge-secret"));
    store.seed_status_page_content(
        &page_id,
        StatusPageContent {
            overall_status: "Degraded".to_string(),
            uptime_percentage: 99.5,
            resources: vec![json!({ "_id": "res-1", "displayName": "API" })],
            incidents: vec![],
            episodes: vec![],
            scheduled_maintenances: vec![],
            announcements: vec![],
        },
    );

    let router = common::router(Arc::clone(&state));

    // 1. SEO returns pageTitle/pageDescription/theme/visualTheme/defaultLanguage + ETag.
    let seo = send(
        &router,
        Method::GET,
        &format!("/api/status-page/seo/{page_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(seo.status, StatusCode::OK);
    let seo_json = seo.json()?;
    assert_eq!(seo_json["_id"], page_id);
    assert_eq!(seo_json["title"], "Public Cloud Status");
    assert_eq!(seo_json["description"], "Real-time public status");
    assert_eq!(seo_json["theme"], "Dark");
    assert_eq!(seo_json["visualTheme"], "Bold");
    assert_eq!(seo_json["defaultLanguage"], "en");

    // 2. Dynamic image Content-Type (image/webp), ETag, nosniff, CSP, and 304 Not Modified.
    let logo = send(
        &router,
        Method::GET,
        &format!("/api/status-page/logo/{page_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(logo.status, StatusCode::OK);
    assert_eq!(logo.header("content-type"), Some("image/webp"));
    assert_eq!(logo.header("x-content-type-options"), Some("nosniff"));
    assert!(logo.header("content-security-policy").is_some());
    let logo_etag = logo.header("etag").ok_or("logo ETag")?.to_string();
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/logo/{page_id}"),
            &[("if-none-match", &logo_etag)],
            None
        )
        .await?
        .status,
        StatusCode::NOT_MODIFIED
    );

    // 3. Badge returns colored 150x20 SVG with 30s Cache-Control, ETag, 304, nosniff, and sandbox CSP.
    let badge_uri = format!("/api/status-page/badge/{page_id}?token=badge-secret");
    let badge = send(&router, Method::GET, &badge_uri, &[], None).await?;
    assert_eq!(badge.status, StatusCode::OK);
    assert_eq!(
        badge.header("cache-control"),
        Some("public, max-age=30, stale-while-revalidate=60")
    );
    assert_eq!(badge.header("x-content-type-options"), Some("nosniff"));
    let badge_etag = badge.header("etag").ok_or("badge ETag")?.to_string();
    let svg = badge.text()?;
    assert!(svg.contains("width=\"150\"") && svg.contains("height=\"20\""));
    assert!(svg.contains("Degraded"));
    assert_eq!(
        send(
            &router,
            Method::GET,
            &badge_uri,
            &[("if-none-match", &badge_etag)],
            None
        )
        .await?
        .status,
        StatusCode::NOT_MODIFIED
    );

    // 4. SSO, OIDC, and Resources return `{ data, count, limit, skip }`.
    let sso = send(
        &router,
        Method::POST,
        &format!("/api/status-page/sso/{page_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(sso.status, StatusCode::OK);
    let sso_json = sso.json()?;
    assert_eq!(sso_json["count"], 1);
    assert_eq!(sso_json["data"][0]["name"], "Okta");

    let oidc = send(
        &router,
        Method::POST,
        &format!("/api/status-page/oidc/{page_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(oidc.status, StatusCode::OK);
    let oidc_json = oidc.json()?;
    assert_eq!(oidc_json["count"], 1);
    assert_eq!(oidc_json["data"][0]["name"], "Entra");

    // 5. Uptime rejects ranges > 90 days or start > end with 400.
    let bad_range = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/uptime/{page_id}"),
        &[],
        &json!({
            "startDate": "2025-01-01T00:00:00Z",
            "endDate": "2026-01-01T00:00:00Z"
        }),
    )
    .await?;
    assert_eq!(bad_range.status, StatusCode::BAD_REQUEST);

    // 6. Domain lookup requires verified CNAME and returns 400 when missing/unverified.
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/status-page/domain",
            &[],
            &json!({ "domain": "status.verified.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/status-page/domain",
            &[],
            &json!({ "domain": "status.unverified.test" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    Ok(())
}

/// Regression test for `#16562` (`R3-T3-02`): scheduled-maintenance public and
/// internal note attachment downloads must enforce `ScheduledMaintenance`
/// `@AccessControlColumn("labels")` and `@OwnedThrough` RBAC via caller `PgService`.
#[tokio::test]
async fn maintenance_note_attachments_enforce_label_and_owned_through_rbac_pg() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let project_id = Uuid::new_v4();
    let label_a = Uuid::new_v4();
    let label_b = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let maint_a = Uuid::new_v4();
    let maint_b = Uuid::new_v4();
    let pub_note_a = Uuid::new_v4();
    let pub_note_b = Uuid::new_v4();
    let int_note_a = Uuid::new_v4();
    let int_note_b = Uuid::new_v4();
    let file_a = Uuid::new_v4();
    let file_b = Uuid::new_v4();
    let owner_user = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Maint Att RBAC', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("maint-att-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'owner@acme.test', 'Owner', $2, NOW(), NOW())"#,
    )
    .bind(owner_user)
    .bind(format!("u-{}", owner_user.simple()))
    .execute(&pool)
    .await?;

    for (lid, name) in [(label_a, "Label A"), (label_b, "Label B")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#2563eb', NOW(), NOW())"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(format!("lbl-{}", lid.simple()))
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState"
           ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Scheduled', 'scheduled', '#2563eb', 1, true, NOW(), NOW())"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    for (mid, num, title, lid) in [
        (maint_a, 1_i32, "Maint A", label_a),
        (maint_b, 2_i32, "Maint B", label_b),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance"
               ("_id", "version", "projectId", "title", "slug", "startsAt", "endsAt",
                "currentScheduledMaintenanceStateId", "scheduledMaintenanceNumber",
                "scheduledMaintenanceNumberWithPrefix", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW() + INTERVAL '1 hour', $5, $6, $7, NOW(), NOW())"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(title)
        .bind(format!("sm-{}", mid.simple()))
        .bind(state_id)
        .bind(num)
        .bind(format!("SM-{num}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceLabel" ("scheduledMaintenanceId", "labelId")
               VALUES ($1, $2)"#,
        )
        .bind(mid)
        .bind(lid)
        .execute(&pool)
        .await?;
    }

    // Make `owner_user` an owner ONLY of `maint_a` (not `maint_b`).
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceOwnerUser"
           ("_id", "version", "projectId", "scheduledMaintenanceId", "userId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(maint_a)
    .bind(owner_user)
    .execute(&pool)
    .await?;

    for (fid, name, bytes) in [
        (file_a, "a.txt", b"secret-a".as_slice()),
        (file_b, "b.txt", b"secret-b".as_slice()),
    ] {
        sqlx::query(
            r#"INSERT INTO "File"
               ("_id", "version", "projectId", "name", "fileType", "file", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'text/plain', $4, $5, NOW(), NOW())"#,
        )
        .bind(fid)
        .bind(project_id)
        .bind(name)
        .bind(bytes)
        .bind(format!("f-{}", fid.simple()))
        .execute(&pool)
        .await?;
    }

    for (nid, mid, fid) in [(pub_note_a, maint_a, file_a), (pub_note_b, maint_b, file_b)] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenancePublicNote"
               ("_id", "version", "projectId", "scheduledMaintenanceId", "note", "postedAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'public note', NOW(), NOW(), NOW())"#,
        )
        .bind(nid)
        .bind(project_id)
        .bind(mid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenancePublicNoteFile" ("scheduledMaintenancePublicNoteId", "fileId")
               VALUES ($1, $2)"#,
        )
        .bind(nid)
        .bind(fid)
        .execute(&pool)
        .await?;
    }

    for (nid, mid, fid) in [(int_note_a, maint_a, file_a), (int_note_b, maint_b, file_b)] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceInternalNote"
               ("_id", "version", "projectId", "scheduledMaintenanceId", "note", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'internal note', NOW(), NOW())"#,
        )
        .bind(nid)
        .bind(project_id)
        .bind(mid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceInternalNoteFile" ("scheduledMaintenanceInternalNoteId", "fileId")
               VALUES ($1, $2)"#,
        )
        .bind(nid)
        .bind(fid)
        .execute(&pool)
        .await?;
    }

    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let state = Arc::new(
        PlatformDomainState::for_server(
            config,
            store,
            Arc::new(InMemoryRateLimitStore::new()),
            Arc::new(LocalCacheBackend::new(64)),
            ModelEventEmitters::recording(),
            &EnvSource::default(),
        )
        .with_hooked_service(service),
    );
    let router = common::router(state);
    let pid = project_id.to_string();

    // 1. Label-A-restricted caller: allowed on maint_a notes, denied (404) on maint_b notes!
    let label_a_user = Uuid::new_v4().to_string();
    let label_a_headers = common::member_with_grants(
        &label_a_user,
        &pid,
        &[
            ("ReadProjectScheduledMaintenance", &[label_a.to_string()]),
            ("ReadScheduledMaintenancePublicNote", &[]),
            ("ReadScheduledMaintenanceInternalNote", &[]),
        ],
    );
    for (route, note_ok, file_ok, note_denied, file_denied) in [
        (
            "scheduled-maintenance-public-note",
            pub_note_a,
            file_a,
            pub_note_b,
            file_b,
        ),
        (
            "scheduled-maintenance-internal-note",
            int_note_a,
            file_a,
            int_note_b,
            file_b,
        ),
    ] {
        let ok = send(
            &router,
            Method::GET,
            &format!("/api/{route}/attachment/{pid}/{note_ok}/{file_ok}"),
            &label_a_headers,
            None,
        )
        .await?;
        assert_eq!(ok.status, StatusCode::OK, "label-A allowed on {route}");
        assert_eq!(ok.body, b"secret-a");

        let denied = send(
            &router,
            Method::GET,
            &format!("/api/{route}/attachment/{pid}/{note_denied}/{file_denied}"),
            &label_a_headers,
            None,
        )
        .await?;
        assert_eq!(
            denied.status,
            StatusCode::NOT_FOUND,
            "label-A MUST NOT read label-B attachment on {route}"
        );
        assert_eq!(denied.json()?["message"], "Attachment not found");
    }

    // 2. Owned-scoped caller (`owner_user`): owns maint_a, does NOT own maint_b!
    let owner_uid = owner_user.to_string();
    common::auth_resolver().add_project(ProjectAuthState {
        project_id: pid.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    common::auth_resolver().set_user_tenant_permissions(
        &owner_uid,
        &pid,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission {
                    scope: Some(PermissionScope::Owned),
                    ..UserPermission::allow("ReadProjectScheduledMaintenance")
                },
                UserPermission {
                    scope: Some(PermissionScope::Owned),
                    ..UserPermission::allow("ReadScheduledMaintenancePublicNote")
                },
                UserPermission {
                    scope: Some(PermissionScope::Owned),
                    ..UserPermission::allow("ReadScheduledMaintenanceInternalNote")
                },
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let owned_headers = vec![
        ("authorization", common::bearer(&owner_uid)),
        ("tenantid", pid.as_str()),
    ];
    for (route, note_ok, file_ok, note_denied, file_denied) in [
        (
            "scheduled-maintenance-public-note",
            pub_note_a,
            file_a,
            pub_note_b,
            file_b,
        ),
        (
            "scheduled-maintenance-internal-note",
            int_note_a,
            file_a,
            int_note_b,
            file_b,
        ),
    ] {
        let ok = send(
            &router,
            Method::GET,
            &format!("/api/{route}/attachment/{pid}/{note_ok}/{file_ok}"),
            &owned_headers,
            None,
        )
        .await?;
        assert_eq!(ok.status, StatusCode::OK, "owner allowed on {route}");

        let denied = send(
            &router,
            Method::GET,
            &format!("/api/{route}/attachment/{pid}/{note_denied}/{file_denied}"),
            &owned_headers,
            None,
        )
        .await?;
        assert_eq!(
            denied.status,
            StatusCode::NOT_FOUND,
            "owned-scoped caller MUST NOT read unowned maintenance attachment on {route}"
        );
    }

    Ok(())
}

async fn private_status_page_reads_accept_authorized_api_keys() -> TestResult {
    let (state, store) = common::twin_platform();
    let project_id = Uuid::new_v4().to_string();
    let other_project_id = Uuid::new_v4().to_string();
    let label_a = Uuid::new_v4().to_string();
    let label_b = Uuid::new_v4().to_string();
    let sign_in_page = Uuid::new_v4().to_string();
    let pw_page = Uuid::new_v4().to_string();
    let unlabelled_page = Uuid::new_v4().to_string();
    let ip_page = Uuid::new_v4().to_string();
    let archived_page = Uuid::new_v4().to_string();
    let public_page = Uuid::new_v4().to_string();
    let embedded_form_id = Uuid::new_v4().to_string();
    let custom_domain = format!("private-{}.status.test", sign_in_page.replace('-', ""));
    let sign_in_inc_id = Uuid::new_v4().to_string();
    let sign_in_ep_id = Uuid::new_v4().to_string();
    let sign_in_sm_item_id = Uuid::new_v4().to_string();
    let pw_inc_id = Uuid::new_v4().to_string();
    let pw_ep_id = Uuid::new_v4().to_string();
    let pw_sm_item_id = Uuid::new_v4().to_string();
    let blocked_project_id = Uuid::new_v4().to_string();
    let blocked_project_page = Uuid::new_v4().to_string();
    let sm_id = Uuid::new_v4().to_string();
    let note_id = Uuid::new_v4().to_string();
    let file_id = Uuid::new_v4().to_string();

    store
        .seed_form(FormRecord {
            id: embedded_form_id.clone(),
            project_id: project_id.clone(),
            share_key: Uuid::new_v4().to_string(),
            title: "Private Intake".to_string(),
            is_enabled: true,
            ..FormRecord::default()
        })
        .await?;

    let content_with = |inc: &str, ep: &str, sm: &str| StatusPageContent {
        overall_status: "Operational".to_string(),
        resources: vec![json!({ "name": "API" })],
        incidents: vec![json!({ "id": inc, "title": "API latency" })],
        episodes: vec![json!({ "id": ep, "title": "Latency episode" })],
        scheduled_maintenances: vec![json!({ "id": sm, "title": "DB upgrade" })],
        ..StatusPageContent::default()
    };

    for (record, content) in [
        (
            StatusPageRecord {
                id: sign_in_page.clone(),
                project_id: project_id.clone(),
                name: "Private Sign-In".to_string(),
                is_public: false,
                show_announcements: true,
                show_scheduled_maintenance_events: true,
                domains: vec![common::verified_domain(&custom_domain, None)],
                label_ids: vec![label_a.clone()],
                embedded_form_ids: vec![embedded_form_id.clone()],
                ..StatusPageRecord::default()
            },
            content_with(&sign_in_inc_id, &sign_in_ep_id, &sign_in_sm_item_id),
        ),
        (
            StatusPageRecord {
                id: pw_page.clone(),
                project_id: project_id.clone(),
                name: "Private Master Password".to_string(),
                is_public: false,
                master_password: Some(common::hashed("secret-pass")),
                show_announcements: true,
                show_scheduled_maintenance_events: true,
                label_ids: vec![label_b.clone()],
                ..StatusPageRecord::default()
            },
            content_with(&pw_inc_id, &pw_ep_id, &pw_sm_item_id),
        ),
        (
            StatusPageRecord {
                id: unlabelled_page.clone(),
                project_id: project_id.clone(),
                name: "Private Unlabelled".to_string(),
                is_public: false,
                ..StatusPageRecord::default()
            },
            StatusPageContent::default(),
        ),
        (
            StatusPageRecord {
                id: ip_page.clone(),
                project_id: project_id.clone(),
                name: "Private IP Allowlist".to_string(),
                is_public: false,
                ip_allowlist: vec!["203.0.113.7".to_string()],
                ..StatusPageRecord::default()
            },
            StatusPageContent::default(),
        ),
        (
            StatusPageRecord {
                id: archived_page.clone(),
                project_id: project_id.clone(),
                name: "Archived Private".to_string(),
                is_public: false,
                is_archived: true,
                ..StatusPageRecord::default()
            },
            StatusPageContent::default(),
        ),
        (
            StatusPageRecord {
                id: blocked_project_page.clone(),
                project_id: blocked_project_id.clone(),
                name: "Blocked Project Private".to_string(),
                is_public: false,
                is_project_blocked: true,
                ..StatusPageRecord::default()
            },
            StatusPageContent::default(),
        ),
        (
            StatusPageRecord {
                id: public_page.clone(),
                project_id: project_id.clone(),
                name: "Public Page".to_string(),
                is_public: true,
                ..StatusPageRecord::default()
            },
            StatusPageContent::default(),
        ),
    ] {
        let pid = record.id.clone();
        store.seed_status_page(record).await?;
        store.seed_status_page_content(&pid, content).await?;
    }

    store
        .seed_file(StoredFile {
            id: file_id.clone(),
            project_id: Some(project_id.clone()),
            name: "notes.txt".to_string(),
            file_type: "text/plain".to_string(),
            bytes: b"private maintenance note".to_vec(),
        })
        .await?;
    store
        .seed_scheduled_maintenance(ScheduledMaintenanceRecord {
            id: sm_id.clone(),
            project_id: project_id.clone(),
            title: "Maintenance".to_string(),
            description: String::new(),
            starts_at: Utc::now() - Duration::hours(1),
            ends_at: Utc::now() + Duration::hours(1),
            current_state_name: "Ongoing".to_string(),
            status_page_ids: vec![sign_in_page.clone(), pw_page.clone()],
            is_visible_on_status_page: true,
            publish_on_status_page_at: None,
            updated_at: Utc::now(),
        })
        .await?;
    store
        .seed_attachment_holder(AttachmentHolder {
            id: note_id.clone(),
            owner: AttachmentOwner::ScheduledMaintenancePublicNote,
            project_id: project_id.clone(),
            file_ids: vec![file_id.clone()],
            status_page_ids: Vec::new(),
            show_at: None,
            scheduled_maintenance_id: Some(sm_id.clone()),
            is_published: true,
        })
        .await?;

    let resolver = common::resolver();
    for pid in [&project_id, &other_project_id] {
        resolver.add_project(ProjectAuthState {
            project_id: pid.clone(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let register_key = |pid: &str, perms: Vec<UserPermission>| -> String {
        let key = Uuid::new_v4();
        resolver.add_project_api_key(
            key,
            pid,
            Uuid::new_v4().to_string(),
            "Status page test key",
            UserTenantAccessPermission {
                permissions: perms,
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        key.to_string()
    };

    let viewer_key = register_key(
        &project_id,
        vec![UserPermission::allow("ReadProjectStatusPage")],
    );
    let wildcard_key = register_key(
        &project_id,
        vec![UserPermission::allow("ReadAllOperationalResources")],
    );
    let label_a_key = register_key(
        &project_id,
        vec![UserPermission {
            label_ids: vec![label_a.clone()],
            ..UserPermission::allow("StatusPageViewer")
        }],
    );
    let blocked_label_a_key = register_key(
        &project_id,
        vec![
            UserPermission::allow("StatusPageViewer"),
            UserPermission {
                is_block_permission: true,
                label_ids: vec![label_a.clone()],
                ..UserPermission::allow("StatusPageViewer")
            },
        ],
    );
    let table_blocked_key = register_key(
        &project_id,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission {
                is_block_permission: true,
                ..UserPermission::allow("ReadProjectStatusPage")
            },
        ],
    );
    let incident_only_key =
        register_key(&project_id, vec![UserPermission::allow("IncidentMember")]);
    let other_project_key = register_key(
        &other_project_id,
        vec![UserPermission::allow("ProjectOwner")],
    );
    let master_key_uuid = Uuid::new_v4();
    resolver.set_master_api_key(master_key_uuid, Some(Uuid::new_v4().to_string()));
    let master_key = master_key_uuid.to_string();

    let router = common::router(Arc::clone(&state));
    let contents = if store.pool().is_some() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };

    let reads = |id: &str, inc_id: &str, ep_id: &str, sm_item_id: &str| {
        [
            (Method::GET, format!("/api/status-page/overview/{id}")),
            (Method::POST, format!("/api/status-page/overview/{id}")),
            (Method::GET, format!("/api/status-page/summary/{id}")),
            (Method::POST, format!("/api/status-page/summary/{id}")),
            (Method::GET, format!("/api/status-page/incidents/{id}")),
            (
                Method::GET,
                format!("/api/status-page/incidents/{id}/{inc_id}"),
            ),
            (Method::GET, format!("/api/status-page/episodes/{id}")),
            (
                Method::GET,
                format!("/api/status-page/episodes/{id}/{ep_id}"),
            ),
            (
                Method::GET,
                format!("/api/status-page/scheduled-maintenance-events/{id}"),
            ),
            (
                Method::GET,
                format!("/api/status-page/scheduled-maintenance-events/{id}/{sm_item_id}"),
            ),
            (Method::GET, format!("/api/status-page/announcements/{id}")),
            (
                Method::GET,
                format!("/api/status-page/announcements/{id}/{sm_id}"),
            ),
            (Method::POST, format!("/api/status-page/resources/{id}")),
            (Method::POST, format!("/api/status-page/uptime/{id}")),
            (
                Method::GET,
                format!(
                    "/api/status-page/scheduled-maintenance-public-note/attachment/{id}/{sm_id}/{note_id}/{file_id}"
                ),
            ),
        ]
    };

    // 1. A project API key with ReadProjectStatusPage (sent with ONLY the ApiKey header, no
    //    tenantid) reads every read-only endpoint of both sign-in-only and master-password-guarded
    //    private status pages, and responses are never marked publicly cacheable.
    for (page_id, inc_id, ep_id, sm_item_id) in [
        (
            &sign_in_page,
            &sign_in_inc_id,
            &sign_in_ep_id,
            &sign_in_sm_item_id,
        ),
        (&pw_page, &pw_inc_id, &pw_ep_id, &pw_sm_item_id),
    ] {
        for (method, uri) in reads(page_id, inc_id, ep_id, sm_item_id) {
            let body = (method == Method::POST).then(|| b"{}".to_vec());
            let resp = send(
                &router,
                method.clone(),
                &uri,
                &[
                    ("apikey", viewer_key.as_str()),
                    ("content-type", "application/json"),
                ],
                body,
            )
            .await?;
            let expected = if uri.contains("/announcements/") || uri.contains("/overview/") {
                contents
            } else {
                StatusCode::OK
            };
            assert_eq!(resp.status, expected, "{method} {uri}: {}", resp.text()?);
            if expected == StatusCode::OK && method == Method::GET && !uri.contains("/attachment/")
            {
                let cc = resp.header("cache-control").unwrap_or_default();
                assert!(cc.contains("no-store"), "{uri}: {cc}");
                assert!(!cc.contains("public"), "{uri}: {cc}");
            }
        }
    }

    // 2. Verified custom domain lookup works with an ApiKey header too.
    let by_domain = send(
        &router,
        Method::GET,
        &format!("/api/status-page/summary/{custom_domain}"),
        &[("apikey", viewer_key.as_str())],
        None,
    )
    .await?;
    assert_eq!(by_domain.status, StatusCode::OK, "{}", by_domain.text()?);

    // 3. Operational wildcard (ReadAllOperationalResources) and Master API key both succeed.
    for key in [&wildcard_key, &master_key] {
        let resp = send(
            &router,
            Method::GET,
            &format!("/api/status-page/summary/{sign_in_page}"),
            &[("apikey", key.as_str())],
            None,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "{}", resp.text()?);
    }

    // 4. Label-scoped allow permission reaches only pages carrying the granted label.
    for (page_id, expected) in [
        (&sign_in_page, StatusCode::OK),
        (&pw_page, StatusCode::UNPROCESSABLE_ENTITY),
        (&unlabelled_page, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let resp = send(
            &router,
            Method::GET,
            &format!("/api/status-page/summary/{page_id}"),
            &[("apikey", label_a_key.as_str())],
            None,
        )
        .await?;
        assert_eq!(resp.status, expected, "{page_id}: {}", resp.text()?);
    }

    // 5. Labelled block permission overrides a project-wide grant on pages with the blocked label.
    for (page_id, expected) in [
        (&sign_in_page, StatusCode::UNPROCESSABLE_ENTITY),
        (&pw_page, StatusCode::OK),
        (&unlabelled_page, StatusCode::OK),
    ] {
        let resp = send(
            &router,
            Method::GET,
            &format!("/api/status-page/summary/{page_id}"),
            &[("apikey", blocked_label_a_key.as_str())],
            None,
        )
        .await?;
        assert_eq!(resp.status, expected, "{page_id}: {}", resp.text()?);
    }

    // 6. Table-wide block and keys lacking StatusPage read permission receive 422.
    for key in [&table_blocked_key, &incident_only_key] {
        let resp = send(
            &router,
            Method::GET,
            &format!("/api/status-page/summary/{sign_in_page}"),
            &[("apikey", key.as_str())],
            None,
        )
        .await?;
        assert_eq!(
            resp.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{}",
            resp.text()?
        );
    }

    // 7. A valid API key from another project receives 404 (prevents cross-project enumeration).
    let cross_project = send(
        &router,
        Method::GET,
        &format!("/api/status-page/summary/{sign_in_page}"),
        &[("apikey", other_project_key.as_str())],
        None,
    )
    .await?;
    assert_eq!(cross_project.status, StatusCode::NOT_FOUND);
    assert_eq!(cross_project.json()?["message"], "Status Page not found");

    // 8. Invalid, unknown, malformed, or empty ApiKey headers on a private page receive 400.
    let unknown_uuid = Uuid::new_v4().to_string();
    for bad_key in [unknown_uuid.as_str(), "not-a-uuid", ""] {
        let resp = send(
            &router,
            Method::GET,
            &format!("/api/status-page/summary/{sign_in_page}"),
            &[("apikey", bad_key)],
            None,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST, "bad key: {bad_key:?}");
    }

    // 9. IP allowlist is still enforced when authenticating with an API key.
    let ip_uri = format!("/api/status-page/summary/{ip_page}");
    let blocked_ip = send(
        &router,
        Method::GET,
        &ip_uri,
        &[
            ("apikey", viewer_key.as_str()),
            ("x-forwarded-for", "198.51.100.20"),
        ],
        None,
    )
    .await?;
    assert_eq!(blocked_ip.status, StatusCode::FORBIDDEN);
    let allowed_ip = send(
        &router,
        Method::GET,
        &ip_uri,
        &[
            ("apikey", viewer_key.as_str()),
            ("x-forwarded-for", "203.0.113.7"),
        ],
        None,
    )
    .await?;
    assert_eq!(allowed_ip.status, StatusCode::OK, "{}", allowed_ip.text()?);

    // 10. A dashboard human user session does NOT bypass private status page sign-in / password.
    let owner_uid = Uuid::new_v4().to_string();
    let owner_headers = user_headers(&owner_uid, &project_id);
    for (page_id, expected_msg) in [
        (
            &sign_in_page,
            "You do not have access to this status page. Please sign in to view it.",
        ),
        (&pw_page, "Master password required"),
    ] {
        let resp = send(
            &router,
            Method::GET,
            &format!("/api/status-page/summary/{page_id}"),
            &owner_headers,
            None,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
        assert_eq!(resp.json()?["message"], expected_msg);
    }

    // 11. Visitor-only routes (subscribe, manage-subscription, embedded forms) reject API keys.
    for key in [&viewer_key, &master_key] {
        let sub = send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/subscribe/{sign_in_page}"),
            &[("apikey", key.as_str())],
            &json!({ "subscriberEmail": "visitor@acme.test" }),
        )
        .await?;
        assert_eq!(sub.status, StatusCode::UNAUTHORIZED, "subscribe");

        let manage = send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/manage-subscription/{sign_in_page}"),
            &[("apikey", key.as_str())],
            &json!({ "subscriberEmail": "visitor@acme.test" }),
        )
        .await?;
        assert_eq!(manage.status, StatusCode::UNAUTHORIZED, "manage");

        let forms_list = send(
            &router,
            Method::GET,
            &format!("/api/status-page/forms/{sign_in_page}"),
            &[("apikey", key.as_str())],
            None,
        )
        .await?;
        assert_eq!(forms_list.status, StatusCode::UNAUTHORIZED, "forms list");

        let form_get = send(
            &router,
            Method::GET,
            &format!("/api/status-page/forms/{sign_in_page}/{embedded_form_id}"),
            &[("apikey", key.as_str())],
            None,
        )
        .await?;
        assert_eq!(form_get.status, StatusCode::UNAUTHORIZED, "form get");
    }

    // 12. Archived private status pages and pages of blocked projects return 404 even with a
    //     valid API key or master API key.
    for page_id in [&archived_page, &blocked_project_page] {
        for key in [&viewer_key, &master_key] {
            let resp = send(
                &router,
                Method::GET,
                &format!("/api/status-page/summary/{page_id}"),
                &[("apikey", key.as_str())],
                None,
            )
            .await?;
            assert_eq!(resp.status, StatusCode::NOT_FOUND);
        }
    }

    // 13. An MCP delegation token does not unlock a private status page, and sending both an
    //     MCP delegation token and an ApiKey header is rejected with 400.
    let mcp_headers = common::mcp_member_headers(&owner_uid, &project_id, "ProjectOwner", false);
    let mcp_only = send(
        &router,
        Method::GET,
        &format!("/api/status-page/summary/{sign_in_page}"),
        &mcp_headers,
        None,
    )
    .await?;
    assert_eq!(mcp_only.status, StatusCode::UNAUTHORIZED);
    let mut both_headers = mcp_headers.clone();
    both_headers.push(("apikey", viewer_key.as_str()));
    let mcp_and_key = send(
        &router,
        Method::GET,
        &format!("/api/status-page/summary/{sign_in_page}"),
        &both_headers,
        None,
    )
    .await?;
    assert_eq!(mcp_and_key.status, StatusCode::BAD_REQUEST);

    // 14. Public status pages continue to work with or without an ApiKey header.
    for hdrs in [
        vec![],
        vec![("apikey", viewer_key.as_str())],
        vec![("apikey", other_project_key.as_str())],
    ] {
        let pub_resp = send(
            &router,
            Method::GET,
            &format!("/api/status-page/summary/{public_page}"),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(pub_resp.status, StatusCode::OK, "{}", pub_resp.text()?);
    }

    Ok(())
}

ou_domain_platform::twin_tests!(
    attachments_are_served_as_node_serves_them,
    a_private_status_page_is_read_only_with_its_master_password,
    a_forms_allowlist_reads_the_address_the_proxy_wrote,
    private_status_page_reads_accept_authorized_api_keys,
);
