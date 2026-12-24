//! A filter that has no series of its own - what a page says, a header, an expression, a
//! timeout - judged over a window: each check keeps whether it matched, and the window is read
//! back from that (`CriteriaFilterMatchHistory.ts`).

use super::checks::{CheckJudgement, CheckMatch, CheckQuery, JudgedCheck};
use super::counted_checks::{count_checks, MATCHED};
use super::window_options::{
    describe_minutes, filter_label, FilterWindow, NoDataPolicy, OverTimeType,
};
use super::CRITERIA_FILTER_MATCH_METRIC_NAME;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{Map, Value};

/// How many times longer than usual two checks are apart when the monitor was not checked in
/// between: paused, or its probe down (`GAP_IN_CHECKS_FACTOR`).
const GAP_IN_CHECKS_FACTOR: f64 = 2.5;

/// How much of the time between two checks a run of matches may be short of the window by:
/// checks are made a little early or late (`RUN_START_ALLOWANCE_FACTOR`).
const RUN_START_ALLOWANCE_FACTOR: f64 = 0.25;

/// How long before a stored check's own time its row may have been written, in ms
/// (`STORED_CHECK_ROW_ALLOWANCE_MS`).
const STORED_CHECK_ROW_ALLOWANCE_MS: i64 = 2_000;

/// A check, and whether it matched.
#[derive(Debug, Clone, Copy)]
struct Check {
    at: DateTime<Utc>,
    matched: bool,
}

/// What a run of matches begins after.
#[derive(Debug, Clone, Copy, PartialEq)]
enum RunStart {
    /// A check that did not match.
    NotMatched,
    /// This many ms without a check.
    Gap(i64),
    /// The first check there is.
    FirstCheck,
}

/// Judges `filter` over the checks of its window: every one of them matched for the whole of
/// it, or any did. `this_check` is what the filter made of the check being judged.
pub(crate) async fn judge_match_history(
    check: &JudgedCheck<'_>,
    filter: &Map<String, Value>,
    window: FilterWindow,
    this_check: CheckMatch<'_>,
) -> CheckJudgement {
    let label = filter_label(filter);
    let matched = this_check.matched;
    let window_name = describe_minutes(window.minutes);
    let any_value = window.kind == Some(OverTimeType::AnyValue);
    let scheduled_interval_ms = check.scheduled_interval_ms();

    // A check just made says enough where it settles the window.
    let age_ms = (check.now - check.checked_at).num_milliseconds() as f64;
    let is_recent = !check.is_stored
        || scheduled_interval_ms
            .is_some_and(|interval_ms| age_ms <= GAP_IN_CHECKS_FACTOR * interval_ms as f64);
    if is_recent && any_value && matched {
        return CheckJudgement::met(format!(
            "{label} matched on this check (Any Value over the last {window_name})."
        ));
    }
    if is_recent && !any_value && !matched {
        return CheckJudgement::not_met(format!(
            "{label} did not match on this check, so it has not matched on every check over the last {window_name}."
        ));
    }

    // Far enough back to see what a run that fills the window began after.
    let look_back_ms = 2.0
        * scheduled_interval_ms.map_or(window.length_ms() as f64, |interval_ms| {
            GAP_IN_CHECKS_FACTOR * interval_ms as f64
        });
    let read_from = check.now - window.length() - ChronoDuration::milliseconds(look_back_ms as i64);
    let attributes = check.attributes_of(Some(this_check), None);
    let query = CheckQuery {
        from: read_from,
        step_scope: None,
        ..check.query(CRITERIA_FILTER_MATCH_METRIC_NAME, window, &attributes)
    };
    let mut checks: Vec<Check> = match check.reader.read_checks(&query).await {
        Ok(samples) => samples
            .into_iter()
            .map(|sample| Check {
                at: sample.time,
                matched: MATCHED.is_met(sample.value),
            })
            .collect(),
        Err(error) => {
            check.warn_unread(CRITERIA_FILTER_MATCH_METRIC_NAME, &error);
            return CheckJudgement::unread(format!(
                "The checks of the last {window_name} could not be read, so {label} was not judged over them."
            ));
        }
    };

    // This check is in the history once it has been judged: now, or when it was stored.
    let row_allowance = ChronoDuration::milliseconds(STORED_CHECK_ROW_ALLOWANCE_MS);
    let is_kept = check.is_stored
        && checks
            .iter()
            .any(|kept| kept.at >= check.checked_at - row_allowance);
    let adds_this_check = !is_kept && check.checked_at >= read_from;
    if adds_this_check {
        checks.push(Check {
            at: check.checked_at,
            matched,
        });
    }
    checks.sort_by_key(|check| check.at);
    let Some(newest) = checks.last().copied() else {
        return apply_no_data_policy(
            window,
            format!("{label} has no checks over the last {window_name}, so it was not judged."),
            format!(
                "{label} has no checks over the last {window_name}, and its If No Data setting is Trigger."
            ),
        );
    };

    let interval_ms = scheduled_interval_ms.or_else(|| typical_gap_ms(&checks));
    let gap_ms = interval_ms.map(|interval_ms| GAP_IN_CHECKS_FACTOR * interval_ms as f64);
    let since_newest_ms = (check.now - newest.at).num_milliseconds();
    if gap_ms.is_some_and(|gap_ms| since_newest_ms as f64 > gap_ms) {
        let silence = describe_duration(since_newest_ms);
        return apply_no_data_policy(
            window,
            format!(
                "{label} has not been checked for {silence}, so it was not judged over the last {window_name}."
            ),
            format!(
                "{label} has not been checked for {silence}, and its If No Data setting is Trigger."
            ),
        );
    }

    // The window ends at the newest check: what came after it is not known yet.
    let window_start = newest.at - window.length();
    let in_window = || checks.iter().filter(|check| check.at >= window_start);
    let check_count = in_window().count() as u64;
    let match_count = in_window().filter(|check| check.matched).count() as u64;
    let all_checks = count_checks(check_count);

    if any_value {
        if match_count == 0 {
            let checks = match check_count {
                1 => "the only check".to_string(),
                _ => format!("any of the {all_checks}"),
            };
            return CheckJudgement::not_met(format!(
                "{label} did not match on {checks} over the last {window_name}."
            ));
        }
        let is_newest = adds_this_check && newest.at == check.checked_at;
        let not_on_this_one = if is_newest && !newest.matched {
            ", though not on this one"
        } else {
            ""
        };
        return CheckJudgement::met(format!(
            "{label} matched on {match_count} of the {all_checks} over the last {window_name}{not_on_this_one}."
        ));
    }

    let every_check_matched = match_count == check_count;
    if !every_check_matched && !newest.matched {
        return CheckJudgement::not_met(format!(
            "{label} matched on {match_count} of the {all_checks} over the last {window_name}; All Values needs every check."
        ));
    }

    let (run, run_start) = newest_run(&checks, gap_ms);
    let lasted_ms = run
        .first()
        .map_or(0, |first| (newest.at - first.at).num_milliseconds());
    let window_ms = window.length_ms() as f64;
    let allowance_ms = interval_ms.map_or(0.0, |interval_ms| {
        RUN_START_ALLOWANCE_FACTOR * window_ms.min(interval_ms as f64)
    });
    if every_check_matched && lasted_ms as f64 >= window_ms - allowance_ms {
        return CheckJudgement::met(format!(
            "{label} matched on every check over the last {window_name} ({all_checks})."
        ));
    }

    let since_gap = match run_start {
        RunStart::Gap(gap_ms) => format!(" since a {} gap in its checks", describe_gap(gap_ms)),
        _ => String::new(),
    };
    let so_far = match run.len() {
        1 if since_gap.is_empty() => format!("{label} has matched on 1 check so far"),
        1 => format!("{label} has matched on 1 check{since_gap}"),
        count => format!(
            "{label} has matched on every check for {} ({}){since_gap}",
            describe_duration(lasted_ms),
            count_checks(count as u64)
        ),
    };
    let waiting = format!(
        "{so_far}; All Values waits until it has matched on every check for {window_name}."
    );
    // A check that did not match is no missing data.
    if run_start == RunStart::NotMatched || !every_check_matched {
        return CheckJudgement::not_met(waiting);
    }
    apply_no_data_policy(
        window,
        waiting,
        format!("{so_far}, not yet for {window_name}, and its If No Data setting is Trigger."),
    )
}

/// The checks up to the newest one that all matched, none further from the next than `gap_ms`,
/// and what came before them.
fn newest_run(checks: &[Check], gap_ms: Option<f64>) -> (&[Check], RunStart) {
    let mut start = checks.len().saturating_sub(1);
    while start > 0 {
        let (before, first) = (checks[start - 1], checks[start]);
        let apart_ms = (first.at - before.at).num_milliseconds();
        if gap_ms.is_some_and(|gap_ms| apart_ms as f64 > gap_ms) {
            return (&checks[start..], RunStart::Gap(apart_ms));
        }
        if !before.matched {
            return (&checks[start..], RunStart::NotMatched);
        }
        start -= 1;
    }
    (checks, RunStart::FirstCheck)
}

/// How far apart the checks usually are, in ms: the lower middle of the times between them.
fn typical_gap_ms(checks: &[Check]) -> Option<i64> {
    let mut gaps: Vec<i64> = checks
        .windows(2)
        .map(|pair| (pair[1].at - pair[0].at).num_milliseconds())
        .filter(|gap_ms| *gap_ms > 0)
        .collect();
    gaps.sort_unstable();
    gaps.get(gaps.len().saturating_sub(1) / 2).copied()
}

/// What the filter's If No Data setting makes of a window it cannot be judged over: only
/// Trigger matches.
fn apply_no_data_policy(
    window: FilterWindow,
    waiting: String,
    triggered: String,
) -> CheckJudgement {
    if window.no_data == NoDataPolicy::Trigger {
        CheckJudgement::met(triggered)
    } else {
        CheckJudgement::not_met(waiting)
    }
}

fn describe_duration(milliseconds: i64) -> String {
    match milliseconds.div_euclid(60_000) {
        ..=0 => "less than a minute".to_string(),
        1 => "1 minute".to_string(),
        minutes => format!("{minutes} minutes"),
    }
}

fn describe_gap(milliseconds: i64) -> String {
    match milliseconds / 60_000 {
        0 => format!("{}-second", (milliseconds / 1000).max(1)),
        minutes => format!("{minutes}-minute"),
    }
}
