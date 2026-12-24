//! Which stretch of a cloud's activity log each read looks at, per place (Node's
//! `CloudChangeWindow.ts`).
//!
//! A place is an account and a Region ("123456789012|eu-west-1"), or an account alone where the
//! log is not split by Region. The activity logs deliver late - CloudTrail up to about fifteen
//! minutes after the event, the Azure Activity Log and Google Cloud's audit log within a few - so
//! a read starts [`CLOUD_CHANGE_OVERLAP_MINUTES`] before where the last one stopped, and the
//! changes it saw then (`recentChanges`: each id with its time) keep what it reads again from
//! being written twice.
//!
//! - A place never read starts [`CLOUD_CHANGE_FIRST_LOOK_BACK_HOURS`] back.
//! - After a long pause a read goes back [`CLOUD_CHANGE_MAX_LOOK_BACK_HOURS`] at most.
//!
//! A place too busy to read to its end in one read moves on all the same: a log listed newest
//! first has its newest changes read, and the next read starts from now; a log listed oldest
//! first resumes exactly at the newest change read (`changeResume`).

use super::changes::CloudChange;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

/// `CLOUD_CHANGE_FIRST_LOOK_BACK_MS`.
pub const CLOUD_CHANGE_FIRST_LOOK_BACK_HOURS: i64 = 2;
/// `CLOUD_CHANGE_OVERLAP_MS`.
pub const CLOUD_CHANGE_OVERLAP_MINUTES: i64 = 20;
/// `CLOUD_CHANGE_MAX_LOOK_BACK_MS`.
pub const CLOUD_CHANGE_MAX_LOOK_BACK_HOURS: i64 = 24;
/// Changes remembered per place at most; the oldest go first (`CLOUD_CHANGE_RECENT_IDS_MAX`).
pub const CLOUD_CHANGE_RECENT_IDS_MAX: usize = 500;

/// What an investigation reads of a connection's accounts before it starts: the time it looks at,
/// of the accounts its resources are in. It moves no cursor ([`super::look_back`]).
#[derive(Debug, Clone)]
pub(super) struct LookBack {
    /// Read from here, and not from the cursors.
    pub(super) since: DateTime<Utc>,
    /// Read to here.
    pub(super) until: DateTime<Utc>,
    /// The accounts to read.
    pub(super) places: Vec<LookBackPlace>,
}

/// An account that a look back reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LookBackPlace {
    /// The AWS account, the Azure subscription or the Google Cloud project.
    pub(super) account_id: String,
    /// The Regions its resources are in; without one, every Region the account is read in.
    pub(super) regions: Vec<String>,
}

impl LookBack {
    /// The place of an account; none when it is not to be read.
    pub(super) fn place(&self, account_id: &str) -> Option<&LookBackPlace> {
        let mut places = self.places.iter();
        places.find(|place| place.account_id.eq_ignore_ascii_case(account_id))
    }
}

/// The order a log lists its changes in (`CloudChangeLogOrder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogOrder {
    /// CloudTrail, the Azure Activity Log.
    NewestFirst,
    /// Google Cloud's audit log.
    OldestFirst,
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse(text: Option<&str>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text?)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

fn place_time(state: &Map<String, Value>, key: &str, place: &str) -> Option<DateTime<Utc>> {
    parse(
        state
            .get(key)
            .and_then(|map| map.get(place))
            .and_then(Value::as_str),
    )
}

/// `getChangePlace`.
pub fn change_place(account_id: &str, region: &str) -> String {
    if region.is_empty() {
        account_id.to_string()
    } else {
        format!("{account_id}|{region}")
    }
}

/// Where a place's read starts (`getChangeWindowStart`).
pub fn window_start(
    state: &Map<String, Value>,
    place: &str,
    now: DateTime<Utc>,
    since: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    if let Some(since) = since {
        return since;
    }
    let oldest = now - Duration::hours(CLOUD_CHANGE_MAX_LOOK_BACK_HOURS);
    // A busy log read oldest first carries on exactly where it stopped.
    if let Some(resume) = place_time(state, "changeResume", place) {
        return resume.max(oldest);
    }
    match place_time(state, "changeCursors", place) {
        None => now - Duration::hours(CLOUD_CHANGE_FIRST_LOOK_BACK_HOURS),
        Some(cursor) => (cursor - Duration::minutes(CLOUD_CHANGE_OVERLAP_MINUTES)).max(oldest),
    }
}

/// Sets `place` to `value` in the object `state[key]`, made when it is not one.
fn set_in(state: &mut Map<String, Value>, key: &str, place: &str, value: Value) {
    let entry = state.entry(key.to_string()).or_insert_with(|| json!({}));
    if !entry.is_object() {
        *entry = json!({});
    }
    if let Some(map) = entry.as_object_mut() {
        map.insert(place.to_string(), value);
    }
}

/// The changes of a place not seen before, in time order; and the place's cursor and seen
/// changes moved on, unless this is an investigation's look back (`keepNewChanges`).
pub fn keep_new_changes(
    state: &mut Map<String, Value>,
    place: &str,
    changes: Vec<CloudChange>,
    now: DateTime<Utc>,
    complete: bool,
    is_look_back: bool,
    order: LogOrder,
) -> Vec<CloudChange> {
    let mut seen: Vec<(String, i64)> = state
        .get("recentChanges")
        .and_then(|recent| recent.get(place))
        .and_then(Value::as_object)
        .map(|seen| {
            seen.iter()
                .filter_map(|(id, at)| Some((id.clone(), at.as_i64()?)))
                .collect()
        })
        .unwrap_or_default();
    let mut sorted = changes;
    sorted.sort_by_key(|change| change.time);
    // The newest the log gave, seen before or not: where a listing cut short resumes.
    let newest = sorted.last().map(|change| change.time);
    let mut fresh: Vec<CloudChange> = Vec::new();
    for change in sorted {
        if change.event_id.is_empty() || seen.iter().any(|(id, _)| *id == change.event_id) {
            continue;
        }
        seen.push((change.event_id.clone(), change.time.timestamp_millis()));
        fresh.push(change);
    }
    if is_look_back {
        return fresh;
    }
    if complete || order != LogOrder::OldestFirst {
        set_in(state, "changeCursors", place, Value::from(iso(now)));
        if let Some(Value::Object(resume)) = state.get_mut("changeResume") {
            resume.remove(place);
        }
    } else if let Some(newest) = newest {
        set_in(state, "changeResume", place, Value::from(iso(newest)));
    }
    if state
        .get("changeResume")
        .and_then(Value::as_object)
        .is_some_and(Map::is_empty)
    {
        state.remove("changeResume");
    }
    let keep_from = window_start(state, place, now, None).timestamp_millis();
    let mut kept: Vec<(String, i64)> = seen
        .into_iter()
        .filter(|(_, at)| *at >= keep_from)
        .collect();
    kept.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    kept.truncate(CLOUD_CHANGE_RECENT_IDS_MAX);
    if kept.is_empty() {
        if let Some(Value::Object(recent)) = state.get_mut("recentChanges") {
            recent.remove(place);
        } else {
            state.insert("recentChanges".to_string(), json!({}));
        }
    } else {
        set_in(
            state,
            "recentChanges",
            place,
            Value::Object(
                kept.into_iter()
                    .map(|(id, at)| (id, Value::from(at)))
                    .collect(),
            ),
        );
    }
    fresh
}

/// The places no read has reached for longer than a read ever looks back, forgotten
/// (`forgetStalePlaces`), and a health pause that is over.
pub fn forget_stale_places(state: &mut Map<String, Value>, now: DateTime<Utc>) {
    let oldest = now - Duration::hours(CLOUD_CHANGE_MAX_LOOK_BACK_HOURS);
    let keep_recent = |times: &Value| -> Map<String, Value> {
        times
            .as_object()
            .map(|times| {
                times
                    .iter()
                    .filter(|(_, time)| parse(time.as_str()).is_some_and(|time| time >= oldest))
                    .map(|(place, time)| (place.clone(), time.clone()))
                    .collect()
            })
            .unwrap_or_default()
    };
    if let Some(recent) = state.get("recentChanges").cloned() {
        let mut kept_places = Map::new();
        for (place, seen) in recent.as_object().into_iter().flatten() {
            let kept: Map<String, Value> = seen
                .as_object()
                .map(|seen| {
                    seen.iter()
                        .filter(|(_, at)| {
                            at.as_i64()
                                .is_some_and(|at| at >= oldest.timestamp_millis())
                        })
                        .map(|(id, at)| (id.clone(), at.clone()))
                        .collect()
                })
                .unwrap_or_default();
            if !kept.is_empty() {
                kept_places.insert(place.clone(), Value::Object(kept));
            }
        }
        state.insert("recentChanges".to_string(), Value::Object(kept_places));
    }
    if let Some(cursors) = state.get("changeCursors").cloned() {
        state.insert(
            "changeCursors".to_string(),
            Value::Object(keep_recent(&cursors)),
        );
    }
    for key in ["changeResume", "accountHealthReadAt"] {
        if let Some(times) = state.get(key).cloned() {
            let kept = keep_recent(&times);
            if kept.is_empty() {
                state.remove(key);
            } else {
                state.insert(key.to_string(), Value::Object(kept));
            }
        }
    }
    if let Some(paused) = state.get("healthPausedAccounts").cloned() {
        let kept: Map<String, Value> = paused
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, until)| parse(until.as_str()).is_some_and(|until| until > now))
            .map(|(account, until)| (account.clone(), until.clone()))
            .collect();
        if kept.is_empty() {
            state.remove("healthPausedAccounts");
        } else {
            state.insert("healthPausedAccounts".to_string(), Value::Object(kept));
        }
    }
}

/// When an account's health events are next read from (`getHealthWindowStart`).
pub fn health_window_start(
    state: &Map<String, Value>,
    account_id: &str,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let oldest = now - Duration::hours(CLOUD_CHANGE_MAX_LOOK_BACK_HOURS);
    let read_at = place_time(state, "accountHealthReadAt", account_id)
        .or_else(|| parse(state.get("healthReadAt").and_then(Value::as_str)));
    match read_at {
        None => oldest,
        Some(read_at) => (read_at - Duration::minutes(CLOUD_CHANGE_OVERLAP_MINUTES)).max(oldest),
    }
}

/// Whether an account's health events may be asked for now (`isHealthPaused`).
pub fn is_health_paused(state: &Map<String, Value>, account_id: &str, now: DateTime<Utc>) -> bool {
    place_time(state, "healthPausedAccounts", account_id).is_some_and(|until| until > now)
}

/// An account's health read, recorded (`markHealthRead`).
pub fn mark_health_read(state: &mut Map<String, Value>, account_id: &str, now: DateTime<Utc>) {
    set_in(
        state,
        "accountHealthReadAt",
        account_id,
        Value::from(iso(now)),
    );
}

/// An account whose health events may not be read: not asked again for a while (`pauseHealth`).
pub fn pause_health(
    state: &mut Map<String, Value>,
    account_id: &str,
    now: DateTime<Utc>,
    pause: Duration,
) {
    set_in(
        state,
        "healthPausedAccounts",
        account_id,
        Value::from(iso(now + pause)),
    );
}

/// Where every place's read had got to before a read of the changes (`CloudChangeWindowSnapshot`).
#[derive(Debug, Clone, Default)]
pub struct WindowSnapshot {
    change_cursors: Option<Value>,
    change_resume: Option<Value>,
    health_read_at: Option<Value>,
    account_health_read_at: Option<Value>,
    recent_changes: Option<Value>,
}

/// `snapshotChangeWindow`.
pub fn snapshot_window(state: &Map<String, Value>) -> WindowSnapshot {
    WindowSnapshot {
        change_cursors: state.get("changeCursors").cloned(),
        change_resume: state.get("changeResume").cloned(),
        health_read_at: state.get("healthReadAt").cloned(),
        account_health_read_at: state.get("accountHealthReadAt").cloned(),
        recent_changes: state.get("recentChanges").cloned(),
    }
}

/// A read whose changes were not all written, or that failed part way: every place goes back to
/// where it was (`restoreChangeWindow`). With `unwritten` given, those are forgotten as seen and
/// the written ones stay seen; without, what was seen goes back too.
pub fn restore_window(
    state: &mut Map<String, Value>,
    snapshot: &WindowSnapshot,
    unwritten: Option<&[String]>,
) {
    let mut put = |key: &str, value: &Option<Value>| match value {
        Some(value) => {
            state.insert(key.to_string(), value.clone());
        }
        None => {
            state.remove(key);
        }
    };
    if unwritten.is_none() {
        put("recentChanges", &snapshot.recent_changes);
    }
    put("changeCursors", &snapshot.change_cursors);
    put("changeResume", &snapshot.change_resume);
    put("healthReadAt", &snapshot.health_read_at);
    put("accountHealthReadAt", &snapshot.account_health_read_at);
    let unwritten: HashSet<&String> = unwritten.into_iter().flatten().collect();
    if unwritten.is_empty() {
        return;
    }
    let Some(Value::Object(recent)) = state.get("recentChanges").cloned() else {
        return;
    };
    let mut kept_places = Map::new();
    for (place, seen) in recent {
        let kept: Map<String, Value> = seen
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(id, _)| !unwritten.contains(id))
            .map(|(id, at)| (id.clone(), at.clone()))
            .collect();
        if !kept.is_empty() {
            kept_places.insert(place, Value::Object(kept));
        }
    }
    state.insert("recentChanges".to_string(), Value::Object(kept_places));
}

/// `isOlderThan`: never read, or read longer ago than `minutes`.
pub fn is_older_than(
    state: &Map<String, Value>,
    key: &str,
    minutes: i64,
    now: DateTime<Utc>,
) -> bool {
    parse(state.get(key).and_then(Value::as_str))
        .is_none_or(|at| now - at >= Duration::minutes(minutes))
}

#[cfg(test)]
mod tests {
    use super::super::changes::json::from_json;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The same steps Node's `CloudChangeWindow` took, its state after each.
    #[test]
    fn every_place_moves_on_and_goes_back_as_nodes_did() -> TestResult {
        let node: Value = serde_json::from_str(super::super::changes::tests_fixture())?;
        let now = parse(node["now"].as_str()).ok_or("no now")?;
        let at = |minutes: i64| now + Duration::minutes(minutes);
        let change = |id: &str, time: DateTime<Utc>| {
            let mut change = from_json(&json!({
                "kind": "change", "provider": "aws", "accountId": "123456789012",
                "region": "eu-west-1", "operation": "ec2:RunInstances", "actor": "alice",
                "resources": [{ "id": "i-0abc", "type": "AWS::EC2::Instance" }], "failed": false,
            }));
            change.event_id = id.to_string();
            change.time = time;
            change
        };
        let ids = |changes: Vec<CloudChange>| -> Value {
            json!(changes
                .iter()
                .map(|change| change.event_id.clone())
                .collect::<Vec<_>>())
        };
        let mut state = json!({
            "changeCursors": { "old|place": iso(at(-60 * 30)) },
            "recentChanges": { "old|place": { "gone": at(-60 * 30).timestamp_millis() } },
            "healthPausedAccounts": { "a": iso(at(-1)), "b": iso(at(60)) },
            "accountHealthReadAt": { "z": iso(at(-60 * 26)) },
        })
        .as_object()
        .cloned()
        .ok_or("no state")?;
        let steps = node["window"]["steps"].as_array().ok_or("no steps")?;
        let mut step = 0;
        let mut check = |state: &Map<String, Value>, value: Value| {
            let expected = &steps[step];
            assert_eq!(value, expected["value"], "{}", expected["name"]);
            assert_eq!(
                Value::Object(state.clone()),
                expected["state"],
                "{}",
                expected["name"]
            );
            step += 1;
        };

        let value = json!(iso(window_start(&state, "a|r", now, None)));
        check(&state, value);
        let snapshot = snapshot_window(&state);
        let kept = keep_new_changes(
            &mut state,
            "a|r",
            vec![
                change("x2", at(-2)),
                change("x1", at(-3)),
                change("x1", at(-3)),
                change("", at(-1)),
            ],
            now,
            true,
            false,
            LogOrder::NewestFirst,
        );
        check(&state, ids(kept));
        let value = json!(iso(window_start(&state, "a|r", at(5), None)));
        check(&state, value);
        let kept = keep_new_changes(
            &mut state,
            "a|r",
            vec![change("x2", at(-2)), change("x3", at(1))],
            at(5),
            false,
            false,
            LogOrder::NewestFirst,
        );
        check(&state, ids(kept));
        let kept = keep_new_changes(
            &mut state,
            "g",
            vec![change("g1", at(-50)), change("g2", at(-40))],
            now,
            false,
            false,
            LogOrder::OldestFirst,
        );
        check(&state, ids(kept));
        let value = json!(iso(window_start(&state, "g", at(1), None)));
        check(&state, value);
        let kept = keep_new_changes(
            &mut state,
            "g",
            vec![change("g2", at(-40)), change("g3", at(-30))],
            at(1),
            true,
            false,
            LogOrder::OldestFirst,
        );
        check(&state, ids(kept));
        let kept = keep_new_changes(
            &mut state,
            "a|r",
            vec![change("lb", at(-100))],
            at(6),
            true,
            true,
            LogOrder::NewestFirst,
        );
        check(&state, ids(kept));
        let value = json!(iso(health_window_start(&state, "n", now)));
        check(&state, value);
        mark_health_read(&mut state, "n", now);
        let value = json!(iso(health_window_start(&state, "n", at(15))));
        check(&state, value);
        pause_health(&mut state, "p", now, Duration::hours(24));
        let value = json!([
            is_health_paused(&state, "p", at(60)),
            is_health_paused(&state, "p", at(24 * 60 + 1)),
            is_health_paused(&state, "a", now),
        ]);
        check(&state, value);
        forget_stale_places(&mut state, now);
        check(&state, Value::Null);
        let second = snapshot_window(&state);
        keep_new_changes(
            &mut state,
            "a|r",
            vec![change("w1", at(2)), change("w2", at(3))],
            at(7),
            true,
            false,
            LogOrder::NewestFirst,
        );
        state.insert("healthReadAt".to_string(), json!(iso(at(7))));
        restore_window(&mut state, &second, Some(&["w2".to_string()]));
        check(&state, Value::Null);
        restore_window(&mut state, &snapshot, None);
        check(&state, Value::Null);
        assert_eq!(step, steps.len());

        // A place remembers what its window holds, five hundred at most.
        let mut many = json!({ "recentChanges": {} })
            .as_object()
            .cloned()
            .ok_or("no state")?;
        keep_new_changes(
            &mut many,
            "m",
            (0..520)
                .map(|i| change(&format!("m{i}"), now - Duration::milliseconds(i * 6000)))
                .collect(),
            now,
            true,
            false,
            LogOrder::NewestFirst,
        );
        let kept = many["recentChanges"]["m"].as_object().map_or(0, Map::len);
        assert_eq!(json!(kept), node["window"]["kept"]);
        Ok(())
    }
}
