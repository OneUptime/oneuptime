use super::*;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode as AxumStatus};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{Duration, TimeZone, Utc};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

async fn spawn_mock_server(app: Router) -> Option<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await.ok()?;
    let addr = listener.local_addr().ok()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Some(format!("http://{addr}"))
}

fn sign_in_asker(scope: Option<&str>) -> Asker {
    Asker {
        access_token: "secret-token-xyz".to_string(),
        api_base_url: Some("https://us06web.zoom.us".to_string()),
        is_sign_in: true,
        granted_scope: scope.map(str::to_string),
        connected_account: Some("alice@example.com".to_string()),
        organizer_user_id: "org-user-1".to_string(),
    }
}

fn app_asker() -> Asker {
    Asker {
        access_token: "secret-token-xyz".to_string(),
        api_base_url: None,
        is_sign_in: false,
        granted_scope: None,
        connected_account: None,
        organizer_user_id: "org-user-1".to_string(),
    }
}

#[test]
fn helpers_cover_urls_scopes_cue_clamping_errors_and_reasons() {
    ou_testkit::trace_everything();
    for (r, name, is_final) in [
        (UnavailableReason::NotReady, "NotReady", false),
        (UnavailableReason::NotTranscribed, "NotTranscribed", false),
        (UnavailableReason::NoMeeting, "NoMeeting", false),
        (UnavailableReason::Expired, "Expired", true),
        (
            UnavailableReason::PermissionMissing,
            "PermissionMissing",
            true,
        ),
        (
            UnavailableReason::ConnectionProblem,
            "ConnectionProblem",
            true,
        ),
        (UnavailableReason::NotSupported, "NotSupported", true),
    ] {
        assert_eq!(r.as_str(), name);
        assert_eq!(r.is_final(), is_final);
    }

    assert_eq!(
        zoom_api_base_url("https://us06web.zoom.us:8443/foo"),
        "https://us06web.zoom.us:8443/v2"
    );
    assert_eq!(zoom_api_base_url("https://zoom.us"), "https://zoom.us/v2");
    assert_eq!(
        zoom_api_base_url("https://evil.example.com"),
        "https://api.zoom.us/v2"
    );
    assert_eq!(
        zoom_api_base_url("http://us06web.zoom.us"),
        "https://api.zoom.us/v2"
    );
    assert_eq!(
        zoom_api_base_url("https://user@zoom.us"),
        "https://api.zoom.us/v2"
    );

    assert!(is_zoom_url("https://zoom.us/rec/download/1"));
    assert!(is_zoom_url("https://us06web.zoomgov.com/rec/1"));
    assert!(!is_zoom_url("http://zoom.us/rec/1"));
    assert!(!is_zoom_url("https://notzoom.us/rec/1"));

    assert!(zoom_grants_transcripts(
        "meeting:write cloud_recording:read:meeting_transcript"
    ));
    assert!(zoom_grants_transcripts("recording:read"));
    assert!(zoom_grants_transcripts("recording:read:admin"));
    assert!(!zoom_grants_transcripts("meeting:write"));

    assert!(teams_grants_transcripts(
        "https://graph.microsoft.com/OnlineMeetingTranscript.Read.All"
    ));
    assert!(!teams_grants_transcripts("OnlineMeetings.ReadWrite"));

    let clamped = clamp_negative_cue_times(
        "WEBVTT\n\n-00:00:01.000 --> 00:00:03.000 align:start\nHello\n-00:00:02.000 --> -00:00:01.000\nWorld\n00:00:04.000 --> 00:00:06.000\nNormal",
    );
    assert!(clamped.contains("00:00:00.000 --> 00:00:03.000 align:start"));
    assert!(clamped.contains("00:00:00.000 --> 00:00:00.000"));
    assert!(clamped.contains("00:00:04.000 --> 00:00:06.000"));

    // error_summary redacts token, truncates long text, falls back to HTTP status on empty
    let asker = sign_in_asker(None);
    let long_msg = format!("Failed with token secret-token-xyz {}", "a".repeat(400));
    let ans_long = Answer {
        status: StatusCode::BAD_REQUEST,
        body: long_msg.clone(),
        json: Map::from_iter([("message".to_string(), json!(long_msg))]),
    };
    let summarized = error_summary(&ans_long, &asker);
    assert!(summarized.contains("[REDACTED]"));
    assert!(!summarized.contains("secret-token-xyz"));
    assert!(summarized.ends_with('…'));

    let ans_empty = Answer {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        body: "   ".to_string(),
        json: Map::new(),
    };
    assert_eq!(error_summary(&ans_empty, &asker), "HTTP 500");

    // error_code variants: nested object string/number/status, top-level string/number
    let mut m1 = Map::new();
    m1.insert("error".to_string(), json!({ "code": 4711 }));
    assert_eq!(error_code(&m1), "4711");
    let mut m2 = Map::new();
    m2.insert(
        "error".to_string(),
        json!({ "status": "PERMISSION_DENIED" }),
    );
    assert_eq!(error_code(&m2), "PERMISSION_DENIED");
    let mut m3 = Map::new();
    m3.insert("error".to_string(), json!("invalid_token"));
    assert_eq!(error_code(&m3), "invalid_token");
    let mut m4 = Map::new();
    m4.insert("code".to_string(), json!(124));
    assert_eq!(error_code(&m4), "124");

    assert_eq!(encode("abc-123/x y"), "abc-123%2Fx%20y");
}

#[tokio::test]
async fn zoom_provider_exercises_recordings_transcript_download_and_every_refusal() {
    ou_testkit::trace_everything();
    let origin_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let origin_for_routes = Arc::clone(&origin_holder);

    let app = Router::new()
        .route(
            "/zoom/v2/meetings/{id}/recordings",
            get(
                move |axum::extract::Path(id): axum::extract::Path<String>,
                      State(origin): State<Arc<Mutex<String>>>| async move {
                    let base = origin.lock().map(|g| g.clone()).unwrap_or_default();
                    match id.as_str() {
                        "rec-ok" => (
                            AxumStatus::OK,
                            Json(json!({
                                "recording_files": [
                                    { "file_type": "TRANSCRIPT", "status": "completed", "download_url": format!("{base}/dl/vtt") }
                                ]
                            })),
                        ),
                        "rec-proc" => (
                            AxumStatus::OK,
                            Json(json!({
                                "recording_files": [
                                    { "file_type": "TRANSCRIPT", "status": "processing", "download_url": format!("{base}/dl/vtt") }
                                ]
                            })),
                        ),
                        "rec-other-proc" => (
                            AxumStatus::OK,
                            Json(json!({
                                "recording_files": [
                                    { "file_type": "MP4", "status": "processing" }
                                ]
                            })),
                        ),
                        "rec-bad-host" => (
                            AxumStatus::OK,
                            Json(json!({
                                "recording_files": [
                                    { "file_type": "CC", "status": "completed", "download_url": "https://evil.example.com/vtt" }
                                ]
                            })),
                        ),
                        "rec-toolong" => (
                            AxumStatus::OK,
                            Json(json!({
                                "recording_files": [
                                    { "file_type": "TRANSCRIPT", "status": "completed", "download_url": format!("{base}/dl/toolong") }
                                ]
                            })),
                        ),
                        "rec-empty" => (
                            AxumStatus::OK,
                            Json(json!({
                                "recording_files": [
                                    { "file_type": "TRANSCRIPT", "status": "completed", "download_url": format!("{base}/dl/empty") }
                                ]
                            })),
                        ),
                        "rec-401" => (
                            AxumStatus::UNAUTHORIZED,
                            Json(json!({ "code": 124, "message": "Invalid token" })),
                        ),
                        "rec-429" => (
                            AxumStatus::TOO_MANY_REQUESTS,
                            Json(json!({ "message": "Rate limit" })),
                        ),
                        "rec-403" => (
                            AxumStatus::FORBIDDEN,
                            Json(json!({ "message": "Forbidden" })),
                        ),
                        "rec-4711" => (
                            AxumStatus::BAD_REQUEST,
                            Json(json!({ "code": 4711, "message": "does not contain scopes" })),
                        ),
                        "rec-500" => (
                            AxumStatus::INTERNAL_SERVER_ERROR,
                            Json(json!({ "message": "boom" })),
                        ),
                        _ => (
                            AxumStatus::NOT_FOUND,
                            Json(json!({ "code": 3301, "message": "No recording" })),
                        ),
                    }
                },
            ),
        )
        .route(
            "/zoom/v2/meetings/{id}/transcript",
            get(
                move |axum::extract::Path(id): axum::extract::Path<String>,
                      State(origin): State<Arc<Mutex<String>>>| async move {
                    let base = origin.lock().map(|g| g.clone()).unwrap_or_default();
                    match id.as_str() {
                        "sum-ok" => (
                            AxumStatus::OK,
                            Json(json!({
                                "can_download": true,
                                "download_url": format!("{base}/dl/vtt")
                            })),
                        ),
                        "sum-notready" => (
                            AxumStatus::OK,
                            Json(json!({
                                "can_download": false,
                                "download_restriction_reason": "NOT_READY"
                            })),
                        ),
                        "sum-deleted" => (
                            AxumStatus::OK,
                            Json(json!({
                                "can_download": false,
                                "download_restriction_reason": "DELETED_OR_TRASHED"
                            })),
                        ),
                        _ => (
                            AxumStatus::OK,
                            Json(json!({
                                "can_download": false,
                                "download_restriction_reason": "NONE"
                            })),
                        ),
                    }
                },
            ),
        )
        .route(
            "/dl/vtt",
            get(|| async { "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nAlice: Database failed over.\n" }),
        )
        .route("/dl/empty", get(|| async { "WEBVTT\n\n" }))
        .route(
            "/dl/toolong",
            get(|| async { "x".repeat(MAX_TRANSCRIPT_INPUT_CHARACTERS + 50) }),
        )
        .with_state(origin_for_routes);

    let Some(origin) = spawn_mock_server(app).await else {
        return;
    };
    if let Ok(mut g) = origin_holder.lock() {
        *g = origin.clone();
    }
    let providers = TranscriptProviders::at(&origin);
    let asker = sign_in_asker(Some("cloud_recording:read:meeting_transcript"));

    // Empty meeting id -> NotSupported
    let empty_id = providers.read_zoom(&asker, "  ").await;
    assert!(matches!(
        empty_id,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::NotSupported,
            ..
        })
    ));

    // Missing scope on sign-in -> PermissionMissing without HTTP call
    let bad_scope = sign_in_asker(Some("meeting:write"));
    let denied = providers.read_zoom(&bad_scope, "rec-ok").await;
    assert!(matches!(
        denied,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::PermissionMissing,
            ..
        })
    ));

    // Recording found
    let ok = providers.read_zoom(&asker, "rec-ok").await;
    assert!(matches!(ok, Ok(TranscriptRead::Found { .. })));

    // Recording processing -> NotReady
    let proc = providers.read_zoom(&asker, "rec-proc").await;
    assert!(matches!(
        proc,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::NotReady,
            ..
        })
    ));
    let other_proc = providers.read_zoom(&asker, "rec-other-proc").await;
    assert!(matches!(
        other_proc,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::NotReady,
            ..
        })
    ));

    // Summary endpoint: found, not ready, deleted, nothing
    assert!(matches!(
        providers.read_zoom(&asker, "sum-ok").await,
        Ok(TranscriptRead::Found { .. })
    ));
    assert!(matches!(
        providers.read_zoom(&asker, "sum-notready").await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::NotReady,
            ..
        })
    ));
    assert!(matches!(
        providers.read_zoom(&asker, "sum-deleted").await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::Expired,
            ..
        })
    ));
    assert!(matches!(
        providers.read_zoom(&asker, "rec-empty").await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::NotTranscribed,
            ..
        })
    ));

    // Untrusted download host -> NoAnswer
    assert!(providers.read_zoom(&asker, "rec-bad-host").await.is_err());

    // Transcript too long -> ConnectionProblem
    assert!(matches!(
        providers.read_zoom(&asker, "rec-toolong").await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::ConnectionProblem,
            ..
        })
    ));

    // Refusals: 401 (sign-in & app), 429, 403, 4711, 500
    assert!(matches!(
        providers.read_zoom(&asker, "rec-401").await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::ConnectionProblem,
            ..
        })
    ));
    assert!(matches!(
        providers.read_zoom(&app_asker(), "rec-401").await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::ConnectionProblem,
            ..
        })
    ));
    assert!(providers.read_zoom(&asker, "rec-429").await.is_err());
    assert!(matches!(
        providers.read_zoom(&app_asker(), "rec-403").await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::PermissionMissing,
            ..
        })
    ));
    assert!(matches!(
        providers.read_zoom(&asker, "rec-4711").await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::PermissionMissing,
            ..
        })
    ));
    assert!(providers.read_zoom(&asker, "rec-500").await.is_err());
}

#[tokio::test]
async fn google_meet_and_microsoft_teams_providers_cover_pagination_unattributed_and_refusals() {
    ou_testkit::trace_everything();
    let app = Router::new()
        // Google Meet routes
        .route(
            "/meet/v2/conferenceRecords",
            get(|axum::extract::RawQuery(q): axum::extract::RawQuery| async move {
                let q = q.unwrap_or_default();
                if q.contains("spaces%2Fok") {
                    if q.contains("pageToken=p2") {
                        (
                            AxumStatus::OK,
                            Json(json!({
                                "conferenceRecords": [
                                    { "name": "conferenceRecords/c2", "startTime": "2026-06-15T10:05:00Z", "endTime": "2026-06-15T10:10:00Z" }
                                ]
                            })),
                        )
                    } else {
                        (
                            AxumStatus::OK,
                            Json(json!({
                                "conferenceRecords": [
                                    { "name": "conferenceRecords/c1", "startTime": "2026-06-15T10:00:00Z", "endTime": "2026-06-15T10:04:00Z" }
                                ],
                                "nextPageToken": "p2"
                            })),
                        )
                    }
                } else if q.contains("spaces%2Fnone") {
                    (AxumStatus::OK, Json(json!({ "conferenceRecords": [] })))
                } else if q.contains("spaces%2Frunning") {
                    (
                        AxumStatus::OK,
                        Json(json!({
                            "conferenceRecords": [
                                { "name": "conferenceRecords/c-run", "startTime": "2026-06-15T10:00:00Z" }
                            ]
                        })),
                    )
                } else if q.contains("spaces%2Fnotrans") {
                    (
                        AxumStatus::OK,
                        Json(json!({
                            "conferenceRecords": [
                                { "name": "conferenceRecords/c-none", "startTime": "2026-06-15T10:00:00Z", "endTime": "2026-06-15T10:05:00Z" }
                            ]
                        })),
                    )
                } else if q.contains("spaces%2Fexpired") {
                    (
                        AxumStatus::OK,
                        Json(json!({
                            "conferenceRecords": [
                                { "name": "conferenceRecords/c-exp", "startTime": "2026-04-01T10:00:00Z", "endTime": "2026-04-01T10:05:00Z" }
                            ]
                        })),
                    )
                } else if q.contains("spaces%2Fpreparing") {
                    (
                        AxumStatus::OK,
                        Json(json!({
                            "conferenceRecords": [
                                { "name": "conferenceRecords/c-prep", "startTime": "2026-06-15T10:00:00Z", "endTime": "2026-06-15T10:05:00Z" }
                            ]
                        })),
                    )
                } else if q.contains("spaces%2Fdisabled") {
                    (
                        AxumStatus::FORBIDDEN,
                        Json(json!({ "error": { "message": "SERVICE_DISABLED" } })),
                    )
                } else if q.contains("spaces%2F401") {
                    (AxumStatus::UNAUTHORIZED, Json(json!({ "error": { "message": "unauth" } })))
                } else if q.contains("spaces%2F403") {
                    (AxumStatus::FORBIDDEN, Json(json!({ "error": { "message": "denied" } })))
                } else if q.contains("spaces%2F404") {
                    (AxumStatus::NOT_FOUND, Json(json!({ "error": { "message": "gone" } })))
                } else if q.contains("spaces%2F429") {
                    (AxumStatus::TOO_MANY_REQUESTS, Json(json!({ "error": { "message": "slow down" } })))
                } else if q.contains("spaces%2F400") {
                    (AxumStatus::BAD_REQUEST, Json(json!({ "error": { "message": "bad req" } })))
                } else {
                    (AxumStatus::INTERNAL_SERVER_ERROR, Json(json!({ "error": { "message": "err" } })))
                }
            }),
        )
        .route(
            "/meet/v2/conferenceRecords/{cid}/transcripts",
            get(|axum::extract::Path(cid): axum::extract::Path<String>| async move {
                match cid.as_str() {
                    "c1" => (
                        AxumStatus::OK,
                        Json(json!({
                            "transcripts": [{ "name": "conferenceRecords/c1/transcripts/t1", "state": "FILE_GENERATED" }]
                        })),
                    ),
                    "c2" => (AxumStatus::OK, Json(json!({ "transcripts": [] }))),
                    "c-run" => (
                        AxumStatus::OK,
                        Json(json!({
                            "transcripts": [{ "name": "conferenceRecords/c-run/transcripts/t1", "state": "STARTED" }]
                        })),
                    ),
                    "c-exp" => (
                        AxumStatus::OK,
                        Json(json!({
                            "transcripts": [{ "name": "conferenceRecords/c-exp/transcripts/t1", "state": "ENDED" }]
                        })),
                    ),
                    "c-prep" => (
                        AxumStatus::OK,
                        Json(json!({
                            "transcripts": [{ "name": "conferenceRecords/c-prep/transcripts/t1", "state": "ENDED" }]
                        })),
                    ),
                    _ => (AxumStatus::OK, Json(json!({ "transcripts": [] }))),
                }
            }),
        )
        .route(
            "/meet/v2/conferenceRecords/{cid}/participants",
            get(|| async {
                (
                    AxumStatus::OK,
                    Json(json!({
                        "participants": [
                            { "name": "p/1", "signedinUser": { "displayName": "Bob" } },
                            { "name": "p/2", "anonymousUser": { "displayName": "Guest" } }
                        ]
                    })),
                )
            }),
        )
        .route(
            "/meet/v2/conferenceRecords/{cid}/transcripts/{tid}/entries",
            get(|axum::extract::Path((cid, _tid)): axum::extract::Path<(String, String)>| async move {
                if cid == "c1" {
                    (
                        AxumStatus::OK,
                        Json(json!({
                            "transcriptEntries": [
                                { "participant": "p/1", "startTime": "2026-06-15T10:00:10Z", "text": "Restarting cache." },
                                { "participant": "p/2", "startTime": "2026-06-15T10:00:05Z", "text": "   " }
                            ]
                        })),
                    )
                } else {
                    (AxumStatus::OK, Json(json!({ "transcriptEntries": [] })))
                }
            }),
        )
        // Microsoft Teams routes
        .route(
            "/graph/v1.0/me/onlineMeetings/{mid}/transcripts",
            get(|axum::extract::Path(mid): axum::extract::Path<String>| async move {
                match mid.as_str() {
                    "t-ok" => (
                        AxumStatus::OK,
                        Json(json!({
                            "value": [
                                { "id": "tr-2", "createdDateTime": "2026-06-15T10:02:00Z" },
                                { "id": "tr-1", "createdDateTime": "2026-06-15T10:00:00Z" }
                            ]
                        })),
                    ),
                    "t-empty" => (AxumStatus::OK, Json(json!({ "value": [] }))),
                    "t-nowords" => (
                        AxumStatus::OK,
                        Json(json!({ "value": [{ "id": "tr-empty", "createdDateTime": "2026-06-15T10:00:00Z" }] })),
                    ),
                    "t-unattrib" => (
                        AxumStatus::OK,
                        Json(json!({ "value": [{ "id": "tr-unattrib", "createdDateTime": "2026-06-15T10:00:00Z" }] })),
                    ),
                    "t-notready" => (
                        AxumStatus::OK,
                        Json(json!({ "value": [{ "id": "tr-404", "createdDateTime": "2026-06-15T10:00:00Z" }] })),
                    ),
                    "t-toolong" => (
                        AxumStatus::OK,
                        Json(json!({ "value": [{ "id": "tr-toolong", "createdDateTime": "2026-06-15T10:00:00Z" }] })),
                    ),
                    "t-disabled" => (
                        AxumStatus::FORBIDDEN,
                        Json(json!({ "error": { "innerError": { "code": "GraphAccessToTranscriptsDisabled" }, "message": "disabled" } })),
                    ),
                    "t-401" => (AxumStatus::UNAUTHORIZED, Json(json!({ "error": { "message": "expired" } }))),
                    "t-403" => (AxumStatus::FORBIDDEN, Json(json!({ "error": { "message": "forbidden" } }))),
                    "t-404" => (AxumStatus::NOT_FOUND, Json(json!({ "error": { "message": "not found" } }))),
                    "t-429" => (AxumStatus::TOO_MANY_REQUESTS, Json(json!({ "error": { "message": "throttled" } }))),
                    "t-400" => (AxumStatus::BAD_REQUEST, Json(json!({ "error": { "message": "bad" } }))),
                    _ => (AxumStatus::INTERNAL_SERVER_ERROR, Json(json!({ "error": { "message": "boom" } }))),
                }
            }),
        )
        .route(
            "/graph/v1.0/users/{uid}/onlineMeetings/{mid}/transcripts",
            get(|axum::extract::Path((_uid, mid)): axum::extract::Path<(String, String)>| async move {
                match mid.as_str() {
                    "app-policy" => (
                        AxumStatus::FORBIDDEN,
                        Json(json!({ "error": { "message": "No application access policy found" } })),
                    ),
                    "app-401" => (
                        AxumStatus::UNAUTHORIZED,
                        Json(json!({ "error": { "message": "bad app token" } })),
                    ),
                    _ => (
                        AxumStatus::FORBIDDEN,
                        Json(json!({ "error": { "message": "missing permission" } })),
                    ),
                }
            }),
        )
        .route(
            "/graph/v1.0/me/onlineMeetings/{mid}/transcripts/{tid}/content",
            get(|axum::extract::Path((_mid, tid)): axum::extract::Path<(String, String)>, headers: HeaderMap| async move {
                let accept = headers
                    .get("accept")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                match tid.as_str() {
                    "tr-1" => (AxumStatus::OK, "WEBVTT\n\n-00:00:01.000 --> 00:00:02.000\n<v Alice>First</v>\n".to_string()),
                    "tr-2" => (AxumStatus::OK, "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\n<v Bob>Second</v>\n".to_string()),
                    "tr-empty" => (AxumStatus::OK, "WEBVTT\n\n".to_string()),
                    "tr-unattrib" if accept == "text/vtt" => (
                        AxumStatus::FORBIDDEN,
                        json!({ "error": { "innererror": { "code": "SpeakerAttributionNotAllowed" } } }).to_string(),
                    ),
                    "tr-unattrib" => (AxumStatus::OK, "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nUnattributed line\n".to_string()),
                    "tr-404" => (AxumStatus::NOT_FOUND, "not ready".to_string()),
                    "tr-toolong" => (AxumStatus::OK, "y".repeat(MAX_TRANSCRIPT_INPUT_CHARACTERS + 20)),
                    _ => (AxumStatus::INTERNAL_SERVER_ERROR, "err".to_string()),
                }
            }),
        );

    let Some(origin) = spawn_mock_server(app).await else {
        return;
    };
    let providers = TranscriptProviders::at(&origin);
    let Some(now) = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single() else {
        return;
    };
    let meet_asker = sign_in_asker(None);

    // Invalid space name -> NotSupported
    assert!(matches!(
        providers
            .read_google_meet(&meet_asker, "bad/space", now)
            .await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::NotSupported,
            ..
        })
    ));
    // Found with pagination & speaker mapping
    let ok_meet = providers
        .read_google_meet(&meet_asker, "spaces/ok", now)
        .await;
    assert!(
        matches!(ok_meet, Ok(TranscriptRead::Found { ref lines, .. }) if lines.len() == 1 && lines[0].speaker.as_deref() == Some("Bob"))
    );

    // Google Meet unavailable & error branches
    for (space, expected) in [
        ("spaces/none", UnavailableReason::NoMeeting),
        ("spaces/running", UnavailableReason::NotReady),
        ("spaces/notrans", UnavailableReason::NotTranscribed),
        ("spaces/expired", UnavailableReason::Expired),
        ("spaces/preparing", UnavailableReason::NotReady),
        ("spaces/disabled", UnavailableReason::PermissionMissing),
        ("spaces/401", UnavailableReason::ConnectionProblem),
        ("spaces/403", UnavailableReason::PermissionMissing),
        ("spaces/404", UnavailableReason::NoMeeting),
        ("spaces/400", UnavailableReason::NotSupported),
    ] {
        let res = providers.read_google_meet(&meet_asker, space, now).await;
        assert!(
            matches!(res, Ok(TranscriptRead::Unavailable { reason, .. }) if reason == expected),
            "space {space} got {res:?}"
        );
    }
    assert!(matches!(
        providers
            .read_google_meet(&app_asker(), "spaces/disabled", now)
            .await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::PermissionMissing,
            ..
        })
    ));
    assert!(matches!(
        providers
            .read_google_meet(&app_asker(), "spaces/401", now)
            .await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::ConnectionProblem,
            ..
        })
    ));
    assert!(providers
        .read_google_meet(&meet_asker, "spaces/429", now)
        .await
        .is_err());
    assert!(providers
        .read_google_meet(&meet_asker, "spaces/500", now)
        .await
        .is_err());

    // Microsoft Teams branches
    let teams_asker = sign_in_asker(Some("OnlineMeetingTranscript.Read.All"));
    assert!(matches!(
        providers
            .read_microsoft_teams(&teams_asker, " ", None, now)
            .await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::NotSupported,
            ..
        })
    ));
    let no_scope = sign_in_asker(Some("OnlineMeetings.ReadWrite"));
    assert!(matches!(
        providers
            .read_microsoft_teams(&no_scope, "t-ok", None, now)
            .await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::PermissionMissing,
            ..
        })
    ));
    let ok_teams = providers
        .read_microsoft_teams(&teams_asker, "t-ok", Some(now - Duration::hours(1)), now)
        .await;
    assert!(matches!(ok_teams, Ok(TranscriptRead::Found { ref lines, .. }) if lines.len() == 2));

    let unattrib = providers
        .read_microsoft_teams(&teams_asker, "t-unattrib", None, now)
        .await;
    assert!(matches!(unattrib, Ok(TranscriptRead::Found { ref lines, .. }) if lines.len() == 1));

    for (mid, started, expected) in [
        ("t-empty", None, UnavailableReason::NotTranscribed),
        ("t-nowords", None, UnavailableReason::NotTranscribed),
        ("t-notready", None, UnavailableReason::NotReady),
        ("t-toolong", None, UnavailableReason::ConnectionProblem),
        ("t-disabled", None, UnavailableReason::PermissionMissing),
        ("t-401", None, UnavailableReason::ConnectionProblem),
        ("t-403", None, UnavailableReason::PermissionMissing),
        (
            "t-404",
            Some(now - Duration::days(10)),
            UnavailableReason::NoMeeting,
        ),
        (
            "t-404",
            Some(now - Duration::days(90)),
            UnavailableReason::Expired,
        ),
        ("t-400", None, UnavailableReason::NotSupported),
    ] {
        let res = providers
            .read_microsoft_teams(&teams_asker, mid, started, now)
            .await;
        assert!(
            matches!(res, Ok(TranscriptRead::Unavailable { reason, .. }) if reason == expected),
            "meeting {mid} got {res:?}"
        );
    }
    assert!(providers
        .read_microsoft_teams(&teams_asker, "t-429", None, now)
        .await
        .is_err());
    assert!(providers
        .read_microsoft_teams(&teams_asker, "t-500", None, now)
        .await
        .is_err());

    // App-mode Microsoft Teams refusals
    assert!(matches!(
        providers
            .read_microsoft_teams(&app_asker(), "app-policy", None, now)
            .await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::PermissionMissing,
            ..
        })
    ));
    assert!(matches!(
        providers
            .read_microsoft_teams(&app_asker(), "app-401", None, now)
            .await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::ConnectionProblem,
            ..
        })
    ));
    assert!(matches!(
        providers
            .read_microsoft_teams(&app_asker(), "app-403", None, now)
            .await,
        Ok(TranscriptRead::Unavailable {
            reason: UnavailableReason::PermissionMissing,
            ..
        })
    ));
}
