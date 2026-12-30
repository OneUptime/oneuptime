//! What OneUptime AI did about the incidents and alerts of a month, read as insights: what
//! deserves to be looked at first, the problems that keep coming back with what the
//! investigations found, the parts behind them, and how the fixes went.
//!
//! Every AI Insights page is built here, so they all say the same of the same records: a
//! cluster's and a resource's ([`build`], Node's `AiActivityInsightsBuilder`), and those of a
//! project's incidents and alerts ([`build_for_project`], `IncidentAlertAiInsightsBuilder`).
//! No model is asked. A [`PageReader`] reads the records a page is built from, as the person who
//! opened it may see them. It also reads all that was done, one by one ([`ActivityLog`]).

mod activity_log;
mod answer;
mod conclusions;
mod insights;
mod problems;
mod project;
mod read_project;
mod read_resource;
mod reads;
#[cfg(test)]
mod tests;

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{Map, Value};

use crate::auto_remediation::suggestion::{SuggestionStatus, VerificationStatus};
use crate::daily_limits::day_start;
use crate::investigation_card::SubjectKind;

pub use activity_log::{ActivityLog, LogKind};
pub use answer::{
    ActivityInsights, FailedCommand, PreventiveInsight, ProjectInsights, SubjectLink,
};
pub use conclusions::{report_conclusions, Conclusion};
pub use problems::runs_needing_report;
pub use project::{build_for_project, FixTask, ProjectInput};
pub use read_resource::{is_connection_test, ListedInvestigation, Resource};
pub use reads::PageReader;

use answer::{FixOutcomes, Insight, Totals, TrendDay};
use problems::{BuiltProblem, Window};

/// How many days the pages look back over, today included.
pub const WINDOW_IN_DAYS: i64 = 30;

/// The most problems a page lists.
const MAX_PROBLEMS: usize = 10;

/// The most hotspots a page lists of a kind.
const MAX_HOTSPOTS: usize = 8;

/// The most findings a page lists that nobody was paged for yet.
const MAX_PREVENTIVE_INSIGHTS: usize = 5;

/// An incident or an alert the reader of the page may see.
#[derive(Debug, Clone)]
pub struct Subject {
    /// Which of the two it is.
    pub kind: SubjectKind,
    /// Its id.
    pub id: String,
    /// Its title.
    pub title: Option<String>,
    /// Its number.
    pub number: Option<i64>,
    /// Its number as people read it: "INC-42".
    pub number_with_prefix: Option<String>,
    /// The monitors that raised it.
    pub monitor_ids: Vec<String>,
    /// The services it is about.
    pub service_ids: Vec<String>,
    /// The labels of the series its monitor raised it for.
    pub series_labels: Option<Map<String, Value>>,
    /// When it came up.
    pub created_at: Option<DateTime<Utc>>,
}

impl Subject {
    /// What a link to it says.
    pub fn link(&self) -> SubjectLink {
        SubjectLink {
            kind: self.kind,
            id: self.id.clone(),
            title: self.title.clone().filter(|title| !title.is_empty()),
            number: self.number,
            number_with_prefix: self
                .number_with_prefix
                .clone()
                .filter(|number| !number.is_empty()),
        }
    }
}

/// An investigation of OneUptime AI.
#[derive(Debug, Clone)]
pub struct Investigation {
    /// Its run.
    pub ai_run_id: String,
    /// Where the run stands (`AIRunStatus`).
    pub status: Option<String>,
    /// When it was asked for.
    pub created_at: DateTime<Utc>,
    /// When it ended.
    pub completed_at: Option<DateTime<Utc>>,
    /// Its short summary.
    pub tldr: Option<String>,
    /// The summary its report opens with.
    pub report_summary: Option<String>,
    /// The first of the next steps its report suggests.
    pub next_step: Option<String>,
    /// What a person said of its finding (`AIRunHumanVerdict`).
    pub human_verdict: Option<String>,
    /// What the grader said of it (`AIRunAutoGrade`).
    pub auto_grade: Option<String>,
    /// The incident or alert it is about. It is not counted when that is none of the page's.
    pub subject_id: Option<String>,
}

/// A fix OneUptime AI proposed.
#[derive(Debug, Clone)]
pub struct Fix {
    /// Where it stands.
    pub status: Option<SuggestionStatus>,
    /// Whether it helped.
    pub verification_status: Option<VerificationStatus>,
    /// When it was proposed.
    pub created_at: DateTime<Utc>,
    /// When a person approved it.
    pub approved_at: Option<DateTime<Utc>>,
    /// Where they did (`AutoRemediationApprovalSource`).
    pub approved_from: Option<String>,
    /// The incident or alert it is for.
    pub subject_id: Option<String>,
    /// Whether it waits for a second person after the reader of the page.
    pub is_first_approved_by_reader: bool,
}

impl Fix {
    const fn is_applied(&self) -> bool {
        matches!(
            self.status,
            Some(SuggestionStatus::Approved | SuggestionStatus::AutoExecuted)
        )
    }

    fn is(&self, status: SuggestionStatus) -> bool {
        self.status == Some(status)
    }

    fn turned_out(&self, status: VerificationStatus) -> bool {
        self.verification_status == Some(status)
    }

    fn fixed_at(&self) -> DateTime<Utc> {
        self.approved_at.unwrap_or(self.created_at)
    }
}

/// The commands OneUptime AI ran.
#[derive(Debug, Clone, Default)]
pub struct Commands {
    /// How many.
    pub total: i64,
    /// How many of them failed.
    pub failed: i64,
    /// How many of them were not done in time.
    pub timed_out: i64,
    /// The newest that failed.
    pub failed_commands: Vec<FailedCommand>,
}

/// The cluster or the resource a page is about. What names it is no part of it.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    /// The labels that carry its id or its name.
    pub label_keys: Vec<&'static str>,
    /// What it is called.
    pub names: Vec<String>,
}

/// What a page is built from.
#[derive(Debug, Clone)]
pub struct Input {
    /// The moment the page is read.
    pub now: DateTime<Utc>,
    /// The incidents and alerts the reader may see, by id: those of the window, and those the
    /// investigations and the fixes are about.
    pub subjects: HashMap<String, Subject>,
    /// Those of them that came up in the window, investigated or not.
    pub occurrence_ids: Vec<String>,
    /// The investigations.
    pub investigations: Vec<Investigation>,
    /// The fixes.
    pub fixes: Vec<Fix>,
    /// The commands.
    pub commands: Commands,
    /// What was found before anybody was paged for it.
    pub preventive_insights: Vec<PreventiveInsight>,
    /// The cluster or resource; none for a whole project, which no single part stands out of.
    pub scope: Option<Scope>,
    /// Whether there was more than was read.
    pub is_partial: bool,
}

impl Input {
    /// A page of which nothing is known.
    pub fn nothing(now: DateTime<Utc>) -> Self {
        Self {
            now,
            subjects: HashMap::new(),
            occurrence_ids: Vec::new(),
            investigations: Vec::new(),
            fixes: Vec::new(),
            commands: Commands::default(),
            preventive_insights: Vec::new(),
            scope: None,
            is_partial: false,
        }
    }

    fn subject_of(&self, run: &Investigation) -> Option<&Subject> {
        self.subjects.get(run.subject_id.as_ref()?)
    }
}

/// When the window of a page read at `now` starts: at midnight, UTC.
pub fn window_start(now: DateTime<Utc>) -> DateTime<Utc> {
    day_start(now) - Duration::days(WINDOW_IN_DAYS - 1)
}

/// The insights of a cluster or a resource.
pub fn build(input: &Input) -> ActivityInsights {
    build_with(&Window::of(input), Vec::new())
}

/// The insights of a window, ranked with `others` that a page found itself.
fn build_with(window: &Window<'_>, others: Vec<Insight>) -> ActivityInsights {
    let input = window.input;
    let problems = window.problems();
    let mut hotspots = input
        .scope
        .as_ref()
        .map(|_| window.hotspots())
        .unwrap_or_default();
    let mut preventive_insights = input.preventive_insights.clone();
    preventive_insights
        .sort_by_key(|found| (severity_rank(&found.severity), Reverse(found.last_seen_at)));
    preventive_insights.truncate(MAX_PREVENTIVE_INSIGHTS);
    let mut found = insights::insights(window, &problems, &hotspots, &preventive_insights);
    found.extend(others);
    hotspots.truncate(MAX_HOTSPOTS);
    ActivityInsights {
        window_in_days: WINDOW_IN_DAYS,
        window_start: window.start,
        generated_at: input.now,
        totals: totals(window, &problems),
        insights: insights::ranked(found),
        fix_outcomes: fix_outcomes(&window.fixes),
        trend: trend(window),
        problems: problems
            .into_iter()
            .take(MAX_PROBLEMS)
            .map(|built| built.problem)
            .collect(),
        hotspots,
        preventive_insights,
        failed_command_list: if input.commands.failed > 0 {
            input.commands.failed_commands.clone()
        } else {
            Vec::new()
        },
        is_partial: input.is_partial,
    }
}

/// How bad a finding is, the worst first.
fn severity_rank(severity: &str) -> u8 {
    match severity {
        "High" => 0,
        "Medium" => 1,
        "Low" => 2,
        _ => 3,
    }
}

/// Whether a run is still at work, or waits to be.
fn is_working(status: Option<&str>) -> bool {
    matches!(status, Some("Queued" | "Running" | "WaitingForApproval"))
}

/// Whether a run ended without an answer: it failed, or was lost.
fn has_failed(status: Option<&str>) -> bool {
    matches!(status, Some("Error" | "Stale"))
}

fn has_completed(status: Option<&str>) -> bool {
    status == Some("Completed")
}

fn totals(window: &Window<'_>, problems: &[BuiltProblem<'_>]) -> Totals {
    let runs = &window.runs;
    let commands = &window.input.commands;
    Totals {
        occurrences: window.occurrences.len(),
        investigations: runs.len(),
        completed_investigations: count(runs, |run| has_completed(run.status.as_deref())),
        failed_investigations: count(runs, |run| has_failed(run.status.as_deref())),
        active_investigations: count(runs, |run| is_working(run.status.as_deref())),
        confirmed_findings: count(runs, |run| {
            run.human_verdict.as_deref() == Some("Confirmed")
                || matches!(run.auto_grade.as_deref(), Some("Match" | "Partial"))
        }),
        rejected_findings: count(runs, |run| {
            run.human_verdict.as_deref() == Some("Rejected")
                || run.auto_grade.as_deref() == Some("Mismatch")
        }),
        problems: problems.len(),
        recurring_problems: problems
            .iter()
            .filter(|built| built.problem.is_recurring)
            .count(),
        fixes: window.fixes.len(),
        commands: commands.total,
        failed_commands: commands.failed,
        timed_out_commands: commands.timed_out,
        fix_tasks: None,
    }
}

/// How many of these investigations `is_one` says yes to.
fn count(runs: &[&Investigation], is_one: impl Fn(&Investigation) -> bool) -> usize {
    runs.iter().filter(|run| is_one(run)).count()
}

fn fix_outcomes(fixes: &[&Fix]) -> FixOutcomes {
    let mut outcomes = FixOutcomes {
        total: fixes.len(),
        ..FixOutcomes::default()
    };
    for fix in fixes {
        match fix.status {
            Some(SuggestionStatus::Planning) => outcomes.planning += 1,
            Some(SuggestionStatus::Suggested) => outcomes.awaiting_approval += 1,
            Some(SuggestionStatus::AutoExecuted) => outcomes.applied_automatically += 1,
            Some(SuggestionStatus::Approved) => {
                outcomes.applied_after_approval += 1;
                match fix.approved_from.as_deref() {
                    Some("Dashboard") => outcomes.approved_from.dashboard += 1,
                    Some("Slack") => outcomes.approved_from.slack += 1,
                    Some("MicrosoftTeams") => outcomes.approved_from.microsoft_teams += 1,
                    _ => {}
                }
            }
            Some(SuggestionStatus::Dismissed) => outcomes.dismissed += 1,
            Some(SuggestionStatus::NoneApplicable) => outcomes.no_fix_found += 1,
            None => {}
        }
        match fix.verification_status {
            Some(VerificationStatus::Verified) => outcomes.verified += 1,
            Some(VerificationStatus::Failed) => outcomes.failed += 1,
            Some(VerificationStatus::Pending) => outcomes.verifying += 1,
            Some(VerificationStatus::Skipped) | None => {}
        }
    }
    outcomes
}

/// What each day of the window counts, the days without anything included.
fn trend(window: &Window<'_>) -> Vec<TrendDay> {
    let mut days: BTreeMap<NaiveDate, TrendDay> = (0..WINDOW_IN_DAYS)
        .map(|day| (window.start + Duration::days(day)).date_naive())
        .map(|day| {
            let trend = TrendDay {
                date: day.to_string(),
                ..TrendDay::default()
            };
            (day, trend)
        })
        .collect();
    for run in &window.runs {
        if let Some(day) = days.get_mut(&run.created_at.date_naive()) {
            day.investigations += 1;
            day.failed_investigations += usize::from(has_failed(run.status.as_deref()));
        }
    }
    for fix in &window.fixes {
        if let Some(day) = days.get_mut(&fix.created_at.date_naive()) {
            day.fixes += 1;
        }
    }
    days.into_values().collect()
}
