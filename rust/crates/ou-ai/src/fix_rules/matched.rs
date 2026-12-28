//! What a project's AI rules say of one incident or alert: which of them match it, which of those
//! leave its fix to OneUptime AI, and what a fix may use that they let start.
//!
//! A fix that one rule makes keeps to that rule: a runbook OneUptime AI picks, commands on the
//! rule's Runner, changes through MCP servers. A fix through the AI agent on a Kubernetes cluster,
//! or on another resource, is no single rule's: every matching rule that leaves the fix to
//! OneUptime AI lets it start. It keeps to all of them together, in its first round and in every
//! later one.

use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY};
use ou_model_hooks::rule_evaluation::RuleEvaluation;
use sqlx::PgPool;

use super::{FixKind, Rule};
use crate::ai_context::AiContextRule;
use crate::ai_rules::{mcp_servers_named, repositories_named, RuleEntity, RuleSubject};
use crate::auto_remediation::suggestion::{Subject, Suggestion};
use crate::external_mcp::toolkit::McpServerAllowance;

/// The project's enabled rules about one kind of record, as they stand to one of them.
pub(super) struct MatchedRules {
    /// How many there are. With none, OneUptime AI fixes every record.
    pub(super) checked: usize,
    /// Those that match the record, by name.
    pub(super) matching: Vec<Rule>,
    /// Those that may match it: their patterns gave no answer.
    left_out: Vec<Rule>,
}

impl MatchedRules {
    /// The rules as they stand to `subject` now.
    pub(super) async fn of(pool: &PgPool, subject: &RuleSubject) -> Result<Self, String> {
        let rules = Rule::of_project(pool, subject.project_id, subject.entity).await?;
        let evaluation = RuleEvaluation::of("AutoRemediationRule", Some(subject.project_id));
        let mut matched = Self {
            checked: rules.len(),
            matching: Vec::new(),
            left_out: Vec::new(),
        };
        for rule in rules {
            match rule.matches(&evaluation, pool, subject).await {
                Some(true) => matched.matching.push(rule),
                Some(false) => {}
                None => matched.left_out.push(rule),
            }
        }
        Ok(matched)
    }

    /// Those that match the record and leave its fix to OneUptime AI.
    pub(super) fn ai_fix_rules(&self) -> impl Iterator<Item = &Rule> {
        self.matching
            .iter()
            .filter(|rule| rule.leaves_fix_to_oneuptime_ai())
    }

    /// The rule that has OneUptime AI ask before it fixes the record, of those that match it and
    /// those that may: every one of its fixes asks then.
    pub(super) fn asking_rule(&self) -> Option<&Rule> {
        self.matching
            .iter()
            .chain(&self.left_out)
            .find(|rule| rule.leaves_fix_to_oneuptime_ai() && !rule.is_unattended)
    }
}

impl Rule {
    fn leaves_fix_to_oneuptime_ai(&self) -> bool {
        self.fixes && self.kind == FixKind::OneUptimeAi
    }
}

/// What a fix may use beside OneUptime's own data, and the notes it reads, as its rules say now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixAllowance {
    /// The code repositories it may read, and propose a lasting change in.
    pub(crate) code_repositories: CodeRepositoryAllowance,
    /// The project's external MCP servers it may use.
    pub(crate) mcp_servers: McpServerAllowance,
    /// The rules whose AI context it reads after the project's.
    pub(crate) ai_context_rules: Vec<AiContextRule>,
}

impl FixAllowance {
    /// What `fix` may use: nothing when its rules cannot be read, as one of them might have kept
    /// something out.
    pub(crate) async fn of(pool: &PgPool, fix: &Suggestion) -> Self {
        Self::read(pool, fix).await.unwrap_or_else(|error| {
            tracing::error!(suggestion_id = %fix.id, "AI: could not read what the AI rules let a fix use; it uses no code repository and no MCP server: {error}");
            Self::of_rules(&[])
        })
    }

    async fn read(pool: &PgPool, fix: &Suggestion) -> Result<Self, String> {
        let project_id = fix.project_id;
        if let Some(rule_id) = fix.auto_remediation_rule_id {
            // Its own rule, on or off. One that was deleted allows nothing.
            let rule = Rule::load(pool, project_id, rule_id)
                .await
                .map_err(|error| format!("could not read its AI rule: {error}"))?;
            return Ok(Self::of_rules(&rule.iter().collect::<Vec<_>>()));
        }
        let (entity, id) = match fix.subject() {
            Some(Subject::Incident(id)) => (RuleEntity::Incident, id),
            Some(Subject::Alert(id)) => (RuleEntity::Alert, id),
            // No rule speaks for a fix of no incident or alert.
            None => return Ok(Self::everything()),
        };
        let subject = RuleSubject::load(pool, project_id, entity, id)
            .await
            .map_err(|error| format!("could not read its {}: {error}", entity.name()))?;
        let Some(subject) = subject else {
            return Ok(Self::of_rules(&[]));
        };
        let rules = MatchedRules::of(pool, &subject).await?;
        if rules.checked == 0 {
            return Ok(Self::everything());
        }
        Ok(Self::of_rules(&rules.ai_fix_rules().collect::<Vec<_>>()))
    }

    /// All the project has, as where no rule is set up.
    fn everything() -> Self {
        Self {
            code_repositories: EVERY_CODE_REPOSITORY,
            mcp_servers: McpServerAllowance::Every,
            ai_context_rules: Vec::new(),
        }
    }

    /// What `rules` allow together: every repository, or server, where one of them names none, and
    /// nothing without a rule.
    fn of_rules(rules: &[&Rule]) -> Self {
        let notes = rules.iter().filter_map(|rule| {
            Some(AiContextRule {
                id: rule.id,
                name: rule.name.clone(),
                ai_context: rule.ai_context.clone()?,
            })
        });
        Self {
            code_repositories: repositories_named(
                rules.iter().map(|rule| &rule.code_repository_ids),
            ),
            mcp_servers: mcp_servers_named(rules.iter().map(|rule| &rule.mcp_servers)),
            ai_context_rules: notes.collect(),
        }
    }
}

#[cfg(test)]
#[path = "matched_tests.rs"]
mod tests;
