use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_security_connectors::{ConnectorTransport, HttpRequest, HttpResponse, TransportError};
use serde_json::{json, Map, Value};

use super::*;
use crate::llm_connections::{Settings, TestedProvider};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct FakePacing {
    now_ms: AtomicI64,
    slept_ms: Mutex<Vec<i64>>,
}

impl FakePacing {
    fn new(now: DateTime<Utc>) -> Self {
        Self {
            now_ms: AtomicI64::new(now.timestamp_millis()),
            slept_ms: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl Pacing for FakePacing {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }

    async fn sleep(&self, ms: i64) {
        self.now_ms.fetch_add(ms.max(0), Ordering::SeqCst);
        if let Ok(mut guard) = self.slept_ms.lock() {
            guard.push(ms);
        }
    }
}

#[derive(Debug)]
struct ScriptedTransport {
    responses: Mutex<VecDeque<Result<HttpResponse, TransportError>>>,
}

impl ScriptedTransport {
    fn from_json(items: Vec<(u16, Value)>) -> Self {
        let queue = items
            .into_iter()
            .map(|(status, body)| Ok(HttpResponse::new(status, body.to_string(), BTreeMap::new())))
            .collect();
        Self {
            responses: Mutex::new(queue),
        }
    }

    fn from_results(items: Vec<Result<HttpResponse, TransportError>>) -> Self {
        Self {
            responses: Mutex::new(items.into()),
        }
    }
}

#[async_trait]
impl ConnectorTransport for ScriptedTransport {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let mut guard = self
            .responses
            .lock()
            .map_err(|_| TransportError::new("lock poisoned"))?;
        guard
            .pop_front()
            .unwrap_or_else(|| Ok(HttpResponse::new(200, "{}".to_string(), BTreeMap::new())))
    }
}

fn cursor_settings(key: &str) -> Settings {
    let mut secrets = Map::new();
    secrets.insert("apiKey".to_string(), json!(key));
    Settings {
        provider: TestedProvider::Cursor,
        config: Map::new(),
        secrets,
    }
}

fn ts(s: &str) -> DateTime<Utc> {
    parse_time(s).unwrap_or_default()
}

#[test]
fn cursor_validation_explain_plan_and_add_events_cover_edge_branches() {
    assert!(validate_api_key("").is_err());
    assert!(validate_api_key("crsr_with space").is_err());
    assert!(validate_api_key("crsr_valid_key").is_ok());
    assert!(validate(&cursor_settings("crsr_valid")).is_ok());
    assert!(validate(&cursor_settings("   ")).is_err());

    // explain 401, 403, 429, and passthrough 500
    let mk_err = |status: u16, body: Option<&str>| LlmProviderError {
        message: "raw".to_string(),
        kind: FailureKind::Other,
        status_code: Some(status),
        response_body: body.map(ToString::to_string),
    };
    assert!(
        explain(mk_err(401, Some(r#"{"message":"bad key"}"#)), "members")
            .message
            .contains("bad key")
    );
    assert!(explain(mk_err(403, None), "usage")
        .message
        .contains("Teams or Enterprise"));
    assert!(explain(mk_err(429, None), "events")
        .message
        .contains("slow down"));
    assert_eq!(explain(mk_err(500, None), "events").message, "raw");

    // plan: incremental reread + settle yesterday after 06:00 + empty pending fallback
    let after_6am = ts("2026-10-19T08:30:00Z");
    let state = PullState {
        window_end: Some("2026-10-19T06:00:00.000Z".to_string()),
        ..PullState::default()
    };
    let p = plan(after_6am, &state, 30);
    assert!(p.settled_day.is_some());
    assert!(p.count_members);

    // Already caught up + already settled -> falls back to rereading last 3 hours
    let caught_up = PullState {
        window_end: Some("2026-10-19T08:00:00.000Z".to_string()),
        settled_day: Some("2026-10-18T00:00:00.000Z".to_string()),
        members_day: Some("2026-10-19".to_string()),
        ..PullState::default()
    };
    let p2 = plan(after_6am, &caught_up, 30);
    assert!(!p2.count_members);
    assert_eq!(p2.pending.len(), 1);

    // add_events + to_records: numeric & string timestamps, serviceAccountName vs Id, chargedCents vs totalCents, skipped
    let hour_ms = ts("2026-10-19T10:15:00Z").timestamp_millis();
    let range = (
        ts("2026-10-19T10:00:00Z").timestamp_millis(),
        ts("2026-10-19T11:00:00Z").timestamp_millis(),
    );
    let ev1 = json!({
        "timestamp": hour_ms,
        "model": "claude-4",
        "userEmail": "alice@example.com",
        "serviceAccountName": "ci-bot",
        "chargedCents": 15.5,
        "tokenUsage": {"inputTokens": 100, "outputTokens": 50, "cacheReadTokens": 10, "cacheWriteTokens": 5}
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let ev2 = json!({
        "timestamp": (hour_ms + 5000).to_string(),
        "model": "claude-4",
        "userEmail": "alice@example.com",
        "serviceAccountId": "sa-99",
        "tokenUsage": {"inputTokens": 20, "outputTokens": 10, "totalCents": 2.5}
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let ev_bad = json!({"timestamp": "not-a-num"})
        .as_object()
        .cloned()
        .unwrap_or_default();
    let ev_outside = json!({"timestamp": range.1 + 1000})
        .as_object()
        .cloned()
        .unwrap_or_default();

    let (recs, skipped) = to_records(&[ev1.clone(), ev1, ev2, ev_bad, ev_outside], Some(range));
    assert_eq!(skipped, 2);
    assert_eq!(recs.len(), 2);
}

#[tokio::test]
async fn cursor_client_read_events_count_people_fetch_and_test_connection_cover_all_paths(
) -> TestResult {
    let now = ts("2026-10-19T12:30:00Z");
    let pacing = FakePacing::new(now);

    // 1. Client retry on 429 & 500 + spacing wait + list_members + list_active_emails multi-page
    let t1 = ScriptedTransport::from_json(vec![
        (429, json!({"error": "rate_limit"})),
        (500, json!({"error": "internal"})),
        (
            200,
            json!({
                "teamMembers": [
                    {"email": "alice@acme.com", "isRemoved": false},
                    {"email": "gone@acme.com", "isRemoved": true}
                ]
            }),
        ),
        (
            200,
            json!({
                "data": [{"email": "ALICE@acme.com", "isActive": true}],
                "pagination": {"hasNextPage": true, "totalPages": 2}
            }),
        ),
        (
            200,
            json!({
                "data": [{"email": "bob@acme.com", "chatRequests": 3}],
                "pagination": {"hasNextPage": false, "totalPages": 2}
            }),
        ),
    ]);
    let mut client = CursorAdminClient::new(
        &t1,
        "crsr_secret_123",
        Some(Duration::from_secs(5)),
        &pacing,
        Some(pacing.now_ms() + 300_000),
    )?;
    assert!(format!("{client:?}").contains("CursorAdminClient"));
    assert_eq!(client.secret_values().len(), 2);
    let mut warnings = Vec::new();
    let people = count_people(&mut client, now, &mut warnings)
        .await?
        .ok_or("expected people")?;
    assert_eq!(people.members, 1);
    assert_eq!(people.active_members, Some(1));
    assert!(people.counted);
    assert!(client.was_rate_limited());
    assert!(client.request_count() >= 5);

    // 2. count_people error branches: auth error propagates, 500 members warns & returns None, active failure warns & returns counted=false
    let t_auth = ScriptedTransport::from_json(vec![(401, json!({"message": "bad key"}))]);
    let mut c_auth = CursorAdminClient::new(&t_auth, "crsr_x", None, &pacing, None)?;
    assert!(count_people(&mut c_auth, now, &mut Vec::new())
        .await
        .is_err());

    let t_500 = ScriptedTransport::from_json(vec![(500, json!({"message": "down"}))]);
    let mut c_500 = CursorAdminClient::new(&t_500, "crsr_x", None, &pacing, None)?;
    let mut w500 = Vec::new();
    assert!(count_people(&mut c_500, now, &mut w500).await?.is_none());
    assert!(!w500.is_empty());

    let t_active_err = ScriptedTransport::from_json(vec![
        (
            200,
            json!({"teamMembers": [{"email": "a@b.com", "isRemoved": false}]}),
        ),
        (500, json!({"message": "daily failed"})),
    ]);
    let mut c_ae = CursorAdminClient::new(&t_active_err, "crsr_x", None, &pacing, None)?;
    let mut wae = Vec::new();
    let p_ae = count_people(&mut c_ae, now, &mut wae)
        .await?
        .ok_or("expected partial people")?;
    assert!(!p_ae.counted);
    assert_eq!(p_ae.active_members, None);
    assert!(!wae.is_empty());

    // 3. read_events: busy piece shrink (>25 pages), >100 pages hour skipped, total changed mid-piece reread + 2nd change warning
    let win = UsageWindow {
        start_day: ts("2026-10-19T08:00:00Z"),
        end_day: ts("2026-10-19T12:00:00Z"),
    };
    let ev_10 = json!({
        "timestamp": ts("2026-10-19T10:30:00Z").timestamp_millis(),
        "model": "gpt-4o",
        "userEmail": "alice@acme.com",
        "chargedCents": 10,
        "tokenUsage": {"inputTokens": 50, "outputTokens": 20}
    });
    let t_events = ScriptedTransport::from_json(vec![
        // 4h piece reports 40 pages -> shrinks to 2h
        (
            200,
            json!({"totalUsageEventsCount": 40000, "pagination": {"numPages": 40}, "usageEvents": []}),
        ),
        // 2h piece reports 40 pages -> shrinks to 1h
        (
            200,
            json!({"totalUsageEventsCount": 40000, "pagination": {"numPages": 40}, "usageEvents": []}),
        ),
        // 1h piece (11:00..12:00) reports 150 pages (>100) -> hour skipped with warning!
        (
            200,
            json!({"totalUsageEventsCount": 150000, "pagination": {"numPages": 150}, "usageEvents": []}),
        ),
        // 1h piece (10:00..11:00) reports 2 pages: page 1 total=2, page 2 total=3 -> changed! retries once
        (
            200,
            json!({"totalUsageEventsCount": 2, "pagination": {"numPages": 2, "hasNextPage": true}, "usageEvents": [ev_10.clone()]}),
        ),
        (
            200,
            json!({"totalUsageEventsCount": 3, "pagination": {"numPages": 2, "hasNextPage": false}, "usageEvents": []}),
        ),
        // Retry succeeds cleanly with stable total=2 + 1 bad-timestamp event skipped
        (
            200,
            json!({"totalUsageEventsCount": 2, "pagination": {"numPages": 2, "hasNextPage": true}, "usageEvents": [ev_10.clone()]}),
        ),
        (
            200,
            json!({"totalUsageEventsCount": 2, "pagination": {"numPages": 2, "hasNextPage": false}, "usageEvents": [{"timestamp": "bad"}]}),
        ),
        // Next piece (08:00..10:00, doubled back to 2h) fails with 500 -> stops with partial warning (not error!)
        (500, json!({"message": "temp outage"})),
    ]);
    let mut c_ev = CursorAdminClient::new(&t_events, "crsr_ev", None, &pacing, None)?;
    let ev_read = read_events(&mut c_ev, win, 50, pacing.now_ms() + 600_000, &pacing).await?;
    assert!(!ev_read.complete);
    assert_eq!(ev_read.records.len(), 1);
    assert!(ev_read.warnings.iter().any(|w| w.contains("left out")));
    assert!(ev_read.warnings.iter().any(|w| w.contains("stopped at")));

    // 4. fetch_usage full success end-to-end
    let t_fetch = ScriptedTransport::from_json(vec![
        (
            200,
            json!({"teamMembers": [{"email": "a@acme.com", "isRemoved": false}]}),
        ),
        (
            200,
            json!({"data": [{"email": "a@acme.com", "isActive": true}], "pagination": {"hasNextPage": false}}),
        ),
        (
            200,
            json!({
                "totalUsageEventsCount": 1,
                "pagination": {"numPages": 1, "hasNextPage": false},
                "usageEvents": [{
                    "timestamp": ts("2026-10-19T11:15:00Z").timestamp_millis(),
                    "model": "claude-sonnet",
                    "userEmail": "a@acme.com",
                    "chargedCents": 25,
                    "tokenUsage": {"inputTokens": 100, "outputTokens": 40}
                }]
            }),
        ),
    ]);
    let existing_state = PullState {
        window_end: Some("2026-10-19T11:00:00.000Z".to_string()),
        settled_day: Some("2026-10-18T00:00:00.000Z".to_string()),
        ..PullState::default()
    };
    let fetched = fetch_usage(
        &t_fetch,
        &cursor_settings("crsr_ok"),
        &existing_state,
        now,
        &pacing,
        None,
    )
    .await?;
    assert!(fetched.complete);
    assert_eq!(fetched.members, Some(1));
    assert_eq!(fetched.active_members, Some(1));
    assert_eq!(fetched.records.len(), 1);

    // 5. test_connection: invalid key, <=5 pages multi-page, >5 pages busy team (Pass & Warn), provider error
    let bad_test = test_connection(&cursor_settings(""), &t_fetch, now, None, &pacing).await;
    assert_eq!(bad_test.status, TestStatus::Fail);

    let t_small = ScriptedTransport::from_json(vec![
        (
            200,
            json!({"teamMembers": [{"email": "a@acme.com", "isRemoved": false}]}),
        ),
        (
            200,
            json!({
                "totalUsageEventsCount": 2,
                "pagination": {"numPages": 2, "hasNextPage": true},
                "usageEvents": [ev_10.clone()]
            }),
        ),
        (
            200,
            json!({
                "totalUsageEventsCount": 2,
                "pagination": {"numPages": 2, "hasNextPage": false},
                "usageEvents": [ev_10]
            }),
        ),
    ]);
    let small_res =
        test_connection(&cursor_settings("crsr_ok"), &t_small, now, None, &pacing).await;
    assert_eq!(small_res.status, TestStatus::Pass);
    assert_eq!(small_res.counts.and_then(|c| c.members), Some(1));

    let t_busy = ScriptedTransport::from_json(vec![
        (200, json!({"teamMembers": []})),
        (
            200,
            json!({"totalUsageEventsCount": 9000, "pagination": {"numPages": 9}, "usageEvents": []}),
        ),
    ]);
    let busy_res = test_connection(&cursor_settings("crsr_ok"), &t_busy, now, None, &pacing).await;
    assert_eq!(busy_res.status, TestStatus::Pass);
    assert!(busy_res.message.contains("9000 requests"));

    let t_err = ScriptedTransport::from_results(vec![Err(TransportError::new("network timeout"))]);
    let err_res = test_connection(&cursor_settings("crsr_ok"), &t_err, now, None, &pacing).await;
    assert_eq!(err_res.status, TestStatus::Fail);

    Ok(())
}
