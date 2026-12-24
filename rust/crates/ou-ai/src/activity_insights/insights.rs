//! What a page leads with: the insights its records give, ranked.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use chrono::Duration;

use super::answer::{Evidence, Hotspot, Insight, InsightKind, Part, PreventiveInsight, Tone};
use super::problems::{BuiltProblem, Window};
use super::{Fix, Subject};
use crate::auto_remediation::suggestion::{SuggestionStatus, VerificationStatus};

/// The most insights a page leads with.
const MAX_INSIGHTS: usize = 8;

/// The most of these kinds.
const MAX_RECURRING: usize = 2;
const MAX_STOPPED: usize = 2;
const MAX_RISKS: usize = 2;

/// The most incidents and alerts an insight links.
const MAX_EVIDENCE: usize = 3;

/// How often something has to come up before it is worth acting on.
const ATTENTION_MIN: usize = 3;

/// How long a problem has to stay away after its fix to have stopped.
const STOPPED_MIN_DAYS: i64 = 3;

/// How many fixes people have to approve before OneUptime AI could apply them without asking.
const READY_MIN_APPROVED: usize = 3;

/// The insights of a window, in no order of importance.
pub(super) fn insights(
    window: &Window<'_>,
    problems: &[BuiltProblem<'_>],
    hotspots: &[Hotspot],
    preventive_insights: &[PreventiveInsight],
) -> Vec<Insight> {
    let mut found = stopped(window, problems);
    let stopped: HashSet<String> = found
        .iter()
        .filter_map(|insight| insight.problem_key.clone())
        .collect();
    found.extend(recurring(window, problems, &stopped));
    found.extend(shared_part(window, hotspots));
    found.extend(of_fixes(window));
    found.extend(risks(preventive_insights));
    found
}

/// The insights a page leads with, the most important first. A long list keeps the best pattern
/// and the best good news in place of its least important ones.
pub(super) fn ranked(mut insights: Vec<Insight>) -> Vec<Insight> {
    let rank = |insight: &Insight| (insight.tone, insight.kind, Reverse(insight.count));
    insights.sort_by_key(rank);
    let mut left_out = insights.split_off(insights.len().min(MAX_INSIGHTS));
    let kept = [Tone::Pattern, Tone::Positive];
    for tone in kept {
        if insights.iter().any(|insight| insight.tone == tone) {
            continue;
        }
        let Some(best) = left_out.iter().position(|insight| insight.tone == tone) else {
            continue;
        };
        let is_the_only_one = |of: Tone| {
            let same = insights.iter().filter(|insight| insight.tone == of);
            kept.contains(&of) && same.count() == 1
        };
        let least = insights
            .iter()
            .rposition(|insight| !is_the_only_one(insight.tone));
        if let Some(place) = least.and_then(|least| insights.get_mut(least)) {
            *place = left_out.remove(best);
        }
    }
    insights.sort_by_key(rank);
    insights
}

/// The incidents and alerts behind an insight, by id: the first few of those the reader may see,
/// and how many there are.
pub(super) fn evidence<'a>(
    ids: impl Iterator<Item = &'a str>,
    subjects: &HashMap<String, Subject>,
) -> Evidence {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut evidence = Vec::new();
    for id in ids {
        if !seen.insert(id) || evidence.len() >= MAX_EVIDENCE {
            continue;
        }
        evidence.extend(subjects.get(id).map(Subject::link));
    }
    if evidence.is_empty() {
        return Evidence::default();
    }
    Evidence {
        subject: evidence.first().cloned(),
        evidence,
        evidence_count: Some(seen.len()),
    }
}

/// The incidents and alerts that fixes are for.
fn evidence_of_fixes(window: &Window<'_>, fixes: &[&Fix]) -> Evidence {
    let ids = fixes.iter().filter_map(|fix| fix.subject_id.as_deref());
    evidence(ids, &window.input.subjects)
}

/// Problems that kept coming back until a fix that helped, and not since.
fn stopped(window: &Window<'_>, problems: &[BuiltProblem<'_>]) -> Vec<Insight> {
    let stopped = problems.iter().filter_map(|built| {
        let problem = &built.problem;
        if problem.occurrence_count < ATTENTION_MIN {
            return None;
        }
        let came_up = built.occurrences.iter();
        let ids: HashSet<&str> = came_up.map(|one| one.subject.id.as_str()).collect();
        let helped = window.fixes.iter().copied().filter(|fix| {
            fix.is_applied()
                && fix.turned_out(VerificationStatus::Verified)
                && fix.subject_id.as_deref().is_some_and(|id| ids.contains(id))
        });
        let last_fix = helped.rev().max_by_key(|fix| fix.fixed_at())?;
        let fixed_at = last_fix.fixed_at();
        let came_back = problem.last_seen_at > fixed_at;
        if came_back || window.input.now - fixed_at < Duration::days(STOPPED_MIN_DAYS) {
            return None;
        }
        Some(Insight {
            kind: InsightKind::ProblemStopped,
            tone: Tone::Positive,
            count: problem.occurrence_count,
            problem_key: Some(problem.key.clone()),
            title: Some(problem.title.clone()),
            fixed_at: Some(fixed_at),
            last_seen_at: Some(problem.last_seen_at),
            behind_it: evidence_of_fixes(window, &[last_fix]),
            ..Insight::default()
        })
    });
    stopped.take(MAX_STOPPED).collect()
}

/// Problems that came up often, and again this week.
fn recurring(
    window: &Window<'_>,
    problems: &[BuiltProblem<'_>],
    stopped: &HashSet<String>,
) -> Vec<Insight> {
    let recurring = problems.iter().filter(|built| {
        let problem = &built.problem;
        problem.occurrence_count >= ATTENTION_MIN
            && problem.recent_occurrence_count > 0
            && !stopped.contains(&problem.key)
    });
    let insights = recurring.take(MAX_RECURRING).map(|built| {
        let problem = &built.problem;
        let is_getting_worse = problem.recent_occurrence_count >= ATTENTION_MIN
            && problem.recent_occurrence_count > problem.previous_occurrence_count;
        let ids = built.occurrences.iter().map(|one| one.subject.id.as_str());
        let subject = built.found_in.map(Subject::link);
        Insight {
            kind: InsightKind::RecurringProblem,
            tone: if is_getting_worse {
                Tone::Critical
            } else {
                Tone::Warning
            },
            count: problem.occurrence_count,
            total: Some(window.occurrences.len()),
            recent_count: Some(problem.recent_occurrence_count),
            previous_count: Some(problem.previous_occurrence_count),
            problem_key: Some(problem.key.clone()),
            title: Some(problem.title.clone()),
            first_seen_at: Some(problem.first_seen_at),
            last_seen_at: Some(problem.last_seen_at),
            finding: problem.latest_finding.clone(),
            next_step: problem.latest_next_step.clone(),
            time_of_day: problem.time_of_day,
            objects: problem
                .objects
                .iter()
                .map(|counted| counted.part.clone())
                .collect(),
            behind_it: Evidence {
                subject: subject.or_else(|| Some(problem.latest_subject.clone())),
                ..evidence(ids, &window.input.subjects)
            },
            ..Insight::default()
        }
    });
    insights.collect()
}

/// Something several problems may have in common, by how often it came up.
pub(super) trait Shared {
    fn occurrence_count(&self) -> usize;
    fn problem_count(&self) -> usize;
}

impl Shared for Hotspot {
    fn occurrence_count(&self) -> usize {
        self.occurrence_count
    }

    fn problem_count(&self) -> usize {
        self.problem_count
    }
}

/// The one that stands out: behind two problems and half of what came up, or behind three
/// problems, and not behind all of it. Of several, the one with the most problems, then with the
/// most occurrences, then the first.
pub(super) fn behind_the_trouble<T: Shared>(shared: &[T], occurrences: usize) -> Option<&T> {
    let stands_out = |one: &&T| {
        let (count, problems) = (one.occurrence_count(), one.problem_count());
        problems >= 2
            && count >= ATTENTION_MIN
            && count < occurrences
            && (count * 2 >= occurrences || problems >= 3)
    };
    shared
        .iter()
        .rev()
        .filter(stands_out)
        .max_by_key(|one| (one.problem_count(), one.occurrence_count()))
}

/// The one part of the cluster or resource behind several problems.
fn shared_part(window: &Window<'_>, hotspots: &[Hotspot]) -> Option<Insight> {
    let hotspot = behind_the_trouble(hotspots, window.occurrences.len())?;
    let is_it = |part: &Part| part.name == hotspot.part.name && part.value == hotspot.part.value;
    let there = window
        .occurrences
        .iter()
        .filter(|one| one.parts.iter().any(is_it));
    let ids = there.map(|one| one.subject.id.as_str());
    Some(Insight {
        kind: InsightKind::Hotspot,
        tone: Tone::Pattern,
        count: hotspot.occurrence_count,
        total: Some(window.occurrences.len()),
        problem_count: Some(hotspot.problem_count),
        object: Some(hotspot.part.clone()),
        last_seen_at: Some(hotspot.last_seen_at),
        behind_it: evidence(ids, &window.input.subjects),
        ..Insight::default()
    })
}

/// The fixes of the window that `is_one` says yes to, newest first.
fn those<'a>(window: &Window<'a>, is_one: impl Fn(&Fix) -> bool) -> Vec<&'a Fix> {
    let fixes = window.fixes.iter().copied();
    fixes.filter(|fix| is_one(fix)).collect()
}

/// How many of these fixes helped.
fn verified(fixes: &[&Fix]) -> usize {
    let verified = fixes
        .iter()
        .filter(|fix| fix.turned_out(VerificationStatus::Verified));
    verified.count()
}

/// What the fixes of the window say.
fn of_fixes(window: &Window<'_>) -> Vec<Insight> {
    let insight = |kind, tone, fixes: &[&Fix]| Insight {
        kind,
        tone,
        count: fixes.len(),
        behind_it: evidence_of_fixes(window, fixes),
        ..Insight::default()
    };
    let mut insights = Vec::new();

    let did_not_help = those(window, |fix| fix.turned_out(VerificationStatus::Failed));
    if !did_not_help.is_empty() {
        let applied = those(window, Fix::is_applied).len();
        insights.push(Insight {
            total: (applied > 0).then_some(applied),
            ..insight(InsightKind::FixesDidNotHelp, Tone::Critical, &did_not_help)
        });
    }

    let waiting = those(window, |fix| fix.is(SuggestionStatus::Suggested));
    if !waiting.is_empty() {
        let after_the_reader = waiting.iter().filter(|fix| fix.is_first_approved_by_reader);
        let approved_first = after_the_reader.count();
        insights.push(Insight {
            approved_first_by_reader_count: (approved_first > 0).then_some(approved_first),
            ..insight(InsightKind::FixesAwaitingApproval, Tone::Warning, &waiting)
        });
    }

    let is_automatic = |fix: &Fix| fix.is(SuggestionStatus::AutoExecuted);
    let held = those(window, |fix| {
        is_automatic(fix) && !fix.turned_out(VerificationStatus::Failed)
    });
    if !held.is_empty() {
        insights.push(Insight {
            verified_count: Some(verified(&held)),
            ..insight(InsightKind::FixedAutomatically, Tone::Positive, &held)
        });
    }

    // Whoever approves every fix and never turns one down could let OneUptime AI apply them.
    let approved = those(window, |fix| fix.is(SuggestionStatus::Approved));
    let speaks_against_it = |fix: &Fix| {
        is_automatic(fix)
            || fix.is(SuggestionStatus::Dismissed)
            || (fix.is(SuggestionStatus::Approved) && fix.turned_out(VerificationStatus::Failed))
    };
    if approved.len() >= READY_MIN_APPROVED && those(window, speaks_against_it).is_empty() {
        insights.push(Insight {
            verified_count: Some(verified(&approved)),
            ..insight(
                InsightKind::ReadyForAutomaticFixes,
                Tone::Positive,
                &approved,
            )
        });
    }
    insights
}

/// What was found before anybody was paged for it, when it is bad enough to lead with.
fn risks(preventive_insights: &[PreventiveInsight]) -> Vec<Insight> {
    let risks = preventive_insights.iter().filter_map(|found| {
        let tone = match found.severity.as_str() {
            "High" => Tone::Critical,
            "Medium" => Tone::Warning,
            _ => return None,
        };
        let seen = found
            .occurrence_count
            .and_then(|count| usize::try_from(count).ok());
        Some(Insight {
            kind: InsightKind::RiskSpotted,
            tone,
            count: seen.filter(|count| *count > 0).unwrap_or(1),
            title: Some(found.title.clone()),
            insight_id: Some(found.id.clone()),
            insight_severity: Some(found.severity.clone()),
            insight_type: Some(found.insight_type.clone()),
            last_seen_at: found.last_seen_at,
            ..Insight::default()
        })
    });
    risks.take(MAX_RISKS).collect()
}
