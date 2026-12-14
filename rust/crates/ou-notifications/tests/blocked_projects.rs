//! Nothing is sent for a project a master admin blocked, as Node's
//! `BlockedProjectNotifications` refuses it: pinned to what Node's own `getRefusal`
//! answers over local fakes (`fixtures/node_blocked_projects.json`), and each server's
//! answer kept as Node's `InMemoryTTLCache` keeps it.

mod logs_support;

use async_trait::async_trait;
use logs_support::Logs;
use ou_db_pg::DbError;
use ou_notifications::blocked_projects::{
    not_sent_reason, refusal, BlockedProjectCache, BLOCKED_PROJECT_CACHE_MAX_ENTRIES,
    BLOCKED_PROJECT_CACHE_TTL, PROJECT_BLOCKED_MESSAGE,
};
use ou_notifications::notification_records::NotificationRecords;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &str = include_str!("fixtures/node_blocked_projects.json");

/// Whether a project is blocked, answered as told, and the timeline entries written.
#[derive(Debug, Default)]
struct FakeRecords {
    lookup: Mutex<String>,
    lookups: AtomicUsize,
    marked: Mutex<Vec<Value>>,
    fail_mark: bool,
}

#[async_trait]
impl NotificationRecords for FakeRecords {
    async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, DbError> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        match self.lookup.lock().as_str() {
            "fails" => Err(DbError::Database(
                "The project could not be read.".to_string(),
            )),
            lookup => Ok(lookup == "blocked"),
        }
    }

    async fn record_send_result(
        &self,
        user_on_call_log_timeline_id: &str,
        is_sent: bool,
        status_message: &str,
    ) -> Result<bool, DbError> {
        if self.fail_mark {
            return Err(DbError::Database(
                "The timeline could not be written.".to_string(),
            ));
        }
        // Node's `markNotSent` writes it as not sent, with the reason.
        self.marked.lock().push(json!({
            "userOnCallLogTimelineId": user_on_call_log_timeline_id,
            "reason": status_message,
            "isSent": is_sent,
        }));
        Ok(true)
    }
}

#[test]
fn a_refusal_is_worded_as_nodes_on_every_channel() -> TestResult {
    let node: Value = serde_json::from_str(NODE)?;
    assert_eq!(node["projectBlocked"], PROJECT_BLOCKED_MESSAGE);
    assert_eq!(
        node["cacheTtlInMs"].as_u64(),
        u64::try_from(BLOCKED_PROJECT_CACHE_TTL.as_millis()).ok()
    );
    let reasons = node["reasons"].as_array().ok_or("reasons")?;
    assert_eq!(reasons.len(), 7);
    for case in reasons {
        let channel = case["channel"].as_str().ok_or("channel")?;
        assert_eq!(not_sent_reason(channel), case["reason"], "{channel}");
    }
    Ok(())
}

#[tokio::test]
async fn a_blocked_project_is_refused_and_its_page_told_as_node_refuses_it() -> TestResult {
    let node: Value = serde_json::from_str(NODE)?;
    let cases = node["refusals"].as_array().ok_or("refusals")?;
    assert_eq!(cases.len(), 12);
    for case in cases {
        let records = FakeRecords::default();
        case["lookup"]
            .as_str()
            .ok_or("lookup")?
            .clone_into(&mut records.lookup.lock());
        let refused = refusal(
            &BlockedProjectCache::default(),
            &records,
            "Email",
            case["projectId"].as_str(),
            case["userOnCallLogTimelineId"].as_str(),
        )
        .await;
        // Node answers 403 with the reason; Rust hands the reason back.
        let node_refusal = match &case["refusal"] {
            Value::Null => None,
            answer => {
                assert_eq!(answer["statusCode"], 403, "{case}");
                answer["data"]["message"].as_str()
            }
        };
        assert_eq!(refused.as_deref(), node_refusal, "{case}");
        assert_eq!(
            Some(records.lookups.load(Ordering::SeqCst) as u64),
            case["lookups"].as_u64(),
            "{case}"
        );
        let node_marked: Vec<Value> = case["marked"]
            .as_array()
            .ok_or("marked")?
            .iter()
            .map(|mark| {
                let mut mark = mark.clone();
                mark["isSent"] = json!(false);
                mark
            })
            .collect();
        assert_eq!(*records.marked.lock(), node_marked, "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn a_lookup_that_fails_sends_as_usual_and_a_timeline_that_fails_still_refuses() -> TestResult
{
    let logs = Logs::capture();
    let cache = BlockedProjectCache::default();
    let project = "11111111-1111-4111-8111-111111111111";
    let records = FakeRecords {
        lookup: Mutex::new("fails".to_string()),
        ..FakeRecords::default()
    };
    // Not kept: the next message asks again.
    for _ in 0..2 {
        assert_eq!(
            refusal(&cache, &records, "SMS", Some(project), None).await,
            None
        );
    }
    assert_eq!(records.lookups.load(Ordering::SeqCst), 2);
    let said = format!(
        "ERROR Could not tell whether project {project} is blocked; its notifications are sent as usual."
    );
    let lines = logs.lines();
    assert_eq!(lines.iter().filter(|line| **line == said).count(), 2);
    assert!(lines.contains(&"ERROR The project could not be read.".to_string()));

    let records = FakeRecords {
        lookup: Mutex::new("blocked".to_string()),
        fail_mark: true,
        ..FakeRecords::default()
    };
    let timeline = "33333333-3333-4333-8333-333333333333";
    let reason = not_sent_reason("Call");
    assert_eq!(
        refusal(
            &BlockedProjectCache::default(),
            &records,
            "Call",
            Some(project),
            Some(timeline)
        )
        .await,
        Some(reason.clone())
    );
    let lines = logs.lines();
    assert!(lines.contains(&format!(
        "ERROR On-call timeline {timeline}: could not record that a notification was not sent ({reason}): The timeline could not be written."
    )));
    assert!(lines
        .iter()
        .any(|line| line.starts_with(&format!("DEBUG {reason}"))));
    Ok(())
}

#[tokio::test]
async fn an_answer_is_kept_a_minute_by_the_projects_id_in_any_case() -> TestResult {
    let cache = BlockedProjectCache::default();
    let records = FakeRecords {
        lookup: Mutex::new("not blocked".to_string()),
        ..FakeRecords::default()
    };
    let project = "aaaaaaaa-1111-4111-8111-111111111111";
    assert_eq!(
        refusal(&cache, &records, "Email", Some(project), None).await,
        None
    );
    // Blocked meanwhile: this server's answer holds for its minute, as Node's does.
    "blocked".clone_into(&mut records.lookup.lock());
    let upper = project.to_uppercase();
    assert_eq!(
        refusal(&cache, &records, "Email", Some(&upper), None).await,
        None
    );
    assert_eq!(records.lookups.load(Ordering::SeqCst), 1);

    let start = Instant::now();
    cache.set(project, true, start);
    assert_eq!(
        cache.get(&upper, start + BLOCKED_PROJECT_CACHE_TTL),
        Some(true)
    );
    assert_eq!(
        cache.get(
            project,
            start + BLOCKED_PROJECT_CACHE_TTL + Duration::from_nanos(1)
        ),
        None
    );
    // Run out, it is gone, and read again.
    assert_eq!(cache.get(project, start), None);
    Ok(())
}

#[test]
fn a_full_cache_drops_what_ran_out_then_the_oldest() {
    let cache = BlockedProjectCache::default();
    let start = Instant::now();
    let at = |index: usize| start + Duration::from_micros(index as u64);
    for index in 0..BLOCKED_PROJECT_CACHE_MAX_ENTRIES {
        cache.set(&format!("project-{index}"), false, at(index));
    }
    // Kept again, a project already there takes no one's place.
    cache.set("project-5", true, at(5));
    assert_eq!(cache.get("project-0", at(0)), Some(false));
    // A new one takes the oldest's.
    let late = at(BLOCKED_PROJECT_CACHE_MAX_ENTRIES);
    cache.set("newcomer", true, late);
    assert_eq!(cache.get("project-0", late), None);
    assert_eq!(cache.get("project-1", late), Some(false));
    assert_eq!(cache.get("project-5", late), Some(true));
    assert_eq!(cache.get("newcomer", late), Some(true));

    // When some have run out, they go and no one else does.
    let cache = BlockedProjectCache::default();
    for index in 0..BLOCKED_PROJECT_CACHE_MAX_ENTRIES - 1 {
        cache.set(&format!("project-{index}"), false, start);
    }
    let later = start + BLOCKED_PROJECT_CACHE_TTL;
    cache.set("recent", true, later);
    let after = later + Duration::from_secs(1);
    cache.set("newcomer", false, after);
    assert_eq!(cache.get("recent", after), Some(true));
    assert_eq!(cache.get("newcomer", after), Some(false));
    assert_eq!(cache.get("project-0", start), None);
}
