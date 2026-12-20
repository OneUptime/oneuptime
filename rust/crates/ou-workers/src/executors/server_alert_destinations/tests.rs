use super::delivery::*;
use super::events::*;
use super::*;
use crate::executors::finding_alerts::ServerAlertSubject;
use chrono::{DateTime, Utc};
use ou_admin::health_history::iso;
use ou_admin::status_health::InstallationHealthLevel;
use serde_json::{json, Value};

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
    assert_eq!(answer_message(b"no_service"), "");
}
