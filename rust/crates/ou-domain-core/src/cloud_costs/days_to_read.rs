//! Which days of costs are still to be read, for the clouds that answer for all of a
//! connection's accounts at once: AWS and Google Cloud. (Azure keeps where the read of each
//! subscription got to itself.)
//!
//! - The first read that finds costs takes them from the start of the month before last. One that
//!   finds none - Cost Explorer is not turned on, no billing export is named, the role may not
//!   read costs - leaves the next one the first.
//! - A read that is more than one read takes is made again over half as many days, the newest
//!   first, until each day was read. What is left is kept on the connection (`costsToRead`).
//! - A read after days on which none could be made goes back to the last one that was.

use super::gcp;
use super::lane::{
    is_first_costs_read, parse_time, CLOUD_COSTS_READ_VERSION, CLOUD_COSTS_RETRY_MINUTES,
};
use super::records::{cost_window, CostState, CostsRead, Window};
use super::summary::iso;
use crate::cloud_budgets::costs::{add_days, add_months, start_of_month};
use crate::cloud_budgets::words::to_day;
use crate::cloud_savings::cloud::ConnectionSettings;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use std::cmp::Reverse;

const STATE_KEY: &str = "costsToRead";
/// When costs were found first, while the months before may still follow.
const FOUND_KEY: &str = "costsFoundAt";
/// The days a read goes back before the one it follows: a cloud corrects its last days.
const CORRECTED_DAYS: i64 = 7;
/// Billing data that was just turned on has this month's costs first, and those of the months
/// before some days later: the first read is made again for as long.
const EARLIER_MONTHS_FOLLOW: Duration = Duration::days(7);

/// The days still to be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct DaysToRead {
    /// Stretches of days that do not overlap, the newest first.
    stretches: Vec<Window>,
    /// The most days one read asks for, after one of more was too large.
    at_once: Option<i64>,
    /// Not before this time, as the last read of them failed.
    not_before: Option<DateTime<Utc>>,
    /// Whether the last read asked for a single day, and that was too large.
    is_day_left_out: bool,
}

fn length(window: Window) -> i64 {
    (window.end - window.start).num_days()
}

fn day_of(value: Option<&Value>) -> Option<NaiveDate> {
    value.and_then(Value::as_str)?.parse().ok()
}

impl DaysToRead {
    /// What the connection's read state says is left.
    pub(super) fn of(state: &Map<String, Value>) -> Self {
        let Some(kept) = state.get(STATE_KEY).and_then(Value::as_object) else {
            return Self::default();
        };
        let stretches = kept
            .get("days")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|days| {
                Some(Window {
                    start: day_of(days.get("start"))?,
                    end: day_of(days.get("end"))?,
                })
            })
            .filter(|days| length(*days) > 0)
            .collect();
        Self {
            stretches,
            at_once: kept
                .get("atOnce")
                .and_then(Value::as_i64)
                .filter(|days| *days > 0),
            not_before: parse_time(kept.get("notBefore")),
            is_day_left_out: kept.get("isDayLeftOut") == Some(&Value::Bool(true)),
        }
    }

    /// Keeps what is left on the read state.
    fn keep(&self, state: &mut Map<String, Value>) {
        if self.stretches.is_empty() && self.at_once.is_none() {
            state.remove(STATE_KEY);
            return;
        }
        let mut kept = Map::new();
        let days: Vec<Value> = self
            .stretches
            .iter()
            .map(|days| json!({"start": to_day(days.start), "end": to_day(days.end)}))
            .collect();
        kept.insert("days".to_string(), Value::Array(days));
        if let Some(days) = self.at_once {
            kept.insert("atOnce".to_string(), json!(days));
        }
        if let Some(at) = self.not_before {
            kept.insert("notBefore".to_string(), json!(iso(at)));
        }
        if self.is_day_left_out {
            kept.insert("isDayLeftOut".to_string(), Value::Bool(true));
        }
        state.insert(STATE_KEY.to_string(), Value::Object(kept));
    }

    /// Whether days are left that may be read now.
    pub(super) fn is_due(&self, now: DateTime<Utc>) -> bool {
        !self.stretches.is_empty() && self.not_before.is_none_or(|at| at <= now)
    }

    /// The days the next read asks for: the newest that are left.
    pub(super) fn next(&self) -> Option<Window> {
        let newest = *self.stretches.first()?;
        let start = self.at_once.map_or(newest.start, |days| {
            add_days(newest.end, -days).max(newest.start)
        });
        Some(Window { start, ..newest })
    }

    /// Adds the days of a read that is due; what was left before is read after them. It asks for
    /// twice as many days at once as fitted last: what was too large need not be so again.
    pub(super) fn add(&mut self, window: Window) {
        self.take_away(window);
        self.stretches.push(window);
        self.stretches.sort_by_key(|days| Reverse(*days));
        self.not_before = None;
        let most = self.stretches.iter().copied().map(length).max();
        self.at_once = self
            .at_once
            .map(|days| days * 2)
            .filter(|days| Some(*days) < most);
    }

    fn take_away(&mut self, window: Window) {
        self.stretches = self
            .stretches
            .iter()
            .flat_map(|days| {
                [
                    Window {
                        start: days.start.max(window.end),
                        end: days.end,
                    },
                    Window {
                        start: days.start,
                        end: days.end.min(window.start),
                    },
                ]
            })
            .filter(|days| length(*days) > 0)
            .collect();
    }

    /// The costs of these days were read.
    fn read(&mut self, window: Window) {
        self.take_away(window);
        self.not_before = None;
        self.is_day_left_out = false;
    }

    /// The costs of these days were more than one read takes: the next one asks for half of
    /// them. A single day is left out, and two in a row end the read. Returns the day left out.
    fn too_large(&mut self, window: Window) -> Option<NaiveDate> {
        self.not_before = None;
        self.at_once = Some((length(window) / 2).max(1));
        if length(window) > 1 {
            return None;
        }
        if self.is_day_left_out {
            self.stretches.clear();
        } else {
            self.take_away(window);
        }
        self.is_day_left_out = !self.is_day_left_out;
        Some(window.start)
    }

    fn put_off(&mut self, now: DateTime<Utc>) {
        self.not_before = Some(now + Duration::minutes(CLOUD_COSTS_RETRY_MINUTES));
    }
}

/// Days that are left are tried again within the hour, as their read failed.
pub(super) fn put_off(state: &mut Map<String, Value>, now: DateTime<Utc>) {
    let mut left = DaysToRead::of(state);
    if !left.stretches.is_empty() {
        left.put_off(now);
        left.keep(state);
    }
}

/// The days a read of every account asks for: as far back as a first read until costs were read
/// once, and for a project named since; else the last week and the days since the last read.
pub(super) fn days_due(
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
    today: NaiveDate,
) -> Window {
    let first = cost_window(today, true);
    let read_at = state.get("costAccountsReadAt").and_then(Value::as_object);
    let last_read = read_at
        .into_iter()
        .flat_map(Map::values)
        .filter_map(|at| parse_time(Some(at)))
        .max();
    let Some(last_read) = last_read else {
        return first;
    };
    // The older days of a first read made in parts are left already.
    if is_first_costs_read(state) && DaysToRead::of(state).stretches.is_empty() {
        return first;
    }
    let is_new = |project: &String| {
        read_at.is_some_and(|read_at| !read_at.contains_key(&project.trim().to_lowercase()))
    };
    if settings.provider == "gcp"
        && !gcp::is_organization(settings)
        && gcp::named_projects(settings).iter().any(is_new)
    {
        return first;
    }
    let recent = cost_window(today, false);
    Window {
        start: add_days(last_read.date_naive(), -CORRECTED_DAYS)
            .min(recent.start)
            .max(first.start),
        ..recent
    }
}

/// Whether the first read, now that none of its days is left, need not be made again: it found
/// costs, and those of its first month are not still to come.
fn is_first_read_over(
    state: &mut Map<String, Value>,
    is_in_parts: bool,
    read: &CostsRead,
    now: DateTime<Utc>,
) -> bool {
    let second_month = to_day(add_months(start_of_month(now.date_naive()), -1));
    let has_first_month = read.records.iter().any(|record| record.day < second_month);
    let found_at = parse_time(state.get(FOUND_KEY));
    let is_waited_for = found_at.is_none_or(|at| now - at < EARLIER_MONTHS_FOLLOW);
    if is_in_parts || has_first_month || !is_waited_for {
        state.remove(FOUND_KEY);
        return true;
    }
    if found_at.is_none() && !read.records.is_empty() {
        state.insert(FOUND_KEY.to_string(), json!(iso(now)));
    }
    false
}

/// Keeps on the read state what a read of `window` left of the days to read. Returns what the
/// connection says of it.
pub(super) fn after_read(
    state: &mut Map<String, Value>,
    mut left: DaysToRead,
    read: &CostsRead,
    window: Window,
    now: DateTime<Utc>,
) -> Option<String> {
    let has = |wanted| read.accounts.iter().any(|account| account.state == wanted);
    let mut warning = None;
    if has(CostState::Reading) {
        left.read(window);
        if let Some(older) = left.stretches.first() {
            warning = Some(format!(
                "The accounts' costs before {} are still to be read: the next reads take them, some days at a time.",
                to_day(older.end)
            ));
        } else if is_first_costs_read(state)
            && is_first_read_over(state, left.at_once.is_some(), read, now)
        {
            state.insert("costsVersion".to_string(), json!(CLOUD_COSTS_READ_VERSION));
        }
    } else if read.is_too_large {
        warning = left.too_large(window).map(|day| {
            format!(
                "The accounts' costs of {} alone are more than one read takes: they are left out.",
                to_day(day)
            )
        });
    } else if has(CostState::Failed) {
        left.put_off(now);
    } else {
        // Nothing to read yet: the next read asks anew.
        left.stretches.clear();
    }
    left.keep(state);
    warning
}

#[cfg(test)]
mod tests {
    use super::super::records::{AccountOutcome, CostRecord};
    use super::*;
    use std::collections::BTreeSet;
    use uuid::Uuid;

    fn at(iso: &str) -> DateTime<Utc> {
        iso.parse().unwrap_or_default()
    }

    fn days(start: &str, end: &str) -> Window {
        Window {
            start: start.parse().unwrap_or_default(),
            end: end.parse().unwrap_or_default(),
        }
    }

    fn state(value: &Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn settings(provider: &str, config: &Value) -> ConnectionSettings {
        ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: provider.to_string(),
            config: state(config),
            secrets: Map::new(),
        }
    }

    fn read(states: &[CostState], found: &[&str]) -> CostsRead {
        CostsRead {
            accounts: states
                .iter()
                .map(|state| AccountOutcome::new("a-1", *state, None))
                .collect(),
            records: found
                .iter()
                .map(|day| CostRecord {
                    day: (*day).to_string(),
                    amount: 1.0,
                    ..CostRecord::default()
                })
                .collect(),
            ..CostsRead::default()
        }
    }

    #[test]
    fn a_read_that_is_too_large_is_made_in_parts_the_newest_first() {
        const FITS: i64 = 12;
        let window = days("2026-10-01", "2026-12-17");
        let mut kept = Map::new();
        let mut left = DaysToRead::default();
        left.add(window);
        left.keep(&mut kept);
        let mut asked = Vec::new();
        let mut covered = BTreeSet::new();
        while let Some(part) = DaysToRead::of(&kept).next() {
            asked.push(length(part));
            assert!(asked.len() < 20, "{asked:?}");
            let mut left = DaysToRead::of(&kept);
            assert!(left.is_due(at("2026-12-16T09:00:00Z")));
            if length(part) > FITS {
                assert_eq!(left.too_large(part), None);
            } else {
                for day in part.start.iter_days().take_while(|day| *day < part.end) {
                    assert!(covered.insert(day), "{day} is read twice");
                }
                left.read(part);
            }
            left.keep(&mut kept);
        }
        assert_eq!(asked, [77, 38, 19, 9, 9, 9, 9, 9, 9, 9, 9, 5]);
        assert_eq!(covered.len(), 77);
        assert_eq!(kept[STATE_KEY], json!({"days": [], "atOnce": 9}));
        // Twice as many the next time, and as many as there are when that is all of them.
        let mut left = DaysToRead::of(&kept);
        assert!(!left.is_due(at("2026-12-16T21:00:00Z")));
        left.add(window);
        assert_eq!(left.next(), Some(days("2026-11-29", "2026-12-17")));
        left.stretches.clear();
        left.add(days("2026-12-09", "2026-12-17"));
        assert_eq!(left.next(), Some(days("2026-12-09", "2026-12-17")));
        left.read(days("2026-12-09", "2026-12-17"));
        left.keep(&mut kept);
        assert!(kept.is_empty(), "{kept:?}");
    }

    #[test]
    fn a_day_larger_than_a_read_is_left_out_and_two_in_a_row_end_it() {
        let window = days("2026-12-10", "2026-12-14");
        let mut left = DaysToRead::default();
        left.add(window);
        let mut parts = Vec::new();
        // The 13th is too large, every other day is not.
        while let Some(part) = left.next() {
            parts.push((part.start.to_string(), length(part)));
            if part.end == window.end {
                left.too_large(part);
            } else {
                left.read(part);
            }
        }
        let parts: Vec<(&str, i64)> = parts.iter().map(|(day, n)| (day.as_str(), *n)).collect();
        assert_eq!(
            parts,
            [
                ("2026-12-10", 4),
                ("2026-12-12", 2),
                ("2026-12-13", 1),
                ("2026-12-12", 1),
                ("2026-12-11", 1),
                ("2026-12-10", 1)
            ]
        );

        // No day fits: the read ends after two of them.
        left.add(window);
        let mut asked = Vec::new();
        while let Some(part) = left.next() {
            asked.push(length(part));
            left.too_large(part);
        }
        assert_eq!(asked, [2, 1, 1]);
        let mut kept = Map::new();
        left.keep(&mut kept);
        assert_eq!(kept[STATE_KEY], json!({"days": [], "atOnce": 1}));
        assert!(!DaysToRead::of(&kept).is_due(at("2026-12-16T09:00:00Z")));
    }

    #[test]
    fn the_days_of_the_next_read_go_before_what_is_left() {
        let mut left = DaysToRead::default();
        left.add(days("2026-10-01", "2026-12-17"));
        left.read(days("2026-11-20", "2026-12-17"));
        left.add(days("2026-12-10", "2026-12-18"));
        assert_eq!(
            left.stretches,
            [
                days("2026-12-10", "2026-12-18"),
                days("2026-10-01", "2026-11-20")
            ]
        );
        // Put off, all of it waits; the next read that is due waits for nothing.
        let mut kept = Map::new();
        left.keep(&mut kept);
        put_off(&mut kept, at("2026-12-17T09:00:00Z"));
        let mut left = DaysToRead::of(&kept);
        assert!(
            !left.is_due(at("2026-12-17T09:59:00Z")) && left.is_due(at("2026-12-17T10:00:00Z"))
        );
        left.add(days("2026-12-10", "2026-12-18"));
        assert!(left.is_due(at("2026-12-17T09:01:00Z")));
        // Nothing left: nothing to put off.
        let mut none = Map::new();
        put_off(&mut none, at("2026-12-17T09:00:00Z"));
        assert!(none.is_empty());
    }

    #[test]
    fn a_read_goes_as_far_back_as_the_first_until_costs_were_read() {
        let today = days("2026-12-16", "2026-12-17").start;
        let first = days("2026-10-01", "2026-12-17");
        let week = days("2026-12-09", "2026-12-17");
        let aws = settings("aws", &json!({}));
        let due = |state_of: &Value| days_due(&aws, &state(state_of), today);
        let read_at = "2026-12-16T02:00:00.000Z";
        assert_eq!(due(&json!({})), first);
        assert_eq!(due(&json!({"costsReadAt": read_at})), first);
        // Read by the week since a first read that found nothing.
        let mut kept = json!({"costsReadAt": read_at, "costsVersion": 4, "costAccountsReadAt": {"a-1": read_at}});
        assert_eq!(due(&kept), first);
        // Its older days are left to read already.
        kept["costsToRead"] = json!({"days": [{"start": "2026-10-01", "end": "2026-11-10"}]});
        assert_eq!(due(&kept), week);
        kept["costsVersion"] = json!(CLOUD_COSTS_READ_VERSION);
        assert_eq!(due(&kept), week);
        // Not read since the 1st, and not for so long that nobody knows since when.
        kept["costAccountsReadAt"] = json!({"a-1": "2026-12-01T20:00:00.000Z"});
        assert_eq!(due(&kept), days("2026-11-24", "2026-12-17"));
        kept["costAccountsReadAt"] = json!({});
        assert_eq!(due(&kept), first);

        // A project named since the last read.
        let gcp = |config: Value| settings("gcp", &config);
        let read = state(&json!({
            "costsReadAt": read_at, "costsVersion": CLOUD_COSTS_READ_VERSION,
            "costAccountsReadAt": {"p-1": read_at},
        }));
        let named = gcp(json!({"projectIds": "P-1"}));
        assert_eq!(days_due(&named, &read, today), week);
        let named = gcp(json!({"projectIds": "p-1, p-2"}));
        assert_eq!(days_due(&named, &read, today), first);
        let organization = gcp(json!({"projectIds": "p-1, p-2", "readScope": "organization"}));
        assert_eq!(days_due(&organization, &read, today), week);
    }

    /// Reads the days that are due, and keeps what is left of them.
    fn run(state: &mut Map<String, Value>, read: &CostsRead, now: &str) -> Option<String> {
        let now = at(now);
        let mut left = DaysToRead::of(state);
        left.add(days_due(
            &settings("aws", &json!({})),
            state,
            now.date_naive(),
        ));
        let window = left
            .next()
            .unwrap_or_else(|| cost_window(now.date_naive(), true));
        state.insert("costsReadAt".to_string(), json!(iso(now)));
        after_read(state, left, read, window, now)
    }

    #[test]
    fn a_first_read_that_finds_no_costs_leaves_the_next_one_the_first() {
        for nothing in [
            read(&[CostState::NotSetUp], &[]),
            read(&[CostState::NotAllowed], &[]),
            read(&[CostState::Failed], &[]),
            read(&[CostState::Reading], &[]),
            read(&[], &[]),
        ] {
            let mut kept = Map::new();
            assert_eq!(run(&mut kept, &nothing, "2026-12-16T09:00:00Z"), None);
            assert!(is_first_costs_read(&kept), "{kept:?}");
            let is_failed = nothing
                .accounts
                .iter()
                .any(|a| a.state == CostState::Failed);
            let left = DaysToRead::of(&kept);
            assert!(!left.is_due(at("2026-12-16T09:30:00Z")));
            assert_eq!(left.is_due(at("2026-12-16T10:00:00Z")), is_failed);

            let found = read(&[CostState::Reading], &["2026-10-04", "2026-12-16"]);
            assert_eq!(run(&mut kept, &found, "2026-12-16T21:00:00Z"), None);
            assert_eq!(kept["costsVersion"], json!(CLOUD_COSTS_READ_VERSION));
            assert!(!kept.contains_key(STATE_KEY), "{kept:?}");
        }
    }

    #[test]
    fn a_first_read_that_finds_only_the_newest_costs_is_made_again_for_a_week() {
        let newest = read(&[CostState::Reading], &["2026-11-30", "2026-12-16"]);
        let mut kept = Map::new();
        run(&mut kept, &newest, "2026-12-16T09:00:00Z");
        assert!(is_first_costs_read(&kept));
        assert_eq!(kept[FOUND_KEY], json!("2026-12-16T09:00:00.000Z"));
        run(&mut kept, &newest, "2026-12-18T09:00:00Z");
        assert!(is_first_costs_read(&kept));
        let mut followed = kept.clone();
        let earlier = read(&[CostState::Reading], &["2026-10-31", "2026-12-16"]);
        run(&mut followed, &earlier, "2026-12-18T21:00:00Z");
        run(&mut kept, &newest, "2026-12-23T09:00:00Z");
        for state in [followed, kept] {
            assert!(!is_first_costs_read(&state));
            assert!(!state.contains_key(FOUND_KEY));
        }
    }

    #[test]
    fn a_read_in_parts_says_what_is_left_and_ends() {
        let too_large = CostsRead {
            is_too_large: true,
            ..read(&[CostState::Failed], &[])
        };
        let mut kept = Map::new();
        assert_eq!(run(&mut kept, &too_large, "2026-12-16T09:00:00Z"), None);
        let now = at("2026-12-16T09:10:00Z");
        let part = |kept: &Map<String, Value>| {
            let left = DaysToRead::of(kept);
            assert!(left.is_due(now));
            let window = left.next().unwrap_or(days("2026-12-16", "2026-12-17"));
            (left, window)
        };
        let found = read(&[CostState::Reading], &["2026-12-16"]);
        let mut said = Vec::new();
        while DaysToRead::of(&kept).is_due(now) {
            assert!(is_first_costs_read(&kept));
            let (left, window) = part(&kept);
            said.extend(after_read(&mut kept, left, &found, window, now));
        }
        assert_eq!(
            said,
            [
                "The accounts' costs before 2026-11-09 are still to be read: the next reads take them, some days at a time.",
                "The accounts' costs before 2026-10-02 are still to be read: the next reads take them, some days at a time.",
            ]
        );
        assert!(!is_first_costs_read(&kept));
        assert_eq!(DaysToRead::of(&kept).next(), None);
    }
}
