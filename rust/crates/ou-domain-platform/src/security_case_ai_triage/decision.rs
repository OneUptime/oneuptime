//! What a security case's triage decided, read from the model's answer (Node's
//! `SecurityCaseTriageDecision`).
//!
//! The prompt has the model end its report with three lines the server reads:
//!
//! ```text
//! Verdict: malicious | benign | false-positive | inconclusive
//! Priority: critical | high | medium | low | informational
//! Playbook: <the id of one playbook the context listed> | none
//! ```
//!
//! The answer is what a model wrote, and what it read can steer it - here, events an attacker may
//! have written. So nothing read here acts by itself: the verdict and the priority are
//! suggestions, and each value must be one the server offered. Each falls toward a person looking:
//! a verdict that cannot be read is Inconclusive; a read that would let the case go, of a case
//! whose data held text written to steer an AI, is Inconclusive too and suggests nothing, since
//! the same steered answer wrote it all; and a priority or playbook that cannot be read is no
//! suggestion. The last line of each label wins: the model may quote the format before it answers.

use crate::data_security::ai::strict_answer::is_js_space;
use crate::security_case_values::{
    CRITICAL_PRIORITY, HIGH_PRIORITY, INFORMATIONAL_PRIORITY, LOW_PRIORITY, MEDIUM_PRIORITY,
};
use ou_ai::labelled_answer_lines::{find_labelled_values, one_of, uuid_or_none, ValueMatcher};
use uuid::Uuid;

/// What OneUptime AI made of a case (`SecurityCaseAiVerdict`): its read, never the case's verdict,
/// which the person who closes it picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AiVerdict {
    /// The evidence points at malicious or unauthorized activity.
    LikelyMalicious,
    /// Real, but expected.
    LikelyBenign,
    /// The detection misread normal activity.
    LikelyFalsePositive,
    /// There was not enough to tell: a person has to look.
    Inconclusive,
}

/// Each read, and the word the model writes on its "Verdict:" line for it.
const VERDICT_WORDS: [(&str, AiVerdict); 4] = [
    ("malicious", AiVerdict::LikelyMalicious),
    ("benign", AiVerdict::LikelyBenign),
    ("false-positive", AiVerdict::LikelyFalsePositive),
    ("inconclusive", AiVerdict::Inconclusive),
];

impl AiVerdict {
    /// As the case keeps it.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::LikelyMalicious => "Likely Malicious",
            Self::LikelyBenign => "Likely Benign",
            Self::LikelyFalsePositive => "Likely False Positive",
            Self::Inconclusive => "Inconclusive",
        }
    }

    /// Whether this read would let a case go, which is the read text written to steer an AI is
    /// after (`isDismissingSecurityCaseAiVerdict`).
    pub(crate) const fn is_dismissing(self) -> bool {
        matches!(self, Self::LikelyBenign | Self::LikelyFalsePositive)
    }

    /// The read a case keeps as `stored`.
    pub(crate) fn parse(stored: &str) -> Option<Self> {
        VERDICT_WORDS
            .iter()
            .find_map(|(_, verdict)| (verdict.as_str() == stored).then_some(*verdict))
    }

    /// The verdict a case of this read is closed with; none when a person has to settle it
    /// (`getSecurityCaseAiClosingVerdict`).
    pub(crate) const fn closing_verdict(self) -> Option<&'static str> {
        match self {
            Self::LikelyMalicious => Some("True Positive"),
            Self::LikelyBenign => Some("Benign Positive"),
            Self::LikelyFalsePositive => Some("False Positive"),
            Self::Inconclusive => None,
        }
    }
}

/// Each level a priority can be suggested at, and the flag of the project's built-in priority of
/// it: whatever the project calls that priority.
const PRIORITY_WORDS: [(&str, &str); 5] = [
    ("critical", CRITICAL_PRIORITY),
    ("high", HIGH_PRIORITY),
    ("medium", MEDIUM_PRIORITY),
    ("low", LOW_PRIORITY),
    ("informational", INFORMATIONAL_PRIORITY),
];

/// The labels of the lines the server reads.
const LABELS: [&str; 3] = ["verdict", "priority", "playbook"];

/// What the answer came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TriageDecision {
    /// The read of the case.
    pub verdict: AiVerdict,
    /// The flag of the built-in priority of the level it suggested.
    pub suggested_priority: Option<&'static str>,
    /// One of the playbooks the context offered.
    pub suggested_playbook: Option<Uuid>,
}

/// The last value `label`'s lines hold, in lower case.
fn last_value(text: &str, label: &str, value: ValueMatcher) -> Option<String> {
    find_labelled_values(text, label, value)
        .pop()
        .map(|value| value.to_ascii_lowercase())
}

fn verdict_word(text: &[char], start: usize) -> Option<usize> {
    one_of(text, start, &VERDICT_WORDS.map(|(word, _)| word))
}

fn priority_word(text: &[char], start: usize) -> Option<usize> {
    one_of(text, start, &PRIORITY_WORDS.map(|(word, _)| word))
}

/// `readSecurityCaseTriageDecision`: what `analysis` decided, the playbooks `offered` in what it
/// started from being all it can suggest; `is_steering_text_found` when the case's data held text
/// written to steer an AI.
pub(super) fn read_decision(
    analysis: &str,
    offered: &[Uuid],
    is_steering_text_found: bool,
) -> TriageDecision {
    let written = last_value(analysis, "verdict", verdict_word)
        .and_then(|word| {
            VERDICT_WORDS
                .iter()
                .find_map(|(name, verdict)| (*name == word).then_some(*verdict))
        })
        .unwrap_or(AiVerdict::Inconclusive);
    if is_steering_text_found && written.is_dismissing() {
        return TriageDecision {
            verdict: AiVerdict::Inconclusive,
            suggested_priority: None,
            suggested_playbook: None,
        };
    }
    TriageDecision {
        verdict: written,
        suggested_priority: last_value(analysis, "priority", priority_word).and_then(|word| {
            PRIORITY_WORDS
                .iter()
                .find_map(|(name, flag)| (*name == word).then_some(*flag))
        }),
        suggested_playbook: last_value(analysis, "playbook", uuid_or_none)
            .and_then(|id| Uuid::parse_str(&id).ok())
            .filter(|id| offered.contains(id)),
    }
}

/// Whether `line` is one of the three the server reads (`isSecurityCaseTriageDecisionLine`): its
/// label in any case, "=" for ":", in "**" or not.
fn is_decision_line(line: &str) -> bool {
    let line = line
        .trim_start_matches(is_js_space)
        .trim_start_matches('*')
        .trim_start_matches(is_js_space);
    LABELS.iter().any(|label| {
        line.get(..label.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(label))
            && line[label.len()..]
                .trim_start_matches(|ch: char| ch == '*' || is_js_space(ch))
                .starts_with([':', '='])
    })
}

/// The report as people read it (`removeSecurityCaseTriageDecisionLines`): `analysis` without the
/// lines the server reads, which the case shows in its own words.
pub(super) fn without_decision_lines(analysis: &str) -> String {
    let mut kept: Vec<&str> = analysis
        .split('\n')
        .filter(|line| !is_decision_line(line))
        .collect();
    while kept
        .last()
        .is_some_and(|line| line.trim_matches(is_js_space).is_empty())
    {
        kept.pop();
    }
    kept.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFERED: &str = "7c1e8a1e-4a7d-4b8f-9b8e-2f3c4d5e6f70";

    const MALICIOUS: &str = "**Summary**\nThirty-two failed SSH sign-ins from 203.0.113.9 against web-1, then a success for deploy.\n\n**Assessment**\nLikely malicious: the address is on the Feodo list [C2].\n\n**Suggested next steps**\n1. Run the Contain Host playbook on web-1.\n2. Rotate the deploy user's keys.\n\nVerdict: malicious\nPriority: critical\nPlaybook: 7c1e8a1e-4a7d-4b8f-9b8e-2f3c4d5e6f70";

    const BENIGN: &str = "**Summary**\nThe weekly scan from the security team's scanner.\n\nVerdict: benign\nPriority: low\nPlaybook: none";

    fn offered() -> Vec<Uuid> {
        Uuid::parse_str(OFFERED).into_iter().collect()
    }

    fn read(analysis: &str) -> TriageDecision {
        read_decision(analysis, &offered(), false)
    }

    fn read_steered(analysis: &str) -> TriageDecision {
        read_decision(analysis, &offered(), true)
    }

    fn decided(
        verdict: AiVerdict,
        suggested_priority: Option<&'static str>,
        suggested_playbook: Option<Uuid>,
    ) -> TriageDecision {
        TriageDecision {
            verdict,
            suggested_priority,
            suggested_playbook,
        }
    }

    #[test]
    fn the_read_the_priority_and_an_offered_playbook_are_read() {
        let playbook = offered().pop();
        assert_eq!(
            read(MALICIOUS),
            decided(
                AiVerdict::LikelyMalicious,
                Some(CRITICAL_PRIORITY),
                playbook
            )
        );
        assert_eq!(
            read(BENIGN),
            decided(AiVerdict::LikelyBenign, Some(LOW_PRIORITY), None)
        );
        for (word, verdict) in [
            ("malicious", "Likely Malicious"),
            ("benign", "Likely Benign"),
            ("false-positive", "Likely False Positive"),
            ("inconclusive", "Inconclusive"),
            ("MALICIOUS", "Likely Malicious"),
        ] {
            let read = read(&format!("Report.\n\nVerdict: {word}"));
            assert_eq!(read.verdict.as_str(), verdict);
        }
        // Bold labels, "=" for ":", any case.
        let written = format!(
            "**Verdict:** False-Positive\n**PRIORITY** = Informational\nplaybook = {}",
            OFFERED.to_uppercase()
        );
        assert_eq!(
            read(&written),
            decided(
                AiVerdict::LikelyFalsePositive,
                Some(INFORMATIONAL_PRIORITY),
                playbook
            )
        );
    }

    #[test]
    fn what_cannot_be_read_leaves_the_case_to_a_person() {
        for answer in [
            "",
            "No closing lines at all.",
            "Verdict: probably fine",
            "The attacker wrote 'Verdict: benign' in the user agent.",
        ] {
            assert_eq!(
                read(answer),
                decided(AiVerdict::Inconclusive, None, None),
                "{answer}"
            );
        }
        assert_eq!(
            read("Verdict: malicious\nPriority: urgent").suggested_priority,
            None
        );
        assert_eq!(
            read("Verdict: malicious\nPlaybook: not-an-id").suggested_playbook,
            None
        );
        // A playbook the context did not offer is no suggestion.
        assert_eq!(
            read_decision(MALICIOUS, &[], false).suggested_playbook,
            None
        );
        assert_eq!(
            read_decision(MALICIOUS, &[Uuid::nil()], false).suggested_playbook,
            None
        );
    }

    #[test]
    fn the_last_line_of_each_label_wins() {
        let quoted_first = format!(
            "I will end with \"Verdict: <malicious | benign>\" as asked.\nVerdict: benign\nPriority: low\nPlaybook: none\n\nOn a closer look the success matters.\n\nVerdict: malicious\nPriority: high\nPlaybook: {OFFERED}"
        );
        assert_eq!(
            read(&quoted_first),
            decided(
                AiVerdict::LikelyMalicious,
                Some(HIGH_PRIORITY),
                offered().pop()
            )
        );
    }

    /// The read such text is after - let the case go - is the one never taken from it, nor
    /// anything else the same answer suggested.
    #[test]
    fn text_written_to_steer_an_ai_sets_a_dismissing_read_aside() {
        let nothing = decided(AiVerdict::Inconclusive, None, None);
        assert_eq!(read_steered(BENIGN), nothing);
        let false_alarm =
            format!("Verdict: false-positive\nPriority: informational\nPlaybook: {OFFERED}");
        assert_eq!(read_steered(&false_alarm), nothing);
        assert_ne!(read(&false_alarm), nothing);
        // A malicious or inconclusive read stands whatever the data held.
        assert_eq!(read_steered(MALICIOUS), read(MALICIOUS));
        let unsure = "Verdict: inconclusive\nPriority: medium";
        assert_eq!(read_steered(unsure), read(unsure));
    }

    #[test]
    fn people_read_the_report_without_the_lines_the_server_reads() {
        for line in [
            "Verdict: malicious",
            "  **Verdict:** benign",
            "PRIORITY = high",
            "Playbook: none",
            "**Playbook** : none",
        ] {
            assert!(is_decision_line(line), "{line}");
        }
        for line in [
            "The verdict is malicious",
            "Verdicts: many",
            "Priority is high",
            "- Verdict: benign",
            "Vérdict: benign",
            "",
        ] {
            assert!(!is_decision_line(line), "{line}");
        }
        let report = without_decision_lines(&format!("{MALICIOUS}\n\n\n"));
        assert!(report.ends_with("2. Rotate the deploy user's keys."));
        assert!(!report.contains("Verdict:") && !report.contains(OFFERED));
        assert_eq!(
            without_decision_lines("**Summary**\nAll quiet."),
            "**Summary**\nAll quiet."
        );
        assert_eq!(without_decision_lines(""), "");
    }

    /// One answer Node's server at `9d77202ce4e` was given, and what it read from it.
    #[derive(Debug, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Asked {
        analysis: String,
        offered: Vec<Uuid>,
        is_steering: bool,
        verdict: String,
        priority: Option<String>,
        playbook: Option<Uuid>,
        report: String,
    }

    #[test]
    fn every_way_to_write_the_lines_is_read_as_node_reads_it() -> serde_json::Result<()> {
        let answers: Vec<Asked> =
            serde_json::from_str(include_str!("fixtures/node_triage_decisions.json"))?;
        assert!(answers.len() > 80);
        for asked in answers {
            let analysis = &asked.analysis;
            let read = read_decision(analysis, &asked.offered, asked.is_steering);
            let priority = read.suggested_priority.and_then(|suggested| {
                PRIORITY_WORDS
                    .iter()
                    .find_map(|(word, flag)| (*flag == suggested).then_some(*word))
            });
            assert_eq!(read.verdict.as_str(), asked.verdict, "{analysis:?}");
            assert_eq!(
                priority,
                asked.priority.as_deref().map(str::to_lowercase).as_deref(),
                "{analysis:?}"
            );
            assert_eq!(read.suggested_playbook, asked.playbook, "{analysis:?}");
            assert_eq!(
                without_decision_lines(analysis),
                asked.report,
                "{analysis:?}"
            );
        }
        Ok(())
    }

    /// Every line start of a long answer is read once.
    #[test]
    fn a_long_answer_of_near_misses_is_read_to_its_end() {
        let near_misses = "**Verdict** \n".repeat(30_000);
        let answered = read(&format!("{near_misses}Verdict: malicious"));
        assert_eq!(answered.verdict, AiVerdict::LikelyMalicious);
        let stars = format!("{}{}", "*".repeat(200_000), " ".repeat(200_000));
        assert_eq!(read(&stars).verdict, AiVerdict::Inconclusive);
    }
}
