//! THE PULL REQUESTS OneUptime AI OPENS ON ITS OWN FOR AN INCIDENT OR AN ALERT, and when it
//! opens them (Node's `Types/AI/AutomaticFixPullRequests`).
//!
//! Two kinds, each after an investigation ends: a fix, when the investigation is confident the
//! cause is in the code; the telemetry it lacked, when it ends inconclusive. A pull request is
//! one of the ways OneUptime AI fixes an incident, so one opens on its own only when all of
//! these hold:
//!
//! - "Fix new incidents automatically" (or alerts) is on: the one place a project says yes or
//!   no to OneUptime AI fixing on its own;
//! - the project has no enabled AI rule of the record's kind - every incident is fixed, the
//!   pull requests too - or a rule that fixes it and matches it has this pull request's switch
//!   on (both start on);
//! - the rules could be read.
//!
//! It opens in one of the repositories those rules allow: the ones the matching rules with the
//! switch on name, or every connected one when one of them names none, or when there is no rule.
//! It is written with the LLM provider the first of them by name picks, else the project's own,
//! by an agent that reads the notes of all of them.
//!
//! Enable AI is each trigger's to check first. A pull request a person asks for needs none of
//! this.

use ou_code_host::allowance::{
    get_code_repository_allowance, CodeRepositoryAllowance, EVERY_CODE_REPOSITORY,
    NO_CODE_REPOSITORY,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::ai_rules::{PullRequestRule, PullRequestRules, RuleEntity};

/// The two kinds of pull request OneUptime AI opens on its own (`AutomaticFixPullRequest`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomaticFixPullRequest {
    /// A fix, when an investigation is confident the cause is in the code.
    CodeFix,
    /// Logs, traces or metrics, when an investigation ends without a cause.
    MissingTelemetry,
}

/// Why a pull request may not open on its own (`AutomaticFixPullRequestBlocker`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomaticFixPullRequestBlocker {
    /// Fix new incidents (or alerts) automatically is off.
    FixOff,
    /// The AI rules could not be read.
    RulesUnreadable,
    /// The project has AI rules of the record's kind, and none that fixes matches it.
    NoMatchingRule,
    /// Rules match it, and every one of them has this pull request's switch off.
    PullRequestOff,
}

/// Whether a pull request may open on its own, where, and with which provider
/// (`AutomaticFixPullRequestDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomaticFixPullRequestDecision {
    /// What stops it, or none when it may open.
    pub blocker: Option<AutomaticFixPullRequestBlocker>,
    /// The repositories it may open in: none while it is blocked.
    pub repositories: CodeRepositoryAllowance,
    /// The LLM provider of the first rule by name that opens it and picks one: none for the
    /// project's own, and while it is blocked.
    pub llm_provider_id: Option<Uuid>,
    /// The rules that open it: none while it is blocked, or with no rule set up.
    pub ai_rule_ids: Vec<Uuid>,
}

/// Whether a rule opens this kind of pull request (`doesRuleOpenPullRequest`).
fn does_rule_open(rule: &PullRequestRule, pull_request: AutomaticFixPullRequest) -> bool {
    match pull_request {
        AutomaticFixPullRequest::CodeFix => rule.opens_code_fix_pull_requests,
        AutomaticFixPullRequest::MissingTelemetry => rule.opens_telemetry_pull_requests,
    }
}

/// The provider the rules that open it pick (`getRulesLlmProviderId`): the first of them by
/// name, then by id, that picks one.
fn rules_llm_provider_id(rules: &[&PullRequestRule]) -> Option<Uuid> {
    let mut picking: Vec<&&PullRequestRule> = rules
        .iter()
        .filter(|rule| rule.llm_provider_id.is_some())
        .collect();
    picking.sort_by_cached_key(|rule| (rule.name.to_lowercase(), rule.id.to_string()));
    picking.first().and_then(|rule| rule.llm_provider_id)
}

/// `decideAutomaticFixPullRequest`: whether this kind of pull request may open on its own for
/// the record, and in which repositories - or the first thing that stops it: the project's
/// fixing switch (`is_fixing_on`), then the rules (`None` when they could not be read).
pub fn decide(
    is_fixing_on: bool,
    rules: Option<&PullRequestRules>,
    pull_request: AutomaticFixPullRequest,
) -> AutomaticFixPullRequestDecision {
    let blocked = |blocker| AutomaticFixPullRequestDecision {
        blocker: Some(blocker),
        repositories: NO_CODE_REPOSITORY,
        llm_provider_id: None,
        ai_rule_ids: Vec::new(),
    };
    if !is_fixing_on {
        return blocked(AutomaticFixPullRequestBlocker::FixOff);
    }
    let Some(rules) = rules else {
        return blocked(AutomaticFixPullRequestBlocker::RulesUnreadable);
    };
    if !rules.rules_set_up {
        return AutomaticFixPullRequestDecision {
            blocker: None,
            repositories: EVERY_CODE_REPOSITORY,
            llm_provider_id: None,
            ai_rule_ids: Vec::new(),
        };
    }
    if rules.matching_rules.is_empty() {
        return blocked(AutomaticFixPullRequestBlocker::NoMatchingRule);
    }
    let opening: Vec<&PullRequestRule> = rules
        .matching_rules
        .iter()
        .filter(|rule| does_rule_open(rule, pull_request))
        .collect();
    if opening.is_empty() {
        return blocked(AutomaticFixPullRequestBlocker::PullRequestOff);
    }
    let named: Vec<Value> = opening
        .iter()
        .map(|rule| json!(rule.code_repository_ids))
        .collect();
    let named: Vec<Option<&Value>> = named.iter().map(Some).collect();
    AutomaticFixPullRequestDecision {
        blocker: None,
        repositories: get_code_repository_allowance(true, &named),
        llm_provider_id: rules_llm_provider_id(&opening),
        ai_rule_ids: opening.iter().map(|rule| rule.id).collect(),
    }
}

/// Why a pull request did not open, in the words a debug line ends with
/// (`describeAutomaticFixPullRequestBlocker`).
pub fn describe(
    blocker: AutomaticFixPullRequestBlocker,
    entity: RuleEntity,
    pull_request: AutomaticFixPullRequest,
) -> String {
    let signal = match entity {
        RuleEntity::Incident => "incident",
        RuleEntity::Alert => "alert",
    };
    let pull_requests = match pull_request {
        AutomaticFixPullRequest::CodeFix => "fix pull requests",
        AutomaticFixPullRequest::MissingTelemetry => "telemetry pull requests",
    };
    match blocker {
        AutomaticFixPullRequestBlocker::FixOff => format!(
            "project has fixing new {signal}s automatically off, and its {pull_requests} open only while it is on"
        ),
        AutomaticFixPullRequestBlocker::RulesUnreadable => {
            format!("the AI rules could not be read, so no {pull_requests} open")
        }
        AutomaticFixPullRequestBlocker::NoMatchingRule => {
            format!("no AI rule that fixes matches this {signal}, so it is not fixed")
        }
        AutomaticFixPullRequestBlocker::PullRequestOff => {
            format!("the AI rules that match this {signal} have {pull_requests} off")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: u128, name: &str, opens: bool, repositories: &[u128]) -> PullRequestRule {
        PullRequestRule {
            id: Uuid::from_u128(id),
            name: name.to_string(),
            opens_code_fix_pull_requests: opens,
            opens_telemetry_pull_requests: !opens,
            code_repository_ids: repositories
                .iter()
                .map(|id| Uuid::from_u128(*id).to_string())
                .collect(),
            llm_provider_id: None,
        }
    }

    fn rules(matching: Vec<PullRequestRule>) -> PullRequestRules {
        PullRequestRules {
            rules_set_up: true,
            matching_rules: matching,
        }
    }

    #[test]
    fn the_fixing_switch_comes_first_then_the_rules() {
        let fix = AutomaticFixPullRequest::CodeFix;
        assert_eq!(
            decide(false, Some(&PullRequestRules::default()), fix).blocker,
            Some(AutomaticFixPullRequestBlocker::FixOff)
        );
        assert_eq!(
            decide(true, None, fix).blocker,
            Some(AutomaticFixPullRequestBlocker::RulesUnreadable)
        );
        // No rule at all: every incident is fixed, in any connected repository.
        let none = decide(true, Some(&PullRequestRules::default()), fix);
        assert_eq!(
            (none.blocker, none.repositories),
            (None, EVERY_CODE_REPOSITORY)
        );
        assert_eq!(
            decide(true, Some(&rules(Vec::new())), fix).blocker,
            Some(AutomaticFixPullRequestBlocker::NoMatchingRule)
        );
        assert_eq!(
            decide(true, Some(&rules(vec![rule(1, "a", false, &[])])), fix).blocker,
            Some(AutomaticFixPullRequestBlocker::PullRequestOff)
        );
        // The telemetry pull request reads its own switch.
        assert_eq!(
            decide(
                true,
                Some(&rules(vec![rule(1, "a", false, &[])])),
                AutomaticFixPullRequest::MissingTelemetry
            )
            .blocker,
            None
        );
    }

    #[test]
    fn it_opens_in_the_repositories_the_rules_that_open_it_name_with_their_provider() {
        let mut named = rule(1, "Zeta", true, &[7, 8]);
        named.llm_provider_id = Some(Uuid::from_u128(50));
        let mut other = rule(2, "alpha", true, &[8, 9]);
        other.llm_provider_id = Some(Uuid::from_u128(60));
        // A rule with the switch off names nothing for it.
        let off = rule(3, "Beta", false, &[10]);
        let decided = decide(
            true,
            Some(&rules(vec![named.clone(), other, off])),
            AutomaticFixPullRequest::CodeFix,
        );
        assert_eq!(decided.blocker, None);
        assert_eq!(
            decided.repositories,
            CodeRepositoryAllowance {
                is_every_repository: false,
                repository_ids: [7, 8, 9]
                    .iter()
                    .map(|id| Uuid::from_u128(*id).to_string())
                    .collect(),
            }
        );
        // The first by name, whatever the case.
        assert_eq!(decided.llm_provider_id, Some(Uuid::from_u128(60)));
        // One that names none is every repository.
        let everywhere = decide(
            true,
            Some(&rules(vec![named, rule(4, "b", true, &[])])),
            AutomaticFixPullRequest::CodeFix,
        );
        assert_eq!(everywhere.repositories, EVERY_CODE_REPOSITORY);
    }

    #[test]
    fn a_blocker_is_said_for_the_log() {
        assert_eq!(
            describe(
                AutomaticFixPullRequestBlocker::FixOff,
                RuleEntity::Alert,
                AutomaticFixPullRequest::CodeFix
            ),
            "project has fixing new alerts automatically off, and its fix pull requests open only while it is on"
        );
        assert_eq!(
            describe(
                AutomaticFixPullRequestBlocker::PullRequestOff,
                RuleEntity::Incident,
                AutomaticFixPullRequest::MissingTelemetry
            ),
            "the AI rules that match this incident have telemetry pull requests off"
        );
    }
}
