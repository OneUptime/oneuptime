//! What the text of a settled round says beside what OneUptime AI wrote.

use serde_json::Value;

use super::*;
use crate::auto_remediation::command_tools::test_round::planned;

const HEADING: &str = "## 🧠 AI \u{2014} Automated Root Cause Analysis";
const WRITTEN: &str = "**Summary** \u{2014} The api ran out of memory.\n\n**Recommendations** \u{2014} Raise its memory limit.";
const AI: &str = "OneUptime AI";

/// The changes a round left to a person: a new image, and with `with_scale` a scale too.
fn held(with_scale: bool) -> Vec<HeldChange> {
    let image = HeldChange {
        command: planned(
            "kubectl set image deployment/api api=shop/api:v2 -n shop",
            Value::Null,
        ),
        reason: "it is a riskier change".to_string(),
    };
    let scale = HeldChange {
        command: planned(
            "kubectl scale deployment/api --replicas=0 -n shop",
            Value::Null,
        ),
        reason: "cluster \"prod\" is held by *another* round".to_string(),
    };
    std::iter::once(image)
        .chain(with_scale.then_some(scale))
        .collect()
}

const IMAGE_LINE: &str =
    "- `kubectl set image deployment/api api=shop/api:v2 -n shop`: it is a riskier change.";
/// A reason is a sentence of its own: what a name holds formats nothing.
const SCALE_LINE: &str = "- `kubectl scale deployment/api --replicas=0 -n shop`: cluster \"prod\" is held by \\*another\\* round.";

/// The text of the round that wrote [`WRITTEN`], with what `say` says of it.
fn text(say: impl FnOnce(RoundText) -> RoundText) -> String {
    say(RoundText::new(&format!("{HEADING}\n\n{WRITTEN}"))).into_markdown()
}

/// That text with `notes` under its heading.
fn with(notes: &str) -> String {
    format!("{HEADING}\n\n{notes}\n\n{WRITTEN}")
}

#[test]
fn a_change_left_out_beside_another_stands_in_the_text_with_its_reason() {
    let one = "OneUptime AI did not run this change. It ran another one in this round, so nobody is asked to approve this one:\n";
    let several = "OneUptime AI did not run these changes. It ran another one in this round, so nobody is asked to approve these:\n";
    let next_reads = "If the service does not recover, the next round reads this and can propose";
    let none_follows = "No other round follows this one, so make";
    let still_needs = "yourself if the service still needs";
    for (with_scale, can_be_followed_up, expected) in [
        (false, true, format!("{one}{IMAGE_LINE}\n\n{next_reads} it.")),
        (true, true, format!("{several}{IMAGE_LINE}\n{SCALE_LINE}\n\n{next_reads} them.")),
        (false, false, format!("{one}{IMAGE_LINE}\n\n{none_follows} the change {still_needs} it.")),
        (true, false, format!("{several}{IMAGE_LINE}\n{SCALE_LINE}\n\n{none_follows} the changes {still_needs} them.")),
    ] {
        let held = held(with_scale);
        let said = text(|text| text.leaves_out(AI, can_be_followed_up, &held));
        assert_eq!(said, with(&expected));
        assert!(!said.contains("for approval"), "{said}");
    }
}

#[test]
fn a_round_that_asks_says_why_and_what_held_each_change_back() {
    let reason = "the hourly limit is reached";
    let asks = "OneUptime AI asks for approval in this round instead of running a fix on its own: the hourly limit is reached.";
    assert_eq!(text(|text| text.asks_because(AI, Some(reason))), with(asks));
    let one =
        "OneUptime AI did not run this change on its own, and proposes it here for approval:\n";
    let several =
        "OneUptime AI did not run these changes on its own, and proposes them here for approval:\n";
    assert_eq!(
        text(|text| text
            .asks_because(AI, Some(reason))
            .proposes(AI, &held(false))),
        with(&format!("{asks}\n\n{one}{IMAGE_LINE}"))
    );
    assert_eq!(
        text(|text| text.proposes(AI, &held(true))),
        with(&format!("{several}{IMAGE_LINE}\n{SCALE_LINE}"))
    );
}

#[test]
fn a_change_that_is_not_proposed_after_all_stays_in_the_text() {
    let one = "OneUptime AI does not propose this change after all:\n";
    let several = "OneUptime AI does not propose these changes after all:\n";
    assert_eq!(
        text(|text| text.withdraws(AI, &held(false))),
        with(&format!("{one}{IMAGE_LINE}"))
    );
    assert_eq!(
        text(|text| text.withdraws(AI, &held(true))),
        with(&format!("{several}{IMAGE_LINE}\n{SCALE_LINE}"))
    );
}

#[test]
fn a_round_that_left_nothing_to_a_person_says_what_the_run_wrote() {
    let said = text(|text| {
        text.asks_because(AI, None)
            .proposes(AI, &[])
            .leaves_out(AI, true, &[])
            .withdraws(AI, &[])
    });
    assert_eq!(said, format!("{HEADING}\n\n{WRITTEN}"));
}

/// The next round reads the list, however much the run wrote.
#[test]
fn a_long_analysis_leaves_the_changes_whole() {
    let written = format!("{HEADING}\n\n{}", "The api restarts. ".repeat(2_000));
    let said = RoundText::new(&written)
        .leaves_out(AI, true, &held(true))
        .into_markdown();
    assert!(
        said.contains(&format!("{IMAGE_LINE}\n{SCALE_LINE}\n\n")),
        "{said}"
    );
    assert!(said.chars().count() < MAX_ANALYSIS_CHARS + 1_000);
}
