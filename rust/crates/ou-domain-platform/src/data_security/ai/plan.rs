//! What OneUptime AI works on in Data Security, and what it may do without asking (Node's
//! `Types/DataSecurity/DataSecurityAi.ts` at `9d77202ce4e`).
//!
//! OneUptime AI does four kinds of work on a Data Security issue ([`Work`]): it analyzes it,
//! contains it, fixes its cause, and judges it. Autonomy is a dial per kind of work
//! ([`Autonomy`]): off, suggest (a proposal waits for a person) or without asking. The project's
//! Data Security AI rules set it; with no such rule the project's defaults apply: analyze Critical
//! and High issues, and suggest everything else ([`default_work`]). With rules, only the issues a
//! rule matches are worked on, the careful answer winning where two rules disagree
//! ([`decide_work`]).
//!
//! With Enable AI off, or "Work on new Data Security issues" off, nothing here runs on its own.

use super::call::picked_provider;
use ou_ai::ai_context::{read_ai_context, AiContextRule};
use ou_ai::code_fix::rule_notes::StartedByRules;
use serde_json::Value;
use uuid::Uuid;

/// A kind of work (`DataSecurityAiWork`). Stored: never rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Work {
    /// What is wrong, what it puts at risk, how to fix it. It changes nothing.
    Analyze,
    /// Stop the data spreading while the cause is fixed.
    Contain,
    /// A pull request that fixes the cause in code.
    Fix,
    /// A verdict on a finding, an owner for a store, what the team's decisions say of its scans.
    Judge,
}

/// `DATA_SECURITY_AI_WORKS`: in the order a person reads them.
pub const WORKS: [Work; 4] = [Work::Analyze, Work::Contain, Work::Fix, Work::Judge];

impl Work {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Analyze => "Analyze",
            Self::Contain => "Contain",
            Self::Fix => "Fix",
            Self::Judge => "Judge",
        }
    }

    /// The AI rule column it is set in (`DATA_SECURITY_AI_WORK_COLUMN`).
    pub const fn column(self) -> &'static str {
        match self {
            Self::Analyze => "dataSecurityAnalyze",
            Self::Contain => "dataSecurityContain",
            Self::Fix => "dataSecurityFix",
            Self::Judge => "dataSecurityJudge",
        }
    }

    /// What a rule that says nothing of it does (`DATA_SECURITY_AI_RULE_DEFAULT_AUTONOMY`).
    pub const fn rule_default(self) -> Autonomy {
        match self {
            Self::Analyze => Autonomy::WithoutAsking,
            Self::Contain | Self::Fix | Self::Judge => Autonomy::Suggest,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Analyze => 0,
            Self::Contain => 1,
            Self::Fix => 2,
            Self::Judge => 3,
        }
    }
}

/// How far OneUptime AI goes with one kind of work (`DataSecurityAiAutonomy`). Stored on AI
/// rules: never rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autonomy {
    /// Not on its own. The buttons a person presses still work.
    Off,
    /// Proposed, for a person to approve or dismiss.
    Suggest,
    /// Done on its own, on the timeline, and undone with one press.
    WithoutAsking,
}

impl Autonomy {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Suggest => "Suggest",
            Self::WithoutAsking => "WithoutAsking",
        }
    }

    /// `isDataSecurityAiAutonomy`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Off" => Some(Self::Off),
            "Suggest" => Some(Self::Suggest),
            "WithoutAsking" => Some(Self::WithoutAsking),
            _ => None,
        }
    }
}

/// What the change a proposal makes is (`DataSecurityAiChangeSafety`). Stored on each proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeSafety {
    /// Changes nothing: an analysis.
    ReadOnly,
    /// Hides data in OneUptime only, undone by deleting what it made.
    MaskOnly,
    /// A pull request for review: nothing merges on its own.
    OpensPullRequest,
    /// A judgement OneUptime records, set back with one press.
    RecordsJudgement,
    /// Changes who can reach data.
    ChangesAccess,
    /// Deletes or drops data, or what holds it.
    Deletes,
    /// Pages or messages people.
    Pages,
    /// Changes who is told about a store: an owner, or an owner rule.
    ChangesWhoIsTold,
    /// Changes a cloud store's settings through its cloud connection.
    ChangesCloudSettings,
    /// Changes what the project's scans look for.
    ChangesWhatScansLookFor,
}

impl ChangeSafety {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "ReadOnly",
            Self::MaskOnly => "MaskOnly",
            Self::OpensPullRequest => "OpensPullRequest",
            Self::RecordsJudgement => "RecordsJudgement",
            Self::ChangesAccess => "ChangesAccess",
            Self::Deletes => "Deletes",
            Self::Pages => "Pages",
            Self::ChangesWhoIsTold => "ChangesWhoIsTold",
            Self::ChangesCloudSettings => "ChangesCloudSettings",
            Self::ChangesWhatScansLookFor => "ChangesWhatScansLookFor",
        }
    }

    /// `DATA_SECURITY_AI_ALWAYS_ASKS`: never made without asking, whatever a rule says.
    pub const fn always_asks(self) -> bool {
        matches!(
            self,
            Self::Deletes
                | Self::Pages
                | Self::ChangesWhoIsTold
                | Self::ChangesCloudSettings
                | Self::ChangesWhatScansLookFor
        )
    }

    /// `isRiskierDataSecurityAiChange`: two people approve one where the project asks for two.
    pub const fn is_riskier(self) -> bool {
        matches!(self, Self::ChangesAccess | Self::Deletes | Self::Pages)
    }

    /// Every one, in Node's order.
    pub const ALL: [Self; 10] = [
        Self::ReadOnly,
        Self::MaskOnly,
        Self::OpensPullRequest,
        Self::RecordsJudgement,
        Self::ChangesAccess,
        Self::Deletes,
        Self::Pages,
        Self::ChangesWhoIsTold,
        Self::ChangesCloudSettings,
        Self::ChangesWhatScansLookFor,
    ];

    /// The safety stored as `value`.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|safety| safety.as_str() == value)
    }
}

/// A kind of change OneUptime AI proposes (`DataSecurityAiProposalKind`). Stored: never rename
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalKind {
    /// The scrub rules that hide a telemetry issue's data type.
    ScrubTelemetry,
    /// Owners for one store that has none.
    SetStoreOwners,
    /// An owner rule for the fact several stores' owners rest on.
    CreateOwnerRule,
    /// One pull request that fixes a group of issues' cause.
    FixIssueGroupInCode,
    /// The response action that fixes a group's console-made stores.
    FixIssueGroupInCloud,
    /// OneUptime AI's Confirm verdicts on a store's findings.
    ConfirmFindings,
    /// A built-in data type every finding of which was marked not sensitive, turned off.
    TurnOffDataType,
    /// A location of a store every finding at which was marked not sensitive, left out.
    AddScanExclusion,
    /// A service's telemetry leaks, fixed in its code.
    FixTelemetryLeaksInCode,
    /// A data type of the company's own.
    AddDataType,
}

/// Every kind, in their order.
pub const PROPOSAL_KINDS: [ProposalKind; 10] = [
    ProposalKind::ScrubTelemetry,
    ProposalKind::SetStoreOwners,
    ProposalKind::CreateOwnerRule,
    ProposalKind::FixIssueGroupInCode,
    ProposalKind::FixIssueGroupInCloud,
    ProposalKind::ConfirmFindings,
    ProposalKind::TurnOffDataType,
    ProposalKind::AddScanExclusion,
    ProposalKind::FixTelemetryLeaksInCode,
    ProposalKind::AddDataType,
];

impl ProposalKind {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ScrubTelemetry => "ScrubTelemetry",
            Self::SetStoreOwners => "SetStoreOwners",
            Self::CreateOwnerRule => "CreateOwnerRule",
            Self::FixIssueGroupInCode => "FixIssueGroupInCode",
            Self::FixIssueGroupInCloud => "FixIssueGroupInCloud",
            Self::ConfirmFindings => "ConfirmFindings",
            Self::TurnOffDataType => "TurnOffDataType",
            Self::AddScanExclusion => "AddScanExclusion",
            Self::FixTelemetryLeaksInCode => "FixTelemetryLeaksInCode",
            Self::AddDataType => "AddDataType",
        }
    }

    /// The kind of work it is, whose autonomy decides it (`DATA_SECURITY_AI_PROPOSAL_KINDS`).
    pub const fn work(self) -> Work {
        match self {
            Self::ScrubTelemetry => Work::Contain,
            Self::FixIssueGroupInCode
            | Self::FixIssueGroupInCloud
            | Self::FixTelemetryLeaksInCode => Work::Fix,
            Self::SetStoreOwners
            | Self::CreateOwnerRule
            | Self::ConfirmFindings
            | Self::TurnOffDataType
            | Self::AddScanExclusion
            | Self::AddDataType => Work::Judge,
        }
    }

    /// What it changes, for what may run without asking.
    pub const fn safety(self) -> ChangeSafety {
        match self {
            Self::ScrubTelemetry => ChangeSafety::MaskOnly,
            Self::SetStoreOwners | Self::CreateOwnerRule => ChangeSafety::ChangesWhoIsTold,
            Self::FixIssueGroupInCode | Self::FixTelemetryLeaksInCode => {
                ChangeSafety::OpensPullRequest
            }
            Self::FixIssueGroupInCloud => ChangeSafety::ChangesCloudSettings,
            Self::ConfirmFindings | Self::AddDataType => ChangeSafety::RecordsJudgement,
            Self::TurnOffDataType | Self::AddScanExclusion => ChangeSafety::ChangesWhatScansLookFor,
        }
    }

    /// `isDataSecurityAiProposalKind`.
    pub fn parse(value: &str) -> Option<Self> {
        PROPOSAL_KINDS
            .iter()
            .copied()
            .find(|kind| kind.as_str() == value)
    }
}

/// Why a change OneUptime AI wanted to make on its own was proposed instead
/// (`DataSecurityAiAskReason`). Stored on the decision's entries: never rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskReason {
    /// The kind of work is set to Suggest.
    WorkAsksFirst,
    /// Deleting data and paging people always ask.
    AlwaysAsks,
    /// A change of access runs on its own only where a rule names it.
    NotNamedByRule,
    /// Out of the box, only a change that proves it is safe runs on its own.
    NotProvenSafe,
    /// Two people approve a riskier change in this project.
    TwoApprovals,
    /// OneUptime AI already made the most changes it may make in an hour.
    CircuitBreaker,
    /// The repository already holds as many open AI pull requests as it allows.
    AtPullRequestCap,
}

impl AskReason {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkAsksFirst => "WorkAsksFirst",
            Self::AlwaysAsks => "AlwaysAsks",
            Self::NotNamedByRule => "NotNamedByRule",
            Self::NotProvenSafe => "NotProvenSafe",
            Self::TwoApprovals => "TwoApprovals",
            Self::CircuitBreaker => "CircuitBreaker",
            Self::AtPullRequestCap => "AtPullRequestCap",
        }
    }
}

/// `DATA_SECURITY_AI_CHANGES_WITHOUT_ASKING_PER_HOUR`: the most changes made without asking in a
/// project in an hour; the circuit breaker proposes the rest.
pub const CHANGES_WITHOUT_ASKING_PER_HOUR: i64 = 10;

/// `DATA_SECURITY_AI_ISSUES_PER_STORE_PER_DAY`: the most issues of one store worked on in a day.
pub const ISSUES_PER_STORE_PER_DAY: i64 = 25;

/// `DATA_SECURITY_AI_ISSUES_PER_PROJECT_PER_DAY`: the most issues of one project worked on in a
/// day.
pub const ISSUES_PER_PROJECT_PER_DAY: i64 = 500;

/// What the decision reads off a Data Security AI rule that matched an issue
/// (`DataSecurityAiRuleFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleFacts {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The LLM provider it picks; empty for the project's own.
    pub llm_provider_id: String,
    /// Its notes, as stored.
    pub ai_context: String,
    /// Each kind of work's column, as stored, in [`WORKS`]' order.
    pub works: [Option<String>; 4],
}

/// `getDataSecurityAiRuleAutonomy`: a rule's answer for one kind of work - its column's, or the
/// rule's default for one it does not hold (a value no build wrote reads as the default too). An
/// answer the work does not offer reads as what it means there: an analysis a person would
/// approve is one that runs.
pub fn rule_autonomy(rule: &RuleFacts, work: Work) -> Autonomy {
    let Some(value) = rule.works[work.index()]
        .as_deref()
        .and_then(Autonomy::parse)
    else {
        return work.rule_default();
    };
    if work == Work::Analyze && value == Autonomy::Suggest {
        return Autonomy::WithoutAsking;
    }
    value
}

/// Why OneUptime AI does nothing at all with an issue (`DataSecurityAiSkip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// Enable AI is off.
    AiOff,
    /// "Work on new Data Security issues" is off.
    AutomaticOff,
    /// The rules could not be read: nothing is done that a rule may keep out.
    RulesUnreadable,
    /// The project has Data Security AI rules, and none matches the issue.
    NoMatchingRule,
}

/// What one kind of work comes to for an issue, and who decided it
/// (`DataSecurityAiWorkDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkDecision {
    /// How far it goes.
    pub autonomy: Autonomy,
    /// Decided by the project's defaults rather than by a rule.
    pub from_defaults: bool,
    /// The rule that decided it, when a rule did.
    pub rule_id: Option<String>,
    /// Its name.
    pub rule_name: Option<String>,
}

const OFF: WorkDecision = WorkDecision {
    autonomy: Autonomy::Off,
    from_defaults: false,
    rule_id: None,
    rule_name: None,
};

/// What OneUptime AI does with one issue (`DataSecurityAiPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Why nothing is done, or `None`.
    pub skip: Option<Skip>,
    /// Each kind of work, in [`WORKS`]' order.
    pub works: [WorkDecision; 4],
    /// The rules' pick of LLM provider: empty for the project's own.
    pub llm_provider_id: String,
    /// The matching rules, by name.
    pub rules: Vec<RuleFacts>,
}

impl Plan {
    /// What one kind of work comes to.
    pub fn work(&self, work: Work) -> &WorkDecision {
        &self.works[work.index()]
    }

    /// The rules that have one kind of work done.
    pub fn rules_of(&self, work: Work) -> WorkRules {
        let has_it_done = |rule: &&RuleFacts| rule_autonomy(rule, work) != Autonomy::Off;
        WorkRules {
            llm_provider_id: self.llm_provider_id.clone(),
            rules: self
                .rules
                .iter()
                .filter(has_it_done)
                .filter_map(|rule| {
                    Some(AiContextRule {
                        id: Uuid::parse_str(&rule.id).ok()?,
                        name: rule.name.clone(),
                        ai_context: rule.ai_context.clone(),
                    })
                })
                .collect(),
        }
    }

    fn nothing(skip: Skip) -> Self {
        Self {
            skip: Some(skip),
            works: [OFF, OFF, OFF, OFF],
            llm_provider_id: String::new(),
            rules: Vec::new(),
        }
    }
}

/// The AI rules that have a kind of work done, as the model calls and the fixes in code it takes
/// need them. Empty where no rule is set up, and where a person asks for the work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkRules {
    /// The LLM provider the matching rules pick; empty for the project's own.
    pub llm_provider_id: String,
    /// The rules, by name, with their notes.
    pub rules: Vec<AiContextRule>,
}

impl WorkRules {
    /// Whether any of the rules has notes.
    pub fn have_notes(&self) -> bool {
        let mut rules = self.rules.iter();
        rules.any(|rule| read_ai_context(Some(&rule.ai_context)).is_some())
    }

    /// The same rules, as they start a fix in code.
    pub fn starting(&self) -> StartedByRules {
        StartedByRules {
            llm_provider_id: picked_provider(&self.llm_provider_id),
            rule_ids: self.rules.iter().map(|rule| rule.id).collect(),
        }
    }
}

/// `DATA_SECURITY_AI_DEFAULT_ANALYZED_SEVERITIES`.
const DEFAULT_ANALYZED_SEVERITIES: [&str; 2] = ["Critical", "High"];

/// `getDefaultDataSecurityAiWork`: with no Data Security AI rule, analyze a Critical or High
/// issue, contain without asking where the action proves it is safe, and suggest the rest.
pub fn default_work(severity: Option<&str>) -> [WorkDecision; 4] {
    let decision = |autonomy| WorkDecision {
        autonomy,
        from_defaults: true,
        rule_id: None,
        rule_name: None,
    };
    let analyzes = severity.is_some_and(|severity| DEFAULT_ANALYZED_SEVERITIES.contains(&severity));
    [
        decision(if analyzes {
            Autonomy::WithoutAsking
        } else {
            Autonomy::Off
        }),
        decision(Autonomy::WithoutAsking),
        decision(Autonomy::Suggest),
        decision(Autonomy::Suggest),
    ]
}

/// `combine`: what the matching rules say of one kind of work - off when none turns it on, else
/// the careful answer: Suggest when any rule that turns it on asks first. The rule that decided is
/// the first by name that gave the winning answer.
fn combine(rules: &[RuleFacts], work: Work) -> WorkDecision {
    let on: Vec<(&RuleFacts, Autonomy)> = rules
        .iter()
        .map(|rule| (rule, rule_autonomy(rule, work)))
        .filter(|(_, autonomy)| *autonomy != Autonomy::Off)
        .collect();
    if on.is_empty() {
        return OFF;
    }
    let winning = if on
        .iter()
        .any(|(_, autonomy)| *autonomy == Autonomy::Suggest)
    {
        Autonomy::Suggest
    } else {
        Autonomy::WithoutAsking
    };
    let decided_by = on
        .iter()
        .find(|(_, autonomy)| *autonomy == winning)
        .map(|(rule, _)| *rule);
    WorkDecision {
        autonomy: winning,
        from_defaults: false,
        rule_id: decided_by
            .map(|rule| rule.id.clone())
            .filter(|id| !id.is_empty()),
        rule_name: decided_by
            .map(|rule| rule.name.clone())
            .filter(|name| !name.is_empty()),
    }
}

/// The project's Data Security AI rules, as the decision reads them: whether it has any enabled
/// one, and the enabled ones the issue matches, sorted by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RulesRead {
    /// Whether the project has any enabled rule.
    pub rules_set_up: bool,
    /// The ones that match.
    pub matching: Vec<RuleFacts>,
}

/// `decideDataSecurityAiWork`: what OneUptime AI does with one issue, from the project's two
/// switches and its Data Security AI rules - `None` when they could not be read.
pub fn decide_work(
    is_ai_enabled: bool,
    is_automatic_on: bool,
    rules: Option<RulesRead>,
    severity: Option<&str>,
) -> Plan {
    if !is_ai_enabled {
        return Plan::nothing(Skip::AiOff);
    }
    if !is_automatic_on {
        return Plan::nothing(Skip::AutomaticOff);
    }
    let Some(rules) = rules else {
        return Plan::nothing(Skip::RulesUnreadable);
    };
    if !rules.rules_set_up {
        return Plan {
            skip: None,
            works: default_work(severity),
            llm_provider_id: String::new(),
            rules: Vec::new(),
        };
    }
    let matching = rules.matching;
    if matching.is_empty() {
        return Plan::nothing(Skip::NoMatchingRule);
    }
    let llm_provider_id = matching
        .iter()
        .find(|rule| !rule.llm_provider_id.is_empty())
        .map(|rule| rule.llm_provider_id.clone())
        .unwrap_or_default();
    Plan {
        skip: None,
        works: WORKS.map(|work| combine(&matching, work)),
        llm_provider_id,
        rules: matching,
    }
}

/// Whether a change runs without asking, and why it is proposed instead when it is not
/// (`DataSecurityAiWithoutAskingVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WithoutAskingVerdict {
    /// Whether it runs without asking.
    pub run_without_asking: bool,
    /// Why it is proposed instead.
    pub ask_reason: Option<AskReason>,
}

/// The verdict for a fix that waits for a person for a reason of its own: nobody knows its
/// repository, or people hold its kind at Level 0 under AI Insights > Autonomy.
pub(super) const ASKS_A_PERSON: WithoutAskingVerdict = WithoutAskingVerdict {
    run_without_asking: false,
    ask_reason: None,
};

/// What the verdict reads of a change (the arguments of
/// `getDataSecurityAiWithoutAskingVerdict`).
#[derive(Debug, Clone, Copy)]
pub struct ChangeFacts<'a> {
    /// The kind of work's decision.
    pub work: &'a WorkDecision,
    /// What the change is.
    pub safety: ChangeSafety,
    /// The action proves it is safe enough to run out of the box.
    pub meets_default_conditions: bool,
    /// Whether it may run without asking at all.
    pub can_run_without_asking: bool,
    /// The deciding rule names this very action.
    pub is_named_by_rule: bool,
    /// `Project.requireTwoApprovalsForRiskierFixes`.
    pub require_two_approvals_for_riskier_changes: bool,
    /// Changes made without asking in the project in the last hour.
    pub changes_without_asking_this_hour: i64,
}

/// `getDataSecurityAiWithoutAskingVerdict`: the kind of work's autonomy, then what the change
/// is, then the project's two-approval rule and the hour's circuit breaker - the safest answer
/// winning at every step.
pub fn without_asking_verdict(change: &ChangeFacts<'_>) -> WithoutAskingVerdict {
    let ask = |reason| WithoutAskingVerdict {
        run_without_asking: false,
        ask_reason: Some(reason),
    };
    const RUN: WithoutAskingVerdict = WithoutAskingVerdict {
        run_without_asking: true,
        ask_reason: None,
    };
    if change.safety == ChangeSafety::ReadOnly {
        return if change.work.autonomy == Autonomy::Off {
            ask(AskReason::WorkAsksFirst)
        } else {
            RUN
        };
    }
    if change.work.autonomy != Autonomy::WithoutAsking {
        return ask(AskReason::WorkAsksFirst);
    }
    if !change.can_run_without_asking {
        return ask(AskReason::NotProvenSafe);
    }
    if change.safety.always_asks() {
        return ask(AskReason::AlwaysAsks);
    }
    if change.safety == ChangeSafety::ChangesAccess
        && (change.work.from_defaults || !change.is_named_by_rule)
    {
        return ask(AskReason::NotNamedByRule);
    }
    if change.work.from_defaults && !change.meets_default_conditions {
        return ask(AskReason::NotProvenSafe);
    }
    if change.require_two_approvals_for_riskier_changes && change.safety.is_riskier() {
        return ask(AskReason::TwoApprovals);
    }
    if change.changes_without_asking_this_hour >= CHANGES_WITHOUT_ASKING_PER_HOUR {
        return ask(AskReason::CircuitBreaker);
    }
    RUN
}

/// `readText` of a rule's value: a text, or what an id reads as.
pub fn read_rule_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str, works: [Option<&str>; 4]) -> RuleFacts {
        RuleFacts {
            id: format!("{name}-id"),
            name: name.to_string(),
            works: works.map(|work| work.map(str::to_string)),
            ..RuleFacts::default()
        }
    }

    #[test]
    fn with_no_rule_critical_and_high_issues_are_analyzed_and_the_rest_suggested() {
        let rules = Some(RulesRead::default());
        let plan = decide_work(true, true, rules.clone(), Some("High"));
        assert_eq!(plan.skip, None);
        assert_eq!(plan.work(Work::Analyze).autonomy, Autonomy::WithoutAsking);
        assert!(plan.work(Work::Analyze).from_defaults);
        assert_eq!(plan.work(Work::Contain).autonomy, Autonomy::WithoutAsking);
        assert_eq!(plan.work(Work::Fix).autonomy, Autonomy::Suggest);
        let plan = decide_work(true, true, rules, Some("Medium"));
        assert_eq!(plan.work(Work::Analyze).autonomy, Autonomy::Off);
    }

    #[test]
    fn the_switches_and_the_rules_say_why_nothing_is_done() {
        assert_eq!(decide_work(false, true, None, None).skip, Some(Skip::AiOff));
        assert_eq!(
            decide_work(true, false, None, None).skip,
            Some(Skip::AutomaticOff)
        );
        assert_eq!(
            decide_work(true, true, None, None).skip,
            Some(Skip::RulesUnreadable)
        );
        let none_match = RulesRead {
            rules_set_up: true,
            matching: Vec::new(),
        };
        assert_eq!(
            decide_work(true, true, Some(none_match), None).skip,
            Some(Skip::NoMatchingRule)
        );
    }

    #[test]
    fn the_careful_answer_wins_and_names_the_rule_that_gave_it() {
        let mut picking = rule(
            "a",
            [None, Some("WithoutAsking"), Some("Off"), Some("bogus")],
        );
        picking.llm_provider_id = "provider".to_string();
        let rules = RulesRead {
            rules_set_up: true,
            matching: vec![
                picking,
                rule(
                    "b",
                    [Some("Suggest"), Some("Suggest"), Some("Off"), Some("Off")],
                ),
            ],
        };
        let plan = decide_work(true, true, Some(rules), Some("Low"));
        // An analysis a person would approve is one that runs.
        assert_eq!(plan.work(Work::Analyze).autonomy, Autonomy::WithoutAsking);
        assert_eq!(plan.work(Work::Analyze).rule_name.as_deref(), Some("a"));
        assert_eq!(plan.work(Work::Contain).autonomy, Autonomy::Suggest);
        assert_eq!(plan.work(Work::Contain).rule_name.as_deref(), Some("b"));
        assert_eq!(plan.work(Work::Fix).autonomy, Autonomy::Off);
        // A value no build wrote reads as the rule's default.
        assert_eq!(plan.work(Work::Judge).autonomy, Autonomy::Suggest);
        assert_eq!(plan.llm_provider_id, "provider");
    }

    /// A rule's notes are for the work it has done: another's is not its own.
    #[test]
    fn a_kind_of_work_reads_the_notes_of_the_rules_that_have_it_done() {
        let of = |id: u128, ai_context: &str, works| RuleFacts {
            id: Uuid::from_u128(id).to_string(),
            ai_context: ai_context.to_string(),
            ..rule(&format!("rule {id}"), works)
        };
        let provider = Uuid::from_u128(9);
        let mut contains_and_fixes = of(
            1,
            " ",
            [
                Some("Off"),
                Some("Suggest"),
                Some("WithoutAsking"),
                Some("Off"),
            ],
        );
        contains_and_fixes.llm_provider_id = provider.to_string();
        let analyzes = of(
            2,
            "Ada owns it.",
            [Some("WithoutAsking"), Some("Off"), Some("Off"), Some("Off")],
        );
        let plan = decide_work(
            true,
            true,
            Some(RulesRead {
                rules_set_up: true,
                matching: vec![contains_and_fixes, analyzes],
            }),
            None,
        );
        let analyze = plan.rules_of(Work::Analyze);
        assert_eq!(
            analyze.rules,
            [AiContextRule {
                id: Uuid::from_u128(2),
                name: "rule 2".to_string(),
                ai_context: "Ada owns it.".to_string(),
            }]
        );
        assert!(analyze.have_notes());
        assert_eq!(analyze.llm_provider_id, provider.to_string());
        // Notes of spaces only are none.
        assert!(!plan.rules_of(Work::Contain).have_notes());
        assert_eq!(
            plan.rules_of(Work::Fix).starting(),
            StartedByRules {
                llm_provider_id: Some(provider),
                rule_ids: vec![Uuid::from_u128(1)],
            }
        );
        assert!(plan.rules_of(Work::Judge).rules.is_empty());
        // With no rule set up, or none that matches, no rule has anything done.
        let defaults = decide_work(true, true, Some(RulesRead::default()), Some("High"));
        assert_eq!(defaults.rules_of(Work::Analyze), WorkRules::default());
        assert_eq!(WorkRules::default().starting(), StartedByRules::default());
    }

    #[test]
    fn a_change_runs_without_asking_only_where_everything_lets_it() {
        let rule_said = WorkDecision {
            autonomy: Autonomy::WithoutAsking,
            from_defaults: false,
            rule_id: None,
            rule_name: None,
        };
        let change = ChangeFacts {
            work: &rule_said,
            safety: ChangeSafety::OpensPullRequest,
            meets_default_conditions: false,
            can_run_without_asking: true,
            is_named_by_rule: false,
            require_two_approvals_for_riskier_changes: false,
            changes_without_asking_this_hour: 0,
        };
        assert!(without_asking_verdict(&change).run_without_asking);
        let ask = |change: ChangeFacts<'_>| without_asking_verdict(&change).ask_reason;
        assert_eq!(
            ask(ChangeFacts {
                safety: ChangeSafety::ChangesWhoIsTold,
                ..change
            }),
            Some(AskReason::AlwaysAsks)
        );
        assert_eq!(
            ask(ChangeFacts {
                safety: ChangeSafety::ChangesAccess,
                ..change
            }),
            Some(AskReason::NotNamedByRule)
        );
        assert_eq!(
            ask(ChangeFacts {
                changes_without_asking_this_hour: 10,
                ..change
            }),
            Some(AskReason::CircuitBreaker)
        );
        assert_eq!(
            ask(ChangeFacts {
                can_run_without_asking: false,
                ..change
            }),
            Some(AskReason::NotProvenSafe)
        );
    }
}
