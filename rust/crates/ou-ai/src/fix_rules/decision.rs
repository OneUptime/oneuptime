//! What a decision says of each way to fix an incident or an alert (Node's
//! `AutoRemediationDecision`): what OneUptime AI started, or why it started nothing. The record's
//! card makes one sentence of each entry in its reader's language, so an entry holds a reason and
//! the names its sentence needs. The card leaves out an entry that it does not know: the names
//! here are those of `packages/Common/Types/AutoRemediation/AutoRemediationDecision.ts`.

use serde_json::{json, Map, Value};

use super::Rule;
use crate::auto_remediation::target_access::AiAccessGap;

/// Makes [`Reason`] of the reasons each lane of a decision gives.
macro_rules! reasons {
    ($($lane:ident { $($(#[$about:meta])* $reason:ident,)+ })+) => {
        /// What was started, or why nothing was (`AutoRemediationDecisionReason`).
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(super) enum Reason {
            $($($(#[$about])* $reason,)+)+
        }

        impl Reason {
            #[cfg(test)]
            const ALL: &'static [Self] = &[$($(Self::$reason,)+)+];

            /// The way to fix the record that it speaks of (`AutoRemediationDecisionLane`).
            const fn lane(self) -> &'static str {
                match self {
                    $($(Self::$reason)|+ => stringify!($lane),)+
                }
            }

            const fn name(self) -> &'static str {
                match self {
                    $($(Self::$reason => stringify!($reason),)+)+
                }
            }
        }
    };
}

reasons! {
    Project {
        EnableAiOff,
        RemediationOff,
        SuggestionLimitReached,
        /// An error stopped it; what the entries before it say was done.
        EvaluationFailed,
        AiPickingRunbook,
        AiRunbookPickNotStarted,
        AiFixingThroughMcpServers,
        AiMcpFixNotStarted,
    }
    KubernetesCluster {
        ClusterNoneLinked,
        ClusterLookupFailed,
        /// A round on another resource fixes the record already.
        ClusterSkippedForResourceRound,
        ClusterFixesOff,
        /// Fixes are on, and its gaps say what is missing.
        ClusterNotReady,
        ClusterAlreadyHasRound,
        ClusterRoundStarted,
        ClusterRoundNotStarted,
        ClusterSkippedLimit,
    }
    Resource {
        /// A round on a cluster was started now.
        ResourceSkippedForClusterRound,
        /// A round was started when the rules were applied before.
        ResourceSkippedForOtherRound,
        ResourceSkippedLimit,
        ResourceLookupFailed,
        ResourceNoneLinked,
        ResourceFixesOff,
        /// Fixes are on, and its gaps say what is missing.
        ResourceNotReady,
        ResourceRoundStarted,
        ResourceRoundNotStarted,
        /// It is ready, and another one got the record's round.
        ResourceNotChosen,
    }
    Rule {
        RulesSkippedLimit,
        RuleAlreadyProposed,
        RuleSkippedNoLlmProvider,
        RuleAiComposingCommands,
        RuleAiPickingRunbook,
        RuleAiRunNotStarted,
        RuleRunbookProposed,
        RuleRunbookProposedByCircuitBreaker,
        RuleRunbookStarted,
        RuleRunbookNotStarted,
        RuleHasNoRunbooks,
        RuleSkippedLimit,
        NotMatchedByAnyRule,
        MatchedRulesDoNotFix,
        NoAiFixRuleMatched,
        RuleMatchedAiFix,
        RuleMatchedAiFixAsks,
        RuleAiFixingThroughMcpServers,
    }
}

/// An entry of a decision (`AutoRemediationDecisionEntry`): `reason`, of the record as a whole.
pub(super) fn entry(reason: Reason) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("lane".to_string(), json!(reason.lane()));
    entry.insert("reason".to_string(), json!(reason.name()));
    entry
}

impl Rule {
    /// `reason`, of this rule.
    pub(super) fn entry(&self, reason: Reason) -> Map<String, Value> {
        let mut entry = entry(reason);
        entry.insert("ruleId".to_string(), json!(self.id.to_string()));
        entry.insert("ruleName".to_string(), json!(self.name));
        entry
    }
}

/// What keeps OneUptime AI from fixing a cluster or a resource, as the page of its AI agent says
/// it (`getClusterRemediationGaps`, `getResourceRemediationGaps`).
pub(super) fn what_blocks_fixes(gaps: &[AiAccessGap]) -> Value {
    let blocking = gaps.iter().filter(|gap| gap.blocks_remediation());
    let said = blocking.map(|gap| {
        let mut said = Map::new();
        for (field, words) in [
            ("code", gap.code),
            ("title", gap.title.as_str()),
            ("description", gap.description.as_str()),
            ("nextStep", gap.next_step.as_str()),
        ] {
            if !words.is_empty() {
                said.insert(field.to_string(), json!(words));
            }
        }
        Value::Object(said)
    });
    Value::Array(said.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the card reads.
    const CARD: &str = include_str!(
        "../../../../../packages/Common/Types/AutoRemediation/AutoRemediationDecision.ts"
    );

    /// The names of the enum `name` of [`CARD`].
    fn names_of(name: &str) -> Vec<&'static str> {
        let (_, after) = CARD
            .split_once(&format!("export enum {name} {{"))
            .unwrap_or_default();
        let (within, _) = after.split_once("\n}").unwrap_or_default();
        within
            .lines()
            .filter_map(|line| line.trim().strip_suffix("\","))
            .filter_map(|line| line.split_once(" = \""))
            .map(|(_, name)| name)
            .collect()
    }

    #[test]
    fn the_card_reads_every_reason_a_decision_gives() {
        let (lanes, reasons) = (
            names_of("AutoRemediationDecisionLane"),
            names_of("AutoRemediationDecisionReason"),
        );
        for reason in Reason::ALL {
            assert!(lanes.contains(&reason.lane()), "{reason:?}");
            assert!(reasons.contains(&reason.name()), "{reason:?}");
        }
        // Of those it reads, the ones that only decisions of older versions give.
        let given: Vec<&str> = Reason::ALL.iter().map(|reason| reason.name()).collect();
        let mut older = reasons;
        older.retain(|reason| !given.contains(reason));
        assert_eq!(older, ["NoRulesConfigured", "NoRuleMatched"]);
    }
}
