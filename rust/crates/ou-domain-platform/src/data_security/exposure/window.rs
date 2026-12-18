//! How long an exposure was open (the window section of Node's
//! `Types/DataSecurity/ExposureAssessment.ts` at `9d77202ce4e`): from the change in the cloud's
//! log that exposed the store - or, when there is none, the first scan that saw it exposed, said
//! as "at least since" - to the change that closed it, Data Security's own response, or the scan
//! that saw it closed. Pure; times are milliseconds since the epoch, as JavaScript's are.

use chrono::{DateTime, SecondsFormat, TimeZone, Utc};

/// One hour, in milliseconds.
const HOUR_IN_MS: i64 = 60 * 60 * 1000;
/// One day, in milliseconds.
const DAY_IN_MS: i64 = 24 * HOUR_IN_MS;

/// How far before an exposure was found a change of the cloud's log is read as the one that made
/// it (`EXPOSING_CHANGE_LOOKBACK_IN_DAYS`).
pub const EXPOSING_CHANGE_LOOKBACK_IN_DAYS: i64 = 30;

/// Which way a change of a store's access moves it (`ExposureChangeDirection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeDirection {
    /// It opens the store.
    Opens,
    /// It closes it.
    Closes,
    /// A policy or an ACL written: the log does not say which way.
    Either,
}

impl ChangeDirection {
    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Opens => "Opens",
            Self::Closes => "Closes",
            Self::Either => "Either",
        }
    }
}

/// `OPENING_OPERATIONS`.
const OPENING_OPERATIONS: [&str; 3] = [
    "s3:DeleteBucketPublicAccessBlock",
    "s3:DeleteAccountPublicAccessBlock",
    "rds:CopyDBSnapshot",
];

/// `CLOSING_OPERATIONS`.
const CLOSING_OPERATIONS: [&str; 3] = [
    "s3:PutBucketPublicAccessBlock",
    "s3:PutAccountPublicAccessBlock",
    "s3:DeleteBucketPolicy",
];

/// `EITHER_WAY_OPERATIONS`.
const EITHER_WAY_OPERATIONS: [&str; 7] = [
    "s3:PutBucketPolicy",
    "s3:PutBucketAcl",
    "s3:PutObjectAcl",
    "rds:ModifyDBInstance",
    "rds:ModifyDBCluster",
    "redshift:ModifyCluster",
    "es:UpdateDomainConfig",
];

/// `SNAPSHOT_SHARING_OPERATIONS`.
const SNAPSHOT_SHARING_OPERATIONS: [&str; 2] = [
    "rds:ModifyDBSnapshotAttribute",
    "rds:ModifyDBClusterSnapshotAttribute",
];

/// `getExposureChangeOperations`: every operation of the cloud's log that can move who reaches a
/// store - what the window reads.
pub fn exposure_change_operations() -> Vec<&'static str> {
    OPENING_OPERATIONS
        .iter()
        .chain(&CLOSING_OPERATIONS)
        .chain(&EITHER_WAY_OPERATIONS)
        .chain(&SNAPSHOT_SHARING_OPERATIONS)
        .copied()
        .collect()
}

/// `getExposureChangeDirection`: which way a change of the cloud's log moves who can reach a
/// store, or `None` for a change of something else. A change of who may restore a snapshot opens
/// it when it named accounts to add, and closes it when it only took accounts off
/// (`oneuptime.cloud.grants_access`).
pub fn exposure_change_direction(
    operation: &str,
    grants_access: Option<bool>,
) -> Option<ChangeDirection> {
    if OPENING_OPERATIONS.contains(&operation) {
        return Some(ChangeDirection::Opens);
    }
    if CLOSING_OPERATIONS.contains(&operation) {
        return Some(ChangeDirection::Closes);
    }
    if EITHER_WAY_OPERATIONS.contains(&operation) {
        return Some(ChangeDirection::Either);
    }
    if SNAPSHOT_SHARING_OPERATIONS.contains(&operation) {
        return Some(match grants_access {
            Some(true) => ChangeDirection::Opens,
            Some(false) => ChangeDirection::Closes,
            None => ChangeDirection::Either,
        });
    }
    None
}

/// One change of a store's access, as the cloud's log recorded it (`ExposureStoreChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreChange {
    /// When, in milliseconds; none for a time that is none.
    pub time: Option<i64>,
    /// The operation, as the log names it.
    pub operation: String,
    /// Which way it moves the store.
    pub direction: ChangeDirection,
    /// It failed.
    pub failed: bool,
    /// OneUptime made it.
    pub made_by_one_uptime: bool,
}

/// What happened to an exposure issue, as its timeline says (`ExposureIssueEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueEvent {
    /// It opened.
    Opened,
    /// It opened again.
    Reopened,
    /// It resolved.
    Resolved,
}

/// One line of an issue's timeline (`ExposureIssueEntry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IssueEntry {
    /// What happened.
    pub event: IssueEvent,
    /// When, in milliseconds; none for a time that is none.
    pub at: Option<i64>,
}

/// One of the case's exposure issues, with its timeline (`ExposureIssueFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueFacts {
    /// Its id.
    pub id: String,
    /// Its check.
    pub check_id: String,
    /// Its title.
    pub title: Option<String>,
    /// Its severity.
    pub severity: Option<String>,
    /// Its status.
    pub status: Option<String>,
    /// When it was first detected, in milliseconds.
    pub first_detected_at: Option<i64>,
    /// When it resolved.
    pub resolved_at: Option<i64>,
    /// Its timeline.
    pub timeline: Vec<IssueEntry>,
}

/// A response Data Security took on the store, from its timeline (`ExposureResponseEntry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseEntry {
    /// When, in milliseconds.
    pub at: Option<i64>,
    /// Block public access or revoke sharing: what closes an exposure.
    pub closes_exposure: bool,
}

/// Where the window starts (`ExposureWindowStartKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowStartKind {
    /// At the change of the cloud's log that exposed it.
    Change,
    /// At least since the first scan that saw it exposed.
    FirstSeen,
}

impl WindowStartKind {
    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Change => "Change",
            Self::FirstSeen => "FirstSeen",
        }
    }
}

/// Where it ends (`ExposureWindowEndKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowEndKind {
    /// At the change of the cloud's log that closed it.
    Change,
    /// At the response Data Security took.
    ResponseAction,
    /// By the scan that saw it closed, at the latest.
    Scan,
    /// It is still open.
    StillOpen,
}

impl WindowEndKind {
    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Change => "Change",
            Self::ResponseAction => "ResponseAction",
            Self::Scan => "Scan",
            Self::StillOpen => "StillOpen",
        }
    }
}

/// An earlier time the same exposure was open (`ExposurePeriod`), as ISO texts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Period {
    /// When it started.
    pub start: String,
    /// When it ended; none for one still open.
    pub end: Option<String>,
}

/// The window of the case's exposure (`ExposureWindow`), its times as ISO texts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// When Data Security found it: the first detection of this period.
    pub found_at: String,
    /// When it started.
    pub start: String,
    /// What says so.
    pub start_kind: WindowStartKind,
    /// The change that exposed it, as the log names it.
    pub start_operation: Option<String>,
    /// When it ended; none while it is open.
    pub end: Option<String>,
    /// What says so.
    pub end_kind: WindowEndKind,
    /// The change that closed it.
    pub end_operation: Option<String>,
    /// Whether it is still open.
    pub is_still_open: bool,
    /// How long it was open, in whole hours.
    pub hours: i64,
    /// And in whole days.
    pub days: i64,
    /// Earlier times the same exposure was open, oldest first.
    pub earlier_periods: Vec<Period>,
}

/// `toTime` of a time: its milliseconds.
pub fn time_of(at: Option<DateTime<Utc>>) -> Option<i64> {
    at.map(|at| at.timestamp_millis())
}

/// `toTime` of a text: its milliseconds, none for what is no time.
pub fn time_of_text(text: Option<&str>) -> Option<i64> {
    let text = text.filter(|text| !text.is_empty())?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.timestamp_millis())
}

/// `toIso`: `new Date(time).toISOString()`.
pub fn to_iso(time: i64) -> String {
    Utc.timestamp_millis_opt(time)
        .single()
        .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

/// A time an issue was open: none for an end still open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    /// When it opened.
    pub start: i64,
    /// When it closed.
    pub end: Option<i64>,
}

/// `getIssueOpenIntervals`: the times one issue was open, from its timeline (or its first and
/// last detection).
pub fn issue_open_intervals(issue: &IssueFacts, now: i64) -> Vec<Interval> {
    let mut entries: Vec<(IssueEvent, i64)> = issue
        .timeline
        .iter()
        .filter_map(|entry| entry.at.filter(|at| *at <= now).map(|at| (entry.event, at)))
        .collect();
    // A stable sort, as JavaScript's.
    entries.sort_by_key(|(_, at)| *at);
    let mut intervals: Vec<Interval> = Vec::new();
    let mut open_since: Option<i64> = issue.first_detected_at;
    for (event, at) in entries {
        if matches!(event, IssueEvent::Opened | IssueEvent::Reopened) {
            match open_since {
                None => open_since = Some(at),
                // The first detection, written again: the earlier of the two.
                Some(since) if event == IssueEvent::Opened => open_since = Some(since.min(at)),
                Some(_) => {}
            }
            continue;
        }
        if let Some(since) = open_since.filter(|since| at >= *since) {
            intervals.push(Interval {
                start: since,
                end: Some(at),
            });
            open_since = None;
        }
    }
    if let Some(since) = open_since {
        let end = issue
            .resolved_at
            .filter(|resolved| *resolved >= since && issue.status.as_deref() != Some("Open"));
        intervals.push(Interval { start: since, end });
    }
    intervals
}

/// `mergeIntervals`: the union of the case's issues' open times, oldest first.
fn merge_intervals(mut intervals: Vec<Interval>) -> Vec<Interval> {
    intervals.sort_by_key(|interval| interval.start);
    let mut merged: Vec<Interval> = Vec::new();
    for interval in intervals {
        if let Some(last) = merged.last_mut() {
            if last.end.is_none_or(|end| interval.start <= end) {
                last.end = match (last.end, interval.end) {
                    (Some(end), Some(other)) => Some(end.max(other)),
                    _ => None,
                };
                continue;
            }
        }
        merged.push(interval);
    }
    merged
}

/// What the window is worked out from (the arguments of `getExposureWindow`).
#[derive(Debug, Clone, Copy)]
pub struct WindowFacts<'a> {
    /// The case's exposure issues.
    pub issues: &'a [IssueFacts],
    /// The changes of the store's access, as the cloud's log recorded them.
    pub changes: &'a [StoreChange],
    /// Data Security's responses on the store.
    pub responses: &'a [ResponseEntry],
    /// When Data Security first saw the store.
    pub store_first_seen_at: Option<i64>,
    /// Now.
    pub now: i64,
}

/// `getExposureWindow`: the latest time the case's issues were open, merged, from the change that
/// exposed it to the one that closed it.
///
/// A change of the log starts the window only when it is proven to be the one that exposed the
/// store: it came before the scan that found it, no more than
/// [`EXPOSING_CHANGE_LOOKBACK_IN_DAYS`] before, after any earlier exposure ended, and after Data
/// Security first saw the store - so a scan before it saw the store closed. Otherwise the store
/// may have been open before anyone looked, and the window says "at least since" the first scan
/// that saw it exposed.
pub fn exposure_window(facts: &WindowFacts<'_>) -> Option<Window> {
    let periods = merge_intervals(
        facts
            .issues
            .iter()
            .flat_map(|issue| issue_open_intervals(issue, facts.now))
            .collect(),
    );
    let (current, earlier) = periods.split_last()?;
    let previous_end = earlier.last().and_then(|interval| interval.end);
    let found_at = current.start;
    let mut changes: Vec<(i64, &str, ChangeDirection)> = facts
        .changes
        .iter()
        .filter(|change| !change.failed)
        .filter_map(|change| {
            change
                .time
                .map(|time| (time, change.operation.as_str(), change.direction))
        })
        .collect();
    changes.sort_by_key(|(time, _, _)| *time);

    let exposing = changes
        .iter()
        .filter(|(time, _, direction)| {
            *direction != ChangeDirection::Closes
                && *time <= found_at
                && *time >= found_at - EXPOSING_CHANGE_LOOKBACK_IN_DAYS * DAY_IN_MS
                && previous_end.is_none_or(|end| *time > end)
                && facts.store_first_seen_at.is_some_and(|first| first < *time)
        })
        .next_back()
        .copied();

    let start = exposing.map_or(found_at, |(time, _, _)| time);
    let mut end = current.end;
    let mut end_kind = WindowEndKind::StillOpen;
    let mut end_operation: Option<String> = None;
    if let Some(resolved_at) = current.end {
        let mut responses: Vec<i64> = facts
            .responses
            .iter()
            .filter(|entry| entry.closes_exposure)
            .filter_map(|entry| entry.at)
            .filter(|time| *time >= start && *time <= resolved_at)
            .collect();
        responses.sort_unstable();
        let closing = changes
            .iter()
            .filter(|(time, _, direction)| {
                *direction != ChangeDirection::Opens && *time >= start && *time <= resolved_at
            })
            .next_back();
        if let Some(response) = responses.last() {
            end = Some(*response);
            end_kind = WindowEndKind::ResponseAction;
        } else if let Some((time, operation, _)) = closing {
            end = Some(*time);
            end_kind = WindowEndKind::Change;
            end_operation = Some((*operation).to_string());
        } else {
            end_kind = WindowEndKind::Scan;
        }
    }
    let until = end.unwrap_or(facts.now);
    let hours = ((until - start).div_euclid(HOUR_IN_MS)).max(0);
    Some(Window {
        found_at: to_iso(found_at),
        start: to_iso(start),
        start_kind: if exposing.is_some() {
            WindowStartKind::Change
        } else {
            WindowStartKind::FirstSeen
        },
        start_operation: exposing.map(|(_, operation, _)| operation.to_string()),
        end: end.map(to_iso),
        end_kind,
        end_operation,
        is_still_open: end.is_none(),
        hours,
        days: hours.div_euclid(24),
        earlier_periods: earlier
            .iter()
            .map(|interval| Period {
                start: to_iso(interval.start),
                end: interval.end.map(to_iso),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = HOUR_IN_MS;
    const DAY: i64 = DAY_IN_MS;
    /// 2026-12-01T00:00:00.000Z.
    const T0: i64 = 1_796_083_200_000;

    fn issue(
        first: i64,
        timeline: &[(IssueEvent, i64)],
        status: &str,
        resolved: Option<i64>,
    ) -> IssueFacts {
        IssueFacts {
            id: "i1".to_string(),
            check_id: "public-read".to_string(),
            status: Some(status.to_string()),
            first_detected_at: Some(first),
            resolved_at: resolved,
            timeline: timeline
                .iter()
                .map(|(event, at)| IssueEntry {
                    event: *event,
                    at: Some(*at),
                })
                .collect(),
            ..IssueFacts::default()
        }
    }

    fn change(time: i64, operation: &str) -> StoreChange {
        StoreChange {
            time: Some(time),
            operation: operation.to_string(),
            direction: exposure_change_direction(operation, None)
                .unwrap_or(ChangeDirection::Either),
            failed: false,
            made_by_one_uptime: false,
        }
    }

    #[test]
    fn a_change_moves_a_store_one_way_or_either_or_is_none_of_its_access() {
        assert_eq!(
            exposure_change_direction("s3:DeleteBucketPublicAccessBlock", None),
            Some(ChangeDirection::Opens)
        );
        assert_eq!(
            exposure_change_direction("s3:DeleteBucketPolicy", None),
            Some(ChangeDirection::Closes)
        );
        assert_eq!(
            exposure_change_direction("s3:PutBucketPolicy", None),
            Some(ChangeDirection::Either)
        );
        assert_eq!(
            exposure_change_direction("rds:ModifyDBSnapshotAttribute", Some(true)),
            Some(ChangeDirection::Opens)
        );
        assert_eq!(
            exposure_change_direction("rds:ModifyDBSnapshotAttribute", Some(false)),
            Some(ChangeDirection::Closes)
        );
        assert_eq!(
            exposure_change_direction("rds:ModifyDBSnapshotAttribute", None),
            Some(ChangeDirection::Either)
        );
        assert_eq!(exposure_change_direction("s3:GetObject", None), None);
        assert_eq!(exposure_change_operations().len(), 15);
    }

    #[test]
    fn an_issue_is_open_from_its_first_detection_to_each_resolution() {
        let opened = issue(
            T0,
            &[
                (IssueEvent::Opened, T0 + HOUR),
                (IssueEvent::Resolved, T0 + 2 * HOUR),
                (IssueEvent::Reopened, T0 + 3 * HOUR),
                // A line written in the future is not read.
                (IssueEvent::Resolved, T0 + 100 * DAY),
            ],
            "Open",
            None,
        );
        assert_eq!(
            issue_open_intervals(&opened, T0 + 10 * HOUR),
            vec![
                Interval {
                    start: T0,
                    end: Some(T0 + 2 * HOUR)
                },
                Interval {
                    start: T0 + 3 * HOUR,
                    end: None
                }
            ]
        );
        // Resolved, with no line saying so: its resolution ends it.
        let resolved = issue(T0, &[], "Resolved", Some(T0 + 5 * HOUR));
        assert_eq!(
            issue_open_intervals(&resolved, T0 + 10 * HOUR),
            vec![Interval {
                start: T0,
                end: Some(T0 + 5 * HOUR)
            }]
        );
        // An open issue's old resolution does not end it.
        let open = issue(T0, &[], "Open", Some(T0 + 5 * HOUR));
        assert_eq!(
            issue_open_intervals(&open, T0 + 10 * HOUR),
            vec![Interval {
                start: T0,
                end: None
            }]
        );
    }

    #[test]
    fn the_window_starts_at_the_change_that_exposed_the_store_and_ends_at_the_response() {
        let found = T0 + 10 * DAY;
        let issues = [issue(found, &[], "Resolved", Some(found + 3 * DAY))];
        let changes = [
            // Before Data Security first saw the store: not proven to be it.
            change(T0, "s3:DeleteBucketPublicAccessBlock"),
            change(found - 2 * DAY, "s3:PutBucketPolicy"),
            change(found + DAY, "s3:DeleteBucketPolicy"),
        ];
        let responses = [ResponseEntry {
            at: Some(found + 2 * DAY),
            closes_exposure: true,
        }];
        let window = exposure_window(&WindowFacts {
            issues: &issues,
            changes: &changes,
            responses: &responses,
            store_first_seen_at: Some(T0 + DAY),
            now: found + 5 * DAY,
        });
        assert_eq!(
            window,
            Some(Window {
                found_at: to_iso(found),
                start: to_iso(found - 2 * DAY),
                start_kind: WindowStartKind::Change,
                start_operation: Some("s3:PutBucketPolicy".to_string()),
                end: Some(to_iso(found + 2 * DAY)),
                end_kind: WindowEndKind::ResponseAction,
                end_operation: None,
                is_still_open: false,
                hours: 96,
                days: 4,
                earlier_periods: Vec::new(),
            })
        );
        // With no response, the change that closed it ends it; with neither, the scan.
        let window = exposure_window(&WindowFacts {
            issues: &issues,
            changes: &changes,
            responses: &[],
            store_first_seen_at: Some(T0 + DAY),
            now: found + 5 * DAY,
        });
        assert_eq!(
            window
                .as_ref()
                .map(|window| (window.end_kind, window.end_operation.clone())),
            Some((
                WindowEndKind::Change,
                Some("s3:DeleteBucketPolicy".to_string())
            ))
        );
        let window = exposure_window(&WindowFacts {
            issues: &issues,
            changes: &changes[..2],
            responses: &[],
            store_first_seen_at: None,
            now: found + 5 * DAY,
        });
        assert_eq!(
            window
                .as_ref()
                .map(|window| (window.start_kind, window.end_kind, window.hours)),
            Some((WindowStartKind::FirstSeen, WindowEndKind::Scan, 72))
        );
    }

    #[test]
    fn a_window_still_open_counts_to_now_and_keeps_its_earlier_periods() -> Result<(), String> {
        let issues = [
            issue(T0, &[], "Resolved", Some(T0 + DAY)),
            issue(T0 + 5 * DAY, &[], "Open", None),
        ];
        let window = exposure_window(&WindowFacts {
            issues: &issues,
            changes: &[change(T0 + 2 * DAY, "s3:PutBucketAcl")],
            responses: &[],
            store_first_seen_at: Some(T0 - DAY),
            now: T0 + 6 * DAY + HOUR,
        });
        let window = window.ok_or("the issues were open")?;
        assert!(window.is_still_open);
        assert_eq!(window.end_kind, WindowEndKind::StillOpen);
        // The change came after the earlier exposure ended, and before this one was found.
        assert_eq!(window.start_kind, WindowStartKind::Change);
        assert_eq!(window.hours, 4 * 24 + 1);
        assert_eq!(
            window.earlier_periods,
            vec![Period {
                start: to_iso(T0),
                end: Some(to_iso(T0 + DAY))
            }]
        );
        // No issue was ever open: no window.
        let none = WindowFacts {
            issues: &[],
            changes: &[],
            responses: &[],
            store_first_seen_at: None,
            now: T0,
        };
        assert_eq!(exposure_window(&none), None);
        assert_eq!(to_iso(T0), "2026-12-01T00:00:00.000Z");
        Ok(())
    }
}
