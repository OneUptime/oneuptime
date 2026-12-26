//! Cluster, resource, AI fix, MCP remediation, and planning lane execution.

use super::decision::{entry, Reason};
use super::rounds::{Round, Target};
use super::*;
use crate::auto_remediation::breakers::get_rule_breaker_state;
use crate::auto_remediation::command_policy::normalize_allowlist;
use crate::auto_remediation::mcp_fix_runner::{allowance_of, has_servers_that_may_fix};
use crate::auto_remediation::target_access::{
    get_cluster_statuses_for_subject, get_resource_statuses_for_subject, TargetRemediationMode,
};
use crate::external_mcp::toolkit::McpServerAllowance;
use crate::policy_gateway::types::{
    PolicyActionCategory, PolicyEvaluationRequest, PolicyExecutionPlane, PolicyRiskTier,
    PolicyTarget,
};
use crate::policy_gateway::PolicyGateway;
use crate::remediation::DEFAULT_VERIFICATION_WINDOW_MINUTES;
use crate::run_queue::{send_to_workers, QueuedAiRun};
use serde_json::{json, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// The most monitors that an entry names.
const MAX_DECISION_MONITORS: i64 = 5;

impl Subject<'_> {
    /// The rounds on the Kubernetes clusters behind the record: how many started
    /// (`applyClusterLevelRemediation`). Each cluster gets one of its own, and says what became of
    /// it. `asking_rule` is the matching AI rule that asks before it fixes: every round asks then.
    pub(super) async fn apply_cluster_level_remediation(
        &mut self,
        existing_cluster_ids: &HashSet<Uuid>,
        has_existing_resource_round: bool,
        asking_rule: Option<&str>,
        llm_provider_id: Option<Uuid>,
    ) -> usize {
        if has_existing_resource_round {
            self.decided(entry(Reason::ClusterSkippedForResourceRound));
            return 0;
        }
        let about = self.remediation_subject();
        let read = get_cluster_statuses_for_subject(self.pool, self.project_id, about, None).await;
        let clusters = match read {
            Ok(clusters) => clusters,
            Err(error) => {
                tracing::error!(project_id = %self.project_id, subject_id = %self.id, "AI: could not read the Kubernetes clusters behind a record; none of them gets a fix: {error}");
                self.decided(entry(Reason::ClusterLookupFailed));
                return 0;
            }
        };
        if clusters.is_empty() {
            self.none_linked(Reason::ClusterNoneLinked).await;
            return 0;
        }
        let mut started = 0;
        for cluster in &clusters {
            let target = Target::from(cluster);
            if self.budget <= 0 {
                self.decided(target.entry(Reason::ClusterSkippedLimit));
            } else if !cluster.is_remediation_ready {
                self.decided(target.without_a_fix(&cluster.gaps));
            } else if existing_cluster_ids.contains(&cluster.cluster_id) {
                self.decided(target.entry(Reason::ClusterAlreadyHasRound));
            } else if self
                .start_first_round(target, asking_rule, llm_provider_id)
                .await
            {
                started += 1;
            }
        }
        started
    }

    /// The round on a resource behind the record that an AI agent serves: whether it started
    /// (`applyResourceLevelRemediation`). A record gets one, on the first that is ready, and none
    /// beside a round on a cluster; every other resource says why it was not that one.
    pub(super) async fn apply_resource_level_remediation(
        &mut self,
        cluster_round_started: bool,
        has_existing_round: bool,
        asking_rule: Option<&str>,
        llm_provider_id: Option<Uuid>,
    ) -> usize {
        if cluster_round_started || has_existing_round {
            self.decided(entry(if cluster_round_started {
                Reason::ResourceSkippedForClusterRound
            } else {
                Reason::ResourceSkippedForOtherRound
            }));
            return 0;
        }
        let about = self.remediation_subject();
        let read = get_resource_statuses_for_subject(self.pool, self.project_id, about, None).await;
        let resources = match read {
            Ok(resources) => resources,
            Err(error) => {
                tracing::error!(project_id = %self.project_id, subject_id = %self.id, "AI: could not read the resources behind a record; none of them gets a fix: {error}");
                self.decided(entry(Reason::ResourceLookupFailed));
                return 0;
            }
        };
        if resources.is_empty() {
            self.none_linked(Reason::ResourceNoneLinked).await;
            return 0;
        }
        let chosen = resources
            .iter()
            .position(|resource| resource.is_remediation_ready);
        for (at, resource) in resources.iter().enumerate() {
            let target = Target::from(resource);
            if !resource.is_remediation_ready {
                self.decided(target.without_a_fix(&resource.gaps));
            } else if chosen != Some(at) {
                self.decided(target.entry(Reason::ResourceNotChosen));
            }
        }
        let Some(chosen) = chosen.and_then(|at| resources.get(at)) else {
            return 0;
        };
        let is_started = self
            .start_first_round(chosen.into(), asking_rule, llm_provider_id)
            .await;
        usize::from(is_started)
    }

    /// Starts the first round on `target`, and says what became of it: whether it started. One
    /// that could not be made leaves the other ways to fix the record theirs.
    async fn start_first_round(
        &mut self,
        target: Target<'_>,
        asking_rule: Option<&str>,
        llm_provider_id: Option<Uuid>,
    ) -> bool {
        let asks_first = asking_rule.map(|rule| format!("AI rule \"{rule}\" asks before fixing"));
        let round = self
            .start_round(target, 1, asks_first.as_deref(), llm_provider_id)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(project_id = %self.project_id, subject_id = %self.id, "AI: could not start a fix: {error}");
                Round::NotStarted
            });
        let mut decided = target.entry(target.reason_of(round));
        if round == Round::StartedAsking {
            // The mode it runs in, which is not its target's, and the rule it asks for.
            let mode = TargetRemediationMode::RequireApproval.as_str();
            decided.insert("remediationMode".to_string(), json!(mode));
            if let Some(rule) = asking_rule.filter(|rule| !rule.is_empty()) {
                decided.insert("ruleName".to_string(), json!(rule));
            }
        }
        self.decided(decided);
        let is_started = round.is_started();
        self.budget -= i64::from(is_started);
        is_started
    }

    /// `reason`: the record is linked to nothing of a kind. Its monitors are named, so that whoever
    /// reads it can link them to what they watch (`getSubjectMonitors`); not when they cannot be
    /// read.
    async fn none_linked(&mut self, reason: Reason) {
        let sql = match self.entity {
            RuleEntity::Incident => {
                r#"SELECT m."_id", COALESCE(m."name", '')
                     FROM "IncidentMonitor" j INNER JOIN "Monitor" m ON m."_id" = j."monitorId"
                    WHERE j."incidentId" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL
                    ORDER BY m."name", m."_id" LIMIT $3"#
            }
            RuleEntity::Alert => {
                r#"SELECT m."_id", COALESCE(m."name", '')
                     FROM "Alert" a INNER JOIN "Monitor" m ON m."_id" = a."monitorId"
                    WHERE a."_id" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL
                    ORDER BY m."name", m."_id" LIMIT $3"#
            }
        };
        let monitors: Vec<(Uuid, String)> = sqlx::query_as(sql)
            .bind(self.id)
            .bind(self.project_id)
            .bind(MAX_DECISION_MONITORS)
            .fetch_all(self.pool)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(project_id = %self.project_id, subject_id = %self.id, "AI: could not read a record's monitors; its decision does not name them: {error}");
                Vec::new()
            });
        let mut decided = entry(reason);
        if !monitors.is_empty() {
            let named: Vec<Value> = monitors
                .iter()
                .map(|(id, name)| json!({ "id": id.to_string(), "name": name }))
                .collect();
            decided.insert("monitors".to_string(), Value::Array(named));
        }
        self.decided(decided);
    }

    /// Starts a rule-driven AI command remediation run (`startAiCommandRun`) for either a
    /// `OneUptimeAI` rule that picks a Runner or a legacy `CommandsOnRunners` rule.
    pub(super) async fn start_ai_command_run(
        &mut self,
        rule: &Rule,
        another_rule_asks_first: bool,
    ) -> Result<bool, String> {
        let allowlist = normalize_allowlist(&rule.command_allowlist);
        let mut is_full_auto = rule.is_unattended
            && !another_rule_asks_first
            && (!allowlist.is_empty() || rule.kind == FixKind::CommandsOnRunners);

        if is_full_auto {
            let breaker = get_rule_breaker_state(self.pool, rule.id, None, None)
                .await
                .map_err(|e| format!("could not check rule breaker: {e}"))?;
            if !breaker.has_headroom {
                is_full_auto = false;
            }
        }

        let policy = PolicyGateway::new(self.pool.clone())
            .evaluate(
                PolicyEvaluationRequest {
                    project_id: self.project_id.to_string(),
                    plane: PolicyExecutionPlane::AutoRemediation,
                    action: "start_ai_command_remediation".to_string(),
                    risk_tier: PolicyRiskTier::StandardWrite,
                    category: Some(PolicyActionCategory::ReliabilityFix),
                    is_reliability_fix: Some(true),
                    is_automated: Some(is_full_auto),
                    actor_user_id: None,
                    approved_by_user_ids: None,
                    target: Some(PolicyTarget {
                        resource_type: Some("AutoRemediationRule".to_string()),
                        resource_id: Some(rule.id.to_string()),
                        resource_name: (!rule.name.is_empty()).then(|| rule.name.clone()),
                        ..PolicyTarget::default()
                    }),
                    evaluated_at: None,
                    correlation_id: Some(self.id.to_string()),
                    metadata: None,
                },
                None,
            )
            .await
            .decision;
        if policy.denied {
            self.tell(&format!(
                "⚡ **AI rule \"{}\" matched, but policy gateway blocked command remediation.** {}",
                ou_markdown::escape_markdown_inline(&rule.name),
                ou_markdown::escape_markdown_inline(&policy.summary)
            ))
            .await;
            return Ok(false);
        }
        if policy.requires_approval {
            is_full_auto = false;
        }

        let suggestion_id = Uuid::new_v4();
        let rule_name: String = if !rule.name.is_empty() {
            rule.name.chars().take(100).collect()
        } else {
            "AI rule".to_string()
        };
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "autoRemediationRuleId", "ruleNameSnapshot",
                   "incidentId", "alertId", "status", "executionMode", "suggestionType",
                   "verificationWindowMinutes", "autoResolveOnRecovery", "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'CommandPlan', $8, $9,
                       'System')"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(rule.id)
        .bind(&rule_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(if is_full_auto { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(rule.verification_window_minutes).unwrap_or(i32::MAX))
        .bind(rule.resolves_on_recovery)
        .execute(self.pool)
        .await
        .map_err(|e| format!("could not create AI command remediation suggestion: {e}"))?;
        self.suggestion_ids.push(suggestion_id);

        if let Err(error) = self
            .queue_fix_run(suggestion_id, "RemediationExecution", rule.llm_provider_id)
            .await
        {
            tracing::error!(%suggestion_id, "AI: could not queue command remediation run: {error}");
            self.settle_unqueued(
                suggestion_id,
                "AI command remediation could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
            )
            .await?;
            return Ok(false);
        }
        self.tell(&format!(
            "⚡ **AI rule \"{}\" matched.** OneUptime AI is composing remediation commands.",
            ou_markdown::escape_markdown_inline(&rule.name)
        ))
        .await;
        Ok(true)
    }

    /// A OneUptime AI rule's fix: the runbook that fits - one it names, or any of the project's
    /// when it names none - the changes through its MCP servers, and the commands on the Runner
    /// it picks (cluster & resource rounds already ran above).
    pub(super) async fn apply_ai_fix(
        &mut self,
        rule: &Rule,
        lanes: &mut Lanes,
    ) -> Result<(), String> {
        self.decided(rule.entry(if rule.is_unattended {
            Reason::RuleMatchedAiFix
        } else {
            Reason::RuleMatchedAiFixAsks
        }));
        let runbook_ids: Vec<Uuid> = rule.runbooks.iter().map(|(id, _)| *id).collect();
        let names_runbooks = !runbook_ids.is_empty();
        // Whether the rule's runbook pick starts on its own.
        let mut unattended_pick_started = false;
        if (names_runbooks || !lanes.any_runbook_pick_started)
            && self.has_runbooks_to_pick(&runbook_ids).await?
        {
            if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
                self.decided(rule.entry(Reason::RuleSkippedNoLlmProvider));
                return Ok(());
            }
            let is_full_auto = may_picked_runbook_start_without_asking(
                rule.is_unattended,
                names_runbooks,
                lanes.another_rule_asks_first,
                lanes.agent_rounds_started > 0,
            );
            let is_started = self
                .start_ai_planning(Some(rule), is_full_auto, false)
                .await?;
            self.decided(rule.entry(if is_started {
                Reason::RuleAiPickingRunbook
            } else {
                Reason::RuleAiRunNotStarted
            }));
            self.budget -= 1;
            if !names_runbooks {
                lanes.any_runbook_pick_started = true;
            }
            unattended_pick_started = is_started && is_full_auto;
        }
        // The rule's MCP servers - all of the project's when it names none: OneUptime AI works
        // out a fix through them too, the way the rule's Approval says.
        if self.budget > 0 {
            let (is_started, is_every_server) = self
                .start_rule_mcp_fix(rule, lanes, unattended_pick_started)
                .await?;
            if is_started {
                self.budget -= 1;
                if is_every_server {
                    lanes.every_server_mcp_fix_started = true;
                }
            }
        }
        if rule.runner_id.is_some() {
            if self.budget <= 0 {
                self.decided(rule.entry(Reason::RuleSkippedLimit));
                return Ok(());
            }
            if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
                self.decided(rule.entry(Reason::RuleSkippedNoLlmProvider));
                return Ok(());
            }
            let is_started = self
                .start_ai_command_run(rule, lanes.another_rule_asks_first)
                .await?;
            self.decided(rule.entry(if is_started {
                Reason::RuleAiComposingCommands
            } else {
                Reason::RuleAiRunNotStarted
            }));
            if is_started {
                self.budget -= 1;
            }
        }
        Ok(())
    }

    /// Whether the project has a server the fix may use with a tool that may change something
    /// (`mayFixThroughMcpServers`). One that cannot be read fixes without them.
    pub(super) async fn may_fix_through_mcp_servers(&self, allowance: &McpServerAllowance) -> bool {
        match has_servers_that_may_fix(self.pool, self.project_id, allowance).await {
            Ok(may) => may,
            Err(error) => {
                tracing::error!(project_id = %self.project_id, "AI: could not read the external MCP servers; fixing without them: {error}");
                false
            }
        }
    }

    /// The project's own fix through MCP servers when no rule is set up (`startDefaultMcpFix`):
    /// every server, every change proposed for approval. Nothing is started, and nothing is
    /// said, without a server that may fix or an LLM provider. Whether it said anything.
    pub(super) async fn start_default_mcp_fix(
        &mut self,
        lanes: &mut Lanes,
    ) -> Result<bool, String> {
        if !self
            .may_fix_through_mcp_servers(&McpServerAllowance::Every)
            .await
            || !self.is_ai_available(lanes, None).await?
        {
            return Ok(false);
        }
        let is_started = self.start_mcp_fix(None, false).await?;
        self.decided(entry(if is_started {
            Reason::AiFixingThroughMcpServers
        } else {
            Reason::AiMcpFixNotStarted
        }));
        Ok(true)
    }

    /// A OneUptime AI rule's fix through its MCP servers (`startRuleMcpFix`): whether it started,
    /// and whether it is through every server, which the record gets once.
    pub(super) async fn start_rule_mcp_fix(
        &mut self,
        rule: &Rule,
        lanes: &mut Lanes,
        unattended_pick_started: bool,
    ) -> Result<(bool, bool), String> {
        let is_every_server = rule.mcp_servers.is_empty();
        if is_every_server && lanes.every_server_mcp_fix_started {
            return Ok((false, is_every_server));
        }
        let allowance = allowance_of(rule.mcp_servers.clone());
        if !self.may_fix_through_mcp_servers(&allowance).await {
            return Ok((false, is_every_server));
        }
        if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
            self.decided(rule.entry(Reason::RuleSkippedNoLlmProvider));
            return Ok((false, is_every_server));
        }
        let is_full_auto = may_mcp_fix_change_without_asking(
            rule.is_unattended,
            !is_every_server,
            lanes.another_rule_asks_first,
            lanes.agent_rounds_started > 0,
            unattended_pick_started,
        );
        let is_started = self.start_mcp_fix(Some(rule), is_full_auto).await?;
        self.decided(rule.entry(if is_started {
            Reason::RuleAiFixingThroughMcpServers
        } else {
            Reason::RuleAiRunNotStarted
        }));
        Ok((is_started, is_every_server))
    }

    /// Makes the fix through MCP servers OneUptime AI works out, and queues its run
    /// (`startMcpFix`): for `rule`, or for the project when no rule is set up. The policy gateway
    /// decides first whether it may start at all, and whether one that would change things
    /// without asking asks instead. Whether the run was queued; a fix whose run could not be is
    /// settled at once, saying so.
    pub(super) async fn start_mcp_fix(
        &mut self,
        rule: Option<&Rule>,
        is_full_auto: bool,
    ) -> Result<bool, String> {
        let started = PolicyGateway::new(self.pool.clone())
            .evaluate(
                PolicyEvaluationRequest {
                    project_id: self.project_id.to_string(),
                    plane: PolicyExecutionPlane::ExternalMcp,
                    action: "start_mcp_remediation".to_string(),
                    risk_tier: PolicyRiskTier::StandardWrite,
                    category: Some(PolicyActionCategory::ReliabilityFix),
                    is_reliability_fix: Some(true),
                    is_automated: Some(is_full_auto),
                    actor_user_id: None,
                    approved_by_user_ids: None,
                    target: Some(PolicyTarget {
                        resource_type: Some("AutoRemediationRule".to_string()),
                        resource_id: rule.map(|rule| rule.id.to_string()),
                        resource_name: rule
                            .map(|rule| rule.name.clone())
                            .filter(|name| !name.is_empty()),
                        ..PolicyTarget::default()
                    }),
                    evaluated_at: None,
                    correlation_id: Some(self.id.to_string()),
                    metadata: None,
                },
                None,
            )
            .await
            .decision;
        if started.denied {
            tracing::warn!(project_id = %self.project_id, "AI: the policy gateway blocked a fix through MCP servers from starting: {}", started.summary);
            return Ok(false);
        }
        let is_full_auto = is_full_auto && !started.requires_approval;
        let suggestion_id = Uuid::new_v4();
        let rule_name: String = match rule {
            Some(rule) if !rule.name.is_empty() => rule.name.chars().take(100).collect(),
            Some(_) => "AI rule".to_string(),
            None => DEFAULT_RUNBOOK_PICK_NAME.to_string(),
        };
        let window = rule.map_or(DEFAULT_VERIFICATION_WINDOW_MINUTES, |rule| {
            rule.verification_window_minutes
        });
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "autoRemediationRuleId", "ruleNameSnapshot",
                   "incidentId", "alertId", "status", "executionMode", "suggestionType",
                   "verificationWindowMinutes", "autoResolveOnRecovery", "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'McpToolCalls', $8, $9,
                       'System')"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(rule.map(|rule| rule.id))
        .bind(&rule_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(if is_full_auto { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(window).unwrap_or(i32::MAX))
        .bind(rule.is_some_and(|rule| rule.resolves_on_recovery))
        .execute(self.pool)
        .await
        .map_err(|error| format!("could not make the fix through MCP servers: {error}"))?;
        self.suggestion_ids.push(suggestion_id);
        let queued = self
            .queue_fix_run(
                suggestion_id,
                "RemediationExecution",
                rule.and_then(|rule| rule.llm_provider_id),
            )
            .await;
        if let Err(error) = queued {
            tracing::error!(%suggestion_id, "AI: could not queue the run of a fix through MCP servers: {error}");
            self.settle_unqueued(suggestion_id, "The fix through MCP servers could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.").await?;
            return Ok(false);
        }
        Ok(true)
    }

    /// Queues the run that works out the fix `suggestion_id`, named on the fix in one go - a fix
    /// never names a run that is not there - and sends it to the workers. Refuses when the
    /// project's lane daily autonomous token budget or project daily token limit is exhausted.
    pub(super) async fn queue_fix_run(
        &self,
        suggestion_id: Uuid,
        run_type: &str,
        llm_provider_id: Option<Uuid>,
    ) -> Result<Uuid, String> {
        if !is_autonomous_budget_available(self.pool, self.project_id, self.entity).await? {
            return Err("daily autonomous AI budget is exhausted".to_string());
        }
        let run_id = Uuid::new_v4();
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status", "attemptCount",
                   "handedBackCount", "codeFixRecommendation", "triggeredByIncidentId",
                   "triggeredByAlertId", "triggeredByAutoRemediationSuggestionId", "llmProviderId",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, 'Queued', 0, 0, 'NotRecommended', $4, $5, $6, $7, 'System')"#,
        )
        .bind(run_id)
        .bind(self.project_id)
        .bind(run_type)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(suggestion_id)
        .bind(llm_provider_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion" SET "aiRunId" = $2, "updatedAt" = now()
                WHERE "_id" = $1"#,
        )
        .bind(suggestion_id)
        .bind(run_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        // A free worker claims it within seconds; one that cannot be sent is sent again by the
        // queue's poller.
        let run = QueuedAiRun {
            id: run_id,
            project_id: self.project_id,
            run_type: run_type.to_string(),
            incident_id: self.incident_id(),
            alert_id: self.alert_id(),
            ..QueuedAiRun::default()
        };
        if let Err(error) = send_to_workers(self.pool, &run).await {
            tracing::error!(%run_id, "AI: could not send a fix's run to the workers; the poller sends it again: {error}");
        }
        Ok(run_id)
    }

    /// Settles a fix whose run could not be queued, saying why: it never waits for a run that
    /// does not exist.
    pub(super) async fn settle_unqueued(
        &self,
        suggestion_id: Uuid,
        why: &str,
    ) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
                  SET "status" = 'NoneApplicable', "rationaleMarkdown" = $2,
                      "updatedAt" = now(), "version" = "version" + 1
                WHERE "_id" = $1 AND "status" = 'Planning'"#,
        )
        .bind(suggestion_id)
        .bind(why)
        .execute(self.pool)
        .await
        .map(|_| ())
        .map_err(|error| format!("could not settle a fix whose run was not queued: {error}"))
    }

    /// Makes the fix OneUptime AI picks a runbook for, and queues its run (`startAiPlanning`):
    /// for `rule`, or for the project when no rule is set up. `is_full_auto`: the runbook picked
    /// starts at once, once the run reads the rule and its breaker again; otherwise it is
    /// proposed. `is_announced`: the feed says the rule matched and AI is picking, as a rule
    /// saved before rules were simplified says. Whether the run was queued; a fix whose run
    /// could not be is settled at once, saying so.
    pub(super) async fn start_ai_planning(
        &mut self,
        rule: Option<&Rule>,
        is_full_auto: bool,
        is_announced: bool,
    ) -> Result<bool, String> {
        let suggestion_id = Uuid::new_v4();
        let rule_name: String = match rule {
            Some(rule) if !rule.name.is_empty() => rule.name.chars().take(100).collect(),
            Some(_) => "AI rule".to_string(),
            None => DEFAULT_RUNBOOK_PICK_NAME.to_string(),
        };
        let window = rule.map_or(DEFAULT_VERIFICATION_WINDOW_MINUTES, |rule| {
            rule.verification_window_minutes
        });
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "autoRemediationRuleId", "ruleNameSnapshot",
                   "incidentId", "alertId", "status", "executionMode", "suggestionType",
                   "verificationWindowMinutes", "autoResolveOnRecovery", "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'Runbook', $8, $9, 'System')"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(rule.map(|rule| rule.id))
        .bind(&rule_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(if is_full_auto { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(window).unwrap_or(i32::MAX))
        .bind(rule.is_some_and(|rule| rule.resolves_on_recovery))
        .execute(self.pool)
        .await
        .map_err(|error| {
            format!("could not make the fix OneUptime AI picks a runbook for: {error}")
        })?;
        self.suggestion_ids.push(suggestion_id);

        let queued = self
            .queue_fix_run(
                suggestion_id,
                "RemediationPlan",
                rule.and_then(|rule| rule.llm_provider_id),
            )
            .await;
        if let Err(error) = queued {
            tracing::error!(%suggestion_id, "AI: could not queue the run that picks a fix's runbook: {error}");
            self.settle_unqueued(suggestion_id, "AI planning could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.").await?;
            return Ok(false);
        }
        if let (true, Some(rule)) = (is_announced, rule) {
            self.tell(&format!(
                "⚡ **AI rule \"{}\" matched.** AI is picking the most applicable runbook — a suggestion will appear here shortly.",
                ou_markdown::escape_markdown_inline(&rule.name)
            ))
            .await;
        }
        Ok(true)
    }
}

#[cfg(test)]
#[path = "remediation_lanes_tests.rs"]
mod coverage_tests;
