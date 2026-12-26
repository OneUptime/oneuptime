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
//! - An account that shows up later - a project found in the organization or named since, or the
//!   account the connection's role is in now - has the days before read next, for it alone.
//! - An AWS connection that was for one account and reads its organization now, or another one,
//!   begins anew. One that reads the management account alone again goes on with that account's own
//!   costs.

use super::lane::{
    is_first_costs_read, parse_time, CLOUD_COSTS_READ_VERSION, CLOUD_COSTS_RETRY_MINUTES,
};
use super::records::{cost_window, CostState, CostsRead, Window};
use super::summary::iso;
use super::{aws, gcp};
use crate::cloud_budgets::costs::{add_days, add_months, start_of_month};
use crate::cloud_budgets::words::to_day;
use crate::cloud_live_reads::account_of_role_arn;
use crate::cloud_savings::cloud::ConnectionSettings;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use std::cmp::Reverse;
use std::collections::BTreeSet;

const STATE_KEY: &str = "costsToRead";
/// The management account of the AWS Organization whose accounts' costs were read.
const ORGANIZATION_KEY: &str = "costsOfOrganization";
/// The management account that had its own costs read with its organization, once the connection
/// reads one account again.
const OWN_COSTS_KEY: &str = "costsOfAccountAlone";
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
    /// The accounts they are read for, by id (lower case): every one when none is here.
    only: BTreeSet<String>,
    /// The most days one read asks for, after one of more was too large.
    at_once: Option<i64>,
    /// Not before this time, as the last read of them failed.
    not_before: Option<DateTime<Utc>>,
    /// Whether the last read asked for a single day, and that was too large.
    is_day_left_out: bool,
}

/// An account's id as the read state names it.
fn key_of(account_id: &str) -> String {
    account_id.trim().to_lowercase()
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
        let only = kept
            .get("accounts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|account| account.as_str().map(str::to_string))
            .collect();
        Self {
            stretches,
            only,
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
        if !self.stretches.is_empty() && !self.only.is_empty() {
            kept.insert("accounts".to_string(), json!(self.only));
        }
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

    /// Adds the days of a read that is due, of every account; what was left before is read after
    /// them. It asks for twice as many days at once as fitted last: what was too large need not
    /// be so again.
    pub(super) fn add(&mut self, window: Window) {
        self.only.clear();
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

    /// Adds days for accounts that showed up later, after the days that are left.
    fn add_for(&mut self, accounts: BTreeSet<String>, window: Window) {
        if accounts.is_empty() || length(window) <= 0 {
            return;
        }
        if self.stretches.is_empty() {
            self.only = accounts;
        }
        self.take_away(window);
        self.stretches.push(window);
        self.stretches.sort_by_key(|days| Reverse(*days));
    }

    /// Leaves in `read` the accounts that its days were left for. What the others have of them
    /// stays: a billing export may have dropped its oldest days by now.
    pub(super) fn keep_wanted(&self, read: &mut CostsRead) {
        if !self.only.is_empty() {
            read.accounts
                .retain(|account| self.only.contains(&key_of(&account.account_id)));
        }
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

/// The management account of the AWS Organization a connection reads: its role is in it.
fn organization_of(settings: &ConnectionSettings) -> Option<String> {
    let is_organization = settings.provider == "aws" && aws::is_organization(settings);
    is_organization.then(|| account_of_role_arn(&settings.config_text("roleArn")))
}

/// An AWS connection that was for one account and reads its organization now, or another one,
/// begins anew: the management account had the costs of all of its accounts, and the others had
/// none. It does so once it knows the accounts, as only an account that is known is given costs.
pub(super) fn begin_anew(settings: &ConnectionSettings, state: &mut Map<String, Value>) {
    let Some(organization) = organization_of(settings) else {
        if let Some(organization) = state.remove(ORGANIZATION_KEY) {
            state.insert(OWN_COSTS_KEY.to_string(), organization);
        }
        return;
    };
    let read = state.get(ORGANIZATION_KEY).and_then(Value::as_str);
    let is_known = read == Some(organization.as_str());
    let is_first_read = is_first_costs_read(state) && DaysToRead::of(state).stretches.is_empty();
    if is_known || is_first_read || aws::organization_accounts(state).is_empty() {
        return;
    }
    for key in [
        "costsReadAt",
        "costsVersion",
        "costAccountsReadAt",
        "resourceCostsReadAt",
        STATE_KEY,
        FOUND_KEY,
    ] {
        state.remove(key);
    }
}

/// Whether `account_id`, read alone, is asked for its own costs only: it had those while its
/// organization was read. Cost Explorer answers a management account the costs of all of its
/// accounts, which are what one that was always read alone has.
pub(super) fn is_for_its_own_costs(state: &Map<String, Value>, account_id: &str) -> bool {
    state.get(OWN_COSTS_KEY).and_then(Value::as_str) == Some(account_id)
}

/// The accounts that `read` read for the first time and that may have costs from before its
/// `window`. The bill of an AWS Organization has an account from the day it joined, and a project
/// has nothing from before it was created.
pub(super) fn late_accounts(
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
    read: &CostsRead,
    window: Window,
) -> BTreeSet<String> {
    if is_first_costs_read(state) || organization_of(settings).is_some() {
        return BTreeSet::new();
    }
    let read_at = state.get("costAccountsReadAt").and_then(Value::as_object);
    let is_new = |account: &String| read_at.is_none_or(|read_at| !read_at.contains_key(account));
    let created = gcp::projects_created_since(state, window.start);
    read.accounts
        .iter()
        .filter(|account| account.state == CostState::Reading)
        .map(|account| key_of(&account.account_id))
        .filter(|account| is_new(account) && !created.contains(account))
        .collect()
}

/// The days a read of every account asks for: as far back as a first read until costs were read
/// once; else the last week and the days since the last read.
pub(super) fn days_due(state: &Map<String, Value>, today: NaiveDate) -> Window {
    let first = cost_window(today, true);
    let last_read = state
        .get("costAccountsReadAt")
        .and_then(Value::as_object)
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

/// Keeps on the read state that a first read was made of every account of an AWS Organization.
pub(super) fn note_organization(settings: &ConnectionSettings, state: &mut Map<String, Value>) {
    if let Some(organization) = organization_of(settings) {
        if !aws::organization_accounts(state).is_empty() {
            state.insert(ORGANIZATION_KEY.to_string(), json!(organization));
        }
    }
}

/// Keeps on the read state what a read of `window` left of the days to read, with the days before
/// it for the accounts that were `late`. Returns what the connection says of it.
pub(super) fn after_read(
    state: &mut Map<String, Value>,
    mut left: DaysToRead,
    read: &CostsRead,
    late: BTreeSet<String>,
    window: Window,
    now: DateTime<Utc>,
) -> Option<String> {
    let has = |wanted| read.accounts.iter().any(|account| account.state == wanted);
    let mut warning = None;
    if has(CostState::Reading) {
        left.read(window);
        let before = Window {
            end: window.start,
            ..cost_window(now.date_naive(), true)
        };
        left.add_for(late, before);
        if let Some(older) = left.stretches.first() {
            let day = to_day(older.end);
            let costs = if left.only.is_empty() {
                format!("The accounts' costs before {day}")
            } else {
                format!("The costs before {day} of the accounts found since the last read")
            };
            warning = Some(format!(
                "{costs} are still to be read: the next reads take them, some days at a time."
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
        let due = |state_of: &Value| days_due(&state(state_of), today);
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
    }

    #[test]
    fn an_account_that_shows_up_later_has_the_days_before_read_for_it_alone() {
        let now = at("2026-12-16T09:00:00Z");
        let window = days("2026-12-09", "2026-12-17");
        let read_at = "2026-12-15T20:00:00.000Z";
        let reading = |accounts: &[&str]| CostsRead {
            accounts: accounts
                .iter()
                .map(|account| AccountOutcome::new(account, CostState::Reading, None))
                .collect(),
            ..CostsRead::default()
        };
        let mut kept = state(&json!({
            "costsReadAt": read_at, "costsVersion": CLOUD_COSTS_READ_VERSION,
            "costAccountsReadAt": {"p-1": read_at},
            "organizationAccounts": [
                {"id": "p-1", "createdAt": "2020-01-01T00:00:00Z"},
                {"id": "p-2", "createdAt": "2020-01-01T00:00:00Z"},
                {"id": "p-3", "createdAt": "2026-12-09T08:00:00.5Z"},
                {"id": "p-4", "createdAt": "2026-12-08T08:00:00Z"},
            ],
        }));
        let gcp = settings("gcp", &json!({"readScope": "organization"}));
        let all = reading(&["p-1", "P-2", "p-3", "p-4", "p-5"]);
        let late = late_accounts(&gcp, &kept, &all, window);
        let expected = ["p-2", "p-4", "p-5"].map(str::to_string);
        assert_eq!(late, BTreeSet::from(expected));
        let warning = after_read(&mut kept, DaysToRead::default(), &all, late, window, now);
        let said = "The costs before 2026-12-09 of the accounts found since the last read are still to be read: the next reads take them, some days at a time.";
        assert_eq!(warning.as_deref(), Some(said));
        let left = json!({
            "days": [{"start": "2026-10-01", "end": "2026-12-09"}],
            "accounts": ["p-2", "p-4", "p-5"],
        });
        assert_eq!(kept[STATE_KEY], left);

        // Their read leaves the others as they are, and then nothing is left.
        let left = DaysToRead::of(&kept);
        assert!(left.is_due(now));
        let older = days("2026-10-01", "2026-12-09");
        assert_eq!(left.next(), Some(older));
        let mut read = all.clone();
        left.keep_wanted(&mut read);
        let ids: Vec<&str> = read
            .accounts
            .iter()
            .map(|a| a.account_id.as_str())
            .collect();
        assert_eq!(ids, ["P-2", "p-4", "p-5"]);
        let none = BTreeSet::new();
        assert_eq!(after_read(&mut kept, left, &read, none, older, now), None);
        assert!(!kept.contains_key(STATE_KEY), "{kept:?}");

        // A read of every account is one of every account, also of what was left for some.
        let mut left = DaysToRead::default();
        left.add_for(BTreeSet::from(["p-2".to_string()]), older);
        left.add(window);
        let mut read = all.clone();
        left.keep_wanted(&mut read);
        assert_eq!(read.accounts.len(), all.accounts.len());

        // Nobody is late at a first read, nor in the bill of an AWS Organization, which has an
        // account from the day it joined.
        let first = state(&json!({"costsReadAt": read_at, "costsVersion": 4}));
        assert_eq!(late_accounts(&gcp, &first, &all, window), BTreeSet::new());
        let of_role = |scope: &str| {
            let role = "arn:aws:iam::111122223333:role/OneUptimeReader";
            settings("aws", &json!({"roleArn": role, "readScope": scope}))
        };
        let is_late = |scope: &str| !late_accounts(&of_role(scope), &kept, &all, window).is_empty();
        assert!(is_late("account"));
        assert!(!is_late("organization"));
    }

    #[test]
    fn a_connection_that_reads_an_aws_organization_now_begins_anew() {
        let of = |account: &str, scope: &str| {
            let role = format!("arn:aws:iam::{account}:role/OneUptimeReader");
            settings("aws", &json!({"roleArn": role, "readScope": scope}))
        };
        let read_at = "2026-12-15T20:00:00.000Z";
        let read = state(&json!({
            "costsReadAt": read_at, "costsVersion": CLOUD_COSTS_READ_VERSION,
            "costAccountsReadAt": {"111122223333": read_at}, "resourceCostsReadAt": read_at,
            "savingsReadAt": read_at,
        }));
        let after = |settings: &ConnectionSettings, before: &Map<String, Value>| {
            let mut state = before.clone();
            begin_anew(settings, &mut state);
            state
        };
        let organization = of("111122223333", "organization");
        // Its accounts are not known yet.
        assert_eq!(after(&organization, &read), read);
        let accounts = json!([{"id": "111122223333"}, {"id": "444455556666"}]);
        let mut listed = read.clone();
        listed.insert("organizationAccounts".to_string(), accounts.clone());
        let mut anew = after(&organization, &listed);
        let left = json!({"savingsReadAt": read_at, "organizationAccounts": accounts});
        assert_eq!(Value::Object(anew.clone()), left);

        // Read once, it goes on as it was; another organization's costs were not read.
        note_organization(&organization, &mut anew);
        assert_eq!(anew[ORGANIZATION_KEY], json!("111122223333"));
        anew.extend(listed.clone());
        assert_eq!(after(&organization, &anew), anew);
        let another = after(&of("777788889999", "organization"), &anew);
        assert!(!another.contains_key("costsReadAt"), "{another:?}");

        // For one account again, it goes on with the costs that account had in its organization,
        // and an organization read after that begins anew.
        let mut alone = after(&of("111122223333", "account"), &anew);
        assert!(is_for_its_own_costs(&alone, "111122223333"));
        assert!(!is_for_its_own_costs(&alone, "444455556666"));
        assert!(!is_for_its_own_costs(&anew, "111122223333"));
        assert_eq!(after(&of("111122223333", "account"), &alone), alone);
        let again = after(&organization, &alone);
        assert!(!again.contains_key("costsReadAt"), "{again:?}");
        alone.remove(OWN_COSTS_KEY);
        assert_eq!(alone, listed);

        // The next read is a first one anyway: when it is made stays.
        for has_read_another in [false, true] {
            let mut first = listed.clone();
            first.insert("costsVersion".to_string(), json!(4));
            if has_read_another {
                first.insert(ORGANIZATION_KEY.to_string(), json!("777788889999"));
            }
            assert_eq!(after(&organization, &first), first);
        }
        // But not when some of its days were read for the one account.
        let mut in_parts = listed.clone();
        in_parts.remove("costsVersion");
        let days = json!({"days": [{"start": "2026-10-01", "end": "2026-11-10"}]});
        in_parts.insert(STATE_KEY.to_string(), days);
        assert_eq!(Value::Object(after(&organization, &in_parts)), left);
    }

    /// Reads the days that are due, and keeps what is left of them.
    fn run(state: &mut Map<String, Value>, read: &CostsRead, now: &str) -> Option<String> {
        let now = at(now);
        let mut left = DaysToRead::of(state);
        left.add(days_due(state, now.date_naive()));
        let window = left
            .next()
            .unwrap_or_else(|| cost_window(now.date_naive(), true));
        state.insert("costsReadAt".to_string(), json!(iso(now)));
        after_read(state, left, read, BTreeSet::new(), window, now)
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
            let none = BTreeSet::new();
            said.extend(after_read(&mut kept, left, &found, none, window, now));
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
