use super::delivery::*;
use super::events::*;
use super::*;
use crate::executors::finding_alerts::{
    FindingAlertChange, FindingAlertItem, FindingAlertMessage, ServerAlertSubject,
};
use crate::executors::support::ExecutorDeps;
use crate::test_helpers::seed_row;
use async_trait::async_trait;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_admin::health_history::iso;
use ou_admin::status_health::InstallationHealthLevel;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgServiceConfig,
};
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

fn links() -> DestinationLinks {
    DestinationLinks {
        origin: "https://status.example.com".to_string(),
        is_enterprise_edition: false,
    }
}

#[test]
fn destinations_are_read_one_by_one_each_id_once_and_ten_at_most() {
    let mut list = vec![
        json!({"id": "a", "kind": "webhook", "name": " Ops ", "url": " https://hooks.example.com/x ", "secret": "s", "addedAt": "2026-12-01T00:00:00.000Z"}),
        json!({"id": "a", "kind": "slack", "name": "Again", "url": "https://hooks.slack.com/services/T/B/C"}),
        json!({"id": "b", "kind": "nothing", "name": "Unknown"}),
        json!({"kind": "webhook", "name": "No id"}),
        json!({"id": "c", "kind": "remoteOneUptime", "name": "Other", "url": "https://oneuptime.example.com///", "key": "k", "onCallPolicyId": "p", "addedAt": "yesterday"}),
        json!({"id": "d", "kind": "pagerDuty", "name": "PD", "key": "k", "region": "eu"}),
    ];
    for index in 0..10 {
        list.push(
            json!({"id": format!("more-{index}"), "kind": "opsgenie", "name": "More", "key": "k"}),
        );
    }
    let read = read_destinations(Some(&Value::Array(list)));
    assert_eq!(read.len(), MAX_SERVER_ALERT_DESTINATIONS);
    let ids: Vec<&str> = read.iter().map(|one| one.id.as_str()).collect();
    assert_eq!(&ids[..4], &["a", "c", "d", "more-0"]);
    let webhook = &read[0];
    assert_eq!(webhook.kind, DestinationKind::Webhook);
    assert_eq!(webhook.name, "Ops");
    assert_eq!(webhook.url, "https://hooks.example.com/x");
    assert_eq!(webhook.added_at, "2026-12-01T00:00:00.000Z");
    let remote = &read[1];
    assert_eq!(remote.url, "https://oneuptime.example.com");
    assert_eq!(remote.on_call_policy_id, "p");
    assert_eq!(remote.added_at, "");
    assert_eq!(read[2].region, DestinationRegion::Eu);
    assert_eq!(read[3].region, DestinationRegion::Us);
    // Kept as text too, and nothing that is not a list.
    let text = Value::String(r#"[{"id":"x","kind":"slack","name":"S","url":"u"}]"#.into());
    assert_eq!(read_destinations(Some(&text)).len(), 1);
    assert!(read_destinations(Some(&json!({"id": "x"}))).is_empty());
    assert!(read_destinations(Some(&Value::String("not json".into()))).is_empty());
}

#[test]
fn a_project_on_this_server_is_never_told_of_what_pages_through_this_server() {
    let read = read_destinations(Some(&json!([
        {"id": "a", "kind": "projectOnThisServer", "name": "Here", "projectId": "p"},
        {"id": "b", "kind": "webhook", "name": "Hook", "url": "https://x.example.com"},
    ])));
    assert_eq!(
        reach_of(&read),
        Some(DestinationReach {
            elsewhere: 1,
            on_this_server: 1
        })
    );
    assert_eq!(reach_of(&[]), None);
    assert!(can_carry(&read[0], ServerAlertSubject::HealthFindings));
    assert!(!can_carry(&read[0], ServerAlertSubject::Email));
    assert!(can_carry(&read[1], ServerAlertSubject::Email));
    assert!(opens_incidents(&read[0]));
    assert!(!opens_incidents(&read[1]));
}

#[test]
fn what_the_destinations_have_open_is_read_for_the_destinations_kept() {
    let destinations = read_destinations(Some(&json!([
        {"id": "a", "kind": "pagerDuty", "name": "PD", "key": "k"},
    ])));
    let stored = json!({
        "a": {
            "self-heartbeat": {"openedAt": "2026-12-01T00:00:00.000Z", "alertId": "", "isResolvePending": true},
            "no-time": {"openedAt": "never"},
            "outage:email": {"openedAt": "2026-12-01T00:00:00.000Z", "alertId": "alert-1", "isResolvePending": false},
        },
        "removed": {"x": {"openedAt": "2026-12-01T00:00:00.000Z"}},
    });
    let state = read_destination_state(Some(&stored), &destinations);
    assert_eq!(
        destination_state_json(&state),
        json!({
            "a": {
                "self-heartbeat": {"openedAt": "2026-12-01T00:00:00.000Z", "isResolvePending": true},
                "outage:email": {"openedAt": "2026-12-01T00:00:00.000Z", "alertId": "alert-1"},
            },
        })
    );
}

#[test]
fn a_test_event_is_posted_to_pagerduty_and_opsgenie_in_their_words() -> TestResult {
    let now = at("2026-12-16T10:00:00Z")?;
    let event = test_event("status.example.com", &links(), now);
    assert_eq!(
        event.finding_key,
        format!("test-{}", now.timestamp_millis())
    );
    assert_eq!(
        webhook_payload(&event),
        json!({
            "event": "test",
            "findingKey": event.finding_key,
            "level": "warn",
            "title": "Test of an alert destination on status.example.com",
            "words": TEST_WORDS,
            "fix": "",
            "adminUrl": "https://status.example.com/admin/health",
            "guideUrl": null,
            "server": "status.example.com",
            "at": "2026-12-16T10:00:00.000Z",
            "openedAt": "2026-12-16T10:00:00.000Z",
        })
    );
    assert_eq!(webhook_event_type(&event), "server-alert.test");
    let trigger = pagerduty_body(&event, "routing-key", false);
    assert_eq!(trigger["event_action"], "trigger");
    assert_eq!(
        trigger["dedup_key"],
        format!("oneuptime:status.example.com:{}", event.finding_key)
    );
    assert_eq!(trigger["payload"]["severity"], "info");
    assert_eq!(
        trigger["payload"]["summary"],
        "Test of an alert destination on status.example.com (status.example.com)"
    );
    assert_eq!(
        trigger["links"],
        json!([{"href": "https://status.example.com/admin/health", "text": "Open in OneUptime Health"}])
    );
    assert_eq!(
        pagerduty_body(&event, "routing-key", true),
        json!({"routing_key": "routing-key", "event_action": "resolve", "dedup_key": trigger["dedup_key"]})
    );
    let create = opsgenie_create(&event);
    assert_eq!(create["priority"], "P5");
    assert_eq!(create["tags"], json!(["oneuptime-server"]));
    assert_eq!(
        create["description"],
        format!(
            "{TEST_WORDS}\n\nOpen in OneUptime Health: https://status.example.com/admin/health"
        )
    );
    assert_eq!(
        opsgenie_close(&event),
        json!({"source": "OneUptime (status.example.com)", "note": "Test over."})
    );
    Ok(())
}

#[test]
fn long_titles_are_cut_with_an_ellipsis() {
    assert_eq!(cut("abcdef", 6), "abcdef");
    assert_eq!(cut("abcdefg", 6), "abcde…");
    assert_eq!(
        encode_uri_component("oneuptime:a b/c"),
        "oneuptime%3Aa%20b%2Fc"
    );
}

#[test]
fn a_chat_is_one_message_of_every_event_with_its_links() -> TestResult {
    let now = at("2026-12-16T10:00:00Z")?;
    let event = DestinationEvent {
        event: DestinationEventType::Opened,
        finding_key: "tls".to_string(),
        level: InstallationHealthLevel::Fix,
        title: "TLS *certificate*".to_string(),
        words: "It expires [soon].".to_string(),
        fix: "Renew it.".to_string(),
        admin_url: "https://status.example.com/admin/settings/tls".to_string(),
        guide_url: Some("https://status.example.com/docs/tls".to_string()),
        server: "status.example.com".to_string(),
        at: iso(now),
        opened_at: None,
    };
    let markdown = chat_markdown(
        "To fix on status.example.com: TLS",
        std::slice::from_ref(&event),
        "https://status.example.com/admin/health",
    );
    let lines: Vec<&str> = markdown.split("\n\n").collect();
    assert_eq!(lines.len(), 3, "{markdown}");
    assert!(lines[0].starts_with("**To fix on status"), "{markdown}");
    assert!(lines[1].contains(r"TLS \*certificate\*"), "{markdown}");
    assert!(lines[1].contains("[Open in OneUptime Health](https://status.example.com/admin/settings/tls) · [Read the guide](https://status.example.com/docs/tls)"), "{markdown}");
    assert_eq!(
        lines[2],
        "[Open OneUptime Health](https://status.example.com/admin/health)"
    );
    let description = alert_description(&event);
    assert!(
        description.contains("**What to do:** Renew it."),
        "{description}"
    );
    Ok(())
}

#[test]
fn what_pagerduty_has_open_is_kept_until_it_takes_the_resolve() -> TestResult {
    let now = at("2026-12-16T10:00:00Z")?;
    let mut open = DestinationOpens::new();
    keep_open(&mut open, "k", true, false, now);
    assert!(open.is_empty());
    keep_open(&mut open, "k", true, true, now);
    assert_eq!(open["k"].opened_at, "2026-12-16T10:00:00.000Z");
    keep_open(&mut open, "k", false, false, now);
    assert!(open["k"].is_resolve_pending);
    keep_open(&mut open, "k", false, true, now);
    assert!(open.is_empty());
    Ok(())
}

#[test]
fn a_refused_answer_says_what_its_body_says() {
    assert_eq!(answer_message(br#"{"message":"Bad key"}"#), "Bad key");
    assert_eq!(answer_message(br#"{"error":{"message":"Nope"}}"#), "Nope");
    assert_eq!(answer_message(br#"{"data":{"x":1}}"#), r#"{"x":1}"#);
    assert_eq!(answer_message(br#"{"data":[1,2]}"#), "[1,2]");
    assert_eq!(answer_message(br#"{"data":42}"#), "42");
    assert_eq!(answer_message(b"no_service"), "");
}

#[derive(Clone, Default)]
struct MockDestState {
    flaky_hits: Arc<AtomicUsize>,
    remote_mode: Arc<tokio::sync::Mutex<String>>,
}

async fn start_mock_dest_server() -> Result<(String, MockDestState), Box<dyn std::error::Error>> {
    let state = MockDestState::default();
    let app = Router::new()
        .route(
            "/flaky",
            post(|State(s): State<MockDestState>| async move {
                let n = s.flaky_hits.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let mut headers = HeaderMap::new();
                    if let Ok(v) = "0".parse() {
                        headers.insert(axum::http::header::RETRY_AFTER, v);
                    }
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        headers,
                        Json(json!({"message": "slow down"})),
                    )
                } else {
                    (StatusCode::OK, HeaderMap::new(), Json(json!({"ok": true})))
                }
            }),
        )
        .route(
            "/always-500",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "") }),
        )
        .route(
            "/bad-json",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": "invalid payload"})),
                )
            }),
        )
        .route(
            "/huge",
            post(|| async {
                let huge = "x".repeat(MAX_RESPONSE_BYTES + 128);
                (StatusCode::BAD_REQUEST, huge)
            }),
        )
        .route("/chat-ok", post(|| async { (StatusCode::OK, "ok") }))
        .route(
            "/chat-err-json",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"message": "channel archived"})),
                )
            }),
        )
        .route(
            "/chat-err-empty",
            post(|| async { (StatusCode::BAD_REQUEST, "") }),
        )
        .route(
            "/pd-ok",
            post(|| async { (StatusCode::ACCEPTED, Json(json!({"status": "success"}))) }),
        )
        .route(
            "/pd-resolve-fail",
            post(|Json(body): Json<Value>| async move {
                if body.get("event_action").and_then(Value::as_str) == Some("resolve") {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"message": "cannot resolve"})),
                    )
                } else {
                    (StatusCode::ACCEPTED, Json(json!({"status": "success"})))
                }
            }),
        )
        .route(
            "/og",
            post(|| async { (StatusCode::ACCEPTED, Json(json!({"result": "created"}))) }),
        )
        .route(
            "/og/{alias}/close",
            post(|Path(_alias): Path<String>| async {
                (StatusCode::ACCEPTED, Json(json!({"result": "closed"})))
            }),
        )
        .route(
            "/remote/api/alert-severity/get-list",
            post(|State(s): State<MockDestState>| async move {
                let mode = s.remote_mode.lock().await.clone();
                match mode.as_str() {
                    "sev_err" => (StatusCode::BAD_REQUEST, Json(json!({"message": "bad key"}))),
                    "sev_empty" => (StatusCode::OK, Json(json!({"data": []}))),
                    _ => (
                        StatusCode::OK,
                        Json(json!({"data": [{"_id": {"value": "sev-1"}}]})),
                    ),
                }
            }),
        )
        .route(
            "/remote/api/label/get-list",
            post(|State(s): State<MockDestState>| async move {
                let mode = s.remote_mode.lock().await.clone();
                if mode == "label_existing" {
                    (
                        StatusCode::OK,
                        Json(json!({"data": [{"_id": "lbl-existing"}]})),
                    )
                } else {
                    (StatusCode::OK, Json(json!({"data": []})))
                }
            }),
        )
        .route(
            "/remote/api/label",
            post(|State(s): State<MockDestState>| async move {
                let mode = s.remote_mode.lock().await.clone();
                if mode == "label_create_fail" {
                    (StatusCode::BAD_REQUEST, Json(json!({"message": "no perm"})))
                } else {
                    (StatusCode::OK, Json(json!({"_id": "lbl-new"})))
                }
            }),
        )
        .route(
            "/remote/api/alert",
            post(|State(s): State<MockDestState>| async move {
                let mode = s.remote_mode.lock().await.clone();
                match mode.as_str() {
                    "alert_err" => (StatusCode::BAD_REQUEST, Json(json!({"message": "denied"}))),
                    "alert_no_id" => (StatusCode::OK, Json(json!({"ok": true}))),
                    _ => (StatusCode::OK, Json(json!({"_id": "rem-alert-1"}))),
                }
            }),
        )
        .route(
            "/remote/api/alert-state/get-list",
            post(|State(s): State<MockDestState>| async move {
                let mode = s.remote_mode.lock().await.clone();
                match mode.as_str() {
                    "state_err" => (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"message": "state err"})),
                    ),
                    "state_empty" => (StatusCode::OK, Json(json!({"data": []}))),
                    _ => (StatusCode::OK, Json(json!({"data": [{"_id": "st-res-1"}]}))),
                }
            }),
        )
        .route(
            "/remote/api/alert-state-timeline",
            post(|State(s): State<MockDestState>| async move {
                let mode = s.remote_mode.lock().await.clone();
                if mode == "tl_err" {
                    (StatusCode::BAD_REQUEST, Json(json!({"message": "tl fail"})))
                } else {
                    (StatusCode::OK, Json(json!({"_id": "tl-1"})))
                }
            }),
        )
        .with_state(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), state))
}

#[tokio::test]
async fn destination_poster_ssrf_retries_headers_and_oversized_response() -> TestResult {
    let strict = DestinationPoster::new(SsrfPolicy::default())
        .with_retry_delays([Duration::from_millis(1), Duration::from_millis(1)]);
    assert!(strict.resolve_target("not a url").await.is_err());
    assert!(strict.resolve_target("ftp://example.com").await.is_err());
    assert!(strict.resolve_target("http://10.0.0.1/hook").await.is_err());
    assert!(strict
        .resolve_target("http://127.0.0.1/hook")
        .await
        .is_err());
    assert!(strict.resolve_target("http://[::1]/hook").await.is_err());
    assert!(strict
        .resolve_target("http://localhost/hook")
        .await
        .is_err());
    assert!(strict
        .resolve_target("http://metadata.google.internal/hook")
        .await
        .is_err());
    assert!(strict
        .resolve_target("http://service.internal/hook")
        .await
        .is_err());

    let (base, state) = start_mock_dest_server().await?;
    let loopback_policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let open = DestinationPoster::new(loopback_policy)
        .with_retry_delays([Duration::from_millis(1), Duration::from_millis(1)]);

    // Invalid header value rejected before sending.
    let bad_hdr = open
        .post(
            &format!("{base}/flaky"),
            &json!({}),
            &[("x-bad", "a\nb".into())],
            None,
            None,
        )
        .await;
    assert!(!bad_hdr.took);
    assert_eq!(bad_hdr.status_code, 0);

    // 429 with Retry-After retries and succeeds on 2nd try.
    let flaky = open
        .post(
            &format!("{base}/flaky"),
            &json!({"k": 1}),
            &[],
            Some("sec"),
            Some("ev"),
        )
        .await;
    assert!(flaky.took);
    assert_eq!(state.flaky_hits.load(Ordering::SeqCst), 2);

    // 500 exhausts retries and returns empty-body message.
    let err500 = open
        .post(&format!("{base}/always-500"), &json!({}), &[], None, None)
        .await;
    assert!(!err500.took);
    assert_eq!(err500.status_code, 500);

    // 400 includes extracted JSON error message.
    let err400 = open
        .post(&format!("{base}/bad-json"), &json!({}), &[], None, None)
        .await;
    assert!(!err400.took);
    assert!(err400
        .said
        .as_deref()
        .unwrap_or("")
        .contains("invalid payload"));

    // Response larger than MAX_RESPONSE_BYTES fails read_answer gracefully.
    let huge = open
        .post(&format!("{base}/huge"), &json!({}), &[], None, None)
        .await;
    assert!(!huge.took);

    // Unreachable port exhausts connect retries cleanly.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await?;
    let dead_addr = dead_listener.local_addr()?;
    drop(dead_listener);
    let dead = open
        .post(
            &format!("http://{dead_addr}/x"),
            &json!({}),
            &[],
            None,
            None,
        )
        .await;
    assert!(!dead.took);
    assert_eq!(dead.status_code, 0);
    Ok(())
}

fn make_dest(id: &str, kind: DestinationKind, name: &str) -> ServerAlertDestination {
    ServerAlertDestination {
        id: id.into(),
        kind,
        name: name.into(),
        url: String::new(),
        secret: String::new(),
        key: String::new(),
        region: DestinationRegion::Us,
        project_id: String::new(),
        on_call_policy_id: String::new(),
        added_at: String::new(),
    }
}

struct AlertFillStateHook {
    created_state_id: Uuid,
}

#[async_trait]
impl ModelHooks for AlertFillStateHook {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        create_by
            .data
            .entry("currentAlertStateId".to_string())
            .or_insert_with(|| json!(self.created_state_id.to_string()));
        Ok(OnCreate::new(create_by))
    }
}

#[tokio::test]
async fn live_sender_local_remote_pd_opsgenie_chat_and_tell_destinations() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let created_st = Uuid::new_v4();
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "Alert",
        Arc::new(AlertFillStateHook {
            created_state_id: created_st,
        }),
    )?;
    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let deps = ExecutorDeps::new(pool.clone(), pg_service, cache);
    let (base, state) = start_mock_dest_server().await?;
    let now = at("2026-12-16T10:00:00Z")?;

    let loopback_policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let poster = DestinationPoster::new(loopback_policy)
        .with_retry_delays([Duration::from_millis(1), Duration::from_millis(1)]);
    let sender = ServerAlertDestinationSender::new(&deps)
        .with_poster(poster)
        .with_endpoints(DestinationEndpoints {
            pagerduty: [format!("{base}/pd-ok"), format!("{base}/pd-resolve-fail")],
            opsgenie: [format!("{base}/og"), format!("{base}/og")],
        })
        .with_chat_hosts_unchecked();
    assert!(format!("{sender:?}").contains("ServerAlertDestinationSender"));

    // 1. Strict Slack & Teams URL validation errors via default sender.
    let strict_sender = ServerAlertDestinationSender::new(&deps);
    let slack_dest = ServerAlertDestination {
        url: format!("{base}/chat-ok"),
        ..make_dest("sl", DestinationKind::Slack, "Slack")
    };
    let teams_dest = ServerAlertDestination {
        url: format!("{base}/chat-ok"),
        ..make_dest("tm", DestinationKind::MicrosoftTeams, "Teams")
    };
    assert!(!strict_sender.send_chat(&slack_dest, "hi").await.took);
    assert!(!strict_sender.send_chat(&teams_dest, "hi").await.took);

    // 2. Unchecked Slack & Teams ok, 400 JSON, 400 empty, and send_event fallback.
    assert!(sender.send_chat(&slack_dest, "hi").await.took);
    assert!(sender.send_chat(&teams_dest, "hi").await.took);
    for path in ["/chat-err-json", "/chat-err-empty"] {
        let mut s = slack_dest.clone();
        s.url = format!("{base}{path}");
        assert!(!sender.send_chat(&s, "hi").await.took);
        let mut t = teams_dest.clone();
        t.url = format!("{base}{path}");
        assert!(!sender.send_chat(&t, "hi").await.took);
    }
    let ev = test_event("srv.example.com", &links(), now);
    assert!(
        !sender
            .send_event(&slack_dest, &ev, &mut DestinationOpens::new(), now)
            .await
            .took
    );

    // 3. PagerDuty & Opsgenie send_test (US ok, EU open ok + resolve fail).
    let pd_us = ServerAlertDestination {
        key: "rk".into(),
        region: DestinationRegion::Us,
        ..make_dest("pd-us", DestinationKind::PagerDuty, "PD US")
    };
    let pd_eu = ServerAlertDestination {
        key: "rk".into(),
        region: DestinationRegion::Eu,
        ..make_dest("pd-eu", DestinationKind::PagerDuty, "PD EU")
    };
    let og_us = ServerAlertDestination {
        key: "gk".into(),
        ..make_dest("og-us", DestinationKind::Opsgenie, "OG")
    };
    let r_pd_ok = sender.send_test(&pd_us, "srv", &links(), now).await;
    assert!(r_pd_ok.took && r_pd_ok.said.is_none());
    assert_eq!(r_pd_ok.to_json()["took"], true);
    let r_pd_res_fail = sender.send_test(&pd_eu, "srv", &links(), now).await;
    assert!(r_pd_res_fail.took && r_pd_res_fail.said.is_some());
    assert!(sender.send_test(&og_us, "srv", &links(), now).await.took);

    // 4. ProjectOnThisServer: invalid UUID, missing severity, open+label+policy, dedupe, resolve matrix.
    let proj_id = Uuid::new_v4();
    let pid_str = proj_id.to_string();
    seed_row(
        &pool,
        &pid_str,
        "Project",
        json!({ "_id": proj_id, "name": "Ops", "slug": "ops" }),
    )
    .await?;
    let bad_local = ServerAlertDestination {
        project_id: "not-a-uuid".into(),
        ..make_dest("loc-bad", DestinationKind::ProjectOnThisServer, "Bad")
    };
    assert!(
        !sender
            .send_test(&bad_local, "srv", &links(), now)
            .await
            .took
    );

    let policy_id = Uuid::new_v4();
    seed_row(
        &pool,
        &pid_str,
        "OnCallDutyPolicy",
        json!({ "_id": policy_id, "name": "Primary", "slug": "primary" }),
    )
    .await?;
    let local_dest = ServerAlertDestination {
        project_id: pid_str.clone(),
        on_call_policy_id: policy_id.to_string(),
        ..make_dest("loc", DestinationKind::ProjectOnThisServer, "Here")
    };
    // No AlertSeverity yet -> refused.
    assert!(
        !sender
            .send_test(&local_dest, "srv", &links(), now)
            .await
            .took
    );

    let sev_id = Uuid::new_v4();
    seed_row(
        &pool,
        &pid_str,
        "AlertSeverity",
        json!({ "_id": sev_id, "name": "Sev1", "slug": "sev1", "color": "#ff0000", "order": 1 }),
    )
    .await?;
    seed_row(&pool, &pid_str, "AlertState", json!({ "_id": created_st, "name": "Created", "color": "#ff0000", "order": 1, "isCreatedState": true })).await?;
    // Open succeeds, resolve fails because no resolved AlertState yet!
    let mut local_open = DestinationOpens::new();
    let opened = sender
        .send_event(&local_dest, &ev, &mut local_open, now)
        .await;
    assert!(
        opened.took,
        "open_alert_on_this_server failed: {:?}",
        opened.said
    );
    let opened_alert_id = local_open
        .get(&ev.finding_key)
        .and_then(|o| o.alert_id.clone())
        .unwrap_or_default();
    assert!(!opened_alert_id.is_empty());
    // Re-opening same key dedupes without creating another alert.
    assert!(
        sender
            .send_event(&local_dest, &ev, &mut local_open, now)
            .await
            .took
    );
    // Label was created; second label_on_this_server finds existing row.
    assert!(sender.label_on_this_server(proj_id).await.is_some());

    // Resolving invalid / missing alert IDs & missing resolved state.
    assert!(!sender.resolve_alert(&local_dest, "not-uuid").await.took);
    assert!(
        sender
            .resolve_alert(&local_dest, &Uuid::new_v4().to_string())
            .await
            .took
    );
    let cleared_ev = DestinationEvent {
        event: DestinationEventType::Cleared,
        ..ev.clone()
    };
    let res_no_state = sender
        .send_event(&local_dest, &cleared_ev, &mut local_open, now)
        .await;
    assert!(!res_no_state.took);
    assert!(local_open[&ev.finding_key].is_resolve_pending);

    // Add resolved AlertState and resolve pending + idempotent re-resolve.
    let res_st = Uuid::new_v4();
    seed_row(&pool, &pid_str, "AlertState", json!({ "_id": res_st, "name": "Resolved", "color": "#00ff00", "order": 2, "isResolvedState": true })).await?;
    let after_pending = sender
        .resolve_pending(&local_dest, &local_open, "srv", "https://h", now)
        .await;
    assert!(after_pending.is_empty());
    assert!(
        sender
            .resolve_alert(&local_dest, &opened_alert_id)
            .await
            .took
    );
    // Clearing when nothing open returns took cleanly.
    assert!(
        sender
            .send_event(&local_dest, &cleared_ev, &mut DestinationOpens::new(), now)
            .await
            .took
    );

    // 5. RemoteOneUptime full open + label + resolve error & happy matrix.
    let remote_dest = ServerAlertDestination {
        url: format!("{base}/remote"),
        key: "api-key".into(),
        on_call_policy_id: "pol-1".into(),
        ..make_dest("rem", DestinationKind::RemoteOneUptime, "Other OU")
    };
    for fail_mode in ["sev_err", "sev_empty", "alert_err", "alert_no_id"] {
        *state.remote_mode.lock().await = fail_mode.into();
        assert!(sender
            .open_remote_alert(&remote_dest, &ev)
            .await
            .alert_id
            .is_none());
    }
    for ok_mode in ["label_existing", "label_create_fail", "ok"] {
        *state.remote_mode.lock().await = ok_mode.into();
        assert_eq!(
            sender
                .open_remote_alert(&remote_dest, &ev)
                .await
                .alert_id
                .as_deref(),
            Some("rem-alert-1")
        );
    }
    for res_fail in ["state_err", "state_empty", "tl_err"] {
        *state.remote_mode.lock().await = res_fail.into();
        assert!(
            !sender
                .resolve_remote_alert(&remote_dest, "rem-alert-1")
                .await
                .took
        );
    }
    *state.remote_mode.lock().await = "ok".into();
    assert!(
        sender
            .resolve_remote_alert(&remote_dest, "rem-alert-1")
            .await
            .took
    );

    // 6. TellDestinations: tell_findings, tell_subject, resolve_pending, state accessors.
    let mut tell = TellDestinations::new(
        vec![pd_us.clone(), local_dest.clone(), slack_dest.clone()],
        None,
        &sender,
        "srv.example.com",
        links(),
        now,
    );
    assert!(!tell.has_open());
    assert!(!tell.has_state_changed());
    let fmsg = FindingAlertMessage {
        change: FindingAlertChange::Opened,
        channels: Vec::new(),
        items: vec![FindingAlertItem {
            finding_key: "disk-full".into(),
            kind: "disk".into(),
            sentence: "Disk is full".into(),
            title: "Disk full".into(),
            opened_at: iso(now),
            since: iso(now),
            cleared_at: None,
            finding_id: "disk-full".into(),
            level: InstallationHealthLevel::Fix,
            fix: "Free space".into(),
            admin_path: None,
            guide_path: Some("/docs/disk".into()),
        }],
    };
    assert!(tell.tell_findings(&fmsg, "To fix: Disk full").await);
    assert!(tell.has_open());
    assert!(tell.has_state_changed());
    assert!(!tell.state().is_empty());
    assert!(tell.to_json().is_object());
    // Subject Email is skipped by ProjectOnThisServer (cannot carry Email), sent to PD + Slack.
    let smsg = SubjectEventMessage {
        subject: ServerAlertSubject::Email,
        is_working: false,
        is_reminder: false,
        since: Some(&iso(now)),
        title: "Email failing",
        body: "SMTP down",
    };
    assert!(tell.tell_subject(&smsg).await);
    // Mark a resolve pending on PD and let TellDestinations::resolve_pending clear it.
    if let Some(pd_open) = tell.state.get_mut("pd-us") {
        if let Some(entry) = pd_open.get_mut("disk-full") {
            entry.is_resolve_pending = true;
        }
    }
    tell.resolve_pending().await;
    assert!(!tell.state["pd-us"].contains_key("disk-full"));

    // DestinationRegion::name, ServerAlertDestination Debug redaction, and from_input edge cases
    assert_eq!(DestinationRegion::Us.name(), "us");
    assert_eq!(DestinationRegion::Eu.name(), "eu");
    let dbg_dest = format!("{:?}", pd_us);
    assert!(dbg_dest.contains("pd-us") && !dbg_dest.contains("pd-key-1"));
    assert!(from_input(&serde_json::Map::new(), "empty".into()).is_none());

    // delivery helpers: read_id, read_list, encode_uri_component, db_said, DestinationPoster SSRF variants
    assert_eq!(
        read_id(Some(&json!({ "value": "obj-id" }))).as_deref(),
        Some("obj-id")
    );
    assert_eq!(read_id(Some(&json!(123))), None);
    assert_eq!(read_list(Some(&json!({ "data": [{ "a": 1 }] }))).len(), 1);
    assert_eq!(encode_uri_component("a/b c"), "a%2Fb%20c");
    assert_eq!(db_said("db boom"), "db boom");

    let strict_poster = DestinationPoster::new(SsrfPolicy::default());
    assert!(strict_poster
        .resolve_target("http://[::1]/hook")
        .await
        .is_err());
    assert!(strict_poster
        .resolve_target("http://localhost/hook")
        .await
        .is_err());
    assert!(strict_poster
        .resolve_target("http://svc.internal/hook")
        .await
        .is_err());
    assert!(strict_poster
        .resolve_target("ftp://example.com/hook")
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
async fn an_alert_to_the_server_s_admins_goes_through_a_proxy_named_by_its_host_name(
) -> Result<(), TestError> {
    if is_behind_a_proxy() {
        let poster = DestinationPoster::new(SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("ip6-localhost".to_string())],
            ..SsrfPolicy::default()
        });
        let alert = json!({ "text": "Backups are late" });
        let sent = poster
            .post("http://ip6-localhost:8094/hook", &alert, &[], None, None)
            .await;
        assert!(sent.took, "{sent:?}");
        return Ok(());
    }
    // Another name of this machine than `localhost`, to which no alert may be sent. A machine
    // without IPv6 may have none.
    if tokio::net::lookup_host("ip6-localhost:8094").await.is_err() {
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "executors::server_alert_destinations::tests::an_alert_to_the_server_s_admins_goes_through_a_proxy_named_by_its_host_name",
        "",
    )
    .await?;
    assert_eq!(asked, ["POST http://ip6-localhost:8094/hook"]);
    Ok(())
}
