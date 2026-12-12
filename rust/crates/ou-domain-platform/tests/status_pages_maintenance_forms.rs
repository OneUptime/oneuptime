//! Comprehensive HTTP & unit tests for Wave 5 Status Pages, Subscribers (incl.
//! legacy non-mutating unsubscribe), RSS & `/llms.txt`, Scheduled Maintenance
//! (forward-only stages, batched pause [1000] / release [8], overlapping hold),
//! and Public / Custom-Domain Forms + Staff Follow-Up.

mod common;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use common::{member_headers, send, send_json, user_headers, TestResult};
use ou_domain_platform::state::{
    FormRecord, MaintenanceStage, MaintenanceTimelineRow, PlatformDomainState,
    ScheduledMaintenanceRecord, StatusPageRecord, StatusPageSubscriberRecord,
};
use ou_domain_platform::status_pages_forms::{
    escape_xml, transition_scheduled_maintenance, FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE,
    OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML,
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
async fn status_page_data_assets_subscribers_legacy_unsubscribe_rss_and_llms_txt() -> TestResult {
    let state = Arc::new(PlatformDomainState::in_memory());
    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    let private_page_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let sub_id = Uuid::new_v4().to_string();
    let secret_token = "super-secret-unsub-token-never-leaked";

    let mut assets = BTreeMap::new();
    assets.insert("favicon".to_string(), b"ICO".to_vec());
    assets.insert("logo".to_string(), b"PNG-LOGO".to_vec());
    assets.insert("dark-theme-logo".to_string(), b"PNG-DARK".to_vec());
    assets.insert("cover-image".to_string(), b"PNG-COVER".to_vec());
    assets.insert("note-1:file-1".to_string(), b"ATTACHMENT-DATA".to_vec());

    let mut acme = BTreeMap::new();
    acme.insert("acme-tok".to_string(), "acme-tok.thumbprint".to_string());

    state
        .store
        .upsert_form(FormRecord {
            id: form_id.clone(),
            project_id: project_id.clone(),
            share_key: Uuid::new_v4().to_string(),
            custom_domain: None,
            cname_verification_token: None,
            title: "Report an Outage".to_string(),
            description: "Embedded status page form".to_string(),
            fields: vec![json!({ "name": "summary", "type": "text" })],
            is_enabled: true,
            require_sign_in: false,
            ip_allowlist: vec![],
        })
        .await;

    state
        .store
        .upsert_status_page(StatusPageRecord {
            id: page_id.clone(),
            project_id: project_id.clone(),
            name: "Acme & Co <Status>".to_string(),
            description: "Live status & updates".to_string(),
            custom_domain: Some("status.acme.test".to_string()),
            base_url: "https://status.acme.test".to_string(),
            is_public: true,
            is_archived: false,
            is_search_engine_indexing_enabled: true,
            master_password: Some("correct-horse".to_string()),
            sso_enabled: true,
            oidc_enabled: true,
            cname_verification_token: Some("cname-ok".to_string()),
            custom_domain_readiness_proof: Some("proof-ok".to_string()),
            acme_challenges: acme,
            overall_status: "Operational".to_string(),
            uptime_percentage: 99.98,
            resources: vec![json!({ "id": "res-1", "name": "API" })],
            incidents: vec![json!({ "id": "inc-1", "title": "DB Spike & Slowdown", "description": "Investigating <500ms" })],
            episodes: vec![json!({ "id": "ep-1", "title": "Episode 1" })],
            scheduled_maintenances: vec![json!({ "id": "sm-1", "title": "Planned Upgrade" })],
            announcements: vec![json!({ "id": "ann-1", "title": "New Region", "description": "EU live" })],
            embedded_form_ids: vec![form_id.clone()],
            assets,
        })
        .await;

    state
        .store
        .upsert_status_page(StatusPageRecord {
            id: private_page_id.clone(),
            project_id: project_id.clone(),
            name: "Private Internal Page".to_string(),
            description: "Secret".to_string(),
            custom_domain: Some("private.acme.test".to_string()),
            base_url: "https://private.acme.test".to_string(),
            is_public: false,
            is_archived: false,
            is_search_engine_indexing_enabled: false,
            master_password: None,
            sso_enabled: false,
            oidc_enabled: false,
            cname_verification_token: None,
            custom_domain_readiness_proof: None,
            acme_challenges: BTreeMap::new(),
            overall_status: "Operational".to_string(),
            uptime_percentage: 100.0,
            resources: vec![],
            incidents: vec![],
            episodes: vec![],
            scheduled_maintenances: vec![],
            announcements: vec![],
            embedded_form_ids: vec![],
            assets: BTreeMap::new(),
        })
        .await;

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
        .await;

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("user-1", &project_id);

    // Assets, SEO, Badge & Attachments
    for uri in [
        format!("/api/status-page/seo/{page_id}"),
        format!("/api/status-page/favicon/{page_id}"),
        format!("/api/status-page/logo/{page_id}"),
        format!("/api/status-page/dark-theme-logo/{page_id}"),
        format!("/api/status-page/cover-image/{page_id}"),
        format!("/api/status-page/badge/{page_id}"),
        format!("/api/status-page/incident-public-note/attachment/{page_id}/note-1/file-1"),
        format!("/api/status-page/incident-episode-public-note/attachment/{page_id}/note-1/file-1"),
        format!("/api/status-page/incident/postmortem/attachment/{page_id}/note-1/file-1"),
        format!(
            "/api/status-page/scheduled-maintenance-public-note/attachment/{page_id}/note-1/file-1"
        ),
        format!("/api/status-page/status-page-announcement/attachment/{page_id}/note-1/file-1"),
    ] {
        let resp = send(&router, Method::GET, &uri, &[], None).await?;
        assert_eq!(resp.status, StatusCode::OK, "GET {uri} failed");
    }

    // Overview, Summary, Incidents, Episodes, Maintenances, Announcements, Resources, Uptime
    for uri in [
        "/api/status-page/overview/status.acme.test".to_string(),
        format!("/api/status-page/summary/{page_id}"),
        format!("/api/status-page/incidents/{page_id}"),
        format!("/api/status-page/incidents/{page_id}/inc-1"),
        format!("/api/status-page/episodes/{page_id}"),
        format!("/api/status-page/episodes/{page_id}/ep-1"),
        format!("/api/status-page/scheduled-maintenance-events/{page_id}"),
        format!("/api/status-page/scheduled-maintenance-events/{page_id}/sm-1"),
        format!("/api/status-page/announcements/{page_id}"),
        format!("/api/status-page/announcements/{page_id}/ann-1"),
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
    // No proof of this installation's can be checked here, the page's own
    // included: each is refused as Node refuses one it cannot check.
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
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/status-page/listing-monitors",
            &auth,
            &json!({ "monitorIds": ["m1"] })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/status-page/test-email-report",
            &auth,
            &json!({ "email": "ops@acme.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );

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
    assert_eq!(legacy.header("x-robots-tag"), Some("noindex"));
    // Verify subscriber is STILL subscribed (zero mutation!)
    let sub_after_legacy = state
        .store
        .get_subscriber(&sub_id)
        .await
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
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/status-page/unsubscribe/{page_id}/{sub_id}/wrong-token"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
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
            .await
            .ok_or("missing")?
            .is_unsubscribed
    );

    // StatusPageAnnouncementAPI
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
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/status-page-announcement/reach",
            &auth,
            &json!({ "statusPageIds": [page_id] })
        )
        .await?
        .status,
        StatusCode::OK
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
        &json!({ "submitterEmail": "reporter@acme.test", "answers": { "summary": "Down" } }),
    )
    .await?;
    assert_eq!(emb_sub.status, StatusCode::OK);
    let rec_id = emb_sub.json()?["recordId"]
        .as_str()
        .ok_or("recordId missing")?
        .to_string();
    assert_follow_ups_not_available(
        &router,
        &format!("/api/status-page/forms/{page_id}/{form_id}"),
        &[],
        &rec_id,
    )
    .await?;

    // RSS & /llms.txt (public 200 vs private 404 + noindex)
    let rss_id = send(
        &router,
        Method::GET,
        &format!("/status-page/{page_id}/rss"),
        &[],
        None,
    )
    .await?;
    assert_eq!(rss_id.status, StatusCode::OK);
    assert!(rss_id.text()?.contains("Acme &amp; Co &lt;Status&gt;"));

    let rss_host = send(
        &router,
        Method::GET,
        "/rss",
        &[("host", "status.acme.test")],
        None,
    )
    .await?;
    assert_eq!(rss_host.status, StatusCode::OK);

    let rss_priv = send(
        &router,
        Method::GET,
        &format!("/status-page/{private_page_id}/rss"),
        &[],
        None,
    )
    .await?;
    assert_eq!(rss_priv.status, StatusCode::NOT_FOUND);
    assert_eq!(rss_priv.header("x-robots-tag"), Some("noindex"));

    let llms_id = send(
        &router,
        Method::GET,
        &format!("/status-page/{page_id}/llms.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(llms_id.status, StatusCode::OK);
    assert!(llms_id.text()?.contains("# Acme & Co <Status>"));

    let llms_host = send(
        &router,
        Method::GET,
        "/llms.txt",
        &[("host", "status.acme.test")],
        None,
    )
    .await?;
    assert_eq!(llms_host.status, StatusCode::OK);

    let llms_priv = send(
        &router,
        Method::GET,
        "/llms.txt",
        &[("host", "private.acme.test")],
        None,
    )
    .await?;
    assert_eq!(llms_priv.status, StatusCode::NOT_FOUND);
    assert_eq!(llms_priv.header("x-robots-tag"), Some("noindex"));

    Ok(())
}

#[tokio::test]
async fn scheduled_maintenance_forward_only_stages_batched_pause_release_and_overlap_hold(
) -> TestResult {
    let state = Arc::new(PlatformDomainState::in_memory());
    let now = Utc::now();
    let project_id = Uuid::new_v4().to_string();
    let m1_id = Uuid::new_v4().to_string();
    let m2_id = Uuid::new_v4().to_string();

    // Create 1005 monitors on m1 (tests MONITORS_PAUSED_PER_WRITE = 1000 -> 2 pause batches!)
    let mut m1_monitors: Vec<String> = (0..1005).map(|i| format!("mon-{i}")).collect();
    // m2 overlaps on mon-0..mon-994 (995 monitors held by m2 -> only 10 monitors released by m1, in 2 batches of 8 + 2!)
    let m2_monitors: Vec<String> = (0..995).map(|i| format!("mon-{i}")).collect();
    let mut attachments = BTreeMap::new();
    attachments.insert("n1:f1".to_string(), b"NOTE-FILE".to_vec());

    state
        .store
        .upsert_scheduled_maintenance(ScheduledMaintenanceRecord {
            id: m1_id.clone(),
            project_id: project_id.clone(),
            title: "DB Cluster Maintenance".to_string(),
            description: "Primary failover".to_string(),
            starts_at: now,
            ends_at: now + Duration::hours(2),
            current_stage: MaintenanceStage::Scheduled,
            current_state_name: "Scheduled".to_string(),
            monitor_ids: std::mem::take(&mut m1_monitors),
            status_page_ids: vec![],
            timeline: vec![],
            attachments,
            public_note_approvals: BTreeMap::new(),
            updated_at: now,
        })
        .await;

    state
        .store
        .upsert_scheduled_maintenance(ScheduledMaintenanceRecord {
            id: m2_id.clone(),
            project_id: project_id.clone(),
            title: "Overlapping Network Maintenance".to_string(),
            description: "Router swap".to_string(),
            starts_at: now,
            ends_at: now + Duration::hours(3),
            current_stage: MaintenanceStage::Ongoing,
            current_state_name: "Ongoing".to_string(),
            monitor_ids: m2_monitors,
            status_page_ids: vec![],
            timeline: vec![],
            attachments: BTreeMap::new(),
            public_note_approvals: BTreeMap::new(),
            updated_at: now,
        })
        .await;

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("u1", &project_id);

    // Same-stage transition rejected
    let same = send_json(
        &router,
        Method::POST,
        &format!("/api/scheduled-maintenance/{m1_id}/transition"),
        &auth,
        &json!({ "stage": "scheduled", "stateName": "Scheduled" }),
    )
    .await?;
    assert_eq!(same.status, StatusCode::BAD_REQUEST);

    // Transition Scheduled -> Ongoing pauses 1005 monitors in 2 batches (1000 + 5)
    let to_ongoing = send_json(
        &router,
        Method::POST,
        &format!("/api/scheduled-maintenance/{m1_id}/transition"),
        &auth,
        &json!({ "stage": "ongoing", "stateName": "Ongoing" }),
    )
    .await?;
    assert_eq!(to_ongoing.status, StatusCode::OK);
    let ongoing_json = to_ongoing.json()?;
    assert_eq!(ongoing_json["pauseBatchCount"], 2);
    assert_eq!(ongoing_json["pausedCount"], 1005);
    assert_eq!(state.store.paused_monitors().await.len(), 1005);

    // Backward move Ongoing -> Scheduled rejected
    let back = send_json(
        &router,
        Method::POST,
        &format!("/api/scheduled-maintenance/{m1_id}/transition"),
        &auth,
        &json!({ "stage": "scheduled", "stateName": "Scheduled" }),
    )
    .await?;
    assert_eq!(back.status, StatusCode::BAD_REQUEST);

    // Transition Ongoing -> Ended releases ONLY the 10 non-overlapping monitors in 2 batches (8 + 2)!
    let to_ended = send_json(
        &router,
        Method::POST,
        &format!("/api/scheduled-maintenance/{m1_id}/transition"),
        &auth,
        &json!({ "stage": "ended", "stateName": "Ended" }),
    )
    .await?;
    assert_eq!(to_ended.status, StatusCode::OK);
    let ended_json = to_ended.json()?;
    assert_eq!(ended_json["releasedCount"], 10);
    assert_eq!(ended_json["releaseBatchCount"], 2);
    // 995 monitors STILL paused because m2 is still Ongoing!
    assert_eq!(state.store.paused_monitors().await.len(), 995);

    // Forward Ended -> Resolved succeeds
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/scheduled-maintenance/{m1_id}/transition"),
            &auth,
            &json!({ "stage": "resolved", "stateName": "Resolved" }),
        )
        .await?
        .status,
        StatusCode::OK
    );

    // Companion routes (AI note, reach, template, external calendar, attachments, approval)
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/scheduled-maintenance/generate-note-from-ai/{m1_id}"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/scheduled-maintenance/reach",
            &auth,
            &json!({ "statusPageIds": [] })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/scheduled-maintenance/public-note-reach",
            &auth,
            &json!({ "statusPageIds": [] })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/scheduled-maintenance-template/reach",
            &auth,
            &json!({ "statusPageIds": [] })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            "/api/scheduled-maintenance-external-calendar/cal-1/read-now",
            &auth,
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
            &format!("/api/scheduled-maintenance-public-note/attachment/{project_id}/n1/f1"),
            &auth,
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
            &format!("/api/scheduled-maintenance-internal-note/attachment/{project_id}/n1/f1"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    for act in ["approve", "reject", "resubmit", "discard-edit"] {
        assert_eq!(
            send(
                &router,
                Method::POST,
                &format!("/api/scheduled-maintenance-public-note/n1/{act}"),
                &auth,
                None
            )
            .await?
            .status,
            StatusCode::OK
        );
    }
    assert_eq!(
        send(
            &router,
            Method::POST,
            "/api/scheduled-maintenance-public-note/approval/notes",
            &auth,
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
            "/api/scheduled-maintenance-public-note/approval/policy",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

    Ok(())
}

#[tokio::test]
async fn form_public_custom_domain_origin_guard_json_body_separate_rate_limits_and_staff_follow_up(
) -> TestResult {
    let form_cname_token = Uuid::new_v4().to_string();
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

    let state = Arc::new(PlatformDomainState::in_memory().with_form_rate_limit(form_rl));
    let project_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let share_key = Uuid::new_v4().to_string();

    state
        .store
        .upsert_form(FormRecord {
            id: form_id.clone(),
            project_id: project_id.clone(),
            share_key: share_key.clone(),
            custom_domain: Some("forms.acme.test".to_string()),
            cname_verification_token: Some(form_cname_token.clone()),
            title: "Support Intake".to_string(),
            description: "Report an issue".to_string(),
            fields: vec![json!({ "name": "title", "type": "text" })],
            is_enabled: true,
            require_sign_in: false,
            ip_allowlist: vec!["203.0.113.10".to_string()],
        })
        .await;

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
        &json!({ "submitterEmail": "alice@acme.test", "answers": { "title": "Help" } }),
    )
    .await?;
    assert_eq!(sub1.status, StatusCode::OK);
    let record_id = sub1.json()?["recordId"]
        .as_str()
        .ok_or("missing recordId")?
        .to_string();

    let sub2 = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &same_origin_hdrs,
        &json!({ "submitterEmail": "alice@acme.test", "answers": {} }),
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

    // Public follow-up routes & sign-in-state
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/form/public/{share_key}/sign-in-state"),
            &same_origin_hdrs,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_follow_ups_not_available(
        &router,
        &format!("/api/form/public/{share_key}"),
        &same_origin_hdrs,
        &record_id,
    )
    .await?;
    // A form asking nobody to sign in lists nobody's requests, whatever email
    // is named.
    let mine = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{share_key}/follow-up/mine?email=alice@acme.test"),
        &same_origin_hdrs,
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
        &json!({ "submitterEmail": "cd@acme.test", "answers": {} }),
    )
    .await?;
    assert_eq!(cd_sub.status, StatusCode::OK);
    let cd_rec_id = cd_sub.json()?["recordId"]
        .as_str()
        .ok_or("missing cd recordId")?
        .to_string();
    assert_follow_ups_not_available(&router, "/api/form/custom-domain", &cd_hdrs, &cd_rec_id)
        .await?;
    let mine = send(
        &router,
        Method::GET,
        "/api/form/custom-domain/follow-up/mine?email=cd@acme.test",
        &cd_hdrs,
        None,
    )
    .await?;
    assert_eq!(mine.status, StatusCode::NOT_FOUND);
    assert_eq!(mine.json()?["message"], FOLLOW_UP_NOT_AVAILABLE);
    // FormAPI's CNAME check reads the token as a UUID and the host without
    // its port or final dot, both in lower case.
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

    // Staff FormFollowUpRecordAPI
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/form-follow-up/incident/{record_id}"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/form-follow-up/incident/{record_id}/reply"),
            &auth,
            &json!({ "message": "We are on it" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    let added = send_json(
        &router,
        Method::POST,
        &format!("/api/form-follow-up/incident/{record_id}/people"),
        &auth,
        &json!({ "email": "mgr@acme.test" }),
    )
    .await?;
    assert_eq!(added.status, StatusCode::OK);
    let fid = added.json()?["followerId"]
        .as_str()
        .ok_or("missing followerId")?
        .to_string();
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/form-follow-up/incident/{record_id}/people/{fid}/remove"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

    Ok(())
}

#[tokio::test]
async fn status_page_maintenance_and_form_error_and_edge_branches() -> TestResult {
    let state = Arc::new(PlatformDomainState::in_memory());
    let now = Utc::now();
    let project_id = Uuid::new_v4().to_string();
    let archived_id = Uuid::new_v4().to_string();
    let noindex_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let share_key = Uuid::new_v4().to_string();
    let maint_id = Uuid::new_v4().to_string();

    state
        .store
        .upsert_status_page(StatusPageRecord {
            id: archived_id.clone(),
            project_id: project_id.clone(),
            name: "Archived".to_string(),
            description: "".to_string(),
            custom_domain: Some("archived.acme.test".to_string()),
            base_url: "https://archived.acme.test".to_string(),
            is_public: true,
            is_archived: true,
            is_search_engine_indexing_enabled: false,
            master_password: None,
            sso_enabled: false,
            oidc_enabled: false,
            cname_verification_token: None,
            custom_domain_readiness_proof: None,
            acme_challenges: BTreeMap::new(),
            overall_status: "Operational".to_string(),
            uptime_percentage: 100.0,
            resources: vec![],
            incidents: vec![],
            episodes: vec![],
            scheduled_maintenances: vec![],
            announcements: vec![],
            embedded_form_ids: vec![],
            assets: BTreeMap::new(),
        })
        .await;

    state
        .store
        .upsert_status_page(StatusPageRecord {
            id: noindex_id.clone(),
            project_id: project_id.clone(),
            name: "NoIndex Page".to_string(),
            description: "Desc".to_string(),
            custom_domain: Some("noindex.acme.test".to_string()),
            base_url: "https://noindex.acme.test".to_string(),
            is_public: true,
            is_archived: false,
            is_search_engine_indexing_enabled: false,
            master_password: None,
            sso_enabled: false,
            oidc_enabled: false,
            cname_verification_token: None,
            custom_domain_readiness_proof: None,
            acme_challenges: BTreeMap::new(),
            overall_status: "Operational".to_string(),
            uptime_percentage: 100.0,
            resources: vec![],
            incidents: vec![],
            episodes: vec![],
            scheduled_maintenances: vec![],
            announcements: vec![],
            embedded_form_ids: vec![form_id.clone()],
            assets: BTreeMap::new(),
        })
        .await;

    state
        .store
        .upsert_form(FormRecord {
            id: form_id.clone(),
            project_id: project_id.clone(),
            share_key: share_key.clone(),
            custom_domain: Some("cd-err.acme.test".to_string()),
            cname_verification_token: None,
            title: "Intake".to_string(),
            description: "Desc".to_string(),
            fields: vec![],
            is_enabled: true,
            require_sign_in: true,
            ip_allowlist: vec![],
        })
        .await;

    state
        .store
        .upsert_scheduled_maintenance(ScheduledMaintenanceRecord {
            id: maint_id.clone(),
            project_id: project_id.clone(),
            title: "Custom Stage Maint".to_string(),
            description: "".to_string(),
            starts_at: now,
            ends_at: now + Duration::hours(1),
            current_stage: MaintenanceStage::Scheduled,
            current_state_name: "Scheduled".to_string(),
            monitor_ids: vec![],
            status_page_ids: vec![],
            timeline: vec![],
            attachments: BTreeMap::new(),
            public_note_approvals: BTreeMap::new(),
            updated_at: now,
        })
        .await;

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
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/rss",
            &[("host", "archived.acme.test")],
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
            &format!("/api/status-page/favicon/{noindex_id}"),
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
        send(
            &router,
            Method::GET,
            &format!("/api/status-page/announcements/{noindex_id}/missing"),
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
            "/api/status-page/test-email-report",
            &auth,
            &json!({ "email": "invalid" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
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
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/status-page/unsubscribe/{noindex_id}/missing/tok"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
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

    // No-index RSS & llms.txt emit X-Robots-Tag: noindex on 200!
    let ni_rss = send(
        &router,
        Method::GET,
        &format!("/status-page/{noindex_id}/rss"),
        &[],
        None,
    )
    .await?;
    assert_eq!(ni_rss.status, StatusCode::OK);
    assert_eq!(ni_rss.header("x-robots-tag"), Some("noindex"));
    let ni_llms = send(
        &router,
        Method::GET,
        &format!("/status-page/{noindex_id}/llms.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(ni_llms.status, StatusCode::OK);
    assert_eq!(ni_llms.header("x-robots-tag"), Some("noindex"));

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
    assert_follow_ups_not_available(
        &router,
        &format!("/api/status-page/forms/{noindex_id}/{form_id}"),
        &[],
        "missing",
    )
    .await?;

    // Maintenance custom stages (preOngoingCustom, postOngoingCustom), unknown stage, missing maint, attachments
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/scheduled-maintenance/{maint_id}/transition"),
            &auth,
            &json!({ "stage": "preOngoingCustom" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/scheduled-maintenance/{maint_id}/transition"),
            &auth,
            &json!({ "stage": "postOngoingCustom" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/scheduled-maintenance/{maint_id}/transition"),
            &auth,
            &json!({ "stage": "invalid" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            "/api/scheduled-maintenance/generate-note-from-ai/missing",
            &auth,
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

fn plain_status_page(id: &str, custom_domain: &str, is_public: bool) -> StatusPageRecord {
    StatusPageRecord {
        id: id.to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Acme".to_string(),
        description: String::new(),
        custom_domain: Some(custom_domain.to_string()),
        base_url: format!("https://{custom_domain}"),
        is_public,
        is_archived: false,
        is_search_engine_indexing_enabled: true,
        master_password: None,
        sso_enabled: false,
        oidc_enabled: false,
        cname_verification_token: None,
        custom_domain_readiness_proof: None,
        acme_challenges: BTreeMap::new(),
        overall_status: "Operational".to_string(),
        uptime_percentage: 100.0,
        resources: vec![],
        incidents: vec![json!({ "id": "inc-untitled" })],
        episodes: vec![],
        scheduled_maintenances: vec![json!({ "id": "sm-untitled" })],
        announcements: vec![],
        embedded_form_ids: vec![],
        assets: BTreeMap::new(),
    }
}

/// A status page's llms.txt is the document StatusPage's LlmsTxt.ts writes:
/// the page's title, what it is, and its RSS feed and overview JSON under
/// the request's protocol and host - the feed under the preview path on
/// /status-page/{id}/llms.txt - kept ten minutes; a page it cannot serve is
/// "Status page not found", not to be indexed.
#[tokio::test]
async fn a_status_page_llms_txt_is_written_as_llms_txt_ts_writes_it() -> TestResult {
    let state = Arc::new(PlatformDomainState::in_memory());
    let page_id = Uuid::new_v4().to_string();
    let private_id = Uuid::new_v4().to_string();
    state
        .store
        .upsert_status_page(plain_status_page(&page_id, "status.example.test", true))
        .await;
    state
        .store
        .upsert_status_page(plain_status_page(
            &private_id,
            "private.example.test",
            false,
        ))
        .await;
    let router = common::router(state);
    let document = |rss: &str, overview: &str| {
        format!(
            "# Acme Status\n\n> This is a service status page powered by OneUptime. It shows real-time status, incidents, announcements, and maintenance events.\n\n- [RSS Feed]({rss}): RSS feed of incidents, announcements, and maintenance events.\n- [Status Overview JSON]({overview}): Machine-readable JSON overview of the current status, resources, active incidents, announcements, and maintenance events (HTTP GET).\n"
        )
    };

    let preview = send(
        &router,
        Method::GET,
        &format!("/status-page/{page_id}/llms.txt"),
        &[
            ("host", "app.example.test:8443"),
            ("x-forwarded-proto", "https, http"),
        ],
        None,
    )
    .await?;
    assert_eq!(preview.status, StatusCode::OK);
    assert_eq!(preview.header("cache-control"), Some("public, max-age=600"));
    assert_eq!(
        preview.text()?,
        document(
            &format!("https://app.example.test:8443/status-page/{page_id}/rss"),
            &format!("https://app.example.test:8443/status-page-api/overview/{page_id}"),
        )
    );

    let own_host = send(
        &router,
        Method::GET,
        "/llms.txt",
        &[("host", "status.example.test")],
        None,
    )
    .await?;
    assert_eq!(own_host.status, StatusCode::OK);
    assert_eq!(
        own_host.text()?,
        document(
            "http://status.example.test/rss",
            &format!("http://status.example.test/status-page-api/overview/{page_id}"),
        )
    );

    for (uri, host) in [
        (
            format!("/status-page/{private_id}/llms.txt"),
            "app.example.test",
        ),
        ("/llms.txt".to_string(), "private.example.test"),
    ] {
        let refused = send(&router, Method::GET, &uri, &[("host", host)], None).await?;
        assert_eq!(refused.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(refused.header("x-robots-tag"), Some("noindex"), "{uri}");
        assert_eq!(refused.text()?, "Status page not found", "{uri}");
    }
    Ok(())
}

/// A status page that is not public in Node's words and with its master
/// password filled in, as the master-password route leaves it.
fn private_page(id: &str, project_id: &str, master_password: Option<&str>) -> StatusPageRecord {
    StatusPageRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: "Internal".to_string(),
        description: "Only for us".to_string(),
        custom_domain: None,
        base_url: "https://status.example.test".to_string(),
        is_public: false,
        is_archived: false,
        is_search_engine_indexing_enabled: false,
        master_password: master_password.map(ToString::to_string),
        sso_enabled: false,
        oidc_enabled: false,
        cname_verification_token: None,
        custom_domain_readiness_proof: None,
        acme_challenges: BTreeMap::new(),
        overall_status: "Degraded".to_string(),
        uptime_percentage: 97.5,
        resources: vec![json!({ "id": "res-1", "name": "Internal API" })],
        incidents: vec![json!({ "id": "inc-1", "title": "Internal outage" })],
        episodes: vec![json!({ "id": "ep-1", "title": "Episode" })],
        scheduled_maintenances: vec![json!({ "id": "sm-1", "title": "Upgrade" })],
        announcements: vec![json!({ "id": "ann-1", "title": "Notice" })],
        embedded_form_ids: vec![],
        assets: BTreeMap::from([("note-1:file-1".to_string(), b"report".to_vec())]),
    }
}

/// StatusPageService.hasReadAccess: a page that is not public is read only
/// with its master password's cookie, which the master-password route sets;
/// without one it answers 401 in Node's words, and so does a private page
/// with no master password (its private users' sign-in is not held here).
#[tokio::test]
async fn a_private_status_page_is_read_only_with_its_master_password() -> TestResult {
    let state = Arc::new(PlatformDomainState::in_memory());
    let project_id = Uuid::new_v4().to_string();
    let guarded = Uuid::new_v4().to_string();
    let unguarded = Uuid::new_v4().to_string();
    for page in [
        private_page(&guarded, &project_id, Some("correct-horse")),
        private_page(&unguarded, &project_id, None),
    ] {
        state.store.upsert_status_page(page).await;
    }
    let router = common::router(Arc::clone(&state));
    let reads = |id: &str| {
        [
            (Method::GET, format!("/api/status-page/overview/{id}")),
            (Method::POST, format!("/api/status-page/summary/{id}")),
            (Method::GET, format!("/api/status-page/incidents/{id}")),
            (Method::GET, format!("/api/status-page/incidents/{id}/inc-1")),
            (Method::GET, format!("/api/status-page/episodes/{id}")),
            (Method::GET, format!("/api/status-page/episodes/{id}/ep-1")),
            (Method::GET, format!("/api/status-page/scheduled-maintenance-events/{id}")),
            (Method::GET, format!("/api/status-page/scheduled-maintenance-events/{id}/sm-1")),
            (Method::GET, format!("/api/status-page/announcements/{id}")),
            (Method::GET, format!("/api/status-page/announcements/{id}/ann-1")),
            (Method::POST, format!("/api/status-page/resources/{id}")),
            (Method::POST, format!("/api/status-page/uptime/{id}")),
            (
                Method::GET,
                format!("/api/status-page/scheduled-maintenance-public-note/attachment/{id}/note-1/file-1"),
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
    assert!(
        set_cookie.ends_with("; Max-Age=604800; Path=/; HttpOnly; SameSite=Lax; Secure"),
        "{set_cookie}"
    );
    let cookie = set_cookie
        .split(';')
        .next()
        .ok_or("a name and value")?
        .to_string();

    for (method, uri) in reads(&guarded) {
        let read = send(&router, method, &uri, &[("cookie", cookie.as_str())], None).await?;
        assert_eq!(read.status, StatusCode::OK, "{uri}");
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
#[tokio::test]
async fn a_forms_allowlist_reads_the_address_the_proxy_wrote() -> TestResult {
    let state = Arc::new(PlatformDomainState::in_memory());
    let share_key = Uuid::new_v4().to_string();
    state
        .store
        .upsert_form(FormRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            share_key: share_key.clone(),
            custom_domain: None,
            cname_verification_token: None,
            title: "Office only".to_string(),
            description: String::new(),
            fields: vec![json!({ "name": "summary", "type": "text" })],
            is_enabled: true,
            require_sign_in: false,
            ip_allowlist: vec!["203.0.113.10".to_string()],
        })
        .await;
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
    async fn claim_once(&self, _key: &str, _ttl_seconds: u64) -> Result<bool, RateLimitStoreError> {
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
        custom_domain: None,
        cname_verification_token: None,
        title: "Intake".to_string(),
        description: String::new(),
        fields: vec![json!({ "name": "title", "type": "text" })],
        is_enabled: true,
        require_sign_in: false,
        ip_allowlist: vec![],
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
    let answers = json!({ "submitterEmail": "a@acme.test", "answers": { "title": "Help" } });

    let tight = FormRateLimit::new(
        Arc::new(InMemoryRateLimitStore::new()),
        FormRateLimitConfig {
            read_per_form_and_ip: 1,
            submit_per_form_and_ip: 1,
            ..FormRateLimitConfig::default()
        },
    );
    let state = Arc::new(PlatformDomainState::in_memory().with_form_rate_limit(tight));
    let share_key = Uuid::new_v4().to_string();
    state.store.upsert_form(open_form(&share_key)).await;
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
    let state = Arc::new(PlatformDomainState::in_memory().with_form_rate_limit(unreachable));
    state.store.upsert_form(open_form(&share_key)).await;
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

fn page_record(id: &str, project_id: &str, base_url: &str) -> StatusPageRecord {
    StatusPageRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: "Page".to_string(),
        description: String::new(),
        custom_domain: None,
        base_url: base_url.to_string(),
        is_public: false,
        is_archived: false,
        is_search_engine_indexing_enabled: false,
        master_password: Some("correct-horse".to_string()),
        sso_enabled: false,
        oidc_enabled: false,
        cname_verification_token: None,
        custom_domain_readiness_proof: None,
        acme_challenges: BTreeMap::new(),
        overall_status: "Operational".to_string(),
        uptime_percentage: 100.0,
        resources: Vec::new(),
        incidents: Vec::new(),
        episodes: Vec::new(),
        scheduled_maintenances: Vec::new(),
        announcements: Vec::new(),
        embedded_form_ids: Vec::new(),
        assets: BTreeMap::new(),
    }
}

fn form_record(id: &str, project_id: &str, is_enabled: bool) -> FormRecord {
    FormRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        share_key: Uuid::new_v4().to_string(),
        custom_domain: None,
        cname_verification_token: None,
        title: format!("Form {id}"),
        description: String::new(),
        fields: Vec::new(),
        is_enabled,
        require_sign_in: false,
        ip_allowlist: Vec::new(),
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
    let mut platform = PlatformDomainState::in_memory();
    // `CookieUtil.setCookie`: Secure only over HTTPS.
    platform.config.http_protocol = "http".to_string();
    let state = Arc::new(platform);
    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    let on_page = Uuid::new_v4().to_string();
    let turned_off = Uuid::new_v4().to_string();
    let gone = Uuid::new_v4().to_string();

    let mut page = page_record(&page_id, &project_id, "https://status.acme.test");
    page.custom_domain = Some("status.acme.test".to_string());
    page.embedded_form_ids = vec![on_page.clone(), turned_off.clone(), gone.clone()];
    state.store.upsert_status_page(page).await;
    // A page an ID names that no cookie name can carry, and one that sends
    // its subscribers to a URL no header can carry.
    state
        .store
        .upsert_status_page(page_record("bad\u{7f}id", &project_id, "https://x.test"))
        .await;
    let broken_id = Uuid::new_v4().to_string();
    state
        .store
        .upsert_status_page(page_record(
            &broken_id,
            &project_id,
            "https://x.test/\u{7f}",
        ))
        .await;
    state
        .store
        .upsert_form(form_record(&on_page, &project_id, true))
        .await;
    state
        .store
        .upsert_form(form_record(&turned_off, &project_id, false))
        .await;
    let mut guarded = form_record(&Uuid::new_v4().to_string(), &project_id, true);
    guarded.ip_allowlist = vec!["203.0.113.7".to_string()];
    let guarded_key = guarded.share_key.clone();
    state.store.upsert_form(guarded).await;
    let router = common::router(Arc::clone(&state));

    // XML text is escaped as StatusPageAPI's escapeXml escapes it.
    assert_eq!(
        escape_xml(r#"<a href="x">Tom & Jerry's</a>"#),
        "&lt;a href=&quot;x&quot;&gt;Tom &amp; Jerry&apos;s&lt;/a&gt;"
    );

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

    // A page lists only its forms that are on; one that is off, gone or not
    // on the page is not available.
    let listed = send(
        &router,
        Method::GET,
        &format!("/api/status-page/forms/{page_id}"),
        &[],
        None,
    )
    .await?
    .json()?;
    assert_eq!(listed["forms"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["forms"][0]["id"], on_page.as_str());
    for form_id in [turned_off.as_str(), gone.as_str(), "not-on-the-page"] {
        let refused = send(
            &router,
            Method::GET,
            &format!("/api/status-page/forms/{page_id}/{form_id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(refused.status, StatusCode::NOT_FOUND, "{form_id}");
        assert_eq!(refused.json()?["message"], FORM_NOT_AVAILABLE, "{form_id}");
    }
    // A submission without answers gives none.
    let submitted = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/forms/{page_id}/{on_page}/submit"),
        &[],
        &json!({}),
    )
    .await?;
    assert_eq!(submitted.status, StatusCode::OK);
    assert_eq!(submitted.json()?["submitted"], true);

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
    let token = format!("{}-{}", "unsubscribe", Uuid::new_v4());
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
        .await;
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
        .await
        .ok_or("no subscriber")?;
    assert!(kept.is_unsubscribed);
    assert_eq!(kept.subscribed_resource_ids, vec!["res-1".to_string()]);

    // An old unsubscribe link of nobody's, of a subscriber whose page is
    // gone, or of one whose page's URL no header can carry, is out of date.
    let orphan = Uuid::new_v4().to_string();
    state
        .store
        .upsert_subscriber(subscriber(&orphan, &Uuid::new_v4().to_string()))
        .await;
    let stranded = Uuid::new_v4().to_string();
    state
        .store
        .upsert_subscriber(subscriber(&stranded, &broken_id))
        .await;
    for id in [Uuid::new_v4().to_string(), orphan, stranded] {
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

    // The state before a new one ends where the new one starts, as Node's
    // timeline service ends it, even one that had ended already.
    let earlier = Utc::now() - Duration::hours(2);
    let record = ScheduledMaintenanceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.clone(),
        title: "Upgrade".to_string(),
        description: String::new(),
        starts_at: earlier,
        ends_at: earlier + Duration::hours(4),
        current_stage: MaintenanceStage::Scheduled,
        current_state_name: "Scheduled".to_string(),
        monitor_ids: Vec::new(),
        status_page_ids: Vec::new(),
        timeline: vec![MaintenanceTimelineRow {
            stage: MaintenanceStage::Scheduled,
            state_name: "Scheduled".to_string(),
            starts_at: earlier,
            ends_at: Some(earlier + Duration::minutes(1)),
        }],
        attachments: BTreeMap::new(),
        public_note_approvals: BTreeMap::new(),
        updated_at: earlier,
    };
    // A maintenance event that is not there, and a stage not named.
    state
        .store
        .upsert_scheduled_maintenance(record.clone())
        .await;
    let writer = user_headers("owner", &project_id);
    for (id, body, status, message) in [
        (
            Uuid::new_v4().to_string(),
            json!({ "stage": "ongoing" }),
            StatusCode::NOT_FOUND,
            "Scheduled maintenance not found.",
        ),
        (
            record.id.clone(),
            json!({}),
            StatusCode::BAD_REQUEST,
            "stage is required.",
        ),
    ] {
        let refused = send_json(
            &router,
            Method::POST,
            &format!("/api/scheduled-maintenance/{id}/transition"),
            &writer,
            &body,
        )
        .await?;
        assert_eq!(refused.status, status, "{id}");
        assert_eq!(refused.json()?["message"], message, "{id}");
    }

    let outcome = transition_scheduled_maintenance(
        &state,
        record,
        MaintenanceStage::Ongoing,
        "Ongoing".to_string(),
        &[],
    )?;
    let timeline = &outcome.record.timeline;
    assert_eq!(timeline.len(), 2);
    assert_eq!(timeline[0].ends_at, Some(timeline[1].starts_at));
    assert_eq!(timeline[1].ends_at, None);
    Ok(())
}
