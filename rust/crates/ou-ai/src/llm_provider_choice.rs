//! Which LLM provider the work an AI rule starts uses (Node's `Types/AI/LlmProviderChoice` and
//! `Server/Utils/AI/LlmProviderChoice`).
//!
//! Every AI rule may pick an LLM provider: one of the project's own, or a global one. What the
//! rule starts uses, in this order:
//!
//! 1. the provider the rule picks ([`LlmProviderSource::RulePick`]);
//! 2. else the project's default provider ([`LlmProviderSource::ProjectDefault`]);
//! 3. else the global provider ([`LlmProviderSource::Global`]), the order the project's AI has
//!    always used with no rule at all.
//!
//! A pick that cannot be used falls back down that list, and the run says so in its activity
//! ([`LlmProviderActivity`]):
//!
//! - [`LlmProviderFallbackReason::Unavailable`]: the provider was deleted, or is no longer one
//!   the project may use (a global provider an administrator stopped sharing);
//! - [`LlmProviderFallbackReason::CreditsUsedUp`]: a global provider paid for with the
//!   project's AI credits, and they are used up with nothing to refill them;
//! - [`LlmProviderFallbackReason::SpendLimitReached`]: the project's daily AI spend limit stops
//!   the AI that the AI credits pay for.
//!
//! The last two stop only providers the AI credits pay for, so a pick they stop falls back to the
//! project's own default provider alone, which they never stop. With no such default the pick
//! stays, and the run is refused for what stops it, as it would have been without the rule.
//!
//! A run no rule picked a provider for reads and says nothing more: each of its calls resolves
//! the project's provider, as it always has.

use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::store::LlmProviderRecord;

/// Where the provider a run uses comes from (`LlmProviderSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum LlmProviderSource {
    /// The provider the rule that started the run picks.
    RulePick,
    /// The project's default provider (`LlmProvider.isDefault`).
    ProjectDefault,
    /// A global provider, shared with every project.
    Global,
}

/// Why the provider a rule picks could not be used (`LlmProviderFallbackReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum LlmProviderFallbackReason {
    /// Deleted, or no longer one the project may use.
    Unavailable,
    /// Paid for with AI credits, which are used up.
    CreditsUsedUp,
    /// The project's daily AI spend limit stops the AI credits it uses.
    SpendLimitReached,
}

/// A provider the decision may choose: one the project may use (`LlmProviderCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmProviderCandidate {
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Whether it is a global provider, shared with every project, rather than the project's own.
    pub is_global: bool,
}

impl LlmProviderCandidate {
    /// The candidate a provider's row is.
    pub fn of(provider: &LlmProviderRecord) -> Self {
        Self {
            id: provider.id,
            name: provider.name.clone().unwrap_or_default(),
            is_global: provider.is_global_llm,
        }
    }
}

/// The provider a run uses, and why (`LlmProviderDecision`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LlmProviderDecision {
    /// The provider to use; `None` when the project has none it may use.
    pub provider: Option<LlmProviderCandidate>,
    /// Where it comes from; `None` with no provider.
    pub source: Option<LlmProviderSource>,
    /// Set when the rule picked a provider that could not be used.
    pub fallback_reason: Option<LlmProviderFallbackReason>,
}

/// What [`decide_llm_provider`] decides from.
#[derive(Debug, Clone, Copy, Default)]
pub struct LlmProviderOptions<'a> {
    /// The rule's pick, as stored; `None` for none.
    pub picked_provider_id: Option<Uuid>,
    /// The pick as it was read: `None` when nothing the project may use answers to the id.
    pub picked_provider: Option<&'a LlmProviderCandidate>,
    /// What stops the pick from running now, though it is there.
    pub picked_provider_blocker: Option<LlmProviderFallbackReason>,
    /// The project's own default provider.
    pub project_default: Option<&'a LlmProviderCandidate>,
    /// The global provider.
    pub global_provider: Option<&'a LlmProviderCandidate>,
}

/// The provider a run uses, from the rule's pick and what the project has
/// (`decideLlmProvider`).
pub fn decide_llm_provider(options: &LlmProviderOptions<'_>) -> LlmProviderDecision {
    let fall_back = |fallback_reason: Option<LlmProviderFallbackReason>| {
        if let Some(provider) = options.project_default {
            return LlmProviderDecision {
                provider: Some(provider.clone()),
                source: Some(LlmProviderSource::ProjectDefault),
                fallback_reason,
            };
        }
        if let Some(provider) = options.global_provider {
            return LlmProviderDecision {
                provider: Some(provider.clone()),
                source: Some(LlmProviderSource::Global),
                fallback_reason,
            };
        }
        LlmProviderDecision {
            provider: None,
            source: None,
            fallback_reason,
        }
    };
    let Some(picked_provider_id) = options.picked_provider_id else {
        return fall_back(None);
    };
    let Some(picked) = options
        .picked_provider
        .filter(|picked| picked.id == picked_provider_id)
    else {
        return fall_back(Some(LlmProviderFallbackReason::Unavailable));
    };
    let as_picked = LlmProviderDecision {
        provider: Some(picked.clone()),
        source: Some(LlmProviderSource::RulePick),
        fallback_reason: None,
    };
    let Some(blocker) = options.picked_provider_blocker else {
        return as_picked;
    };
    // What stops the pick is what the AI credits pay for: only the project's own default helps,
    // which they never pay for. The global provider would be stopped the same way.
    match options.project_default {
        Some(default) if !default.is_global && default.id != picked_provider_id => {
            LlmProviderDecision {
                provider: Some(default.clone()),
                source: Some(LlmProviderSource::ProjectDefault),
                fallback_reason: Some(blocker),
            }
        }
        // Nothing better: the pick stays, and the run is refused for what stops it.
        _ => as_picked,
    }
}

/// What a run says about its provider, in its activity, when a rule picked one: the provider it
/// used, or why it used another (`LlmProviderActivity`). The Dashboard says it in the reader's
/// language from these keys.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmProviderActivity {
    /// Where the provider used comes from; absent when there was none to use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<LlmProviderSource>,
    /// The provider used, by name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    /// Why the rule's pick was not used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<LlmProviderFallbackReason>,
}

impl LlmProviderActivity {
    /// The activity for `decision`, or `None` when no rule picked a provider
    /// (`getLlmProviderActivity`).
    pub fn of(picked_provider_id: Option<Uuid>, decision: &LlmProviderDecision) -> Option<Self> {
        picked_provider_id?;
        let mut activity = Self::default();
        if let (Some(provider), Some(source)) = (&decision.provider, decision.source) {
            activity.source = Some(source);
            activity.provider_name = Some(provider.name.clone());
        }
        activity.fallback_reason = decision.fallback_reason;
        Some(activity)
    }

    /// Whether it is a warning: the rule's pick was not used (`isLlmProviderActivityWarning`).
    pub fn is_warning(&self) -> bool {
        self.fallback_reason.is_some() || self.source.is_none()
    }

    /// Which of [`ACTIVITY_TEMPLATES`] says it (`getLlmProviderActivityTemplate`).
    pub fn template(&self) -> &'static str {
        let templates = &ACTIVITY_TEMPLATES;
        let has_provider = self.provider_name.is_some();
        let Some(source) = self.source.filter(|_| has_provider) else {
            return templates.unavailable_to_none;
        };
        match self.fallback_reason {
            Some(LlmProviderFallbackReason::Unavailable) => {
                if source == LlmProviderSource::Global {
                    templates.unavailable_to_global
                } else {
                    templates.unavailable_to_project_default
                }
            }
            Some(LlmProviderFallbackReason::CreditsUsedUp) => templates.credits_used_up,
            Some(LlmProviderFallbackReason::SpendLimitReached) => templates.spend_limit_reached,
            None => templates.rule_pick,
        }
    }

    /// The run's line in English, its slot filled (`describeLlmProviderActivityInEnglish`).
    pub fn describe_in_english(&self) -> String {
        self.template()
            .replace("{{provider}}", self.provider_name.as_deref().unwrap_or(""))
    }

    /// The `ProgressLog` event's result summary that records it (`getActivityEventSummary`):
    /// the English as its message, and the activity, which the Dashboard says in the reader's
    /// language.
    pub fn event_summary(&self) -> Value {
        json!({
            "message": self.describe_in_english(),
            "severity": if self.is_warning() { "Warning" } else { "Info" },
            "llmProvider": self,
        })
    }
}

/// The run's lines in English, each with its `{{provider}}` slot
/// (`LLM_PROVIDER_ACTIVITY_TEMPLATES`): the Dashboard looks the same words up.
#[derive(Debug, Clone, Copy)]
pub struct ActivityTemplates {
    /// The rule's pick was used.
    pub rule_pick: &'static str,
    /// The pick is gone; the project's default was used.
    pub unavailable_to_project_default: &'static str,
    /// The pick is gone; the global provider was used.
    pub unavailable_to_global: &'static str,
    /// The pick is gone, and there is nothing else.
    pub unavailable_to_none: &'static str,
    /// The pick runs on AI credits, which are used up.
    pub credits_used_up: &'static str,
    /// The daily AI spend limit stops the pick.
    pub spend_limit_reached: &'static str,
}

/// The run's lines in English.
pub const ACTIVITY_TEMPLATES: ActivityTemplates = ActivityTemplates {
    rule_pick: "Using {{provider}}, the rule's LLM provider",
    unavailable_to_project_default: "Using {{provider}}, the project's default LLM provider, because the rule's provider is no longer available",
    unavailable_to_global: "Using {{provider}}, the global LLM provider, because the rule's provider is no longer available",
    unavailable_to_none: "The rule's LLM provider is no longer available, and there is no other to use",
    credits_used_up: "Using {{provider}}, the project's default LLM provider, because the rule's provider runs on AI credits, which are used up",
    spend_limit_reached: "Using {{provider}}, the project's default LLM provider, because the daily AI spend limit stops the rule's provider",
};

/// The provider for work a rule starts, from the rule's pick (`RuleLlmProviderChoice`).
#[derive(Debug, Clone, Default)]
pub struct RuleLlmProviderChoice {
    /// The decision.
    pub decision: LlmProviderDecision,
    /// The rule's pick, as recorded; `None` for none.
    pub picked_provider_id: Option<Uuid>,
    /// What to hand every LLM call of the work: the rule's pick when it is used. `None`
    /// otherwise: each call then resolves the project's default, else the global provider,
    /// itself, exactly as without a rule.
    pub llm_provider_id: Option<Uuid>,
    /// The provider decided, as read; `None` when nothing was read.
    pub provider_row: Option<LlmProviderRecord>,
    /// What the run's activity says; `None` when no rule picked a provider.
    pub activity: Option<LlmProviderActivity>,
}

impl RuleLlmProviderChoice {
    /// Work no rule picked a provider for: nothing to decide or say.
    pub fn no_pick() -> Self {
        Self::default()
    }

    /// The pick handed to every call as it is, for a [`crate::ProjectLlm`] that decides
    /// nothing: each call falls back from a pick it cannot use, and nothing is said.
    pub fn as_picked(picked_provider_id: Option<Uuid>) -> Self {
        Self {
            picked_provider_id,
            llm_provider_id: picked_provider_id,
            ..Self::default()
        }
    }

    /// The choice `decision` makes of the rule's pick, with the rows it was decided from
    /// (`toChoice`).
    pub fn decided(
        picked_provider_id: Option<Uuid>,
        decision: LlmProviderDecision,
        rows: &[Option<&LlmProviderRecord>],
    ) -> Self {
        let decided_id = decision.provider.as_ref().map(|provider| provider.id);
        let provider_row = decided_id.and_then(|id| {
            rows.iter()
                .flatten()
                .find(|row| row.id == id)
                .copied()
                .cloned()
        });
        let llm_provider_id =
            decided_id.filter(|_| decision.source == Some(LlmProviderSource::RulePick));
        let activity = LlmProviderActivity::of(picked_provider_id, &decision);
        Self {
            decision,
            picked_provider_id,
            llm_provider_id,
            provider_row,
            activity,
        }
    }

    /// The `ProgressLog` event's result summary a run records for its choice, or `None` when no
    /// rule picked a provider (`getEventSummary`).
    pub fn event_summary(&self) -> Option<Value> {
        self.activity
            .as_ref()
            .map(LlmProviderActivity::event_summary)
    }

    /// What a run says when its rule's pick was not used and the provider it did use, `used`,
    /// was resolved some other way, as a coding agent's run resolves it
    /// (`getFallbackActivity`).
    pub fn fallback_activity(
        &self,
        used: Option<&LlmProviderRecord>,
    ) -> Option<LlmProviderActivity> {
        let activity = self.activity.clone()?;
        let Some(fallback_reason) = self.decision.fallback_reason else {
            return Some(activity);
        };
        Some(LlmProviderActivity {
            source: used.map(|provider| {
                if provider.is_global_llm {
                    LlmProviderSource::Global
                } else {
                    LlmProviderSource::ProjectDefault
                }
            }),
            provider_name: used.map(|provider| provider.name.clone().unwrap_or_default()),
            fallback_reason: Some(fallback_reason),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(name: &str, is_global: bool) -> LlmProviderCandidate {
        LlmProviderCandidate {
            id: Uuid::new_v4(),
            name: name.to_string(),
            is_global,
        }
    }

    #[test]
    fn with_no_pick_the_project_default_then_the_global_provider_is_used() {
        let default = candidate("Team OpenAI", false);
        let global = candidate("OneUptime AI", true);
        let decision = decide_llm_provider(&LlmProviderOptions {
            project_default: Some(&default),
            global_provider: Some(&global),
            ..LlmProviderOptions::default()
        });
        assert_eq!(decision.provider, Some(default));
        assert_eq!(decision.source, Some(LlmProviderSource::ProjectDefault));
        assert_eq!(decision.fallback_reason, None);
        let decision = decide_llm_provider(&LlmProviderOptions {
            global_provider: Some(&global),
            ..LlmProviderOptions::default()
        });
        assert_eq!(decision.source, Some(LlmProviderSource::Global));
        assert_eq!(
            LlmProviderActivity::of(None, &decision),
            None,
            "a run no rule picked a provider for says nothing"
        );
    }

    #[test]
    fn a_pick_that_is_gone_falls_back_and_says_so() {
        let default = candidate("Team OpenAI", false);
        let global = candidate("OneUptime AI", true);
        let gone = Uuid::new_v4();
        let decision = decide_llm_provider(&LlmProviderOptions {
            picked_provider_id: Some(gone),
            project_default: Some(&default),
            global_provider: Some(&global),
            ..LlmProviderOptions::default()
        });
        assert_eq!(decision.source, Some(LlmProviderSource::ProjectDefault));
        assert_eq!(
            decision.fallback_reason,
            Some(LlmProviderFallbackReason::Unavailable)
        );
        let activity = LlmProviderActivity::of(Some(gone), &decision).unwrap_or_default();
        assert!(activity.is_warning());
        assert_eq!(
            activity.describe_in_english(),
            "Using Team OpenAI, the project's default LLM provider, because the rule's provider is no longer available"
        );

        let decision = decide_llm_provider(&LlmProviderOptions {
            picked_provider_id: Some(gone),
            global_provider: Some(&global),
            ..LlmProviderOptions::default()
        });
        let activity = LlmProviderActivity::of(Some(gone), &decision).unwrap_or_default();
        assert_eq!(
            activity.describe_in_english(),
            "Using OneUptime AI, the global LLM provider, because the rule's provider is no longer available"
        );

        let decision = decide_llm_provider(&LlmProviderOptions {
            picked_provider_id: Some(gone),
            ..LlmProviderOptions::default()
        });
        let activity = LlmProviderActivity::of(Some(gone), &decision).unwrap_or_default();
        assert_eq!(
            activity.describe_in_english(),
            "The rule's LLM provider is no longer available, and there is no other to use"
        );
        assert_eq!(
            activity.event_summary(),
            json!({
                "message": "The rule's LLM provider is no longer available, and there is no other to use",
                "severity": "Warning",
                "llmProvider": { "fallbackReason": "Unavailable" }
            })
        );
    }

    #[test]
    fn a_pick_that_can_run_is_used_and_said_as_information() {
        let picked = candidate("Claude for incidents", false);
        let default = candidate("Team OpenAI", false);
        let decision = decide_llm_provider(&LlmProviderOptions {
            picked_provider_id: Some(picked.id),
            picked_provider: Some(&picked),
            project_default: Some(&default),
            ..LlmProviderOptions::default()
        });
        assert_eq!(decision.provider, Some(picked.clone()));
        assert_eq!(decision.source, Some(LlmProviderSource::RulePick));
        let activity = LlmProviderActivity::of(Some(picked.id), &decision).unwrap_or_default();
        assert_eq!(
            activity.event_summary(),
            json!({
                "message": "Using Claude for incidents, the rule's LLM provider",
                "severity": "Info",
                "llmProvider": { "source": "RulePick", "providerName": "Claude for incidents" }
            })
        );
    }

    #[test]
    fn a_pick_the_credits_stop_falls_back_only_to_the_projects_own_default() {
        let picked = candidate("OneUptime AI", true);
        let own = candidate("Team OpenAI", false);
        for (blocker, line) in [
            (
                LlmProviderFallbackReason::CreditsUsedUp,
                "Using Team OpenAI, the project's default LLM provider, because the rule's provider runs on AI credits, which are used up",
            ),
            (
                LlmProviderFallbackReason::SpendLimitReached,
                "Using Team OpenAI, the project's default LLM provider, because the daily AI spend limit stops the rule's provider",
            ),
        ] {
            let decision = decide_llm_provider(&LlmProviderOptions {
                picked_provider_id: Some(picked.id),
                picked_provider: Some(&picked),
                picked_provider_blocker: Some(blocker),
                project_default: Some(&own),
                ..LlmProviderOptions::default()
            });
            assert_eq!(decision.provider, Some(own.clone()));
            assert_eq!(decision.fallback_reason, Some(blocker));
            let activity =
                LlmProviderActivity::of(Some(picked.id), &decision).unwrap_or_default();
            assert_eq!(activity.describe_in_english(), line);
        }
        // A global default would be stopped the same way: the pick stays, and is refused.
        let other_global = candidate("Another global", true);
        let decision = decide_llm_provider(&LlmProviderOptions {
            picked_provider_id: Some(picked.id),
            picked_provider: Some(&picked),
            picked_provider_blocker: Some(LlmProviderFallbackReason::CreditsUsedUp),
            project_default: Some(&other_global),
            ..LlmProviderOptions::default()
        });
        assert_eq!(decision.provider, Some(picked.clone()));
        assert_eq!(decision.source, Some(LlmProviderSource::RulePick));
        assert_eq!(decision.fallback_reason, None);
    }

    #[test]
    fn only_a_pick_that_is_used_is_handed_to_the_calls() {
        let picked = LlmProviderRecord {
            id: Uuid::new_v4(),
            name: Some("OneUptime AI".to_string()),
            is_global_llm: true,
            ..LlmProviderRecord::default()
        };
        let own = LlmProviderRecord {
            id: Uuid::new_v4(),
            name: Some("Team OpenAI".to_string()),
            project_id: Some(Uuid::new_v4()),
            is_default: true,
            ..LlmProviderRecord::default()
        };
        let used = RuleLlmProviderChoice::decided(
            Some(picked.id),
            decide_llm_provider(&LlmProviderOptions {
                picked_provider_id: Some(picked.id),
                picked_provider: Some(&LlmProviderCandidate::of(&picked)),
                ..LlmProviderOptions::default()
            }),
            &[Some(&picked), None],
        );
        assert_eq!(used.llm_provider_id, Some(picked.id));
        assert_eq!(used.provider_row.map(|row| row.id), Some(picked.id));

        let fallen_back = RuleLlmProviderChoice::decided(
            Some(picked.id),
            decide_llm_provider(&LlmProviderOptions {
                picked_provider_id: Some(picked.id),
                picked_provider: Some(&LlmProviderCandidate::of(&picked)),
                picked_provider_blocker: Some(LlmProviderFallbackReason::CreditsUsedUp),
                project_default: Some(&LlmProviderCandidate::of(&own)),
                ..LlmProviderOptions::default()
            }),
            &[Some(&picked), Some(&own)],
        );
        assert_eq!(fallen_back.llm_provider_id, None);
        assert_eq!(fallen_back.provider_row.map(|row| row.id), Some(own.id));
        assert!(RuleLlmProviderChoice::no_pick().event_summary().is_none());
    }

    #[test]
    fn a_coding_agents_run_names_the_provider_it_was_given() {
        let gone = Uuid::new_v4();
        let choice = RuleLlmProviderChoice::decided(
            Some(gone),
            decide_llm_provider(&LlmProviderOptions {
                picked_provider_id: Some(gone),
                ..LlmProviderOptions::default()
            }),
            &[],
        );
        let used = LlmProviderRecord {
            id: Uuid::new_v4(),
            name: Some("Team Anthropic".to_string()),
            project_id: Some(Uuid::new_v4()),
            ..LlmProviderRecord::default()
        };
        let activity = choice.fallback_activity(Some(&used)).unwrap_or_default();
        assert_eq!(
            activity.describe_in_english(),
            "Using Team Anthropic, the project's default LLM provider, because the rule's provider is no longer available"
        );
        assert_eq!(
            RuleLlmProviderChoice::no_pick().fallback_activity(Some(&used)),
            None
        );
    }
}
