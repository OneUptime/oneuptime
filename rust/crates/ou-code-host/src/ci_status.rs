//! The rolled-up CI conclusion recorded on an AI fix pull request (Node's
//! `Types/AI/FixPullRequestCiStatus`): verification through the customer's own CI, read
//! and never re-run.
//!
//! Only Green and ExpectedFailureObserved ever count as verified. NoCiConfigured (and a
//! null column - not yet read) read as unverified: a repository without CI verifies
//! nothing.

use crate::task_type::CodeFixTaskType;

/// A fix pull request's CI conclusion (`AIAgentTaskPullRequest.ciStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixPullRequestCiStatus {
    /// Check runs exist and at least one has not completed yet.
    Pending,
    /// Every check run completed and none failed.
    Green,
    /// Every check run completed and at least one failed.
    Red,
    /// A regression-test pull request whose checks failed: the failing test it exists for.
    ExpectedFailureObserved,
    /// The pull request's head has no check runs: unverified, never verified.
    NoCiConfigured,
}

/// Counts of one pull request's check runs, as read from its host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FixPullRequestCiCheckRunCounts {
    /// Every check run.
    pub total: u32,
    /// Those completed.
    pub completed: u32,
    /// Those completed that failed.
    pub failed: u32,
    /// Those not completed.
    pub pending: u32,
}

/// The CI on a pull request's head, as a host reports it (Node's `CodeHostCiSummary`,
/// which the code-fix flows read as their `FixPullRequestCiRead`): its counts and their
/// conclusion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeHostCiSummary {
    /// Every check run.
    pub total: u32,
    /// Those completed.
    pub completed: u32,
    /// Those completed that failed.
    pub failed: u32,
    /// Those not completed.
    pub pending: u32,
    /// What they roll up to.
    pub conclusion: FixPullRequestCiStatus,
}

impl CodeHostCiSummary {
    /// The summary of `counts`, rolled up to their conclusion.
    pub fn of(counts: FixPullRequestCiCheckRunCounts) -> Self {
        Self {
            total: counts.total,
            completed: counts.completed,
            failed: counts.failed,
            pending: counts.pending,
            conclusion: FixPullRequestCiStatus::roll_up_conclusion(counts),
        }
    }

    /// Its counts.
    pub fn counts(&self) -> FixPullRequestCiCheckRunCounts {
        FixPullRequestCiCheckRunCounts {
            total: self.total,
            completed: self.completed,
            failed: self.failed,
            pending: self.pending,
        }
    }
}

impl FixPullRequestCiStatus {
    /// Every conclusion, in Node's order.
    pub const ALL: [Self; 5] = [
        Self::Pending,
        Self::Green,
        Self::Red,
        Self::ExpectedFailureObserved,
        Self::NoCiConfigured,
    ];

    /// Its value in the `ciStatus` column.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Green => "Green",
            Self::Red => "Red",
            Self::ExpectedFailureObserved => "ExpectedFailureObserved",
            Self::NoCiConfigured => "NoCiConfigured",
        }
    }

    /// The conclusion a stored value names exactly, if any.
    pub fn from_known(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == value)
    }

    /// One pull request's check-run counts rolled into one conclusion, in this order: no
    /// check runs at all is NoCiConfigured; any still pending is Pending (only final
    /// conclusions are reported); any failed is Red; otherwise Green.
    pub fn roll_up_conclusion(counts: FixPullRequestCiCheckRunCounts) -> Self {
        if counts.total == 0 {
            return Self::NoCiConfigured;
        }
        if counts.pending > 0 {
            return Self::Pending;
        }
        if counts.failed > 0 {
            return Self::Red;
        }
        Self::Green
    }

    /// The should-fail rule: a regression-test pull request exists to prove a bug with a
    /// test that fails until the bug is fixed, so Red on one is ExpectedFailureObserved.
    /// Every other conclusion, and every other recipe, passes through unchanged.
    pub fn apply_task_type(conclusion: Self, task_type: CodeFixTaskType) -> Self {
        match (conclusion, task_type) {
            (Self::Red, CodeFixTaskType::WriteRegressionTest) => Self::ExpectedFailureObserved,
            _ => conclusion,
        }
    }

    /// Whether a pull request counts as verified by its CI: only on Green or
    /// ExpectedFailureObserved.
    pub fn is_verified(status: Option<Self>) -> bool {
        matches!(status, Some(Self::Green | Self::ExpectedFailureObserved))
    }

    /// The line the run's progress log shows for the conclusion.
    pub fn describe_for_progress_log(
        ci_status: Self,
        counts: FixPullRequestCiCheckRunCounts,
    ) -> String {
        let FixPullRequestCiCheckRunCounts {
            total,
            completed,
            failed,
            ..
        } = counts;
        match ci_status {
            Self::Green => format!("CI on the fix PR: Green ({completed}/{total} checks passed)"),
            Self::Red => format!("CI on the fix PR: Red ({failed}/{total} checks failed)"),
            Self::ExpectedFailureObserved => format!("Regression-test PR: expected failure observed ({failed}/{total} checks failed \u{2014} a failing check is the desired signal for a should-fail test)"),
            Self::Pending => format!("CI on the fix PR: Pending ({completed}/{total} checks completed)"),
            Self::NoCiConfigured => "CI on the fix PR: no check runs found \u{2014} the repository runs no CI on this branch, so the fix is unverified".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FixPullRequestCiStatus as S;

    fn counts(
        total: u32,
        completed: u32,
        failed: u32,
        pending: u32,
    ) -> FixPullRequestCiCheckRunCounts {
        FixPullRequestCiCheckRunCounts {
            total,
            completed,
            failed,
            pending,
        }
    }

    #[test]
    fn counts_roll_up_to_one_conclusion() {
        assert_eq!(S::roll_up_conclusion(counts(0, 0, 0, 0)), S::NoCiConfigured);
        assert_eq!(S::roll_up_conclusion(counts(3, 2, 0, 1)), S::Pending);
        // Pending wins over failed: a conclusion is only final once every check completed.
        assert_eq!(S::roll_up_conclusion(counts(3, 1, 1, 2)), S::Pending);
        assert_eq!(S::roll_up_conclusion(counts(4, 4, 1, 0)), S::Red);
        assert_eq!(S::roll_up_conclusion(counts(4, 4, 0, 0)), S::Green);
        let summary = CodeHostCiSummary::of(counts(4, 4, 1, 0));
        assert_eq!(summary.conclusion, S::Red);
        assert_eq!(summary.counts(), counts(4, 4, 1, 0));
    }

    #[test]
    fn red_on_a_regression_test_is_the_failure_it_expects() {
        assert_eq!(
            S::apply_task_type(S::Red, CodeFixTaskType::WriteRegressionTest),
            S::ExpectedFailureObserved
        );
        for task_type in [
            CodeFixTaskType::FixException,
            CodeFixTaskType::ImproveInstrumentation,
            CodeFixTaskType::FixPerformance,
            CodeFixTaskType::FixFromIncident,
            CodeFixTaskType::from_database_value(None),
        ] {
            assert_eq!(S::apply_task_type(S::Red, task_type), S::Red);
        }
        for conclusion in [S::Green, S::Pending, S::NoCiConfigured] {
            assert_eq!(
                S::apply_task_type(conclusion, CodeFixTaskType::WriteRegressionTest),
                conclusion
            );
        }
    }

    #[test]
    fn only_green_and_an_expected_failure_are_verified() {
        assert!(S::is_verified(Some(S::Green)));
        assert!(S::is_verified(Some(S::ExpectedFailureObserved)));
        for status in [
            Some(S::NoCiConfigured),
            Some(S::Pending),
            Some(S::Red),
            None,
        ] {
            assert!(!S::is_verified(status));
        }
    }

    #[test]
    fn each_conclusion_has_its_progress_line_and_stored_value() {
        let read = counts(4, 3, 1, 1);
        assert_eq!(
            S::describe_for_progress_log(S::Green, read),
            "CI on the fix PR: Green (3/4 checks passed)"
        );
        assert_eq!(
            S::describe_for_progress_log(S::Red, read),
            "CI on the fix PR: Red (1/4 checks failed)"
        );
        assert_eq!(
            S::describe_for_progress_log(S::ExpectedFailureObserved, read),
            "Regression-test PR: expected failure observed (1/4 checks failed \u{2014} a failing check is the desired signal for a should-fail test)"
        );
        assert_eq!(
            S::describe_for_progress_log(S::Pending, read),
            "CI on the fix PR: Pending (3/4 checks completed)"
        );
        assert_eq!(
            S::describe_for_progress_log(S::NoCiConfigured, read),
            "CI on the fix PR: no check runs found \u{2014} the repository runs no CI on this branch, so the fix is unverified"
        );
        for status in S::ALL {
            assert_eq!(S::from_known(status.as_str()), Some(status));
        }
        assert_eq!(S::from_known("green"), None);
    }
}
