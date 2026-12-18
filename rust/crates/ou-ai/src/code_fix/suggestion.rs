//! When a page offers "OneUptime AI opens a pull request" (Node's `CodeFixSuggestion` and
//! `SuggestionOffer`), once the suggestion's own rule has said whether it applies to what is
//! on screen - asked in the order a person meets the answers:
//!
//! 1. AI is off, or the suggestion does not apply: `None`, and nothing is drawn.
//! 2. A fix of this very thing is queued or running: `InProgress`, a link to it.
//! 3. A fix of it already did its work: `Done`, how it came out and a link to it.
//! 4. No repository to open it in, or Code's gate stands in the way: `SetUp`, the one step to
//!    take - but only for a suggestion the evidence on screen backs; else `None`.
//! 5. Otherwise `Act`.

use crate::code_task::present::state_of;

/// What a page offers (`SuggestionOffer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// Nothing.
    None,
    /// The one step in the way.
    SetUp,
    /// The fix, now.
    Act,
    /// The fix on its way.
    InProgress,
    /// The fix that did its work.
    Done,
}

impl Offer {
    /// As the wire writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::SetUp => "SetUp",
            Self::Act => "Act",
            Self::InProgress => "InProgress",
            Self::Done => "Done",
        }
    }
}

/// What the offer is decided from (`CodeFixSuggestionInput`).
#[derive(Debug, Clone, Copy, Default)]
pub struct OfferInput {
    /// The project has AI on.
    pub is_ai_enabled: bool,
    /// The suggestion's own rule applies to what is on screen.
    pub applies: bool,
    /// A fix of this very thing is queued or running.
    pub has_active_fix: bool,
    /// A fix of it already did its work.
    pub has_finished_fix: bool,
    /// The project has a repository the fix could be made in.
    pub has_connected_repository: bool,
    /// Code's gate says something stops the fix now.
    pub is_blocked: bool,
    /// The suggestion rests on evidence on screen.
    pub is_backed_by_evidence: bool,
}

/// `getCodeFixOffer`.
pub fn code_fix_offer(input: OfferInput) -> Offer {
    if !input.is_ai_enabled || !input.applies {
        return Offer::None;
    }
    if input.has_active_fix {
        return Offer::InProgress;
    }
    if input.has_finished_fix {
        return Offer::Done;
    }
    if !input.has_connected_repository || input.is_blocked {
        return if input.is_backed_by_evidence {
            Offer::SetUp
        } else {
            Offer::None
        };
    }
    Offer::Act
}

/// The run statuses of a fix that did its work (`FINISHED_FIX_STATUSES`).
pub const FINISHED_FIX_STATUSES: [&str; 2] = ["Completed", "NoFixFound"];

/// How a fix that did its work came out (`FinishedFixOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishedFixOutcome {
    /// Its pull request is open for review.
    Fixed,
    /// It read the code and found nothing to change.
    NothingToChange,
    /// It waits for an answer in Code.
    WaitingForYou,
    /// It is in a task the reader may not read.
    Hidden,
}

impl FinishedFixOutcome {
    /// As the wire writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "Fixed",
            Self::NothingToChange => "NothingToChange",
            Self::WaitingForYou => "WaitingForYou",
            Self::Hidden => "Hidden",
        }
    }
}

/// `getFinishedFixOutcome`: how a fix that did its work stands now, from the fix's own status
/// and its task's latest turn - none while the task works again (a reply is under way).
pub fn finished_fix_outcome(
    fix_status: &str,
    latest_status: Option<&str>,
    latest_needs_user_input: Option<bool>,
) -> Option<FinishedFixOutcome> {
    match state_of(latest_status, latest_needs_user_input) {
        "Working" => None,
        "WaitingForYou" => Some(FinishedFixOutcome::WaitingForYou),
        _ if fix_status == "NoFixFound" => Some(FinishedFixOutcome::NothingToChange),
        _ => Some(FinishedFixOutcome::Fixed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offer_follows_the_order_a_person_meets_the_answers() {
        let ready = OfferInput {
            is_ai_enabled: true,
            applies: true,
            has_connected_repository: true,
            is_backed_by_evidence: true,
            ..OfferInput::default()
        };
        assert_eq!(code_fix_offer(ready), Offer::Act);
        assert_eq!(
            code_fix_offer(OfferInput {
                is_ai_enabled: false,
                ..ready
            }),
            Offer::None
        );
        assert_eq!(
            code_fix_offer(OfferInput {
                has_active_fix: true,
                has_finished_fix: true,
                ..ready
            }),
            Offer::InProgress
        );
        assert_eq!(
            code_fix_offer(OfferInput {
                has_finished_fix: true,
                ..ready
            }),
            Offer::Done
        );
        assert_eq!(
            code_fix_offer(OfferInput {
                is_blocked: true,
                ..ready
            }),
            Offer::SetUp
        );
        assert_eq!(
            code_fix_offer(OfferInput {
                has_connected_repository: false,
                is_backed_by_evidence: false,
                ..ready
            }),
            Offer::None
        );
    }

    #[test]
    fn a_finished_fix_is_read_from_its_latest_turn() {
        assert_eq!(
            finished_fix_outcome("Completed", Some("Running"), None),
            None
        );
        assert_eq!(
            finished_fix_outcome("Completed", Some("Completed"), Some(true)),
            Some(FinishedFixOutcome::WaitingForYou)
        );
        assert_eq!(
            finished_fix_outcome("NoFixFound", Some("NoFixFound"), None),
            Some(FinishedFixOutcome::NothingToChange)
        );
        // A reply that failed leaves the fix as it came out.
        assert_eq!(
            finished_fix_outcome("Completed", Some("Error"), None),
            Some(FinishedFixOutcome::Fixed)
        );
    }
}
