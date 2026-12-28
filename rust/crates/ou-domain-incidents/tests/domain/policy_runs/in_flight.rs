//! What the run jobs keep in Valkey, under Node's keys and in Node's JSON
//! (`OnCallPageAgainClaimsInFlight`, `OnCallLevelsInFlight`, `OnCallRunStartedFeedPending`).

use super::RecordingCache;
use crate::common::TestResult;
use chrono::{TimeZone, Utc};
use ou_domain_incidents::policy_runs::in_flight::{
    cache_key, forget_page_again_claim, keep_level_in_flight, keep_page_again_claim,
    level_in_flight, pages_again_in_flight, remember_started_feed, LevelInFlight, PageAgainClaim,
    PageAgainInFlight, PageStart, ScheduledSend, StartedFeedKind, StartedFeedPending, KEPT_FOR,
};
use serde_json::{json, Value};
use std::time::Duration;

const RUN: &str = "7a110001-0000-4000-8000-000000000001";
const CLAIMS_KEY: &str = "on-call-pages-again-in-flight-claims";

/// A moment in milliseconds since the epoch, and the same moment as a time.
const CLAIMED_MS: i64 = 1_765_000_000_000;

fn at_ms(ms: i64) -> Result<chrono::DateTime<Utc>, String> {
    Utc.timestamp_millis_opt(ms)
        .single()
        .ok_or_else(|| format!("no moment {ms}"))
}

/// A claim as Node keeps it.
fn kept_claim() -> Value {
    json!({
        "claimedAt": CLAIMED_MS,
        "clockStartedAt": CLAIMED_MS - 600_000,
        "pageAgainNumber": 2,
        "startAtRuleId": "7a110002-0000-4000-8000-000000000002",
        "acknowledgedByUserId": "7a110003-0000-4000-8000-000000000003",
        "minutes": 30,
        "dueAt": CLAIMED_MS - 1_000,
        "pageAgainRunId": null,
    })
}

/// A JSON object naming `entries` in this order (serde_json's own maps sort their keys).
fn object_text(entries: &[(&str, Value)]) -> String {
    let named = entries
        .iter()
        .map(|(key, value)| format!("{}:{value}", Value::from(*key)))
        .collect::<Vec<_>>();
    format!("{{{}}}", named.join(","))
}

#[test]
fn each_is_kept_under_its_namespace_and_key_as_node_keeps_it() {
    assert_eq!(
        cache_key("on-call-levels-in-flight", RUN),
        format!("on-call-levels-in-flight-{RUN}")
    );
    assert_eq!(KEPT_FOR, Duration::from_secs(6 * 60 * 60));
}

#[tokio::test]
async fn the_pages_again_in_flight_are_read_by_the_run_whose_clock_each_stopped() -> TestResult {
    let mut fractional = kept_claim();
    fractional["claimedAt"] = json!(CLAIMED_MS as f64 + 0.75);
    fractional["startAtRuleId"] = json!("");
    fractional["pageAgainRunId"] = json!(RUN);
    // In the order the JSON names them, as `JSON.parse` keeps them: a run named twice keeps its
    // first place and its last claim.
    let kept = object_text(&[
        ("7a11000b-0000-4000-8000-00000000000b", json!(1)),
        ("7a11000a-0000-4000-8000-00000000000a", kept_claim()),
        // Not claims: a moment missing, a moment of zero, a number that is text, not an object.
        (
            "7a11000c-0000-4000-8000-00000000000c",
            json!({"clockStartedAt": 1, "dueAt": 1, "pageAgainNumber": 1, "minutes": 1}),
        ),
        (
            "7a11000d-0000-4000-8000-00000000000d",
            json!({"claimedAt": 0, "clockStartedAt": 1, "dueAt": 1, "pageAgainNumber": 1, "minutes": 1}),
        ),
        (
            "7a11000e-0000-4000-8000-00000000000e",
            json!({"claimedAt": 1, "clockStartedAt": 1, "dueAt": 1, "pageAgainNumber": "1", "minutes": 1}),
        ),
        (
            "7a11000f-0000-4000-8000-00000000000f",
            json!([kept_claim()]),
        ),
        ("7a11000b-0000-4000-8000-00000000000b", fractional),
    ]);
    let cache = RecordingCache::holding(CLAIMS_KEY, &kept);
    let claims = pages_again_in_flight(&cache).await;
    let expected = PageAgainClaim {
        claimed_at: at_ms(CLAIMED_MS)?,
        clock_started_at: at_ms(CLAIMED_MS - 600_000)?,
        page_again_number: 2.0,
        start_at_rule_id: Some("7a110002-0000-4000-8000-000000000002".into()),
        acknowledged_by_user_id: Some("7a110003-0000-4000-8000-000000000003".into()),
        minutes: 30.0,
        due_at: at_ms(CLAIMED_MS - 1_000)?,
        page_again_run_id: None,
    };
    // A moment of a fraction of a millisecond is the millisecond it is in, as `new Date` reads it.
    let second = PageAgainClaim {
        start_at_rule_id: None,
        page_again_run_id: Some(RUN.into()),
        ..expected.clone()
    };
    assert_eq!(
        claims,
        vec![
            ("7a11000b-0000-4000-8000-00000000000b".to_string(), second),
            ("7a11000a-0000-4000-8000-00000000000a".to_string(), expected),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn no_page_again_is_in_flight_when_valkey_holds_none_or_cannot_be_read() {
    for kept in ["", "not json", "[1, 2]", "null", "{\"run\": 1}"] {
        let cache = RecordingCache::holding(CLAIMS_KEY, kept);
        assert!(pages_again_in_flight(&cache).await.is_empty(), "{kept}");
    }
    assert!(pages_again_in_flight(&RecordingCache::default())
        .await
        .is_empty());
    let down = RecordingCache::holding(CLAIMS_KEY, &json!({RUN: kept_claim()}).to_string());
    down.fail_reads();
    assert!(pages_again_in_flight(&down).await.is_empty());
}

/// The pages again in flight are kept together: while they cannot be read, another one is not
/// written over them.
#[tokio::test]
async fn no_page_again_is_lost_while_valkey_cannot_be_read() {
    let kept = json!({ RUN: kept_claim() }).to_string();
    let cache = RecordingCache::holding(CLAIMS_KEY, &kept);
    let claims = pages_again_in_flight(&cache).await;
    assert_eq!(claims.len(), 1);
    cache.fail_reads();
    for (_, claim) in claims {
        keep_page_again_claim(&cache, "7a11000a-0000-4000-8000-00000000000a", &claim).await;
    }
    forget_page_again_claim(&cache, RUN).await;
    assert_eq!(cache.kept(CLAIMS_KEY).map(|(value, _)| value), Some(kept));
}

/// A level with every part a level may have.
fn full_level() -> Result<LevelInFlight, String> {
    Ok(LevelInFlight {
        rule_id: "7a110002-0000-4000-8000-000000000002".into(),
        started_at: at_ms(CLAIMED_MS)?,
        heartbeat_at: at_ms(CLAIMED_MS + 5_000)?,
        stopped: true,
        first_user_ids: vec!["7a110003-0000-4000-8000-000000000003".into()],
        scheduled_send: Some(ScheduledSend {
            due_at: at_ms(CLAIMED_MS - 60_000)?,
            schedule: "escalation".into(),
        }),
        page_start: Some(PageStart {
            started_at: at_ms(CLAIMED_MS - 1_000)?,
            start: "page_started".into(),
        }),
        page_again: Some(PageAgainInFlight {
            start_at_rule_id: Some("7a110002-0000-4000-8000-000000000002".into()),
            acknowledged_by_user_id: None,
            minutes: 30.0,
        }),
    })
}

#[test]
fn a_level_is_kept_in_nodes_json_and_read_back_whole() -> TestResult {
    let level = full_level()?;
    let kept: Value = serde_json::from_str(&level.to_cache_value())?;
    assert_eq!(
        kept,
        json!({
            "ruleId": "7a110002-0000-4000-8000-000000000002",
            "startedAt": CLAIMED_MS,
            "heartbeatAt": CLAIMED_MS + 5_000,
            "stopped": true,
            "firstUserIds": ["7a110003-0000-4000-8000-000000000003"],
            "scheduledSend": {"dueAt": CLAIMED_MS - 60_000, "schedule": "escalation"},
            "pageStart": {"startedAt": CLAIMED_MS - 1_000, "start": "page_started"},
            "pageAgain": {
                "startAtRuleId": "7a110002-0000-4000-8000-000000000002",
                "acknowledgedByUserId": null,
                "minutes": 30,
            },
        })
    );
    assert_eq!(
        LevelInFlight::from_cache_value(&level.to_cache_value()),
        Some(level)
    );
    // A bare level keeps only what it has.
    let bare = LevelInFlight {
        stopped: false,
        first_user_ids: Vec::new(),
        scheduled_send: None,
        page_start: None,
        page_again: None,
        ..full_level()?
    };
    let kept: Value = serde_json::from_str(&bare.to_cache_value())?;
    assert_eq!(
        kept,
        json!({
            "ruleId": "7a110002-0000-4000-8000-000000000002",
            "startedAt": CLAIMED_MS,
            "heartbeatAt": CLAIMED_MS + 5_000,
            "stopped": false,
        })
    );
    Ok(())
}

#[test]
fn what_is_not_a_level_reads_as_none_and_a_part_that_is_not_one_as_missing() -> TestResult {
    let level = |value: Value| LevelInFlight::from_cache_value(&value.to_string());
    let moments = json!({"startedAt": CLAIMED_MS, "heartbeatAt": CLAIMED_MS});
    let with = |extra: Value| {
        let mut value = moments.clone();
        if let (Some(into), Some(from)) = (value.as_object_mut(), extra.as_object()) {
            into.extend(from.clone());
        }
        value
    };
    assert_eq!(LevelInFlight::from_cache_value("not json"), None);
    // A rule that is not text, a moment that is not one, and a level that names no rule
    // and is no page again's start.
    assert_eq!(level(with(json!({"ruleId": 7}))), None);
    assert_eq!(
        level(json!({"ruleId": "r", "startedAt": -1, "heartbeatAt": CLAIMED_MS})),
        None
    );
    assert_eq!(
        level(json!({"ruleId": "r", "startedAt": CLAIMED_MS, "heartbeatAt": "now"})),
        None
    );
    assert_eq!(level(with(json!({"ruleId": ""}))), None);
    assert_eq!(
        level(with(json!({"ruleId": "", "pageAgain": {"minutes": "30"}}))),
        None
    );
    // A page again's start names no rule.
    let start = level(with(json!({"ruleId": "", "pageAgain": {"minutes": 30, "startAtRuleId": "", "acknowledgedByUserId": "ada"}})))
        .ok_or("a page again's start")?;
    assert_eq!(
        start.page_again,
        Some(PageAgainInFlight {
            start_at_rule_id: None,
            acknowledged_by_user_id: Some("ada".into()),
            minutes: 30.0,
        })
    );
    // Parts that are not what they say are left out; the level is still read.
    let read = level(with(json!({
        "ruleId": "r",
        "stopped": "yes",
        "firstUserIds": ["ada", "", 7, "bo"],
        "scheduledSend": {"dueAt": CLAIMED_MS, "schedule": "sometime"},
        "pageStart": {"startedAt": CLAIMED_MS, "start": "whenever"},
        "pageAgain": {"minutes": "30"},
    })))
    .ok_or("a level")?;
    assert!(!read.stopped);
    assert_eq!(read.first_user_ids, ["ada", "bo"]);
    assert_eq!(read.scheduled_send, None);
    assert_eq!(read.page_start, None);
    assert_eq!(read.page_again, None);
    let late = level(with(json!({
        "ruleId": "r",
        "scheduledSend": {"dueAt": 0, "schedule": "repeat"},
        "pageStart": {"startedAt": 0, "start": "record_created"},
    })))
    .ok_or("a level")?;
    assert_eq!(late.scheduled_send, None);
    assert_eq!(late.page_start, None);
    Ok(())
}

#[tokio::test]
async fn a_level_is_kept_for_its_run_and_read_back() -> TestResult {
    let cache = RecordingCache::default();
    assert_eq!(level_in_flight(&cache, RUN).await, None);
    let level = full_level()?;
    keep_level_in_flight(&cache, RUN, &level).await;
    let (_, kept_for) = cache
        .kept(&format!("on-call-levels-in-flight-{RUN}"))
        .ok_or("kept")?;
    assert_eq!(kept_for, KEPT_FOR);
    assert_eq!(level_in_flight(&cache, RUN).await, Some(level.clone()));

    // A Valkey that cannot be written keeps nothing; one that cannot be read reads none.
    let down = RecordingCache::default();
    down.fail_writes();
    keep_level_in_flight(&down, RUN, &level).await;
    assert!(down.keys().is_empty());
    cache.fail_reads();
    assert_eq!(level_in_flight(&cache, RUN).await, None);
    Ok(())
}

#[tokio::test]
async fn a_run_s_started_feed_entry_is_marked_pending_in_nodes_json() -> TestResult {
    let cache = RecordingCache::default();
    let key = format!("on-call-run-started-feed-pending-{RUN}");
    remember_started_feed(
        &cache,
        RUN,
        &StartedFeedPending {
            kind: StartedFeedKind::Started,
            failed_tries: 0,
            since: Some(at_ms(CLAIMED_MS)?),
            started_early_reason: Some("   ".into()),
        },
    )
    .await;
    let (value, kept_for) = cache.kept(&key).ok_or("kept")?;
    assert_eq!(kept_for, KEPT_FOR);
    assert_eq!(
        serde_json::from_str::<Value>(&value)?,
        json!({"kind": "Started", "failedTries": 0, "since": CLAIMED_MS})
    );
    remember_started_feed(
        &cache,
        RUN,
        &StartedFeedPending {
            kind: StartedFeedKind::Waiting,
            failed_tries: 3,
            since: None,
            // Trimmed as JavaScript trims: a byte order mark and a no-break space too.
            started_early_reason: Some("\u{feff} its incident was resolved\u{a0}".into()),
        },
    )
    .await;
    let (value, _) = cache.kept(&key).ok_or("kept")?;
    assert_eq!(
        serde_json::from_str::<Value>(&value)?,
        json!({"kind": "Waiting", "failedTries": 3, "startedEarlyReason": "its incident was resolved"})
    );
    let down = RecordingCache::default();
    down.fail_writes();
    remember_started_feed(
        &down,
        RUN,
        &StartedFeedPending {
            kind: StartedFeedKind::Started,
            failed_tries: 0,
            since: None,
            started_early_reason: None,
        },
    )
    .await;
    assert!(down.keys().is_empty());
    Ok(())
}
