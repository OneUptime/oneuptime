use super::*;
use crate::state::{
    AlertRecord, InMemoryIncidentsStore, InMemoryOnCallStore, IncidentRecord, IncidentsDomainState,
    IncidentsStore, ManualClock, PrivacyScope, WhoWasToldEntry,
};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use serde_json::json;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

fn entry(channel: &str, status: &str) -> WhoWasToldEntry {
    WhoWasToldEntry {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        record_kind: "incident".to_string(),
        record_id: Uuid::new_v4().to_string(),
        channel: channel.to_string(),
        recipient_label: "ops@example.com".to_string(),
        status: status.to_string(),
        sent_at: Utc::now(),
        restricted: false,
        user_id: None,
        user_name: None,
        status_message: None,
        error_code: None,
        workspace_type: None,
        channel_id: None,
        channel_name: None,
        address: None,
        is_on_call_page: false,
    }
}

#[test]
fn meta_status_and_aggregation_helpers_cover_every_channel_and_state() {
    ou_testkit::trace_everything();
    for (ch, expected_kind, expected_ch, expected_ws) in [
        ("Email", "Email", "Email", None),
        ("SMS", "SMS", "SMS", None),
        ("Call", "Call", "Call", None),
        ("Push", "Push", "Push", None),
        ("WhatsApp", "WhatsApp", "WhatsApp", None),
        ("Telegram", "Telegram", "Telegram", None),
        ("Webhook", "Webhook", "Webhook", None),
        ("Slack", "Workspace", "Slack", Some("Slack")),
        (
            "Microsoft Teams",
            "Workspace",
            "MicrosoftTeams",
            Some("MicrosoftTeams"),
        ),
        ("Mattermost", "Workspace", "Mattermost", Some("Mattermost")),
        ("Matrix", "Workspace", "Matrix", Some("Matrix")),
        ("Other", "Workspace", "Slack", Some("Slack")),
    ] {
        let (k, c, ws, _) = who_was_told_log_meta(&entry(ch, "Sent"));
        assert_eq!((k, c, ws), (expected_kind, expected_ch, expected_ws));
    }

    assert_eq!(
        who_was_told_delivery_status("Email", "Delivered"),
        "Delivered"
    );
    assert_eq!(who_was_told_delivery_status("Email", "Success"), "Sent");
    assert_eq!(who_was_told_delivery_status("SMS", "Undelivered"), "Failed");
    assert_eq!(
        who_was_told_delivery_status("Call", "no-answer"),
        "NotAnswered"
    );
    assert_eq!(who_was_told_delivery_status("Call", "busy"), "NotAnswered");
    assert_eq!(who_was_told_delivery_status("SMS", "busy"), "Sent");
    assert_eq!(who_was_told_delivery_status("Call", "ringing"), "Sending");
    assert_eq!(who_was_told_delivery_status("Email", "mystery"), "Sent");

    // aggregate_person_status across all branches
    assert_eq!(
        aggregate_person_status(&[json!({"status": "Acknowledged"})], &[], 0),
        "Acknowledged"
    );
    assert_eq!(
        aggregate_person_status(&[], &[json!({"status": "Delivered"})], 0),
        "Told"
    );
    assert_eq!(
        aggregate_person_status(&[json!({"status": "Paged", "channels": ["SMS"]})], &[], 0),
        "Told"
    );
    assert_eq!(aggregate_person_status(&[], &[], 1), "Sending");
    assert_eq!(
        aggregate_person_status(&[], &[json!({"status": "Sending"})], 0),
        "Sending"
    );
    assert_eq!(
        aggregate_person_status(&[], &[json!({"status": "Failed"})], 0),
        "Failed"
    );
    assert_eq!(
        aggregate_person_status(&[json!({"status": "Failed"})], &[], 0),
        "Failed"
    );
    assert_eq!(
        aggregate_person_status(&[json!({"status": "Skipped"})], &[], 0),
        "Skipped"
    );
    assert_eq!(
        aggregate_person_status(&[json!({"status": "Paged", "channels": []})], &[], 0),
        "Told"
    );
    assert_eq!(aggregate_person_status(&[], &[], 0), "Sending");
}

#[tokio::test]
async fn who_was_told_http_handlers_cover_incidents_alerts_channels_privacy_and_hidden_counts() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single() else {
        return;
    };
    let project_id = Uuid::new_v4().to_string();
    let owner_id = Uuid::new_v4().to_string();
    let viewer_id = Uuid::new_v4().to_string();
    let user_a = Uuid::new_v4().to_string();
    let inc_id = Uuid::new_v4().to_string();
    let priv_inc_id = Uuid::new_v4().to_string();
    let alert_id = Uuid::new_v4().to_string();

    let inc_store = Arc::new(InMemoryIncidentsStore::default());
    let oncall_store = Arc::new(InMemoryOnCallStore::default());

    let _ = inc_store
        .upsert_incident(IncidentRecord {
            id: inc_id.clone(),
            project_id: project_id.clone(),
            title: "API Outage".to_string(),
            description: String::new(),
            current_incident_state_id: Uuid::new_v4().to_string(),
            incident_severity_id: None,
            incident_number: 1,
            incident_number_with_prefix: "INC-1".to_string(),
            declared_at: Some(now),
            created_at: now,
            root_cause: None,
            postmortem_note: String::new(),
            postmortem_attachment_ids: Vec::new(),
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            status_page_ids: Vec::new(),
            status_pages_notified_on_creation: Vec::new(),
            privacy: PrivacyScope::default(),
            is_visible_on_status_page: true,
        })
        .await;
    let _ = inc_store
        .upsert_incident(IncidentRecord {
            id: priv_inc_id.clone(),
            project_id: project_id.clone(),
            title: "Secret".to_string(),
            description: String::new(),
            current_incident_state_id: Uuid::new_v4().to_string(),
            incident_severity_id: None,
            incident_number: 2,
            incident_number_with_prefix: "INC-2".to_string(),
            declared_at: Some(now),
            created_at: now,
            root_cause: None,
            postmortem_note: String::new(),
            postmortem_attachment_ids: Vec::new(),
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            status_page_ids: Vec::new(),
            status_pages_notified_on_creation: Vec::new(),
            privacy: PrivacyScope {
                is_private: true,
                owner_user_ids: vec![owner_id.clone()],
                owner_team_ids: Vec::new(),
            },
            is_visible_on_status_page: false,
        })
        .await;
    let _ = inc_store
        .upsert_alert(AlertRecord {
            id: alert_id.clone(),
            project_id: project_id.clone(),
            title: "CPU Alert".to_string(),
            description: String::new(),
            current_alert_state_id: Uuid::new_v4().to_string(),
            alert_severity_id: None,
            alert_number: 1,
            alert_number_with_prefix: "ALT-1".to_string(),
            created_at: now,
            monitor_id: None,
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            affected_resource_id: None,
            series_fingerprint: None,
            privacy: PrivacyScope::default(),
        })
        .await;

    // Seed notification log entries: person-targeted failed SMS, Slack channel, Webhook channel, restricted entry
    let _ = inc_store
        .add_who_was_told(WhoWasToldEntry {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            record_kind: "incident".to_string(),
            record_id: inc_id.clone(),
            channel: "SMS".to_string(),
            recipient_label: "+15551112222".to_string(),
            status: "Error".to_string(),
            sent_at: now + Duration::seconds(5),
            restricted: false,
            user_id: Some(user_a.clone()),
            user_name: Some("Alice".to_string()),
            status_message: Some("Twilio 30001".to_string()),
            error_code: Some("30001".to_string()),
            workspace_type: None,
            channel_id: None,
            channel_name: None,
            address: Some("+15551112222".to_string()),
            is_on_call_page: true,
        })
        .await;
    let _ = inc_store
        .add_who_was_told(WhoWasToldEntry {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            record_kind: "incident".to_string(),
            record_id: inc_id.clone(),
            channel: "Slack".to_string(),
            recipient_label: "#incidents".to_string(),
            status: "Sent".to_string(),
            sent_at: now + Duration::seconds(6),
            restricted: false,
            user_id: None,
            user_name: None,
            status_message: None,
            error_code: None,
            workspace_type: Some("Slack".to_string()),
            channel_id: Some("C123".to_string()),
            channel_name: Some("#incidents".to_string()),
            address: None,
            is_on_call_page: false,
        })
        .await;
    let _ = inc_store
        .add_who_was_told(WhoWasToldEntry {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            record_kind: "incident".to_string(),
            record_id: inc_id.clone(),
            channel: "Webhook".to_string(),
            recipient_label: "https://hooks.example.com".to_string(),
            status: "Failed".to_string(),
            sent_at: now + Duration::seconds(7),
            restricted: true,
            user_id: None,
            user_name: None,
            status_message: Some("HTTP 500".to_string()),
            error_code: None,
            workspace_type: None,
            channel_id: None,
            channel_name: None,
            address: Some("https://hooks.example.com".to_string()),
            is_on_call_page: false,
        })
        .await;

    let resolver = Arc::new(InMemoryAuthResolver::new("who-was-told-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.clone(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    for (uid, perms) in [
        (&owner_id, vec![UserPermission::allow("ProjectOwner")]),
        (
            &viewer_id,
            vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("ReadProjectAlert"),
            ],
        ),
    ] {
        resolver.set_user_global_permissions(
            uid.clone(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.clone()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            uid.clone(),
            project_id.clone(),
            UserTenantAccessPermission {
                permissions: perms,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    let Ok(owner_tok) = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.clone(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    }) else {
        return;
    };
    let Ok(viewer_tok) = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: viewer_id.clone(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    }) else {
        return;
    };

    let state = IncidentsDomainState::new(
        resolver,
        inc_store,
        oncall_store,
        Arc::new(crate::state::ReferenceAiDraftProvider),
        Arc::new(crate::state::ReferenceTranscriptProvider::default()),
        Arc::new(crate::state::RecordingNotificationDispatcher::default()),
        "test-secret-0123456789abcdef0123",
        Arc::new(ManualClock::new(now)),
        crate::state::IncidentsSharedParts::in_process(),
    );
    let router = crate::build_router(state);

    let call = |uri: String, tok: String| {
        let app = router.clone();
        let pid = project_id.clone();
        async move {
            let Ok(req) = Request::builder()
                .method(Method::GET)
                .uri(&uri)
                .header(HEADER_PROJECT_ID, pid)
                .header("authorization", format!("Bearer {tok}"))
                .body(Body::empty())
            else {
                return (StatusCode::INTERNAL_SERVER_ERROR, Value::Null);
            };
            let Ok(resp) = app.oneshot(req).await;
            let st = resp.status();
            let body = resp
                .into_body()
                .collect()
                .await
                .map(|c| c.to_bytes())
                .unwrap_or_default();
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            (st, v)
        }
    };

    // Owner sees all people and channels. The runs are read as whoever asks may read them, which
    // takes PostgreSQL: `who_was_told_pg` has them.
    let (st, body) = call(
        format!("/who-was-told/incident/{inc_id}"),
        owner_tok.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    assert_eq!(body["recordKind"], "Incident");
    assert_eq!(body["people"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["channels"].as_array().map(Vec::len), Some(2));
    assert_eq!(body["hiddenNotificationCount"], 0);

    // Viewer lacks log permissions -> hiddenNotificationCount=3
    let (st_v, body_v) = call(
        format!("/who-was-told/incident/{inc_id}"),
        viewer_tok.clone(),
    )
    .await;
    assert_eq!(st_v, StatusCode::OK);
    assert_eq!(body_v["hiddenNotificationCount"], 3);

    // Private incident returns 404 to non-owner viewer
    let (st_priv, _) = call(
        format!("/who-was-told/incident/{priv_inc_id}"),
        viewer_tok.clone(),
    )
    .await;
    assert_eq!(st_priv, StatusCode::NOT_FOUND);

    // Invalid UUID -> 400
    let (st_bad, _) = call(
        "/who-was-told/incident/not-a-uuid".to_string(),
        owner_tok.clone(),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    // Alert endpoint works + 404 for unknown alert
    let (st_alt, body_alt) =
        call(format!("/who-was-told/alert/{alert_id}"), owner_tok.clone()).await;
    assert_eq!(st_alt, StatusCode::OK);
    assert_eq!(body_alt["recordKind"], "Alert");
    let (st_alt_404, _) = call(format!("/who-was-told/alert/{}", Uuid::new_v4()), owner_tok).await;
    assert_eq!(st_alt_404, StatusCode::NOT_FOUND);
}
