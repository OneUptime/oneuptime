//! Command parsing, target refresh, OpenStack reach inspection, and execution persistence.

use super::super::agent_job::{self, HandOverError, Ran};
use super::super::breakers::{
    find_round_holding_cluster_conn, find_round_holding_resource_conn,
    get_cluster_breaker_state_conn, get_resource_breaker_state_conn, RoundReference,
    TargetSlotLock, INLINE_COMMAND_STEP_ID_PREFIX,
};
use super::super::command_plan::{
    CommandPlan, CommandRun, CommandRunStatus, CommandStepType, CommandTier, PlanCommand,
    PlanExecutionStatus, PolicyVerdict, DEFAULT_COMMAND_TIMEOUT_MS, MAX_COMMAND_LENGTH_CHARS,
    MAX_COMMAND_TIMEOUT_MS, MAX_PLAN_COMMANDS, MIN_COMMAND_TIMEOUT_MS,
};
use super::super::command_policy::{
    evaluate_bash_command, get_auto_execution_disqualifier, get_deny_reason, BashPolicyVerdict,
};
use super::super::git_ops_inspector;
use super::super::iso_time;
use super::super::resource_type::AiResourceType;
use super::super::stored_plan;
use super::super::suggestion::SuggestionStatus;
use super::super::target_access::{
    get_status_for_cluster, get_status_for_resource, TargetRemediationMode,
};
use super::*;
use crate::investigation_engine::RunToolOutcome;
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use chrono::Utc;
use ou_kubectl_policy::kubectl_policy::KubectlCommandTier;
use ou_kubectl_policy::kubectl_write_scope::{
    get_refusal as get_kubectl_write_scope_refusal, KubectlWriteScopeInput,
};
use ou_model_hooks::js;
use ou_resource_policy::openstack::{
    get_openstack_dry_run_command, get_openstack_live_scope_refusal, OpenStackLiveTarget,
};
use ou_resource_policy::{
    evaluate_command as evaluate_resource_command,
    evaluate_for_auto_execution as evaluate_resource_auto_execution, get_write_scope_refusal,
    AutoExecutionVerdict, ResourceCommandTier,
};
use serde_json::{Map, Value};
use sqlx::Row;
use uuid::Uuid;

struct CommonCommandFields {
    sequence: i64,
    command_raw: String,
    timeout_in_ms: i64,
    rationale: String,
    expected_effect: String,
    rollback_command: Option<String>,
    rolled_back_change_id: Option<String>,
}

impl RemediationCommandToolkit {
    async fn validate_bash_plan_command(
        &self,
        obj: &Map<String, Value>,
        is_full_auto: bool,
        common: CommonCommandFields,
    ) -> Result<PlanCommand, String> {
        if !self.config.allow_bash {
            return Err("Bash commands are not allowed in this remediation round.".to_string());
        }
        let runner_id_str = obj
            .get("runnerId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let runner_id = Uuid::parse_str(runner_id_str)
            .map_err(|_| "runnerId must be a valid UUID for Bash commands.".to_string())?;
        if let Some(allowed) = &self.config.allowed_runner_ids {
            if !allowed.contains(&runner_id) {
                return Err(format!(
                    "Runner \"{runner_id}\" is not permitted by this remediation rule."
                ));
            }
        }
        let runner_row = sqlx::query(
            r#"SELECT "name", "connectionStatus"
                 FROM "Runner"
                WHERE "_id" = $1
                  AND "projectId" = $2
                  AND "deletedAt" IS NULL
                  AND lower(COALESCE("name", '')) NOT LIKE 'kubernetes-agent/%'"#,
        )
        .bind(runner_id)
        .bind(self.config.suggestion.project_id)
        .fetch_optional(&self.config.pool)
        .await
        .map_err(|e| format!("Could not verify Runner \"{runner_id}\": {e}"))?;
        let Some(runner_row) = runner_row else {
            return Err(format!(
                "Runner \"{runner_id}\" was not found in this project or is a Kubernetes agent Runner."
            ));
        };
        let runner_name: String = runner_row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Runner".to_string());
        let status: Option<String> = runner_row.try_get("connectionStatus").ok().flatten();
        if is_full_auto && status.as_deref() != Some("connected") {
            return Err(format!("Runner \"{runner_name}\" is not connected."));
        }

        let eval = evaluate_bash_command(&common.command_raw, &self.config.bash_allowlist);
        if eval.verdict == BashPolicyVerdict::Denied {
            return Err(eval.reason);
        }
        if let Some(undo) = &common.rollback_command {
            if let Some((rule, reason)) = get_deny_reason(undo) {
                return Err(format!("rollbackCommand denied ({rule}): {reason}"));
            }
            if is_full_auto {
                if let Some((rule, reason)) = get_auto_execution_disqualifier(undo) {
                    return Err(format!(
                        "rollbackCommand cannot run unattended ({rule}): {reason}"
                    ));
                }
            }
        }

        let policy_verdict = match eval.verdict {
            BashPolicyVerdict::AutoApproved => PolicyVerdict::AutoApproved,
            BashPolicyVerdict::RequiresApproval | BashPolicyVerdict::Denied => {
                PolicyVerdict::RequiresApproval
            }
        };

        Ok(PlanCommand {
            sequence: common.sequence,
            step_type: CommandStepType::Bash,
            runner_id: runner_id.to_string(),
            runner_name_snapshot: runner_name,
            kubernetes_cluster_id: None,
            kubernetes_cluster_name_snapshot: None,
            kubectl_tier: None,
            resource_type: None,
            resource_id: None,
            resource_name_snapshot: None,
            resource_command_tier: None,
            managed_as_code: None,
            command: common.command_raw,
            timeout_in_ms: common.timeout_in_ms,
            rationale: common.rationale,
            expected_effect: common.expected_effect,
            rollback_command: common.rollback_command,
            policy_verdict,
            rolled_back_change_id: common.rolled_back_change_id,
            was_auto_executed: false,
            git_ops: None,
            revert_watch: None,
            git_ops_lasting_fix: None,
            dry_run: None,
            reach: None,
            track_record: None,
            execution: None,
            rollback_execution: None,
        })
    }

    async fn validate_kubectl_plan_command(
        &self,
        obj: &Map<String, Value>,
        common: CommonCommandFields,
    ) -> Result<PlanCommand, String> {
        let cluster_id_str = obj
            .get("kubernetesClusterId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let cluster_id = Uuid::parse_str(cluster_id_str).map_err(|_| {
            "kubernetesClusterId must be a valid UUID for Kubectl commands.".to_string()
        })?;

        let cluster = {
            let state = self.state.lock().await;
            if state.revoked_clusters.contains(&cluster_id) {
                return Err(
                    "This Kubernetes cluster is no longer available for AI remediation in this round."
                        .to_string(),
                );
            }
            state.clusters.get(&cluster_id).cloned()
        }
        .ok_or_else(|| {
            format!("Kubernetes cluster \"{cluster_id}\" is not an eligible target in this round.")
        })?;

        let eval = ou_kubectl_policy::evaluate_command(&common.command_raw);
        if eval.tier == KubectlCommandTier::Denied {
            return Err(format!("kubectl command denied: {}", eval.reason));
        }

        // Write scope check against the cluster agent's posture.
        if let Some(posture) = &cluster.posture {
            if let Some(scope_refusal) = get_kubectl_write_scope_refusal(&KubectlWriteScopeInput {
                command: &eval,
                write_namespaces: &posture.write_namespaces,
                pod_namespace: posture.pod_namespace.as_deref(),
                allow_node_operations: posture.allow_node_operations,
                uses_credential: false,
            }) {
                return Err(scope_refusal.reason);
            }
        }

        // Validate rollbackCommand if present.
        if let Some(undo) = &common.rollback_command {
            let undo_eval = ou_kubectl_policy::evaluate_command(undo);
            if undo_eval.tier == KubectlCommandTier::Denied {
                return Err(format!("rollbackCommand denied: {}", undo_eval.reason));
            }
            if let Some(posture) = &cluster.posture {
                if let Some(scope_refusal) =
                    get_kubectl_write_scope_refusal(&KubectlWriteScopeInput {
                        command: &undo_eval,
                        write_namespaces: &posture.write_namespaces,
                        pod_namespace: posture.pod_namespace.as_deref(),
                        allow_node_operations: posture.allow_node_operations,
                        uses_credential: false,
                    })
                {
                    return Err(format!(
                        "rollbackCommand outside write scope: {}",
                        scope_refusal.reason
                    ));
                }
            }
        }

        let bypasses = cluster.mode == TargetRemediationMode::BypassApproval;
        let unattended_refusal = if cluster.mode.runs_round_unattended() {
            ou_kubectl_policy::refusal_unattended(&common.command_raw, &cluster.allowlist, bypasses)
        } else {
            Some("Cluster mode requires approval.".to_string())
        };
        let policy_verdict = if unattended_refusal.is_none() {
            PolicyVerdict::AutoApproved
        } else {
            PolicyVerdict::RequiresApproval
        };

        let kubectl_tier = match eval.tier {
            KubectlCommandTier::Read => CommandTier::Read,
            KubectlCommandTier::SafeWrite => CommandTier::SafeWrite,
            KubectlCommandTier::RiskyWrite => CommandTier::RiskyWrite,
            KubectlCommandTier::Denied => CommandTier::Denied,
        };

        Ok(PlanCommand {
            sequence: common.sequence,
            step_type: CommandStepType::Kubectl,
            runner_id: cluster.runner_id.to_string(),
            runner_name_snapshot: cluster.runner_name.clone(),
            kubernetes_cluster_id: Some(cluster.cluster_id.to_string()),
            kubernetes_cluster_name_snapshot: Some(cluster.cluster_name.clone()),
            kubectl_tier: Some(kubectl_tier),
            resource_type: None,
            resource_id: None,
            resource_name_snapshot: None,
            resource_command_tier: None,
            managed_as_code: None,
            command: common.command_raw,
            timeout_in_ms: common.timeout_in_ms,
            rationale: common.rationale,
            expected_effect: common.expected_effect,
            rollback_command: common.rollback_command,
            policy_verdict,
            rolled_back_change_id: common.rolled_back_change_id,
            was_auto_executed: false,
            git_ops: None,
            revert_watch: None,
            git_ops_lasting_fix: None,
            dry_run: None,
            reach: None,
            track_record: None,
            execution: None,
            rollback_execution: None,
        })
    }

    async fn validate_resource_plan_command(
        &self,
        obj: &Map<String, Value>,
        common: CommonCommandFields,
    ) -> Result<PlanCommand, String> {
        if obj.contains_key("credentialId")
            || obj.contains_key("credentialNameSnapshot")
            || obj.contains_key("credential")
        {
            return Err("ResourceCommand must not include credential fields.".to_string());
        }
        let resource_type_raw = obj
            .get("resourceType")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let resource_type = AiResourceType::from_value(resource_type_raw)
            .ok_or_else(|| format!("Unknown resourceType \"{resource_type_raw}\"."))?;
        let resource_id_str = obj
            .get("resourceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let resource_id = Uuid::parse_str(resource_id_str)
            .map_err(|_| "resourceId must be a valid UUID for ResourceCommand.".to_string())?;

        let resource = {
            let state = self.state.lock().await;
            if state
                .revoked_resources
                .contains(&(resource_type, resource_id))
            {
                return Err(format!(
                    "This {} is no longer available for AI remediation in this round.",
                    resource_type.noun()
                ));
            }
            state.resources.get(&(resource_type, resource_id)).cloned()
        }
        .ok_or_else(|| {
            format!(
                "{} \"{resource_id}\" is not an eligible target in this round.",
                resource_type.display_name()
            )
        })?;

        let policy_kind = resource_type.to_policy_type();
        let eval = evaluate_resource_command(policy_kind, &common.command_raw);
        if eval.tier == ResourceCommandTier::Denied {
            return Err(format!("Resource command denied: {}", eval.reason));
        }

        // Write scope check against agent posture.
        if let Some(posture) = &resource.posture {
            if let Some(scope_refusal) = get_write_scope_refusal(
                &eval,
                posture.allow_writes,
                &posture.write_targets,
                &posture.protected_targets,
                policy_kind,
            ) {
                return Err(scope_refusal);
            }
        }

        // Validate rollbackCommand if present.
        if let Some(undo) = &common.rollback_command {
            let undo_eval = evaluate_resource_command(policy_kind, undo);
            if undo_eval.tier == ResourceCommandTier::Denied {
                return Err(format!("rollbackCommand denied: {}", undo_eval.reason));
            }
            if let Some(posture) = &resource.posture {
                if let Some(scope_refusal) = get_write_scope_refusal(
                    &undo_eval,
                    posture.allow_writes,
                    &posture.write_targets,
                    &posture.protected_targets,
                    policy_kind,
                ) {
                    return Err(format!(
                        "rollbackCommand outside write scope: {scope_refusal}"
                    ));
                }
            }
        }

        // Detect Cloud managedAsCode from linked CloudResources.
        let managed_as_code = detect_cloud_command_managed_as_code(
            resource_type,
            &common.command_raw,
            &resource.linked_cloud_resources,
        );

        let bypasses = resource.mode == TargetRemediationMode::BypassApproval;
        let auto_verdict = if resource.mode.runs_round_unattended() {
            evaluate_resource_auto_execution(
                policy_kind,
                &common.command_raw,
                &resource.allowlist,
                bypasses,
            )
            .verdict
        } else {
            AutoExecutionVerdict::RequiresApproval
        };
        let policy_verdict = match auto_verdict {
            AutoExecutionVerdict::AutoApproved => PolicyVerdict::AutoApproved,
            AutoExecutionVerdict::RequiresApproval | AutoExecutionVerdict::Denied => {
                PolicyVerdict::RequiresApproval
            }
        };

        let resource_tier = match eval.tier {
            ResourceCommandTier::Read => CommandTier::Read,
            ResourceCommandTier::SafeWrite => CommandTier::SafeWrite,
            ResourceCommandTier::RiskyWrite => CommandTier::RiskyWrite,
            ResourceCommandTier::Denied => CommandTier::Denied,
        };

        Ok(PlanCommand {
            sequence: common.sequence,
            step_type: CommandStepType::ResourceCommand,
            runner_id: resource.agent_id.to_string(),
            runner_name_snapshot: resource.agent_name.clone(),
            kubernetes_cluster_id: None,
            kubernetes_cluster_name_snapshot: None,
            kubectl_tier: None,
            resource_type: Some(resource_type),
            resource_id: Some(resource_id.to_string()),
            resource_name_snapshot: Some(resource.resource_name.clone()),
            resource_command_tier: Some(resource_tier),
            managed_as_code,
            command: common.command_raw,
            timeout_in_ms: common.timeout_in_ms,
            rationale: common.rationale,
            expected_effect: common.expected_effect,
            rollback_command: common.rollback_command,
            policy_verdict,
            rolled_back_change_id: common.rolled_back_change_id,
            was_auto_executed: false,
            git_ops: None,
            revert_watch: None,
            git_ops_lasting_fix: None,
            dry_run: None,
            reach: None,
            track_record: None,
            execution: None,
            rollback_execution: None,
        })
    }

    /// Parses and validates a command object (`parseAndValidateCommand`).
    pub(super) async fn parse_and_validate_command(
        &self,
        obj: &Map<String, Value>,
        sequence: i64,
        is_full_auto: bool,
        rolled_back_change_id: Option<String>,
    ) -> Result<PlanCommand, String> {
        let step_type_raw = obj
            .get("stepType")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let step_type = CommandStepType::from_value(step_type_raw).ok_or_else(|| {
            format!("stepType must be Bash, Kubectl, or ResourceCommand (got \"{step_type_raw}\").")
        })?;
        if step_type == CommandStepType::Ssh {
            return Err("SSH commands are not supported.".to_string());
        }

        let command_raw = obj
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if command_raw.is_empty() {
            return Err("command must be a non-empty string.".to_string());
        }
        if js::length(command_raw) > MAX_COMMAND_LENGTH_CHARS {
            return Err(format!(
                "command exceeds maximum length of {MAX_COMMAND_LENGTH_CHARS} characters."
            ));
        }

        let rationale = obj
            .get("rationale")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if rationale.is_empty() {
            return Err("rationale is required.".to_string());
        }
        let expected_effect = obj
            .get("expectedEffect")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if expected_effect.is_empty() {
            return Err("expectedEffect is required.".to_string());
        }

        let rollback_command = obj
            .get("rollbackCommand")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(undo) = &rollback_command {
            if js::length(undo) > MAX_COMMAND_LENGTH_CHARS {
                return Err(format!(
                    "rollbackCommand exceeds maximum length of {MAX_COMMAND_LENGTH_CHARS} characters."
                ));
            }
        }

        let timeout_in_ms = obj
            .get("timeoutInMs")
            .and_then(Value::as_i64)
            .map(|ms| ms.clamp(MIN_COMMAND_TIMEOUT_MS, MAX_COMMAND_TIMEOUT_MS))
            .unwrap_or(DEFAULT_COMMAND_TIMEOUT_MS);

        let common = CommonCommandFields {
            sequence,
            command_raw: command_raw.to_string(),
            timeout_in_ms,
            rationale,
            expected_effect,
            rollback_command,
            rolled_back_change_id,
        };

        match step_type {
            CommandStepType::Bash => {
                self.validate_bash_plan_command(obj, is_full_auto, common)
                    .await
            }
            CommandStepType::Kubectl => self.validate_kubectl_plan_command(obj, common).await,
            CommandStepType::ResourceCommand => {
                self.validate_resource_plan_command(obj, common).await
            }
            CommandStepType::Ssh => Err("SSH commands are not supported.".to_string()),
        }
    }

    pub(super) async fn enrich_proposed_command(&self, cmd: &mut PlanCommand) {
        if cmd.step_type == CommandStepType::Kubectl {
            if let Some(insp) =
                git_ops_inspector::inspect(&self.config.pool, &self.config.suggestion, cmd).await
            {
                cmd.git_ops = insp.git_ops;
            }
        } else if cmd.step_type == CommandStepType::ResourceCommand
            && cmd.resource_type == Some(AiResourceType::OpenStackCloud)
        {
            let _ = self.inspect_openstack_reach(cmd, false).await;
        }
    }

    /// Re-reads the live cluster or resource status before executing a command, revoking the
    /// target mid-run if remediation was turned off or its agent changed.
    pub(super) async fn refresh_target_before_run(
        &self,
        cmd: &mut PlanCommand,
    ) -> Result<(), String> {
        let project_id = self.config.suggestion.project_id;
        match cmd.step_type {
            CommandStepType::Kubectl => {
                let cluster_id = cmd
                    .kubernetes_cluster_id
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or_else(|| "Missing kubernetesClusterId.".to_string())?;
                let live = get_status_for_cluster(&self.config.pool, project_id, cluster_id, None)
                    .await
                    .map_err(|e| format!("Could not re-check cluster status: {e}"))?;
                let Some(live) = live else {
                    self.revoke_cluster(cluster_id).await;
                    return Err("Cluster no longer exists in this project.".to_string());
                };
                let Some(runner) = &live.runner else {
                    self.revoke_cluster(cluster_id).await;
                    return Err(format!(
                        "Cluster \"{}\" no longer has a connected Kubernetes AI agent.",
                        live.cluster_name
                    ));
                };
                if !live.is_remediation_ready
                    || !runner.is_online
                    || runner.id.to_string() != cmd.runner_id
                {
                    self.revoke_cluster(cluster_id).await;
                    return Err(format!(
                        "Cluster \"{}\" is no longer ready for AI remediation ({}).",
                        live.cluster_name,
                        live.remediation_gaps_summary()
                    ));
                }
                // Re-check write scope & auto-execution verdict with live posture/mode/allowlist.
                let eval = ou_kubectl_policy::evaluate_command(&cmd.command);
                if let Some(posture) = &runner.posture {
                    if let Some(refusal) =
                        get_kubectl_write_scope_refusal(&KubectlWriteScopeInput {
                            command: &eval,
                            write_namespaces: &posture.write_namespaces,
                            pod_namespace: posture.pod_namespace.as_deref(),
                            allow_node_operations: posture.allow_node_operations,
                            uses_credential: false,
                        })
                    {
                        return Err(refusal.reason);
                    }
                }
                let bypasses = live.remediation_mode == TargetRemediationMode::BypassApproval;
                let unattended_refusal = if live.remediation_mode.runs_round_unattended() {
                    ou_kubectl_policy::refusal_unattended(
                        &cmd.command,
                        &live.kubectl_allowlist,
                        bypasses,
                    )
                } else {
                    Some("Cluster AI remediation mode is now RequireApproval.".to_string())
                };
                cmd.policy_verdict = if unattended_refusal.is_none() {
                    PolicyVerdict::AutoApproved
                } else {
                    PolicyVerdict::RequiresApproval
                };
                // Update cached target snapshot.
                let mut state = self.state.lock().await;
                if let Some(target) = state.clusters.get_mut(&cluster_id) {
                    target.mode = live.remediation_mode;
                    target.allowlist = live.kubectl_allowlist;
                    target.posture = runner.posture.clone();
                }
                Ok(())
            }

            CommandStepType::ResourceCommand => {
                let kind = cmd
                    .resource_type
                    .ok_or_else(|| "Missing resourceType.".to_string())?;
                let resource_id = cmd
                    .resource_id
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or_else(|| "Missing resourceId.".to_string())?;
                let live =
                    get_status_for_resource(&self.config.pool, project_id, kind, resource_id, None)
                        .await
                        .map_err(|e| format!("Could not re-check resource status: {e}"))?;
                let Some(live) = live else {
                    self.revoke_resource(kind, resource_id).await;
                    return Err(format!(
                        "{} no longer exists in this project.",
                        kind.display_name()
                    ));
                };
                let Some(agent) = &live.agent else {
                    self.revoke_resource(kind, resource_id).await;
                    return Err(format!(
                        "{} \"{}\" no longer has a connected {}.",
                        kind.display_name(),
                        live.resource_name,
                        kind.agent_display_name()
                    ));
                };
                if !live.is_remediation_ready
                    || !agent.is_online
                    || agent.id.to_string() != cmd.runner_id
                {
                    self.revoke_resource(kind, resource_id).await;
                    return Err(format!(
                        "{} \"{}\" is no longer ready for AI remediation ({}).",
                        kind.display_name(),
                        live.resource_name,
                        live.remediation_gaps_summary()
                    ));
                }
                let policy_kind = kind.to_policy_type();
                let eval = evaluate_resource_command(policy_kind, &cmd.command);
                if let Some(posture) = &agent.posture {
                    if let Some(refusal) = get_write_scope_refusal(
                        &eval,
                        posture.allow_writes,
                        &posture.write_targets,
                        &posture.protected_targets,
                        policy_kind,
                    ) {
                        return Err(refusal);
                    }
                }
                let bypasses = live.ai_remediation_mode == TargetRemediationMode::BypassApproval;
                let verdict = if live.ai_remediation_mode.runs_round_unattended() {
                    evaluate_resource_auto_execution(
                        policy_kind,
                        &cmd.command,
                        &live.ai_command_allowlist,
                        bypasses,
                    )
                    .verdict
                } else {
                    AutoExecutionVerdict::RequiresApproval
                };
                cmd.policy_verdict = match verdict {
                    AutoExecutionVerdict::AutoApproved => PolicyVerdict::AutoApproved,
                    AutoExecutionVerdict::RequiresApproval | AutoExecutionVerdict::Denied => {
                        PolicyVerdict::RequiresApproval
                    }
                };
                let mut state = self.state.lock().await;
                if let Some(target) = state.resources.get_mut(&(kind, resource_id)) {
                    target.mode = live.ai_remediation_mode;
                    target.allowlist = live.ai_command_allowlist;
                    target.posture = agent.posture.clone();
                }
                Ok(())
            }

            CommandStepType::Bash | CommandStepType::Ssh => Ok(()),
        }
    }

    pub(super) async fn revoke_cluster(&self, cluster_id: Uuid) {
        let mut state = self.state.lock().await;
        state.clusters.remove(&cluster_id);
        state.revoked_clusters.insert(cluster_id);
        let id_str = cluster_id.to_string();
        state
            .commands_needing_approval
            .retain(|c| c.kubernetes_cluster_id.as_deref() != Some(id_str.as_str()));
    }

    pub(super) async fn revoke_resource(&self, kind: AiResourceType, resource_id: Uuid) {
        let mut state = self.state.lock().await;
        state.resources.remove(&(kind, resource_id));
        state.revoked_resources.insert((kind, resource_id));
        let id_str = resource_id.to_string();
        state.commands_needing_approval.retain(|c| {
            !(c.resource_type == Some(kind) && c.resource_id.as_deref() == Some(id_str.as_str()))
        });
    }

    pub(super) async fn record_needing_approval(&self, mut cmd: PlanCommand) {
        let mut state = self.state.lock().await;
        if state.commands_needing_approval.len() < MAX_PLAN_COMMANDS {
            cmd.sequence = i64::try_from(state.commands_needing_approval.len() + 1).unwrap_or(1);
            cmd.was_auto_executed = false;
            state.commands_needing_approval.push(cmd);
        }
    }

    /// Best-effort OpenStack reach dry-run check before a write (`inspectOpenStackReach`).
    /// Returns `Some(refusal)` if running unattended must be stopped.
    pub(super) async fn inspect_openstack_reach(
        &self,
        cmd: &mut PlanCommand,
        for_unattended: bool,
    ) -> Option<String> {
        let dry_run_text = get_openstack_dry_run_command(&cmd.command)?;
        let kind = cmd.resource_type?;
        let resource_id = cmd
            .resource_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())?;
        let posture = {
            let state = self.state.lock().await;
            state
                .resources
                .get(&(kind, resource_id))
                .and_then(|r| r.posture.clone())
        };

        // Run the dry-run read command through the OpenStack AI agent.
        let step = format!("ai-openstack-reach-{}", cmd.sequence);
        let dry_cmd = PlanCommand {
            command: dry_run_text.clone(),
            timeout_in_ms: 30_000,
            ..cmd.clone()
        };
        let mut conn = match self.config.pool.acquire().await {
            Ok(c) => c,
            Err(_) => {
                return for_unattended.then(|| {
                    "Could not check OpenStack reach before running unattended; recorded for approval.".to_string()
                });
            }
        };
        let job_id = match agent_job::hand_over(
            &mut conn,
            &self.config.suggestion,
            &dry_cmd,
            &dry_run_text,
            &step,
            Utc::now(),
        )
        .await
        {
            Ok(id) => id,
            Err(err) => {
                return for_unattended.then(|| {
                    format!(
                        "Could not run OpenStack reach dry-run ({err}); recorded for human approval."
                    )
                });
            }
        };
        drop(conn);
        let job = match wait_with_heartbeat(&self.config.pool, self.config.run_id, job_id, &dry_cmd)
            .await
        {
            Ok(j) => j,
            Err(_) => {
                return for_unattended.then(|| {
                    "OpenStack reach dry-run did not complete; recorded for human approval."
                        .to_string()
                });
            }
        };
        if !job.succeeded() {
            return for_unattended.then(|| {
                format!(
                    "OpenStack reach dry-run failed ({}); recorded for human approval.",
                    job.error_message
                        .as_deref()
                        .unwrap_or("agent reported failure")
                )
            });
        }
        let output = job.output.as_deref().unwrap_or_default();
        let parsed: Option<Value> = serde_json::from_str(output.trim()).ok();
        if let Some(reach_json) = parsed.filter(Value::is_object) {
            cmd.reach = Some(reach_json.clone());
            // Check live scope against targets reported in the dry-run payload, if present.
            if let (Some(posture), Some(targets_val)) = (
                posture.as_ref(),
                reach_json.get("targets").and_then(Value::as_array),
            ) {
                let mut live_targets = Vec::new();
                for t in targets_val {
                    let target_name = t
                        .get("target")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| {
                            let kind_str = t.get("kind").and_then(Value::as_str)?;
                            let id_str = t.get("id").and_then(Value::as_str)?;
                            Some(format!("{kind_str}:{id_str}"))
                        });
                    if let Some(target_name) = target_name {
                        let hosts = t
                            .get("hosts")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default();
                        live_targets.push(OpenStackLiveTarget {
                            target: target_name,
                            project_id: t
                                .get("projectId")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            hosts,
                        });
                    }
                }
                if !live_targets.is_empty() {
                    if let Some(refusal) = get_openstack_live_scope_refusal(
                        &cmd.command,
                        &live_targets,
                        &posture.protected_targets,
                        &posture.write_targets,
                    ) {
                        return Some(refusal);
                    }
                }
            }
            if for_unattended && reach_json.get("incomplete").and_then(Value::as_bool) == Some(true)
            {
                return Some(
                    "OpenStack reach dry-run reported an incomplete target list; refusing unattended execution and recording for human approval.".to_string(),
                );
            }
        }
        None
    }

    async fn acquire_target_slot_and_check_guards(
        &self,
        cmd: &PlanCommand,
    ) -> Result<Option<TargetSlotLock>, (RunToolOutcome, bool)> {
        let project_id = self.config.suggestion.project_id;
        let round_ref = RoundReference {
            suggestion_id: self.config.suggestion.id,
            created_at: self.config.created_at,
        };
        let subject = self.config.suggestion.subject();

        match cmd.step_type {
            CommandStepType::Kubectl => {
                let Some(cluster_id) = cmd
                    .kubernetes_cluster_id
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                else {
                    return Err((
                        tool_error("Missing kubernetesClusterId.".to_string()),
                        false,
                    ));
                };
                let mut lock = TargetSlotLock::acquire(
                    &self.config.pool,
                    "AutoRemediationClusterSlot",
                    &cluster_id.to_string(),
                )
                .await
                .map_err(|e| {
                    (
                        tool_error(format!("Could not acquire cluster execution lock: {e}")),
                        false,
                    )
                })?;
                match get_cluster_breaker_state_conn(
                    lock.conn_mut(),
                    Some(project_id),
                    cluster_id,
                    Some(round_ref),
                )
                .await
                {
                    Ok(breaker) if !breaker.has_headroom => {
                        lock.release().await;
                        return Err((
                            tool_error(format!(
                                "Cluster hourly auto-execution breaker tripped ({} in the last hour); recorded for human approval instead.",
                                breaker.auto_executed_in_window
                            )),
                            true,
                        ));
                    }
                    Err(e) => {
                        lock.release().await;
                        return Err((
                            tool_error(format!("Could not check cluster breaker: {e}")),
                            false,
                        ));
                    }
                    _ => {}
                }
                match find_round_holding_cluster_conn(
                    lock.conn_mut(),
                    project_id,
                    cluster_id,
                    Some(round_ref),
                    subject,
                    false,
                )
                .await
                {
                    Ok(Some(hold)) => {
                        lock.release().await;
                        return Err((
                            tool_error(format!(
                                "Cluster is currently held by {}; recorded for human approval instead.",
                                hold.describe()
                            )),
                            true,
                        ));
                    }
                    Err(e) => {
                        lock.release().await;
                        return Err((
                            tool_error(format!("Could not check cluster hold: {e}")),
                            false,
                        ));
                    }
                    _ => {}
                }
                Ok(Some(lock))
            }
            CommandStepType::ResourceCommand => {
                let (Some(kind), Some(resource_id)) = (
                    cmd.resource_type,
                    cmd.resource_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s).ok()),
                ) else {
                    return Err((
                        tool_error("Missing resourceType or resourceId.".to_string()),
                        false,
                    ));
                };
                let key = format!("{}:{resource_id}", kind.as_str());
                let mut lock =
                    TargetSlotLock::acquire(&self.config.pool, "AutoRemediationResourceSlot", &key)
                        .await
                        .map_err(|e| {
                            (
                                tool_error(format!(
                                    "Could not acquire resource execution lock: {e}"
                                )),
                                false,
                            )
                        })?;
                match get_resource_breaker_state_conn(
                    lock.conn_mut(),
                    Some(project_id),
                    kind,
                    resource_id,
                    Some(round_ref),
                )
                .await
                {
                    Ok(breaker) if !breaker.has_headroom => {
                        lock.release().await;
                        return Err((
                            tool_error(format!(
                                "{} hourly auto-execution breaker tripped ({} in the last hour); recorded for human approval instead.",
                                kind.display_name(),
                                breaker.auto_executed_in_window
                            )),
                            true,
                        ));
                    }
                    Err(e) => {
                        lock.release().await;
                        return Err((
                            tool_error(format!("Could not check resource breaker: {e}")),
                            false,
                        ));
                    }
                    _ => {}
                }
                match find_round_holding_resource_conn(
                    lock.conn_mut(),
                    project_id,
                    kind,
                    resource_id,
                    Some(round_ref),
                    subject,
                    false,
                )
                .await
                {
                    Ok(Some(hold)) => {
                        lock.release().await;
                        return Err((
                            tool_error(format!(
                                "{} is currently held by {}; recorded for human approval instead.",
                                kind.display_name(),
                                hold.describe()
                            )),
                            true,
                        ));
                    }
                    Err(e) => {
                        lock.release().await;
                        return Err((
                            tool_error(format!("Could not check resource hold: {e}")),
                            false,
                        ));
                    }
                    _ => {}
                }
                Ok(Some(lock))
            }
            CommandStepType::Bash | CommandStepType::Ssh => Ok(None),
        }
    }

    /// Acquires target slot lock, checks breaker + hold, persists plan before enqueue, runs the
    /// command via `agent_job`, persists `runnerJobId`, waits with heartbeat, captures
    /// `revertWatch` & Cloud undo, and persists the settled outcome (`recordAndRun`).
    /// Persists the live executed command plan, retrying once on transient failure for
    /// critical milestones (`runnerJobId`, final command outcomes) and logging any DB failure
    /// via `tracing::error!` instead of silently discarding errors (#16412).
    async fn persist_executed_plan_logged(
        &self,
        status: PlanExecutionStatus,
        phase: &str,
        retry_once: bool,
    ) {
        if let Err(first_err) = self.persist_executed_plan(status).await {
            if retry_once {
                tracing::warn!(
                    suggestion_id = %self.config.suggestion.id,
                    run_id = %self.config.run_id,
                    phase,
                    error = %first_err,
                    "auto-remediation: commandPlan persistence failed; retrying once"
                );
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                if let Err(retry_err) = self.persist_executed_plan(status).await {
                    tracing::error!(
                        suggestion_id = %self.config.suggestion.id,
                        run_id = %self.config.run_id,
                        phase,
                        error = %retry_err,
                        "auto-remediation: commandPlan persistence failed after retry"
                    );
                }
            } else {
                tracing::error!(
                    suggestion_id = %self.config.suggestion.id,
                    run_id = %self.config.run_id,
                    phase,
                    error = %first_err,
                    "auto-remediation: commandPlan persistence failed"
                );
            }
        }
    }

    pub(super) async fn record_and_run(
        &self,
        mut cmd: PlanCommand,
        gitops_inspection: Option<git_ops_inspector::Inspection>,
    ) -> RunToolOutcome {
        // Acquire advisory lock for cluster or resource target to serialize breaker + hold + enqueue.
        let mut slot_lock = match self.acquire_target_slot_and_check_guards(&cmd).await {
            Ok(lock) => lock,
            Err((outcome, needs_approval)) => {
                if needs_approval {
                    self.record_needing_approval(cmd).await;
                }
                return outcome;
            }
        };

        // Mark command Pending and persist commandPlan BEFORE enqueue so crashes leave an audit trail.
        let now = Utc::now();
        cmd.was_auto_executed = true;
        cmd.execution = Some(CommandRun {
            status: CommandRunStatus::Pending,
            runner_job_id: None,
            output: None,
            exit_code: None,
            error_message: None,
            started_at: Some(iso_time(now)),
            completed_at: None,
        });

        let cmd_index = {
            let mut state = self.state.lock().await;
            cmd.sequence = i64::try_from(state.executed_commands.len() + 1).unwrap_or(1);
            state.executed_commands.push(cmd.clone());
            state.executed_commands.len() - 1
        };

        if let Err(error) = self
            .persist_executed_plan(PlanExecutionStatus::Running)
            .await
        {
            // Roll back in-memory push since it never reached persistence or enqueue.
            self.state.lock().await.executed_commands.pop();
            if let Some(lock) = slot_lock.take() {
                lock.release().await;
            }
            return tool_error(format!(
                "Could not persist command plan before execution: {error}"
            ));
        }

        let step_id = format!("{INLINE_COMMAND_STEP_ID_PREFIX}{}", cmd.sequence);
        let enqueue_result = match slot_lock.as_mut() {
            Some(lock) => {
                agent_job::hand_over(
                    lock.conn_mut(),
                    &self.config.suggestion,
                    &cmd,
                    &cmd.command,
                    &step_id,
                    now,
                )
                .await
            }
            None => match self.config.pool.acquire().await {
                Ok(mut conn) => {
                    agent_job::hand_over(
                        &mut conn,
                        &self.config.suggestion,
                        &cmd,
                        &cmd.command,
                        &step_id,
                        now,
                    )
                    .await
                }
                Err(e) => Err(HandOverError::Database(e)),
            },
        };

        let job_id = match enqueue_result {
            Ok(id) => id,
            Err(err) => {
                if let Some(lock) = slot_lock.take() {
                    lock.release().await;
                }
                // Enqueue refused or failed before reaching any agent — record Failed (never ran).
                let message = err.to_string();
                {
                    let mut state = self.state.lock().await;
                    if let Some(entry) = state.executed_commands.get_mut(cmd_index) {
                        if let Some(run) = entry.execution.as_mut() {
                            run.status = CommandRunStatus::Failed;
                            run.error_message = Some(message.clone());
                            run.completed_at = Some(iso_time(Utc::now()));
                        }
                    }
                }
                self.persist_executed_plan_logged(
                    PlanExecutionStatus::Running,
                    "enqueue_failed",
                    false,
                )
                .await;
                return tool_error(format!(
                    "Command could not be handed to its agent (nothing ran): {message}"
                ));
            }
        };

        // Persist runnerJobId BEFORE releasing lock / waiting.
        {
            let mut state = self.state.lock().await;
            if let Some(entry) = state.executed_commands.get_mut(cmd_index) {
                if let Some(run) = entry.execution.as_mut() {
                    run.runner_job_id = Some(job_id.to_string());
                    run.status = CommandRunStatus::Running;
                }
            }
        }
        self.persist_executed_plan_logged(
            PlanExecutionStatus::Running,
            "record_runner_job_id",
            true,
        )
        .await;

        // Release target slot lock now that RunnerJob row is committed.
        if let Some(lock) = slot_lock.take() {
            lock.release().await;
        }

        // Wait for job completion while keeping AIRun.lastHeartbeatAt alive.
        let job =
            match wait_with_heartbeat(&self.config.pool, self.config.run_id, job_id, &cmd).await {
                Ok(job) => job,
                Err(error) => {
                    let message = format!("Lost contact while waiting for job {job_id}: {error}");
                    {
                        let mut state = self.state.lock().await;
                        if let Some(entry) = state.executed_commands.get_mut(cmd_index) {
                            if let Some(run) = entry.execution.as_mut() {
                                run.status = CommandRunStatus::Failed;
                                run.error_message = Some(message.clone());
                                run.completed_at = Some(iso_time(Utc::now()));
                            }
                        }
                    }
                    self.persist_executed_plan_logged(
                        PlanExecutionStatus::Running,
                        "wait_lost_contact",
                        true,
                    )
                    .await;
                    return tool_error(message);
                }
            };

        let ran = job.ran();
        let completed_at = Utc::now();

        // Capture GitOps revertWatch after the change succeeded or ran in part.
        let revert_watch = match (&gitops_inspection, ran) {
            (Some(insp), Ran::ToItsEnd | Ran::InPart) if job.succeeded() => {
                insp.changed(&self.config.pool, &self.config.suggestion, &cmd)
                    .await
            }
            _ => None,
        };

        // Apply deterministic Cloud undo command from the agent's replaced-value output.
        let cloud_undo = if cmd.step_type == CommandStepType::ResourceCommand
            && job.succeeded()
            && cmd.resource_type.is_some_and(AiResourceType::is_cloud)
        {
            derive_cloud_undo_command(
                cmd.resource_type,
                &cmd.command,
                job.output.as_deref().unwrap_or_default(),
            )
        } else {
            None
        };

        // Update persisted PlanCommand outcome.
        let (final_succeeded, llm_output, error_message) = {
            let mut state = self.state.lock().await;
            let entry = &mut state.executed_commands[cmd_index];
            let run = entry
                .execution
                .get_or_insert_with(|| CommandRun::new(CommandRunStatus::Running));
            job.settle(run, false, completed_at);
            if let Some(watch) = revert_watch {
                entry.revert_watch = Some(watch);
            }
            if let Some(undo_cmd) = cloud_undo {
                entry.rollback_command = Some(undo_cmd);
            }
            let raw_output = run.output.clone().unwrap_or_default();
            let redacted = ToolResultSerializer::redact_and_omit_embedded_data(
                &raw_output,
                RedactionOptions::default(),
            )
            .text;
            let clipped = if js::length(&redacted) > MAX_LLM_OUTPUT_CHARS {
                format!(
                    "{}\n... [truncated]",
                    js::slice(&redacted, MAX_LLM_OUTPUT_CHARS)
                )
            } else {
                redacted
            };
            (job.succeeded(), clipped, run.error_message.clone())
        };

        self.persist_executed_plan_logged(
            PlanExecutionStatus::Running,
            "final_command_outcome",
            true,
        )
        .await;

        if final_succeeded {
            RunToolOutcome {
                success: true,
                text: format!(
                    "Command #{} SUCCEEDED (exitCode={:?}): `{}`\nOutput:\n{}",
                    cmd.sequence,
                    job.exit_code,
                    cmd.command,
                    if llm_output.is_empty() {
                        "(no output)"
                    } else {
                        &llm_output
                    }
                ),
                error_message: None,
                row_count: 1,
                citation_label: Some(format!("Executed command #{}", cmd.sequence)),
            }
        } else {
            let ran_note = match ran {
                Ran::Never => "The command NEVER started on the target.",
                Ran::Unknown => {
                    "Whether the command ran is UNKNOWN (agent took the job but did not report back). Inspect target state before trying anything else."
                }
                Ran::InPart => {
                    "The command started and was interrupted before completing. Inspect target state before trying anything else."
                }
                Ran::ToItsEnd => "The command exited with a non-zero status.",
            };
            RunToolOutcome {
                success: false,
                text: format!(
                    "Command #{} FAILED: `{}`\n{}\nError: {}\nOutput:\n{}",
                    cmd.sequence,
                    cmd.command,
                    ran_note,
                    error_message.as_deref().unwrap_or("unknown error"),
                    if llm_output.is_empty() {
                        "(no output)"
                    } else {
                        &llm_output
                    }
                ),
                error_message,
                row_count: 0,
                citation_label: Some(format!("Failed command #{}", cmd.sequence)),
            }
        }
    }

    pub(super) async fn persist_executed_plan(
        &self,
        status: PlanExecutionStatus,
    ) -> Result<(), sqlx::Error> {
        let commands = self.state.lock().await.executed_commands.clone();
        if commands.is_empty() {
            return Ok(());
        }
        let started_at = commands
            .first()
            .and_then(|c| c.execution.as_ref())
            .and_then(|r| r.started_at.clone())
            .or_else(|| Some(iso_time(Utc::now())));
        let plan = CommandPlan {
            commands,
            execution_status: Some(status),
            execution_started_at: started_at,
            execution_completed_at: None,
            rollback_status: None,
            rollback_heartbeat_at: None,
            telemetry_verification_baseline: None,
        };
        let mut conn = self.config.pool.acquire().await?;
        stored_plan::write(&mut conn, self.config.suggestion.id, &plan).await
    }

    pub(super) async fn is_suggestion_still_planning(&self) -> Result<bool, sqlx::Error> {
        let status: Option<String> = sqlx::query_scalar(
            r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.config.suggestion.id)
        .fetch_optional(&self.config.pool)
        .await?;
        Ok(status.as_deref() == Some(SuggestionStatus::Planning.as_str()))
    }
}

#[cfg(test)]
#[path = "validation_and_exec_coverage_tests.rs"]
mod coverage_tests;
