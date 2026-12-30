//! Which of a project's open problems belong together, so that one cause takes one row.
//!
//! One cause shows in several places: an exception, the requests that fail with it, the lines it
//! logs, and the same again in the services that call the one it is in. The problem that names the
//! cause best stands in front, and the others wait behind it ([`waiting`]). No other fault may be
//! put behind it, so:
//!
//! - two problems belong together when they show the same error, or when they began at the same
//!   time; on one service, two that show different errors never do, nor two of one kind;
//! - the callers of a service wait behind what goes wrong in it, never the other way round;
//! - what a deploy or a feature flag broke waits only behind the same change to another service;
//! - what says itself what is to be changed, such as a request with a query per item, is a cause
//!   of its own, and what a person said something about keeps its place.

use std::collections::HashMap;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use uuid::Uuid;

use super::{
    severity_rank, DEPLOY_REGRESSION, ERROR_LOG_SPIKE, EXCEPTION_SPIKE, FEATURE_FLAG_REGRESSION,
    LLM_BAD_ANSWER_SPIKE, LLM_COST_REGRESSION, LLM_TOOL_LOOP, LOG_ERROR_PATTERN, NEW_EXCEPTION,
    PRODUCT_FUNNEL_DROP, RUM_FRUSTRATION_SPIKE, RUM_WEB_VITALS_REGRESSION, TRACE_FAILING_OPERATION,
    TRACE_LATENCY_REGRESSION,
};

/// How far apart two problems are found that began at the same time: most looks come once an hour
/// and read the hour before, and a new exception is found within a scan.
const TOGETHER_WITHIN: ChronoDuration = ChronoDuration::minutes(90);

/// How far apart two services first raise the exceptions of one cause. When that was is known,
/// however late they are found.
const RAISED_WITHIN: ChronoDuration = ChronoDuration::minutes(15);

/// What broke with a change that somebody just made, and can still take back.
pub(super) const BROKE_WITH_A_CHANGE: [&str; 2] = [DEPLOY_REGRESSION, FEATURE_FLAG_REGRESSION];

/// What one cause shows as, what names it best first. A kind of insight that is not among them
/// says itself what is to be changed, or asks for nobody's attention.
const KINDS: [&[&str]; 12] = [
    &BROKE_WITH_A_CHANGE,
    &[NEW_EXCEPTION, EXCEPTION_SPIKE],
    &[TRACE_FAILING_OPERATION],
    &[LLM_BAD_ANSWER_SPIKE],
    &[TRACE_LATENCY_REGRESSION],
    &[LLM_TOOL_LOOP],
    &[LOG_ERROR_PATTERN],
    &[ERROR_LOG_SPIKE],
    &[LLM_COST_REGRESSION],
    &[RUM_WEB_VITALS_REGRESSION],
    &[RUM_FRUSTRATION_SPIKE],
    &[PRODUCT_FUNNEL_DROP],
];

/// The place of a kind of insight in [`KINDS`].
fn rank(insight_type: &str) -> Option<usize> {
    KINDS.iter().position(|kinds| kinds.contains(&insight_type))
}

/// How much of two messages is compared: one of them may have been cut.
const COMPARED_LENGTH: usize = 200;

/// The fewest characters of an error's message that tell it from other errors in a longer text.
const TELLING_LENGTH: usize = 12;

/// How much of a run of words is looked for in a log line, whose pattern is cut.
const LOOKED_FOR_LENGTH: usize = 60;

/// What a problem says went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Says {
    /// The change that broke it: a commit, or a feature flag.
    Change(String),
    /// The error that was raised, by its type and its message: either may be empty.
    Error {
        /// Such as `TypeError`.
        kind: String,
        /// With a placeholder for each value that differs from time to time.
        message: String,
    },
    /// A text that an error was answered or logged with.
    Text(String),
    /// Nothing but that something got worse.
    Nothing,
}

impl Says {
    /// Whether both tell of the same error, where that can be told.
    fn is_the_same_error(&self, other: &Self) -> Option<bool> {
        match (self, other) {
            (
                Self::Error { kind, message },
                Self::Error {
                    kind: other_kind,
                    message: other_message,
                },
            ) => {
                let is_same = |one: &str, other: &str| {
                    let compared =
                        |text: &str| text.chars().take(COMPARED_LENGTH).collect::<String>();
                    (!one.is_empty() && !other.is_empty()).then(|| compared(one) == compared(other))
                };
                match is_same(kind, other_kind) {
                    Some(false) => Some(false),
                    _ => is_same(message, other_message),
                }
            }
            (Self::Text(text), Self::Error { message, .. })
            | (Self::Error { message, .. }, Self::Text(text)) => {
                tells_of(text, message).then_some(true)
            }
            (Self::Text(text), Self::Text(other)) => {
                (tells_of(text, other) || tells_of(other, text)).then_some(true)
            }
            _ => None,
        }
    }
}

/// Whether `text` has the words of `message` in it: the longest run of them that a log line keeps
/// as it is. It folds numbers and names in its own way, and may escape quotes and lines.
fn tells_of(text: &str, message: &str) -> bool {
    let folded = |letter: char| {
        letter.is_ascii_digit() || matches!(letter, '<' | '>' | '\'' | '"' | '`' | '\\' | '\n')
    };
    message
        .split(folded)
        .map(str::trim)
        .max_by_key(|run| run.chars().count())
        .is_some_and(|run| {
            let looked_for: String = run.chars().take(LOOKED_FOR_LENGTH).collect();
            looked_for.chars().count() >= TELLING_LENGTH && text.contains(&looked_for)
        })
}

/// An open problem, as far as it says what it belongs with.
#[derive(Debug, Clone)]
pub struct Problem {
    /// The insight.
    pub id: Uuid,
    /// `AIInsightType`.
    pub insight_type: String,
    /// `AIInsightSeverity`.
    pub severity: String,
    /// The service it was found in, or another resource. Nobody knows what belongs with a problem
    /// of no place.
    pub place: Option<Uuid>,
    /// Whether an owner or a label sets its place apart from somebody in the project.
    pub is_set_apart: bool,
    /// What it says went wrong.
    pub says: Says,
    /// When it began: when its exception was first raised or its deploy happened, else when it
    /// was first found.
    pub began: DateTime<Utc>,
    /// Whether it was there as soon as its place was known, so that nobody can tell when it began.
    pub was_there_before: bool,
    /// Whether it stays in front, whatever it belongs with: a person said something about it, or
    /// its fix is on its way.
    pub keeps_its_place: bool,
    /// The one it waits behind already.
    pub behind: Option<Uuid>,
}

impl Problem {
    /// Whether what is first known of at `began` may be older than that: its place is known only
    /// since `known_since`, and the looks had not come round once without it.
    pub(super) fn may_be_older(began: DateTime<Utc>, known_since: DateTime<Utc>) -> bool {
        began < known_since + TOGETHER_WITHIN
    }

    /// Whether both began at the same time, as far as anybody can tell. What was there before a
    /// deploy was not broken by it.
    fn began_with(&self, first: &Self) -> bool {
        let later = self.began - first.began;
        let is_older_than_the_deploy = later < ChronoDuration::zero()
            && first.insight_type == DEPLOY_REGRESSION
            && self.insight_type != DEPLOY_REGRESSION;
        let within = match (self.insight_type.as_str(), first.insight_type.as_str()) {
            (NEW_EXCEPTION, NEW_EXCEPTION) => RAISED_WITHIN,
            _ => TOGETHER_WITHIN,
        };
        !self.was_there_before
            && !first.was_there_before
            && !is_older_than_the_deploy
            && later.abs() <= within
    }

    /// Whether it belongs behind `first`. `comes_first` says whether that one goes first by its
    /// kind, its severity and its age, and `calls` whether one service calls another.
    fn belongs_behind(
        &self,
        first: &Self,
        comes_first: bool,
        calls: &dyn Fn(Uuid, Uuid) -> bool,
    ) -> bool {
        let (Some(place), Some(first_place)) = (self.place, first.place) else {
            return false;
        };
        let (kind, first_kind) = (rank(&self.insight_type), rank(&first.insight_type));
        let of_a_change = BROKE_WITH_A_CHANGE.contains(&self.insight_type.as_str());
        if place == first_place {
            // Two of one kind on one place are two findings of its detector.
            return comes_first
                && !of_a_change
                && first.insight_type != self.insight_type
                && self
                    .says
                    .is_the_same_error(&first.says)
                    .unwrap_or_else(|| first_kind != kind && self.began_with(first));
        }
        // Whoever reads the one that waits has to be able to read the one in front.
        if first.is_set_apart {
            return false;
        }
        if of_a_change {
            let is_the_same_change =
                matches!(self.says, Says::Change(_)) && self.says == first.says;
            return comes_first && is_the_same_change && self.began_with(first);
        }
        // Of two of one kind, the one in the service that is called says better what went wrong.
        let goes_first = first_kind < kind
            || (first_kind == kind && (comes_first || !calls(first_place, place)));
        goes_first
            && calls(place, first_place)
            && (self.says.is_the_same_error(&first.says) == Some(true) || self.began_with(first))
    }
}

/// The problems that wait, each with the one that stands in front of it. The one in front waits
/// behind nobody, and has behind it whatever belongs with it, also through another one.
pub fn waiting(problems: &[&Problem], calls: &dyn Fn(Uuid, Uuid) -> bool) -> HashMap<Uuid, Uuid> {
    let mut problems: Vec<&Problem> = problems
        .iter()
        .copied()
        .filter(|problem| rank(&problem.insight_type).is_some())
        .collect();
    problems.sort_by_key(|problem| {
        (
            rank(&problem.insight_type),
            severity_rank(&problem.severity),
            problem.began,
            problem.id,
        )
    });
    let next: Vec<Option<usize>> = (0..problems.len())
        .map(|index| next_of(&problems, index, calls))
        .collect();
    (0..problems.len())
        .filter_map(|index| {
            let first = front_of(index, &next);
            (first != index).then(|| (problems[index].id, problems[first].id))
        })
        .collect()
}

/// The one that the problem at `index` belongs behind, if any. Of several, one that shows the same
/// error, else a change to its own service, which is told of half an hour after what it broke, else
/// the one it waits behind already, else one on the same place, else the one that began the closest
/// to it.
fn next_of(
    problems: &[&Problem],
    index: usize,
    calls: &dyn Fn(Uuid, Uuid) -> bool,
) -> Option<usize> {
    let problem = problems[index];
    if problem.keeps_its_place {
        return None;
    }
    (0..problems.len())
        .filter(|first| {
            *first != index && problem.belongs_behind(problems[*first], *first < index, calls)
        })
        .min_by_key(|first| {
            let other = problems[*first];
            let is_a_change_to_it = problem.place == other.place
                && BROKE_WITH_A_CHANGE.contains(&other.insight_type.as_str());
            (
                problem.says.is_the_same_error(&other.says) != Some(true),
                !is_a_change_to_it,
                problem.behind != Some(other.id),
                problem.place != other.place,
                (problem.began - other.began).abs(),
                *first,
            )
        })
}

/// The one in front of the problem at `index`, which may be that problem itself. Where services
/// call each other in a circle, it is the one of the circle that comes first.
fn front_of(index: usize, next: &[Option<usize>]) -> usize {
    let mut passed = vec![index];
    let mut at = index;
    while let Some(first) = next[at] {
        if let Some(circle) = passed.iter().position(|other| *other == first) {
            return passed[circle..].iter().copied().min().unwrap_or(first);
        }
        passed.push(first);
        at = first;
    }
    at
}

#[cfg(test)]
#[path = "related_tests.rs"]
mod tests;
