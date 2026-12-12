//! Comprehensive HTTP & unit tests for Wave 5 Status Pages, Subscribers (incl.
//! legacy non-mutating unsubscribe), RSS & `/llms.txt`, Scheduled Maintenance
//! (forward-only stages, batched pause [1000] / release [8], overlapping hold),
//! and Public / Custom-Domain Forms + Staff Follow-Up.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use common::{send, send_json, user_headers, TestResult};
use ou_domain_platform::state::{
    FormRecord, MaintenanceStage, PlatformDomainState, ScheduledMaintenanceRecord,
    StatusPageRecord, StatusPageSubscriberRecord,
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
use std::sync::Arc;
use uuid::Uuid;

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
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/status-page/cname-verification/tok123",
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
            "/api/status-page/custom-domain-readiness/proof123",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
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
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/forms/{page_id}/{form_id}/follow-up"),
            &[],
            &json!({ "recordId": rec_id })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/forms/{page_id}/{form_id}/follow-up/reply"),
            &[],
            &json!({ "recordId": rec_id, "message": "Still down" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/forms/{page_id}/{form_id}/follow-up/people"),
            &[],
            &json!({ "recordId": rec_id, "email": "cc@acme.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/forms/{page_id}/{form_id}/follow-up/stop"),
            &[],
            &json!({ "recordId": rec_id, "email": "cc@acme.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );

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
            cname_verification_token: Some("cname-form".to_string()),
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
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/form/public/{share_key}/follow-up"),
            &same_origin_hdrs,
            &json!({ "recordId": record_id })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/form/public/{share_key}/follow-up/reply"),
            &same_origin_hdrs,
            &json!({ "recordId": record_id, "message": "More info" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/form/public/{share_key}/follow-up/people"),
            &same_origin_hdrs,
            &json!({ "recordId": record_id, "email": "bob@acme.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/form/public/{share_key}/follow-up/stop"),
            &same_origin_hdrs,
            &json!({ "recordId": record_id, "email": "bob@acme.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    let mine = send(
        &router,
        Method::GET,
        &format!("/api/form/public/{share_key}/follow-up/mine?email=alice@acme.test"),
        &same_origin_hdrs,
        None,
    )
    .await?;
    assert_eq!(mine.status, StatusCode::OK);
    assert_eq!(mine.json()?["requests"].as_array().map(Vec::len), Some(1));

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
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/form/custom-domain/follow-up",
            &cd_hdrs,
            &json!({ "recordId": cd_rec_id })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/form/custom-domain/follow-up/reply",
            &cd_hdrs,
            &json!({ "recordId": cd_rec_id, "message": "Hi" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/form/custom-domain/follow-up/people",
            &cd_hdrs,
            &json!({ "recordId": cd_rec_id, "email": "x@acme.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/form/custom-domain/follow-up/stop",
            &cd_hdrs,
            &json!({ "recordId": cd_rec_id, "email": "x@acme.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/form/custom-domain/follow-up/mine?email=cd@acme.test",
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
            "/api/form/custom-domain/cname-verification/tok",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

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
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/status-page/.well-known/acme-challenge/missing",
            &[("host", "noindex.acme.test")],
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
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/forms/{noindex_id}/{form_id}/follow-up"),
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
            &format!("/api/status-page/forms/{noindex_id}/{form_id}/follow-up"),
            &[],
            &json!({ "recordId": "missing" })
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/forms/{noindex_id}/{form_id}/follow-up/reply"),
            &[],
            &json!({ "recordId": "x", "message": "" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/forms/{noindex_id}/{form_id}/follow-up/people"),
            &[],
            &json!({ "recordId": "x", "email": "bad" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/forms/{noindex_id}/{form_id}/follow-up/stop"),
            &[],
            &json!({ "recordId": "x", "email": "" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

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
