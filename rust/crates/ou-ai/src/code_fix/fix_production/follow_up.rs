//! What follows a merged AI fix's production verdict (Node's `FixRegressionFollowUp`, #13180):
//! the pure parts, so every rule is pinned by tests.
//!
//! - The verdict comment on the merged pull request ([`compose_production_verdict_comment`]):
//!   on a repository whose pull requests may hold production's details, the verdict, its deploy,
//!   its redacted summary and the next steps; on a public one - or one whose visibility is not
//!   known, or set to links only - a neutral notice and a link into OneUptime, and nothing of
//!   production, not even whether it was verified or regressed.
//! - Whether a regressed fix gets a second round on its own ([`evaluate_auto_follow_up_gate`]):
//!   only in a project that opted in for the fix's lane, at most once per fix, never a third
//!   round, never past the repository's open pull request cap or the project's daily budgets.

use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};

use super::check::{FixProductionCheck, FixProductionStatus};
use crate::code_fix::ci_log::redact_ci_text;
use crate::production_review::composer::text::github_safe_text;
use crate::production_review::report::ProductionReviewPosting;
use crate::suspect_commits::short_commit_sha;

/// The most second rounds OneUptime starts on its own for one fix
/// (`MAX_AUTOMATIC_ROUND2_ATTEMPTS_PER_FIX`).
pub const MAX_AUTOMATIC_ROUND_TWO_ATTEMPTS_PER_FIX: u32 = 1;

/// What starts a verdict comment's hidden marker (`VERDICT_COMMENT_MARKER_PREFIX`).
pub const VERDICT_COMMENT_MARKER_PREFIX: &str = "<!-- oneuptime-fix-production-verdict:";

/// What the comment's marker names: the fix, and - unless it is a link only - its verdict
/// (`buildVerdictCommentMarker`).
pub fn build_verdict_comment_marker(fix_id: &str, status: Option<FixProductionStatus>) -> String {
    let mut safe_id = String::with_capacity(fix_id.len());
    for character in fix_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
    {
        // Runs of dashes are one.
        if character == '-' && safe_id.ends_with('-') {
            continue;
        }
        safe_id.push(character);
    }
    match status {
        Some(status) => format!(
            "{VERDICT_COMMENT_MARKER_PREFIX}{safe_id}:{} -->",
            status.as_str()
        ),
        None => format!("{VERDICT_COMMENT_MARKER_PREFIX}{safe_id} -->"),
    }
}

/// What a verdict comment says (`ProductionVerdictCommentInput`).
#[derive(Debug, Clone, Copy)]
pub struct VerdictCommentInput<'a> {
    pub fix_id: &'a str,
    /// Verified or Regressed.
    pub status: FixProductionStatus,
    pub summary: Option<&'a str>,
    pub deployed_version: Option<&'a str>,
    pub deployed_commit_sha: Option<&'a str>,
    /// The fix's task, in OneUptime.
    pub task_url: Option<&'a str>,
    /// The second round OneUptime started, when it did.
    pub round_two_task_url: Option<&'a str>,
    pub product_name: &'a str,
    /// The review itself, or a link only.
    pub posting: ProductionReviewPosting,
    /// Whether anyone may read the repository; none when the host could not say.
    pub is_public_repository: Option<bool>,
    /// "merge request" on GitLab.
    pub pull_request_term: &'a str,
    /// Whether production's summary is left out: the fix carries a private record.
    pub omit_telemetry_summary: bool,
}

fn md(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

/// The comment on the merged pull request once its verdict is Verified or Regressed
/// (`composeProductionVerdictComment`). A link-only comment says nothing of production - not
/// even, in its marker, which verdict it was.
pub fn compose_production_verdict_comment(input: &VerdictCommentInput<'_>) -> String {
    let term = if input.pull_request_term.is_empty() {
        "pull request"
    } else {
        input.pull_request_term
    };
    let product = github_safe_text(
        Some(if input.product_name.is_empty() {
            "OneUptime"
        } else {
            input.product_name
        }),
        80,
    );
    let is_link = input.posting == ProductionReviewPosting::Link;
    let marker = build_verdict_comment_marker(input.fix_id, (!is_link).then_some(input.status));
    let link_label = format!("View verdict in {product}");
    let task_link = input
        .task_url
        .filter(|url| !url.is_empty())
        .map(|url| FeedMarkdown::link(MarkdownArg::Text(&link_label), url));
    if is_link {
        let privacy_note = if input.is_public_repository != Some(false) {
            "Production telemetry is not posted on public repositories by default."
        } else {
            "This repository is configured to post links only."
        };
        let sentence = match &task_link {
            Some(link) => md(
                &["Production verification finished for this ", ". ", "."],
                &[MarkdownArg::Text(term), MarkdownArg::Markdown(link)],
            ),
            None => md(
                &[
                    "Production verification finished for this ",
                    ". Open ",
                    " to see the verdict.",
                ],
                &[MarkdownArg::Text(term), MarkdownArg::Text(&product)],
            ),
        };
        return [
            marker,
            md(
                &["### ", ": Production verification complete"],
                &[MarkdownArg::Text(&product)],
            )
            .into_string(),
            sentence.into_string(),
            format!("<sub>{privacy_note}</sub>"),
        ]
        .join("\n\n");
    }
    let is_verified = input.status == FixProductionStatus::Verified;
    let heading = md(
        &[
            "### ",
            if is_verified {
                ": Verified in production"
            } else {
                ": Regressed in production"
            },
        ],
        &[MarkdownArg::Text(&product)],
    );
    let deploy = match (
        input.deployed_version.filter(|version| !version.is_empty()),
        input.deployed_commit_sha.filter(|sha| !sha.is_empty()),
    ) {
        (Some(version), _) => {
            let code = FeedMarkdown::code(&github_safe_text(Some(version), 80));
            Some(md(&["version ", ""], &[MarkdownArg::Markdown(&code)]))
        }
        (None, Some(sha)) => {
            let code = FeedMarkdown::code(&github_safe_text(Some(&short_commit_sha(sha)), 40));
            Some(md(&["commit ", ""], &[MarkdownArg::Markdown(&code)]))
        }
        (None, None) => None,
    };
    let lead = match (&deploy, is_verified) {
        (Some(deploy), true) => md(
            &["This ", " was verified in production after ", " shipped."],
            &[MarkdownArg::Text(term), MarkdownArg::Markdown(deploy)],
        ),
        (None, true) => md(
            &["This ", " was verified in production."],
            &[MarkdownArg::Text(term)],
        ),
        (Some(deploy), false) => md(
            &["This ", " regressed in production after ", " shipped."],
            &[MarkdownArg::Text(term), MarkdownArg::Markdown(deploy)],
        ),
        (None, false) => md(
            &["This ", " regressed in production."],
            &[MarkdownArg::Text(term)],
        ),
    };
    let mut blocks: Vec<String> = vec![marker, heading.into_string(), lead.into_string()];
    if let Some(summary) = input
        .summary
        .filter(|summary| !summary.is_empty() && !input.omit_telemetry_summary)
    {
        let safe = github_safe_text(Some(&redact_ci_text(summary)), 500);
        if !safe.is_empty() {
            blocks.push(md(&["**Summary:** ", ""], &[MarkdownArg::Text(&safe)]).into_string());
        }
    }
    if !is_verified {
        match input.round_two_task_url.filter(|url| !url.is_empty()) {
            Some(url) => {
                let round_two = FeedMarkdown::link(MarkdownArg::Text("View Round-2 fix task"), url);
                blocks.push(
                    md(
                        &[
                            "**Next steps:** ",
                            " automatically queued a Round-2 fix attempt (",
                            "). You can also open a Git revert ",
                            " in ",
                            ".",
                        ],
                        &[
                            MarkdownArg::Text(&product),
                            MarkdownArg::Markdown(&round_two),
                            MarkdownArg::Text(term),
                            MarkdownArg::Text(&product),
                        ],
                    )
                    .into_string(),
                );
            }
            None => blocks.push(
                md(
                    &[
                        "**Next steps:** Open a one-click Git revert ",
                        " or start a Round-2 fix in ",
                        ".",
                    ],
                    &[MarkdownArg::Text(term), MarkdownArg::Text(&product)],
                )
                .into_string(),
            ),
        }
    }
    let mut footer: Vec<String> = Vec::new();
    if let Some(link) = &task_link {
        footer.push(link.as_str().to_string());
    }
    footer.push(format!(
        "Aggregate verification summary only — raw logs and attributes stay in {product}."
    ));
    blocks.push(format!("<sub>{}</sub>", footer.join(" · ")));
    blocks.join("\n\n")
}

/// The project's switches a second round on its own is decided by (`PROJECT_FOLLOWUP_SELECT`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FollowUpSwitches {
    /// None when the project does not say (`enableAi` unset).
    pub enable_ai: Option<bool>,
    pub enable_insight_fix_tasks: bool,
    pub enable_automatic_exception_remediation: bool,
    pub enable_automatic_trace_remediation: bool,
    pub enable_automatic_log_remediation: bool,
    pub enable_automatic_metric_remediation: bool,
    pub enable_automatic_profile_remediation: bool,
    pub enable_automatic_incident_remediation: bool,
    pub enable_automatic_alert_remediation: bool,
    pub enable_automatic_data_security_ai: bool,
}

/// Whether the project opted into OneUptime fixing on its own the lane that opened the fix
/// (`hasProjectAutoFollowUpOptIn`): every such switch is off by default.
pub fn has_project_auto_follow_up_opt_in(
    switches: &FollowUpSwitches,
    check: Option<FixProductionCheck>,
) -> bool {
    if switches.enable_ai == Some(false) {
        return false;
    }
    let insight = switches.enable_insight_fix_tasks;
    match check.unwrap_or(FixProductionCheck::Exception) {
        FixProductionCheck::Exception => switches.enable_automatic_exception_remediation || insight,
        FixProductionCheck::Performance => switches.enable_automatic_trace_remediation || insight,
        FixProductionCheck::Profile => switches.enable_automatic_profile_remediation || insight,
        FixProductionCheck::LogPattern => switches.enable_automatic_log_remediation || insight,
        FixProductionCheck::MetricHealth => switches.enable_automatic_metric_remediation || insight,
        FixProductionCheck::Recurrence => {
            switches.enable_automatic_incident_remediation
                || switches.enable_automatic_alert_remediation
        }
        FixProductionCheck::Telemetry => {
            switches.enable_automatic_trace_remediation
                || switches.enable_automatic_log_remediation
                || insight
        }
        FixProductionCheck::TelemetryLeak | FixProductionCheck::StoreConfiguration => {
            switches.enable_automatic_data_security_ai
        }
        FixProductionCheck::RumUx | FixProductionCheck::LlmQuality => insight,
        FixProductionCheck::CostOptimization => false,
    }
}

/// Why a second round was, or was not, started on its own (`FixRegressionFollowUpOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowUpOutcome {
    Enqueued,
    ProjectAiDisabled,
    NotOptedIn,
    NotRegressed,
    NotMerged,
    UnsupportedTaskType,
    AlreadyRoundTwoFix,
    MaxAttemptsReached,
    ActiveFollowUpExists,
    RepositoryDisabled,
    OpenPullRequestCapReached,
    DailyBudgetExceeded,
    NoRepository,
    GateBlocked,
    Error,
}

impl FollowUpOutcome {
    /// As Node spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enqueued => "round2-enqueued",
            Self::ProjectAiDisabled => "round2-project-ai-disabled",
            Self::NotOptedIn => "round2-not-opted-in",
            Self::NotRegressed => "round2-not-regressed",
            Self::NotMerged => "round2-not-merged",
            Self::UnsupportedTaskType => "round2-unsupported-task-type",
            Self::AlreadyRoundTwoFix => "round2-already-round2-fix",
            Self::MaxAttemptsReached => "round2-max-attempts-reached",
            Self::ActiveFollowUpExists => "round2-active-followup-exists",
            Self::RepositoryDisabled => "round2-repository-disabled",
            Self::OpenPullRequestCapReached => "round2-open-pr-cap-reached",
            Self::DailyBudgetExceeded => "round2-daily-budget-exceeded",
            Self::NoRepository => "round2-no-repository",
            Self::GateBlocked => "round2-gate-blocked",
            Self::Error => "round2-error",
        }
    }
}

/// What a second round on its own is decided on (`AutoFollowUpGateInput`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoFollowUpGateInput<'a> {
    pub project_enable_ai: Option<bool>,
    pub project_has_auto_follow_up_opt_in: bool,
    pub pull_request_state: Option<&'a str>,
    pub production_status: FixProductionStatus,
    pub originating_task_type: Option<&'a str>,
    pub is_already_follow_up_run: bool,
    pub prior_automatic_attempts: u32,
    pub has_active_follow_up_run: bool,
    pub has_repository: bool,
    pub max_open_fix_pull_requests: Option<i64>,
    pub open_pull_request_cap_allowed: bool,
    pub daily_budget_allowed: bool,
    pub project_daily_ai_limit_reached: bool,
}

/// Whether a regressed fix may get a second round on its own, and why
/// (`evaluateAutoFollowUpGate`): every guard in Node's order.
pub fn evaluate_auto_follow_up_gate(
    input: &AutoFollowUpGateInput<'_>,
) -> (bool, FollowUpOutcome, &'static str) {
    let refuse = |outcome, reason| (false, outcome, reason);
    if input.project_enable_ai == Some(false) {
        return refuse(
            FollowUpOutcome::ProjectAiDisabled,
            "AI is disabled for this project.",
        );
    }
    if !input.project_has_auto_follow_up_opt_in {
        return refuse(
            FollowUpOutcome::NotOptedIn,
            "Automatic follow-up fixes are off for this project lane (strict opt-in).",
        );
    }
    if input.pull_request_state != Some("merged") {
        return refuse(
            FollowUpOutcome::NotMerged,
            "Only merged pull requests can trigger a Round-2 follow-up fix.",
        );
    }
    if input.production_status != FixProductionStatus::Regressed {
        return refuse(
            FollowUpOutcome::NotRegressed,
            "Only fixes marked as Regressed in production can trigger a Round-2 follow-up.",
        );
    }
    if input.originating_task_type == Some("WriteRegressionTest") {
        return refuse(
            FollowUpOutcome::UnsupportedTaskType,
            "WriteRegressionTest pull requests do not trigger Round-2 regression fixes.",
        );
    }
    if input.is_already_follow_up_run {
        return refuse(
            FollowUpOutcome::AlreadyRoundTwoFix,
            "This pull request was already a Round-2 follow-up fix; automatic Round-3 attempts are capped.",
        );
    }
    if input.prior_automatic_attempts >= MAX_AUTOMATIC_ROUND_TWO_ATTEMPTS_PER_FIX {
        return refuse(
            FollowUpOutcome::MaxAttemptsReached,
            "Automatic Round-2 follow-up cap (1 per original fix) has already been reached.",
        );
    }
    if input.has_active_follow_up_run {
        return refuse(
            FollowUpOutcome::ActiveFollowUpExists,
            "A Round-2 follow-up run is already queued or running.",
        );
    }
    if !input.has_repository {
        return refuse(
            FollowUpOutcome::NoRepository,
            "No connected code repository is linked to this pull request.",
        );
    }
    if input
        .max_open_fix_pull_requests
        .is_some_and(|limit| limit <= 0)
    {
        return refuse(
            FollowUpOutcome::RepositoryDisabled,
            "Automatic fix pull requests are disabled for this repository (maxOpenFixPullRequests <= 0).",
        );
    }
    if !input.open_pull_request_cap_allowed {
        return refuse(
            FollowUpOutcome::OpenPullRequestCapReached,
            "The repository's open AI pull request cap has been reached.",
        );
    }
    if !input.daily_budget_allowed || input.project_daily_ai_limit_reached {
        return refuse(
            FollowUpOutcome::DailyBudgetExceeded,
            "The project's daily AI or fix-run budget has been reached.",
        );
    }
    (
        true,
        FollowUpOutcome::Enqueued,
        "Eligible for automatic Round-2 regression follow-up.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIX_ID: &str = "8f1c2d3e-4b5a-4c6d-8e7f-9a0b1c2d3e4f";

    fn comment(
        status: FixProductionStatus,
        summary: &str,
        round_two: Option<&str>,
        posting: ProductionReviewPosting,
        is_public: Option<bool>,
        term: &str,
    ) -> String {
        compose_production_verdict_comment(&VerdictCommentInput {
            fix_id: FIX_ID,
            status,
            summary: Some(summary),
            deployed_version: Some("3.1.0"),
            deployed_commit_sha: None,
            task_url: Some("https://oneuptime.example/p/code/tasks/run-1"),
            round_two_task_url: round_two,
            product_name: "OneUptime",
            posting,
            is_public_repository: is_public,
            pull_request_term: term,
            omit_telemetry_summary: false,
        })
    }

    #[test]
    fn a_private_repositorys_comment_tells_the_verdict_and_a_public_ones_only_links_to_it() {
        let verified = comment(
            FixProductionStatus::Verified,
            "No occurrence in 24 hours since version 3.1.0 shipped.",
            None,
            ProductionReviewPosting::Review,
            Some(false),
            "pull request",
        );
        assert!(verified.contains(&build_verdict_comment_marker(
            FIX_ID,
            Some(FixProductionStatus::Verified)
        )));
        assert!(
            verified.contains("### OneUptime: Verified in production"),
            "{verified}"
        );
        assert!(verified.contains("`3.1.0`"), "{verified}");
        assert!(verified.contains("No occurrence in 24 hours"), "{verified}");
        assert!(!verified.contains("Next steps"), "{verified}");

        let regressed = comment(
            FixProductionStatus::Regressed,
            "Still failing for @everyone with token sk-live-secret1234567890abcdef",
            Some("https://oneuptime.example/p/code/tasks/run-2"),
            ProductionReviewPosting::Review,
            Some(false),
            "merge request",
        );
        assert!(
            regressed.contains("### OneUptime: Regressed in production"),
            "{regressed}"
        );
        assert!(regressed.contains("View Round-2 fix task"), "{regressed}");
        assert!(
            regressed.contains("Git revert merge request"),
            "{regressed}"
        );
        assert!(!regressed.contains("@everyone"), "{regressed}");
        assert!(
            !regressed.contains("sk-live-secret1234567890abcdef"),
            "{regressed}"
        );

        // Links only: nothing of production, not even the verdict.
        let link = comment(
            FixProductionStatus::Regressed,
            "Sensitive service checkout-prod had 500 errors",
            None,
            ProductionReviewPosting::Link,
            Some(true),
            "pull request",
        );
        assert!(link.contains("Production verification complete"), "{link}");
        assert!(link.contains("View verdict in OneUptime"), "{link}");
        assert!(
            link.contains("Production telemetry is not posted on public repositories by default."),
            "{link}"
        );
        assert!(!link.contains("Regressed"), "{link}");
        assert!(!link.contains("checkout-prod"), "{link}");
        assert!(!link.contains("3.1.0"), "{link}");
        assert!(
            link.starts_with(&build_verdict_comment_marker(FIX_ID, None)),
            "{link}"
        );
        let private_link = comment(
            FixProductionStatus::Verified,
            "x",
            None,
            ProductionReviewPosting::Link,
            Some(false),
            "pull request",
        );
        assert!(
            private_link.contains("This repository is configured to post links only."),
            "{private_link}"
        );
    }

    #[test]
    fn a_comment_is_laid_out_as_nodes() {
        let verified = comment(
            FixProductionStatus::Verified,
            "No occurrence in 24 hours.",
            None,
            ProductionReviewPosting::Review,
            Some(false),
            "pull request",
        );
        assert_eq!(
            verified,
            [
                format!("{VERDICT_COMMENT_MARKER_PREFIX}{FIX_ID}:Verified -->").as_str(),
                "### OneUptime: Verified in production",
                "This pull request was verified in production after version `3.1.0` shipped.",
                "**Summary:** No occurrence in 24 hours.",
                "<sub>[View verdict in OneUptime](https://oneuptime.example/p/code/tasks/run-1) · Aggregate verification summary only — raw logs and attributes stay in OneUptime.</sub>",
            ]
            .join("\n\n")
        );
        let regressed = compose_production_verdict_comment(&VerdictCommentInput {
            fix_id: FIX_ID,
            status: FixProductionStatus::Regressed,
            summary: Some("x"),
            deployed_version: None,
            deployed_commit_sha: Some("0123456789abcdef0123456789abcdef01234567"),
            task_url: None,
            round_two_task_url: None,
            product_name: "",
            posting: ProductionReviewPosting::Review,
            is_public_repository: Some(false),
            pull_request_term: "",
            omit_telemetry_summary: true,
        });
        assert_eq!(
            regressed,
            [
                format!("{VERDICT_COMMENT_MARKER_PREFIX}{FIX_ID}:Regressed -->").as_str(),
                "### OneUptime: Regressed in production",
                "This pull request regressed in production after commit `0123456` shipped.",
                "**Next steps:** Open a one-click Git revert pull request or start a Round-2 fix in OneUptime.",
                "<sub>Aggregate verification summary only — raw logs and attributes stay in OneUptime.</sub>",
            ]
            .join("\n\n")
        );
    }

    #[test]
    fn a_markers_fix_id_keeps_only_safe_characters() {
        assert_eq!(
            build_verdict_comment_marker("a<b>--c---d e", Some(FixProductionStatus::Verified)),
            "<!-- oneuptime-fix-production-verdict:ab-c-de:Verified -->"
        );
    }

    #[test]
    fn a_second_round_on_its_own_needs_ai_on_and_the_lanes_opt_in() {
        let lane = |switches: FollowUpSwitches, check| {
            has_project_auto_follow_up_opt_in(&switches, Some(check))
        };
        assert!(!lane(
            FollowUpSwitches::default(),
            FixProductionCheck::Exception
        ));
        assert!(!lane(
            FollowUpSwitches {
                enable_ai: Some(false),
                enable_automatic_exception_remediation: true,
                ..FollowUpSwitches::default()
            },
            FixProductionCheck::Exception
        ));
        assert!(lane(
            FollowUpSwitches {
                enable_ai: Some(true),
                enable_automatic_exception_remediation: true,
                ..FollowUpSwitches::default()
            },
            FixProductionCheck::Exception
        ));
        assert!(lane(
            FollowUpSwitches {
                enable_ai: Some(true),
                enable_automatic_incident_remediation: true,
                ..FollowUpSwitches::default()
            },
            FixProductionCheck::Recurrence
        ));
        assert!(!lane(
            FollowUpSwitches {
                enable_ai: Some(true),
                enable_automatic_exception_remediation: true,
                ..FollowUpSwitches::default()
            },
            FixProductionCheck::Recurrence
        ));
        assert!(lane(
            FollowUpSwitches {
                enable_ai: Some(true),
                enable_automatic_data_security_ai: true,
                ..FollowUpSwitches::default()
            },
            FixProductionCheck::TelemetryLeak
        ));
        assert!(!lane(
            FollowUpSwitches {
                enable_insight_fix_tasks: true,
                ..FollowUpSwitches::default()
            },
            FixProductionCheck::CostOptimization
        ));
        // No check is an exception fix's.
        assert!(has_project_auto_follow_up_opt_in(
            &FollowUpSwitches {
                enable_insight_fix_tasks: true,
                ..FollowUpSwitches::default()
            },
            None
        ));
    }

    fn gate() -> AutoFollowUpGateInput<'static> {
        AutoFollowUpGateInput {
            project_enable_ai: Some(true),
            project_has_auto_follow_up_opt_in: true,
            pull_request_state: Some("merged"),
            production_status: FixProductionStatus::Regressed,
            originating_task_type: Some("FixException"),
            is_already_follow_up_run: false,
            prior_automatic_attempts: 0,
            has_active_follow_up_run: false,
            has_repository: true,
            max_open_fix_pull_requests: Some(3),
            open_pull_request_cap_allowed: true,
            daily_budget_allowed: true,
            project_daily_ai_limit_reached: false,
        }
    }

    #[test]
    fn every_guardrail_of_a_second_round_on_its_own_is_kept_in_nodes_order() {
        let outcome = |input: AutoFollowUpGateInput<'_>| evaluate_auto_follow_up_gate(&input).1;
        assert_eq!(
            evaluate_auto_follow_up_gate(&gate()),
            (
                true,
                FollowUpOutcome::Enqueued,
                "Eligible for automatic Round-2 regression follow-up."
            )
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                project_enable_ai: Some(false),
                ..gate()
            }),
            FollowUpOutcome::ProjectAiDisabled
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                project_has_auto_follow_up_opt_in: false,
                ..gate()
            }),
            FollowUpOutcome::NotOptedIn
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                pull_request_state: Some("open"),
                ..gate()
            }),
            FollowUpOutcome::NotMerged
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                production_status: FixProductionStatus::Verified,
                ..gate()
            }),
            FollowUpOutcome::NotRegressed
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                originating_task_type: Some("WriteRegressionTest"),
                ..gate()
            }),
            FollowUpOutcome::UnsupportedTaskType
        );
        // Never a third round.
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                is_already_follow_up_run: true,
                ..gate()
            }),
            FollowUpOutcome::AlreadyRoundTwoFix
        );
        assert_eq!(MAX_AUTOMATIC_ROUND_TWO_ATTEMPTS_PER_FIX, 1);
        assert_eq!(
            evaluate_auto_follow_up_gate(&AutoFollowUpGateInput {
                prior_automatic_attempts: 1,
                ..gate()
            }),
            (
                false,
                FollowUpOutcome::MaxAttemptsReached,
                "Automatic Round-2 follow-up cap (1 per original fix) has already been reached."
            )
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                has_active_follow_up_run: true,
                ..gate()
            }),
            FollowUpOutcome::ActiveFollowUpExists
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                has_repository: false,
                ..gate()
            }),
            FollowUpOutcome::NoRepository
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                max_open_fix_pull_requests: Some(0),
                ..gate()
            }),
            FollowUpOutcome::RepositoryDisabled
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                open_pull_request_cap_allowed: false,
                ..gate()
            }),
            FollowUpOutcome::OpenPullRequestCapReached
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                daily_budget_allowed: false,
                ..gate()
            }),
            FollowUpOutcome::DailyBudgetExceeded
        );
        assert_eq!(
            outcome(AutoFollowUpGateInput {
                project_daily_ai_limit_reached: true,
                ..gate()
            }),
            FollowUpOutcome::DailyBudgetExceeded
        );
        assert_eq!(
            FollowUpOutcome::OpenPullRequestCapReached.as_str(),
            "round2-open-pr-cap-reached"
        );
        for (variant, expected) in [
            (FollowUpOutcome::Enqueued, "round2-enqueued"),
            (
                FollowUpOutcome::ProjectAiDisabled,
                "round2-project-ai-disabled",
            ),
            (FollowUpOutcome::NotOptedIn, "round2-not-opted-in"),
            (FollowUpOutcome::NotRegressed, "round2-not-regressed"),
            (FollowUpOutcome::NotMerged, "round2-not-merged"),
            (
                FollowUpOutcome::UnsupportedTaskType,
                "round2-unsupported-task-type",
            ),
            (
                FollowUpOutcome::AlreadyRoundTwoFix,
                "round2-already-round2-fix",
            ),
            (
                FollowUpOutcome::MaxAttemptsReached,
                "round2-max-attempts-reached",
            ),
            (
                FollowUpOutcome::ActiveFollowUpExists,
                "round2-active-followup-exists",
            ),
            (
                FollowUpOutcome::RepositoryDisabled,
                "round2-repository-disabled",
            ),
            (
                FollowUpOutcome::DailyBudgetExceeded,
                "round2-daily-budget-exceeded",
            ),
            (FollowUpOutcome::NoRepository, "round2-no-repository"),
            (FollowUpOutcome::GateBlocked, "round2-gate-blocked"),
            (FollowUpOutcome::Error, "round2-error"),
        ] {
            assert_eq!(variant.as_str(), expected);
        }

        // Cover compose_production_verdict_comment link-only private repo without URL,
        // deployed_commit_sha, and Regressed with & without deploy info.
        let link_private = compose_production_verdict_comment(&VerdictCommentInput {
            fix_id: "fix-1",
            status: FixProductionStatus::Verified,
            summary: Some("ok"),
            deployed_version: None,
            deployed_commit_sha: None,
            task_url: None,
            round_two_task_url: None,
            pull_request_term: "",
            product_name: "",
            posting: ProductionReviewPosting::Link,
            is_public_repository: Some(false),
            omit_telemetry_summary: false,
        });
        assert!(link_private.contains("configured to post links only"));
        assert!(link_private.contains("Open OneUptime to see the verdict."));

        let regressed_sha = compose_production_verdict_comment(&VerdictCommentInput {
            fix_id: "fix-2",
            status: FixProductionStatus::Regressed,
            summary: Some("Errors spiked"),
            deployed_version: None,
            deployed_commit_sha: Some("abcdef1234567890"),
            task_url: Some("https://dash.example/run/1"),
            round_two_task_url: Some("https://dash.example/run/2"),
            pull_request_term: "merge request",
            product_name: "OneUptime",
            posting: ProductionReviewPosting::Review,
            is_public_repository: Some(false),
            omit_telemetry_summary: false,
        });
        assert!(regressed_sha.contains("regressed in production after commit `abcdef1` shipped."));

        let regressed_no_deploy = compose_production_verdict_comment(&VerdictCommentInput {
            fix_id: "fix-3",
            status: FixProductionStatus::Regressed,
            summary: Some("Errors spiked"),
            deployed_version: None,
            deployed_commit_sha: None,
            task_url: None,
            round_two_task_url: None,
            pull_request_term: "pull request",
            product_name: "OneUptime",
            posting: ProductionReviewPosting::Review,
            is_public_repository: Some(false),
            omit_telemetry_summary: false,
        });
        assert!(regressed_no_deploy.contains("This pull request regressed in production."));
    }
}
