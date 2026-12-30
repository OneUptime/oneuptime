//! What OneUptime AI says of what it did on a case, in English: every reader of the timeline and
//! of the closing report sees the same entry (Node's `SecurityCaseAiWords`). The case's card words
//! the log from the same sentences, in the reader's language.

use super::limits::{ActionKind, ActionReason, ActionStatus};

/// How one thing on the log reads once it is done, asked of a person, or left to one
/// (`SECURITY_CASE_AI_ACTION_TITLES`).
const fn titles(kind: ActionKind) -> [&'static str; 3] {
    match kind {
        ActionKind::TakeCase => [
            "Took the case",
            "Asks to take the case",
            "Did not take the case",
        ],
        ActionKind::SetPriority => [
            "Raised the priority",
            "Asks to raise the priority",
            "Did not change the priority",
        ],
        ActionKind::MarkStepDone => [
            "Marked a step done",
            "Asks to mark a step done",
            "Left a step for a person",
        ],
        ActionKind::MarkContained => [
            "Moved the case to Contained",
            "Asks to move the case to Contained",
            "Did not move the case to Contained",
        ],
        ActionKind::BlockAddress => [
            "Blocked {{value}} for 24 hours",
            "Asks to block {{value}} for 24 hours",
            "Did not block {{value}}",
        ],
        ActionKind::ContainAccount => [
            "Contained the account {{value}}",
            "Asks to contain the account {{value}}",
            "Did not contain the account {{value}}",
        ],
        ActionKind::ContainHost => [
            "Contained the host {{value}}",
            "Asks to contain the host {{value}}",
            "Did not contain the host {{value}}",
        ],
        ActionKind::DeclareIncident => [
            "Declared an incident",
            "Asks to declare an incident",
            "Did not declare an incident",
        ],
        ActionKind::RequestCodeFix => [
            "Asked Fix With AI for a pull request",
            "Asks to have Fix With AI open a pull request",
            "Did not ask for a code fix",
        ],
        ActionKind::CloseCase => [
            "Closed the case as {{verdict}}",
            "Asks to close the case as {{verdict}}",
            "Did not close the case",
        ],
        ActionKind::LiftBlock => [
            "Lifted the case's blocks: {{value}}",
            "Asks to lift the case's blocks: {{value}}",
            "Did not lift the case's blocks",
        ],
        ActionKind::OfferRuleException => [
            "The rule's exception for {{value}} was added",
            "Offers the rule an exception for {{value}}",
            "Did not offer the rule an exception",
        ],
        ActionKind::StepForPeople => [
            "A person did a step",
            "Asks a person to do a step",
            "Left a step for a person",
        ],
        ActionKind::HandToPeople => ["Handed the case to people"; 3],
    }
}

/// What one thing on the log reads as, by what became of it: what it acts on is `target`, a close
/// is as `verdict` (`getSecurityCaseAiActionTitle`).
pub(super) fn action_title(
    kind: ActionKind,
    status: ActionStatus,
    target: Option<&str>,
    verdict: Option<&str>,
) -> String {
    let [done, asked, left] = titles(kind);
    let title = match status {
        ActionStatus::Asked => asked,
        ActionStatus::Left => left,
        _ => done,
    };
    // A title names one of the two at most.
    for (placeholder, value) in [("{{value}}", target), ("{{verdict}}", verdict)] {
        if title.contains(placeholder) {
            return title.replace(placeholder, value.unwrap_or_default());
        }
    }
    title.to_string()
}

/// Why it is as it is, in a sentence (`SECURITY_CASE_AI_ACTION_REASON_SENTENCES`).
pub(super) const fn reason_sentence(reason: ActionReason) -> &'static str {
    match reason {
        ActionReason::OnItsOwn => "Done on its own: your settings allow it.",
        ActionReason::Approved => "Done once a person approved it.",
        ActionReason::SettingAsks => "Your settings have this wait for a person's approval.",
        ActionReason::AlwaysAsks => "This always waits for a person, whatever your settings say.",
        ActionReason::EdgeNotCleared => {
            "Block addresses is set to On its own, but no Project Owner or Project Admin has confirmed it yet, so it asks."
        }
        ActionReason::SettingOff => "Your settings leave this to a person.",
        ActionReason::NoWayToDoIt => {
            "OneUptime has no way to do this step, so a person does it."
        }
        ActionReason::NeedsJudgement => {
            "This takes a judgement the evidence cannot settle, so a person makes it."
        }
        ActionReason::FixLooksDone => {
            "The fix looks done, but OneUptime cannot prove it yet, so a person confirms it."
        }
        ActionReason::FixNotChecked => {
            "OneUptime cannot check this fix yet, so a person confirms it."
        }
        ActionReason::ProtectedTarget => {
            "What it acts on is protected, so OneUptime AI did not touch it."
        }
        ActionReason::AlreadyBlocked => "A block already holds this address.",
        ActionReason::NoBlockDestination => {
            "Nothing enforces your blocklist yet. Connect Cloudflare, AWS WAF or a firewall to block from OneUptime."
        }
        ActionReason::NothingToFixInCode => {
            "None of the case's requests threw an exception, so there is no code to fix."
        }
        ActionReason::ProductOff => {
            "Security Events is switched off on this server, so OneUptime AI stopped working the case."
        }
        ActionReason::PersonErased => {
            "The person it would act on was erased from Security Events on request, so it was withdrawn."
        }
        ActionReason::EngineFailed => "It did not finish.",
        ActionReason::UndoneByPerson => "A person undid it.",
        ActionReason::DeclinedByPerson => "A person turned it down.",
        ActionReason::HandedOff => "OneUptime AI handed the case to people.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_names_what_it_is_about_whatever_that_holds() {
        let block =
            |status| action_title(ActionKind::BlockAddress, status, Some("203.0.113.5"), None);
        assert_eq!(
            block(ActionStatus::Done),
            "Blocked 203.0.113.5 for 24 hours"
        );
        assert_eq!(
            block(ActionStatus::Asked),
            "Asks to block 203.0.113.5 for 24 hours"
        );
        assert_eq!(block(ActionStatus::Left), "Did not block 203.0.113.5");
        // What it names is text: a placeholder in it stays as it is.
        assert_eq!(
            action_title(
                ActionKind::ContainAccount,
                ActionStatus::Done,
                Some("{{verdict}}"),
                Some("True Positive"),
            ),
            "Contained the account {{verdict}}"
        );
        assert_eq!(
            action_title(
                ActionKind::CloseCase,
                ActionStatus::Asked,
                None,
                Some("False Positive"),
            ),
            "Asks to close the case as False Positive"
        );
        assert_eq!(
            action_title(ActionKind::HandToPeople, ActionStatus::Done, None, None),
            "Handed the case to people"
        );
        for kind in [
            ActionKind::TakeCase,
            ActionKind::SetPriority,
            ActionKind::MarkStepDone,
            ActionKind::MarkContained,
            ActionKind::BlockAddress,
            ActionKind::ContainAccount,
            ActionKind::ContainHost,
            ActionKind::DeclareIncident,
            ActionKind::RequestCodeFix,
            ActionKind::CloseCase,
            ActionKind::LiftBlock,
            ActionKind::OfferRuleException,
            ActionKind::StepForPeople,
            ActionKind::HandToPeople,
        ] {
            for status in [ActionStatus::Done, ActionStatus::Asked, ActionStatus::Left] {
                let title = action_title(kind, status, Some("target-1"), Some("Benign"));
                assert!(!title.is_empty(), "{kind:?} {status:?}");
            }
        }
    }
}
