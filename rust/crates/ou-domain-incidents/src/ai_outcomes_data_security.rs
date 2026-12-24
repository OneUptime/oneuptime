//! AI Results for Data Security (`#15183`): what OneUptime AI did about the project's Data
//! Security issues, its verdicts on them, and the leaks pull requests' production reviews
//! caught against the issues found after - the counts of `POST /ai-activity/outcomes` and the
//! records `POST /ai-activity/outcomes/records` opens for them.
//!
//! A port of Node's `Server/Utils/AI/Outcomes` at `9d77202ce4e`: the Data Security reads of
//! `AiOutcomesReader`, their counts in `AiOutcomesBuilder`, and `AiOutcomesIssueVerdicts` and
//! `AiOutcomesLeaks`. Who sees what, as there:
//!
//! - OneUptime AI's proposals and the record of each time it analyzed an issue are read under
//!   the caller's own permissions, which read only those of the issues the caller may read
//!   (`@CanAccessIfCanReadOn("dataSecurityIssue")`). A caller who may not read the proposals gets
//!   no Data Security numbers (null); one who may not read the records of its work gets no count
//!   of the issues it analyzed (null).
//! - Its verdicts on issues are read with the caller's permissions too: a caller who may not read
//!   Data Security issues gets none. Whether a store is marked public by design - how a by-design
//!   verdict is agreed with - is read as OneUptime: a flag that is counted, never shown.
//! - The leaks pull requests' production reviews caught, against the issues the scans found
//!   after: only for a caller who may read the project's code repositories and its Data Security
//!   issues. The reviews are read as OneUptime (an AI run is private to its author in the run
//!   table); only dates, check ids and each pull request's number, title and address leave.
//!
//! Every read goes through the app's database service ([`PgService`]), as Node's went through
//! its services: a read refused for permission or plan leaves its part out, never zeros. Bounded
//! as every part of the page is: the window's newest `AI_OUTCOMES_SCAN_LIMIT` rows of each kind.

use crate::ai_activity::{
    is_in_outcomes_window, outcomes_clip_text, outcomes_week_index, outcomes_window_start,
    AI_OUTCOMES_SCAN_LIMIT, AI_OUTCOMES_WEEK_COUNT,
};
use crate::setup_health::model::locale_compare;
use crate::state::DomainError;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{find_table, relation_id, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// How much of a record's text travels with it (`AI_OUTCOMES_RECORDS_TEXT_MAX_LENGTH`).
const RECORDS_TEXT_MAX_LENGTH: usize = 300;

/// The column each way a proposal settles is dated by (`DATA_SECURITY_SETTLED_AT_COLUMNS`): a
/// change made, one that could not be made, one a person dismissed. Each is read on its own, as
/// its own date falls in the window.
const SETTLED_AT_COLUMNS: [&str; 3] = ["appliedAt", "failedAt", "dismissedAt"];

/// `DataSecurityAiVerdict`.
const VERDICTS: [&str; 4] = ["Real", "LikelyByDesign", "LikelyWrongFinding", "CannotTell"];

/// `CodeFixTaskType.GitHubPullRequestProductionReview`: a pull request's production review task.
const PRODUCTION_REVIEW_TASK_TYPE: &str = "GitHubPullRequestProductionReview";

/// `PRODUCTION_REVIEW_LEAK_CHECK_IDS`: the Data Security checks a production review's point is
/// the early form of - the check that would find the same leak after it merged.
pub const PRODUCTION_REVIEW_LEAK_CHECK_IDS: &[&str] = &[
    "sensitive-data-in-telemetry",
    "secrets-in-telemetry",
    "sensitive-data-to-ai",
    "new-personal-data-column",
    "plaintext-passwords",
    "card-numbers-readable",
    "card-security-codes-stored",
    // `INFRASTRUCTURE_LEAK_CHECK_IDS`.
    "public-read",
    "public-write",
    "public-access-not-blocked",
    "internet-reachable",
    "open-to-all-addresses",
    "snapshot-public",
    "snapshot-shared-externally",
    "not-encrypted-at-rest",
    "encryption-in-transit-not-enforced",
    "weak-tls",
    "no-backups",
    "no-point-in-time-recovery",
    "deletion-protection-off",
    "deleted-data-not-recoverable",
    "access-not-logged",
    "shared-key-access",
    "object-acls-enabled",
];

/// What refusing a part the caller may not read says (`AiOutcomesReader.readRecords`).
pub const CANNOT_READ_PART_MESSAGE: &str =
    "Your role cannot read what this number counts. A Project Admin can give you access.";

// ============================================================================
// Rows (`AiOutcomesBuilder`'s inputs)
// ============================================================================

/// A proposal OneUptime AI made for a Data Security issue that settled in the window
/// (`AiOutcomesDataSecurityProposalRow`): a change made (`appliedAt`), one that could not be made
/// (`failedAt`), or one a person dismissed (`dismissedAt`).
#[derive(Debug, Clone, PartialEq)]
pub struct DataSecurityProposalRow {
    /// The proposal's id.
    pub id: String,
    /// When it settled: the moment its week counts it at.
    pub settled_at: DateTime<Utc>,
    /// `DataSecurityAiProposalStatus`, as stored.
    pub status: Option<String>,
    /// `DataSecurityAiProposalKind`, as stored.
    pub kind: Option<String>,
    /// A person approved it (`approvedByUserId`); one made without asking was not.
    pub is_approved_by_person: bool,
    /// When the issue's own check passed after the change, when it has.
    pub verified_at: Option<DateTime<Utc>>,
    /// The issue it was for.
    pub data_security_issue_id: Option<String>,
    /// When its issue opened (`firstDetectedAt`), when the caller may read it.
    pub issue_opened_at: Option<DateTime<Utc>>,
}

/// A time OneUptime AI analyzed a Data Security issue (`DataSecurityAiDecision`).
#[derive(Debug, Clone, PartialEq)]
pub struct DataSecurityAnalysisRow {
    /// The decision's id.
    pub id: String,
    /// When it was recorded.
    pub created_at: DateTime<Utc>,
    /// The issue it analyzed.
    pub data_security_issue_id: Option<String>,
}

/// A Data Security issue OneUptime AI analyzed (`AiOutcomesIssueVerdictReadRow`): when it wrote
/// its verdict - the week it counts in - the verdict, where the issue stands, and whether its
/// store is marked public by design.
#[derive(Debug, Clone, PartialEq)]
pub struct IssueVerdictRow {
    /// The issue's id.
    pub id: String,
    /// The issue's title.
    pub title: String,
    /// When OneUptime AI wrote its analysis (`aiAnalyzedAt`).
    pub created_at: DateTime<Utc>,
    /// `DataSecurityAiVerdict`, as stored.
    pub verdict: Option<String>,
    /// `DataSecurityIssueStatus`, as stored.
    pub status: Option<String>,
    /// Its store is marked public by design.
    pub is_store_public_by_design: bool,
}

/// One leak caught in a pull request, with the review it was caught in
/// (`AiOutcomesCaughtLeakRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct CaughtLeakRow {
    /// The review task's run id.
    pub run_id: String,
    /// The leak's key on the review.
    pub key: String,
    /// The Data Security check it is the early form of.
    pub check_id: String,
    /// When a review first posted it.
    pub created_at: DateTime<Utc>,
    /// When a later review no longer found it: fixed in the pull request.
    pub fixed_at: Option<DateTime<Utc>>,
    /// The pull request's number.
    pub pull_request_number: Option<i64>,
    /// The pull request's title (the review task's).
    pub pull_request_title: Option<String>,
    /// The pull request's page on its host, when it is a web address.
    pub pull_request_url: Option<String>,
}

/// One issue a scan opened on a check a pull request's rules catch early
/// (`AiOutcomesFoundLeakRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct FoundLeakRow {
    /// The issue's id.
    pub issue_id: String,
    /// The issue's title.
    pub title: String,
    /// The issue's check.
    pub check_id: String,
    /// When it was first detected.
    pub created_at: DateTime<Utc>,
}

/// The leaks of the window, caught and found (`AiOutcomesLeakRows`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeakRows {
    /// Caught in pull requests.
    pub caught: Vec<CaughtLeakRow>,
    /// Found after they shipped.
    pub found: Vec<FoundLeakRow>,
    /// The scan limit was reached: the newest were counted.
    pub is_partial: bool,
}

/// The Data Security parts' rows, as read for the caller: `None` for a part the caller may not
/// read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataSecurityOutcomeRows {
    /// The settled proposals; `None` leaves Data Security out.
    pub proposals: Option<Vec<DataSecurityProposalRow>>,
    /// The analyses; `None` leaves `issuesAnalyzed` null.
    pub analyses: Option<Vec<DataSecurityAnalysisRow>>,
    /// The issues OneUptime AI gave a verdict on; `None` leaves `issueVerdicts` null.
    pub issue_verdicts: Option<Vec<IssueVerdictRow>>,
    /// The leaks; `None` leaves `leaks` null.
    pub leaks: Option<LeakRows>,
    /// A read reached `AI_OUTCOMES_SCAN_LIMIT`.
    pub is_partial: bool,
}

// ============================================================================
// Outcomes (`AiOutcomesBuilder`)
// ============================================================================

/// `getDataSecurityChangeOutcome`: what came of a change OneUptime AI made for a Data Security
/// issue - a change that stands is proven once the issue's own check passed after it, and waits
/// for the check until then; one a person took back is undone. A proposal no change came of
/// (dismissed) is no change.
pub fn data_security_change_outcome(
    status: Option<&str>,
    verified_at: Option<DateTime<Utc>>,
) -> Option<&'static str> {
    match status {
        Some("Applied" | "AppliedWithoutAsking") => Some(if verified_at.is_none() {
            "waiting"
        } else {
            "proven"
        }),
        Some("Undone") => Some("undone"),
        Some("Failed") => Some("failed"),
        _ => None,
    }
}

/// `getDataSecurityProposalOutcome`: what a person did with a proposal that waited for them -
/// dismissed it, or approved it, and the change was then made or could not be. A change made
/// without asking waited for nobody.
pub fn data_security_proposal_outcome(
    status: Option<&str>,
    is_approved_by_person: bool,
) -> Option<&'static str> {
    if status == Some("Dismissed") {
        return Some("dismissed");
    }
    (is_approved_by_person && data_security_change_outcome(status, None).is_some())
        .then_some("approved")
}

/// `getIssueVerdictOutcome`: whether what people decided about an issue agreed with OneUptime
/// AI's verdict on it, or that nobody decided yet. `None` for a verdict this server does not
/// know.
pub fn issue_verdict_outcome(
    verdict: Option<&str>,
    status: Option<&str>,
    is_store_public_by_design: bool,
) -> Option<&'static str> {
    let verdict = verdict.filter(|verdict| VERDICTS.contains(verdict))?;
    if verdict == "CannotTell" {
        return Some("cannotTell");
    }
    let status = match status {
        None | Some("" | "Open") => return Some("waiting"),
        Some(status) => status,
    };
    match verdict {
        "Real" => Some(if status == "Not an issue" {
            "disagreed"
        } else {
            "agreed"
        }),
        "LikelyByDesign" => Some(if status == "Resolved" && !is_store_public_by_design {
            "disagreed"
        } else {
            "agreed"
        }),
        _ => Some(if status == "Not an issue" {
            "agreed"
        } else {
            "disagreed"
        }),
    }
}

/// `getLeakOutcome`: where a leak counts - fixed or still open in its pull request, or found
/// after.
pub const fn leak_outcome(is_caught: bool, fixed_at: Option<DateTime<Utc>>) -> &'static str {
    if !is_caught {
        "foundAfter"
    } else if fixed_at.is_some() {
        "fixed"
    } else {
        "open"
    }
}

/// What the Data Security parts add to each week of the window (`AiOutcomesWeek`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DataSecurityWeek {
    /// `dataSecurityChangesProven`.
    pub changes_proven: usize,
    /// `dataSecurityChangesMade`.
    pub changes_made: usize,
    /// `verdictsAgreed`.
    pub verdicts_agreed: usize,
    /// `verdictsDecided`.
    pub verdicts_decided: usize,
    /// `leaksCaught`.
    pub leaks_caught: usize,
    /// `leaksCounted`.
    pub leaks_counted: usize,
}

/// The Data Security parts of `AiOutcomes`, counted: `dataSecurity`, `issueVerdicts` and `leaks`
/// (each null when its rows are), and what they add to each week.
#[derive(Debug, Clone, PartialEq)]
pub struct DataSecurityCounts {
    /// `AiOutcomes.dataSecurity`.
    pub data_security: Value,
    /// `AiOutcomes.issueVerdicts`.
    pub issue_verdicts: Value,
    /// `AiOutcomes.leaks`.
    pub leaks: Value,
    /// Per week of the window, oldest first.
    pub weeks: Vec<DataSecurityWeek>,
}

/// The middle value, or the mean of the two middle ones (`getMedian`); `values` not empty.
fn median(values: &mut [f64]) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let middle = values.len() / 2;
    if values.len() % 2 == 1 {
        values[middle]
    } else {
        (values[middle - 1] + values[middle]) / 2.0
    }
}

/// One kind of change (`AiOutcomesDataSecurityKind`) and its own counts.
#[derive(Debug, Default)]
struct KindCounts {
    proven: usize,
    waiting: usize,
    undone: usize,
    failed: usize,
    approved: usize,
    dismissed: usize,
}

impl KindCounts {
    fn add(&mut self, outcome: &str) {
        match outcome {
            "proven" => self.proven += 1,
            "waiting" => self.waiting += 1,
            "undone" => self.undone += 1,
            "failed" => self.failed += 1,
            "approved" => self.approved += 1,
            "dismissed" => self.dismissed += 1,
            _ => {}
        }
    }

    /// `getDataSecurityChangesMadeCount`: proven, waiting or undone - not the ones it could not
    /// make, which changed nothing.
    const fn made(&self) -> usize {
        self.proven + self.waiting + self.undone
    }
}

/// `countDataSecurity`: a proposal counts in the week it settled, an issue analyzed once however
/// often it was.
fn count_data_security(
    window_start: DateTime<Utc>,
    proposals: &[DataSecurityProposalRow],
    analyses: Option<&[DataSecurityAnalysisRow]>,
    weeks: &mut [DataSecurityWeek],
) -> Value {
    let mut changes = KindCounts::default();
    let mut decided = KindCounts::default();
    let mut kinds: Vec<(String, KindCounts)> = Vec::new();
    // Each issue a proven change was for: when it opened, and when its check first passed
    // after one.
    let mut check_passed: HashMap<String, (DateTime<Utc>, DateTime<Utc>)> = HashMap::new();

    for row in proposals {
        let Some(week) = outcomes_week_index(window_start, row.settled_at) else {
            continue;
        };
        let change = data_security_change_outcome(row.status.as_deref(), row.verified_at);
        let proposal =
            data_security_proposal_outcome(row.status.as_deref(), row.is_approved_by_person);
        if change.is_none() && proposal.is_none() {
            continue;
        }
        let kind_index = row
            .kind
            .as_deref()
            .filter(|kind| !kind.is_empty())
            .map(|kind| {
                kinds
                    .iter()
                    .position(|(name, _)| name == kind)
                    .unwrap_or_else(|| {
                        kinds.push((kind.to_string(), KindCounts::default()));
                        kinds.len() - 1
                    })
            });
        if let Some(proposal) = proposal {
            decided.add(proposal);
            if let Some(index) = kind_index {
                kinds[index].1.add(proposal);
            }
        }
        let Some(change) = change else {
            continue;
        };
        changes.add(change);
        if let Some(index) = kind_index {
            kinds[index].1.add(change);
        }
        // One it could not make changed nothing: no change of the week.
        if change != "failed" {
            weeks[week].changes_made += 1;
        }
        if change == "proven" {
            weeks[week].changes_proven += 1;
            note_check_passed(&mut check_passed, row);
        }
    }

    let mut minutes: Vec<f64> = check_passed
        .values()
        .map(|(opened_at, passed_at)| {
            // Milliseconds, as Node's dates hold them.
            (passed_at.timestamp_millis() - opened_at.timestamp_millis()) as f64 / 60_000.0
        })
        .collect();
    kinds.sort_by(|a, b| {
        b.1.made()
            .cmp(&a.1.made())
            .then_with(|| locale_compare(&a.0, &b.0))
    });
    let issues_analyzed = analyses.map_or(Value::Null, |rows| {
        let issues: HashSet<&str> = rows
            .iter()
            .filter(|row| outcomes_week_index(window_start, row.created_at).is_some())
            .filter_map(|row| row.data_security_issue_id.as_deref())
            .collect();
        json!(issues.len())
    });
    json!({
        "issuesAnalyzed": issues_analyzed,
        "changes": {
            "proven": changes.proven,
            "waiting": changes.waiting,
            "undone": changes.undone,
            "failed": changes.failed,
        },
        "proposals": { "approved": decided.approved, "dismissed": decided.dismissed },
        "kinds": kinds
            .iter()
            .map(|(kind, counts)| json!({
                "kind": kind,
                "proven": counts.proven,
                "waiting": counts.waiting,
                "undone": counts.undone,
                "failed": counts.failed,
                "approved": counts.approved,
                "dismissed": counts.dismissed,
            }))
            .collect::<Vec<_>>(),
        "medianMinutesToCheckPassed": if minutes.is_empty() {
            Value::Null
        } else {
            json!(median(&mut minutes).round() as i64)
        },
        "issuesCheckPassed": minutes.len(),
    })
}

/// `noteCheckPassed`: a proven change's issue, when it opened and when its check passed - the
/// first time it passed after a change counted here. An issue whose opening the caller could not
/// read, or that passed before it opened, says nothing of how long it took.
fn note_check_passed(
    check_passed: &mut HashMap<String, (DateTime<Utc>, DateTime<Utc>)>,
    row: &DataSecurityProposalRow,
) {
    let (Some(issue_id), Some(opened_at), Some(passed_at)) = (
        row.data_security_issue_id.as_deref(),
        row.issue_opened_at,
        row.verified_at,
    ) else {
        return;
    };
    if passed_at < opened_at {
        return;
    }
    let known = check_passed.get(issue_id);
    if known.is_none_or(|(_, known_passed_at)| passed_at < *known_passed_at) {
        check_passed.insert(issue_id.to_string(), (opened_at, passed_at));
    }
}

/// `countIssueVerdicts`.
fn count_issue_verdicts(
    window_start: DateTime<Utc>,
    rows: &[IssueVerdictRow],
    weeks: &mut [DataSecurityWeek],
) -> Value {
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    for row in rows {
        let Some(week) = outcomes_week_index(window_start, row.created_at) else {
            continue;
        };
        let Some(outcome) = issue_verdict_outcome(
            row.verdict.as_deref(),
            row.status.as_deref(),
            row.is_store_public_by_design,
        ) else {
            continue;
        };
        *counts.entry(outcome).or_default() += 1;
        match row.verdict.as_deref() {
            Some("Real") => *counts.entry("real").or_default() += 1,
            Some("LikelyByDesign") => *counts.entry("likelyByDesign").or_default() += 1,
            Some("LikelyWrongFinding") => *counts.entry("likelyWrongFinding").or_default() += 1,
            _ => {}
        }
        if matches!(outcome, "agreed" | "disagreed") {
            weeks[week].verdicts_decided += 1;
        }
        if outcome == "agreed" {
            weeks[week].verdicts_agreed += 1;
        }
    }
    let count = |key: &str| counts.get(key).copied().unwrap_or(0);
    json!({
        "agreed": count("agreed"),
        "disagreed": count("disagreed"),
        "waiting": count("waiting"),
        "cannotTell": count("cannotTell"),
        "real": count("real"),
        "likelyByDesign": count("likelyByDesign"),
        "likelyWrongFinding": count("likelyWrongFinding"),
    })
}

/// `countLeaks`: each leak in the week it was caught or found, and every week's bar its caught
/// ones out of all it counted.
fn count_leaks(
    window_start: DateTime<Utc>,
    rows: &LeakRows,
    weeks: &mut [DataSecurityWeek],
) -> Value {
    let mut fixed = 0usize;
    let mut open = 0usize;
    let mut found_after = 0usize;
    let all = rows
        .caught
        .iter()
        .map(|row| (row.created_at, true, row.fixed_at))
        .chain(rows.found.iter().map(|row| (row.created_at, false, None)));
    for (created_at, is_caught, fixed_at) in all {
        let Some(week) = outcomes_week_index(window_start, created_at) else {
            continue;
        };
        match leak_outcome(is_caught, fixed_at) {
            "fixed" => fixed += 1,
            "open" => open += 1,
            _ => found_after += 1,
        }
        weeks[week].leaks_counted += 1;
        if is_caught {
            weeks[week].leaks_caught += 1;
        }
    }
    json!({ "fixed": fixed, "open": open, "foundAfter": found_after })
}

/// The Data Security parts of the outcomes of the window that ends at `now`, counted as Node's
/// `AiOutcomesBuilder.build` counts them.
pub fn count_data_security_outcomes(
    now: DateTime<Utc>,
    rows: &DataSecurityOutcomeRows,
) -> DataSecurityCounts {
    let window_start = outcomes_window_start(now);
    let mut weeks = vec![DataSecurityWeek::default(); AI_OUTCOMES_WEEK_COUNT];
    let data_security = rows.proposals.as_deref().map_or(Value::Null, |proposals| {
        count_data_security(
            window_start,
            proposals,
            rows.analyses.as_deref(),
            &mut weeks,
        )
    });
    let issue_verdicts = rows
        .issue_verdicts
        .as_deref()
        .map_or(Value::Null, |verdicts| {
            count_issue_verdicts(window_start, verdicts, &mut weeks)
        });
    let leaks = rows.leaks.as_ref().map_or(Value::Null, |leaks| {
        count_leaks(window_start, leaks, &mut weeks)
    });
    DataSecurityCounts {
        data_security,
        issue_verdicts,
        leaks,
        weeks,
    }
}

// ============================================================================
// Reads (`AiOutcomesReader`, `AiOutcomesIssueVerdicts`, `AiOutcomesLeaks`)
// ============================================================================

/// Which of the Data Security parts a read is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataSecurityPart {
    /// `dataSecurityAnalyses`.
    Analyses,
    /// `dataSecurityChanges`.
    Changes,
    /// `dataSecurityProposals`.
    Proposals,
    /// `issueVerdicts`.
    IssueVerdicts,
    /// `leaks`.
    Leaks,
}

impl DataSecurityPart {
    /// The part a records request names, when it is one of these.
    pub fn of_request(part: &str) -> Option<Self> {
        match part {
            "dataSecurityAnalyses" => Some(Self::Analyses),
            "dataSecurityChanges" => Some(Self::Changes),
            "dataSecurityProposals" => Some(Self::Proposals),
            "issueVerdicts" => Some(Self::IssueVerdicts),
            "leaks" => Some(Self::Leaks),
            _ => None,
        }
    }

    /// The part's name in a request and an answer.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Analyses => "dataSecurityAnalyses",
            Self::Changes => "dataSecurityChanges",
            Self::Proposals => "dataSecurityProposals",
            Self::IssueVerdicts => "issueVerdicts",
            Self::Leaks => "leaks",
        }
    }
}

/// Node's `readIfPermitted`: a read the caller may not make (`NotAuthorizedException`,
/// `PaymentRequiredException`) is `None`; any other failure fails the request.
fn permitted<T>(result: Result<T, DbError>) -> Result<Option<T>, DomainError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// A moment as the database service hands it: ISO text, or a date on the wire.
pub(crate) fn date_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = match value? {
        Value::String(text) => text.as_str(),
        Value::Object(wire) => wire.get("value")?.as_str()?,
        _ => return None,
    };
    DateTime::parse_from_rfc3339(text.trim())
        .map(|at| at.with_timezone(&Utc))
        .ok()
}

/// A row's id, or a reference's, lower-cased.
pub(crate) fn id_of(value: Option<&Value>) -> Option<String> {
    relation_id::read(value?).map(|id| id.to_lowercase())
}

/// A row's text, when it has some.
pub(crate) fn text_of(row: &Map<String, Value>, column: &str) -> Option<String> {
    row.get(column)
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

/// An ISO moment for a query.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `QueryHelper.inBetween(start, end)`, or `greaterThanEqualTo(start)` with no end.
pub(crate) fn window_query(start: DateTime<Utc>, end: Option<DateTime<Utc>>) -> Value {
    match end {
        Some(end) => {
            json!({ "_type": "InBetween", "startValue": iso(start), "endValue": iso(end) })
        }
        None => json!({ "_type": "GreaterThanOrEqual", "value": iso(start) }),
    }
}

/// `QueryHelper.any(ids)`.
pub(crate) fn any_of(ids: &[String]) -> Value {
    json!({ "_type": "Includes", "value": ids })
}

/// The Data Security reads of the outcomes, made as `props` in `project_id` (lower-cased) through
/// `service`.
#[derive(Clone, Copy)]
pub struct DataSecurityReads<'a> {
    /// The app's database service.
    pub service: &'a PgService,
    /// The caller's own, tenant-pinned props.
    pub props: &'a InteractionProps,
    /// The project.
    pub project_id: &'a str,
}

impl std::fmt::Debug for DataSecurityReads<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataSecurityReads")
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

impl DataSecurityReads<'_> {
    /// One read of `table`, newest first by `sort` when given, as the caller or as OneUptime.
    async fn find(
        &self,
        table: &str,
        query: Map<String, Value>,
        columns: &[&str],
        sort: Option<&str>,
        limit: usize,
        as_root: bool,
    ) -> Result<Vec<Map<String, Value>>, DbError> {
        let descriptor = find_table(table)
            .ok_or_else(|| DbError::Database(format!("The schema has no table {table}.")))?;
        let select: Map<String, Value> = columns
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let sort = sort.map(|column| Map::from_iter([(column.to_string(), json!("DESC"))]));
        let root = InteractionProps::root();
        let props = if as_root { &root } else { self.props };
        let mut query = query;
        query.insert("projectId".to_string(), json!(self.project_id));
        let found = self
            .service
            .find_by(
                descriptor,
                query,
                Some(&select),
                sort.as_ref(),
                0,
                u32::try_from(limit.max(1)).unwrap_or(u32::MAX),
                props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// `readDataSecurityProposals`: the proposals that settled in the window, one read for each
    /// way a proposal settles, by its own date - so a proposal made weeks before it was approved
    /// counts when the change was made. States and dates only. `None` when the caller may not
    /// read them; the flag says a read reached the scan limit.
    async fn settled_proposals(
        &self,
        window_start: DateTime<Utc>,
        window_end: Option<DateTime<Utc>>,
    ) -> Result<(Option<Vec<DataSecurityProposalRow>>, bool), DomainError> {
        let mut reads = Vec::with_capacity(SETTLED_AT_COLUMNS.len());
        for column in SETTLED_AT_COLUMNS {
            let query =
                Map::from_iter([(column.to_string(), window_query(window_start, window_end))]);
            let read = permitted(
                self.find(
                    "DataSecurityAiProposal",
                    query,
                    &[
                        "_id",
                        "status",
                        "kind",
                        "appliedAt",
                        "failedAt",
                        "dismissedAt",
                        "verifiedAt",
                        "approvedByUserId",
                        "dataSecurityIssueId",
                    ],
                    Some(column),
                    AI_OUTCOMES_SCAN_LIMIT,
                    false,
                )
                .await,
            )?;
            reads.push(read);
        }
        if reads.iter().any(Option::is_none) {
            return Ok((None, false));
        }
        let is_partial = reads
            .iter()
            .flatten()
            .any(|rows| rows.len() >= AI_OUTCOMES_SCAN_LIMIT);
        // A proposal settles once: read twice, it is still one.
        let mut seen: HashSet<String> = HashSet::new();
        let mut proposals = Vec::new();
        for row in reads.into_iter().flatten().flatten() {
            let Some(id) = id_of(row.get("_id")) else {
                continue;
            };
            // `getDataSecurityProposalSettledAt`: the change made, the change that failed, or
            // the proposal dismissed. One with no moment it settled at is not counted.
            let Some(settled_at) = SETTLED_AT_COLUMNS
                .iter()
                .find_map(|column| date_of(row.get(*column)))
            else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            proposals.push(DataSecurityProposalRow {
                id,
                settled_at,
                status: text_of(&row, "status"),
                kind: text_of(&row, "kind"),
                is_approved_by_person: id_of(row.get("approvedByUserId")).is_some(),
                verified_at: date_of(row.get("verifiedAt")),
                data_security_issue_id: id_of(row.get("dataSecurityIssueId")),
                issue_opened_at: None,
            });
        }
        Ok((Some(proposals), is_partial))
    }

    /// `readDataSecurityIssueOpenings`: when each issue of the proven changes opened
    /// (`firstDetectedAt`), read with the caller's permissions - an issue they may not read is
    /// left out, and says nothing of how long it took.
    async fn issue_openings(
        &self,
        proposals: &[DataSecurityProposalRow],
    ) -> Result<HashMap<String, DateTime<Utc>>, DomainError> {
        let mut ids: Vec<String> = Vec::new();
        for row in proposals {
            if data_security_change_outcome(row.status.as_deref(), row.verified_at)
                != Some("proven")
            {
                continue;
            }
            if let Some(id) = row.data_security_issue_id.as_ref() {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
        }
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let query = Map::from_iter([("_id".to_string(), any_of(&ids))]);
        let issues = permitted(
            self.find(
                "DataSecurityIssue",
                query,
                &["_id", "firstDetectedAt"],
                None,
                ids.len(),
                false,
            )
            .await,
        )?
        .unwrap_or_default();
        Ok(issues
            .iter()
            .filter_map(|issue| {
                Some((
                    id_of(issue.get("_id"))?,
                    date_of(issue.get("firstDetectedAt"))?,
                ))
            })
            .collect())
    }

    /// The times OneUptime AI analyzed an issue in the window: dates and issues only. `None`
    /// when the caller may not read them.
    async fn analyses(
        &self,
        window_start: DateTime<Utc>,
        window_end: Option<DateTime<Utc>>,
    ) -> Result<Option<Vec<DataSecurityAnalysisRow>>, DomainError> {
        let query = Map::from_iter([
            (
                "createdAt".to_string(),
                window_query(window_start, window_end),
            ),
            ("didAnalyze".to_string(), json!(true)),
        ]);
        let rows = permitted(
            self.find(
                "DataSecurityAiDecision",
                query,
                &["_id", "createdAt", "dataSecurityIssueId"],
                Some("createdAt"),
                AI_OUTCOMES_SCAN_LIMIT,
                false,
            )
            .await,
        )?;
        Ok(rows.map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(DataSecurityAnalysisRow {
                        id: id_of(row.get("_id"))?,
                        created_at: date_of(row.get("createdAt"))?,
                        data_security_issue_id: id_of(row.get("dataSecurityIssueId")),
                    })
                })
                .collect()
        }))
    }

    /// `AiOutcomesIssueVerdicts.readRows`: the issues OneUptime AI analyzed in the window ending
    /// at `now`, as the caller may read them; `None` when they may read no Data Security issue.
    async fn issue_verdicts(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Option<(Vec<IssueVerdictRow>, bool)>, DomainError> {
        let query = Map::from_iter([(
            "aiAnalyzedAt".to_string(),
            window_query(outcomes_window_start(now), Some(now)),
        )]);
        let Some(issues) = permitted(
            self.find(
                "DataSecurityIssue",
                query,
                &[
                    "_id",
                    "title",
                    "aiVerdict",
                    "aiAnalyzedAt",
                    "status",
                    "dataStoreId",
                ],
                Some("aiAnalyzedAt"),
                AI_OUTCOMES_SCAN_LIMIT,
                false,
            )
            .await,
        )?
        else {
            return Ok(None);
        };
        // Only a by-design verdict on a resolved issue asks how it was resolved.
        let mut store_ids: Vec<String> = Vec::new();
        for issue in &issues {
            let Some(store_id) = id_of(issue.get("dataStoreId")) else {
                continue;
            };
            if text_of(issue, "aiVerdict").as_deref() == Some("LikelyByDesign")
                && text_of(issue, "status").as_deref() == Some("Resolved")
                && !store_ids.contains(&store_id)
            {
                store_ids.push(store_id);
            }
        }
        let mut public_by_design: HashSet<String> = HashSet::new();
        if !store_ids.is_empty() {
            let query = Map::from_iter([
                ("_id".to_string(), any_of(&store_ids)),
                ("isPublicByDesign".to_string(), json!(true)),
            ]);
            let stores = self
                .find("DataStore", query, &["_id"], None, store_ids.len(), true)
                .await?;
            public_by_design.extend(stores.iter().filter_map(|store| id_of(store.get("_id"))));
        }
        let is_partial = issues.len() >= AI_OUTCOMES_SCAN_LIMIT;
        let rows = issues
            .iter()
            .filter_map(|issue| {
                let store_id = id_of(issue.get("dataStoreId")).unwrap_or_default();
                Some(IssueVerdictRow {
                    id: id_of(issue.get("_id"))?,
                    title: text_of(issue, "title").unwrap_or_default(),
                    created_at: date_of(issue.get("aiAnalyzedAt"))?,
                    verdict: text_of(issue, "aiVerdict"),
                    status: text_of(issue, "status"),
                    is_store_public_by_design: public_by_design.contains(&store_id),
                })
            })
            .collect();
        Ok(Some((rows, is_partial)))
    }

    /// `AiOutcomesLeaks.readRows`: the leaks of the window ending at `now`, caught and found;
    /// `None` when the caller may not read the code repositories' reviews or Data Security's
    /// issues.
    async fn leaks(&self, now: DateTime<Utc>) -> Result<Option<LeakRows>, DomainError> {
        let window_start = outcomes_window_start(now);
        if permitted(
            self.find("CodeRepository", Map::new(), &["_id"], None, 1, false)
                .await,
        )?
        .is_none()
        {
            return Ok(None);
        }
        let leak_check_ids: Vec<String> = PRODUCTION_REVIEW_LEAK_CHECK_IDS
            .iter()
            .map(ToString::to_string)
            .collect();
        let query = Map::from_iter([
            ("checkId".to_string(), any_of(&leak_check_ids)),
            (
                "firstDetectedAt".to_string(),
                window_query(window_start, Some(now)),
            ),
        ]);
        let Some(issues) = permitted(
            self.find(
                "DataSecurityIssue",
                query,
                &["_id", "title", "checkId", "firstDetectedAt"],
                Some("firstDetectedAt"),
                AI_OUTCOMES_SCAN_LIMIT,
                false,
            )
            .await,
        )?
        else {
            return Ok(None);
        };

        // A review that caught something in the window was updated in it.
        let query = Map::from_iter([
            ("runType".to_string(), json!("CodeFix")),
            (
                "codeFixTaskType".to_string(),
                json!(PRODUCTION_REVIEW_TASK_TYPE),
            ),
            (
                "updatedAt".to_string(),
                window_query(window_start, Some(now)),
            ),
        ]);
        let runs = self
            .find(
                "AIRun",
                query,
                &["_id", "title", "taskContext"],
                Some("updatedAt"),
                AI_OUTCOMES_SCAN_LIMIT,
                true,
            )
            .await?;

        let mut caught = Vec::new();
        for run in &runs {
            let task_context = run.get("taskContext");
            let (Some(run_id), Some(review), Some(reviewed)) = (
                id_of(run.get("_id")),
                production_review_task_context(task_context),
                reviewed_pull_request(task_context),
            ) else {
                continue;
            };
            let title = text_of(run, "title").filter(|title| !title.is_empty());
            for leak in caught_leaks(review) {
                let Some(at) = date_of(leak.get("at")) else {
                    continue;
                };
                if at < window_start || at > now {
                    continue;
                }
                let key = text_of(leak, "key").unwrap_or_default();
                let check_id = text_of(leak, "checkId").unwrap_or_default();
                let fixed_at = date_of(leak.get("fixedAt")).filter(|fixed_at| *fixed_at <= now);
                caught.push(CaughtLeakRow {
                    run_id: run_id.clone(),
                    key,
                    check_id,
                    created_at: at,
                    fixed_at,
                    pull_request_number: Some(reviewed.number),
                    pull_request_title: title.clone(),
                    pull_request_url: reviewed.url.clone().filter(|url| is_web_address(url)),
                });
            }
        }

        let is_partial =
            runs.len() >= AI_OUTCOMES_SCAN_LIMIT || issues.len() >= AI_OUTCOMES_SCAN_LIMIT;
        let found = issues
            .iter()
            .filter_map(|issue| {
                Some(FoundLeakRow {
                    issue_id: id_of(issue.get("_id"))?,
                    title: text_of(issue, "title").unwrap_or_default(),
                    check_id: text_of(issue, "checkId").unwrap_or_default(),
                    created_at: date_of(issue.get("firstDetectedAt"))?,
                })
            })
            .collect();
        Ok(Some(LeakRows {
            caught,
            found,
            is_partial,
        }))
    }

    /// Every Data Security part of the outcomes of the window that ends at `now`, read for the
    /// caller.
    pub async fn read_all(
        &self,
        now: DateTime<Utc>,
    ) -> Result<DataSecurityOutcomeRows, DomainError> {
        let window_start = outcomes_window_start(now);
        let (proposals, proposals_partial) = self.settled_proposals(window_start, None).await?;
        let analyses = self.analyses(window_start, None).await?;
        let verdicts = self.issue_verdicts(now).await?;
        let leaks = self.leaks(now).await?;
        let proposals = match proposals {
            Some(mut proposals) => {
                // When each issue a proven change was for opened: how long it took.
                let openings = self.issue_openings(&proposals).await?;
                for row in &mut proposals {
                    row.issue_opened_at = row
                        .data_security_issue_id
                        .as_ref()
                        .and_then(|id| openings.get(id).copied());
                }
                Some(proposals)
            }
            None => None,
        };
        let is_partial = proposals_partial
            || analyses
                .as_ref()
                .is_some_and(|rows| rows.len() >= AI_OUTCOMES_SCAN_LIMIT)
            || verdicts.as_ref().is_some_and(|(_, partial)| *partial)
            || leaks.as_ref().is_some_and(|leaks| leaks.is_partial);
        Ok(DataSecurityOutcomeRows {
            proposals,
            analyses,
            issue_verdicts: verdicts.map(|(rows, _)| rows),
            leaks,
            is_partial,
        })
    }

    /// The Data Security issues of a page of records, with their titles, as the caller may read
    /// them.
    async fn issue_titles(&self, ids: &[String]) -> Result<HashMap<String, Value>, DomainError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let query = Map::from_iter([("_id".to_string(), any_of(ids))]);
        let issues = permitted(
            self.find(
                "DataSecurityIssue",
                query,
                &["_id", "title"],
                None,
                ids.len(),
                false,
            )
            .await,
        )?
        .unwrap_or_default();
        Ok(issues
            .iter()
            .filter_map(|issue| {
                let id = id_of(issue.get("_id"))?;
                let mut wire = Map::from_iter([("id".to_string(), json!(id))]);
                if let Some(title) = text_of(issue, "title")
                    .and_then(|title| outcomes_clip_text(&title, RECORDS_TEXT_MAX_LENGTH))
                {
                    wire.insert("title".to_string(), json!(title));
                }
                Some((id, Value::Object(wire)))
            })
            .collect())
    }

    /// What OneUptime AI proposed for a page of records' issues, in a line, and its kind.
    async fn proposal_details(
        &self,
        ids: &[String],
    ) -> Result<HashMap<String, Map<String, Value>>, DomainError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let query = Map::from_iter([("_id".to_string(), any_of(ids))]);
        let proposals = permitted(
            self.find(
                "DataSecurityAiProposal",
                query,
                &["_id", "title", "kind"],
                None,
                ids.len(),
                false,
            )
            .await,
        )?
        .unwrap_or_default();
        Ok(proposals
            .iter()
            .filter_map(|proposal| {
                let id = id_of(proposal.get("_id"))?;
                let mut details = Map::new();
                if let Some(title) = text_of(proposal, "title")
                    .and_then(|title| outcomes_clip_text(&title, RECORDS_TEXT_MAX_LENGTH))
                {
                    details.insert("proposalTitle".to_string(), json!(title));
                }
                if let Some(kind) = text_of(proposal, "kind").filter(|kind| !kind.is_empty()) {
                    details.insert("proposalKind".to_string(), json!(kind));
                }
                Some((id, details))
            })
            .collect())
    }

    /// `readRecords` for a Data Security part: the rows of the part that count under `outcome`
    /// in the window ending at `window_end` (never later than now), newest first, a page at a
    /// time, each with what the caller may see of it. `total` is the number itself. Refused when
    /// the caller may not read what the number counts.
    pub async fn read_records(
        &self,
        part: DataSecurityPart,
        outcome: &str,
        window_end: DateTime<Utc>,
        skip: usize,
        page_size: usize,
    ) -> Result<Value, DomainError> {
        let page_size = page_size.max(1);
        let refused = || DomainError::NotAuthorized(CANNOT_READ_PART_MESSAGE.to_string());
        match part {
            DataSecurityPart::Leaks => {
                let leaks = self.leaks(window_end).await?.ok_or_else(refused)?;
                Ok(leak_records(&leaks, outcome, skip, page_size))
            }
            DataSecurityPart::IssueVerdicts => {
                let (rows, _) = self.issue_verdicts(window_end).await?.ok_or_else(refused)?;
                Ok(issue_verdict_records(
                    &rows, outcome, window_end, skip, page_size,
                ))
            }
            DataSecurityPart::Analyses
            | DataSecurityPart::Changes
            | DataSecurityPart::Proposals => {
                let window_start = outcomes_window_start(window_end);
                let counted: Vec<CountedRecord> = if part == DataSecurityPart::Analyses {
                    let analyses = self
                        .analyses(window_start, Some(window_end))
                        .await?
                        .ok_or_else(refused)?;
                    first_analysis_of_each_issue(&analyses)
                } else {
                    let (proposals, _) = self
                        .settled_proposals(window_start, Some(window_end))
                        .await?;
                    let proposals = proposals.ok_or_else(refused)?;
                    proposals
                        .iter()
                        .map(|row| CountedRecord {
                            id: row.id.clone(),
                            at: row.settled_at,
                            outcome: if part == DataSecurityPart::Changes {
                                data_security_change_outcome(row.status.as_deref(), row.verified_at)
                            } else {
                                data_security_proposal_outcome(
                                    row.status.as_deref(),
                                    row.is_approved_by_person,
                                )
                            },
                            data_security_issue_id: row.data_security_issue_id.clone(),
                        })
                        .collect()
                };
                let mut matching: Vec<CountedRecord> = counted
                    .into_iter()
                    .filter(|record| {
                        record.outcome == Some(outcome)
                            && is_in_outcomes_window(window_end, record.at)
                    })
                    .collect();
                matching.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
                let total = matching.len();
                let page: Vec<CountedRecord> =
                    matching.into_iter().skip(skip).take(page_size).collect();
                let issue_ids: Vec<String> = page
                    .iter()
                    .filter_map(|record| record.data_security_issue_id.clone())
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect();
                let issues = self.issue_titles(&issue_ids).await?;
                let details = if part == DataSecurityPart::Analyses {
                    HashMap::new()
                } else {
                    let ids: Vec<String> = page.iter().map(|record| record.id.clone()).collect();
                    self.proposal_details(&ids).await?
                };
                let mut records = Vec::with_capacity(page.len());
                for record in &page {
                    let issue = record
                        .data_security_issue_id
                        .as_ref()
                        .and_then(|id| issues.get(id));
                    // Nor is one whose Data Security issue can no longer be read.
                    if record.data_security_issue_id.is_some() && issue.is_none() {
                        continue;
                    }
                    let mut wire = Map::from_iter([
                        ("id".to_string(), json!(record.id)),
                        ("at".to_string(), json!(iso(record.at))),
                    ]);
                    if let Some(issue) = issue {
                        wire.insert("dataSecurityIssue".to_string(), issue.clone());
                    }
                    if let Some(details) = details.get(&record.id) {
                        wire.extend(details.clone());
                    }
                    records.push(Value::Object(wire));
                }
                Ok(records_page(
                    part.name(),
                    outcome,
                    total,
                    skip,
                    page.len(),
                    records,
                ))
            }
        }
    }
}

/// A row of a Data Security number, with what its record is made of (`CountedRecord`).
#[derive(Debug, Clone)]
struct CountedRecord {
    id: String,
    at: DateTime<Utc>,
    outcome: Option<&'static str>,
    data_security_issue_id: Option<String>,
}

/// `getDataSecurityAnalysisRecords`: the issues OneUptime AI analyzed, one record each - its
/// first analysis in the window, the moment its week counts it at - however often it was
/// analyzed, as the number counts it.
fn first_analysis_of_each_issue(analyses: &[DataSecurityAnalysisRow]) -> Vec<CountedRecord> {
    let mut first: Vec<CountedRecord> = Vec::new();
    for row in analyses {
        let Some(issue_id) = row.data_security_issue_id.as_ref() else {
            continue;
        };
        match first
            .iter_mut()
            .find(|record| record.data_security_issue_id.as_ref() == Some(issue_id))
        {
            Some(known) if row.created_at < known.at => {
                known.id.clone_from(&row.id);
                known.at = row.created_at;
            }
            Some(_) => {}
            None => first.push(CountedRecord {
                id: row.id.clone(),
                at: row.created_at,
                outcome: Some("analyzed"),
                data_security_issue_id: Some(issue_id.clone()),
            }),
        }
    }
    first
}

/// `AiOutcomesIssueVerdicts.readRecords`, from the rows read.
fn issue_verdict_records(
    rows: &[IssueVerdictRow],
    outcome: &str,
    window_end: DateTime<Utc>,
    skip: usize,
    page_size: usize,
) -> Value {
    let mut matching: Vec<&IssueVerdictRow> = rows
        .iter()
        .filter(|row| {
            issue_verdict_outcome(
                row.verdict.as_deref(),
                row.status.as_deref(),
                row.is_store_public_by_design,
            ) == Some(outcome)
                && is_in_outcomes_window(window_end, row.created_at)
        })
        .collect();
    matching.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let total = matching.len();
    let page: Vec<Value> = matching
        .into_iter()
        .skip(skip)
        .take(page_size)
        .map(|row| {
            let mut issue = Map::from_iter([("id".to_string(), json!(row.id))]);
            if !row.title.is_empty() {
                issue.insert("title".to_string(), json!(row.title));
            }
            let mut wire = Map::from_iter([
                ("id".to_string(), json!(row.id)),
                ("at".to_string(), json!(iso(row.created_at))),
                ("dataSecurityIssue".to_string(), Value::Object(issue)),
            ]);
            if let Some(verdict) = row.verdict.as_ref().filter(|verdict| !verdict.is_empty()) {
                wire.insert("issueVerdict".to_string(), json!(verdict));
            }
            if let Some(status) = row.status.as_ref().filter(|status| !status.is_empty()) {
                wire.insert("issueStatus".to_string(), json!(status));
            }
            Value::Object(wire)
        })
        .collect();
    let returned = page.len();
    records_page("issueVerdicts", outcome, total, skip, returned, page)
}

/// `AiOutcomesLeaks.readRecords`, from the rows read: newest first, caught before found among
/// those of the same moment, as Node's stable sort leaves them.
fn leak_records(leaks: &LeakRows, outcome: &str, skip: usize, page_size: usize) -> Value {
    enum Leak<'a> {
        Caught(&'a CaughtLeakRow),
        Found(&'a FoundLeakRow),
    }
    let mut rows: Vec<(DateTime<Utc>, Leak<'_>)> = leaks
        .caught
        .iter()
        .filter(|row| leak_outcome(true, row.fixed_at) == outcome)
        .map(|row| (row.created_at, Leak::Caught(row)))
        .chain(
            leaks
                .found
                .iter()
                .filter(|_| leak_outcome(false, None) == outcome)
                .map(|row| (row.created_at, Leak::Found(row))),
        )
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.0));
    let total = rows.len();
    let page: Vec<Value> = rows
        .iter()
        .skip(skip)
        .take(page_size)
        .map(|(at, row)| match row {
            Leak::Found(row) => {
                let mut issue = Map::from_iter([("id".to_string(), json!(row.issue_id))]);
                if !row.title.is_empty() {
                    issue.insert("title".to_string(), json!(row.title));
                }
                let mut wire = Map::from_iter([
                    ("id".to_string(), json!(row.issue_id)),
                    ("at".to_string(), json!(iso(*at))),
                    ("dataSecurityIssue".to_string(), Value::Object(issue)),
                ]);
                if !row.check_id.is_empty() {
                    wire.insert("checkId".to_string(), json!(row.check_id));
                }
                Value::Object(wire)
            }
            Leak::Caught(row) => {
                let mut wire = Map::from_iter([
                    (
                        "id".to_string(),
                        json!(format!("{}:{}", row.run_id, row.key)),
                    ),
                    ("at".to_string(), json!(iso(*at))),
                    ("checkId".to_string(), json!(row.check_id)),
                ]);
                if let Some(number) = row.pull_request_number {
                    wire.insert("pullRequestNumber".to_string(), json!(number));
                }
                if let Some(title) = row.pull_request_title.as_ref() {
                    wire.insert("pullRequestTitle".to_string(), json!(title));
                }
                if let Some(url) = row.pull_request_url.as_ref() {
                    wire.insert("pullRequestUrl".to_string(), json!(url));
                }
                Value::Object(wire)
            }
        })
        .collect();
    let returned = page.len();
    records_page("leaks", outcome, total, skip, returned, page)
}

/// `AiOutcomesRecords`: `nextSkip` follows the rows the page took, listed or not.
fn records_page(
    part: &str,
    outcome: &str,
    total: usize,
    skip: usize,
    taken: usize,
    records: Vec<Value>,
) -> Value {
    json!({
        "part": part,
        "outcome": outcome,
        "total": total,
        "records": records,
        "nextSkip": if skip + taken < total { json!(skip + taken) } else { Value::Null },
    })
}

// ============================================================================
// A pull request's production review (`CodeFixTaskContext`)
// ============================================================================

/// The pull request a review is about (`ReviewedPullRequest`), as far as the records use it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReviewedPullRequest {
    number: i64,
    url: Option<String>,
}

/// Whether `value` is a whole number JavaScript holds exactly (`Number.isSafeInteger`), at least
/// `min`.
fn safe_integer(value: Option<&Value>, min: i64) -> Option<i64> {
    let value = value?;
    let number = value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|number| number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0)
            .map(|number| number as i64)
    })?;
    (number >= min && number.abs() <= 9_007_199_254_740_991).then_some(number)
}

/// Whether `value` holds non-blank text in `key`.
fn has_text(value: &Value, key: &str) -> bool {
    value
        .get(key)
        .and_then(Value::as_str)
        .is_some_and(|text| !text.trim().is_empty())
}

/// `getReviewedPullRequest`: the pull request a task is about, whichever host it is on -
/// GitHub's from `github` (`getGitHubTaskContext`), every other host's that reviews pull
/// requests from `codeHostPullRequest` (`getCodeHostPullRequestTaskContext`).
fn reviewed_pull_request(task_context: Option<&Value>) -> Option<ReviewedPullRequest> {
    let task_context = task_context.filter(|value| value.is_object())?;
    if let Some(github) = task_context.get("github").filter(|value| value.is_object()) {
        let is_whole = [
            "codeRepositoryId",
            "installationId",
            "organizationName",
            "repositoryName",
            "commandType",
        ]
        .iter()
        .all(|key| has_text(github, key));
        let has_issue = github.get("issueNumber").is_some_and(Value::is_number);
        let pull_request = github
            .get("pullRequestNumber")
            .filter(|value| value.is_number());
        if is_whole && !has_issue {
            if let Some(number) = pull_request.and_then(Value::as_f64) {
                return Some(ReviewedPullRequest {
                    number: number as i64,
                    url: None,
                });
            }
        }
    }
    let other = task_context
        .get("codeHostPullRequest")
        .filter(|value| value.is_object())?;
    if !has_text(other, "codeRepositoryId")
        || !matches!(
            other.get("provider").and_then(Value::as_str),
            Some("GitLab" | "Forgejo")
        )
    {
        return None;
    }
    let number = safe_integer(other.get("pullRequestNumber"), 1)?;
    Some(ReviewedPullRequest {
        number,
        url: other
            .get("pullRequestUrl")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
            .map(ToString::to_string),
    })
}

/// `getProductionReviewTaskContext`: a pull request's production review task's own state, when
/// the task is one.
fn production_review_task_context(task_context: Option<&Value>) -> Option<&Value> {
    let review = task_context?
        .get("productionReview")
        .filter(|value| value.is_object())?;
    safe_integer(review.get("requestNumber"), 1)?;
    review.get("requestedAt")?.as_str()?;
    review.get("headSha")?.as_str()?;
    reviewed_pull_request(task_context)?;
    Some(review)
}

/// `readCaughtLeaks`: a review's caught leaks, each one whole.
fn caught_leaks(review: &Value) -> Vec<&Map<String, Value>> {
    review
        .get("caughtLeaks")
        .and_then(Value::as_array)
        .map(|leaks| {
            leaks
                .iter()
                .filter_map(Value::as_object)
                .filter(|leak| {
                    ["key", "at", "checkId"]
                        .iter()
                        .all(|key| leak.get(*key).is_some_and(Value::is_string))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A link only when it is a web address (`/^https?:\/\//i`).
pub(crate) fn is_web_address(text: &str) -> bool {
    let lower = text.get(..8).unwrap_or(text).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 18, 15, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn proposal(id: &str, status: &str, kind: &str, days_ago: i64) -> DataSecurityProposalRow {
        DataSecurityProposalRow {
            id: id.to_string(),
            settled_at: now() - Duration::days(days_ago),
            status: Some(status.to_string()),
            kind: (!kind.is_empty()).then(|| kind.to_string()),
            is_approved_by_person: false,
            verified_at: None,
            data_security_issue_id: None,
            issue_opened_at: None,
        }
    }

    #[test]
    fn a_change_is_proven_by_its_issues_check_and_a_proposal_by_a_person() {
        let at = Some(now());
        assert_eq!(
            data_security_change_outcome(Some("Applied"), at),
            Some("proven")
        );
        assert_eq!(
            data_security_change_outcome(Some("AppliedWithoutAsking"), None),
            Some("waiting")
        );
        assert_eq!(
            data_security_change_outcome(Some("Undone"), at),
            Some("undone")
        );
        assert_eq!(
            data_security_change_outcome(Some("Failed"), None),
            Some("failed")
        );
        for status in [
            "Proposed",
            "Approved",
            "Dismissed",
            "Expired",
            "applied",
            "",
        ] {
            assert_eq!(
                data_security_change_outcome(Some(status), at),
                None,
                "{status}"
            );
        }
        assert_eq!(data_security_change_outcome(None, at), None);

        assert_eq!(
            data_security_proposal_outcome(Some("Dismissed"), false),
            Some("dismissed")
        );
        assert_eq!(
            data_security_proposal_outcome(Some("Failed"), true),
            Some("approved")
        );
        assert_eq!(
            data_security_proposal_outcome(Some("AppliedWithoutAsking"), false),
            None
        );
        assert_eq!(data_security_proposal_outcome(Some("Proposed"), true), None);
    }

    #[test]
    fn a_verdict_is_agreed_with_as_node_agrees_with_it() {
        let outcome = |verdict: &str, status: Option<&str>, public: bool| {
            issue_verdict_outcome(Some(verdict), status, public)
        };
        assert_eq!(
            outcome("CannotTell", Some("Resolved"), false),
            Some("cannotTell")
        );
        assert_eq!(outcome("Real", None, false), Some("waiting"));
        assert_eq!(outcome("Real", Some(""), false), Some("waiting"));
        assert_eq!(outcome("Real", Some("Open"), false), Some("waiting"));
        assert_eq!(outcome("Real", Some("Resolved"), false), Some("agreed"));
        assert_eq!(outcome("Real", Some("Accepted"), false), Some("agreed"));
        assert_eq!(
            outcome("Real", Some("Not an issue"), false),
            Some("disagreed")
        );
        assert_eq!(
            outcome("LikelyByDesign", Some("Resolved"), false),
            Some("disagreed")
        );
        assert_eq!(
            outcome("LikelyByDesign", Some("Resolved"), true),
            Some("agreed")
        );
        assert_eq!(
            outcome("LikelyByDesign", Some("Accepted"), false),
            Some("agreed")
        );
        assert_eq!(
            outcome("LikelyWrongFinding", Some("Not an issue"), false),
            Some("agreed")
        );
        assert_eq!(
            outcome("LikelyWrongFinding", Some("Resolved"), false),
            Some("disagreed")
        );
        assert_eq!(outcome("Unknown", Some("Resolved"), false), None);
        assert_eq!(issue_verdict_outcome(None, Some("Resolved"), false), None);
    }

    #[test]
    fn data_security_is_counted_in_the_week_each_proposal_settled() -> TestResult {
        let mut proven = proposal("p1", "Applied", "ScrubTelemetry", 1);
        proven.verified_at = Some(now() - Duration::hours(2));
        proven.is_approved_by_person = true;
        proven.data_security_issue_id = Some("i1".to_string());
        proven.issue_opened_at = Some(now() - Duration::hours(2) - Duration::minutes(90));
        // Proven again for the same issue, later: the issue counts once, its first pass.
        let mut again = proposal("p2", "AppliedWithoutAsking", "ScrubTelemetry", 1);
        again.verified_at = Some(now() - Duration::hours(1));
        again.data_security_issue_id = Some("i1".to_string());
        again.issue_opened_at = proven.issue_opened_at;
        let mut other_issue = proposal("p3", "AppliedWithoutAsking", "BlockPublicAccess", 8);
        other_issue.verified_at = Some(now() - Duration::days(7));
        other_issue.data_security_issue_id = Some("i2".to_string());
        other_issue.issue_opened_at = Some(now() - Duration::days(7) - Duration::minutes(30));
        let waiting = proposal("p4", "Applied", "BlockPublicAccess", 2);
        let undone = proposal("p5", "Undone", "", 3);
        let mut failed = proposal("p6", "Failed", "ScrubTelemetry", 3);
        failed.is_approved_by_person = true;
        let dismissed = proposal("p7", "Dismissed", "ScrubTelemetry", 4);
        let expired = proposal("p8", "Expired", "ScrubTelemetry", 4);
        let too_old = proposal("p9", "Applied", "ScrubTelemetry", 90);
        let rows = DataSecurityOutcomeRows {
            proposals: Some(vec![
                proven,
                again,
                other_issue,
                waiting,
                undone,
                failed,
                dismissed,
                expired,
                too_old,
            ]),
            analyses: Some(vec![
                DataSecurityAnalysisRow {
                    id: "d1".to_string(),
                    created_at: now() - Duration::days(1),
                    data_security_issue_id: Some("i1".to_string()),
                },
                DataSecurityAnalysisRow {
                    id: "d2".to_string(),
                    created_at: now() - Duration::days(2),
                    data_security_issue_id: Some("i1".to_string()),
                },
                DataSecurityAnalysisRow {
                    id: "d3".to_string(),
                    created_at: now() - Duration::days(200),
                    data_security_issue_id: Some("i3".to_string()),
                },
            ]),
            ..DataSecurityOutcomeRows::default()
        };
        let counts = count_data_security_outcomes(now(), &rows);
        assert_eq!(
            counts.data_security,
            json!({
                "issuesAnalyzed": 1,
                "changes": { "proven": 3, "waiting": 1, "undone": 1, "failed": 1 },
                "proposals": { "approved": 2, "dismissed": 1 },
                // Two changes made each: by name.
                "kinds": [
                    { "kind": "BlockPublicAccess", "proven": 1, "waiting": 1, "undone": 0, "failed": 0, "approved": 0, "dismissed": 0 },
                    { "kind": "ScrubTelemetry", "proven": 2, "waiting": 0, "undone": 0, "failed": 1, "approved": 2, "dismissed": 1 },
                ],
                // i1: 90 minutes, i2: 30 minutes.
                "medianMinutesToCheckPassed": 60,
                "issuesCheckPassed": 2,
            })
        );
        assert_eq!(counts.issue_verdicts, Value::Null);
        assert_eq!(counts.leaks, Value::Null);
        let last = counts.weeks.last().ok_or("weeks")?;
        assert_eq!((last.changes_proven, last.changes_made), (2, 4));
        let before = counts.weeks.get(10).ok_or("weeks")?;
        assert_eq!((before.changes_proven, before.changes_made), (1, 1));
        Ok(())
    }

    #[test]
    fn a_caller_who_may_not_read_analyses_gets_no_count_of_them() {
        let rows = DataSecurityOutcomeRows {
            proposals: Some(Vec::new()),
            ..DataSecurityOutcomeRows::default()
        };
        let counts = count_data_security_outcomes(now(), &rows);
        assert_eq!(counts.data_security["issuesAnalyzed"], Value::Null);
        assert_eq!(
            counts.data_security["medianMinutesToCheckPassed"],
            Value::Null
        );
        assert_eq!(counts.data_security["kinds"], json!([]));
    }

    #[test]
    fn verdicts_and_leaks_are_counted_by_week() -> TestResult {
        let verdict = |id: &str, verdict: &str, status: &str, days_ago: i64| IssueVerdictRow {
            id: id.to_string(),
            title: String::new(),
            created_at: now() - Duration::days(days_ago),
            verdict: Some(verdict.to_string()),
            status: Some(status.to_string()),
            is_store_public_by_design: false,
        };
        let rows = DataSecurityOutcomeRows {
            issue_verdicts: Some(vec![
                verdict("a", "Real", "Resolved", 0),
                verdict("b", "Real", "Not an issue", 0),
                verdict("c", "LikelyByDesign", "Open", 0),
                verdict("d", "CannotTell", "Resolved", 0),
                verdict("e", "Odd", "Resolved", 0),
                verdict("f", "Real", "Resolved", 100),
            ]),
            leaks: Some(LeakRows {
                caught: vec![
                    CaughtLeakRow {
                        run_id: "r".to_string(),
                        key: "k1".to_string(),
                        check_id: "secrets-in-telemetry".to_string(),
                        created_at: now() - Duration::days(1),
                        fixed_at: Some(now()),
                        pull_request_number: Some(4),
                        pull_request_title: None,
                        pull_request_url: None,
                    },
                    CaughtLeakRow {
                        run_id: "r".to_string(),
                        key: "k2".to_string(),
                        check_id: "secrets-in-telemetry".to_string(),
                        created_at: now() - Duration::days(1),
                        fixed_at: None,
                        pull_request_number: Some(4),
                        pull_request_title: None,
                        pull_request_url: None,
                    },
                ],
                found: vec![FoundLeakRow {
                    issue_id: "i".to_string(),
                    title: String::new(),
                    check_id: "public-read".to_string(),
                    created_at: now() - Duration::days(8),
                }],
                is_partial: false,
            }),
            ..DataSecurityOutcomeRows::default()
        };
        let counts = count_data_security_outcomes(now(), &rows);
        assert_eq!(counts.data_security, Value::Null);
        assert_eq!(
            counts.issue_verdicts,
            json!({
                "agreed": 1, "disagreed": 1, "waiting": 1, "cannotTell": 1,
                "real": 2, "likelyByDesign": 1, "likelyWrongFinding": 0,
            })
        );
        assert_eq!(
            counts.leaks,
            json!({ "fixed": 1, "open": 1, "foundAfter": 1 })
        );
        let last = counts.weeks.last().ok_or("weeks")?;
        assert_eq!((last.verdicts_agreed, last.verdicts_decided), (1, 2));
        assert_eq!((last.leaks_caught, last.leaks_counted), (2, 2));
        let before = counts.weeks.get(10).ok_or("weeks")?;
        assert_eq!((before.leaks_caught, before.leaks_counted), (0, 1));
        Ok(())
    }

    #[test]
    fn a_review_names_its_pull_request_on_github_or_another_host() {
        let github = json!({
            "github": {
                "codeRepositoryId": "r", "installationId": "1", "organizationName": "o",
                "repositoryName": "n", "commandType": "ProductionReview", "pullRequestNumber": 12
            },
            "productionReview": { "requestNumber": 1, "requestedAt": "2026-01-01", "headSha": "abc",
                "caughtLeaks": [
                    { "key": "k", "at": "2026-01-01T00:00:00Z", "checkId": "plaintext-passwords" },
                    { "key": "k2", "at": 5, "checkId": "plaintext-passwords" }
                ] }
        });
        assert_eq!(
            reviewed_pull_request(Some(&github)),
            Some(ReviewedPullRequest {
                number: 12,
                url: None
            })
        );
        let review = production_review_task_context(Some(&github));
        assert_eq!(review.map(caught_leaks).map(|leaks| leaks.len()), Some(1));
        let gitlab = json!({
            "codeHostPullRequest": { "codeRepositoryId": "r", "provider": "GitLab",
                "pullRequestNumber": 3, "pullRequestUrl": "https://gitlab.example/mr/3" }
        });
        assert_eq!(
            reviewed_pull_request(Some(&gitlab)),
            Some(ReviewedPullRequest {
                number: 3,
                url: Some("https://gitlab.example/mr/3".to_string())
            })
        );
        // No review state: no review.
        assert_eq!(production_review_task_context(Some(&gitlab)), None);
        let unknown_host = json!({
            "codeHostPullRequest": { "codeRepositoryId": "r", "provider": "Bitbucket", "pullRequestNumber": 3 }
        });
        assert_eq!(reviewed_pull_request(Some(&unknown_host)), None);
        let issue = json!({
            "github": {
                "codeRepositoryId": "r", "installationId": "1", "organizationName": "o",
                "repositoryName": "n", "commandType": "c", "pullRequestNumber": 12, "issueNumber": 4
            }
        });
        assert_eq!(reviewed_pull_request(Some(&issue)), None);
        assert!(is_web_address("HTTPS://example.com"));
        assert!(!is_web_address("javascript:alert(1)"));
    }

    #[test]
    fn leak_records_list_caught_before_found_at_the_same_moment() {
        let at = now() - Duration::days(1);
        let leaks = LeakRows {
            caught: vec![CaughtLeakRow {
                run_id: "run".to_string(),
                key: "k".to_string(),
                check_id: "public-read".to_string(),
                created_at: at,
                fixed_at: Some(now()),
                pull_request_number: Some(9),
                pull_request_title: Some("Add a bucket".to_string()),
                pull_request_url: Some("https://github.com/o/n/pull/9".to_string()),
            }],
            found: vec![FoundLeakRow {
                issue_id: "issue".to_string(),
                title: "Bucket is public".to_string(),
                check_id: "public-read".to_string(),
                created_at: at,
            }],
            is_partial: false,
        };
        let fixed = leak_records(&leaks, "fixed", 0, 50);
        assert_eq!(
            fixed,
            json!({
                "part": "leaks", "outcome": "fixed", "total": 1, "nextSkip": null,
                "records": [{
                    "id": "run:k", "at": iso(at), "checkId": "public-read",
                    "pullRequestNumber": 9, "pullRequestTitle": "Add a bucket",
                    "pullRequestUrl": "https://github.com/o/n/pull/9",
                }],
            })
        );
        let found = leak_records(&leaks, "foundAfter", 0, 50);
        assert_eq!(
            found["records"],
            json!([{
                "id": "issue", "at": iso(at), "checkId": "public-read",
                "dataSecurityIssue": { "id": "issue", "title": "Bucket is public" },
            }])
        );
        assert_eq!(leak_records(&leaks, "open", 0, 50)["total"], 0);
    }

    #[test]
    fn verdict_records_are_newest_first_ties_by_id() {
        let at = now() - Duration::hours(3);
        let row = |id: &str, created_at: DateTime<Utc>| IssueVerdictRow {
            id: id.to_string(),
            title: format!("Issue {id}"),
            created_at,
            verdict: Some("Real".to_string()),
            status: Some("Open".to_string()),
            is_store_public_by_design: false,
        };
        let rows = vec![
            row("b", at),
            row("a", at),
            row("c", now() - Duration::hours(1)),
            row("d", now() - Duration::days(120)),
        ];
        let page = issue_verdict_records(&rows, "waiting", now(), 0, 2);
        let ids: Vec<&str> = page["records"]
            .as_array()
            .map(|records| records.iter().filter_map(|r| r["id"].as_str()).collect())
            .unwrap_or_default();
        assert_eq!(ids, vec!["c", "a"]);
        assert_eq!(page["total"], 3);
        assert_eq!(page["nextSkip"], 2);
        assert_eq!(
            page["records"][0],
            json!({
                "id": "c", "at": iso(now() - Duration::hours(1)),
                "dataSecurityIssue": { "id": "c", "title": "Issue c" },
                "issueVerdict": "Real", "issueStatus": "Open",
            })
        );
    }

    #[test]
    fn an_issue_counts_once_at_its_first_analysis() {
        let row = |id: &str, issue: &str, hours_ago: i64| DataSecurityAnalysisRow {
            id: id.to_string(),
            created_at: now() - Duration::hours(hours_ago),
            data_security_issue_id: Some(issue.to_string()),
        };
        let first = first_analysis_of_each_issue(&[
            row("late", "i1", 1),
            row("early", "i1", 5),
            row("only", "i2", 2),
        ]);
        let ids: Vec<&str> = first.iter().map(|record| record.id.as_str()).collect();
        assert_eq!(ids, vec!["early", "only"]);
    }
}
