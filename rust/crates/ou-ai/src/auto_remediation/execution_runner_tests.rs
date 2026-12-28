use super::*;
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::suggestion::SuggestionType;
use crate::llm::{LLMToolCall, StopReason};
use crate::run_limits::PgAiRunLimitsReader;
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::{LlmLogRecord, LlmLogStatus};
use crate::toolbox::ClickHouseQueryClient;
use async_trait::async_trait;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use std::collections::VecDeque;
use std::sync::Mutex;

#[derive(Debug)]
struct ScriptedToolLlm {
    turns: Mutex<VecDeque<(String, Option<Vec<LLMToolCall>>)>>,
}

impl ScriptedToolLlm {
    fn new(turns: Vec<(String, Option<Vec<LLMToolCall>>)>) -> Self {
        Self {
            turns: Mutex::new(VecDeque::from(turns)),
        }
    }
}

#[async_trait]
impl ProjectLlm for ScriptedToolLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }
    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let (content, tool_calls) = self
            .turns
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or_else(|| ("Completed analysis.".to_string(), None));
        let stop_reason = if tool_calls.is_some() {
            Some(StopReason::ToolUse)
        } else {
            Some(StopReason::Stop)
        };
        Ok(AiLogResponse {
            content,
            tool_calls,
            stop_reason,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord {
                project_id: request.project_id,
                llm_provider_id: None,
                llm_provider_name: Some("Test".to_string()),
                llm_type: Some("OpenAI".to_string()),
                model_name: Some("gpt-test".to_string()),
                is_global_provider: false,
                cost_in_usd_cents: 0,
                cost_per_million_tokens_in_usd_cents: None,
                was_billed: false,
                status: LlmLogStatus::Success,
                status_message: None,
                feature: Some(request.feature),
                request_prompt: None,
                response_preview: None,
                incident_id: request.incident_id,
                alert_id: request.alert_id,
                scheduled_maintenance_id: None,
                user_id: None,
                ai_run_id: request.ai_run_id,
                request_started_at: None,
                request_completed_at: None,
                duration_ms: Some(10),
                total_tokens: 100,
                completion_tokens: 50,
                cached_input_tokens: 0,
                cache_creation_tokens: 0,
            },
        })
    }
}

#[derive(Debug)]
struct NoopProjectLlm;

#[async_trait]
impl ProjectLlm for NoopProjectLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }
    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("unused in prepare test".to_string()))
    }
}

fn test_services(pool: &PgPool) -> (QueuedRunServices, RemediationServices) {
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let remediation =
        RemediationServices::new(pool.clone(), db, Arc::new(RecordedChannels::default()));
    let services = QueuedRunServices {
        pool: pool.clone(),
        clickhouse: None,
        project_llm: Arc::new(NoopProjectLlm),
        run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
        external_mcp: None,
        model_service: None,
        remediation: Some(remediation.clone()),
        recording_sample_percent: 0,
    };
    (services, remediation)
}

fn blank_suggestion(project_id: Uuid, incident_id: Uuid) -> Suggestion {
    Suggestion {
        id: Uuid::new_v4(),
        project_id,
        incident_id: Some(incident_id),
        alert_id: None,
        ai_run_id: None,
        auto_remediation_rule_id: None,
        rule_name_snapshot: None,
        suggestion_type: SuggestionType::CommandPlan,
        command_plan: None,
        mcp_tool_call_plan: None,
        verification_window_minutes: None,
        resource_type: None,
        resource_id: None,
        kubernetes_cluster_id: None,
        created_at: Some(Utc::now()),
        updated_at: Some(Utc::now()),
        approved_at: None,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        runbook_track_record: None,
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    }
}

#[tokio::test]
async fn prepare_resource_round_fails_closed_when_what_it_must_tell_cannot_be_read(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let account_id = Uuid::new_v4();
    let agent_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi") VALUES ($1, 1, 'IaCFailClosed', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("iac-fc-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", version, "projectId", name, provider, "accountId", environment, "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled")
           VALUES ($1, 1, $2, 'AWS Prod', 'aws', '123456789012', 'Production', 'Automatic', TRUE, TRUE)"#,
    )
    .bind(account_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES ($1, 1, $2, 'AwsAccount', $3, '123456789012', 'connected', $4, '{"resourceType":"AwsAccount","resourceIdentifier":"123456789012","allowWrites":true}'::jsonb)"#,
    )
    .bind(agent_id)
    .bind(project_id)
    .bind(account_id)
    .bind(now)
    .execute(&pool)
    .await?;

    let (services, remediation) = test_services(&pool);
    let mut fix = blank_suggestion(project_id, incident_id);
    fix.resource_type = Some("AwsAccount".to_string());
    fix.resource_id = Some(account_id);
    let round_ref = RoundReference {
        suggestion_id: fix.id,
        created_at: now,
    };
    let gates = super::super::target_access::ProjectAiGates {
        is_ai_enabled: true,
        has_llm_provider: true,
        automatic_incident_remediation: true,
        automatic_alert_remediation: true,
    };

    let prep_ctx = RoundPrepContext {
        services: &services,
        remediation: &remediation,
        fix: &fix,
        subject: Subject::Incident(incident_id),
        run_id: Uuid::new_v4(),
        snapshot_full_auto: true,
        round_ref,
        gates: &gates,
    };
    // Each in turn fails with a real PostgreSQL error, while the account, the hold and the breaker
    // are still read: the rounds before this one, and the tags of what the incident is linked to.
    for (broken, mended, expected) in [
        (
            r#"ALTER TABLE "AutoRemediationSuggestion" RENAME COLUMN "verificationNote" TO gone"#,
            r#"ALTER TABLE "AutoRemediationSuggestion" RENAME COLUMN gone TO "verificationNote""#,
            "could not read the earlier remediation rounds",
        ),
        (
            r#"ALTER TABLE "CloudResource" RENAME COLUMN "cloudTags" TO gone"#,
            r#"ALTER TABLE "CloudResource" RENAME COLUMN gone TO "cloudTags""#,
            "IaC protection check",
        ),
    ] {
        sqlx::query(broken).execute(&pool).await?;
        let result =
            prepare_resource_round(&prep_ctx, AiResourceType::AwsAccount, account_id).await;
        let err = result
            .err()
            .ok_or("expected prepare_resource_round to fail closed")?;
        assert!(err.contains(expected), "unexpected error: {err}");
        sqlx::query(mended).execute(&pool).await?;
    }
    Ok(())
}

/// A rule of commands that was saved before rules were simplified, and an incident of its project
/// on a cluster that takes fixes: the project, the incident, the cluster and the rule.
async fn old_rule_of_commands_on_a_cluster(
    pool: &PgPool,
) -> Result<[Uuid; 4], Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi") VALUES ($1, 1, 'HoldFailClosed', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("hold-fc-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isArchived") VALUES ($1, 1, $2, 'Open', $3, '#dc2626', 1, TRUE, FALSE)"#)
        .bind(inc_state).bind(project_id).bind(format!("is-{}", inc_state.simple())).execute(pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived") VALUES ($1, 1, $2, 'SEV1', $3, '#dc2626', 1, FALSE)"#)
        .bind(inc_sev).bind(project_id).bind(format!("sev-{}", inc_sev.simple())).execute(pool).await?;
    sqlx::query(r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "declaredAt") VALUES ($1, 1, $2, 'Pod Crash', $3, $4, $5, $6)"#)
        .bind(incident_id).bind(project_id).bind(format!("inc-{}", incident_id.simple())).bind(inc_state).bind(inc_sev).bind(now).execute(pool).await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier", "aiRemediationMode")
           VALUES ($1, 1, $2, 'prod-eks', 'prod-eks', 'prod-eks', 'Automatic')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" ("_id", version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", posture)
           VALUES (gen_random_uuid(), 1, $1, $2, 'connected', $3, '{"clusterIdentifier":"prod-eks","inCluster":true,"allowWrites":true}'::jsonb)"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(now)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ($1, $2)"#,
    )
    .bind(incident_id)
    .bind(cluster_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", version, "projectId", name, "triggerEntityType", "isEnabled", fixes, "remediationAction", "aiComposesCommands", "aiSelectsRunbook", "executionMode")
           VALUES ($1, 1, $2, 'Legacy Command Rule', 'Incident', TRUE, TRUE, 'CommandsOnRunners', TRUE, FALSE, 'FullAuto')"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok([project_id, incident_id, cluster_id, rule_id])
}

/// Changes that hold one rollout of the Deployment shop/checkout, 40 minutes ago.
#[derive(Debug)]
struct OneRollout {
    id: Uuid,
    cluster: Uuid,
}

#[async_trait]
impl ClickHouseQueryClient for OneRollout {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        if !sql.contains("FROM ChangeEventV1") {
            return Ok(Vec::new());
        }
        let at = Utc::now() - chrono::Duration::minutes(40);
        Ok(vec![serde_json::json!({
            "_id": self.id, "time": at.format("%Y-%m-%d %H:%M:%S").to_string(),
            "eventType": "deployment", "title": "Rolled out shop/checkout",
            "primaryEntityId": null,
            "attributes": {
                "oneuptime.kubernetes.cluster.id": self.cluster,
                "k8s.namespace.name": "shop", "k8s.deployment.name": "checkout",
            },
        })])
    }
}

#[tokio::test]
async fn a_rules_fix_is_told_which_rollouts_it_can_undo_on_its_clusters(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [project_id, incident_id, cluster, rule_id] =
        old_rule_of_commands_on_a_cluster(&pool).await?;
    let (mut services, remediation) = test_services(&pool);
    let id = Uuid::new_v4();
    services.clickhouse = Some(Arc::new(OneRollout { id, cluster }));
    let mut fix = blank_suggestion(project_id, incident_id);
    fix.auto_remediation_rule_id = Some(rule_id);
    // A cluster takes fixes only where the project has a language model.
    let mut gates = get_project_gates(&pool, project_id).await?;
    gates.has_llm_provider = true;
    let ctx = RoundPrepContext {
        services: &services,
        remediation: &remediation,
        fix: &fix,
        subject: Subject::Incident(incident_id),
        run_id: Uuid::new_v4(),
        snapshot_full_auto: false,
        round_ref: RoundReference {
            suggestion_id: fix.id,
            created_at: Utc::now(),
        },
        gates: &gates,
    };
    let PreparedRound::Ready(round) = prepare_rule_round(&ctx, rule_id).await? else {
        return Err("no round".into());
    };
    let (_, rollouts) = round
        .brief
        .split_once("\nRollouts roll_back_change can undo in this round:\n")
        .ok_or_else(|| format!("no rollouts in:\n{}", round.brief))?;
    assert!(
        rollouts.starts_with("- Deployment \"shop/checkout\" at "),
        "{rollouts}"
    );
    assert!(
        rollouts.ends_with(&format!(" [changeId: {id}]")),
        "{rollouts}"
    );
    Ok(())
}

#[tokio::test]
async fn prepare_rule_round_fails_closed_when_cluster_hold_check_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [project_id, incident_id, _, rule_id] = old_rule_of_commands_on_a_cluster(&pool).await?;

    // Drop AutoRemediationSuggestion in this isolated DB so find_round_holding_cluster fails
    // with a real PostgreSQL error while rule + cluster status reads succeed.
    sqlx::query(r#"DROP TABLE "AutoRemediationSuggestion" CASCADE"#)
        .execute(&pool)
        .await?;

    let (services, remediation) = test_services(&pool);
    let mut fix = blank_suggestion(project_id, incident_id);
    fix.auto_remediation_rule_id = Some(rule_id);
    let round_ref = RoundReference {
        suggestion_id: fix.id,
        created_at: Utc::now(),
    };
    let gates = super::super::target_access::ProjectAiGates {
        is_ai_enabled: true,
        has_llm_provider: true,
        automatic_incident_remediation: true,
        automatic_alert_remediation: true,
    };

    let prep_ctx = RoundPrepContext {
        services: &services,
        remediation: &remediation,
        fix: &fix,
        subject: Subject::Incident(incident_id),
        run_id: Uuid::new_v4(),
        snapshot_full_auto: false,
        round_ref,
        gates: &gates,
    };
    let result = prepare_rule_round(&prep_ctx, rule_id).await;
    let err = result
        .err()
        .ok_or("expected prepare_rule_round to fail closed on cluster hold lookup error")?;
    assert!(
        err.contains("active remediation hold"),
        "unexpected error: {err}"
    );
    Ok(())
}

/// A rule of commands on Runners, and the Runners they may run on.
struct RuleOfCommands<'a> {
    name: &'a str,
    /// Whether it was saved before rules were simplified.
    is_old: bool,
    runner: Option<Uuid>,
    command_runners: &'a [Uuid],
    reaches: &'a [Uuid],
}

#[tokio::test]
async fn a_rules_commands_reach_only_the_runners_it_names() -> Result<(), Box<dyn std::error::Error>>
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi") VALUES ($1, 1, 'Shop', 'shop', TRUE)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isArchived") VALUES ($1, 1, $2, 'Open', 'open', '#dc2626', 1, TRUE, FALSE)"#)
        .bind(state_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived") VALUES ($1, 1, $2, 'SEV1', 'sev1', '#dc2626', 1, FALSE)"#)
        .bind(severity_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "declaredAt") VALUES ($1, 1, $2, 'Checkout is down', 'checkout-is-down', $3, $4, NOW())"#)
        .bind(incident_id)
        .bind(project_id)
        .bind(state_id)
        .bind(severity_id)
        .execute(&pool)
        .await?;

    let [picked, command_runner, another, closed] = std::array::from_fn(|_| Uuid::new_v4());
    let runners = [
        (picked, "picked", true),
        (command_runner, "command-runner", true),
        (another, "another", true),
        (closed, "closed", false),
    ];
    for (id, name, takes_ai_commands) in runners {
        sqlx::query(
            r#"INSERT INTO "Runner" ("_id", version, "projectId", name, slug, key, "connectionStatus", "lastAlive", "canRunAiCommands")
               VALUES ($1, 1, $2, $3, $3, $3, 'connected', NOW(), $4)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(takes_ai_commands)
        .execute(&pool)
        .await?;
    }

    let (services, remediation) = test_services(&pool);
    let gates = get_project_gates(&pool, project_id).await?;
    for rule in [
        RuleOfCommands {
            name: "an old rule that names no Runner",
            is_old: true,
            runner: None,
            command_runners: &[],
            reaches: &[],
        },
        RuleOfCommands {
            name: "an old rule with Command Runners",
            is_old: true,
            runner: Some(picked),
            command_runners: &[command_runner, closed],
            reaches: &[picked, command_runner],
        },
        RuleOfCommands {
            name: "a rule with Command Runners left over",
            is_old: false,
            runner: Some(picked),
            command_runners: &[command_runner],
            reaches: &[picked],
        },
        RuleOfCommands {
            name: "a rule whose Runner takes no AI commands",
            is_old: false,
            runner: Some(closed),
            command_runners: &[],
            reaches: &[],
        },
    ] {
        let rule_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AutoRemediationRule" ("_id", version, "projectId", name, "triggerEntityType", "isEnabled", fixes, "remediationAction", "aiComposesCommands", "executionMode", "runnerId", "commandAllowlist")
               VALUES ($1, 1, $2, $3, 'Incident', TRUE, TRUE, 'OneUptimeAI', $4, 'FullAuto', $5, '["systemctl restart *"]'::jsonb)"#,
        )
        .bind(rule_id)
        .bind(project_id)
        .bind(rule.name)
        .bind(rule.is_old)
        .bind(rule.runner)
        .execute(&pool)
        .await?;
        for runner in rule.command_runners {
            sqlx::query(
                r#"INSERT INTO "AutoRemediationRuleRunner" ("autoRemediationRuleId", "runnerId") VALUES ($1, $2)"#,
            )
            .bind(rule_id)
            .bind(runner)
            .execute(&pool)
            .await?;
        }

        let mut fix = blank_suggestion(project_id, incident_id);
        fix.auto_remediation_rule_id = Some(rule_id);
        let round = prepare_rule_round(
            &RoundPrepContext {
                services: &services,
                remediation: &remediation,
                fix: &fix,
                subject: Subject::Incident(incident_id),
                run_id: Uuid::new_v4(),
                snapshot_full_auto: true,
                round_ref: RoundReference {
                    suggestion_id: fix.id,
                    created_at: Utc::now(),
                },
                gates: &gates,
            },
            rule_id,
        )
        .await?;
        let PreparedRound::Ready(round) = round else {
            return Err(format!("{}: no round", rule.name).into());
        };

        let listed = round.toolkit.list_targets().await;
        assert!(listed.success, "{}: {}", rule.name, listed.text);
        for (id, runner, _) in runners {
            let is_reached = rule.reaches.contains(&id);
            assert_eq!(
                listed.text.contains(&id.to_string()),
                is_reached,
                "{}, {runner}: {}",
                rule.name,
                listed.text
            );

            let command = serde_json::json!({
                "stepType": "Bash",
                "runnerId": id.to_string(),
                "command": "systemctl restart checkout",
                "rationale": "The service hangs.",
                "expectedEffect": "Checkout answers again."
            });
            let command = command.as_object().cloned().unwrap_or_default();
            let refusal = round.toolkit.propose_one_command(&command).await.err();
            let is_named = rule.runner == Some(id) || rule.command_runners.contains(&id);
            let expected = if is_reached {
                None
            } else if is_named && (rule.is_old || rule.runner == Some(id)) {
                Some("Runner not found in this project, or it does not accept AI commands. Use list_command_targets.".to_string())
            } else {
                Some("This rule names the Runners its commands may run on, and this runnerId is not one of them. Use list_command_targets.".to_string())
            };
            assert_eq!(refusal, expected, "{}, {runner}", rule.name);
        }
    }
    Ok(())
}

#[tokio::test]
async fn prepare_cluster_resource_rule_rounds_and_early_exits_live_pg(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let cluster_ready = Uuid::new_v4();
    let cluster_no_agent = Uuid::new_v4();
    let cluster_not_ready = Uuid::new_v4();
    let cluster_held = Uuid::new_v4();
    let cluster_tripped = Uuid::new_v4();
    let host_ready = Uuid::new_v4();
    let host_no_agent = Uuid::new_v4();
    let host_not_ready = Uuid::new_v4();
    let host_held = Uuid::new_v4();
    let host_tripped = Uuid::new_v4();
    let aws_acct = Uuid::new_v4();
    let cloud_res = Uuid::new_v4();
    let rule_disabled = Uuid::new_v4();
    let rule_runbooks_only = Uuid::new_v4();
    let rule_oneuptime_ai = Uuid::new_v4();
    let rule_legacy = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi") VALUES ($1, 1, 'ExecRunner', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("exec-run-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", version, "projectId", name, slug, "llmType", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents")
           VALUES (gen_random_uuid(), 1, $1, 'OpenAI', $2, 'OpenAI', TRUE, FALSE, 100)"#,
    )
    .bind(project_id)
    .bind(format!("llm-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
           VALUES ($1, 1, $2, 'Open', 'open', 1, TRUE, FALSE, FALSE, '#ff0000')"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, "order", color)
           VALUES ($1, 1, $2, 'Sev1', 'sev1', 1, '#ff0000')"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'OOM CrashLoop', 'oom-crashloop', 'pods restarting', $3, $4, 1, 'INC-1', NOW())"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;

    // Seed clusters
    for (cid, name, mode, allowlist) in [
        (
            cluster_ready,
            "c-ready",
            "RequireApproval",
            serde_json::json!(["kubectl rollout restart *"]),
        ),
        (
            cluster_no_agent,
            "c-no-agent",
            "Automatic",
            serde_json::json!([]),
        ),
        (
            cluster_not_ready,
            "c-off",
            "Disabled",
            serde_json::json!([]),
        ),
        (cluster_held, "c-held", "Automatic", serde_json::json!([])),
        (
            cluster_tripped,
            "c-tripped",
            "Automatic",
            serde_json::json!([]),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier", "aiRemediationMode", "isAiInvestigationEnabled", "aiKubectlCommandAllowlist")
               VALUES ($1, 1, $2, $3, $3, $3, $4, TRUE, $5)"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(name)
        .bind(mode)
        .bind(allowlist)
        .execute(&pool)
        .await?;
    }
    let mut ready_agent_id = Uuid::nil();
    for (cid, ident, online, writes) in [
        (cluster_ready, "c-ready", true, true),
        (cluster_not_ready, "c-off", false, false),
        (cluster_held, "c-held", true, true),
        (cluster_tripped, "c-tripped", true, true),
    ] {
        let aid = Uuid::new_v4();
        if cid == cluster_ready {
            ready_agent_id = aid;
        }
        sqlx::query(
            r#"INSERT INTO "KubernetesAiAgent" ("_id", version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", posture)
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(aid)
        .bind(project_id)
        .bind(cid)
        .bind(if online { "connected" } else { "disconnected" })
        .bind(now)
        .bind(serde_json::json!({ "clusterIdentifier": ident, "inCluster": true, "allowWrites": writes }))
        .execute(&pool)
        .await?;
    }
    for cid in [cluster_ready, cluster_held, cluster_tripped] {
        sqlx::query(r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ($1, $2)"#)
            .bind(incident_id).bind(cid).execute(&pool).await?;
    }

    // Seed active hold on cluster_held + breaker-tripped suggestions on cluster_tripped + prior CommandPlan round
    let prior_plan = serde_json::json!({
        "executionStatus": "Completed",
        "rollbackStatus": "Succeeded",
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "runnerId": ready_agent_id.to_string(),
            "runnerNameSnapshot": "Kubernetes AI agent",
            "kubernetesClusterId": cluster_ready.to_string(),
            "command": "kubectl rollout restart deploy/api -n prod",
            "rationale": "Clear stuck pods",
            "expectedEffect": "Pods recover",
            "timeoutInMs": 30000,
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": true,
            "execution": { "status": "Succeeded" }
        }]
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "kubernetesClusterId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "verificationStatus", "verificationNote", "commandPlan", "createdAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, 'Held round', 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Pending', 'watching', $4, $5)"#,
    )
    .bind(project_id).bind(incident_id).bind(cluster_held).bind(&prior_plan).bind(now - chrono::Duration::minutes(2))
    .execute(&pool).await?;

    for i in 0..MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "kubernetesClusterId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "createdAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, $4, 'AutoExecuted', 'FullAuto', 'CommandPlan', $5)"#,
        )
        .bind(project_id).bind(incident_id).bind(cluster_tripped).bind(format!("Trip {i}")).bind(now - chrono::Duration::minutes(5))
        .execute(&pool).await?;
    }

    // Seed hosts + AWS account with linked Terraform CloudResource
    for (hid, name, mode) in [
        (host_ready, "h-ready", "RequireApproval"),
        (host_no_agent, "h-no-agent", "Automatic"),
        (host_not_ready, "h-off", "Disabled"),
        (host_held, "h-held", "Automatic"),
        (host_tripped, "h-tripped", "Automatic"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier", "aiRemediationMode", "isAiInvestigationEnabled", "aiCommandAllowlist")
               VALUES ($1, 1, $2, $3, $3, $3, $4, TRUE, '["systemctl restart *"]'::jsonb)"#,
        )
        .bind(hid).bind(project_id).bind(name).bind(mode).execute(&pool).await?;
    }
    let host_agent_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES ($1, 1, $2, 'Host', $3, 'h-ready', 'connected', $4, '{"resourceType":"Host","resourceIdentifier":"h-ready","reachable":true,"allowWrites":true}'::jsonb),
                  (gen_random_uuid(), 1, $2, 'Host', $5, 'h-off', 'disconnected', $4, '{"reachable":false,"allowWrites":false}'::jsonb),
                  (gen_random_uuid(), 1, $2, 'Host', $6, 'h-held', 'connected', $4, '{"resourceType":"Host","resourceIdentifier":"h-held","reachable":true,"allowWrites":true}'::jsonb),
                  (gen_random_uuid(), 1, $2, 'Host', $7, 'h-tripped', 'connected', $4, '{"resourceType":"Host","resourceIdentifier":"h-tripped","reachable":true,"allowWrites":true}'::jsonb)"#,
    )
    .bind(host_agent_id).bind(project_id).bind(host_ready).bind(now).bind(host_not_ready).bind(host_held).bind(host_tripped).execute(&pool).await?;

    // Seed active hold on host_held + hourly breaker-tripped suggestions on host_tripped.
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "resourceType", "resourceId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "verificationStatus", "verificationNote", "createdAt")
           VALUES (gen_random_uuid(), 1, $1, $2, 'Host', $3, 'Held host round', 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Pending', 'watching', $4)"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .bind(host_held)
    .bind(now - chrono::Duration::minutes(2))
    .execute(&pool)
    .await?;

    for i in 0..MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "resourceType", "resourceId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "createdAt")
               VALUES (gen_random_uuid(), 1, $1, $2, 'Host', $3, $4, 'AutoExecuted', 'FullAuto', 'CommandPlan', $5)"#,
        )
        .bind(project_id)
        .bind(incident_id)
        .bind(host_tripped)
        .bind(format!("Host trip {i}"))
        .bind(now - chrono::Duration::minutes(5))
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", version, "projectId", name, provider, "accountId", environment, "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled")
           VALUES ($1, 1, $2, 'AWS Prod', 'aws', '123456789012', 'Production', 'Automatic', TRUE, TRUE)"#,
    )
    .bind(aws_acct).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES (gen_random_uuid(), 1, $1, 'AwsAccount', $2, '123456789012', 'connected', $3, '{"resourceType":"AwsAccount","resourceIdentifier":"123456789012","reachable":true,"allowWrites":true}'::jsonb)"#,
    )
    .bind(project_id).bind(aws_acct).bind(now).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", version, "projectId", name, slug, "resourceIdentifier", "providerResourceId", "cloudResourceKind", "cloudProvider", "cloudAccountId", "cloudRegion", "cloudResourceType", "cloudTags")
           VALUES ($1, 1, $2, 'checkout-ecs', 'checkout-ecs', 'arn:aws:ecs:us-east-1:123456789012:service/prod/checkout', 'arn:aws:ecs:us-east-1:123456789012:service/prod/checkout', 'resource', 'aws', '123456789012', 'us-east-1', 'ecs-service', '{"managed-by":"terraform"}'::jsonb)"#,
    )
    .bind(cloud_res).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentCloudResource" ("incidentId", "cloudResourceId") VALUES ($1, $2)"#,
    )
    .bind(incident_id)
    .bind(cloud_res)
    .execute(&pool)
    .await?;

    // Seed Runner + Rules
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", version, "projectId", name, slug, key, "connectionStatus", "lastAlive", "canRunAiCommands")
           VALUES ($1, 1, $2, 'Ops Runner', $3, 'rk-exec', 'connected', NOW(), TRUE)"#,
    )
    .bind(runner_id).bind(project_id).bind(format!("r-{}", runner_id.simple())).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", version, "projectId", name, "triggerEntityType", "isEnabled", fixes, "remediationAction", "aiComposesCommands", "aiSelectsRunbook", "executionMode", "runnerId")
           VALUES
           ($1, 1, $5, 'Disabled Rule', 'Incident', FALSE, TRUE, 'OneUptimeAi', FALSE, FALSE, 'Suggest', $6),
           ($2, 1, $5, 'Runbooks Only', 'Incident', TRUE, TRUE, 'Runbooks', FALSE, FALSE, 'Suggest', NULL),
           ($3, 1, $5, 'AI Empty Allowlist', 'Incident', TRUE, TRUE, 'OneUptimeAi', FALSE, FALSE, 'FullAuto', $6),
           ($4, 1, $5, 'Legacy Runner Rule', 'Incident', TRUE, TRUE, 'CommandsOnRunners', TRUE, FALSE, 'FullAuto', $6)"#,
    )
    .bind(rule_disabled).bind(rule_runbooks_only).bind(rule_oneuptime_ai).bind(rule_legacy).bind(project_id).bind(runner_id)
    .execute(&pool).await?;

    let (services, remediation) = test_services(&pool);
    let gates = get_project_gates(&pool, project_id).await?;
    let fix = blank_suggestion(project_id, incident_id);
    // Insert a Planning suggestion so downgrade_suggestion_to_suggest updates a real row.
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Planning', 'FullAuto', 'CommandPlan')"#,
    )
    .bind(fix.id).bind(project_id).bind(incident_id).execute(&pool).await?;

    let round_ref = RoundReference {
        suggestion_id: fix.id,
        created_at: now,
    };
    let run_id = Uuid::new_v4();
    let prep_ctx = RoundPrepContext {
        services: &services,
        remediation: &remediation,
        fix: &fix,
        subject: Subject::Incident(incident_id),
        run_id,
        snapshot_full_auto: true,
        round_ref,
        gates: &gates,
    };

    // Cluster prepare branches: missing, no agent, not ready, mode downgrade (Ready), hold downgrade (Ready), breaker downgrade (Ready)
    assert!(matches!(
        prepare_cluster_round(&prep_ctx, Uuid::new_v4()).await?,
        PreparedRound::NoneApplicable(_)
    ));
    assert!(matches!(
        prepare_cluster_round(&prep_ctx, cluster_no_agent).await?,
        PreparedRound::NoneApplicable(_)
    ));
    assert!(matches!(
        prepare_cluster_round(&prep_ctx, cluster_not_ready).await?,
        PreparedRound::NoneApplicable(_)
    ));
    // The rounds before are those of the fix's own cluster.
    let on_cluster = |id: Uuid| Suggestion {
        kubernetes_cluster_id: Some(id),
        ..fix.clone()
    };
    let (of_ready, of_held) = (on_cluster(cluster_ready), on_cluster(cluster_held));
    let ready_ctx = RoundPrepContext {
        fix: &of_ready,
        ..prep_ctx
    };
    let held_ctx = RoundPrepContext {
        fix: &of_held,
        ..prep_ctx
    };
    let r_ready = prepare_cluster_round(&ready_ctx, cluster_ready).await?;
    let earlier_rounds = "# Previous remediation attempts on this cluster for this signal";
    // The incident's earlier round was on another cluster.
    assert!(
        matches!(r_ready, PreparedRound::Ready(ref rr) if rr.mode == ToolkitMode::Suggest && !rr.brief.contains(earlier_rounds))
    );
    let r_held = prepare_cluster_round(&held_ctx, cluster_held).await?;
    assert!(
        matches!(r_held, PreparedRound::Ready(ref rr) if rr.mode == ToolkitMode::Suggest && rr.brief.contains("currently held") && rr.brief.contains(earlier_rounds))
    );
    let r_trip = prepare_cluster_round(&prep_ctx, cluster_tripped).await?;
    assert!(
        matches!(r_trip, PreparedRound::Ready(ref rr) if rr.mode == ToolkitMode::Suggest && rr.brief.contains("hourly auto-execution limit"))
    );

    // Resource prepare branches: missing, no agent, not ready, mode downgrade (Host), AWS with linked Terraform CloudResource
    assert!(matches!(
        prepare_resource_round(&prep_ctx, AiResourceType::Host, Uuid::new_v4()).await?,
        PreparedRound::NoneApplicable(_)
    ));
    assert!(matches!(
        prepare_resource_round(&prep_ctx, AiResourceType::Host, host_no_agent).await?,
        PreparedRound::NoneApplicable(_)
    ));
    assert!(matches!(
        prepare_resource_round(&prep_ctx, AiResourceType::Host, host_not_ready).await?,
        PreparedRound::NoneApplicable(_)
    ));
    let h_ready = prepare_resource_round(&prep_ctx, AiResourceType::Host, host_ready).await?;
    assert!(matches!(h_ready, PreparedRound::Ready(ref rr) if rr.mode == ToolkitMode::Suggest));
    let h_held = prepare_resource_round(&prep_ctx, AiResourceType::Host, host_held).await?;
    assert!(
        matches!(h_held, PreparedRound::Ready(ref rr) if rr.mode == ToolkitMode::Suggest && rr.brief.contains("currently held"))
    );
    let h_tripped = prepare_resource_round(&prep_ctx, AiResourceType::Host, host_tripped).await?;
    assert!(
        matches!(h_tripped, PreparedRound::Ready(ref rr) if rr.mode == ToolkitMode::Suggest && rr.brief.contains("hourly auto-execution limit"))
    );
    let aws_ready = prepare_resource_round(&prep_ctx, AiResourceType::AwsAccount, aws_acct).await?;
    assert!(
        matches!(aws_ready, PreparedRound::Ready(ref rr) if rr.brief.contains("declared as code by Terraform"))
    );

    // Rule prepare branches: missing, disabled, runbooks-only, empty-allowlist downgrade, legacy with ready/held/breaker clusters
    assert!(matches!(
        prepare_rule_round(&prep_ctx, Uuid::new_v4()).await?,
        PreparedRound::NoneApplicable(_)
    ));
    assert!(matches!(
        prepare_rule_round(&prep_ctx, rule_disabled).await?,
        PreparedRound::NoneApplicable(_)
    ));
    assert!(matches!(
        prepare_rule_round(&prep_ctx, rule_runbooks_only).await?,
        PreparedRound::NoneApplicable(_)
    ));
    let r_ai = prepare_rule_round(&prep_ctx, rule_oneuptime_ai).await?;
    assert!(
        matches!(r_ai, PreparedRound::Ready(ref rr) if rr.mode == ToolkitMode::Suggest && rr.brief.contains("no command allowlist"))
    );
    let r_leg = prepare_rule_round(&prep_ctx, rule_legacy).await?;
    assert!(
        matches!(r_leg, PreparedRound::Ready(ref rr) if rr.mode == ToolkitMode::Suggest && rr.brief.contains("no command allowlist"))
    );
    sqlx::query(
        r#"UPDATE "AutoRemediationRule" SET "commandAllowlist" = '["systemctl restart *"]'::jsonb WHERE "_id" = $1"#,
    )
    .bind(rule_legacy)
    .execute(&pool)
    .await?;
    let r_leg = prepare_rule_round(&prep_ctx, rule_legacy).await?;
    assert!(matches!(r_leg, PreparedRound::Ready(ref rr) if rr.mode == ToolkitMode::FullAuto));

    // why_not_allowed_now for Kubectl, ResourceCommand, Bash, Ssh
    let base_cmd = PlanCommand {
        sequence: 1,
        step_type: CommandStepType::Kubectl,
        runner_id: ready_agent_id.to_string(),
        runner_name_snapshot: "agent".to_string(),
        kubernetes_cluster_id: Some(cluster_ready.to_string()),
        kubernetes_cluster_name_snapshot: Some("c-ready".to_string()),
        kubectl_tier: None,
        resource_type: None,
        resource_id: None,
        resource_name_snapshot: None,
        resource_command_tier: None,
        managed_as_code: None,
        command: "kubectl rollout restart deploy/api -n prod".to_string(),
        rationale: "fix".to_string(),
        expected_effect: "ok".to_string(),
        rollback_command: None,
        timeout_in_ms: 30_000,
        policy_verdict: super::super::command_plan::PolicyVerdict::RequiresApproval,
        was_auto_executed: false,
        execution: None,
        rollback_execution: None,
        git_ops: None,
        revert_watch: None,
        git_ops_lasting_fix: None,
        rolled_back_change_id: None,
        dry_run: None,
        reach: None,
        track_record: None,
    };
    let why_not = why_not_allowed_now(&pool, project_id, &base_cmd).await?;
    assert_eq!(why_not, None);
    let mut res_cmd = base_cmd.clone();
    res_cmd.step_type = CommandStepType::ResourceCommand;
    res_cmd.resource_type = Some(AiResourceType::Host);
    res_cmd.resource_id = Some(host_ready.to_string());
    res_cmd.runner_id = host_agent_id.to_string();
    let why_not = why_not_allowed_now(&pool, project_id, &res_cmd).await?;
    assert_eq!(why_not, None);
    let mut bash_cmd = base_cmd.clone();
    bash_cmd.step_type = CommandStepType::Bash;
    let why_not = why_not_allowed_now(&pool, project_id, &bash_cmd).await?;
    assert_eq!(why_not, None);
    let mut ssh_cmd = base_cmd.clone();
    ssh_cmd.step_type = CommandStepType::Ssh;
    let why_not = why_not_allowed_now(&pool, project_id, &ssh_cmd).await?;
    assert_eq!(
        why_not.as_deref(),
        Some("OneUptime AI runs no command over SSH")
    );
    // Its cluster is gone, or is reached through another agent now.
    let mut gone_cmd = base_cmd.clone();
    gone_cmd.kubernetes_cluster_id = Some(Uuid::new_v4().to_string());
    let why_not = why_not_allowed_now(&pool, project_id, &gone_cmd).await?;
    assert_eq!(why_not.as_deref(), Some("cluster \"c-ready\" was deleted"));
    let mut moved_cmd = base_cmd.clone();
    moved_cmd.runner_id = Uuid::new_v4().to_string();
    let why_not = why_not_allowed_now(&pool, project_id, &moved_cmd).await?;
    assert_eq!(
        why_not.as_deref(),
        Some("cluster \"c-ready\" is reached through another agent now than the one this round composed the change for")
    );

    // execute_command_plan early exits: non-Planning, missing subject, deleted cluster round
    let ai_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'RemediationExecution', 'Running', $3)"#,
    )
    .bind(ai_run_id).bind(project_id).bind(incident_id).execute(&pool).await?;
    let attempt = Attempt::default();
    let non_planning = execute_command_plan(
        &services,
        &remediation,
        ai_run_id,
        None,
        attempt,
        PlanningFix {
            fix: fix.clone(),
            status: Some("Suggested".to_string()),
            is_full_auto: false,
        },
    )
    .await?;
    assert_eq!(non_planning.run_id, ai_run_id);

    let mut no_sub_fix = fix.clone();
    no_sub_fix.incident_id = None;
    assert!(execute_command_plan(
        &services,
        &remediation,
        ai_run_id,
        None,
        attempt,
        PlanningFix {
            fix: no_sub_fix,
            status: Some("Planning".to_string()),
            is_full_auto: false
        },
    )
    .await
    .is_err());

    let mut del_cluster_fix = fix.clone();
    del_cluster_fix.rule_name_snapshot = Some("Kubernetes cluster \"gone-eks\"".to_string());
    let del_res = execute_command_plan(
        &services,
        &remediation,
        ai_run_id,
        None,
        attempt,
        PlanningFix {
            fix: del_cluster_fix,
            status: Some("Planning".to_string()),
            is_full_auto: false,
        },
    )
    .await?;
    assert_eq!(del_res.run_id, ai_run_id);

    // Interrupted earlier attempt (started_commands > 0 -> stranded::settle)
    let sug_stranded = Uuid::new_v4();
    let stranded_plan = serde_json::json!({
        "executionStatus": "Running",
        "commands": [{
            "sequence": 1,
            "stepType": "Bash",
            "runnerId": runner_id.to_string(),
            "runnerNameSnapshot": "Ops Runner",
            "command": "systemctl restart nginx",
            "rationale": "r",
            "expectedEffect": "e",
            "timeoutInMs": 30000,
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": true,
            "execution": { "status": "Running", "runnerJobId": Uuid::new_v4().to_string() }
        }]
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType", "commandPlan")
           VALUES ($1, 1, $2, $3, 'Planning', 'FullAuto', 'CommandPlan', $4)"#,
    )
    .bind(sug_stranded).bind(project_id).bind(incident_id).bind(&stranded_plan).execute(&pool).await?;
    let mut stranded_fix = fix.clone();
    stranded_fix.id = sug_stranded;
    stranded_fix.command_plan = Some(stranded_plan);
    let run_str = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByIncidentId") VALUES ($1, 1, $2, 'RemediationExecution', 'Running', $3)"#)
        .bind(run_str).bind(project_id).bind(incident_id).execute(&pool).await?;
    execute_command_plan(
        &services,
        &remediation,
        run_str,
        None,
        attempt,
        PlanningFix {
            fix: stranded_fix,
            status: Some("Planning".to_string()),
            is_full_auto: true,
        },
    )
    .await?;

    // Unknown resource type + empty target -> NoneApplicable
    for (res_type, res_id) in [
        (Some("BogusKind".to_string()), Some(Uuid::new_v4())),
        (None, None),
    ] {
        let sid = Uuid::new_v4();
        let rid = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType") VALUES ($1, 1, $2, $3, 'Planning', 'Suggest', 'CommandPlan')"#)
            .bind(sid).bind(project_id).bind(incident_id).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByIncidentId") VALUES ($1, 1, $2, 'RemediationExecution', 'Running', $3)"#)
            .bind(rid).bind(project_id).bind(incident_id).execute(&pool).await?;
        let mut f = fix.clone();
        f.id = sid;
        f.rule_name_snapshot = None;
        f.resource_type = res_type;
        f.resource_id = res_id;
        execute_command_plan(
            &services,
            &remediation,
            rid,
            None,
            attempt,
            PlanningFix {
                fix: f,
                status: Some("Planning".to_string()),
                is_full_auto: false,
            },
        )
        .await?;
        let st: String = sqlx::query_scalar(
            r#"SELECT status FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
        )
        .bind(sid)
        .fetch_one(&pool)
        .await?;
        assert_eq!(st, "NoneApplicable");
    }

    // Resource hold & resource breaker downgrades in prepare_resource_round
    let prep_ctx = RoundPrepContext {
        services: &services,
        remediation: &remediation,
        fix: &fix,
        subject: Subject::Incident(incident_id),
        run_id,
        snapshot_full_auto: true,
        round_ref,
        gates: &gates,
    };
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "resourceType", "resourceId", status, "executionMode", "suggestionType", "verificationStatus", "createdAt")
           VALUES (gen_random_uuid(), 1, $1, $2, 'Host', $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Pending', $4)"#,
    )
    .bind(project_id).bind(incident_id).bind(host_ready).bind(now - chrono::Duration::minutes(2)).execute(&pool).await?;
    let held_res_round = prepare_resource_round(&prep_ctx, AiResourceType::Host, host_ready)
        .await
        .map_err(|e| e.to_string())?;
    assert!(matches!(held_res_round, PreparedRound::Ready(r) if r.mode == ToolkitMode::Suggest));

    for i in 0..MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "resourceType", "resourceId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "createdAt")
               VALUES (gen_random_uuid(), 1, $1, $2, 'Host', $3, $4, 'AutoExecuted', 'FullAuto', 'CommandPlan', $5)"#,
        )
        .bind(project_id).bind(incident_id).bind(host_ready).bind(format!("RH-{i}")).bind(now - chrono::Duration::minutes(3)).execute(&pool).await?;
    }
    let brk_res_round = prepare_resource_round(&prep_ctx, AiResourceType::Host, host_ready)
        .await
        .map_err(|e| e.to_string())?;
    assert!(matches!(brk_res_round, PreparedRound::Ready(r) if r.mode == ToolkitMode::Suggest));

    // Rule breaker tripped + legacy CommandsOnRunners with held & breaker-tripped clusters linked to incident
    for cid in [cluster_held, cluster_tripped] {
        sqlx::query(r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ($1, $2) ON CONFLICT DO NOTHING"#)
            .bind(incident_id).bind(cid).execute(&pool).await?;
    }
    let leg_clusters = prepare_rule_round(&prep_ctx, rule_legacy)
        .await
        .map_err(|e| e.to_string())?;
    assert!(matches!(leg_clusters, PreparedRound::Ready(_)));

    for i in 0..MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "autoRemediationRuleId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "createdAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, $4, 'AutoExecuted', 'FullAuto', 'CommandPlan', $5)"#,
        )
        .bind(project_id).bind(incident_id).bind(rule_legacy).bind(format!("RB-{i}")).bind(now - chrono::Duration::minutes(3)).execute(&pool).await?;
    }
    let brk_rule_round = prepare_rule_round(&prep_ctx, rule_legacy)
        .await
        .map_err(|e| e.to_string())?;
    assert!(matches!(brk_rule_round, PreparedRound::Ready(r) if r.mode == ToolkitMode::Suggest));

    // End-to-end execute_command_plan with ScriptedToolLlm + RunnerJob responder:
    // (1) FullAuto succeed -> AutoExecuted (green note)
    // (2) FullAuto fail -> AutoExecuted with any_failed=true (red note)
    // (3) FullAuto downgraded command -> Suggested
    // (4) Suggest propose -> Suggested
    // (5) Suggest with revoked cluster target -> NoneApplicable (kept.is_empty())
    let responder = tokio::spawn({
        let pool = pool.clone();
        async move {
            let end = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
            while tokio::time::Instant::now() < end {
                if let Ok(rows) = sqlx::query(
                    r#"SELECT "_id", script FROM "RunnerJob" WHERE "projectId" = $1 AND status = 'Pending' AND "deletedAt" IS NULL"#,
                )
                .bind(project_id).fetch_all(&pool).await
                {
                    for row in rows {
                        if let Ok(jid) = row.try_get::<Uuid, _>("_id") {
                            let script = row.try_get::<Option<String>, _>("script").ok().flatten().unwrap_or_default();
                            let fail = script.contains("fail-svc");
                            let _ = sqlx::query(
                                r#"UPDATE "RunnerJob" SET status = $2, output = $3, "errorMessage" = $4, "exitCode" = $5, "startedAt" = NOW(), "completedAt" = NOW(), "updatedAt" = NOW() WHERE "_id" = $1"#,
                            )
                            .bind(jid)
                            .bind(if fail { "Failed" } else { "Succeeded" })
                            .bind(if fail { "unit failed" } else { "restarted ok" })
                            .bind(fail.then_some("exit 1"))
                            .bind(if fail { 1_i32 } else { 0_i32 })
                            .execute(&pool).await;
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            }
        }
    });

    // Fresh allowlisted FullAuto rule so breaker is clean
    let rule_exec = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", version, "projectId", name, "triggerEntityType", "isEnabled", fixes, "remediationAction", "aiComposesCommands", "executionMode", "runnerId", "commandAllowlist")
           VALUES ($1, 1, $2, 'Exec Bash Rule', 'Incident', TRUE, TRUE, 'OneUptimeAI', TRUE, 'FullAuto', $3, '["systemctl restart *"]'::jsonb)"#,
    )
    .bind(rule_exec).bind(project_id).bind(runner_id).execute(&pool).await?;

    let run_scripted = |turns: Vec<(String, Option<Vec<LLMToolCall>>)>,
                        exec_mode: &'static str,
                        target_rule: Option<Uuid>,
                        target_cluster: Option<Uuid>| {
        let pool = pool.clone();
        let base_svcs = services.clone();
        let remediation = remediation.clone();
        let base_fix = fix.clone();
        async move {
            let llm: Arc<dyn ProjectLlm> = Arc::new(ScriptedToolLlm::new(turns));
            let mut svcs = base_svcs;
            svcs.project_llm = llm;
            let sid = Uuid::new_v4();
            let rid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "autoRemediationRuleId", "kubernetesClusterId", "ruleNameSnapshot", status, "executionMode", "suggestionType")
                   VALUES ($1, 1, $2, $3, $4, $5, 'Exec Bash Rule', 'Planning', $6, 'CommandPlan')"#,
            )
            .bind(sid).bind(project_id).bind(incident_id).bind(target_rule).bind(target_cluster).bind(exec_mode)
            .execute(&pool).await?;
            sqlx::query(
                r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByIncidentId")
                   VALUES ($1, 1, $2, 'RemediationExecution', 'Running', $3)"#,
            )
            .bind(rid).bind(project_id).bind(incident_id).execute(&pool).await?;
            let mut f = base_fix;
            f.id = sid;
            f.ai_run_id = Some(rid);
            f.auto_remediation_rule_id = target_rule;
            f.kubernetes_cluster_id = target_cluster;
            f.rule_name_snapshot = Some("Exec Bash Rule".to_string());
            let is_auto = exec_mode == "FullAuto";
            let loaded_attempt = Attempt::load(&pool, rid).await?;
            execute_command_plan(
                &svcs,
                &remediation,
                rid,
                None,
                loaded_attempt,
                PlanningFix {
                    fix: f,
                    status: Some("Planning".to_string()),
                    is_full_auto: is_auto,
                },
            )
            .await
            .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
            let st: String = sqlx::query_scalar(
                r#"SELECT status FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
            )
            .bind(sid)
            .fetch_one(&pool)
            .await?;
            Ok::<String, Box<dyn std::error::Error>>(st)
        }
    };

    let tc = |id: &str, name: &str, args: serde_json::Value| LLMToolCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments: args.as_object().cloned().unwrap_or_default(),
        arguments_parse_error: None,
    };

    // (1) FullAuto succeed -> AutoExecuted
    let st_ok = run_scripted(
        vec![
            (
                String::new(),
                Some(vec![tc(
                    "c1",
                    "execute_remediation_command",
                    serde_json::json!({
                        "stepType": "Bash",
                        "runnerId": runner_id.to_string(),
                        "command": "systemctl restart nginx",
                        "rationale": "restart nginx",
                        "expectedEffect": "serving"
                    }),
                )]),
            ),
            ("Restarted nginx cleanly.".to_string(), None),
        ],
        "FullAuto",
        Some(rule_exec),
        None,
    )
    .await?;
    assert_eq!(st_ok, "AutoExecuted");

    // (2) FullAuto command fails -> AutoExecuted (any_failed = true -> red note)
    let st_fail = run_scripted(
        vec![
            (
                String::new(),
                Some(vec![tc(
                    "c2",
                    "execute_remediation_command",
                    serde_json::json!({
                        "stepType": "Bash",
                        "runnerId": runner_id.to_string(),
                        "command": "systemctl restart fail-svc",
                        "rationale": "restart fail-svc",
                        "expectedEffect": "recover"
                    }),
                )]),
            ),
            ("Restart failed.".to_string(), None),
        ],
        "FullAuto",
        Some(rule_exec),
        None,
    )
    .await?;
    assert_eq!(st_fail, "AutoExecuted");

    // (3) FullAuto command NOT in allowlist -> recorded in commands_needing_approval -> Suggested
    let st_down = run_scripted(
        vec![
            (
                String::new(),
                Some(vec![tc(
                    "c3",
                    "execute_remediation_command",
                    serde_json::json!({
                        "stepType": "Bash",
                        "runnerId": runner_id.to_string(),
                        "command": "systemctl reload haproxy",
                        "rationale": "reload haproxy",
                        "expectedEffect": "fresh config"
                    }),
                )]),
            ),
            ("Needs approval.".to_string(), None),
        ],
        "FullAuto",
        Some(rule_exec),
        None,
    )
    .await?;
    assert_eq!(st_down, "Suggested");

    // (4) Suggest mode -> propose_remediation_commands -> Suggested
    let st_sug = run_scripted(
        vec![
            (
                String::new(),
                Some(vec![tc(
                    "c4",
                    "propose_remediation_commands",
                    serde_json::json!({
                        "commands": [{
                            "stepType": "Kubectl",
                            "kubernetesClusterId": cluster_ready.to_string(),
                            "command": "kubectl rollout restart deployment/api -n prod",
                            "rationale": "restart api",
                            "expectedEffect": "healthy pods"
                        }]
                    }),
                )]),
            ),
            ("Proposed kubectl restart.".to_string(), None),
        ],
        "Suggest",
        None,
        Some(cluster_ready),
    )
    .await?;
    assert_eq!(st_sug, "Suggested");

    // (5) Suggest mode where target stops allowing remediation before settlement -> settle_proposed_for_approval -> NoneApplicable
    let mut stale_cmd = base_cmd.clone();
    stale_cmd.kubernetes_cluster_id = Some(cluster_not_ready.to_string());
    let sug_stale = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Planning', 'Suggest', 'CommandPlan')"#,
    )
    .bind(sug_stale).bind(project_id).bind(incident_id).execute(&pool).await?;
    let mut stale_fix = fix.clone();
    stale_fix.id = sug_stale;
    settle_proposed_for_approval(
        &remediation,
        &stale_fix,
        Proposal::Plan(vec![stale_cmd]),
        "cluster \"c-off\"",
        RoundText::new("analysis"),
    )
    .await?;
    let (st_stale, stale_text): (String, String) = sqlx::query_as(
        r#"SELECT status, "rationaleMarkdown" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(sug_stale)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st_stale, "NoneApplicable");
    // What the round found stays, with the change it does not propose and why.
    assert!(
        stale_text.starts_with("OneUptime AI does not propose this change after all:\n- `kubectl rollout restart deploy/api -n prod`: cluster \"c-ready\" stopped allowing AI remediation during this round (")
            && stale_text.ends_with("\n\nanalysis"),
        "{stale_text}"
    );

    // (6) Regression for #16412: if downgrade_suggestion_to_suggest fails during
    // FullAuto -> Suggested fallback, settle_proposed_for_approval MUST return Err
    // instead of transitioning to Suggested while leaving executionMode = 'FullAuto'.
    let sug_downgrade_fail = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Planning', 'FullAuto', 'CommandPlan')"#,
    )
    .bind(sug_downgrade_fail)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION reject_suggest_downgrade_test() RETURNS trigger AS $$
           BEGIN
               IF NEW."executionMode" = 'Suggest' AND OLD."executionMode" = 'FullAuto' THEN
                   RAISE EXCEPTION 'simulated downgrade DB failure';
               END IF;
               RETURN NEW;
           END;
           $$ LANGUAGE plpgsql;"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_reject_suggest_downgrade_test
           BEFORE UPDATE ON "AutoRemediationSuggestion"
           FOR EACH ROW EXECUTE FUNCTION reject_suggest_downgrade_test();"#,
    )
    .execute(&pool)
    .await?;

    let mut fail_fix = fix.clone();
    fail_fix.id = sug_downgrade_fail;
    let mut ready_cmd = base_cmd.clone();
    ready_cmd.kubernetes_cluster_id = Some(cluster_ready.to_string());
    let kept_back = || {
        Proposal::LeftToAPerson(vec![HeldChange {
            command: ready_cmd.clone(),
            reason: "it is a riskier change".to_string(),
        }])
    };
    let settle_err = settle_proposed_for_approval(
        &remediation,
        &fail_fix,
        kept_back(),
        "cluster \"c-on\"",
        RoundText::new("analysis"),
    )
    .await;
    assert!(
        settle_err.is_err(),
        "settle_proposed_for_approval must propagate downgrade DB error: {settle_err:?}"
    );
    let (st_after_err, mode_after_err): (String, String) = sqlx::query_as(
        r#"SELECT status, "executionMode" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(sug_downgrade_fail)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st_after_err, "Planning");
    assert_eq!(mode_after_err, "FullAuto");

    // Dropping the trigger lets downgrade + Suggested transition complete cleanly.
    sqlx::query(r#"DROP TRIGGER trg_reject_suggest_downgrade_test ON "AutoRemediationSuggestion""#)
        .execute(&pool)
        .await?;
    settle_proposed_for_approval(
        &remediation,
        &fail_fix,
        kept_back(),
        "cluster \"c-on\"",
        RoundText::new("analysis"),
    )
    .await?;
    let (st_after_ok, mode_after_ok, text_after_ok): (String, String, String) = sqlx::query_as(
        r#"SELECT status, "executionMode", "rationaleMarkdown" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(sug_downgrade_fail)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st_after_ok, "Suggested");
    assert_eq!(mode_after_ok, "Suggest");
    assert_eq!(text_after_ok, "OneUptime AI did not run this change on its own, and proposes it here for approval:\n- `kubectl rollout restart deploy/api -n prod`: it is a riskier change.\n\nanalysis");

    // Exercise execute_remediation early-exit guards:
    // (a) non-Planning status completes quietly,
    // (b) missing subject ends as error,
    // (c) deleted cluster round settles NoneApplicable,
    // (d) project AI disabled settles NoneApplicable.
    let (exec_services, exec_rem) = test_services(&pool);
    let mk_run = |pool: &PgPool| {
        let pool = pool.clone();
        async move {
            let rid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "attemptCount", "title")
                   VALUES ($1, 1, $2, 'RemediationExecution', 'Running', 1, 'Exec Guard')"#,
            )
            .bind(rid)
            .bind(project_id)
            .execute(&pool)
            .await?;
            let att = crate::investigation::Attempt::load(&pool, rid).await?;
            Ok::<(Uuid, crate::investigation::Attempt), Box<dyn std::error::Error>>((rid, att))
        }
    };
    let (r_non_plan, a_non_plan) = mk_run(&pool).await?;
    let done_non_plan = execute_command_plan(
        &exec_services,
        &exec_rem,
        r_non_plan,
        None,
        a_non_plan,
        PlanningFix {
            fix: fix.clone(),
            status: Some("Dismissed".to_string()),
            is_full_auto: false,
        },
    )
    .await?;
    assert_eq!(done_non_plan.run_id, r_non_plan);

    let (r_no_subj, a_no_subj) = mk_run(&pool).await?;
    let mut no_subj_fix = fix.clone();
    no_subj_fix.incident_id = None;
    no_subj_fix.alert_id = None;
    assert!(execute_command_plan(
        &exec_services,
        &exec_rem,
        r_no_subj,
        None,
        a_no_subj,
        PlanningFix {
            fix: no_subj_fix,
            status: Some("Planning".to_string()),
            is_full_auto: false,
        },
    )
    .await
    .is_err());

    let (r_del_c, a_del_c) = mk_run(&pool).await?;
    let sug_del_c = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Planning', 'Suggest', 'CommandPlan')"#,
    )
    .bind(sug_del_c)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let mut del_c_fix = fix.clone();
    del_c_fix.id = sug_del_c;
    del_c_fix.kubernetes_cluster_id = None;
    del_c_fix.auto_remediation_rule_id = None;
    del_c_fix.rule_name_snapshot = Some("Kubernetes cluster: gone-cluster".to_string());
    let done_del_c = execute_command_plan(
        &exec_services,
        &exec_rem,
        r_del_c,
        None,
        a_del_c,
        PlanningFix {
            fix: del_c_fix,
            status: Some("Planning".to_string()),
            is_full_auto: false,
        },
    )
    .await?;
    assert_eq!(done_del_c.run_id, r_del_c);

    // AI disabled settles NoneApplicable
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let (r_ai_off, a_ai_off) = mk_run(&pool).await?;
    let sug_ai_off = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Planning', 'Suggest', 'CommandPlan')"#,
    )
    .bind(sug_ai_off)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let mut ai_off_fix = fix.clone();
    ai_off_fix.id = sug_ai_off;
    ai_off_fix.rule_name_snapshot = None;
    let done_ai_off = execute_command_plan(
        &exec_services,
        &exec_rem,
        r_ai_off,
        None,
        a_ai_off,
        PlanningFix {
            fix: ai_off_fix,
            status: Some("Planning".to_string()),
            is_full_auto: false,
        },
    )
    .await?;
    assert_eq!(done_ai_off.run_id, r_ai_off);

    responder.abort();
    Ok(())
}
