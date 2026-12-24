//! The insights of a project's incidents, or of its alerts: what every page says, and beside it
//! how much of what came up was investigated, the monitors and services behind it, and the fix
//! pull requests.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_workflow::builder::locale_compare;

use super::answer::{
    Coverage, FixTaskOutcomes, Insight, InsightKind, NamedResource, NotInvestigated,
    ProjectInsights, ResourceHotspot, Tone,
};
use super::insights::{behind_the_trouble, evidence, Shared};
use super::problems::Window;
use super::{
    build_with, has_completed, has_failed, is_working, window_start, Input, Subject, MAX_HOTSPOTS,
};
use crate::investigation_card::SubjectKind;

/// The most monitors a problem names.
const MAX_MONITORS_OF_A_PROBLEM: usize = 3;

/// A pull request OneUptime AI was asked for.
#[derive(Debug, Clone)]
pub struct FixTask {
    /// Where its newest turn stands (`AIRunStatus`).
    pub status: Option<String>,
    /// When it was asked for.
    pub created_at: DateTime<Utc>,
    /// The incident or alert it is for.
    pub subject_id: String,
}

/// What the page of a project's incidents, or of its alerts, is built from.
#[derive(Debug, Clone)]
pub struct ProjectInput {
    /// Which of the two it is.
    pub kind: SubjectKind,
    /// What every page is built from. Fixes for incidents or alerts the reader may not see are
    /// left out here.
    pub activity: Input,
    /// Whether the reader may read no fixes.
    pub are_fixes_hidden: bool,
    /// The pull requests it was asked for.
    pub fix_tasks: Vec<FixTask>,
    /// The names of the monitors the reader may see, by id.
    pub monitor_names: HashMap<String, String>,
    /// The names of the services the reader may see, by id.
    pub service_names: HashMap<String, String>,
    /// How many came up in the window. It may be more than the page reads.
    pub subjects_in_window: usize,
    /// Why one was not investigated, by its id (`InvestigationNotStartedCode`).
    pub not_investigated: HashMap<String, String>,
}

/// The insights of a project's incidents or alerts.
pub fn build_for_project(mut input: ProjectInput) -> ProjectInsights {
    let subjects = &input.activity.subjects;
    let is_seen = |id: &str| subjects.contains_key(id);
    input
        .activity
        .fixes
        .retain(|fix| fix.subject_id.as_deref().is_some_and(is_seen));
    let start = window_start(input.activity.now);
    input
        .fix_tasks
        .retain(|task| task.created_at >= start && is_seen(&task.subject_id));
    let input = &input;

    let window = Window::of(&input.activity);
    let monitors = hotspots(&window, &input.monitor_names, |subject| {
        &subject.monitor_ids
    });
    let services = hotspots(&window, &input.service_names, |subject| {
        &subject.service_ids
    });
    let coverage = coverage(input, &window);
    let others = own_insights(&window, &coverage, &monitors, &services);
    let mut activity = build_with(&window, others);

    activity.totals.fix_tasks = Some(input.fix_tasks.len());
    for problem in &mut activity.problems {
        let latest = input.activity.subjects.get(&problem.latest_subject.id);
        let ids = latest.map(|subject| subject.monitor_ids.as_slice());
        let monitors = names_of(ids.unwrap_or_default(), &input.monitor_names);
        let recurring = activity.insights.iter_mut().find(|insight| {
            insight.kind == InsightKind::RecurringProblem
                && insight.problem_key.as_ref() == Some(&problem.key)
        });
        if let Some(insight) = recurring {
            insight.monitors.clone_from(&monitors);
        }
        problem.monitors = Some(monitors);
    }
    let first = |mut hotspots: Vec<ResourceHotspot>| {
        hotspots.truncate(MAX_HOTSPOTS);
        hotspots
    };
    ProjectInsights {
        activity,
        subject_kind: input.kind,
        coverage,
        monitors: first(monitors),
        services: first(services),
        fix_task_outcomes: fix_task_outcomes(&input.fix_tasks),
        fixes_hidden: input.are_fixes_hidden,
    }
}

/// These monitors by name, those the reader may not see left out.
fn names_of(ids: &[String], names: &HashMap<String, String>) -> Vec<NamedResource> {
    let ids: BTreeSet<&String> = ids.iter().collect();
    let mut named: Vec<NamedResource> = ids
        .into_iter()
        .filter_map(|id| {
            Some(NamedResource {
                id: id.clone(),
                name: names.get(id)?.clone(),
            })
        })
        .collect();
    named.sort_by(|a, b| locale_compare(&a.name, &b.name));
    named.truncate(MAX_MONITORS_OF_A_PROBLEM);
    named
}

impl Shared for ResourceHotspot {
    fn occurrence_count(&self) -> usize {
        self.occurrence_count
    }

    fn problem_count(&self) -> usize {
        self.problem_count
    }
}

/// The monitors, or the services, that came up more than once, the most frequent first; of those
/// as frequent, the one investigated more, then the one seen last.
fn hotspots(
    window: &Window<'_>,
    names: &HashMap<String, String>,
    ids_of: impl Fn(&Subject) -> &[String],
) -> Vec<ResourceHotspot> {
    let mut runs_of: HashMap<&str, usize> = HashMap::new();
    for run in &window.runs {
        if let Some(id) = run.subject_id.as_deref() {
            *runs_of.entry(id).or_default() += 1;
        }
    }
    let mut seen: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for occurrence in &window.occurrences {
        let ids: HashSet<&str> = ids_of(occurrence.subject)
            .iter()
            .map(String::as_str)
            .collect();
        for id in ids {
            seen.entry(id).or_default().push(occurrence);
        }
    }
    let mut hotspots: Vec<ResourceHotspot> = seen
        .into_iter()
        .filter(|(_, about)| about.len() >= 2)
        .filter_map(|(id, about)| {
            let problems: HashSet<&str> =
                about.iter().map(|one| one.problem_key.as_str()).collect();
            let runs = about
                .iter()
                .filter_map(|one| runs_of.get(one.subject.id.as_str()));
            Some(ResourceHotspot {
                resource: NamedResource {
                    id: id.to_string(),
                    name: names.get(id)?.clone(),
                },
                occurrence_count: about.len(),
                subject_count: runs.clone().count(),
                investigation_count: runs.sum(),
                problem_count: problems.len(),
                last_seen_at: about.first()?.at,
            })
        })
        .collect();
    hotspots.sort_by(|a, b| {
        let of = |hotspot: &ResourceHotspot| {
            (
                hotspot.occurrence_count,
                hotspot.investigation_count,
                hotspot.last_seen_at,
            )
        };
        of(b)
            .cmp(&of(a))
            .then_with(|| locale_compare(&a.resource.name, &b.resource.name))
    });
    hotspots
}

fn coverage(input: &ProjectInput, window: &Window<'_>) -> Coverage {
    let investigated: HashSet<&str> = window
        .runs
        .iter()
        .filter_map(|run| run.subject_id.as_deref())
        .collect();
    let came_up_in_window = |id: &&&str| {
        let subject = input.activity.subjects.get(**id);
        let created_at = subject.and_then(|subject| subject.created_at);
        created_at.is_none_or(|at| at >= window.start)
    };
    let investigated_subjects = investigated.iter().filter(came_up_in_window).count();
    // One that was investigated after all has no reason why it was not.
    let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
    for (id, code) in &input.not_investigated {
        if !investigated.contains(id.as_str()) {
            *reasons.entry(code).or_default() += 1;
        }
    }
    let mut not_investigated: Vec<NotInvestigated> = reasons
        .into_iter()
        .map(|(code, count)| NotInvestigated {
            code: code.to_string(),
            count,
        })
        .collect();
    not_investigated.sort_by_key(|reason| Reverse(reason.count));
    Coverage {
        subjects: input.subjects_in_window.max(investigated_subjects),
        investigated_subjects,
        not_investigated,
    }
}

/// How much it matters that nothing was investigated for this reason. Some reasons are no news,
/// such as an incident below the severity a project asked for.
fn tone_of_reason(code: &str) -> Option<Tone> {
    match code {
        "provider_missing"
        | "insufficient_ai_balance"
        | "project_daily_limit_reached"
        | "daily_budget_exhausted" => Some(Tone::Critical),
        "budget_check_failed" | "enqueue_failed" | "eligibility_check_failed" | "ai_disabled" => {
            Some(Tone::Warning)
        }
        "automatic_investigation_disabled" => Some(Tone::Pattern),
        _ => None,
    }
}

/// What only these pages can say: why incidents or alerts were not investigated, and the one
/// service, else the one monitor, behind several problems.
fn own_insights(
    window: &Window<'_>,
    coverage: &Coverage,
    monitors: &[ResourceHotspot],
    services: &[ResourceHotspot],
) -> Vec<Insight> {
    let mut reasons = coverage.not_investigated.iter();
    let not_investigated = reasons.find_map(|reason| {
        Some(Insight {
            kind: InsightKind::NotInvestigated,
            tone: tone_of_reason(&reason.code)?,
            count: reason.count,
            total: (coverage.subjects > 0).then_some(coverage.subjects),
            reason: Some(reason.code.clone()),
            ..Insight::default()
        })
    });

    let occurrences = window.occurrences.len();
    let service = behind_the_trouble(services, occurrences);
    let monitor = if service.is_none() {
        behind_the_trouble(monitors, occurrences)
    } else {
        None
    };
    let hotspot = service.or(monitor).map(|hotspot| {
        let id = &hotspot.resource.id;
        let there = window.occurrences.iter().filter(|one| {
            let ids = if service.is_some() {
                &one.subject.service_ids
            } else {
                &one.subject.monitor_ids
            };
            ids.contains(id)
        });
        let ids = there.map(|one| one.subject.id.as_str());
        Insight {
            kind: InsightKind::Hotspot,
            tone: Tone::Pattern,
            count: hotspot.occurrence_count,
            total: Some(occurrences),
            problem_count: Some(hotspot.problem_count),
            service: service.map(|service| service.resource.clone()),
            monitor: monitor.map(|monitor| monitor.resource.clone()),
            last_seen_at: Some(hotspot.last_seen_at),
            behind_it: evidence(ids, &window.input.subjects),
            ..Insight::default()
        }
    });
    not_investigated.into_iter().chain(hotspot).collect()
}

fn fix_task_outcomes(fix_tasks: &[FixTask]) -> FixTaskOutcomes {
    let mut outcomes = FixTaskOutcomes {
        total: fix_tasks.len(),
        ..FixTaskOutcomes::default()
    };
    for task in fix_tasks {
        let status = task.status.as_deref();
        if has_completed(status) {
            outcomes.pull_requests_opened += 1;
        } else if is_working(status) {
            outcomes.in_progress += 1;
        } else if has_failed(status) {
            outcomes.failed += 1;
        } else if status == Some("NoFixFound") {
            outcomes.no_fix_found += 1;
        } else if status == Some("Cancelled") {
            outcomes.cancelled += 1;
        }
    }
    outcomes
}
