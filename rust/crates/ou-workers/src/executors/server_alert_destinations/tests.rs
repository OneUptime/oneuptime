use super::delivery::*;
use super::events::*;
use super::*;
use crate::executors::finding_alerts::{
    self, FindingAlertChange, FindingAlertItem, FindingAlertMessage, ServerAlertChannel,
    ServerAlertSettings, ServerAlertSubject,
};
use crate::executors::server_alert_card::{problems, reach, told, ReachCounts, ALL_SUBJECTS};
use crate::executors::server_alert_test::{
    test_answer, ServerAlertTestResult, NOT_AN_EMAIL, NOT_A_NUMBER, NO_OWN_EMAIL,
};
use crate::executors::server_sending_states::ServerSendingStates;
use crate::executors::support::ExecutorDeps;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_admin::health_history::iso;
use ou_admin::status_health::InstallationHealthLevel;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::PgServiceConfig;
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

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
    assert!(opens_incidents(&read[0]));
    assert!(!opens_incidents(&read[1]));

    // It is told of what goes wrong while its own pages still go out, and of
    // nothing that stops them; a destination elsewhere is told of everything.
    let told_here = [
        ServerAlertSubject::SlackApp,
        ServerAlertSubject::GlobalProbes,
        ServerAlertSubject::GlobalProbesBehind,
        ServerAlertSubject::GlobalProbesDisconnected,
        ServerAlertSubject::GlobalRunners,
        ServerAlertSubject::ProbeWorkRefused,
        ServerAlertSubject::ClickhouseBackpressure,
        ServerAlertSubject::ClickhouseDisk,
        ServerAlertSubject::Backups,
        ServerAlertSubject::HealthFindings,
    ];
    let only = |destination: &ServerAlertDestination| {
        let reach = reach_of(std::slice::from_ref(destination));
        ServerAlertSettings::of(None, Some(false), None, true, reach)
    };
    for subject in ALL_SUBJECTS {
        let is_told_here = told_here.contains(&subject);
        for (destination, is_told) in [(&read[0], is_told_here), (&read[1], true)] {
            assert_eq!(can_carry(destination, subject), is_told, "{subject:?}");
            let channels = only(destination).channels_for(subject, &ServerSendingStates::default());
            let expected: &[ServerAlertChannel] = if is_told {
                &[ServerAlertChannel::Destinations]
            } else {
                &[]
            };
            assert_eq!(channels, expected, "{subject:?}");
        }
    }
}

/// The answers, names and sentences the Outage Notifications card reads. Its own lists are held to
/// the same file, by `RustOutageNotifications.test.ts`. `UPDATE_OUTAGE_NOTIFICATIONS_FIXTURE=1`
/// writes it.
#[test]
fn the_admin_dashboard_reads_what_the_server_answers() -> TestResult {
    let sending = ServerSendingStates::default();
    let every_way = ServerAlertSettings::of(
        Some("+15550100".to_string()),
        Some(true),
        Some("ops@example.com".to_string()),
        false,
        Some(DestinationReach {
            elsewhere: 1,
            on_this_server: 1,
        }),
    );
    let counts = ReachCounts {
        master_admins: 3,
        master_admins_with_devices: 1,
        devices: 2,
    };
    let kept = json!({
        "email": { "told": "failing", "toldAt": "2026-12-18T09:00:00.000Z" },
        "findings": {
            "migration-failed": {
                "told": "working",
                "openedAt": "2026-12-17T09:00:00.000Z",
                "toldAt": "2026-12-18T08:00:00.000Z",
            },
        },
    });
    let results = [
        ServerAlertTestResult {
            channel: ServerAlertChannel::Push,
            took: true,
            said: None,
        },
        ServerAlertTestResult {
            channel: ServerAlertChannel::Sms,
            took: false,
            said: Some(NOT_A_NUMBER.to_string()),
        },
    ];
    let own = json!({
        "answer": {
            "reach": reach(&every_way, &sending, counts),
            "told": told(Some(&kept), &sending, &every_way),
        },
        "testAnswer": test_answer(&results),
        "notSentReasons": [
            finding_alerts::NO_REASON,
            finding_alerts::NO_MASTER_ADMIN_DEVICE,
            NO_OWN_EMAIL,
            NOT_A_NUMBER,
            NOT_AN_EMAIL,
        ],
        "destinationKinds": DestinationKind::ALL.map(DestinationKind::name),
        "destinationRegions": ([DestinationRegion::Us, DestinationRegion::Eu]
            .map(DestinationRegion::name)),
        "destinationProblems": [
            problems::KIND,
            problems::NAME,
            problems::URL,
            problems::SLACK_URL,
            problems::TEAMS_URL,
            problems::SECRET,
            problems::KEY,
            problems::API_KEY,
            problems::PROJECT,
            problems::ON_CALL_POLICY,
            problems::TOO_MANY,
            problems::NOT_FOUND,
        ],
    });
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/outage_notifications.json"
    );
    if std::env::var("UPDATE_OUTAGE_NOTIFICATIONS_FIXTURE").as_deref() == Ok("1") {
        std::fs::write(path, serde_json::to_string_pretty(&own)? + "\n")?;
    }
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    assert_eq!(own, kept, "the card reads:\n{own:#}");
    Ok(())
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

/// Each finding of a message is an event of its own, with its page, its fix
/// and its guide; one that has none links OneUptime Health's first page.
#[test]
fn a_message_is_an_event_for_each_finding_it_tells_of() -> TestResult {
    let now = at("2026-12-16T10:00:00Z")?;
    let to_fix = FindingAlertItem {
        finding_key: "clickhouse-disk-default".to_string(),
        title: "ClickHouse disk".to_string(),
        sentence: "The disk default is 93% full.".to_string(),
        opened_at: "2026-12-16T09:40:00.000Z".to_string(),
        since: "2026-12-16T09:30:00.000Z".to_string(),
        cleared_at: None,
        finding_id: "clickhouse-disk-default".to_string(),
        level: InstallationHealthLevel::Fix,
        fix: "Give the disk more space.".to_string(),
        admin_path: Some("/admin/health/clickhouse".to_string()),
        guide_path: Some("/docs/self-hosted/clickhouse-disk".to_string()),
        email: None,
    };
    let bare = FindingAlertItem {
        finding_key: "migration-failed".to_string(),
        finding_id: String::new(),
        level: InstallationHealthLevel::Warn,
        since: String::new(),
        fix: String::new(),
        admin_path: None,
        guide_path: None,
        ..to_fix.clone()
    };
    for (change, event) in [
        (FindingAlertChange::Opened, "opened"),
        (FindingAlertChange::StillOpen, "reminder"),
        (FindingAlertChange::Cleared, "cleared"),
    ] {
        let message = FindingAlertMessage {
            change,
            items: vec![to_fix.clone(), bare.clone()],
            channels: Vec::new(),
        };
        let events = from_finding_message(&message, "status.example.com", &links(), now);
        assert_eq!(
            events.iter().map(webhook_payload).collect::<Vec<_>>(),
            [
                json!({
                    "event": event,
                    "findingKey": "clickhouse-disk-default",
                    "level": "fix",
                    "title": "ClickHouse disk",
                    "words": "The disk default is 93% full.",
                    "fix": "Give the disk more space.",
                    "adminUrl": "https://status.example.com/admin/health/clickhouse",
                    "guideUrl": "https://status.example.com/docs/self-hosted/clickhouse-disk",
                    "server": "status.example.com",
                    "at": "2026-12-16T10:00:00.000Z",
                    "openedAt": "2026-12-16T09:30:00.000Z",
                }),
                json!({
                    "event": event,
                    "findingKey": "migration-failed",
                    "level": "warn",
                    "title": "ClickHouse disk",
                    "words": "The disk default is 93% full.",
                    "fix": "",
                    "adminUrl": "https://status.example.com/admin/health",
                    "guideUrl": null,
                    "server": "status.example.com",
                    "at": "2026-12-16T10:00:00.000Z",
                    "openedAt": "2026-12-16T09:40:00.000Z",
                }),
            ]
        );
        assert!(events
            .iter()
            .all(|one| is_opening(one) == (event != "cleared")));
        // As urgent as the finding is.
        let urgency: Vec<(Value, Value)> = events
            .iter()
            .map(|one| {
                let pagerduty = pagerduty_body(one, "routing-key", false);
                let opsgenie = opsgenie_create(one);
                (
                    pagerduty["payload"]["severity"].clone(),
                    opsgenie["priority"].clone(),
                )
            })
            .collect();
        assert_eq!(
            urgency,
            [
                (json!("critical"), json!("P1")),
                (json!("warning"), json!("P3"))
            ]
        );
    }
    Ok(())
}

/// What stopped, fails still and works again is one incident: opened,
/// reminded of and cleared under the same key.
#[test]
fn a_subject_s_message_is_one_event_under_the_same_key() -> TestResult {
    let now = at("2026-12-16T10:00:00Z")?;
    let since = Some("2026-12-15T10:00:00.000Z");
    for (is_working, is_reminder, since, event) in [
        (false, false, None, "opened"),
        (false, true, since, "reminder"),
        (true, false, None, "cleared"),
    ] {
        let message = SubjectEventMessage {
            subject: ServerAlertSubject::Email,
            is_working,
            is_reminder,
            since,
            title: "Email from status.example.com",
            body: "What happened to it.",
        };
        let told = from_subject_message(&message, "status.example.com", &links(), now);
        assert_eq!(
            webhook_payload(&told),
            json!({
                "event": event,
                "findingKey": "outage:email",
                "level": "fix",
                "title": "Email from status.example.com",
                "words": "What happened to it.",
                "fix": "",
                "adminUrl": "https://status.example.com/admin/health",
                "guideUrl": null,
                "server": "status.example.com",
                "at": "2026-12-16T10:00:00.000Z",
                "openedAt": since,
            })
        );
        assert_eq!(
            dedup_key(&told),
            "oneuptime:status.example.com:outage:email"
        );
    }
    Ok(())
}

#[test]
fn long_titles_are_cut_with_an_ellipsis() {
    // Opsgenie refuses a message over 130 characters.
    let long = DestinationEvent {
        title: "t".repeat(200),
        ..test_event("status.example.com", &links(), Utc::now())
    };
    let message = opsgenie_create(&long)["message"]
        .as_str()
        .map(|message| message.chars().count());
    assert_eq!(message, Some(130));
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
    assert_eq!(
        answer_message(br#"{"error":{"message":"","error":"Fallback"}}"#),
        "Fallback"
    );
    assert_eq!(answer_message(br#"{"data":{"x":1}}"#), "");
    assert_eq!(answer_message(br#"{"data":[1,2]}"#), "");
    assert_eq!(answer_message(br#"{"data":42}"#), "");
    assert_eq!(answer_message(b"no_service"), "no_service");
    assert_eq!(
        answer_message(b"  channel_is_archived \n"),
        "channel_is_archived"
    );
    assert_eq!(answer_message(b"<html>502 Bad Gateway</html>"), "");
    assert_eq!(answer_message(b"{\"broken"), "");
    assert_eq!(answer_message(b"[1, 2]"), "");
}

#[derive(Clone, Default)]
struct MockDestState {
    flaky_hits: Arc<AtomicUsize>,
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
            "/chat-err-plain",
            post(|| async { (StatusCode::NOT_FOUND, "no_service") }),
        )
        .route(
            "/chat-err-html",
            post(|| async { (StatusCode::BAD_GATEWAY, "<html>502 Bad Gateway</html>") }),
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

#[tokio::test]
async fn chats_pagerduty_and_opsgenie_are_told_and_what_is_open_is_resolved_again() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let deps = ExecutorDeps::new(pool.clone(), pg_service, cache);
    let (base, _) = start_mock_dest_server().await?;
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
    let mut slack_plain = slack_dest.clone();
    slack_plain.url = format!("{base}/chat-err-plain");
    let plain_taken = sender.send_chat(&slack_plain, "hi").await;
    assert!(!plain_taken.took);
    assert_eq!(plain_taken.said.as_deref(), Some("no_service"));
    let mut slack_html = slack_dest.clone();
    slack_html.url = format!("{base}/chat-err-html");
    let html_taken = sender.send_chat(&slack_html, "hi").await;
    assert!(!html_taken.took);
    assert_eq!(
        html_taken.said.as_deref(),
        Some("The receiver answered 502.")
    );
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

    // 4. TellDestinations: tell_findings, tell_subject, resolve_pending, state accessors.
    let mut tell = TellDestinations::new(
        vec![pd_us.clone(), slack_dest.clone()],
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
            email: None,
        }],
    };
    assert!(tell.tell_findings(&fmsg, "To fix: Disk full").await);
    assert!(tell.has_open());
    assert!(tell.has_state_changed());
    assert!(!tell.state().is_empty());
    assert!(tell.to_json().is_object());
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

    assert_eq!(encode_uri_component("a/b c"), "a%2Fb%20c");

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
