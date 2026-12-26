//! A round of OneUptime AI on a Kubernetes cluster, or on another resource an AI agent serves, as
//! it starts: whether it runs on its own or asks first, its fix, its run, and what the feed says
//! of it (Node's `startClusterCommandRun` and `startResourceCommandRun`).
//!
//! A round runs on its own as far as the mode of the cluster or resource lets it: every round
//! under Bypass approval, only the first under Automatic. It asks first all the same when an AI
//! rule does, when the hourly limit is used up, while another round holds the target, when the
//! policy gateway wants an approval, and when one of these cannot be read.
//!
//! What nobody was asked about, nobody waits for: such a round resolves its incident or alert
//! once its fix is verified. Where a person approves the fix, a person resolves the record.

use ou_markdown::escape_markdown_inline;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use super::{subject_column, Subject};
use crate::auto_remediation::breakers::{
    find_round_holding_cluster, find_round_holding_resource, get_cluster_breaker_state,
    get_resource_breaker_state,
};
use crate::auto_remediation::command_policy::{
    KUBECTL_ALWAYS_ASKS, KUBECTL_SAFE_CHANGES, RESOURCE_ALWAYS_ASKS, RESOURCE_SAFE_CHANGES,
};
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::round_name::{
    cluster_round_name_snapshot, resource_round_name_snapshot,
};
use crate::auto_remediation::target_access::{
    ClusterAiAccessStatus, ResourceAiAccessStatus, TargetRemediationMode,
};
use crate::policy_gateway::types::{
    PolicyActionCategory, PolicyEvaluationDecision, PolicyEvaluationRequest, PolicyExecutionPlane,
    PolicyRiskTier, PolicyTarget,
};
use crate::policy_gateway::PolicyGateway;
use crate::remediation::{
    DEFAULT_VERIFICATION_WINDOW_MINUTES, MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR,
};

/// The cluster or resource a round is on.
#[derive(Debug, Clone, Copy)]
pub(super) struct Target<'a> {
    /// What kind of resource it is; none for a Kubernetes cluster.
    kind: Option<AiResourceType>,
    id: Uuid,
    name: &'a str,
    mode: TargetRemediationMode,
}

impl<'a> From<&'a ClusterAiAccessStatus> for Target<'a> {
    fn from(cluster: &'a ClusterAiAccessStatus) -> Self {
        Self {
            kind: None,
            id: cluster.cluster_id,
            name: &cluster.cluster_name,
            mode: cluster.remediation_mode,
        }
    }
}

impl<'a> From<&'a ResourceAiAccessStatus> for Target<'a> {
    fn from(resource: &'a ResourceAiAccessStatus) -> Self {
        Self {
            kind: Some(resource.resource_type),
            id: resource.resource_id,
            name: &resource.resource_name,
            mode: resource.ai_remediation_mode,
        }
    }
}

/// What makes a round ask first that its target's mode would let run on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AskedBy {
    /// Whoever starts it: an AI rule, or the round before it.
    Caller,
    HourlyLimit,
    AnotherRound,
    PolicyGateway,
}

impl Target<'_> {
    /// What a sentence calls it: "cluster", "Docker host".
    fn noun(self) -> &'static str {
        self.kind.map_or("cluster", AiResourceType::noun)
    }

    /// Its noun and its name, as text in a feed entry.
    fn label(self) -> String {
        format!("{} \"{}\"", self.noun(), escape_markdown_inline(self.name))
    }

    /// What the decision calls a round on it that started.
    fn started(self, asked_by: Option<AskedBy>) -> &'static str {
        match (self.kind, asked_by) {
            (None, None) => "ClusterRoundStarted",
            (None, Some(AskedBy::HourlyLimit)) => "ClusterRoundStartedByBreaker",
            (None, Some(AskedBy::AnotherRound)) => "ClusterRoundStartedByHold",
            (None, Some(_)) => "ClusterRoundStartedAsks",
            (Some(_), None) => "ResourceRoundStarted",
            (Some(_), Some(AskedBy::HourlyLimit)) => "ResourceRoundStartedByBreaker",
            (Some(_), Some(AskedBy::AnotherRound)) => "ResourceRoundStartedByHold",
            (Some(_), Some(_)) => "ResourceRoundStartedAsks",
        }
    }

    /// What it calls one that did not.
    fn not_started(self) -> &'static str {
        self.kind
            .map_or("ClusterRoundNotStarted", |_| "ResourceRoundNotStarted")
    }

    /// What the feed says as the `round`th round on it starts: what runs without asking and what
    /// always asks, and when the round becomes a proposal instead. `asks_because` completes "This
    /// round asks first because ..." for one that would run on its own.
    fn announcement(self, round: u32, asks_because: Option<&str>) -> String {
        let (noun, label) = (self.noun(), self.label());
        let is_first = round <= 1;
        // What a later round's first sentence goes on with.
        let again = if is_first {
            String::new()
        } else {
            format!(" (round {round}) — the previous fix did not recover the service")
        };
        let (fix, a) = (
            self.kind.map_or("kubectl fix", |_| "fix"),
            if is_first { "a" } else { "another" },
        );
        if let Some(reason) = asks_because {
            let reason = escape_markdown_inline(reason);
            return format!("⚡ **OneUptime AI is composing {a} {fix} for {label}**{again}. This round asks first because {reason}: nothing runs until you approve the plan, which will appear here shortly.");
        }
        if !self.mode.lets_round_run_unattended(round) {
            return if is_first {
                format!("⚡ **OneUptime AI is composing a {fix} for {label}.** Nothing runs until you approve the plan — it will appear here shortly.")
            } else {
                format!("⚡ **OneUptime AI is composing another {fix} for {label}**{again}. This round asks first: nothing runs until you approve the new plan, which will appear here shortly.")
            };
        }
        let Words {
            looks,
            runs,
            change,
            policy,
            allowlist,
            safe_changes,
            always_asks,
        } = self.words();
        let what_runs = if self.mode == TargetRemediationMode::Automatic {
            format!("⚡ **OneUptime AI is fixing {label}.** Automatic remediation is on for this {noun}: AI is diagnosing {looks} and will apply safe changes ({safe_changes}), plus riskier changes whose shape the {noun}'s {allowlist} names, on its own. A riskier change never runs on its own otherwise: if the round finds only riskier fixes, AI proposes exactly those for your one-click approval; if it also applied safe changes, a riskier fix is proposed only if verification shows the service did not recover. A {always_asks}, and destructive commands never run.")
        } else if is_first {
            format!("⚡ **OneUptime AI is fixing {label}.** Approvals are bypassed for this {noun}: AI is diagnosing {looks} and will apply whatever fix the {policy} allows — safe or riskier — on its own, without asking, except that a {always_asks}, so AI proposes such a change for your approval; destructive commands never run.")
        } else {
            format!("⚡ **OneUptime AI is applying another {fix} on {label}**{again}. Approvals are bypassed for this {noun}, so the new fix runs {runs}: every {change} the {policy} allows, safe or riskier — except that a {always_asks}, so AI proposes such a change for your approval; destructive commands never run.")
        };
        format!("{what_runs} If the hourly circuit breaker for this {noun} trips, or another unattended OneUptime AI round already holds the {noun} (it is still changing it, or its fix is still being verified), this round becomes a proposal for your approval instead. Progress appears here.")
    }

    fn words(self) -> Words {
        match self.kind {
            None => Words {
                looks: "with kubectl".to_string(),
                runs: "on its own".to_string(),
                change: "kubectl change",
                policy: "policy",
                allowlist: "kubectl allowlist",
                safe_changes: KUBECTL_SAFE_CHANGES,
                always_asks: KUBECTL_ALWAYS_ASKS,
            },
            Some(kind) => {
                let agent = kind.agent_display_name();
                Words {
                    looks: format!("through its {agent}"),
                    runs: format!("on its own through its {agent}"),
                    change: "change",
                    policy: "command policy",
                    allowlist: "command allowlist",
                    safe_changes: RESOURCE_SAFE_CHANGES,
                    always_asks: RESOURCE_ALWAYS_ASKS,
                }
            }
        }
    }
}

/// How the announcement of a round that runs on its own is worded for a cluster, and for another
/// resource.
struct Words {
    /// "AI is diagnosing ...".
    looks: String,
    /// "the new fix runs ...".
    runs: String,
    change: &'static str,
    policy: &'static str,
    allowlist: &'static str,
    safe_changes: &'static str,
    always_asks: &'static str,
}

impl Subject<'_> {
    /// Makes and queues the `round`th round on `target`. `asks_first` says why it asks even where
    /// it would run on its own. Whether it started, and what the decision calls that.
    pub(super) async fn start_round(
        &mut self,
        target: Target<'_>,
        round: u32,
        asks_first: Option<&str>,
        llm_provider_id: Option<Uuid>,
    ) -> Result<(bool, &'static str), String> {
        // Only a round that would run on its own needs a reason to ask.
        let would_run_on_its_own = target.mode.lets_round_run_unattended(round);
        let mut asks = match asks_first {
            _ if !would_run_on_its_own => None,
            Some(why) => Some((AskedBy::Caller, why.to_string())),
            None => self.what_holds_back(target).await,
        };
        let policy = self
            .policy_on(target, would_run_on_its_own && asks.is_none())
            .await;
        if policy.denied {
            self.tell(&format!(
                "⚡ **Policy gateway blocked AI remediation on {}.** {}",
                target.label(),
                escape_markdown_inline(&policy.summary)
            ))
            .await;
            return Ok((false, target.not_started()));
        }
        if policy.requires_approval && would_run_on_its_own && asks.is_none() {
            asks = Some((AskedBy::PolicyGateway, policy.summary));
        }
        let runs_on_its_own = would_run_on_its_own && asks.is_none();

        let suggestion_id = Uuid::new_v4();
        let round_name = target.kind.map_or_else(
            || cluster_round_name_snapshot(target.name, round),
            |kind| resource_round_name_snapshot(kind, target.name, round),
        );
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "ruleNameSnapshot", "incidentId", "alertId",
                   "kubernetesClusterId", "resourceType", "resourceId", "status",
                   "executionMode", "suggestionType", "verificationWindowMinutes",
                   "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Planning', $9, 'CommandPlan', $10, $11)"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(&round_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(target.kind.is_none().then_some(target.id))
        .bind(target.kind.map(AiResourceType::as_str))
        .bind(target.kind.map(|_| target.id))
        .bind(if runs_on_its_own { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(DEFAULT_VERIFICATION_WINDOW_MINUTES).unwrap_or(15))
        .bind(runs_on_its_own)
        .execute(self.pool)
        .await
        .map_err(|error| format!("could not make the round on a {}: {error}", target.noun()))?;
        self.suggestion_ids.push(suggestion_id);

        if let Err(error) = self
            .queue_fix_run(suggestion_id, "RemediationExecution", llm_provider_id)
            .await
        {
            tracing::error!(%suggestion_id, "AI: could not queue the run of a round on a {}: {error}", target.noun());
            let what = target.kind.map_or("Cluster", |_| "Resource");
            self.settle_unqueued(
                suggestion_id,
                &format!("{what} AI remediation could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset."),
            )
            .await?;
            return Ok((false, target.not_started()));
        }

        let (asked_by, because) = asks.unzip();
        self.tell(&target.announcement(round, because.as_deref()))
            .await;
        Ok((true, target.started(asked_by)))
    }

    /// The LLM provider the last round on `target` was made with, for the round that follows it;
    /// none for the project's own (`getLatestRoundLlmProviderId`).
    pub(super) async fn last_rounds_llm_provider(
        &self,
        target: Target<'_>,
    ) -> Result<Option<Uuid>, String> {
        let of_target = target.kind.map_or(
            r#"s."kubernetesClusterId" = $3 AND $4::text IS NULL"#,
            |_| r#"s."resourceId" = $3 AND s."resourceType" = $4"#,
        );
        let sql = format!(
            r#"SELECT r."llmProviderId"
                 FROM "AutoRemediationSuggestion" s
                 INNER JOIN "AIRun" r ON r."_id" = s."aiRunId"
                WHERE s."projectId" = $1 AND s.{} = $2 AND {of_target}
                  AND s."deletedAt" IS NULL
                ORDER BY s."createdAt" DESC, s."_id"
                LIMIT 1"#,
            subject_column(self.entity)
        );
        sqlx::query_scalar::<_, Option<Uuid>>(AssertSqlSafe(sql))
            .bind(self.project_id)
            .bind(self.id)
            .bind(target.id)
            .bind(target.kind.map(AiResourceType::as_str))
            .fetch_optional(self.pool)
            .await
            .map(Option::flatten)
            .map_err(|error| {
                format!("could not read the LLM provider of the round before: {error}")
            })
    }

    /// Why a round that would run on its own on `target` asks first now: too many ran in the last
    /// hour, or another one is at work there. One that cannot be read holds it back too.
    async fn what_holds_back(&self, target: Target<'_>) -> Option<(AskedBy, String)> {
        let noun = target.noun();
        let project_id = self.project_id;
        let ran = match target.kind {
            None => get_cluster_breaker_state(self.pool, Some(project_id), target.id, None).await,
            Some(kind) => {
                get_resource_breaker_state(self.pool, Some(project_id), kind, target.id, None).await
            }
        };
        match ran {
            Ok(breaker) if breaker.has_headroom => {}
            Ok(breaker) => {
                let ran = breaker.auto_executed_in_window;
                return Some((AskedBy::HourlyLimit, format!("this {noun} already had {ran} unattended AI fix(es) in the last hour (the limit is {MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR})")));
            }
            Err(error) => {
                tracing::error!(%project_id, target_id = %target.id, "AI: could not count the fixes that ran on a {noun} on their own; this round asks first: {error}");
                return Some((
                    AskedBy::HourlyLimit,
                    format!("the hourly circuit breaker for this {noun} could not be checked"),
                ));
            }
        }
        let about = Some(self.remediation_subject());
        let holds = match target.kind {
            None => {
                find_round_holding_cluster(self.pool, project_id, target.id, None, about, true)
                    .await
            }
            Some(kind) => {
                find_round_holding_resource(
                    self.pool, project_id, kind, target.id, None, about, true,
                )
                .await
            }
        };
        match holds {
            Ok(None) => None,
            Ok(Some(hold)) => Some((
                AskedBy::AnotherRound,
                format!(
                    "another OneUptime AI round on this {noun} is {}",
                    hold.reason
                ),
            )),
            Err(error) => {
                tracing::error!(%project_id, target_id = %target.id, "AI: could not check a {noun} for another round; this round asks first: {error}");
                Some((AskedBy::AnotherRound, format!("OneUptime AI could not confirm that no other AI round is changing this {noun}")))
            }
        }
    }

    /// What the policy gateway says of a round on `target`.
    async fn policy_on(&self, target: Target<'_>, is_automated: bool) -> PolicyEvaluationDecision {
        let (action, resource_type) = match target.kind {
            None => ("start_cluster_remediation", "KubernetesCluster"),
            Some(kind) => ("start_resource_remediation", kind.as_str()),
        };
        PolicyGateway::new(self.pool.clone())
            .evaluate(
                PolicyEvaluationRequest {
                    project_id: self.project_id.to_string(),
                    plane: PolicyExecutionPlane::InfraAgent,
                    action: action.to_string(),
                    risk_tier: PolicyRiskTier::StandardWrite,
                    category: Some(PolicyActionCategory::ReliabilityFix),
                    is_reliability_fix: Some(true),
                    is_automated: Some(is_automated),
                    actor_user_id: None,
                    approved_by_user_ids: None,
                    target: Some(PolicyTarget {
                        resource_type: Some(resource_type.to_string()),
                        resource_id: Some(target.id.to_string()),
                        resource_name: Some(target.name.to_string()),
                        ..PolicyTarget::default()
                    }),
                    evaluated_at: None,
                    correlation_id: Some(self.id.to_string()),
                    metadata: None,
                },
                None,
            )
            .await
            .decision
    }
}

#[cfg(test)]
#[path = "rounds_tests.rs"]
mod tests;
