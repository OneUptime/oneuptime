//! Wave 1 live PostgreSQL + mock-HTTP integration tests for `#16204`:
//! - `live_transcripts.rs` (`PgTranscriptProvider`: Zoom, Microsoft Teams, Google Meet,
//!   legacy static tokens, encrypted secrets with key rotation, stored transcript short-circuit,
//!   SSRF policy enforcement, oversize refusal, error status classification).
//! - `policy_runs/run_message.rs` (`render_run_message_plain_text`, `render_run_message_markdown`,
//!   `read_run_message_view`, `refresh_on_call_policy_run_message_now` against mock Slack & Teams,
//!   untrusted Teams service URL refusal, `RunMessageRefresher` coalescing, `OnCallWorkspaceMessaging`).
//! - `rule_run.rs` (`run_pass` for `AddLabels`, `AddOwners`, `MarkPrivate` + refusal paths +
//!   `run_sync_pass` for `StatusPageMonitorRule`, `StatusPageMonitorGroupRule`,
//!   `ServiceLevelObjectiveMonitorRule`).
//! - `link_pages.rs` (`render_acknowledge_page`, `handle_acknowledge_post`, `render_pass_on_page`,
//!   `handle_pass_on_post` across Incident, Alert, IncidentEpisode, AlertEpisode, TestPage, Observer,
//!   HTML & JSON, invalid/expired/already-answered/resolved/pass-on multi-level & refusal states).

use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::routing::{get, post, put};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::workspace_messaging::{
    WorkspaceChannelNameSource, WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage,
    WorkspaceMessagesOfMany, WorkspaceMessaging, WorkspaceRecord, WorkspaceType,
};
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::escalation::{
    ExecutionLogRecord, ExecutionLogTimelineRecord, OnCallDutyPolicyStatus, TriggeredRecordKind,
    UserNotificationExecutionStatus, UserOnCallLogRecord, UserOnCallLogTimelineRecord,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::link_pages::{
    handle_acknowledge_post, handle_pass_on_post, render_acknowledge_page, render_pass_on_page,
    ACKNOWLEDGE_LINK_REFUSED, OBSERVER_LINK_REFUSED, PASS_ON_LINK_REFUSED,
};
use ou_domain_incidents::live_transcripts::{PgTranscriptProvider, MAX_PROVIDER_TRANSCRIPT_BYTES};
use ou_domain_incidents::page_links::{sign_page_link_token, PAGE_LINK_TOKEN_PARAM};
use ou_domain_incidents::policy_runs::run_message::{
    content_hash_of, message_key_for_run, read_run_message_view,
    refresh_on_call_policy_run_message_now, render_run_message_markdown,
    render_run_message_plain_text, OnCallPolicyRunView, OnCallWorkspaceMessaging, RunMessageConfig,
    RunMessageRefresher, RunPersonLine,
};
use ou_domain_incidents::rule_run::{
    run_pass, run_sync_pass, RuleAction, RuleRunPass, SyncRule, SyncRuleRun,
};
use ou_domain_incidents::rules::RuleRecordKind;
use ou_domain_incidents::state::{
    AlertRecord, CallSummaryStatus, DomainError, EpisodeKind, EpisodeRecord, EscalationRuleRecord,
    InMemoryIncidentsStore, InMemoryOnCallStore, IncidentRecord, IncidentVideoCallRecord,
    IncidentsDomainState, IncidentsSharedParts, OnCallPolicyRecord, PrivacyScope,
    ProviderTranscriptResult, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
    StateDefinition, StateTimelineRecordKind, SystemClock, TranscriptProvider,
    UndeliveredNotificationDispatcher,
};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::monitor_rules::slos::SloMonitors;
use ou_model_hooks::monitor_rules::status_pages::{MONITORS, MONITOR_GROUPS};
use ou_model_hooks::DashboardUrl;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ENC_SECRET: &str = "wave1-enc-secret-0123456789abcdef";
const PREV_ENC_SECRET: &str = "wave1-prev-secret-fedcba9876543210";

async fn read_body_string(resp: axum::response::Response) -> TestResult<String> {
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

// ============================================================================
// 1. live_transcripts.rs (PgTranscriptProvider)
// ============================================================================

async fn spawn_transcript_mock_server(
    base_url_slot: Arc<tokio::sync::RwLock<String>>,
) -> TestResult<String> {
    let app = Router::new()
        .route(
            "/zoom/meetings/{meeting_id}/recordings",
            get(
                |AxumPath(mid): AxumPath<String>,
                 AxumState(slot): AxumState<Arc<tokio::sync::RwLock<String>>>| async move {
                    let base = slot.read().await.clone();
                    match mid.as_str() {
                        "zoom-ok" => (
                            StatusCode::OK,
                            json!({
                                "recording_files": [
                                    { "recording_type": "shared_screen", "file_type": "MP4", "download_url": "" },
                                    { "recording_type": "audio_transcript", "file_type": "TRANSCRIPT", "download_url": format!("{base}/dl/vtt-ok") }
                                ]
                            })
                            .to_string(),
                        ),
                        "zoom-dl-403" => (
                            StatusCode::OK,
                            json!({
                                "recording_files": [
                                    { "file_type": "VTT", "download_url": format!("{base}/dl/forbidden") }
                                ]
                            })
                            .to_string(),
                        ),
                        "zoom-dl-empty" => (
                            StatusCode::OK,
                            json!({
                                "recording_files": [
                                    { "file_type": "VTT", "download_url": format!("{base}/dl/empty") }
                                ]
                            })
                            .to_string(),
                        ),
                        "zoom-oversize" => (
                            StatusCode::OK,
                            json!({
                                "recording_files": [
                                    { "file_type": "VTT", "download_url": format!("{base}/dl/huge") }
                                ]
                            })
                            .to_string(),
                        ),
                        "zoom-no-file" => (StatusCode::OK, json!({ "recording_files": [] }).to_string()),
                        "zoom-401" => (StatusCode::UNAUTHORIZED, "unauthorized".to_string()),
                        "zoom-404" => (StatusCode::NOT_FOUND, "not found".to_string()),
                        _ => (StatusCode::INTERNAL_SERVER_ERROR, "boom".to_string()),
                    }
                },
            ),
        )
        .route(
            "/dl/{kind}",
            get(|AxumPath(kind): AxumPath<String>| async move {
                match kind.as_str() {
                    "vtt-ok" => (
                        StatusCode::OK,
                        "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nAlice: DB pool fixed".to_string(),
                    ),
                    "forbidden" => (StatusCode::FORBIDDEN, "no access".to_string()),
                    "empty" => (StatusCode::OK, "   \n ".to_string()),
                    "huge" => (StatusCode::OK, "x".repeat(MAX_PROVIDER_TRANSCRIPT_BYTES + 128)),
                    _ => (StatusCode::NOT_FOUND, String::new()),
                }
            }),
        )
        .route(
            "/teams/me/onlineMeetings/{meeting_id}/transcripts",
            get(|AxumPath(mid): AxumPath<String>| async move {
                match mid.as_str() {
                    "teams-ok" => (StatusCode::OK, json!({ "value": [{ "id": "t-1" }] }).to_string()),
                    "teams-empty" => (StatusCode::OK, json!({ "value": [] }).to_string()),
                    "teams-dl-err" => (StatusCode::OK, json!({ "value": [{ "id": "t-fail" }] }).to_string()),
                    "teams-403" => (StatusCode::FORBIDDEN, "denied".to_string()),
                    _ => (StatusCode::INTERNAL_SERVER_ERROR, "err".to_string()),
                }
            }),
        )
        .route(
            "/teams/me/onlineMeetings/{meeting_id}/transcripts/{tid}/content",
            get(|AxumPath((_mid, tid)): AxumPath<(String, String)>| async move {
                if tid == "t-1" {
                    (
                        StatusCode::OK,
                        "WEBVTT\n\n00:00:02.000 --> 00:00:04.000\nTeams ok".to_string(),
                    )
                } else {
                    (StatusCode::INTERNAL_SERVER_ERROR, String::new())
                }
            }),
        )
        .route(
            "/meet/v2/conferenceRecords/{meeting_id}/transcripts",
            get(|AxumPath(mid): AxumPath<String>| async move {
                match mid.as_str() {
                    "meet-ok" => (
                        StatusCode::OK,
                        json!({ "transcripts": [{ "name": "conferenceRecords/meet-ok/transcripts/tr1" }] })
                            .to_string(),
                    ),
                    "meet-empty" => (StatusCode::OK, json!({ "transcripts": [] }).to_string()),
                    "meet-entries-err" => (
                        StatusCode::OK,
                        json!({ "transcripts": [{ "name": "conferenceRecords/bad/transcripts/err" }] })
                            .to_string(),
                    ),
                    "meet-entries-empty" => (
                        StatusCode::OK,
                        json!({ "transcripts": [{ "name": "conferenceRecords/empty/transcripts/e0" }] })
                            .to_string(),
                    ),
                    "meet-401" => (StatusCode::UNAUTHORIZED, "denied".to_string()),
                    _ => (StatusCode::BAD_GATEWAY, "err".to_string()),
                }
            }),
        )
        .route(
            "/meet/v2/conferenceRecords/{rec}/transcripts/{tr}/entries",
            get(|AxumPath((rec, _tr)): AxumPath<(String, String)>| async move {
                match rec.as_str() {
                    "meet-ok" => (
                        StatusCode::OK,
                        json!({
                            "transcriptEntries": [
                                { "participant": "Alice", "text": "Deploying rollback" },
                                { "participant": "", "text": "Confirmed healthy" },
                                { "participant": "Bob", "text": "   " }
                            ]
                        })
                        .to_string(),
                    ),
                    "empty" => (StatusCode::OK, json!({ "transcriptEntries": [] }).to_string()),
                    _ => (StatusCode::INTERNAL_SERVER_ERROR, "err".to_string()),
                }
            }),
        )
        .with_state(base_url_slot.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base_url = format!("http://{addr}");
    *base_url_slot.write().await = base_url.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base_url)
}

fn stub_call(
    id: Uuid,
    project_id: Uuid,
    incident_id: Uuid,
    provider: &str,
) -> IncidentVideoCallRecord {
    IncidentVideoCallRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        incident_id: incident_id.to_string(),
        provider: provider.to_string(),
        title: "Bridge".to_string(),
        transcript: None,
        transcript_source: None,
        call_summary_status: CallSummaryStatus::NotStarted,
        call_summary: None,
        call_summary_text: None,
        suggested_root_cause: None,
        root_cause_suggestion_status: None,
        root_cause_suggestion_reviewed_at: None,
        root_cause_suggestion_reviewed_by_user_id: None,
        posted_channel_names: Vec::new(),
        undeletable_channel_names: Vec::new(),
    }
}

#[tokio::test]
async fn live_transcripts_all_providers_status_codes_and_fallbacks_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slot = Arc::new(tokio::sync::RwLock::new(String::new()));
    let base_url = spawn_transcript_mock_server(slot).await?;

    let project_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'TrProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("tr-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ef4444', 1, TRUE)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'Sev 1', 'sev-1', '#ef4444', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix")
           VALUES ($1, 1, $2, 'Call test', 'call-test', $3, $4, 1, '#1')"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;

    let loopback_ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    };
    let provider =
        PgTranscriptProvider::new(pool.clone(), ENC_SECRET, Some(PREV_ENC_SECRET.to_string()))
            .with_zoom_base_url(format!("{base_url}/zoom"))
            .with_teams_base_url(format!("{base_url}/teams"))
            .with_google_meet_base_url(format!("{base_url}/meet"))
            .with_ssrf_policy(loopback_ssrf);
    assert!(format!("{provider:?}").contains("PgTranscriptProvider"));

    assert!(matches!(
        provider
            .fetch_from_provider(
                "bad-uuid",
                &stub_call(Uuid::new_v4(), project_id, incident_id, "Zoom")
            )
            .await,
        Err(DomainError::BadData(_))
    ));
    let mut bad_call = stub_call(Uuid::new_v4(), project_id, incident_id, "Zoom");
    bad_call.id = "not-a-uuid".to_string();
    assert!(matches!(
        provider
            .fetch_from_provider(&project_id.to_string(), &bad_call)
            .await,
        Err(DomainError::BadData(_))
    ));

    let missing_res = provider
        .fetch_from_provider(
            &project_id.to_string(),
            &stub_call(Uuid::new_v4(), project_id, incident_id, "Zoom"),
        )
        .await?;
    assert!(matches!(
        missing_res,
        ProviderTranscriptResult::Unavailable { .. }
    ));

    let insert_conn = |pool: PgPool, conn_id: Uuid, prov: String, auth: String, secrets: String| async move {
        sqlx::query(
            r#"INSERT INTO "VideoCallConnection"
               ("_id", version, "projectId", name, provider, "authMethod", config, secrets, "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, '{}'::jsonb, $6, NOW(), NOW())"#,
        )
        .bind(conn_id)
        .bind(project_id)
        .bind(format!("conn-{prov}"))
        .bind(prov)
        .bind(auth)
        .bind(secrets)
        .execute(&pool)
        .await
    };
    let insert_call = |pool: PgPool,
                       call_id: Uuid,
                       prov: String,
                       conn_id: Option<Uuid>,
                       ext_id: Option<String>,
                       transcript: Option<String>| async move {
        sqlx::query(
            r#"INSERT INTO "IncidentVideoCall"
               ("_id", version, "projectId", "incidentId", provider, "videoCallConnectionId", title, "joinUrl", "externalMeetingId", transcript)
               VALUES ($1, 1, $2, $3, $4, $5, 'Bridge', 'https://example.com/j', $6, $7)"#,
        )
        .bind(call_id)
        .bind(project_id)
        .bind(incident_id)
        .bind(prov)
        .bind(conn_id)
        .bind(ext_id)
        .bind(transcript)
        .execute(&pool)
        .await
    };

    // Stored transcript short-circuit
    let stored_call_id = Uuid::new_v4();
    insert_call(
        pool.clone(),
        stored_call_id,
        "Zoom".to_string(),
        None,
        None,
        Some("Already stored".to_string()),
    )
    .await?;
    let res = provider
        .fetch_from_provider(
            &project_id.to_string(),
            &stub_call(stored_call_id, project_id, incident_id, "Zoom"),
        )
        .await?;
    assert!(
        matches!(res, ProviderTranscriptResult::Found { text, .. } if text == "Already stored")
    );

    // Missing externalMeetingId -> NotAsked
    let no_ext_id = Uuid::new_v4();
    insert_call(
        pool.clone(),
        no_ext_id,
        "Zoom".to_string(),
        None,
        None,
        None,
    )
    .await?;
    assert!(matches!(
        provider
            .fetch_from_provider(
                &project_id.to_string(),
                &stub_call(no_ext_id, project_id, incident_id, "Zoom")
            )
            .await?,
        ProviderTranscriptResult::Unavailable { .. }
    ));

    // Missing VideoCallConnection -> NotAsked
    let no_conn_id = Uuid::new_v4();
    insert_call(
        pool.clone(),
        no_conn_id,
        "UnknownVendor".to_string(),
        None,
        Some("m-1".to_string()),
        None,
    )
    .await?;
    assert!(matches!(
        provider
            .fetch_from_provider(
                &project_id.to_string(),
                &stub_call(no_conn_id, project_id, incident_id, "UnknownVendor")
            )
            .await?,
        ProviderTranscriptResult::Unavailable { .. }
    ));

    // Legacy static-token Zoom connection encrypted with PREVIOUS secret (exercises key rotation)
    let zoom_conn_ok = Uuid::new_v4();
    let enc_zoom_prev = ou_crypto::encrypt(
        &json!({ "accessToken": "tok-zoom", "grantedScope": "recording:read" }).to_string(),
        PREV_ENC_SECRET,
    );
    insert_conn(
        pool.clone(),
        zoom_conn_ok,
        "Zoom".to_string(),
        "Static".to_string(),
        enc_zoom_prev,
    )
    .await?;

    for (mid, expected_kind) in [
        ("zoom-ok", "found"),
        ("zoom-401", "PermissionMissing"),
        ("zoom-404", "NotReady"),
        ("zoom-500", "NotReady"),
        ("zoom-no-file", "NotReady"),
        ("zoom-dl-403", "PermissionMissing"),
        ("zoom-dl-empty", "NotReady"),
        ("zoom-oversize", "err_bad_data"),
    ] {
        let cid = Uuid::new_v4();
        insert_call(
            pool.clone(),
            cid,
            "Zoom".to_string(),
            Some(zoom_conn_ok),
            Some(mid.to_string()),
            None,
        )
        .await?;
        let out = provider
            .fetch_from_provider(
                &project_id.to_string(),
                &stub_call(cid, project_id, incident_id, "Zoom"),
            )
            .await;
        match expected_kind {
            "found" => assert!(
                matches!(out?, ProviderTranscriptResult::Found { format, .. } if format == "vtt")
            ),
            "err_bad_data" => assert!(matches!(out, Err(DomainError::BadData(_)))),
            reason => assert!(
                matches!(out?, ProviderTranscriptResult::Unavailable { reason: r, .. } if r == reason),
                "mid={mid}"
            ),
        }
    }

    // Zoom missing transcript scope
    let zoom_bad_scope = Uuid::new_v4();
    insert_conn(
        pool.clone(),
        zoom_bad_scope,
        "Zoom".to_string(),
        "Static".to_string(),
        json!({ "access_token": "tok-z", "scope": "meeting:write" }).to_string(),
    )
    .await?;
    let cid_scope = Uuid::new_v4();
    insert_call(
        pool.clone(),
        cid_scope,
        "Zoom".to_string(),
        Some(zoom_bad_scope),
        Some("zoom-ok".to_string()),
        None,
    )
    .await?;
    assert!(matches!(
        provider.fetch_from_provider(&project_id.to_string(), &stub_call(cid_scope, project_id, incident_id, "Zoom")).await?,
        ProviderTranscriptResult::Unavailable { reason, .. } if reason == "PermissionMissing"
    ));

    // Teams (fallback lookup by provider name when videoCallConnectionId is NULL)
    let teams_conn = Uuid::new_v4();
    insert_conn(
        pool.clone(),
        teams_conn,
        "MicrosoftTeams".to_string(),
        "Static".to_string(),
        json!({ "accessToken": "tok-teams" }).to_string(),
    )
    .await?;
    for (mid, expected) in [
        ("teams-ok", "found"),
        ("teams-403", "PermissionMissing"),
        ("teams-500", "NotReady"),
        ("teams-empty", "NotReady"),
        ("teams-dl-err", "NotReady"),
    ] {
        let cid = Uuid::new_v4();
        insert_call(
            pool.clone(),
            cid,
            "MicrosoftTeams".to_string(),
            None,
            Some(mid.to_string()),
            None,
        )
        .await?;
        let out = provider
            .fetch_from_provider(
                &project_id.to_string(),
                &stub_call(cid, project_id, incident_id, "MicrosoftTeams"),
            )
            .await?;
        if expected == "found" {
            assert!(
                matches!(out, ProviderTranscriptResult::Found { format, .. } if format == "vtt")
            );
        } else {
            assert!(
                matches!(out, ProviderTranscriptResult::Unavailable { reason, .. } if reason == expected),
                "mid={mid}"
            );
        }
    }

    // Google Meet
    let meet_conn = Uuid::new_v4();
    insert_conn(
        pool.clone(),
        meet_conn,
        "GoogleMeet".to_string(),
        "Static".to_string(),
        json!({ "accessToken": "tok-meet" }).to_string(),
    )
    .await?;
    for (mid, expected) in [
        ("meet-ok", "found"),
        ("meet-401", "PermissionMissing"),
        ("meet-502", "NotReady"),
        ("meet-empty", "NotReady"),
        ("meet-entries-err", "NotReady"),
        ("meet-entries-empty", "NotReady"),
    ] {
        let cid = Uuid::new_v4();
        insert_call(
            pool.clone(),
            cid,
            "GoogleMeet".to_string(),
            Some(meet_conn),
            Some(mid.to_string()),
            None,
        )
        .await?;
        let out = provider
            .fetch_from_provider(
                &project_id.to_string(),
                &stub_call(cid, project_id, incident_id, "GoogleMeet"),
            )
            .await?;
        if expected == "found" {
            assert!(matches!(
                out,
                ProviderTranscriptResult::Found { text, format }
                    if format == "text"
                        && text.contains("Alice: Deploying rollback")
                        && text.contains("Confirmed healthy")
            ));
        } else {
            assert!(
                matches!(out, ProviderTranscriptResult::Unavailable { reason, .. } if reason == expected),
                "mid={mid}"
            );
        }
    }

    // Unknown provider with valid connection -> NotAsked
    let unk_conn = Uuid::new_v4();
    insert_conn(
        pool.clone(),
        unk_conn,
        "Webex".to_string(),
        "Static".to_string(),
        json!({ "accessToken": "t" }).to_string(),
    )
    .await?;
    let unk_cid = Uuid::new_v4();
    insert_call(
        pool.clone(),
        unk_cid,
        "Webex".to_string(),
        Some(unk_conn),
        Some("m1".to_string()),
        None,
    )
    .await?;
    assert!(matches!(
        provider
            .fetch_from_provider(
                &project_id.to_string(),
                &stub_call(unk_cid, project_id, incident_id, "Webex")
            )
            .await?,
        ProviderTranscriptResult::Unavailable { .. }
    ));

    // OAuth connection with missing credentials -> PermissionMissing (no legacy token fallback)
    let oauth_empty = Uuid::new_v4();
    insert_conn(
        pool.clone(),
        oauth_empty,
        "Zoom".to_string(),
        "OAuth".to_string(),
        json!({ "accessToken": "ignored" }).to_string(),
    )
    .await?;
    let cid_oe = Uuid::new_v4();
    insert_call(
        pool.clone(),
        cid_oe,
        "Zoom".to_string(),
        Some(oauth_empty),
        Some("zoom-ok".to_string()),
        None,
    )
    .await?;
    assert!(matches!(
        provider.fetch_from_provider(&project_id.to_string(), &stub_call(cid_oe, project_id, incident_id, "Zoom")).await?,
        ProviderTranscriptResult::Unavailable { reason, .. } if reason == "PermissionMissing"
    ));

    // Default SSRF policy blocks loopback mock URL
    let strict_provider =
        PgTranscriptProvider::new(pool.clone(), ENC_SECRET, Some(PREV_ENC_SECRET.to_string()))
            .with_zoom_base_url(format!("{base_url}/zoom"));
    let cid_ssrf = Uuid::new_v4();
    insert_call(
        pool.clone(),
        cid_ssrf,
        "Zoom".to_string(),
        Some(zoom_conn_ok),
        Some("zoom-ok".to_string()),
        None,
    )
    .await?;
    assert!(matches!(
        strict_provider
            .fetch_from_provider(
                &project_id.to_string(),
                &stub_call(cid_ssrf, project_id, incident_id, "Zoom")
            )
            .await,
        Err(DomainError::BadData(_))
    ));

    Ok(())
}

// ============================================================================
// 2. policy_runs/run_message.rs
// ============================================================================

#[tokio::test]
async fn run_message_rendering_pg_views_slack_teams_refresh_and_coalescing_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    // Pure rendering matrix
    let base_view = OnCallPolicyRunView {
        execution_log_id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        policy_name: "Primary On-Call".to_string(),
        status: "Executing".to_string(),
        status_message: "Paging responders".to_string(),
        record_label: "Incident #42".to_string(),
        page_message: Some("Database failover needed".to_string()),
        acknowledged_by_name: None,
        paging_starts_at: Some(Utc::now() + ChronoDuration::hours(2)),
        page_again_number: 2,
        people: vec![
            RunPersonLine {
                name: "Alice".to_string(),
                channels: vec!["SMS".to_string(), "call".to_string()],
                notification_count: 2,
                acknowledged: true,
                passed_on: false,
            },
            RunPersonLine {
                name: "Bob".to_string(),
                channels: vec!["push".to_string()],
                notification_count: 1,
                acknowledged: false,
                passed_on: true,
            },
            RunPersonLine {
                name: "Carol".to_string(),
                channels: Vec::new(),
                notification_count: 0,
                acknowledged: false,
                passed_on: false,
            },
        ],
    };
    for status in [
        "Waiting",
        "Execution Completed - No One Notified",
        "Execution Completed",
        "Error",
        "Executing",
    ] {
        let mut v = base_view.clone();
        v.status = status.to_string();
        let pt = render_run_message_plain_text(&v);
        let md = render_run_message_markdown(&v);
        assert!(!pt.is_empty() && !md.is_empty());
        assert_eq!(content_hash_of(&pt, &md).len(), 64);
    }
    let mut waiting_no_time = base_view.clone();
    waiting_no_time.status = "Waiting".to_string();
    waiting_no_time.paging_starts_at = None;
    assert!(render_run_message_markdown(&waiting_no_time).contains("Waiting for working hours."));
    let mut no_people = base_view.clone();
    no_people.people.clear();
    assert!(render_run_message_markdown(&no_people).contains("Paging responders"));
    let mut acked = base_view.clone();
    acked.acknowledged_by_name = Some("Alice".to_string());
    assert!(render_run_message_plain_text(&acked).contains("Alice acknowledged"));
    assert!(render_run_message_markdown(&acked).contains("Alice acknowledged"));

    let slack_calls = Arc::new(AtomicUsize::new(0));
    let teams_calls = Arc::new(AtomicUsize::new(0));
    let sc = slack_calls.clone();
    let tc = teams_calls.clone();
    let mock_app = Router::new()
        .route(
            "/slack/chat.update",
            post(move |axum::Json(payload): axum::Json<Value>| {
                let sc = sc.clone();
                async move {
                    sc.fetch_add(1, Ordering::SeqCst);
                    if payload.get("channel").and_then(Value::as_str) == Some("C_FAIL") {
                        (
                            StatusCode::OK,
                            axum::Json(json!({ "ok": false, "error": "channel_not_found" })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            axum::Json(json!({ "ok": true, "ts": "123.456" })),
                        )
                    }
                }
            }),
        )
        .route(
            "/teams/v3/conversations/{conv}/activities/{act}",
            put(move |AxumPath((conv, _act)): AxumPath<(String, String)>| {
                let tc = tc.clone();
                async move {
                    tc.fetch_add(1, Ordering::SeqCst);
                    if conv == "T_FAIL" {
                        (StatusCode::INTERNAL_SERVER_ERROR, "teams boom")
                    } else {
                        (StatusCode::OK, "updated")
                    }
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mock_base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let ie_id = Uuid::new_v4();
    let ae_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'RunMsgProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("rm-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", version, name, email, slug) VALUES ($1, 1, 'Maya', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("maya-{}@ex.com", user_id.simple()))
    .bind(format!("u-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'Core SRE', $3)"#)
        .bind(policy_id)
        .bind(project_id)
        .bind(format!("pol-{}", policy_id.simple()))
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", version, "projectId", "onCallDutyPolicyId", name, "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5)"#,
    )
    .bind(esc_rule_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState") VALUES ($1, 1, $2, 'Created', 'created', '#ef4444', 1, TRUE)"#)
        .bind(inc_state_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order") VALUES ($1, 1, $2, 'Sev 1', 'sev-1', '#ef4444', 1)"#)
        .bind(inc_sev_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order", "isCreatedState") VALUES ($1, 1, $2, 'Triggered', '#ef4444', 1, TRUE)"#)
        .bind(alert_state_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order") VALUES ($1, 1, $2, 'Crit', 'crit', '#ef4444', 1)"#)
        .bind(alert_sev_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix") VALUES ($1, 1, $2, 'DB Down', 'db-down', $3, $4, 10, 'INC-10')"#)
        .bind(inc_id)
        .bind(project_id)
        .bind(inc_state_id)
        .bind(inc_sev_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Alert" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix") VALUES ($1, 1, $2, 'CPU High', $3, $4, 7, 'ALT-7')"#)
        .bind(alert_id)
        .bind(project_id)
        .bind(alert_state_id)
        .bind(alert_sev_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentEpisode" ("_id", version, "projectId", title, "currentIncidentStateId", "episodeNumber", "episodeNumberWithPrefix") VALUES ($1, 1, $2, 'Inc Ep', $3, 3, 'IE-3')"#)
        .bind(ie_id)
        .bind(project_id)
        .bind(inc_state_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "AlertEpisode" ("_id", version, "projectId", title, "currentAlertStateId", "episodeNumber", "episodeNumberWithPrefix") VALUES ($1, 1, $2, 'Alert Ep', $3, 4, 'AE-4')"#)
        .bind(ae_id)
        .bind(project_id)
        .bind(alert_state_id)
        .execute(&pool)
        .await?;

    assert!(read_run_message_view(&pool, Uuid::new_v4())
        .await?
        .is_none());

    let run_inc = Uuid::new_v4();
    let run_alert = Uuid::new_v4();
    let run_ie = Uuid::new_v4();
    let run_ae = Uuid::new_v4();
    let run_direct = Uuid::new_v4();
    for (rid, i_id, a_id, ie, ae, label_expect) in [
        (run_inc, Some(inc_id), None, None, None, "Incident INC-10"),
        (run_alert, None, Some(alert_id), None, None, "Alert ALT-7"),
        (
            run_ie,
            None,
            None,
            Some(ie_id),
            None,
            "Incident Episode IE-3",
        ),
        (run_ae, None, None, None, Some(ae_id), "Alert Episode AE-4"),
        (run_direct, None, None, None, None, "this page"),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               ("_id", version, "projectId", "onCallDutyPolicyId", status, "statusMessage", "userNotificationEventType",
                "triggeredByIncidentId", "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId",
                "onCallPolicyExecutionRepeatCount", "isObserverPage", "scheduleGapRetryCount", "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, 'Executing', 'Paging', 'Incident Created', $4, $5, $6, $7, 1, FALSE, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(policy_id)
        .bind(i_id)
        .bind(a_id)
        .bind(ie)
        .bind(ae)
        .execute(&pool)
        .await?;
        let view = read_run_message_view(&pool, rid)
            .await?
            .ok_or("view missing")?;
        assert_eq!(view.record_label, label_expect);
    }

    let exec_tl = Uuid::new_v4();
    let ulog = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId", "userNotificationEventType", status, "statusMessage", "isAcknowledged", "isNextInRotation", "alertSentToUserId")
           VALUES ($1, 1, $2, $3, $4, $5, 'Incident Created', 'Notification Sent', 'Sent', FALSE, FALSE, $6)"#,
    )
    .bind(exec_tl)
    .bind(project_id)
    .bind(policy_id)
    .bind(run_inc)
    .bind(esc_rule_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog"
           ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "userNotificationEventType", status, "statusMessage")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'Incident Created', 'Executing', 'Sending')"#,
    )
    .bind(ulog)
    .bind(project_id)
    .bind(policy_id)
    .bind(run_inc)
    .bind(exec_tl)
    .bind(user_id)
    .execute(&pool)
    .await?;
    for st in ["Sent", "Acknowledged", "Passed On"] {
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline"
               ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationLogId", "userId", "userNotificationEventType", status, "statusMessage")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Incident Created', $8, 'ok')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(policy_id)
        .bind(run_inc)
        .bind(exec_tl)
        .bind(ulog)
        .bind(user_id)
        .bind(st)
        .execute(&pool)
        .await?;
    }
    let view_inc = read_run_message_view(&pool, run_inc)
        .await?
        .ok_or("view_inc")?;
    assert_eq!(view_inc.people.len(), 1);
    assert_eq!(view_inc.people[0].notification_count, 3);
    assert!(view_inc.people[0].acknowledged);
    assert!(view_inc.people[0].passed_on);

    let enc_slack_tok = ou_crypto::encrypt("xoxb-wave1-token", PREV_ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", version, "projectId", "workspaceType", "authToken", "workspaceProjectId", "miscData", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Slack', $3, 'T_SLK', '{}'::jsonb, NOW(), NOW()),
                  ($4, 1, $2, 'MicrosoftTeams', 'teams-bot-tok', 'T_TMS', '{}'::jsonb, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(&enc_slack_tok)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let msg_key = message_key_for_run(run_inc);
    for (ws_type, ch_id, msg_id, msg_data) in [
        ("Slack", "C_OK", "1700.1", json!({})),
        ("Slack", "C_FAIL", "1700.2", json!({})),
        ("Slack", "C_EMPTY", "   ", json!({})),
        (
            "MicrosoftTeams",
            "T_OK",
            "act-1",
            json!({ "serviceUrl": "https://smba.trafficmanager.net/amer/" }),
        ),
        (
            "MicrosoftTeams",
            "T_FAIL",
            "act-2",
            json!({ "serviceUrl": "https://smba.trafficmanager.net/amer/" }),
        ),
        ("UnsupportedWs", "U_1", "m-1", json!({})),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceLiveMessage"
               ("_id", version, "projectId", "workspaceType", "channelId", "destinationType", "messageId", "messageKey", "messageData")
               VALUES ($1, 1, $2, $3, $4, 'Channel', $5, $6, $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ws_type)
        .bind(ch_id)
        .bind(msg_id)
        .bind(&msg_key)
        .bind(msg_data)
        .execute(&pool)
        .await?;
    }

    let cfg = RunMessageConfig {
        slack_api_base_url: format!("{mock_base}/slack"),
        enforce_slack_hosts: false,
        teams_service_url_override: Some(format!("{mock_base}/teams")),
        encryption_secret: ENC_SECRET.to_string(),
        previous_encryption_secret: Some(PREV_ENC_SECRET.to_string()),
    };
    let report1 = refresh_on_call_policy_run_message_now(&pool, run_inc, &cfg).await?;
    assert_eq!(report1.updated, 2);
    assert_eq!(report1.failed, 3);
    assert!(slack_calls.load(Ordering::SeqCst) >= 2);
    assert!(teams_calls.load(Ordering::SeqCst) >= 2);

    let report2 = refresh_on_call_policy_run_message_now(&pool, run_inc, &cfg).await?;
    assert_eq!(report2.unchanged, 2);

    // Untrusted Teams serviceUrl refused when override is None
    sqlx::query(
        r#"INSERT INTO "WorkspaceLiveMessage"
           ("_id", version, "projectId", "workspaceType", "channelId", "destinationType", "messageId", "messageKey", "messageData")
           VALUES ($1, 1, $2, 'MicrosoftTeams', 'T_EVIL', 'Channel', 'act-evil', $3, '{"serviceUrl": "https://evil.example.com/"}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(message_key_for_run(run_alert))
    .execute(&pool)
    .await?;
    let strict_cfg = RunMessageConfig {
        teams_service_url_override: None,
        ..cfg.clone()
    };
    let rep_evil = refresh_on_call_policy_run_message_now(&pool, run_alert, &strict_cfg).await?;
    assert_eq!(rep_evil.failed, 1);

    // RunMessageRefresher coalescing + OnCallWorkspaceMessaging delegating methods
    let refresher = RunMessageRefresher::new(pool.clone(), cfg.clone());
    assert!(format!("{refresher:?}").contains("RunMessageRefresher"));
    refresher.refresh(run_inc);
    refresher.refresh(run_inc);
    let messaging = OnCallWorkspaceMessaging::new(pool.clone(), cfg);
    assert!(format!("{messaging:?}").contains("OnCallWorkspaceMessaging"));
    let _ = messaging.refresh_now(run_direct).await?;
    messaging.refresh_on_call_policy_run_message(&run_inc.to_string());
    let rec = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::Incident,
        inc_id.to_string(),
    );
    let _ = messaging
        .open_record_channels(
            &rec,
            &WorkspaceChannelNameSource::Numbered {
                number: 10,
                number_with_prefix: Some("INC-10".to_string()),
            },
            false,
        )
        .await;
    let _ = messaging.open_channels_for_rules_that_now_match(&rec).await;
    messaging.note_members_not_added(&rec, &[]).await;
    let _ = messaging
        .post_message(&WorkspaceMessage::new(rec.clone(), "hi"))
        .await;
    let _ = messaging.post_held_messages(&rec).await;
    messaging
        .post_messages_together(&WorkspaceMessagesOfMany {
            messages: Vec::new(),
            shared_channels_only: false,
            except_where_heard: None,
            skips_records_not_announced: false,
        })
        .await;
    let _ = messaging
        .connected_workspaces(&project_id.to_string())
        .await;
    let _ = messaging
        .account_in_workspace(
            &project_id.to_string(),
            &user_id.to_string(),
            WorkspaceType::Slack,
        )
        .await;
    messaging
        .invite_users(&rec, &[user_id.to_string()], WorkspaceInviteReason::Owners)
        .await;
    messaging.invite_teams(&rec, &[]).await;
    messaging.archive_record_channels(&rec, "done").await;
    messaging.refresh_channel_topic(&rec).await;
    messaging.refresh_announcement_card(&rec).await;
    messaging
        .refresh_playbook_approvals(&project_id.to_string(), &run_inc.to_string())
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    Ok(())
}

// ============================================================================
// 3. rule_run.rs (run_pass + run_sync_pass)
// ============================================================================

#[tokio::test]
async fn rule_run_label_owner_privacy_and_sync_passes_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut registry = PgHookRegistry::new();
    register_base_model_hooks(&mut registry, &ModelHookDeps::default())?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    register_model_hooks(&mut registry, &deps)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let sp_id = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    let slo_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'RRProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("rr-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", version, name, email, slug) VALUES ($1, 1, 'Runner', $2, $3)"#)
        .bind(user_id)
        .bind(format!("rr-{}@ex.com", user_id.simple()))
        .bind(format!("u-{}", user_id.simple()))
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'Core', $3)"#)
        .bind(team_id)
        .bind(project_id)
        .bind(format!("t-{}", team_id.simple()))
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "TeamMember" ("_id", version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, TRUE)"#)
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color) VALUES ($1, 1, $2, 'payments', $3, '#2563eb')"#)
        .bind(label_id)
        .bind(project_id)
        .bind(format!("l-{}", label_id.simple()))
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState") VALUES ($1, 1, $2, 'Created', 'created', '#ef4444', 1, TRUE)"#)
        .bind(inc_state_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order") VALUES ($1, 1, $2, 'Sev 1', 'sev-1', '#ef4444', 1)"#)
        .bind(inc_sev_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "isPrivate") VALUES ($1, 1, $2, 'Payments Checkout Failure', 'payments-checkout', $3, $4, 1, '#1', FALSE)"#)
        .bind(inc_id)
        .bind(project_id)
        .bind(inc_state_id)
        .bind(inc_sev_id)
        .execute(&pool)
        .await?;

    let props = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));

    let missing_pass = RuleRunPass {
        rule: (RuleRecordKind::Incident, RuleAction::AddLabels),
        rule_id: Uuid::new_v4(),
        project_id,
        cursor: None,
        notify_owners: false,
        props: props.clone(),
    };
    assert!(
        matches!(run_pass(&pool, &service, &missing_pass).await, Err(DomainError::BadData(m)) if m.contains("Rule not found"))
    );

    let disabled_lbl_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentLabelRule" ("_id", version, "projectId", name, "isEnabled", "incidentTitlePattern", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Disabled', FALSE, 'Payments.*', NOW(), NOW())"#,
    )
    .bind(disabled_lbl_rule)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(matches!(
        run_pass(&pool, &service, &RuleRunPass { rule_id: disabled_lbl_rule, ..missing_pass.clone() }).await,
        Err(DomainError::BadData(m)) if m.contains("disabled")
    ));

    let empty_lbl_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentLabelRule" ("_id", version, "projectId", name, "isEnabled", "incidentTitlePattern", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Empty', TRUE, 'Payments.*', NOW(), NOW())"#,
    )
    .bind(empty_lbl_rule)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(matches!(
        run_pass(&pool, &service, &RuleRunPass { rule_id: empty_lbl_rule, ..missing_pass.clone() }).await,
        Err(DomainError::BadData(m)) if m.contains("no labels to add")
    ));

    sqlx::query(
        r#"INSERT INTO "IncidentLabelRuleLabelToAdd" ("incidentLabelRuleId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(empty_lbl_rule)
    .bind(label_id)
    .execute(&pool)
    .await?;
    let lbl_res = run_pass(
        &pool,
        &service,
        &RuleRunPass {
            rule_id: empty_lbl_rule,
            ..missing_pass.clone()
        },
    )
    .await?;
    assert_eq!(lbl_res.resources_evaluated, 1);
    assert_eq!(lbl_res.resources_matched, 1);
    assert_eq!(lbl_res.resources_updated, 1);
    assert_eq!(lbl_res.items_added, 1);
    assert!(lbl_res.next_cursor.is_none());

    let own_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRule" ("_id", version, "projectId", name, "isEnabled", "incidentTitlePattern", "notifyOwners", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Core Own', TRUE, 'Payments.*', TRUE, NOW(), NOW())"#,
    )
    .bind(own_rule)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let own_pass = RuleRunPass {
        rule: (RuleRecordKind::Incident, RuleAction::AddOwners),
        rule_id: own_rule,
        project_id,
        cursor: None,
        notify_owners: true,
        props: props.clone(),
    };
    assert!(
        matches!(run_pass(&pool, &service, &own_pass).await, Err(DomainError::BadData(m)) if m.contains("no owners to add"))
    );
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerRuleOwnerTeam" ("incidentOwnerRuleId", "teamId") VALUES ($1, $2)"#,
    )
    .bind(own_rule)
    .bind(team_id)
    .execute(&pool)
    .await?;
    let own_res = run_pass(&pool, &service, &own_pass).await?;
    assert_eq!(own_res.resources_matched, 1);
    assert_eq!(own_res.resources_updated, 1);
    assert!(own_res.owners_notified);

    let priv_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentPrivacyRule" ("_id", version, "projectId", name, "isEnabled", "incidentTitlePattern", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Payments Privacy', TRUE, 'Payments.*', NOW(), NOW())"#,
    )
    .bind(priv_rule)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let priv_pass = RuleRunPass {
        rule: (RuleRecordKind::Incident, RuleAction::MarkPrivate),
        rule_id: priv_rule,
        project_id,
        cursor: None,
        notify_owners: false,
        props: props.clone(),
    };
    let priv_res1 = run_pass(&pool, &service, &priv_pass).await?;
    assert_eq!(priv_res1.resources_matched, 1);
    assert_eq!(priv_res1.resources_updated, 1);
    let is_priv: bool =
        sqlx::query_scalar(r#"SELECT "isPrivate" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_id)
            .fetch_one(&pool)
            .await?;
    assert!(is_priv);
    let feed_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'PrivacyRuleExecuted'"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(feed_cnt, 1);
    let priv_res2 = run_pass(&pool, &service, &priv_pass).await?;
    assert_eq!(priv_res2.resources_matched, 1);
    assert_eq!(priv_res2.resources_updated, 0);

    sqlx::query(r#"INSERT INTO "StatusPage" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'Status', $3)"#)
        .bind(sp_id)
        .bind(project_id)
        .bind(format!("sp-{}", sp_id.simple()))
        .execute(&pool)
        .await?;
    let mon_status_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, priority, "isArchived") VALUES ($1, 1, $2, 'Operational', 'operational', '#22c55e', 1, FALSE)"#)
        .bind(mon_status_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId") VALUES ($1, 1, $2, 'Pay API', $3, 'API', $4)"#)
        .bind(mon_id)
        .bind(project_id)
        .bind(format!("m-{}", mon_id.simple()))
        .bind(mon_status_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(mon_id)
        .bind(label_id)
        .execute(&pool)
        .await?;

    let sp_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageMonitorRule" ("_id", version, "projectId", "statusPageId", name, "isEnabled")
           VALUES ($1, 1, $2, $3, 'Disabled Sync', FALSE)"#,
    )
    .bind(sp_rule)
    .bind(project_id)
    .bind(sp_id)
    .execute(&pool)
    .await?;
    let slos = SloMonitors::new(Some(pool.clone()), DashboardUrl::default());
    assert!(matches!(
        run_sync_pass(&pool, &service, &slos, &SyncRuleRun {
            sync: SyncRule::Page(&MONITORS),
            rule_id: Uuid::new_v4(),
            project_id,
            props: props.clone(),
        }).await,
        Err(DomainError::BadData(m)) if m.contains("Rule not found")
    ));
    assert!(matches!(
        run_sync_pass(&pool, &service, &slos, &SyncRuleRun {
            sync: SyncRule::Page(&MONITORS),
            rule_id: sp_rule,
            project_id,
            props: props.clone(),
        }).await,
        Err(DomainError::BadData(m)) if m.contains("disabled")
    ));
    sqlx::query(r#"UPDATE "StatusPageMonitorRule" SET "isEnabled" = TRUE WHERE "_id" = $1"#)
        .bind(sp_rule)
        .execute(&pool)
        .await?;
    let sp_sync = run_sync_pass(
        &pool,
        &service,
        &slos,
        &SyncRuleRun {
            sync: SyncRule::Page(&MONITORS),
            rule_id: sp_rule,
            project_id,
            props: props.clone(),
        },
    )
    .await?;
    assert_eq!(sp_sync.resources_failed, 0);

    let spg_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageMonitorGroupRule" ("_id", version, "projectId", "statusPageId", name, "isEnabled")
           VALUES ($1, 1, $2, $3, 'Group Sync', TRUE)"#,
    )
    .bind(spg_rule)
    .bind(project_id)
    .bind(sp_id)
    .execute(&pool)
    .await?;
    let _ = run_sync_pass(
        &pool,
        &service,
        &slos,
        &SyncRuleRun {
            sync: SyncRule::Page(&MONITOR_GROUPS),
            rule_id: spg_rule,
            project_id,
            props: props.clone(),
        },
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective"
           ("_id", version, "projectId", name, slug, "sliType", "targetPercentage", "atRiskThresholdPercentage", "windowType", "windowDays", "sloStatus", "isEnabled", "isArchived", "deploymentsAllowed", "multiMonitorMode")
           VALUES ($1, 1, $2, 'Checkout SLO', $3, 'Availability', 99.9, 99.95, 'Rolling', 30, 'Met', TRUE, FALSE, TRUE, 'All')"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .bind(format!("slo-{}", slo_id.simple()))
    .execute(&pool)
    .await?;
    let slo_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitorRule"
           ("_id", version, "projectId", "serviceLevelObjectiveId", name, "isEnabled")
           VALUES ($1, 1, $2, $3, 'SLO Sync', TRUE)"#,
    )
    .bind(slo_rule)
    .bind(project_id)
    .bind(slo_id)
    .execute(&pool)
    .await?;
    let _ = run_sync_pass(
        &pool,
        &service,
        &slos,
        &SyncRuleRun {
            sync: SyncRule::Slo,
            rule_id: slo_rule,
            project_id,
            props,
        },
    )
    .await?;

    Ok(())
}

// ============================================================================
// 4. link_pages.rs (render/handle acknowledge & pass-on pages — HTML & JSON)
// ============================================================================

#[tokio::test]
async fn link_pages_acknowledge_pass_on_observer_test_page_html_and_json_matrix() -> TestResult {
    ou_testkit::trace_everything();
    let signing_key = "link-pages-signing-key-0123456789";
    let state = IncidentsDomainState::new(
        Arc::new(InMemoryAuthResolver::new(signing_key)),
        Arc::new(InMemoryIncidentsStore::new()),
        Arc::new(InMemoryOnCallStore::new()),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        signing_key,
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    );
    state.set_token_signing_key(signing_key)?;
    state.set_public_base_url("https://status.example.com");

    let proj = Uuid::new_v4().to_string();
    let user_a = Uuid::new_v4().to_string();
    let user_b = Uuid::new_v4().to_string();
    let policy_id = Uuid::new_v4().to_string();
    let l1_id = Uuid::new_v4().to_string();
    let l2_id = Uuid::new_v4().to_string();
    let l3_id = Uuid::new_v4().to_string();
    let now = Utc::now();

    let inc_created = Uuid::new_v4().to_string();
    let inc_acked = Uuid::new_v4().to_string();
    let inc_resolved = Uuid::new_v4().to_string();
    for (id, name, ord, c, a, r) in [
        (&inc_created, "Created", 1, true, false, false),
        (&inc_acked, "Acknowledged", 2, false, true, false),
        (&inc_resolved, "Resolved", 3, false, false, true),
    ] {
        state
            .incidents_store
            .upsert_state(
                StateTimelineRecordKind::Incident,
                StateDefinition {
                    id: id.clone(),
                    project_id: proj.clone(),
                    name: name.to_string(),
                    order: Some(ord),
                    is_created_state: c,
                    is_acknowledged_state: a,
                    is_resolved_state: r,
                },
            )
            .await?;
    }
    let alert_created = Uuid::new_v4().to_string();
    let alert_resolved = Uuid::new_v4().to_string();
    for (id, name, ord, c, a, r) in [
        (&alert_created, "Triggered", 1, true, false, false),
        (&alert_resolved, "Resolved", 2, false, false, true),
    ] {
        state
            .incidents_store
            .upsert_state(
                StateTimelineRecordKind::Alert,
                StateDefinition {
                    id: id.clone(),
                    project_id: proj.clone(),
                    name: name.to_string(),
                    order: Some(ord),
                    is_created_state: c,
                    is_acknowledged_state: a,
                    is_resolved_state: r,
                },
            )
            .await?;
    }

    state
        .oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: policy_id.clone(),
            project_id: proj.clone(),
            name: "Primary".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    for (rid, name, ord, uid) in [
        (&l1_id, "Tier 1", 1, &user_a),
        (&l2_id, "Tier 2", 2, &user_b),
        (&l3_id, "", 3, &user_b),
    ] {
        state
            .oncall_store
            .upsert_escalation_rule(EscalationRuleRecord {
                id: rid.clone(),
                project_id: proj.clone(),
                on_call_duty_policy_id: policy_id.clone(),
                name: name.to_string(),
                order: ord,
                escalate_after_in_minutes: 5,
                user_ids: vec![uid.clone()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
                next_in_rotation_schedule_ids: Vec::new(),
            })
            .await?;
    }

    let inc_id = Uuid::new_v4().to_string();
    state
        .incidents_store
        .upsert_incident(IncidentRecord {
            id: inc_id.clone(),
            project_id: proj.clone(),
            title: "Checkout Outage".to_string(),
            description: "500s on checkout".to_string(),
            current_incident_state_id: inc_created.clone(),
            incident_severity_id: None,
            incident_number: 42,
            incident_number_with_prefix: "INC-42".to_string(),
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
        .await?;
    let alert_id = Uuid::new_v4().to_string();
    state
        .incidents_store
        .upsert_alert(AlertRecord {
            id: alert_id.clone(),
            project_id: proj.clone(),
            title: "High Latency".to_string(),
            description: "p99 > 2s".to_string(),
            current_alert_state_id: alert_created.clone(),
            alert_severity_id: None,
            alert_number: 9,
            alert_number_with_prefix: String::new(),
            created_at: now,
            monitor_id: None,
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            affected_resource_id: None,
            series_fingerprint: None,
            privacy: PrivacyScope::default(),
        })
        .await?;
    let ie_id = Uuid::new_v4().to_string();
    state
        .incidents_store
        .upsert_episode(EpisodeRecord {
            id: ie_id.clone(),
            project_id: proj.clone(),
            kind: EpisodeKind::Incident,
            title: "Payment Storm".to_string(),
            description: None,
            title_template: None,
            description_template: None,
            current_state_id: inc_created.clone(),
            grouping_rule_id: None,
            grouping_key: None,
            episode_number: 5,
            episode_number_with_prefix: "IE-5".to_string(),
            postmortem_note: String::new(),
            status_page_ids: Vec::new(),
            is_visible_on_status_page: false,
            created_at: now,
            last_activity_at: now,
            resolved_at: None,
            reopen_timestamps: Vec::new(),
            is_flapping: false,
            privacy: PrivacyScope::default(),
        })
        .await?;
    let ae_id = Uuid::new_v4().to_string();
    state
        .incidents_store
        .upsert_episode(EpisodeRecord {
            id: ae_id.clone(),
            project_id: proj.clone(),
            kind: EpisodeKind::Alert,
            title: "Alert Burst".to_string(),
            description: None,
            title_template: None,
            description_template: None,
            current_state_id: alert_resolved.clone(),
            grouping_rule_id: None,
            grouping_key: None,
            episode_number: 6,
            episode_number_with_prefix: String::new(),
            postmortem_note: String::new(),
            status_page_ids: Vec::new(),
            is_visible_on_status_page: false,
            created_at: now,
            last_activity_at: now,
            resolved_at: Some(now),
            reopen_timestamps: Vec::new(),
            is_flapping: false,
            privacy: PrivacyScope::default(),
        })
        .await?;

    let seed_page = |record_kind: TriggeredRecordKind,
                     record_id: &str,
                     user_id: &str,
                     is_observer: bool,
                     is_test_page: bool| {
        let state = &state;
        let proj = proj.clone();
        let policy_id = policy_id.clone();
        let l1_id = l1_id.clone();
        let record_id = record_id.to_string();
        let user_id = user_id.to_string();
        async move {
            let run_id = Uuid::new_v4().to_string();
            let ulog_id = Uuid::new_v4().to_string();
            let item_id = Uuid::new_v4().to_string();
            state
                .oncall_store
                .upsert_execution_log(ExecutionLogRecord {
                    id: run_id.clone(),
                    project_id: proj.clone(),
                    on_call_duty_policy_id: policy_id.clone(),
                    record_kind,
                    record_id: record_id.clone(),
                    trigger_title: "Page Title".to_string(),
                    status: OnCallDutyPolicyStatus::Executing,
                    status_message: "Paging".to_string(),
                    last_executed_escalation_rule_order: 1,
                    last_executed_escalation_rule_id: Some(l1_id.clone()),
                    last_escalation_rule_executed_at: Some(now),
                    execute_next_escalation_rule_in_minutes: 5,
                    executed_policy_repeats: 0,
                    user_notification_event_count: 1,
                    wait_until: None,
                    acknowledged_by_user_id: None,
                    acknowledged_at: None,
                    created_at: now,
                    passed_on_user_ids: Vec::new(),
                    is_test_page,
                    test_page_record_kind: None,
                    test_page_severity_id: None,
                    started_by_user_id: None,
                    walks_escalation: false,
                    is_observer_page: is_observer,
                    triggered_by_workflow_id: None,
                    triggered_by_workflow_name: None,
                })
                .await?;
            state
                .oncall_store
                .add_execution_log_timeline(ExecutionLogTimelineRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: proj.clone(),
                    execution_log_id: run_id.clone(),
                    on_call_duty_policy_id: policy_id,
                    escalation_rule_id: Some(l1_id.clone()),
                    escalation_rule_order: Some(1),
                    alerted_user_id: Some(user_id.clone()),
                    team_id: None,
                    schedule_id: None,
                    overrided_by_user_id: None,
                    status: "Notification Sent".to_string(),
                    status_message: "Paged".to_string(),
                    is_skipped: false,
                    created_at: now,
                })
                .await?;
            state
                .oncall_store
                .upsert_user_on_call_log(UserOnCallLogRecord {
                    id: ulog_id.clone(),
                    project_id: proj.clone(),
                    execution_log_id: run_id.clone(),
                    escalation_rule_id: Some(l1_id),
                    user_id: user_id.clone(),
                    record_kind,
                    record_id,
                    status: UserNotificationExecutionStatus::Executing,
                    merged_into_user_on_call_log_id: None,
                    status_message: Some("Sending".to_string()),
                    seen_at: None,
                    acknowledged_at: None,
                    created_at: now,
                    updated_at: now,
                })
                .await?;
            state
                .oncall_store
                .upsert_user_on_call_log_timeline(UserOnCallLogTimelineRecord {
                    id: item_id.clone(),
                    project_id: proj,
                    execution_log_id: run_id.clone(),
                    user_on_call_log_id: ulog_id,
                    user_id,
                    channel: "SMS".to_string(),
                    status: "Sent".to_string(),
                    status_message: "SMS sent".to_string(),
                    is_observer,
                    acknowledged_at: None,
                    created_at: now,
                })
                .await?;
            let tok = sign_page_link_token(signing_key, &item_id, now).ok_or("sign token")?;
            Ok::<(String, String, String), Box<dyn std::error::Error + Send + Sync>>((
                run_id, item_id, tok,
            ))
        }
    };

    // 1. Invalid UUID & missing item
    let bad_get = render_acknowledge_page(&state, "not-uuid", None).await?;
    assert_eq!(bad_get.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_get.headers().get(header::REFERRER_POLICY),
        Some(&HeaderValue::from_static("no-referrer"))
    );
    let miss_get = render_acknowledge_page(&state, &Uuid::new_v4().to_string(), None).await?;
    assert_eq!(miss_get.status(), StatusCode::NOT_FOUND);
    let bad_po = render_pass_on_page(&state, "bad", None).await?;
    assert_eq!(bad_po.status(), StatusCode::BAD_REQUEST);
    let miss_po = render_pass_on_page(&state, &Uuid::new_v4().to_string(), None).await?;
    assert_eq!(miss_po.status(), StatusCode::NOT_FOUND);
    let html_headers = HeaderMap::new();
    let mut json_headers = HeaderMap::new();
    json_headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    assert!(matches!(
        handle_acknowledge_post(&state, "bad", &html_headers, &HashMap::new()).await,
        Err(DomainError::BadData(_))
    ));
    assert!(matches!(
        handle_acknowledge_post(
            &state,
            &Uuid::new_v4().to_string(),
            &html_headers,
            &HashMap::new()
        )
        .await,
        Err(DomainError::NotFound(_))
    ));
    assert!(matches!(
        handle_pass_on_post(&state, "bad", &html_headers, &HashMap::new()).await,
        Err(DomainError::BadData(_))
    ));
    assert!(matches!(
        handle_pass_on_post(
            &state,
            &Uuid::new_v4().to_string(),
            &html_headers,
            &HashMap::new()
        )
        .await,
        Err(DomainError::NotFound(_))
    ));

    // 2. Incident lifecycle
    let (_inc_run, inc_item, inc_tok) = seed_page(
        TriggeredRecordKind::Incident,
        &inc_id,
        &user_a,
        false,
        false,
    )
    .await?;
    let expired_html =
        read_body_string(render_acknowledge_page(&state, &inc_item, Some("bad-tok")).await?)
            .await?;
    assert!(expired_html.contains(ACKNOWLEDGE_LINK_REFUSED));
    let expired_po_html =
        read_body_string(render_pass_on_page(&state, &inc_item, None).await?).await?;
    assert!(expired_po_html.contains(PASS_ON_LINK_REFUSED));
    assert!(matches!(
        handle_acknowledge_post(&state, &inc_item, &html_headers, &HashMap::new()).await,
        Err(DomainError::Forbidden(_))
    ));
    assert!(matches!(
        handle_pass_on_post(&state, &inc_item, &html_headers, &HashMap::new()).await,
        Err(DomainError::Forbidden(_))
    ));

    let ack_html =
        read_body_string(render_acknowledge_page(&state, &inc_item, Some(&inc_tok)).await?).await?;
    assert!(
        ack_html.contains("INC-42")
            && ack_html.contains("Checkout Outage")
            && ack_html.contains("pass-on-levels")
    );
    let po_html =
        read_body_string(render_pass_on_page(&state, &inc_item, Some(&inc_tok)).await?).await?;
    assert!(
        po_html.contains("Tier 2")
            && po_html.contains("Level 3")
            && po_html.contains("acknowledge-instead")
    );

    let mut po_fields = HashMap::new();
    po_fields.insert(PAGE_LINK_TOKEN_PARAM.to_string(), inc_tok.clone());
    po_fields.insert("targetEscalationRuleId".to_string(), l2_id.clone());
    let po_post_html =
        read_body_string(handle_pass_on_post(&state, &inc_item, &html_headers, &po_fields).await?)
            .await?;
    assert!(po_post_html.contains("Escalated") || po_post_html.contains("escalat"));
    let po_again_html =
        read_body_string(render_pass_on_page(&state, &inc_item, Some(&inc_tok)).await?).await?;
    assert!(
        po_again_html.contains("Already escalated")
            || po_again_html.contains("Nothing to escalate")
    );
    let po_json =
        read_body_string(handle_pass_on_post(&state, &inc_item, &json_headers, &po_fields).await?)
            .await?;
    assert!(po_json.contains("passedOn") || po_json.contains("passed_on"));

    let mut ack_fields = HashMap::new();
    ack_fields.insert(PAGE_LINK_TOKEN_PARAM.to_string(), inc_tok.clone());
    let ack_post_html = read_body_string(
        handle_acknowledge_post(&state, &inc_item, &html_headers, &ack_fields).await?,
    )
    .await?;
    assert!(ack_post_html.contains("Acknowledged") && ack_post_html.contains("INC-42"));
    let already_get =
        read_body_string(render_acknowledge_page(&state, &inc_item, Some(&inc_tok)).await?).await?;
    assert!(already_get.contains("Already acknowledged"));
    let already_post_html = read_body_string(
        handle_acknowledge_post(&state, &inc_item, &html_headers, &ack_fields).await?,
    )
    .await?;
    assert!(already_post_html.contains("Already acknowledged"));
    let already_post_json = read_body_string(
        handle_acknowledge_post(&state, &inc_item, &json_headers, &ack_fields).await?,
    )
    .await?;
    assert!(already_post_json.contains("alreadyAcknowledged"));

    // 3. Alert (JSON ack) + IncidentEpisode + Resolved AlertEpisode
    let (_a_run, a_item, a_tok) =
        seed_page(TriggeredRecordKind::Alert, &alert_id, &user_a, false, false).await?;
    let a_get =
        read_body_string(render_acknowledge_page(&state, &a_item, Some(&a_tok)).await?).await?;
    assert!(a_get.contains("High Latency") && a_get.contains("#9"));
    let mut a_fields = HashMap::new();
    a_fields.insert(PAGE_LINK_TOKEN_PARAM.to_string(), a_tok);
    let a_post_json =
        read_body_string(handle_acknowledge_post(&state, &a_item, &json_headers, &a_fields).await?)
            .await?;
    assert!(a_post_json.contains("\"acknowledged\":true"));

    let (_ie_run, ie_item, ie_tok) = seed_page(
        TriggeredRecordKind::IncidentEpisode,
        &ie_id,
        &user_a,
        false,
        false,
    )
    .await?;
    let ie_get =
        read_body_string(render_acknowledge_page(&state, &ie_item, Some(&ie_tok)).await?).await?;
    assert!(ie_get.contains("IE-5") && ie_get.contains("Payment Storm"));

    let (_ae_run, ae_item, ae_tok) = seed_page(
        TriggeredRecordKind::AlertEpisode,
        &ae_id,
        &user_a,
        false,
        false,
    )
    .await?;
    let ae_get =
        read_body_string(render_acknowledge_page(&state, &ae_item, Some(&ae_tok)).await?).await?;
    assert!(ae_get.contains("Already resolved"));

    // 4. Observer page
    let (_obs_run, obs_item, obs_tok) =
        seed_page(TriggeredRecordKind::Incident, &inc_id, &user_b, true, false).await?;
    let obs_exp = read_body_string(render_acknowledge_page(&state, &obs_item, None).await?).await?;
    assert!(obs_exp.contains(OBSERVER_LINK_REFUSED));
    let obs_get =
        read_body_string(render_acknowledge_page(&state, &obs_item, Some(&obs_tok)).await?).await?;
    assert!(obs_get.contains("Mark as seen"));
    let obs_po_get =
        read_body_string(render_pass_on_page(&state, &obs_item, Some(&obs_tok)).await?).await?;
    assert!(obs_po_get.contains("Nothing to escalate"));
    let mut obs_fields = HashMap::new();
    obs_fields.insert(PAGE_LINK_TOKEN_PARAM.to_string(), obs_tok.clone());
    let obs_po_html =
        read_body_string(handle_pass_on_post(&state, &obs_item, &html_headers, &obs_fields).await?)
            .await?;
    assert!(obs_po_html.contains("Nothing to escalate"));
    let obs_po_json =
        read_body_string(handle_pass_on_post(&state, &obs_item, &json_headers, &obs_fields).await?)
            .await?;
    assert!(obs_po_json.contains("passedOn") || obs_po_json.contains("passed_on"));
    let obs_ack_html = read_body_string(
        handle_acknowledge_post(&state, &obs_item, &html_headers, &obs_fields).await?,
    )
    .await?;
    assert!(obs_ack_html.contains("Marked as seen"));
    let obs_ack_json = read_body_string(
        handle_acknowledge_post(&state, &obs_item, &json_headers, &obs_fields).await?,
    )
    .await?;
    assert!(obs_ack_json.contains("\"isObserver\":true"));
    let obs_already =
        read_body_string(render_acknowledge_page(&state, &obs_item, Some(&obs_tok)).await?).await?;
    assert!(obs_already.contains("Already marked as seen"));

    // 5. TestPage
    let (_tp_run, tp_item, tp_tok) =
        seed_page(TriggeredRecordKind::TestPage, "", &user_a, false, true).await?;
    let tp_get =
        read_body_string(render_acknowledge_page(&state, &tp_item, Some(&tp_tok)).await?).await?;
    assert!(tp_get.contains("Acknowledge test page"));
    let mut tp_fields = HashMap::new();
    tp_fields.insert(PAGE_LINK_TOKEN_PARAM.to_string(), tp_tok.clone());
    let tp_post = read_body_string(
        handle_acknowledge_post(&state, &tp_item, &html_headers, &tp_fields).await?,
    )
    .await?;
    assert!(tp_post.contains("Test page acknowledged"));
    let tp_done =
        read_body_string(render_acknowledge_page(&state, &tp_item, Some(&tp_tok)).await?).await?;
    assert!(tp_done.contains("Test page acknowledged"));

    Ok(())
}
