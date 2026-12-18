//! Why OneUptime AI did, or did not, act on a Data Security issue (Node's
//! `Types/DataSecurity/DataSecurityAiDecision.ts` at `9d77202ce4e`).
//!
//! Every time the engine evaluates an issue it writes one record (`DataSecurityAiDecision`):
//! whether OneUptime AI did anything, and one entry per kind of work - what it did, or why it did
//! nothing. Entries carry reason codes and the names involved, never sentences, so the Dashboard
//! says them in the reader's language; and never a value, a sample or a record.

use super::plan::{AskReason, ProposalKind, Work};
use serde_json::{Map, Value};

/// Why nothing was done for the whole issue (`DataSecurityAiIssueSkipReason`). Stored: never
/// rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The project's AI rules could not be read.
    RulesUnreadable,
    /// The project has Data Security AI rules, and none matches the issue.
    NoRuleMatched,
    /// OneUptime AI already worked on the most issues of this store it may today.
    StoreDailyLimitReached,
    /// The same, for the whole project.
    ProjectDailyLimitReached,
    /// Every kind of work said why it did nothing.
    NothingToDo,
    /// The evaluation stopped on an error.
    EvaluationFailed,
}

impl SkipReason {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RulesUnreadable => "RulesUnreadable",
            Self::NoRuleMatched => "NoRuleMatched",
            Self::StoreDailyLimitReached => "StoreDailyLimitReached",
            Self::ProjectDailyLimitReached => "ProjectDailyLimitReached",
            Self::NothingToDo => "NothingToDo",
            Self::EvaluationFailed => "EvaluationFailed",
        }
    }
}

/// What one kind of work did, or why it did nothing (`DataSecurityAiDecisionReason`). Stored:
/// never rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionReason {
    /// Off for this issue, by a rule or by the defaults.
    WorkOff,
    /// This kind of work has nothing OneUptime AI can do for this issue's check yet.
    NoActionForIssue,
    /// Analyzed.
    Analyzed,
    /// Its analysis was written from the same facts: no model call was made.
    AlreadyAnalyzed,
    /// No LLM provider is set up.
    NoLlmProvider,
    /// The project is out of AI credits.
    NoAiCredits,
    /// The project reached its daily AI limit.
    AiDailyLimitReached,
    /// The model call failed; nothing was written.
    AnalysisFailed,
    /// Proposed, waiting for a person.
    Proposed,
    /// Made without asking.
    AppliedWithoutAsking,
    /// The same change was proposed for this issue before.
    AlreadyProposed,
    /// The action had nothing to change.
    NothingToPropose,
    /// The action's proof failed, so it was not proposed.
    ProofFailed,
    /// Making it without asking failed; nothing changed.
    ApplyFailed,
}

impl DecisionReason {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkOff => "WorkOff",
            Self::NoActionForIssue => "NoActionForIssue",
            Self::Analyzed => "Analyzed",
            Self::AlreadyAnalyzed => "AlreadyAnalyzed",
            Self::NoLlmProvider => "NoLlmProvider",
            Self::NoAiCredits => "NoAiCredits",
            Self::AiDailyLimitReached => "AiDailyLimitReached",
            Self::AnalysisFailed => "AnalysisFailed",
            Self::Proposed => "Proposed",
            Self::AppliedWithoutAsking => "AppliedWithoutAsking",
            Self::AlreadyProposed => "AlreadyProposed",
            Self::NothingToPropose => "NothingToPropose",
            Self::ProofFailed => "ProofFailed",
            Self::ApplyFailed => "ApplyFailed",
        }
    }

    /// `ACTED_REASONS`: the reasons that say OneUptime AI did something.
    pub const fn is_acted(self) -> bool {
        matches!(
            self,
            Self::Analyzed | Self::Proposed | Self::AppliedWithoutAsking
        )
    }
}

/// One kind of work's entry (`DataSecurityAiDecisionEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionEntry {
    /// The kind of work.
    pub work: Work,
    /// What it did, or why it did nothing.
    pub reason: DecisionReason,
    /// The kind of change it is about.
    pub kind: Option<ProposalKind>,
    /// The proposal it is about.
    pub proposal_id: Option<String>,
    /// The rule that decided the work, when a rule did.
    pub rule_id: Option<String>,
    /// Its name.
    pub rule_name: Option<String>,
    /// Why a change it wanted to make on its own was proposed.
    pub ask_reason: Option<AskReason>,
    /// A short code an action gives ("not-telemetry"): never words, never what a store holds.
    pub detail: Option<String>,
}

impl DecisionEntry {
    /// An entry of `work` for `reason`, decided by `rule_id` and `rule_name`.
    pub fn new(
        work: Work,
        reason: DecisionReason,
        rule_id: Option<String>,
        rule_name: Option<String>,
    ) -> Self {
        Self {
            work,
            reason,
            kind: None,
            proposal_id: None,
            rule_id,
            rule_name,
            ask_reason: None,
            detail: None,
        }
    }

    /// `toJSON`: the entry as stored, what it does not say left out.
    pub fn to_json(&self) -> Value {
        let mut json = Map::new();
        let mut put = |key: &str, value: Option<&str>| {
            if let Some(value) = value.filter(|value| !value.is_empty()) {
                json.insert(key.to_string(), Value::String(value.to_string()));
            }
        };
        put("work", Some(self.work.as_str()));
        put("reason", Some(self.reason.as_str()));
        put("kind", self.kind.map(ProposalKind::as_str));
        put("proposalId", self.proposal_id.as_deref());
        put("ruleId", self.rule_id.as_deref());
        put("ruleName", self.rule_name.as_deref());
        put("askReason", self.ask_reason.map(AskReason::as_str));
        put(
            "detail",
            self.detail.as_deref().and_then(read_detail).as_deref(),
        );
        Value::Object(json)
    }
}

/// `MAX_DECISION_DETAIL_LENGTH`.
pub const MAX_DECISION_DETAIL_LENGTH: usize = 60;

/// `readDetail`: a detail code as it is kept - lower-case words joined by dashes, each starting
/// with a letter, at most [`MAX_DECISION_DETAIL_LENGTH`] - or nothing.
pub fn read_detail(value: &str) -> Option<String> {
    let code = value.trim().to_lowercase();
    if code.is_empty() || code.chars().count() > MAX_DECISION_DETAIL_LENGTH {
        return None;
    }
    // `/^[a-z][a-z0-9]*(?:-[a-z][a-z0-9]*)*$/`
    let is_code = code.split('-').all(|word| {
        let mut chars = word.chars();
        chars.next().is_some_and(|first| first.is_ascii_lowercase())
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    });
    is_code.then_some(code)
}

/// `didAct`: whether any entry says OneUptime AI did something.
pub fn did_act(entries: &[DecisionEntry]) -> bool {
    entries.iter().any(|entry| entry.reason.is_acted())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_kept_with_only_what_it_says_and_a_detail_that_is_a_code() {
        let mut entry = DecisionEntry::new(
            Work::Judge,
            DecisionReason::NothingToPropose,
            Some("rule".to_string()),
            None,
        );
        entry.detail = Some(" Store-Gone ".to_string());
        assert_eq!(
            entry.to_json(),
            serde_json::json!({
                "work": "Judge",
                "reason": "NothingToPropose",
                "ruleId": "rule",
                "detail": "store-gone",
            })
        );
        assert_eq!(read_detail("4111-1111-1111-1111"), None);
        assert_eq!(
            read_detail("could-not-plan").as_deref(),
            Some("could-not-plan")
        );
        assert!(did_act(&[DecisionEntry::new(
            Work::Analyze,
            DecisionReason::Analyzed,
            None,
            None
        )]));
        assert!(!did_act(&[entry]));
    }
}
