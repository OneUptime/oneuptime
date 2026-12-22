//! Cluster, resource, AI fix, MCP remediation, and planning lane execution.

use super::*;
use crate::auto_remediation::breakers::{
    find_round_holding_cluster, find_round_holding_resource, get_cluster_breaker_state,
    get_resource_breaker_state, get_rule_breaker_state,
};
use crate::auto_remediation::command_policy::normalize_allowlist;
use crate::auto_remediation::mcp_fix_runner::{allowance_of, has_servers_that_may_fix};
use crate::auto_remediation::round_name::{
    cluster_round_name_snapshot, resource_round_name_snapshot,
};
use crate::auto_remediation::target_access::{
    get_cluster_statuses_for_subject, get_resource_statuses_for_subject, ClusterAiAccessStatus,
    ResourceAiAccessStatus, TargetRemediationMode,
};
use crate::external_mcp::toolkit::McpServerAllowance;
use crate::policy_gateway::types::{
    PolicyActionCategory, PolicyEvaluationRequest, PolicyExecutionPlane, PolicyRiskTier,
    PolicyTarget,
};
use crate::policy_gateway::PolicyGateway;
use crate::remediation::{
    DEFAULT_VERIFICATION_WINDOW_MINUTES, MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use uuid::Uuid;

impl Subject<'_> {
    /// Cluster-level AI remediation lane (`applyClusterLevelRemediation`).
    pub(super) async fn apply_cluster_level_remediation(
        &mut self,
        existing_cluster_ids: &HashSet<Uuid>,
        has_existing_resource_round: bool,
        ask_first: bool,
        llm_provider_id: Option<Uuid>,
    ) -> Result<usize, String> {
        let remediation_subject = self.remediation_subject();
        let statuses =
            get_cluster_statuses_for_subject(self.pool, self.project_id, remediation_subject, None)
                .await
                .map_err(|e| format!("could not read linked Kubernetes clusters: {e}"))?;

        if statuses.is_empty() {
            self.entries
                .push(Value::Object(entry("Cluster", "ClusterNoneLinked")));
            return Ok(0);
        }

        let mut started_count = 0usize;
        for status in &statuses {
            let cluster_entry = |reason: &str| {
                let mut e = entry("Cluster", reason);
                e.insert(
                    "clusterId".to_string(),
                    json!(status.cluster_id.to_string()),
                );
                e.insert("clusterName".to_string(), json!(status.cluster_name));
                e
            };

            if has_existing_resource_round {
                self.entries
                    .push(Value::Object(cluster_entry("ClusterSkippedResourceActive")));
                continue;
            }
            if self.budget <= 0 {
                self.entries
                    .push(Value::Object(cluster_entry("ClusterSkippedLimit")));
                continue;
            }
            if existing_cluster_ids.contains(&status.cluster_id) {
                self.entries
                    .push(Value::Object(cluster_entry("ClusterAlreadyActed")));
                continue;
            }
            if status.remediation_mode == TargetRemediationMode::Disabled {
                self.entries
                    .push(Value::Object(cluster_entry("ClusterFixesOff")));
                continue;
            }
            if !status.is_remediation_ready {
                let mut e = cluster_entry("ClusterNotReady");
                e.insert("gaps".to_string(), json!(status.remediation_gap_codes()));
                self.entries.push(Value::Object(e));
                continue;
            }

            let force_reason =
                ask_first.then_some("a matching AI rule asks for human approval before fixing");
            let (started, reason_code) = self
                .start_cluster_command_run(status, 1, ask_first, force_reason, llm_provider_id)
                .await?;
            self.entries.push(Value::Object(cluster_entry(reason_code)));
            if started {
                self.budget -= 1;
                started_count += 1;
            }
        }
        Ok(started_count)
    }

    /// Creates and queues one cluster command remediation round (`startClusterCommandRun`).
    pub(super) async fn start_cluster_command_run(
        &mut self,
        status: &ClusterAiAccessStatus,
        round: u32,
        force_suggest: bool,
        force_suggest_reason: Option<&str>,
        llm_provider_id: Option<Uuid>,
    ) -> Result<(bool, &'static str), String> {
        let mut is_full_auto = !force_suggest && status.remediation_mode.runs_round_unattended();
        let mut reason_code = if is_full_auto {
            "ClusterRoundStarted"
        } else if force_suggest && status.remediation_mode.runs_round_unattended() {
            "ClusterRoundStartedAsks"
        } else {
            "ClusterRoundStarted"
        };
        let mut downgrade_note: Option<String> =
            if force_suggest && status.remediation_mode.runs_round_unattended() {
                force_suggest_reason.map(str::to_string)
            } else {
                None
            };

        if is_full_auto {
            let breaker = get_cluster_breaker_state(
                self.pool,
                Some(self.project_id),
                status.cluster_id,
                None,
            )
            .await
            .map_err(|e| format!("could not check cluster breaker: {e}"))?;
            if !breaker.has_headroom {
                is_full_auto = false;
                reason_code = "ClusterRoundStartedByBreaker";
                downgrade_note = Some(format!(
                    "cluster \"{}\" reached its hourly auto-execution limit ({}/{})",
                    status.cluster_name,
                    breaker.auto_executed_in_window,
                    MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR
                ));
            } else if let Some(hold) = find_round_holding_cluster(
                self.pool,
                self.project_id,
                status.cluster_id,
                None,
                Some(self.remediation_subject()),
                true,
            )
            .await
            .map_err(|e| format!("could not check cluster hold: {e}"))?
            {
                is_full_auto = false;
                reason_code = "ClusterRoundStartedByHold";
                downgrade_note = Some(format!(
                    "cluster \"{}\" is held by {}",
                    status.cluster_name,
                    hold.describe()
                ));
            }
        }

        // Policy gateway check before starting cluster remediation.
        let policy = PolicyGateway::new(self.pool.clone())
            .evaluate(
                PolicyEvaluationRequest {
                    project_id: self.project_id.to_string(),
                    plane: PolicyExecutionPlane::InfraAgent,
                    action: "start_cluster_remediation".to_string(),
                    risk_tier: PolicyRiskTier::StandardWrite,
                    category: Some(PolicyActionCategory::ReliabilityFix),
                    is_reliability_fix: Some(true),
                    is_automated: Some(is_full_auto),
                    actor_user_id: None,
                    approved_by_user_ids: None,
                    target: Some(PolicyTarget {
                        resource_type: Some("KubernetesCluster".to_string()),
                        resource_id: Some(status.cluster_id.to_string()),
                        resource_name: Some(status.cluster_name.clone()),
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
                "⚡ **Policy gateway blocked AI remediation on cluster \"{}\".** {}",
                ou_markdown::escape_markdown_inline(&status.cluster_name),
                ou_markdown::escape_markdown_inline(&policy.summary)
            ))
            .await;
            return Ok((false, "ClusterRoundNotStarted"));
        }
        if policy.requires_approval && is_full_auto {
            is_full_auto = false;
            reason_code = "ClusterRoundStartedAsks";
            downgrade_note = Some(policy.summary);
        }

        let suggestion_id = Uuid::new_v4();
        let round_name: String = cluster_round_name_snapshot(&status.cluster_name, round)
            .chars()
            .take(100)
            .collect();
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "ruleNameSnapshot",
                   "incidentId", "alertId", "kubernetesClusterId",
                   "status", "executionMode", "suggestionType",
                   "verificationWindowMinutes", "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'CommandPlan', $8, FALSE)"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(&round_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(status.cluster_id)
        .bind(if is_full_auto { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(DEFAULT_VERIFICATION_WINDOW_MINUTES).unwrap_or(15))
        .execute(self.pool)
        .await
        .map_err(|e| format!("could not create cluster remediation suggestion: {e}"))?;
        self.suggestion_ids.push(suggestion_id);

        if let Err(error) = self
            .queue_fix_run(suggestion_id, "RemediationExecution", llm_provider_id)
            .await
        {
            tracing::error!(%suggestion_id, "AI: could not queue cluster remediation run: {error}");
            self.settle_unqueued(
                suggestion_id,
                "Cluster AI remediation could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
            )
            .await?;
            return Ok((false, "ClusterRoundNotStarted"));
        }

        let escaped = ou_markdown::escape_markdown_inline(&status.cluster_name);
        let round_prefix = if round > 1 {
            format!(" (round {round})")
        } else {
            String::new()
        };
        let note_suffix = downgrade_note
            .as_deref()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        if is_full_auto {
            self.tell(&format!(
                "⚡ **OneUptime AI started remediation on cluster \"{escaped}\"{round_prefix}.** It is diagnosing live cluster state and applying safe fixes."
            ))
            .await;
        } else {
            self.tell(&format!(
                "⚡ **OneUptime AI is composing a fix for cluster \"{escaped}\"{round_prefix}**{note_suffix}. Nothing will run until someone approves it."
            ))
            .await;
        }
        Ok((true, reason_code))
    }

    /// Resource-level AI remediation lane (`applyResourceLevelRemediation`).
    pub(super) async fn apply_resource_level_remediation(
        &mut self,
        existing_resource_keys: &HashSet<(String, Uuid)>,
        cluster_round_active: bool,
        ask_first: bool,
        llm_provider_id: Option<Uuid>,
    ) -> Result<usize, String> {
        let remediation_subject = self.remediation_subject();
        let statuses = get_resource_statuses_for_subject(
            self.pool,
            self.project_id,
            remediation_subject,
            None,
        )
        .await
        .map_err(|e| format!("could not read linked infrastructure resources: {e}"))?;

        if statuses.is_empty() {
            self.entries
                .push(Value::Object(entry("Resource", "ResourceNoneLinked")));
            return Ok(0);
        }

        if cluster_round_active {
            self.entries.push(Value::Object(entry(
                "Resource",
                "ResourceSkippedClusterActive",
            )));
            return Ok(0);
        }

        let mut started_count = 0usize;
        for status in &statuses {
            let res_entry = |reason: &str| {
                let mut e = entry("Resource", reason);
                e.insert(
                    "resourceType".to_string(),
                    json!(status.resource_type.as_str()),
                );
                e.insert(
                    "resourceId".to_string(),
                    json!(status.resource_id.to_string()),
                );
                e.insert("resourceName".to_string(), json!(status.resource_name));
                e
            };

            if started_count > 0 {
                // One signal gets at most one resource lane to avoid competing fixes.
                self.entries
                    .push(Value::Object(res_entry("ResourceNotChosen")));
                continue;
            }
            if self.budget <= 0 {
                self.entries
                    .push(Value::Object(res_entry("ResourceSkippedLimit")));
                continue;
            }
            if existing_resource_keys.contains(&(
                status.resource_type.as_str().to_string(),
                status.resource_id,
            )) {
                self.entries
                    .push(Value::Object(res_entry("ResourceAlreadyActed")));
                continue;
            }
            if status.ai_remediation_mode == TargetRemediationMode::Disabled {
                self.entries
                    .push(Value::Object(res_entry("ResourceFixesOff")));
                continue;
            }
            if !status.is_remediation_ready {
                let mut e = res_entry("ResourceNotReady");
                e.insert("gaps".to_string(), json!(status.remediation_gap_codes()));
                self.entries.push(Value::Object(e));
                continue;
            }

            let force_reason =
                ask_first.then_some("a matching AI rule asks for human approval before fixing");
            let (started, reason_code) = self
                .start_resource_command_run(status, 1, ask_first, force_reason, llm_provider_id)
                .await?;
            self.entries.push(Value::Object(res_entry(reason_code)));
            if started {
                self.budget -= 1;
                started_count += 1;
            }
        }
        Ok(started_count)
    }

    /// Creates and queues one resource command remediation round (`startResourceCommandRun`).
    pub(super) async fn start_resource_command_run(
        &mut self,
        status: &ResourceAiAccessStatus,
        round: u32,
        force_suggest: bool,
        force_suggest_reason: Option<&str>,
        llm_provider_id: Option<Uuid>,
    ) -> Result<(bool, &'static str), String> {
        let kind = status.resource_type;
        let mut is_full_auto = !force_suggest && status.ai_remediation_mode.runs_round_unattended();
        let mut reason_code = if is_full_auto {
            "ResourceRoundStarted"
        } else if force_suggest && status.ai_remediation_mode.runs_round_unattended() {
            "ResourceRoundStartedAsks"
        } else {
            "ResourceRoundStarted"
        };
        let mut downgrade_note: Option<String> =
            if force_suggest && status.ai_remediation_mode.runs_round_unattended() {
                force_suggest_reason.map(str::to_string)
            } else {
                None
            };

        if is_full_auto {
            let breaker = get_resource_breaker_state(
                self.pool,
                Some(self.project_id),
                kind,
                status.resource_id,
                None,
            )
            .await
            .map_err(|e| format!("could not check resource breaker: {e}"))?;
            if !breaker.has_headroom {
                is_full_auto = false;
                reason_code = "ResourceRoundStartedByBreaker";
                downgrade_note = Some(format!(
                    "{} \"{}\" reached its hourly auto-execution limit ({}/{})",
                    kind.noun(),
                    status.resource_name,
                    breaker.auto_executed_in_window,
                    MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR
                ));
            } else if let Some(hold) = find_round_holding_resource(
                self.pool,
                self.project_id,
                kind,
                status.resource_id,
                None,
                Some(self.remediation_subject()),
                true,
            )
            .await
            .map_err(|e| format!("could not check resource hold: {e}"))?
            {
                is_full_auto = false;
                reason_code = "ResourceRoundStartedByHold";
                downgrade_note = Some(format!(
                    "{} \"{}\" is held by {}",
                    kind.noun(),
                    status.resource_name,
                    hold.describe()
                ));
            }
        }

        // Policy gateway check before starting resource remediation.
        let policy = PolicyGateway::new(self.pool.clone())
            .evaluate(
                PolicyEvaluationRequest {
                    project_id: self.project_id.to_string(),
                    plane: PolicyExecutionPlane::InfraAgent,
                    action: "start_resource_remediation".to_string(),
                    risk_tier: PolicyRiskTier::StandardWrite,
                    category: Some(PolicyActionCategory::ReliabilityFix),
                    is_reliability_fix: Some(true),
                    is_automated: Some(is_full_auto),
                    actor_user_id: None,
                    approved_by_user_ids: None,
                    target: Some(PolicyTarget {
                        resource_type: Some(kind.as_str().to_string()),
                        resource_id: Some(status.resource_id.to_string()),
                        resource_name: Some(status.resource_name.clone()),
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
                "⚡ **Policy gateway blocked AI remediation on {} \"{}\".** {}",
                kind.noun(),
                ou_markdown::escape_markdown_inline(&status.resource_name),
                ou_markdown::escape_markdown_inline(&policy.summary)
            ))
            .await;
            return Ok((false, "ResourceRoundNotStarted"));
        }
        if policy.requires_approval && is_full_auto {
            is_full_auto = false;
            reason_code = "ResourceRoundStartedAsks";
            downgrade_note = Some(policy.summary);
        }

        let suggestion_id = Uuid::new_v4();
        let round_name: String = resource_round_name_snapshot(kind, &status.resource_name, round)
            .chars()
            .take(100)
            .collect();
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "ruleNameSnapshot",
                   "incidentId", "alertId", "resourceType", "resourceId",
                   "status", "executionMode", "suggestionType",
                   "verificationWindowMinutes", "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Planning', $8, 'CommandPlan', $9, FALSE)"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(&round_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(kind.as_str())
        .bind(status.resource_id)
        .bind(if is_full_auto { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(DEFAULT_VERIFICATION_WINDOW_MINUTES).unwrap_or(15))
        .execute(self.pool)
        .await
        .map_err(|e| format!("could not create resource remediation suggestion: {e}"))?;
        self.suggestion_ids.push(suggestion_id);

        if let Err(error) = self
            .queue_fix_run(suggestion_id, "RemediationExecution", llm_provider_id)
            .await
        {
            tracing::error!(%suggestion_id, "AI: could not queue resource remediation run: {error}");
            self.settle_unqueued(
                suggestion_id,
                "Resource AI remediation could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
            )
            .await?;
            return Ok((false, "ResourceRoundNotStarted"));
        }

        let escaped = ou_markdown::escape_markdown_inline(&status.resource_name);
        let noun = kind.noun();
        let round_prefix = if round > 1 {
            format!(" (round {round})")
        } else {
            String::new()
        };
        let note_suffix = downgrade_note
            .as_deref()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        if is_full_auto {
            self.tell(&format!(
                "⚡ **OneUptime AI started remediation on {noun} \"{escaped}\"{round_prefix}.** It is diagnosing live state and applying safe fixes."
            ))
            .await;
        } else {
            self.tell(&format!(
                "⚡ **OneUptime AI is composing a fix for {noun} \"{escaped}\"{round_prefix}**{note_suffix}. Nothing will run until someone approves it."
            ))
            .await;
        }
        Ok((true, reason_code))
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
            let breaker = get_rule_breaker_state(self.pool, rule.id)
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
                   "verificationWindowMinutes", "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'CommandPlan', $8, $9)"#,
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
        self.entries
            .push(Value::Object(rule.entry(if rule.is_unattended {
                "RuleMatchedAiFix"
            } else {
                "RuleMatchedAiFixAsks"
            })));
        let runbook_ids: Vec<Uuid> = rule.runbooks.iter().map(|(id, _)| *id).collect();
        let names_runbooks = !runbook_ids.is_empty();
        // Whether the rule's runbook pick starts on its own.
        let mut unattended_pick_started = false;
        if (names_runbooks || !lanes.any_runbook_pick_started)
            && self.has_runbooks_to_pick(&runbook_ids).await?
        {
            if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
                self.entries
                    .push(Value::Object(rule.entry("RuleSkippedNoLlmProvider")));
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
            self.entries.push(Value::Object(rule.entry(if is_started {
                "RuleAiPickingRunbook"
            } else {
                "RuleAiRunNotStarted"
            })));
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
                self.entries
                    .push(Value::Object(rule.entry("RuleSkippedLimit")));
                return Ok(());
            }
            if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
                self.entries
                    .push(Value::Object(rule.entry("RuleSkippedNoLlmProvider")));
                return Ok(());
            }
            let is_started = self
                .start_ai_command_run(rule, lanes.another_rule_asks_first)
                .await?;
            self.entries.push(Value::Object(rule.entry(if is_started {
                "RuleAiComposingCommands"
            } else {
                "RuleAiRunNotStarted"
            })));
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
        self.entries.push(Value::Object(entry(
            "Project",
            if is_started {
                "AiFixingThroughMcpServers"
            } else {
                "AiMcpFixNotStarted"
            },
        )));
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
            self.entries
                .push(Value::Object(rule.entry("RuleSkippedNoLlmProvider")));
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
        self.entries.push(Value::Object(rule.entry(if is_started {
            "RuleAiFixingThroughMcpServers"
        } else {
            "RuleAiRunNotStarted"
        })));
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
                   "verificationWindowMinutes", "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'McpToolCalls', $8, $9)"#,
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
                   "triggeredByAlertId", "triggeredByAutoRemediationSuggestionId", "llmProviderId"
               )
               VALUES ($1, 1, $2, $3, 'Queued', 0, 0, 'NotRecommended', $4, $5, $6, $7)"#,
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
        if let Err(error) =
            crate::run_queue::send_to_workers(self.pool, run_id, self.project_id, run_type).await
        {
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
                   "verificationWindowMinutes", "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'Runbook', $8, $9)"#,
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
