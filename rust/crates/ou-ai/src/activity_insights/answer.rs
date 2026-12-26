//! What an AI Insights page answers (`Common/Types/AI/AiActivityInsights.ts`).

use chrono::{DateTime, Utc};
use serde::{Serialize, Serializer};

use crate::daily_limits::to_iso_string;
use crate::investigation_card::SubjectKind;

/// The insights of a page's window.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityInsights {
    pub(super) window_in_days: i64,
    #[serde(serialize_with = "iso")]
    pub(super) window_start: DateTime<Utc>,
    #[serde(serialize_with = "iso")]
    pub(super) generated_at: DateTime<Utc>,
    pub(super) totals: Totals,
    /// What deserves to be looked at, the most important first.
    pub(super) insights: Vec<Insight>,
    /// The problems somebody can read an investigation of, the most frequent first.
    pub(super) problems: Vec<Problem>,
    /// The parts of the cluster or resource that came up more than once.
    pub(super) hotspots: Vec<Hotspot>,
    pub(super) fix_outcomes: FixOutcomes,
    /// Every day of the window.
    pub(super) trend: Vec<TrendDay>,
    pub(super) preventive_insights: Vec<PreventiveInsight>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) failed_command_list: Vec<FailedCommand>,
    /// Whether there was more than the page reads.
    pub(super) is_partial: bool,
}

/// What the window counts.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Totals {
    /// The incidents and alerts, investigated or not.
    pub(super) occurrences: usize,
    pub(super) investigations: usize,
    pub(super) completed_investigations: usize,
    pub(super) failed_investigations: usize,
    pub(super) active_investigations: usize,
    pub(super) confirmed_findings: usize,
    pub(super) rejected_findings: usize,
    pub(super) problems: usize,
    pub(super) recurring_problems: usize,
    pub(super) fixes: usize,
    pub(super) commands: i64,
    pub(super) failed_commands: i64,
    pub(super) timed_out_commands: i64,
    /// Counted on the pages of a project's incidents and alerts only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) fix_tasks: Option<usize>,
}

/// An incident or an alert, as much of it as a link to it says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SubjectLink {
    pub(super) kind: SubjectKind,
    pub(super) id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) number_with_prefix: Option<String>,
}

/// A command of OneUptime AI that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct FailedCommand {
    /// The Runner job it was.
    pub id: String,
    /// When it ended.
    #[serde(serialize_with = "iso")]
    pub at: DateTime<Utc>,
    /// What it ran, for those who may read that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// How it ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// Why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Whether an investigation ran it or a fix.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The incident or alert it was run for, when the reader may see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<SubjectLink>,
}

/// Something OneUptime AI found before anybody was paged for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct PreventiveInsight {
    /// Its id.
    pub id: String,
    /// What it says.
    pub title: String,
    /// What kind of finding it is (`AIInsightType`).
    pub insight_type: String,
    /// How bad it is (`AIInsightSeverity`).
    pub severity: String,
    /// Where it stands (`AIInsightStatus`).
    pub status: String,
    /// When it was last seen.
    #[serde(
        default,
        serialize_with = "iso_if_set",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_seen_at: Option<DateTime<Utc>>,
    /// How often it was seen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occurrence_count: Option<i64>,
}

/// A monitor or a service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NamedResource {
    pub(super) id: String,
    pub(super) name: String,
}

/// A part of a cluster or a resource: the pod, the node, the container a record is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Part {
    /// What it is: "Pod".
    pub(super) name: String,
    /// Which one: "checkout-7d9f".
    pub(super) value: String,
    /// The label it was read from, by which the Dashboard links it.
    pub(super) key: String,
}

/// A part, and how many of a problem's incidents and alerts are about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct CountedPart {
    #[serde(flatten)]
    pub(super) part: Part,
    pub(super) count: usize,
}

/// What the investigation of a problem found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Finding {
    pub(super) ai_run_id: String,
    pub(super) text: String,
    /// `tldr` for the investigation's short summary, `report` for the one its report opens with.
    pub(super) source: &'static str,
    #[serde(serialize_with = "iso")]
    pub(super) at: DateTime<Utc>,
}

/// The hours of the day, in UTC, a problem tends to start in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TimeOfDay {
    pub(super) start_hour_utc: u32,
    pub(super) hours: u32,
    /// How many of its times fell there, of how many.
    pub(super) count: usize,
    pub(super) total: usize,
    /// On how many of the days it came up.
    pub(super) days: usize,
    pub(super) total_days: usize,
}

/// Incidents and alerts with one cause: what raised them is the same.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Problem {
    /// An opaque name of the problem, the same every time.
    pub(super) key: String,
    pub(super) title: String,
    pub(super) occurrence_count: usize,
    pub(super) recent_occurrence_count: usize,
    pub(super) previous_occurrence_count: usize,
    pub(super) investigation_count: usize,
    /// How many of its incidents and alerts were investigated.
    pub(super) subject_count: usize,
    pub(super) is_recurring: bool,
    #[serde(serialize_with = "iso")]
    pub(super) first_seen_at: DateTime<Utc>,
    #[serde(serialize_with = "iso")]
    pub(super) last_seen_at: DateTime<Utc>,
    /// The incident or alert investigated last.
    pub(super) latest_subject: SubjectLink,
    pub(super) objects: Vec<CountedPart>,
    /// The monitors that raised it, on the pages of a project's incidents and alerts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) monitors: Option<Vec<NamedResource>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) latest_finding: Option<Finding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) latest_next_step: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) time_of_day: Option<TimeOfDay>,
    pub(super) verdicts: Verdicts,
    pub(super) fixes: ProblemFixes,
}

/// What people, and the grader, made of a problem's findings.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Verdicts {
    pub(super) confirmed: usize,
    pub(super) rejected: usize,
    pub(super) matched: usize,
    pub(super) partly_matched: usize,
    pub(super) mismatched: usize,
}

/// How the fixes of a problem went.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProblemFixes {
    pub(super) proposed: usize,
    pub(super) applied: usize,
    pub(super) verified: usize,
    pub(super) failed: usize,
    pub(super) awaiting_approval: usize,
}

/// A part that came up more than once.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Hotspot {
    #[serde(flatten)]
    pub(super) part: Part,
    pub(super) occurrence_count: usize,
    pub(super) investigation_count: usize,
    pub(super) problem_count: usize,
    #[serde(serialize_with = "iso")]
    pub(super) last_seen_at: DateTime<Utc>,
}

/// Where the fixes of the window stand.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FixOutcomes {
    pub(super) total: usize,
    pub(super) planning: usize,
    pub(super) awaiting_approval: usize,
    pub(super) applied_automatically: usize,
    pub(super) applied_after_approval: usize,
    pub(super) dismissed: usize,
    pub(super) no_fix_found: usize,
    pub(super) verified: usize,
    pub(super) failed: usize,
    pub(super) verifying: usize,
    /// Where people approved them, once somebody did.
    #[serde(skip_serializing_if = "ApprovedFrom::is_nowhere")]
    pub(super) approved_from: ApprovedFrom,
}

/// Where fixes were approved.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApprovedFrom {
    pub(super) dashboard: usize,
    pub(super) slack: usize,
    pub(super) microsoft_teams: usize,
}

impl ApprovedFrom {
    const fn is_nowhere(&self) -> bool {
        self.dashboard + self.slack + self.microsoft_teams == 0
    }
}

/// What a day of the window counts.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TrendDay {
    pub(super) date: String,
    pub(super) investigations: usize,
    pub(super) failed_investigations: usize,
    pub(super) fixes: usize,
}

/// The insights of a project's incidents, or of its alerts
/// (`Common/Types/AI/IncidentAlertAiInsights.ts`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInsights {
    #[serde(flatten)]
    pub(super) activity: ActivityInsights,
    pub(super) subject_kind: SubjectKind,
    pub(super) coverage: Coverage,
    /// The monitors and the services that came up more than once.
    pub(super) monitors: Vec<ResourceHotspot>,
    pub(super) services: Vec<ResourceHotspot>,
    pub(super) fix_task_outcomes: FixTaskOutcomes,
    /// Whether the reader may read no fixes: none are counted then.
    pub(super) fixes_hidden: bool,
}

/// How much of what came up was investigated.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Coverage {
    pub(super) subjects: usize,
    pub(super) investigated_subjects: usize,
    /// Why the others were not, the most frequent reason first.
    pub(super) not_investigated: Vec<NotInvestigated>,
}

/// How many were not investigated for one reason (`InvestigationNotStartedCode`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NotInvestigated {
    pub(super) code: String,
    pub(super) count: usize,
}

/// A monitor or a service that came up more than once.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ResourceHotspot {
    #[serde(flatten)]
    pub(super) resource: NamedResource,
    pub(super) occurrence_count: usize,
    /// How many of its incidents or alerts were investigated.
    pub(super) subject_count: usize,
    pub(super) investigation_count: usize,
    pub(super) problem_count: usize,
    #[serde(serialize_with = "iso")]
    pub(super) last_seen_at: DateTime<Utc>,
}

/// Where the fix pull requests of the window stand.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FixTaskOutcomes {
    pub(super) total: usize,
    pub(super) pull_requests_opened: usize,
    pub(super) no_fix_found: usize,
    pub(super) in_progress: usize,
    pub(super) failed: usize,
    pub(super) cancelled: usize,
}

/// What an insight says. Within a tone they rank in this order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
pub(super) enum InsightKind {
    /// A problem keeps coming back.
    #[default]
    RecurringProblem,
    /// Fixes were applied and the problem stayed.
    FixesDidNotHelp,
    /// OneUptime AI was kept from investigating.
    NotInvestigated,
    /// Something is wrong that nobody was paged for yet.
    RiskSpotted,
    /// Fixes wait for a person.
    FixesAwaitingApproval,
    /// Several problems have one part, monitor or service in common.
    Hotspot,
    /// A problem was fixed and has not come back.
    ProblemStopped,
    /// Fixes were applied without asking.
    FixedAutomatically,
    /// People approved every fix, and each one could have been applied without asking.
    ReadyForAutomaticFixes,
}

/// How much an insight matters, the most first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
pub(super) enum Tone {
    #[default]
    Critical,
    Warning,
    Pattern,
    Positive,
}

/// One insight. What a kind does not say is left out.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Insight {
    pub(super) kind: InsightKind,
    pub(super) tone: Tone,
    pub(super) count: usize,
    /// Of how many.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) recent_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) previous_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) problem_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) title: Option<String>,
    #[serde(serialize_with = "iso_if_set", skip_serializing_if = "Option::is_none")]
    pub(super) first_seen_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "iso_if_set", skip_serializing_if = "Option::is_none")]
    pub(super) last_seen_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "iso_if_set", skip_serializing_if = "Option::is_none")]
    pub(super) fixed_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) finding: Option<Finding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) next_step: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) time_of_day: Option<TimeOfDay>,
    /// The part a hotspot is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) object: Option<Part>,
    /// The parts a problem is mostly about.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) objects: Vec<Part>,
    /// The monitor or the service a hotspot is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) monitor: Option<NamedResource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) service: Option<NamedResource>,
    /// The monitors that raise a problem.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) monitors: Vec<NamedResource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) problem_count: Option<usize>,
    #[serde(flatten)]
    pub(super) behind_it: Evidence,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) verified_count: Option<usize>,
    /// The fixes that wait for a second person after the reader.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) approved_first_by_reader_count: Option<usize>,
    /// The finding a risk is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) insight_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) insight_severity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) insight_type: Option<String>,
    /// Why nothing was investigated (`InvestigationNotStartedCode`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reason: Option<String>,
}

/// The incidents and alerts behind an insight.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Evidence {
    /// The one the insight opens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) subject: Option<SubjectLink>,
    /// The first few the reader may see.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) evidence: Vec<SubjectLink>,
    /// How many there are, those the reader may not see included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) evidence_count: Option<usize>,
}

/// A moment as JavaScript's `Date.toISOString` writes it.
pub(super) fn iso<S: Serializer>(at: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&to_iso_string(*at))
}

pub(super) fn iso_if_set<S: Serializer>(
    at: &Option<DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    at.map(to_iso_string).serialize(serializer)
}
