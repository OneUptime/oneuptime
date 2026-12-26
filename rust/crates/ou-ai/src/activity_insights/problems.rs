//! The problems of a page: the incidents and alerts of its window, grouped by what raised them.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDate, Timelike, Utc};
use ou_markdown::series_labels::{display_labels, label_priority, normalize_key};
use ou_workflow::builder::locale_compare;
use serde_json::{Map, Value};

use super::answer::{
    CountedPart, Finding, Hotspot, Part, Problem, ProblemFixes, TimeOfDay, Verdicts,
};
use super::{has_completed, window_start, Fix, Input, Investigation, Scope, Subject, MAX_PROBLEMS};
use crate::auto_remediation::suggestion::{SuggestionStatus, VerificationStatus};

/// How many days are "this week", which the week before is compared with.
const RECENT_DAYS: i64 = 7;

/// How often a problem has to come up to be a recurring one.
const RECURRING_MIN: usize = 2;

/// The most parts a problem names.
const MAX_PARTS_OF_A_PROBLEM: usize = 3;

/// Labels that say how something is, and not what.
const QUALIFIERS: [&str; 13] = [
    "state",
    "status",
    "direction",
    "cpu",
    "type",
    "effective",
    "power_state",
    "disk_state",
    "disk_type",
    "cpu_state",
    "cpu_reservation_type",
    "pve.type",
    "pve.scope",
];

/// From this rank on, a label is an id that names nothing to a person ([`label_priority`]).
const ID_PRIORITY: i32 = 90;

/// The longest stretch of hours that is a time of the day.
const STRETCH_HOURS: u32 = 3;
const HOURS_IN_A_DAY: u32 = 24;

/// Fewer times, or fewer days, tell no time of the day.
const MIN_TIMES: usize = 5;
const MIN_DAYS: usize = 3;

/// How much of its days, and of its times, have to fall in the stretch.
const MIN_PERCENT_OF_DAYS: usize = 75;
const MIN_PERCENT_OF_TIMES: usize = 60;

/// The window of a page, sorted and with what came up in it.
pub(super) struct Window<'a> {
    pub(super) input: &'a Input,
    pub(super) start: DateTime<Utc>,
    /// The investigations of the window, newest first.
    pub(super) runs: Vec<&'a Investigation>,
    /// The fixes of the window, newest first.
    pub(super) fixes: Vec<&'a Fix>,
    /// What came up in the window, newest first.
    pub(super) occurrences: Vec<Occurrence<'a>>,
}

/// An incident or an alert that came up.
pub(super) struct Occurrence<'a> {
    pub(super) subject: &'a Subject,
    pub(super) at: DateTime<Utc>,
    pub(super) problem_key: String,
    /// The parts of the scope it is about, the one that says most first.
    pub(super) parts: Vec<Part>,
}

/// The investigations of one problem, newest first, and all of its occurrences.
pub(super) struct Group<'g, 'a> {
    pub(super) key: String,
    pub(super) runs: Vec<(&'a Investigation, &'a Subject)>,
    occurrences: Vec<&'g Occurrence<'a>>,
}

/// A problem, and what it was read from.
pub(super) struct BuiltProblem<'g> {
    pub(super) problem: Problem,
    pub(super) occurrences: Vec<&'g Occurrence<'g>>,
    /// The incident or alert whose investigation found what the problem says.
    pub(super) found_in: Option<&'g Subject>,
}

/// The investigations whose reports are worth reading for a page: of each problem it lists, the
/// newest one that completed, unless its finding and its next step are known.
pub fn runs_needing_report(input: &Input) -> Vec<String> {
    let window = Window::of(input);
    let listed = window.groups().into_iter().take(MAX_PROBLEMS);
    listed
        .filter_map(|group| {
            let mut runs = group.runs.into_iter().map(|(run, _)| run);
            runs.find(|run| has_completed(run.status.as_deref()))
        })
        .filter(|run| found(run).is_none() || said(run.next_step.as_deref()).is_none())
        .map(|run| run.ai_run_id.clone())
        .collect()
}

/// A text that says something, without the space around it.
fn said(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// What an investigation found, and where it says so.
fn found(run: &Investigation) -> Option<(&str, &'static str)> {
    let tldr = said(run.tldr.as_deref()).map(|text| (text, "tldr"));
    tldr.or_else(|| Some((said(run.report_summary.as_deref())?, "report")))
}

impl<'a> Window<'a> {
    pub(super) fn of(input: &'a Input) -> Self {
        let start = window_start(input.now);
        let is_counted = |run: &&Investigation| {
            let subject = run.subject_id.as_ref();
            run.created_at >= start && subject.is_none_or(|id| input.subjects.contains_key(id))
        };
        let mut runs: Vec<&Investigation> =
            input.investigations.iter().filter(is_counted).collect();
        runs.sort_by_key(|run| Reverse(run.created_at));
        let in_window = input.fixes.iter().filter(|fix| fix.created_at >= start);
        let mut fixes: Vec<&Fix> = in_window.collect();
        fixes.sort_by_key(|fix| Reverse(fix.created_at));
        Self {
            occurrences: occurrences(input, start, &runs),
            input,
            start,
            runs,
            fixes,
        }
    }

    /// The problems with an investigation, the most frequent first; of those as frequent, the
    /// most investigated, then the one investigated last.
    pub(super) fn groups(&self) -> Vec<Group<'_, 'a>> {
        let mut runs: BTreeMap<String, Vec<(&Investigation, &Subject)>> = BTreeMap::new();
        for run in self.runs.iter().copied() {
            if let Some(subject) = self.input.subject_of(run) {
                runs.entry(problem_key(subject))
                    .or_default()
                    .push((run, subject));
            }
        }
        let mut occurrences: HashMap<&str, Vec<&Occurrence<'_>>> = HashMap::new();
        for occurrence in &self.occurrences {
            let of_problem = occurrences.entry(&occurrence.problem_key).or_default();
            of_problem.push(occurrence);
        }
        let mut groups: Vec<Group<'_, '_>> = runs
            .into_iter()
            .map(|(key, runs)| Group {
                occurrences: occurrences.remove(key.as_str()).unwrap_or_default(),
                key,
                runs,
            })
            .collect();
        groups.sort_by_key(|group| {
            let newest = group.runs.first().map(|(run, _)| run.created_at);
            Reverse((group.occurrences.len(), group.runs.len(), newest))
        });
        groups
    }

    /// The problems in the order of [`Self::groups`].
    pub(super) fn problems(&self) -> Vec<BuiltProblem<'_>> {
        let groups = self.groups().into_iter();
        groups.filter_map(|group| self.problem(group)).collect()
    }

    fn problem<'g>(&'g self, group: Group<'g, 'a>) -> Option<BuiltProblem<'g>> {
        let (latest, subject) = *group.runs.first()?;
        let (oldest, _) = *group.runs.last()?;
        let investigated: HashSet<&str> = group.runs.iter().map(|(_, of)| of.id.as_str()).collect();
        let times: Vec<DateTime<Utc>> = group.occurrences.iter().map(|one| one.at).collect();
        let recent = self.input.now - Duration::days(RECENT_DAYS);
        let previous = recent - Duration::days(RECENT_DAYS);
        let came_up = group.occurrences.iter().map(|one| one.subject.id.as_str());
        let ids: HashSet<&str> = came_up.chain(investigated.iter().copied()).collect();
        let concluded = concluded(&group.runs);
        let occurrence_count = times.len().max(investigated.len());
        let problem = Problem {
            key: public_key(&group.key),
            title: without_series(
                subject.title.as_deref().unwrap_or_default(),
                subject.series_labels.as_ref(),
            )
            .to_string(),
            occurrence_count,
            recent_occurrence_count: times.iter().filter(|at| **at >= recent).count(),
            previous_occurrence_count: times
                .iter()
                .filter(|at| (previous..recent).contains(*at))
                .count(),
            investigation_count: group.runs.len(),
            subject_count: investigated.len(),
            is_recurring: occurrence_count >= RECURRING_MIN,
            first_seen_at: times.iter().min().copied().unwrap_or(oldest.created_at),
            last_seen_at: times.iter().max().copied().unwrap_or(latest.created_at),
            latest_subject: subject.link(),
            objects: most_frequent_parts(&group.occurrences),
            monitors: None,
            latest_finding: concluded.finding,
            latest_next_step: concluded.next_step,
            time_of_day: time_of_day(&times),
            verdicts: verdicts(&group.runs),
            fixes: self.fixes_of(&ids),
        };
        Some(BuiltProblem {
            problem,
            occurrences: group.occurrences,
            found_in: concluded.subject,
        })
    }

    /// How the fixes of these incidents and alerts went.
    fn fixes_of(&self, ids: &HashSet<&str>) -> ProblemFixes {
        let mut fixes = ProblemFixes::default();
        for fix in &self.fixes {
            if !fix.subject_id.as_deref().is_some_and(|id| ids.contains(id)) {
                continue;
            }
            fixes.proposed += 1;
            fixes.applied += usize::from(fix.is_applied());
            fixes.verified += usize::from(fix.turned_out(VerificationStatus::Verified));
            fixes.failed += usize::from(fix.turned_out(VerificationStatus::Failed));
            fixes.awaiting_approval += usize::from(fix.is(SuggestionStatus::Suggested));
        }
        fixes
    }

    /// The parts of the scope that came up more than once, the most frequent first; of those as
    /// frequent, the one with more problems, then the one seen last.
    pub(super) fn hotspots(&self) -> Vec<Hotspot> {
        let mut runs_of: HashMap<&str, usize> = HashMap::new();
        for run in &self.runs {
            if let Some(id) = run.subject_id.as_deref() {
                *runs_of.entry(id).or_default() += 1;
            }
        }
        let mut seen: BTreeMap<(&str, &str), Vec<&Occurrence<'_>>> = BTreeMap::new();
        for occurrence in &self.occurrences {
            for part in &occurrence.parts {
                let about = seen.entry((&part.name, &part.value)).or_default();
                about.push(occurrence);
            }
        }
        let mut hotspots: Vec<Hotspot> = seen
            .into_iter()
            .filter(|(_, about)| about.len() >= 2)
            .filter_map(|((name, value), about)| {
                let problems: HashSet<&str> =
                    about.iter().map(|one| one.problem_key.as_str()).collect();
                let runs = about
                    .iter()
                    .filter_map(|one| runs_of.get(one.subject.id.as_str()));
                let newest = about.first()?;
                let mut parts = newest.parts.iter();
                Some(Hotspot {
                    part: parts
                        .find(|part| part.name == name && part.value == value)?
                        .clone(),
                    occurrence_count: about.len(),
                    investigation_count: runs.sum(),
                    problem_count: problems.len(),
                    last_seen_at: newest.at,
                })
            })
            .collect();
        hotspots.sort_by(|a, b| {
            let of = |hotspot: &Hotspot| {
                (
                    hotspot.occurrence_count,
                    hotspot.problem_count,
                    hotspot.last_seen_at,
                )
            };
            of(b)
                .cmp(&of(a))
                .then_with(|| locale_compare(&a.part.value, &b.part.value))
        });
        hotspots
    }
}

/// Every incident and alert of the window once, newest first: those the reader listed, when they
/// came up, and those that were investigated in it. One from before the window came up, here,
/// when it was first investigated.
fn occurrences<'a>(
    input: &'a Input,
    start: DateTime<Utc>,
    runs: &[&'a Investigation],
) -> Vec<Occurrence<'a>> {
    let in_window = |subject: &Subject| subject.created_at.filter(|at| *at >= start);
    let listed = input
        .occurrence_ids
        .iter()
        .filter_map(|id| input.subjects.get(id))
        .filter_map(|subject| Some((subject, in_window(subject)?)));
    let investigated = runs.iter().rev().filter_map(|run| {
        let subject = input.subject_of(run)?;
        Some((subject, in_window(subject).unwrap_or(run.created_at)))
    });
    let mut seen: HashSet<&str> = HashSet::new();
    let mut occurrences: Vec<Occurrence<'_>> = listed
        .chain(investigated)
        .filter(|(subject, _)| seen.insert(&subject.id))
        .map(|(subject, at)| Occurrence {
            subject,
            at,
            problem_key: problem_key(subject),
            parts: parts(subject.series_labels.as_ref(), input.scope.as_ref()),
        })
        .collect();
    occurrences.sort_by(|a, b| {
        b.at.cmp(&a.at)
            .then_with(|| a.subject.id.cmp(&b.subject.id))
    });
    occurrences
}

/// What two incidents or alerts have in common when they are the same problem: the monitors that
/// raised them, else their title without the series it ends in. One with neither is a problem of
/// its own.
pub(super) fn problem_key(subject: &Subject) -> String {
    let monitors: BTreeSet<&str> = subject
        .monitor_ids
        .iter()
        .map(String::as_str)
        .filter(|id| !id.is_empty())
        .collect();
    if !monitors.is_empty() {
        let monitors: Vec<&str> = monitors.into_iter().collect();
        return format!("monitor:{}", monitors.join(","));
    }
    let title = subject.title.as_deref().unwrap_or_default();
    let title = without_series(title, subject.series_labels.as_ref()).to_lowercase();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        format!("{}:{}", subject.kind.name(), subject.id)
    } else {
        format!("title:{title}")
    }
}

/// A problem's key as the page names it: it says nothing of the monitors, and stays the same.
pub(super) fn public_key(key: &str) -> String {
    let hash = key.encode_utf16().fold(0x811c_9dc5_u32, |hash, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(0x0100_0193)
    });
    format!("problem-{hash:08x}")
}

/// A title without the series a monitor appended to it: "Pods are restarting - Pod: checkout-7d9
/// | Namespace: shop" of a record with these labels reads "Pods are restarting".
pub(super) fn without_series<'t>(
    title: &'t str,
    series_labels: Option<&Map<String, Value>>,
) -> &'t str {
    let title = title.trim();
    let labels = display_labels(series_labels);
    let names_a_label = |part: &str| {
        let Some((name, value)) = part.split_once(": ").filter(|(name, _)| !name.is_empty()) else {
            return false;
        };
        // A long value is shown by its end, behind three dots.
        let end = value.strip_prefix("...").filter(|end| !end.is_empty());
        labels.iter().any(|label| {
            label.name == name
                && (label.value == value || end.is_some_and(|end| label.value.ends_with(end)))
        })
    };
    match title.rsplit_once(" - ") {
        Some((before, series)) if !before.is_empty() && series.split(" | ").all(names_a_label) => {
            before.trim()
        }
        _ => title,
    }
}

/// The parts of the scope that labels name, the one that says most first: neither the scope
/// itself, nor an id, nor how something is.
pub(super) fn parts(labels: Option<&Map<String, Value>>, scope: Option<&Scope>) -> Vec<Part> {
    let is_the_scope = |key: &str, value: &str| {
        scope.is_some_and(|scope| {
            let folded = |text: &str| text.trim().to_lowercase();
            scope.label_keys.iter().any(|own| normalize_key(own) == key)
                || scope.names.iter().any(|name| folded(name) == folded(value))
        })
    };
    display_labels(labels)
        .into_iter()
        .filter(|label| {
            let key = normalize_key(&label.key);
            !is_the_scope(key, &label.value)
                && !QUALIFIERS.contains(&key)
                && label_priority(&label.key) < ID_PRIORITY
        })
        .map(|label| Part {
            key: normalize_key(&label.key).to_string(),
            name: label.name,
            value: label.value,
        })
        .collect()
}

/// The parts most of a problem's occurrences are about, each counted by the one that says most of
/// the occurrence.
fn most_frequent_parts(occurrences: &[&Occurrence<'_>]) -> Vec<CountedPart> {
    let mut counted: Vec<CountedPart> = Vec::new();
    for part in occurrences.iter().filter_map(|one| one.parts.first()) {
        let is_same = |other: &&mut CountedPart| {
            other.part.name == part.name && other.part.value == part.value
        };
        if let Some(known) = counted.iter_mut().find(is_same) {
            known.count += 1;
        } else {
            counted.push(CountedPart {
                part: part.clone(),
                count: 1,
            });
        }
    }
    counted.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| locale_compare(&a.part.value, &b.part.value))
    });
    counted.truncate(MAX_PARTS_OF_A_PROBLEM);
    counted
}

fn verdicts(runs: &[(&Investigation, &Subject)]) -> Verdicts {
    let mut verdicts = Verdicts::default();
    for (run, _) in runs {
        match run.human_verdict.as_deref() {
            Some("Confirmed") => verdicts.confirmed += 1,
            Some("Rejected") => verdicts.rejected += 1,
            _ => {}
        }
        match run.auto_grade.as_deref() {
            Some("Match") => verdicts.matched += 1,
            Some("Partial") => verdicts.partly_matched += 1,
            Some("Mismatch") => verdicts.mismatched += 1,
            _ => {}
        }
    }
    verdicts
}

#[derive(Default)]
struct Concluded<'a> {
    finding: Option<Finding>,
    next_step: Option<String>,
    subject: Option<&'a Subject>,
}

/// What the newest investigation that found something found, and the step it suggests.
fn concluded<'a>(runs: &[(&Investigation, &'a Subject)]) -> Concluded<'a> {
    let completed = |run: &Investigation| has_completed(run.status.as_deref());
    let concluded = runs.iter().filter(|(run, _)| completed(run));
    let mut concluded = concluded.filter_map(|&(run, subject)| {
        let (text, source) = found(run)?;
        Some(Concluded {
            finding: Some(Finding {
                ai_run_id: run.ai_run_id.clone(),
                text: text.to_string(),
                source,
                at: run.completed_at.unwrap_or(run.created_at),
            }),
            next_step: said(run.next_step.as_deref()).map(str::to_string),
            subject: Some(subject),
        })
    });
    concluded.next().unwrap_or_default()
}

/// The stretch of the day most of these times fall in, on most of their days, as tight as they
/// kept to it. None when they keep to none, or are too few to tell.
pub(super) fn time_of_day(times: &[DateTime<Utc>]) -> Option<TimeOfDay> {
    let mut hours_by_day: BTreeMap<NaiveDate, Vec<u32>> = BTreeMap::new();
    for at in times {
        hours_by_day
            .entry(at.date_naive())
            .or_default()
            .push(at.hour());
    }
    let (total, total_days) = (times.len(), hours_by_day.len());
    if total < MIN_TIMES || total_days < MIN_DAYS {
        return None;
    }
    // How far into a stretch an hour is that wraps past midnight.
    let into = |start: u32, hour: u32| (hour + HOURS_IN_A_DAY - start) % HOURS_IN_A_DAY;
    let hours: Vec<u32> = times.iter().map(Timelike::hour).collect();
    let stretches = (0..HOURS_IN_A_DAY).map(|start| {
        let is_inside = |hour: &&u32| into(start, **hour) < STRETCH_HOURS;
        let days = hours_by_day
            .values()
            .filter(|hours| hours.iter().any(|hour| is_inside(&hour)))
            .count();
        let count = hours.iter().filter(is_inside).count();
        (days, count, hours.contains(&start), Reverse(start))
    });
    // The most days, then the most times, then one that starts with a time, then the earliest.
    let (days, count, _, Reverse(start)) = stretches.max()?;
    if days < MIN_DAYS
        || days * 100 < total_days * MIN_PERCENT_OF_DAYS
        || count * 100 < total * MIN_PERCENT_OF_TIMES
    {
        return None;
    }
    let offsets = hours.iter().map(|hour| into(start, *hour));
    let mut inside: Vec<u32> = offsets.filter(|offset| *offset < STRETCH_HOURS).collect();
    inside.sort_unstable();
    let (first, last) = (*inside.first()?, *inside.last()?);
    Some(TimeOfDay {
        start_hour_utc: (start + first) % HOURS_IN_A_DAY,
        hours: last - first + 1,
        count,
        total,
        days,
        total_days,
    })
}
