//! Which series a monitor is off its default status for, and which of its criteria wait for them
//! (`GroupedMonitorRecovery.judge`, `MonitorCriteriaEvaluator.applyGroupedRecoveryRule`).
//!
//! A monitor that judges each of its series has one status. One full disk takes it offline, and
//! the disks that were never near full meet the criteria that brings it back on every check. So
//! that criteria waits for the series that met one of a problem. Such a series is behind the
//! status until it meets a criteria that brings the monitor back, or the recovery condition of
//! the one it met, or is gone from a check that read others. The other series count neither way.
//! While no criteria sets the status, the series that are still behind it keep it.
//!
//! A series that has gone silent is not let go like one that is over ([`super::silent`]), whichever
//! criteria its monitor has.
//!
//! Beyond Node: a criteria with a recovery condition of its own remembers its series also when no
//! other criteria brings the monitor back, and a check that could not read a single disk or port
//! leaves the status as it is. A server or device is behind the status itself too, beside its
//! parts, once it meets what a criteria asks of it: the use of its processor, or its packet loss.
//! It is until it meets what a criteria that brings the monitor back asks of it.

use super::silent::{silent_behind_status, silent_by_fingerprint};
use super::*;
use crate::criteria::recovery::{may_wait_for_series, names_of_series, role_of, CriteriaRole};
use crate::retry_hints::has_recovery_condition;
use std::collections::BTreeSet;

/// How many series behind a status are remembered (`MAX_SERIES_BEHIND_STATUS`).
pub(super) const MAX_SERIES_BEHIND_STATUS: usize = 10_000;

/// The series each of `criteria` was judged on; `None` for one that was judged on the check as a
/// whole, and so waits for none.
pub(super) type JudgedOn<'a> = &'a dyn Fn(&Map<String, Value>) -> Option<Vec<SeriesOfCheck>>;

/// What a check leaves of the series behind the status of its monitor.
#[derive(Debug, Default)]
pub(super) struct BehindStatus {
    /// Those that keep it, while no criteria sets one.
    pub(super) keeping: Vec<SeriesOfCheck>,
    /// Those the next check waits for; `None` when no list is kept.
    pub(super) after: Option<Vec<String>>,
}

/// Applies the rule once every criteria is judged: a criteria that only brings the monitor back
/// and has to wait is not met, and says for which series.
pub(super) fn wait_for_series_behind_status(
    input: &PerSeriesStepInput<'_>,
    criteria: &mut [CriteriaOverSeries<'_>],
    judged_on: JudgedOn<'_>,
) -> BehindStatus {
    let default = default_status(input);
    let itself = Itself::of(input, criteria, default.as_deref());
    itself.hold_back(criteria, default.as_deref());
    let mut behind = wait_for_series(input, criteria, judged_on);

    let sets_status = sets_status(criteria);
    let sets_status = sets_status.map(|judged| role_of(judged.criteria, default.as_deref()));
    if sets_status.is_none() && itself.keeps_status() {
        let itself = SeriesOfCheck::unread(WHOLE_MONITOR_FINGERPRINT);
        behind.keeping.push(itself);
    }
    let is_behind = itself.is_behind(sets_status);
    if itself.was_behind || is_behind {
        let after = behind.after.get_or_insert_default();
        after.extend(is_behind.then(|| WHOLE_MONITOR_FINGERPRINT.to_string()));
    }
    behind
}

/// How a server or device itself stands to the status of its monitor, beside its parts. It is
/// among those behind the status under the fingerprint of the whole monitor, which stands for no
/// series.
struct Itself {
    was_behind: bool,
    /// Whether it meets a criteria of a problem, and one waits for it to be over.
    is_problem: bool,
    /// Whether it met the recovery condition of the criteria that held it.
    has_recovered: bool,
    /// Whether it meets what a criteria that brings the monitor back asks of it; `None` when none
    /// asks anything of it.
    is_back: Option<bool>,
}

impl Itself {
    fn of(
        input: &PerSeriesStepInput<'_>,
        criteria: &[CriteriaOverSeries<'_>],
        default: Option<&str>,
    ) -> Self {
        let whole = WHOLE_MONITOR_FINGERPRINT;
        let with_role = |role| {
            let judged = criteria.iter();
            judged.filter(move |judged| role_of(judged.criteria, default) == role)
        };
        let before = input.ctx.criteria_in_effect;
        let is_problem = with_role(CriteriaRole::Problem)
            .filter(|judged| judged.is_met_by_itself.is_some())
            .any(|judged| judged.hits.iter().any(|hit| hit.fingerprint == whole));
        let kind = input.ctx.monitor.monitor_type;
        Self {
            was_behind: before.is_some_and(|before| before.series_behind_status().contains(whole)),
            is_problem: is_problem && may_wait_for_series(kind, input.step, default),
            has_recovered: criteria
                .iter()
                .any(|judged| judged.recovered.iter().any(|one| one == whole)),
            is_back: with_role(CriteriaRole::Recovery)
                .filter_map(|judged| judged.is_met_by_itself)
                .reduce(|is_back, is_met| is_back || is_met),
        }
    }

    /// Whether a criteria that brings the monitor back waits for it, when it asks something of it.
    fn is_awaited(&self) -> bool {
        (self.was_behind || self.is_problem) && !self.has_recovered
    }

    /// Lets no criteria bring the monitor back that asks something of it which it does not meet,
    /// whatever its parts make of the criteria.
    fn hold_back(&self, criteria: &mut [CriteriaOverSeries<'_>], default: Option<&str>) {
        if !self.is_awaited() {
            return;
        }
        for judged in criteria {
            let waits = judged.is_met_by_itself == Some(false) && judged.is_met();
            if waits && role_of(judged.criteria, default) == CriteriaRole::Recovery {
                let itself = SeriesOfCheck::unread(WHOLE_MONITOR_FINGERPRINT);
                judged.waits = Some(describe_waiting(&[itself]));
            }
        }
    }

    fn keeps_status(&self) -> bool {
        self.is_awaited() && self.is_back == Some(false)
    }

    /// Whether the next check waits for it, by what sets the status on this one.
    fn is_behind(&self, sets_status: Option<CriteriaRole>) -> bool {
        self.is_problem || (sets_status != Some(CriteriaRole::Recovery) && self.keeps_status())
    }
}

/// The criteria that sets the monitor's status.
fn sets_status<'a, 'b>(
    criteria: &'a [CriteriaOverSeries<'b>],
) -> Option<&'a CriteriaOverSeries<'b>> {
    criteria
        .iter()
        .find(|judged| judged.stands() && changes_monitor_status(judged.criteria))
}

/// The rule for the series, which on a server or device are its parts.
fn wait_for_series(
    input: &PerSeriesStepInput<'_>,
    criteria: &mut [CriteriaOverSeries<'_>],
    judged_on: JudgedOn<'_>,
) -> BehindStatus {
    let default = default_status(input);
    let role = |judged: &CriteriaOverSeries<'_>| role_of(judged.criteria, default.as_deref());
    let problems: HashSet<String> = criteria
        .iter()
        .filter(|judged| role(judged) == CriteriaRole::Problem)
        .flat_map(|judged| &judged.hits)
        .map(|hit| hit.fingerprint.clone())
        .filter(|fingerprint| is_series(fingerprint))
        .collect();
    let nothing = HashSet::new();
    let before = input.ctx.criteria_in_effect;
    let before = before.map_or(&nothing, CriteriaInEffect::series_behind_status);
    let silent = silent_behind_status(input, criteria);
    if problems.is_empty() && before.is_empty() && silent.is_empty() {
        return BehindStatus::default();
    }

    let bring_back: Vec<(usize, Vec<SeriesOfCheck>)> = criteria
        .iter()
        .enumerate()
        .filter(|(_, judged)| role(judged) == CriteriaRole::Recovery && !judged.id.is_empty())
        .filter_map(|(at, judged)| Some((at, judged_on(judged.criteria)?)))
        .collect();
    // A criteria with a recovery condition of its own holds the series it set the status for.
    let holds_series = |judged: &CriteriaOverSeries<'_>| {
        role(judged) == CriteriaRole::Problem && has_recovery_condition(judged.criteria)
    };
    let reads_metrics = is_metric_backed_monitor_type(input.ctx.monitor.monitor_type);
    if bring_back.is_empty() && !reads_metrics && !criteria.iter().any(holds_series) {
        return BehindStatus::default();
    }

    let recoveries: Vec<Recovery> = bring_back
        .iter()
        .map(|(at, read)| Recovery {
            judged: read.iter().map(|one| one.fingerprint.clone()).collect(),
            met: criteria[*at]
                .hits
                .iter()
                .map(|hit| hit.fingerprint.clone())
                .collect(),
        })
        .collect();
    let recovered = criteria.iter().flat_map(|judged| &judged.recovered);
    let recovered: HashSet<String> = recovered.cloned().collect();
    let mut read = criteria.iter().filter_map(|one| judged_on(one.criteria));
    // Each of these lists has every series of the check, and one is in `recoveries` already.
    let is_unknown = reads_metrics && bring_back.is_empty();
    let found = Found {
        problems: &problems,
        recovered: &recovered,
        silent: &silent,
        is_any_read: is_unknown && read.any(|read| !read.is_empty()),
    };
    let judgement = judge(before, &recoveries, &found);

    let mut names = silent_by_fingerprint(input);
    for ((at, read), waiting) in bring_back.into_iter().zip(&judgement.waiting_for) {
        names.extend(read.into_iter().map(|one| (one.fingerprint.clone(), one)));
        let judged = &mut criteria[at];
        if judged.is_met() && !waiting.is_empty() {
            let waiting: Vec<SeriesOfCheck> = waiting
                .iter()
                .filter_map(|one| names.get(one).cloned())
                .collect();
            judged.waits = Some(describe_waiting(&waiting));
        }
    }

    let mut after = judgement.after;
    let Some(sets_status) = sets_status(criteria).map(role) else {
        let keeping = judgement.keeping.iter();
        let mut keeping: Vec<_> = keeping.filter_map(|one| names.remove(one)).collect();
        if has_read_no_part(input, criteria, judged_on) {
            keeping = after.iter().map(|one| SeriesOfCheck::unread(one)).collect();
        }
        return BehindStatus {
            keeping,
            after: Some(after),
        };
    };
    if sets_status == CriteriaRole::Recovery {
        // The monitor is back. Behind its status is only what still meets a criteria of a
        // problem further down.
        after.retain(|one| problems.contains(one));
    }
    BehindStatus {
        keeping: Vec::new(),
        after: Some(after),
    }
}

/// Whether the disks or ports of a machine were not read. They are still there, and as they were.
/// A query that finds no series is another matter: it has found that nothing is wrong.
fn has_read_no_part(
    input: &PerSeriesStepInput<'_>,
    criteria: &[CriteriaOverSeries<'_>],
    judged_on: JudgedOn<'_>,
) -> bool {
    let monitor_type = input.ctx.monitor.monitor_type;
    matches!(
        monitor_type,
        monitor_type::SERVER | monitor_type::NETWORK_DEVICE
    ) && criteria
        .iter()
        .filter_map(|judged| judged_on(judged.criteria))
        .all(|read| read.is_empty())
}

/// Whether a fingerprint is of a series. The monitor as a whole is none.
fn is_series(fingerprint: &str) -> bool {
    !fingerprint.is_empty() && fingerprint != WHOLE_MONITOR_FINGERPRINT
}

fn describe_waiting(waiting: &[SeriesOfCheck]) -> String {
    let names = names_of_series(waiting);
    let met = if waiting.len() == 1 {
        format!("{names} met a criteria that changed the monitor's status and has not met this one since.")
    } else {
        format!(
            "{} series met a criteria that changed the monitor's status and have not met this one since ({names}).",
            waiting.len()
        )
    };
    format!("Criteria was not met: {met} A grouped monitor comes back only once every such series meets this criteria, whatever the other series do, so it keeps its status meanwhile.")
}

/// A criteria that only brings the monitor back, by the fingerprints of the series.
struct Recovery {
    judged: HashSet<String>,
    met: HashSet<String>,
}

struct Judgement {
    /// The series each of the criteria waits for.
    waiting_for: Vec<Vec<String>>,
    keeping: Vec<String>,
    after: Vec<String>,
}

/// What a check found of its series, by their fingerprints.
struct Found<'a> {
    /// Those that met a criteria of a problem.
    problems: &'a HashSet<String>,
    /// Those that met the recovery condition of the criteria that held them.
    recovered: &'a HashSet<String>,
    /// Those that have gone silent, and that the monitor has its status from.
    silent: &'a HashSet<String>,
    /// Whether it is known to have read any, when no criteria brings the monitor back.
    is_any_read: bool,
}

/// `before` are the series behind the status before the check. One that has gone silent meets
/// nothing, whatever a criteria makes of its silence.
fn judge(before: &HashSet<String>, recoveries: &[Recovery], found: &Found<'_>) -> Judgement {
    let Found {
        problems,
        recovered,
        silent,
        is_any_read,
    } = *found;
    let behind = before.iter().chain(problems).chain(silent);
    let behind: BTreeSet<&String> = behind.filter(|one| is_series(one)).collect();
    let awaited_by = |recovery: &Recovery| -> Vec<String> {
        let is_awaited = |one: &&&String| {
            silent.contains(**one)
                || (recovery.judged.contains(**one)
                    && !recovery.met.contains(**one)
                    && !recovered.contains(**one))
        };
        let awaited = behind.iter().filter(is_awaited);
        awaited.map(ToString::to_string).collect()
    };
    let is_let_go = |one: &String| {
        !silent.contains(one)
            && (recovered.contains(one)
                || recoveries.iter().any(|recovery| recovery.met.contains(one))
                || !recoveries
                    .iter()
                    .any(|recovery| recovery.judged.contains(one)))
    };
    // A check that read no series says nothing of those behind the status.
    let has_read_any = is_any_read
        || recovered.iter().chain(problems).any(|one| is_series(one))
        || recoveries
            .iter()
            .any(|recovery| !recovery.judged.is_empty());
    let stays = |one: &&&String| !has_read_any || problems.contains(**one) || !is_let_go(one);
    Judgement {
        waiting_for: recoveries.iter().map(awaited_by).collect(),
        keeping: behind
            .iter()
            .filter(|one| !is_let_go(one))
            .map(ToString::to_string)
            .collect(),
        after: behind
            .iter()
            .filter(stays)
            .take(MAX_SERIES_BEHIND_STATUS)
            .map(ToString::to_string)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::items;

    /// Checks as they come one after the other, with what Node's `GroupedMonitorRecovery` makes
    /// of each.
    const NODE: &str = include_str!("../../../tests/fixtures/node_series_behind_status.json");

    fn series(of: Option<&Value>) -> HashSet<String> {
        let named = items(of).iter().filter_map(Value::as_str);
        named.map(str::to_string).collect()
    }

    #[test]
    fn a_check_leaves_the_series_behind_the_status_that_node_leaves(
    ) -> Result<(), serde_json::Error> {
        let checks: Vec<Value> = serde_json::from_str(NODE)?;
        assert_eq!(checks.len(), 240);
        for check in &checks {
            let recoveries = items(check.get("recoveries")).iter();
            let recoveries: Vec<Recovery> = recoveries
                .map(|criteria| Recovery {
                    judged: series(criteria.get(0)),
                    met: series(criteria.get(1)),
                })
                .collect();
            let found = Found {
                problems: &series(check.get("problems")),
                recovered: &series(check.get("recovered")),
                silent: &HashSet::new(),
                is_any_read: false,
            };
            let judged = judge(&series(check.get("before")), &recoveries, &found);
            for (what, judged) in [
                ("waitingFor", json!(judged.waiting_for)),
                ("keeping", json!(judged.keeping)),
                ("after", json!(judged.after)),
            ] {
                assert_eq!(judged, check[what], "{what}: {check}");
            }
        }
        Ok(())
    }
}
