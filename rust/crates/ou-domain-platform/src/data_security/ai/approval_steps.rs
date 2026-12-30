//! What a press of Approve does on a proposal of OneUptime AI's (Node's
//! `Types/AutoRemediation/RemediationApprovals.ts` and `getDataSecurityAiApprovalsNeeded` at
//! `9d77202ce4e`): make the change when it needs one approval; record the first approval of one
//! that needs two and has none; make it after the first approval, given by someone else. Every
//! press names the step it was offered as, and a step that changed since does nothing. Pure.

use super::plan::ChangeSafety;

/// How many people approve a riskier change where the project asks for two
/// (`APPROVALS_FOR_A_RISKIER_FIX`).
pub const APPROVALS_FOR_A_RISKIER_CHANGE: u8 = 2;

/// The longest an encoded step can be: "second:" and an id (`MAX_ENCODED_STEP_LENGTH`).
const MAX_ENCODED_STEP_LENGTH: usize = 64;

/// What a press of Approve does (`RemediationApprovalStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalStep {
    /// One approval makes the change.
    Only,
    /// The first of two: it is recorded, and nothing is made.
    First,
    /// The second of two, after the first approval of the person it names (lower case).
    Second(String),
}

impl ApprovalStep {
    /// `encodeRemediationApprovalStep`: the step as a button or a request carries it - "only",
    /// "first", "second:<id>".
    pub fn encode(&self) -> String {
        match self {
            Self::Only => "only".to_string(),
            Self::First => "first".to_string(),
            Self::Second(first) => format!("second:{}", first.to_lowercase()),
        }
    }

    /// `decodeRemediationApprovalStep`: a step a press carried, or none when it is not one this
    /// server wrote.
    pub fn decode(value: &str) -> Option<Self> {
        if value.is_empty() || value.len() > MAX_ENCODED_STEP_LENGTH {
            return None;
        }
        match value {
            "only" => return Some(Self::Only),
            "first" => return Some(Self::First),
            _ => {}
        }
        let first = value.strip_prefix("second:")?.to_lowercase();
        // An id the server writes: hex digits and dashes.
        let is_id = !first.is_empty()
            && first.len() <= 40
            && first.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
        is_id.then_some(Self::Second(first))
    }

    /// `isSameRemediationApprovalStep`: the same press - the same kind, after the same first.
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Only, Self::Only) | (Self::First, Self::First) => true,
            (Self::Second(first), Self::Second(second)) => {
                is_same_approver(Some(first), Some(second))
            }
            _ => false,
        }
    }
}

/// `isSameApprover`: whether two ids name the same person, compared lower case.
pub fn is_same_approver(first: Option<&str>, second: Option<&str>) -> bool {
    let (Some(first), Some(second)) = (first, second) else {
        return false;
    };
    let (first, second) = (first.trim().to_lowercase(), second.trim().to_lowercase());
    !first.is_empty() && first == second
}

/// `getRemediationApprovalStep`: what a press of Approve does now.
pub fn approval_step(
    approvals_needed: u8,
    first_approved_by_user_id: Option<&str>,
) -> ApprovalStep {
    if approvals_needed < APPROVALS_FOR_A_RISKIER_CHANGE {
        return ApprovalStep::Only;
    }
    match first_approved_by_user_id
        .map(|id| id.trim().to_lowercase())
        .filter(|id| !id.is_empty())
    {
        None => ApprovalStep::First,
        Some(first) => ApprovalStep::Second(first),
    }
}

/// `getDataSecurityAiApprovalsNeeded`: two for a riskier change where the project asks two people
/// to approve one, else one.
pub fn approvals_needed(
    require_two_approvals_for_riskier_changes: bool,
    safety: ChangeSafety,
) -> u8 {
    if require_two_approvals_for_riskier_changes && safety.is_riskier() {
        APPROVALS_FOR_A_RISKIER_CHANGE
    } else {
        1
    }
}

/// `getProposalApprovalStepChangedMessage`: why a press of an approval whose step changed did
/// nothing, in a proposal's words - what the press would do now.
pub fn approval_step_changed_message(now: &ApprovalStep) -> &'static str {
    match now {
        ApprovalStep::Second(_) => "Someone else approved this change while you were reviewing it, so approving it now would make it. Nothing was done: review it again before you approve.",
        ApprovalStep::First => "This change now needs two people to approve it, and yours would be the first. Nothing was done: review it again before you approve.",
        ApprovalStep::Only => "One approval now makes this change, so yours would make it. Nothing was done: review it again before you approve.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_says_what_a_press_does_and_reads_back_as_written() {
        assert_eq!(approval_step(1, Some("ABC")), ApprovalStep::Only);
        assert_eq!(approval_step(2, None), ApprovalStep::First);
        assert_eq!(approval_step(2, Some("  ")), ApprovalStep::First);
        assert_eq!(
            approval_step(2, Some("ABC-1")),
            ApprovalStep::Second("abc-1".to_string())
        );
        for step in [
            ApprovalStep::Only,
            ApprovalStep::First,
            ApprovalStep::Second("abc-1".to_string()),
        ] {
            assert_eq!(ApprovalStep::decode(&step.encode()), Some(step.clone()));
        }
        assert_eq!(ApprovalStep::decode("second:not an id"), None);
        assert_eq!(ApprovalStep::decode("second:"), None);
        assert_eq!(ApprovalStep::decode("last"), None);
        assert_eq!(ApprovalStep::decode(""), None);
        assert!(ApprovalStep::Second("ABC".to_string())
            .is_same(&ApprovalStep::Second("abc".to_string())));
        assert!(!ApprovalStep::Only.is_same(&ApprovalStep::First));
        assert!(!is_same_approver(Some("a"), None));
    }

    #[test]
    fn a_change_of_who_is_told_needs_one_approval_and_a_riskier_one_two_where_asked() {
        assert_eq!(approvals_needed(true, ChangeSafety::ChangesWhoIsTold), 1);
        assert_eq!(approvals_needed(true, ChangeSafety::ChangesAccess), 2);
        assert_eq!(approvals_needed(false, ChangeSafety::ChangesAccess), 1);
        assert!(approval_step_changed_message(&ApprovalStep::Only)
            .starts_with("One approval now makes this change"));
    }
}
