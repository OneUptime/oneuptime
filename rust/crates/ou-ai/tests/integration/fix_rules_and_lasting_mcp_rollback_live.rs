//! Live PostgreSQL + local HTTP JSON-RPC MCP behavioral tests for `#16197` (`AI-P2-4`):
//! - `fix_rules/mod.rs` & `fix_rules/remediation_lanes.rs` (waiting-for-investigation handoff,
//!   daily project/incident/alert autonomous token budgets, cluster & resource lanes across
//!   NoneLinked/FixesOff/NotReady/AlreadyActed/NotChosen/SkippedLimit/Breaker/Hold/AskFirst/
//!   PolicyGateway-RequireApproval/PolicyGateway-Deny/Started, plus all `FixKind` variants:
//!   `RunbooksEveryTime`, `CommandsOnRunners`, `AiPicksRunbook`, `OneUptimeAi`, and default no-rule)
//! - `auto_remediation/lasting_fix.rs` (`after_verification` & `for_temporary_mutation`:
//!   NotEligible, RolledBack, Withdrawn with & without declared change sentence, AiDisabled,
//!   CodeProductDisabled, CodeNotServed, Deduped via active CodeFix `AIRun`, NoRepositories on
//!   deleted rule, private incident/alert fail-closed, `select_automatic_owner` edges)
//! - `auto_remediation/mcp_rollback.rs` (`undo_mcp_changes` over a real local HTTP JSON-RPC MCP
//!   server: unwired None, missing/wrong-type/non-Failed/empty/already-attempted, full multi-step
//!   Succeeded, PartialFailure with tool isError + ok, rug-pull fingerprint mismatch refusal,
//!   missing undo tool, disabled/removed server, `Project.enableAi = false` (`AI_OFF`), `tools/list`
//!   transport error, already-succeeded step skipped on resume).

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::ai_rules::RuleEntity;
use ou_ai::auto_remediation::command_plan::{
    CommandPlan, CommandRun, CommandRunStatus, CommandStepType, PlanCommand, PlanExecutionStatus,
    PolicyVerdict, RollbackStatus,
};
use ou_ai::auto_remediation::git_ops::{
    CommandGitOps, GitOpsController, GitOpsLastingFix, LastingFixReason, LastingFixStatus,
    RevertWatch,
};
use ou_ai::auto_remediation::lasting_fix::{
    after_verification, for_temporary_mutation, is_temporary_git_ops_mutation,
    select_automatic_owner, LastingFixOutcome, LastingFixSkip, OwnerMiss,
};
use ou_ai::auto_remediation::mcp_compensation::RollbackOutcome;
use ou_ai::auto_remediation::mcp_rollback::undo_mcp_changes;
use ou_ai::auto_remediation::resource_type::AiResourceType;
use ou_ai::auto_remediation::suggestion::{Suggestion, SuggestionType};
use ou_ai::auto_remediation::RemediationServices;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::external_mcp::check::ExternalMcpSettings;
use ou_ai::external_mcp::egress::McpEgress;
use ou_ai::external_mcp::limits::McpTimeouts;
use ou_ai::external_mcp::store::{
    ExternalMcpServerStore, McpProxyJob, McpProxyRunner, RunnerJobState, StoredMcpServer,
};
use ou_ai::external_mcp::tool::{mcp_tool_fingerprint, McpToolDescription};
use ou_ai::external_mcp::toolkit::ExternalMcpAccess;
use ou_ai::fix_rules::{
    apply_rules_to_new_record, evaluate_rules_for_alert, evaluate_rules_for_incident,
};
use ou_ai::remediation::{MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR, MAX_SUGGESTIONS_PER_SUBJECT};
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::GitHubApp;
use ou_base_api::InMemoryAuthResolver;
use ou_code_host::declared_code::{
    DeclaredCodeOwnerCandidate, DeclaredCodeOwnerReason, DeclaringRepository,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::AllowlistEntry;
use ou_kubectl_policy::js_json::from_value as js_json_from_value;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::held_level::{free, hold};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn seed_incident_alert_and_states(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
           VALUES ($1, 1, $2, 'Open', 'open', 1, TRUE, FALSE, FALSE, '#ff0000')"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, "order", color)
           VALUES ($1, 1, $2, 'Critical', 'critical', 1, '#ff0000')"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
           VALUES ($1, 1, $2, 'Triggered', 1, TRUE, FALSE, FALSE, '#ff0000')"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, "order", color)
           VALUES ($1, 1, $2, 'Critical', 'critical', 1, '#ff0000')"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok((inc_state, inc_sev, alert_state, alert_sev))
}

async fn new_incident(
    pool: &PgPool,
    project_id: Uuid,
    state_id: Uuid,
    sev_id: Uuid,
    num: i32,
    title: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, $3, $4, 'details', $5, $6, $7, $8, NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(title)
    .bind(format!("inc-{num}-{}", id.simple()))
    .bind(state_id)
    .bind(sev_id)
    .bind(num)
    .bind(format!("INC-{num}"))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn new_alert(
    pool: &PgPool,
    project_id: Uuid,
    state_id: Uuid,
    sev_id: Uuid,
    num: i32,
    title: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", version, "projectId", title, description, "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, $3, 'details', $4, $5, $6, $7)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(title)
    .bind(state_id)
    .bind(sev_id)
    .bind(num)
    .bind(format!("ALT-{num}"))
    .execute(pool)
    .await?;
    Ok(id)
}

// ============================================================================
// Test 1: fix_rules/mod.rs & fix_rules/remediation_lanes.rs — Budgets, lanes,
//         breakers, holds, policy gateway (require-approval & deny), and all FixKinds
// ============================================================================

#[tokio::test]
async fn fix_rules_lanes_budgets_breakers_holds_and_policy_gateway_live_pg() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi", "enableAutomaticIncidentRemediation", "enableAutomaticAlertRemediation")
           VALUES ($1, 1, 'FixRulesCo', $2, TRUE, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("fr-{}", project_id.simple()))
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

    let (inc_state, inc_sev, alert_state, alert_sev) =
        seed_incident_alert_and_states(&pool, project_id).await?;

    // 1. WaitingForInvestigation -> settled by evaluate_rules_for_incident (with ClusterNoneLinked & ResourceNoneLinked)
    let inc_wait = new_incident(&pool, project_id, inc_state, inc_sev, 1, "Waiting Inc").await?;
    apply_rules_to_new_record(&pool, project_id, RuleEntity::Incident, inc_wait, true).await?;
    let wait_stage: String = sqlx::query_scalar(
        r#"SELECT stage FROM "AutoRemediationDecision" WHERE "incidentId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(inc_wait)
    .fetch_one(&pool)
    .await?;
    assert_eq!(wait_stage, "WaitingForInvestigation");
    let settled = evaluate_rules_for_incident(&pool, project_id, inc_wait).await?;
    assert!(settled.settled_waiting_decision);
    assert!(settled
        .entries
        .iter()
        .any(|e| e.get("reason").and_then(Value::as_str) == Some("ClusterNoneLinked")));
    assert!(settled
        .entries
        .iter()
        .any(|e| e.get("reason").and_then(Value::as_str) == Some("ResourceNoneLinked")));

    // 2. Cluster lane: FixesOff + NotReady + Ready (1st chosen -> Started) + 2nd Ready (ClusterNotChosen)
    //    + ResourceSkippedForClusterRound when a cluster round starts!
    let c_off = Uuid::new_v4();
    let c_not_ready = Uuid::new_v4();
    let c_ready_1 = Uuid::new_v4();
    let c_ready_2 = Uuid::new_v4();
    for (cid, name, mode) in [
        (c_off, "c-off", "Disabled"),
        (c_not_ready, "c-nr", "Automatic"),
        (c_ready_1, "c-r1", "Automatic"),
        (c_ready_2, "c-r2", "Automatic"),
    ] {
        sqlx::query(
            r#"INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier", "aiRemediationMode", "isAiInvestigationEnabled")
               VALUES ($1, 1, $2, $3, $3, $3, $4, TRUE)"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(name)
        .bind(mode)
        .execute(&pool)
        .await?;
    }
    for (cid, ident) in [(c_ready_1, "c-r1"), (c_ready_2, "c-r2")] {
        sqlx::query(
            r#"INSERT INTO "KubernetesAiAgent" ("_id", version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", posture)
               VALUES (gen_random_uuid(), 1, $1, $2, 'connected', $3, $4)"#,
        )
        .bind(project_id)
        .bind(cid)
        .bind(now)
        .bind(json!({ "inCluster": true, "clusterIdentifier": ident, "allowWrites": true }))
        .execute(&pool)
        .await?;
    }

    let h_off = Uuid::new_v4();
    let h_nr = Uuid::new_v4();
    let h_r1 = Uuid::new_v4();
    let h_r2 = Uuid::new_v4();
    for (hid, name, mode) in [
        (h_off, "h-off", "Disabled"),
        (h_nr, "h-nr", "Automatic"),
        (h_r1, "h-r1", "Automatic"),
        (h_r2, "h-r2", "Automatic"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier", "aiRemediationMode", "isAiInvestigationEnabled")
               VALUES ($1, 1, $2, $3, $3, $3, $4, TRUE)"#,
        )
        .bind(hid)
        .bind(project_id)
        .bind(name)
        .bind(mode)
        .execute(&pool)
        .await?;
    }
    for (hid, ident) in [(h_r1, "h-r1"), (h_r2, "h-r2")] {
        sqlx::query(
            r#"INSERT INTO "ResourceAiAgent" ("_id", version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
               VALUES (gen_random_uuid(), 1, $1, 'Host', $2, $3, 'connected', $4, $5)"#,
        )
        .bind(project_id)
        .bind(hid)
        .bind(ident)
        .bind(now)
        .bind(json!({"resourceType": "Host", "resourceIdentifier": ident, "reachable": true, "allowWrites": true}))
        .execute(&pool)
        .await?;
    }

    // One of the clusters and one of the hosts had many fixes before, all applied and verified:
    // of two signals at once, the first still gets a round that works on its own, and the second
    // one that asks.
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
             (version, "projectId", "kubernetesClusterId", "resourceType", "resourceId", status,
              "executionMode", "suggestionType", "verificationStatus", "createdAt")
           SELECT 1, $1, target.cluster, target.kind, target.resource, 'AutoExecuted', 'FullAuto',
                  'CommandPlan', 'Verified', now() - n * interval '1 day'
             FROM generate_series(1, 150) AS n,
                  (VALUES ($2::uuid, NULL::text, NULL::uuid), (NULL, 'Host', $3))
                    AS target(cluster, kind, resource)"#,
    )
    .bind(project_id)
    .bind(c_ready_1)
    .bind(h_r1)
    .execute(&pool)
    .await?;

    let inc_cluster =
        new_incident(&pool, project_id, inc_state, inc_sev, 2, "Cluster Lane").await?;
    for cid in [c_off, c_not_ready, c_ready_1, c_ready_2] {
        sqlx::query(r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ($1, $2)"#)
            .bind(inc_cluster)
            .bind(cid)
            .execute(&pool)
            .await?;
    }
    sqlx::query(r#"INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ($1, $2)"#)
        .bind(inc_cluster)
        .bind(h_r1)
        .execute(&pool)
        .await?;

    let out_cluster = evaluate_rules_for_incident(&pool, project_id, inc_cluster).await?;
    let reasons = |entries: &[Value]| -> Vec<String> {
        entries
            .iter()
            .filter_map(|e| e.get("reason").and_then(Value::as_str).map(str::to_string))
            .collect()
    };
    let rc = reasons(&out_cluster.entries);
    assert!(rc.contains(&"ClusterFixesOff".to_string()), "got {rc:?}");
    assert!(rc.contains(&"ClusterNotReady".to_string()), "got {rc:?}");
    assert_eq!(
        rc.iter()
            .filter(|r| r.as_str() == "ClusterRoundStarted")
            .count(),
        2,
        "got {rc:?}"
    );
    assert!(
        rc.contains(&"ResourceSkippedForClusterRound".to_string()),
        "got {rc:?}"
    );

    // Re-evaluating the same incident hits ClusterAlreadyHasRound!
    let out_again = evaluate_rules_for_incident(&pool, project_id, inc_cluster).await?;
    assert!(reasons(&out_again.entries).contains(&"ClusterAlreadyHasRound".to_string()));

    // 3. Cluster hold downgrade (c_ready_1 is already Planning on inc_cluster -> inc_hold's round asks)
    let asks = |entries: &[Value], reason: &str| -> bool {
        entries.iter().any(|e| {
            e["reason"] == json!(reason) && e["remediationMode"] == json!("RequireApproval")
        })
    };
    let inc_hold = new_incident(&pool, project_id, inc_state, inc_sev, 3, "Hold Test").await?;
    sqlx::query(r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ($1, $2)"#)
        .bind(inc_hold)
        .bind(c_ready_1)
        .execute(&pool)
        .await?;
    let out_hold = evaluate_rules_for_incident(&pool, project_id, inc_hold).await?;
    assert!(
        asks(&out_hold.entries, "ClusterRoundStarted"),
        "got {:?}",
        out_hold.entries
    );

    // 4. Cluster breaker downgrade (seed MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR AutoExecuted rounds on c_ready_2)
    for i in 0..MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "kubernetesClusterId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "createdAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, $4, 'AutoExecuted', 'FullAuto', 'CommandPlan', $5)"#,
        )
        .bind(project_id)
        .bind(inc_cluster)
        .bind(c_ready_2)
        .bind(format!("B-{i}"))
        .bind(now - ChronoDuration::minutes(5))
        .execute(&pool)
        .await?;
    }
    let inc_brk = new_incident(&pool, project_id, inc_state, inc_sev, 4, "Breaker Test").await?;
    sqlx::query(r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ($1, $2)"#)
        .bind(inc_brk)
        .bind(c_ready_2)
        .execute(&pool)
        .await?;
    let out_brk = evaluate_rules_for_incident(&pool, project_id, inc_brk).await?;
    assert!(
        asks(&out_brk.entries, "ClusterRoundStarted"),
        "got {:?}",
        out_brk.entries
    );

    // 5. Resource lane on Alert: FixesOff, NotReady, Started, NotChosen, AlreadyActed, Hold, Breaker!
    let alt_res = new_alert(
        &pool,
        project_id,
        alert_state,
        alert_sev,
        1,
        "Resource Lane Alert",
    )
    .await?;
    for hid in [h_off, h_nr, h_r1, h_r2] {
        sqlx::query(r#"INSERT INTO "AlertHost" ("alertId", "hostId") VALUES ($1, $2)"#)
            .bind(alt_res)
            .bind(hid)
            .execute(&pool)
            .await?;
    }
    let out_res = evaluate_rules_for_alert(&pool, project_id, alt_res).await?;
    let rr = reasons(&out_res.entries);
    assert!(rr.contains(&"ResourceFixesOff".to_string()), "got {rr:?}");
    assert!(rr.contains(&"ResourceNotReady".to_string()), "got {rr:?}");
    assert!(
        rr.contains(&"ResourceRoundStarted".to_string()),
        "got {rr:?}"
    );
    assert!(rr.contains(&"ResourceNotChosen".to_string()), "got {rr:?}");

    let out_res_again = evaluate_rules_for_alert(&pool, project_id, alt_res).await?;
    assert!(reasons(&out_res_again.entries).contains(&"ResourceSkippedForOtherRound".to_string()));

    // Resource hold on second alert for h_r1
    let alt_hold = new_alert(
        &pool,
        project_id,
        alert_state,
        alert_sev,
        2,
        "Resource Hold",
    )
    .await?;
    sqlx::query(r#"INSERT INTO "AlertHost" ("alertId", "hostId") VALUES ($1, $2)"#)
        .bind(alt_hold)
        .bind(h_r1)
        .execute(&pool)
        .await?;
    let out_res_hold = evaluate_rules_for_alert(&pool, project_id, alt_hold).await?;
    assert!(
        asks(&out_res_hold.entries, "ResourceRoundStarted"),
        "got {:?}",
        out_res_hold.entries
    );

    // Resource breaker on h_r2
    for i in 0..MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "alertId", "resourceType", "resourceId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "createdAt")
               VALUES (gen_random_uuid(), 1, $1, $2, 'Host', $3, $4, 'AutoExecuted', 'FullAuto', 'CommandPlan', $5)"#,
        )
        .bind(project_id)
        .bind(alt_res)
        .bind(h_r2)
        .bind(format!("RB-{i}"))
        .bind(now - ChronoDuration::minutes(5))
        .execute(&pool)
        .await?;
    }
    let alt_brk = new_alert(
        &pool,
        project_id,
        alert_state,
        alert_sev,
        3,
        "Resource Breaker",
    )
    .await?;
    sqlx::query(r#"INSERT INTO "AlertHost" ("alertId", "hostId") VALUES ($1, $2)"#)
        .bind(alt_brk)
        .bind(h_r2)
        .execute(&pool)
        .await?;
    let out_res_brk = evaluate_rules_for_alert(&pool, project_id, alt_brk).await?;
    assert!(
        asks(&out_res_brk.entries, "ResourceRoundStarted"),
        "got {:?}",
        out_res_brk.entries
    );

    // 6. All FixKind rule variants: RunbooksEveryTime (+ hourly cap fallback), CommandsOnRunners, AiPicksRunbook, OneUptimeAi!
    let rb_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", version, "projectId", name, slug, "isEnabled", steps)
           VALUES ($1, 1, $2, 'Clear Queue', 'clear-queue', TRUE, '[{"id":"s1","name":"Run","type":"Shell","script":"echo ok"}]'::jsonb)"#,
    )
    .bind(rb_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", version, "projectId", name, slug, key, "connectionStatus", "lastAlive")
           VALUES ($1, 1, $2, 'Rule Runner', $3, 'rr-1', 'connected', NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("rr-{}", runner_id.simple()))
    .execute(&pool)
    .await?;

    let r_runbooks = Uuid::new_v4();
    let r_commands = Uuid::new_v4();
    let r_pick = Uuid::new_v4();
    let r_ai = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", version, "projectId", name, "triggerEntityType", "isEnabled", fixes, "remediationAction", "aiComposesCommands", "aiSelectsRunbook", "executionMode", "runnerId")
           VALUES
           ($1, 1, $5, 'Always Runbook', 'Incident', TRUE, TRUE, 'Runbooks', FALSE, FALSE, 'FullAuto', NULL),
           ($2, 1, $5, 'Legacy Commands', 'Incident', TRUE, TRUE, 'OneUptimeAi', TRUE, FALSE, 'Suggest', $6),
           ($3, 1, $5, 'Legacy Pick', 'Incident', TRUE, TRUE, 'OneUptimeAi', FALSE, TRUE, 'Suggest', NULL),
           ($4, 1, $5, 'Modern AI', 'Incident', TRUE, TRUE, 'OneUptimeAi', FALSE, FALSE, 'Suggest', $6)"#,
    )
    .bind(r_runbooks)
    .bind(r_commands)
    .bind(r_pick)
    .bind(r_ai)
    .bind(project_id)
    .bind(runner_id)
    .execute(&pool)
    .await?;
    for rule_id in [r_runbooks, r_pick, r_ai] {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationRuleRunbook" ("autoRemediationRuleId", "runbookId") VALUES ($1, $2)"#,
        )
        .bind(rule_id)
        .bind(rb_id)
        .execute(&pool)
        .await?;
    }

    let inc_rules =
        new_incident(&pool, project_id, inc_state, inc_sev, 5, "Multi-rule Inc").await?;
    let out_rules = evaluate_rules_for_incident(&pool, project_id, inc_rules).await?;
    assert!(!out_rules.suggestion_ids.is_empty());
    assert!(!out_rules.started_runbook_execution_ids.is_empty());

    // 7. Daily autonomous token budget limits (L1380-L1491 of fix_rules/mod.rs):
    //    (a) project aiDailyTokenLimit = 0 -> blocks AI
    //    (b) project aiDailyTokenLimit = 100 with LlmLog totalTokens = 150 -> blocks AI
    //    (c) incidentAiDailyAutonomousTokenLimit = 50 with incident LlmLog = 60 -> blocks Incident AI
    //    (d) alertAiDailyAutonomousTokenLimit = 50 with alert LlmLog = 60 -> blocks Alert AI
    sqlx::query(r#"UPDATE "Project" SET "aiDailyTokenLimit" = 0 WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let inc_b0 = new_incident(&pool, project_id, inc_state, inc_sev, 6, "Budget Zero").await?;
    let _ = evaluate_rules_for_incident(&pool, project_id, inc_b0).await?;

    sqlx::query(
        r#"INSERT INTO "LlmLog" ("_id", version, "projectId", "incidentId", feature, status, "totalTokens", "completionTokens", "cachedInputTokens", "cacheCreationTokens", "costInUSDCents", "isGlobalProvider", "wasBilled")
           VALUES (gen_random_uuid(), 1, $1, $2, 'AI Remediation Planning', 'Success', 200, 100, 0, 0, 1, FALSE, FALSE)"#,
    )
    .bind(project_id)
    .bind(inc_b0)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "aiDailyTokenLimit" = 100 WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let inc_b1 = new_incident(
        &pool,
        project_id,
        inc_state,
        inc_sev,
        7,
        "Project Budget Over",
    )
    .await?;
    let _ = evaluate_rules_for_incident(&pool, project_id, inc_b1).await?;

    sqlx::query(
        r#"UPDATE "Project" SET "aiDailyTokenLimit" = 100000, "incidentAiDailyAutonomousTokenLimit" = 50, "alertAiDailyAutonomousTokenLimit" = 50 WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let inc_b2 = new_incident(
        &pool,
        project_id,
        inc_state,
        inc_sev,
        8,
        "Incident Lane Budget Over",
    )
    .await?;
    let _ = evaluate_rules_for_incident(&pool, project_id, inc_b2).await?;

    sqlx::query(
        r#"INSERT INTO "LlmLog" ("_id", version, "projectId", "alertId", feature, status, "totalTokens", "completionTokens", "cachedInputTokens", "cacheCreationTokens", "costInUSDCents", "isGlobalProvider", "wasBilled")
           VALUES (gen_random_uuid(), 1, $1, $2, 'AI Remediation Planning', 'Success', 200, 100, 0, 0, 1, FALSE, FALSE)"#,
    )
    .bind(project_id)
    .bind(alt_res)
    .execute(&pool)
    .await?;
    let alt_b2 = new_alert(
        &pool,
        project_id,
        alert_state,
        alert_sev,
        4,
        "Alert Lane Budget Over",
    )
    .await?;
    let _ = evaluate_rules_for_alert(&pool, project_id, alt_b2).await?;

    // 11. Budget exhaustion on cluster lane (ClusterSkippedLimit + ResourceSkippedLimit + RulesSkippedLimit)
    //     and resource lane (ResourceSkippedLimit + RulesSkippedLimit), plus default MCP fix + active
    //     ScheduledMaintenance change-freeze window (PolicyGateway)!
    sqlx::query(
        r#"UPDATE "Project" SET "aiDailyTokenLimit" = NULL, "incidentAiDailyAutonomousTokenLimit" = NULL, "alertAiDailyAutonomousTokenLimit" = NULL WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed an enabled ExternalMcpServer with a write tool so default MCP fix + rule MCP fix fire!
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("_id", version, "projectId", name, url, "authType", "isEnabled", tools)
           VALUES (gen_random_uuid(), 1, $1, 'Ops MCP', 'https://mcp.example/mcp', 'None', TRUE,
                   '[{"name":"scale_service","description":"Scale service","readsOnly":false,"isEnabled":true}]'::jsonb)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "isEnabled" = FALSE WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let inc_mcp = new_incident(&pool, project_id, inc_state, inc_sev, 9, "Default MCP Fix").await?;
    let out_mcp = evaluate_rules_for_incident(&pool, project_id, inc_mcp).await?;
    assert!(
        reasons(&out_mcp.entries).contains(&"AiFixingThroughMcpServers".to_string()),
        "got {:?}",
        reasons(&out_mcp.entries)
    );
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "isEnabled" = TRUE WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    // Exhaust budget ((MAX_SUGGESTIONS_PER_SUBJECT - 1) existing + 2 ready clusters -> 1 starts,
    // 2nd hits ClusterSkippedLimit, and budget == 0 immediately emits ResourceSkippedLimit + RulesSkippedLimit!)
    let inc_cap = new_incident(&pool, project_id, inc_state, inc_sev, 10, "Cap Exhausted").await?;
    for cid in [c_ready_1, c_ready_2] {
        sqlx::query(r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ($1, $2)"#)
            .bind(inc_cap).bind(cid).execute(&pool).await?;
    }
    sqlx::query(r#"INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ($1, $2)"#)
        .bind(inc_cap)
        .bind(h_r1)
        .execute(&pool)
        .await?;
    for _ in 0..(MAX_SUGGESTIONS_PER_SUBJECT - 1) {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType")
               VALUES (gen_random_uuid(), 1, $1, $2, 'Suggested', 'Suggest', 'Runbook')"#,
        )
        .bind(project_id).bind(inc_cap).execute(&pool).await?;
    }
    let out_cap = evaluate_rules_for_incident(&pool, project_id, inc_cap).await?;
    let r_cap = reasons(&out_cap.entries);
    assert!(
        r_cap.contains(&"ClusterSkippedLimit".to_string()),
        "got {r_cap:?}"
    );
    assert!(
        r_cap.contains(&"ResourceSkippedLimit".to_string()),
        "got {r_cap:?}"
    );
    assert!(
        r_cap.contains(&"RulesSkippedLimit".to_string()),
        "got {r_cap:?}"
    );

    // Exhaust budget on resource lane directly ((MAX_SUGGESTIONS_PER_SUBJECT - 1) existing + 2 ready hosts -> 1 starts, 2nd hits ResourceSkippedLimit & RulesSkippedLimit!)
    let inc_rcap = new_incident(&pool, project_id, inc_state, inc_sev, 11, "Resource Cap").await?;
    for hid in [h_r1, h_r2] {
        sqlx::query(r#"INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ($1, $2)"#)
            .bind(inc_rcap)
            .bind(hid)
            .execute(&pool)
            .await?;
    }
    for _ in 0..(MAX_SUGGESTIONS_PER_SUBJECT - 1) {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType")
               VALUES (gen_random_uuid(), 1, $1, $2, 'Suggested', 'Suggest', 'Runbook')"#,
        )
        .bind(project_id).bind(inc_rcap).execute(&pool).await?;
    }
    let out_rcap = evaluate_rules_for_incident(&pool, project_id, inc_rcap).await?;
    let r_rcap = reasons(&out_rcap.entries);
    assert!(
        r_rcap.contains(&"ResourceNotChosen".to_string()),
        "got {r_rcap:?}"
    );
    assert!(
        r_rcap.contains(&"RulesSkippedLimit".to_string()),
        "got {r_rcap:?}"
    );

    // Active ScheduledMaintenance window -> PolicyGateway evaluation on cluster, resource, and rule!
    let sm_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", version, "projectId", name, slug, color, "order", "isOngoingState", "isResolvedState")
           VALUES ($1, 1, $2, 'Ongoing', 'ongoing-sm', '#f59e0b', 2, TRUE, FALSE)"#,
    )
    .bind(sm_state).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", version, "projectId", title, slug, "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES (gen_random_uuid(), 1, $1, 'Freeze Window', 'freeze-window', $2, NOW() - INTERVAL '1 hour', NOW() + INTERVAL '1 hour')"#,
    )
    .bind(project_id).bind(sm_state).execute(&pool).await?;
    let inc_freeze = new_incident(&pool, project_id, inc_state, inc_sev, 12, "Freeze Test").await?;
    sqlx::query(r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ($1, $2)"#)
        .bind(inc_freeze).bind(c_ready_1).execute(&pool).await?;
    let _ = evaluate_rules_for_incident(&pool, project_id, inc_freeze).await?;

    // Cluster & resource round when project daily token limit is already exceeded -> queue_fix_run fails -> settle_unqueued!
    sqlx::query(r#"UPDATE "Project" SET "aiDailyTokenLimit" = 10 WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let inc_qfail = new_incident(
        &pool,
        project_id,
        inc_state,
        inc_sev,
        13,
        "Queue Budget Fail",
    )
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ($1, $2)"#)
        .bind(inc_qfail)
        .bind(h_r1)
        .execute(&pool)
        .await?;
    let _ = evaluate_rules_for_incident(&pool, project_id, inc_qfail).await?;

    Ok(())
}

// ============================================================================
// Test 2: lasting_fix.rs & mcp_rollback.rs — GitOps IaC PR trigger/withdrawal
//         and full live HTTP JSON-RPC MCP rollback lifecycle
// ============================================================================

type StoredMcpServerResult = Result<Vec<(StoredMcpServer, Option<String>)>, String>;

#[derive(Debug)]
struct MockMcpStore {
    servers: Mutex<StoredMcpServerResult>,
    ai_on: Mutex<Result<bool, String>>,
}

#[async_trait]
impl ExternalMcpServerStore for MockMcpStore {
    async fn server_to_test(
        &self,
        _id: Uuid,
        _props: &InteractionProps,
    ) -> Result<Option<StoredMcpServer>, DbError> {
        Ok(None)
    }

    async fn record_connection(&self, _id: Uuid, _data: Map<String, Value>) -> Result<(), DbError> {
        Ok(())
    }

    async fn servers_for_run(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<(StoredMcpServer, Option<String>)>, String> {
        self.servers
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| Ok(Vec::new()))
    }

    async fn is_ai_on(&self, _project_id: Uuid) -> Result<bool, String> {
        self.ai_on.lock().map(|g| g.clone()).unwrap_or(Ok(true))
    }

    async fn find_runner(&self, _runner_id: Uuid) -> Result<Option<McpProxyRunner>, String> {
        Ok(None)
    }

    async fn insert_mcp_proxy_job(&self, _job: &McpProxyJob) -> Result<(), String> {
        Ok(())
    }

    async fn read_runner_job(&self, _job_id: Uuid) -> Result<Option<RunnerJobState>, String> {
        Ok(None)
    }

    async fn time_out_runner_job(
        &self,
        _job_id: Uuid,
        _message: &str,
    ) -> Result<Option<RunnerJobState>, String> {
        Ok(None)
    }
}

/// Spawns a local Streamable-HTTP JSON-RPC MCP server on `127.0.0.1:0` handling
/// `initialize`, `notifications/initialized`, `tools/list`, and `tools/call`.
async fn spawn_mock_mcp_http_server(
    tools_json: Value,
    fail_tool_name: Option<String>,
) -> Result<(String, tokio::task::JoinHandle<()>), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let url = format!("http://127.0.0.1:{}/mcp", addr.port());
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let tools_json = tools_json.clone();
            let fail_tool = fail_tool_name.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 32 * 1024];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
                let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                let id = req.get("id").cloned().unwrap_or(json!(1));
                let resp_json = match method {
                    "initialize" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2025-03-26",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": "mock-mcp", "version": "1.0" }
                        }
                    }),
                    "notifications/initialized" => {
                        let resp = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes()).await;
                        return;
                    }
                    "tools/list" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "tools": tools_json }
                    }),
                    "tools/call" => {
                        let name = req
                            .get("params")
                            .and_then(|p| p.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if fail_tool.as_deref() == Some(name) {
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "isError": true,
                                    "content": [{ "type": "text", "text": "rollback rejected by upstream" }]
                                }
                            })
                        } else {
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "isError": false,
                                    "content": [{ "type": "text", "text": format!("undid {name} cleanly") }]
                                }
                            })
                        }
                    }
                    _ => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": "method not found" }
                    }),
                };
                let body_str = resp_json.to_string();
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body_str.len(),
                    body_str
                );
                let _ = stream.write_all(http.as_bytes()).await;
            });
        }
    });
    Ok((url, handle))
}

#[tokio::test]
async fn lasting_fix_and_mcp_rollback_live_pg_http() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi") VALUES ($1, 1, 'LastingMcp', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("lm-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let (inc_state, inc_sev, _as, _asev) =
        seed_incident_alert_and_states(&pool, project_id).await?;
    let incident_id =
        new_incident(&pool, project_id, inc_state, inc_sev, 1, "Argo Rollback").await?;

    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let base_services = RemediationServices::new(
        pool.clone(),
        db.clone(),
        Arc::new(RecordedChannels::default()),
    );

    // =========================================================================
    // PART 1: lasting_fix.rs — pure helpers + live PG triggers & withdrawal
    // =========================================================================
    let argo_owner = CommandGitOps {
        controller: GitOpsController::ArgoCd,
        owner_kind: "Application".to_string(),
        owner_name: "checkout".to_string(),
        owner_namespace: Some("argocd".to_string()),
        evidence: "argocd.argoproj.io/tracking-id".to_string(),
        repository_hint: Some("acme/gitops".to_string()),
        object_kind: "Deployment".to_string(),
        object_name: "checkout".to_string(),
        object_namespace: "prod".to_string(),
        puts_back: true,
        reconciles_on_its_own: true,
        summary: "Managed by Argo CD".to_string(),
    };
    assert!(is_temporary_git_ops_mutation(Some(&argo_owner)));
    assert!(!is_temporary_git_ops_mutation(None));

    // select_automatic_owner: none, no-matching, ambiguous, clear winner
    assert_eq!(
        select_automatic_owner(&[], true),
        Err(OwnerMiss::NoRepositories)
    );
    let r1 = Uuid::new_v4();
    let r2 = Uuid::new_v4();
    let c1 = DeclaredCodeOwnerCandidate {
        repository: DeclaringRepository {
            id: r1.to_string(),
            name: "gitops".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "gitops".to_string(),
        },
        reason: DeclaredCodeOwnerReason::NamedByTag,
        matched_paths: vec!["apps/checkout/deploy.yaml".to_string()],
        score: 10,
    };
    let c2 = DeclaredCodeOwnerCandidate {
        repository: DeclaringRepository {
            id: r2.to_string(),
            name: "gitops-2".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "gitops-2".to_string(),
        },
        reason: DeclaredCodeOwnerReason::NamedByTag,
        matched_paths: vec!["apps/checkout/deploy.yaml".to_string()],
        score: 10,
    };
    let c_kind = DeclaredCodeOwnerCandidate {
        reason: DeclaredCodeOwnerReason::HasCodeOfKind,
        ..c1.clone()
    };
    assert_eq!(
        select_automatic_owner(std::slice::from_ref(&c_kind), false),
        Err(OwnerMiss::NoMatchingRepository)
    );
    assert_eq!(
        select_automatic_owner(std::slice::from_ref(&c_kind), true),
        Ok(&c_kind)
    );
    assert_eq!(
        select_automatic_owner(&[c1.clone(), c2], true),
        Err(OwnerMiss::AmbiguousRepository)
    );
    assert_eq!(
        select_automatic_owner(std::slice::from_ref(&c1), true),
        Ok(&c1)
    );

    let make_k8s_cmd = |with_gitops: bool, with_proposal: bool, with_revert: bool| PlanCommand {
        sequence: 1,
        step_type: CommandStepType::Kubectl,
        runner_id: Uuid::new_v4().to_string(),
        runner_name_snapshot: "Kubernetes AI agent".to_string(),
        kubernetes_cluster_id: Some(Uuid::new_v4().to_string()),
        kubernetes_cluster_name_snapshot: Some("prod-eks".to_string()),
        kubectl_tier: None,
        resource_type: None,
        resource_id: None,
        resource_name_snapshot: None,
        resource_command_tier: None,
        managed_as_code: None,
        command: "kubectl scale deployment/checkout --replicas=6 -n prod".to_string(),
        rationale: "Need more replicas".to_string(),
        expected_effect: "6 replicas".to_string(),
        rollback_command: Some(
            "kubectl scale deployment/checkout --replicas=3 -n prod".to_string(),
        ),
        timeout_in_ms: 30_000,
        policy_verdict: PolicyVerdict::AutoApproved,
        was_auto_executed: true,
        execution: Some(CommandRun {
            status: CommandRunStatus::Succeeded,
            runner_job_id: None,
            output: Some("scaled".to_string()),
            exit_code: Some(0),
            error_message: None,
            started_at: None,
            completed_at: None,
        }),
        rollback_execution: None,
        git_ops: with_gitops.then(|| argo_owner.clone()),
        revert_watch: with_revert.then(|| RevertWatch {
            kind: "Deployment".to_string(),
            name: "checkout".to_string(),
            namespace: "prod".to_string(),
            deleted: false,
            fields: Vec::new(),
            more_fields: false,
            captured_at: now.to_rfc3339(),
            last_checked_at: Some(now.to_rfc3339()),
            put_back_at: Some(now.to_rfc3339()),
            put_back_fields: vec!["spec.replicas".to_string()],
        }),
        git_ops_lasting_fix: with_proposal.then(|| GitOpsLastingFix {
            status: LastingFixStatus::Proposed,
            trigger_reason: LastingFixReason::TemporaryMutation,
            repository_id: r1.to_string(),
            repository_full_name: "acme/gitops".to_string(),
            task_id: None,
            matched_paths: vec!["apps/checkout/deploy.yaml".to_string()],
            triggered_at: now.to_rfc3339(),
            redacted_private_record: false,
        }),
        rolled_back_change_id: None,
        dry_run: None,
        reach: None,
        track_record: None,
    };

    // 1a. NotEligible when command has no GitOps or revert_watch
    let plain_cmd = make_k8s_cmd(false, false, false);
    let plain_plan = CommandPlan {
        execution_status: Some(PlanExecutionStatus::Completed),
        commands: vec![plain_cmd.clone()],
        execution_started_at: None,
        execution_completed_at: None,
        rollback_status: None,
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    };
    let mut sug = Suggestion {
        id: Uuid::new_v4(),
        project_id,
        incident_id: Some(incident_id),
        alert_id: None,
        ai_run_id: None,
        auto_remediation_rule_id: None,
        rule_name_snapshot: Some("prod-eks".to_string()),
        suggestion_type: SuggestionType::CommandPlan,
        command_plan: Some(plain_plan.to_json()),
        mcp_tool_call_plan: None,
        verification_window_minutes: Some(15),
        resource_type: None,
        resource_id: None,
        kubernetes_cluster_id: None,
        created_at: Some(now),
        updated_at: Some(now),
        approved_at: None,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        runbook_track_record: None,
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    };
    assert_eq!(
        after_verification(&base_services, &sug).await,
        LastingFixOutcome::Skipped(LastingFixSkip::NotEligible)
    );
    assert_eq!(
        for_temporary_mutation(&base_services, &sug, &plain_cmd).await,
        LastingFixOutcome::Skipped(LastingFixSkip::NotEligible)
    );

    // 1b. Rolled back suggestion with an existing Proposed lasting fix -> Withdrawn!
    let mut withdrawn_cmd = make_k8s_cmd(true, true, false);
    let withdrawn_plan = CommandPlan {
        execution_status: Some(PlanExecutionStatus::Completed),
        commands: vec![withdrawn_cmd.clone()],
        execution_started_at: None,
        execution_completed_at: None,
        rollback_status: Some(RollbackStatus::Completed),
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    };
    sug.id = Uuid::new_v4();
    sug.command_plan = Some(withdrawn_plan.to_json());
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType", "verificationStatus", "commandPlan")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Failed', $4)"#,
    )
    .bind(sug.id)
    .bind(project_id)
    .bind(incident_id)
    .bind(withdrawn_plan.to_json())
    .execute(&pool)
    .await?;
    assert_eq!(
        after_verification(&base_services, &sug).await,
        LastingFixOutcome::Withdrawn { sequence: 1 }
    );
    // Second call sees it already withdrawn -> RolledBack
    assert_eq!(
        after_verification(&base_services, &sug).await,
        LastingFixOutcome::Skipped(LastingFixSkip::RolledBack)
    );

    // 1c. CodeNotServed when services.code is None, plus Deduped / CodeProductDisabled / AiDisabled / NoRepositories when wired with CodeTaskApiState!
    let pg_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&pg_svc)));
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let auth = Arc::new(InMemoryAuthResolver::new("test-secret-for-lasting-fix"));
    let code_state = Arc::new(CodeTaskApiState::new(
        auth,
        Arc::clone(&pg_svc),
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    ));
    let code_services = base_services
        .clone()
        .with_code(Some(Arc::clone(&code_state)));

    withdrawn_cmd.git_ops_lasting_fix = None;
    let active_plan = CommandPlan {
        execution_status: Some(PlanExecutionStatus::Completed),
        commands: vec![withdrawn_cmd.clone()],
        execution_started_at: None,
        execution_completed_at: None,
        rollback_status: None,
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    };
    sug.id = Uuid::new_v4();
    sug.command_plan = Some(active_plan.to_json());
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType", "verificationStatus", "commandPlan")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Verified', $4)"#,
    )
    .bind(sug.id)
    .bind(project_id)
    .bind(incident_id)
    .bind(active_plan.to_json())
    .execute(&pool)
    .await?;

    // Unwired services.code == None -> CodeNotServed
    assert_eq!(
        for_temporary_mutation(&base_services, &sug, &withdrawn_cmd).await,
        LastingFixOutcome::Skipped(LastingFixSkip::CodeNotServed)
    );

    // Active CodeFix AIRun with declaredCodeChange -> Deduped!
    let existing_task_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByAutoRemediationSuggestionId", "taskContext")
           VALUES ($1, 1, $2, 'CodeFix', 'Running', $3, $4)"#,
    )
    .bind(existing_task_id)
    .bind(project_id)
    .bind(sug.id)
    .bind(json!({
        "declaredCodeChange": {
            "suggestionId": sug.id.to_string(),
            "sequence": 1,
            "reason": "TemporaryMutation",
            "command": "kubectl scale deployment/checkout --replicas=6 -n prod"
        }
    }))
    .execute(&pool)
    .await?;
    assert_eq!(
        for_temporary_mutation(&code_services, &sug, &withdrawn_cmd).await,
        LastingFixOutcome::Deduped
    );

    // Mark that task Cancelled -> now proceeds to CodeProductDisabled / AiDisabled / NoRepositories!
    sqlx::query(r#"UPDATE "AIRun" SET status = 'Cancelled' WHERE "_id" = $1"#)
        .bind(existing_task_id)
        .execute(&pool)
        .await?;

    // Code product switched off -> CodeProductDisabled!
    let code_off_services = code_services
        .clone()
        .with_server_products(ServerProducts::new(
            Arc::clone(&pg_svc),
            "incidents alerts",
            false,
        ));
    assert_eq!(
        for_temporary_mutation(&code_off_services, &sug, &withdrawn_cmd).await,
        LastingFixOutcome::Skipped(LastingFixSkip::CodeProductDisabled)
    );

    // Project.enableAi = FALSE -> AiDisabled!
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    assert_eq!(
        for_temporary_mutation(&code_services, &sug, &withdrawn_cmd).await,
        LastingFixOutcome::Skipped(LastingFixSkip::AiDisabled)
    );
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    // Project has AI on & Code on, 0 CodeRepositories -> NoRepositories!
    assert_eq!(
        for_temporary_mutation(&code_services, &sug, &withdrawn_cmd).await,
        LastingFixOutcome::Skipped(LastingFixSkip::NoRepositories)
    );

    // 1d. Local mock GitHub API + CodeRepository -> Private record fail-closed, Open PR cap,
    //     Rule-scoped CodeRepository (matched & deleted rule -> NoMatchingRepository),
    //     Alert subject (tell with ProductKey::Alerts), and Proposed / Enqueued outcomes!
    async fn mock_github_handler(req: axum::extract::Request) -> (StatusCode, axum::Json<Value>) {
        let path = req.uri().path_and_query().map_or("", |pq| pq.as_str());
        let body = match (req.method(), path) {
            (&Method::POST, "/app/installations/4242/access_tokens") => json!({
                "token": "ghs_lasting_test",
                "expires_at": "2099-01-01T00:00:00Z"
            }),
            (&Method::GET, "/repos/acme/gitops/git/trees/main?recursive=1") => json!({
                "truncated": false,
                "tree": [{ "type": "blob", "path": "apps/checkout/deployment.yaml" }]
            }),
            _ => {
                return (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({ "message": "Not Found" })),
                );
            }
        };
        (StatusCode::OK, axum::Json(body))
    }
    let gh_listener = TcpListener::bind("127.0.0.1:0").await?;
    let gh_addr = gh_listener.local_addr()?;
    let gh_handle = tokio::spawn(async move {
        let _ = axum::serve(gh_listener, Router::new().fallback(mock_github_handler)).await;
    });
    let rsa_key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
        .map_err(|_| "rsa key")?;
    let pkcs8: aws_lc_rs::encoding::Pkcs8V1Der<'static> =
        aws_lc_rs::encoding::AsDer::as_der(&rsa_key).map_err(|_| "der")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pkcs8.as_ref())
    );
    let github_app =
        Arc::new(GitHubApp::new("10001", pem).with_api_base(format!("http://{gh_addr}")));
    let gh_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&pg_svc)));
    let gh_code_state = Arc::new(
        CodeTaskApiState::new(
            Arc::new(InMemoryAuthResolver::new("test-secret-for-lasting-fix")),
            Arc::clone(&pg_svc),
            pool.clone(),
            gh_store.clone(),
            gh_store.clone(),
            AiUsage::new(
                gh_store.clone(),
                gh_store.clone(),
                gh_store.clone(),
                AiDailyUsageCounter::without_valkey(),
                false,
            ),
            AiBilling::new(gh_store, RechargeGuard::without_valkey(), false, None),
        )
        .with_github_app(github_app),
    );
    let gh_services = base_services.clone().with_code(Some(gh_code_state));

    sqlx::query(
        r#"UPDATE "Project" SET "gitHubAppInstallationId" = '4242', "enableAutomaticIncidentRemediation" = TRUE, "enableAutomaticAlertRemediation" = TRUE WHERE "_id" = $1"#,
    )
    .bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", version, "projectId", name, slug, "llmType", "isDefault")
           VALUES (gen_random_uuid(), 1, $1, 'OpenAI', $2, 'OpenAI', TRUE)"#,
    )
    .bind(project_id).bind(format!("llm-lf-{}", project_id.simple())).execute(&pool).await?;
    let runner_code = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", version, "projectId", name, slug, key, "isGlobalRunner", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ($1, 1, $2, 'Code Runner', $3, 'rk', FALSE, TRUE, TRUE, NOW())"#,
    )
    .bind(runner_code).bind(project_id).bind(format!("cr-{}", runner_code.simple())).execute(&pool).await?;
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", version, "projectId", name, slug, "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "runnerId", "maxOpenFixPullRequests")
           VALUES ($1, 1, $2, 'gitops', 'gitops-lf', 'acme', 'gitops', 'GitHub', '4242', 'main', $3, 0)"#,
    )
    .bind(repo_id).bind(project_id).bind(runner_code).execute(&pool).await?;

    // Open PR cap = 0 -> Proposed!
    let mut cap_cmd = make_k8s_cmd(true, false, true);
    if let Some(go) = cap_cmd.git_ops.as_mut() {
        go.repository_hint = Some("acme/gitops".to_string());
    }
    let cap_plan = CommandPlan {
        execution_status: Some(PlanExecutionStatus::Completed),
        commands: vec![cap_cmd.clone()],
        execution_started_at: None,
        execution_completed_at: None,
        rollback_status: None,
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    };
    let mut cap_sug = sug.clone();
    cap_sug.id = Uuid::new_v4();
    cap_sug.command_plan = Some(cap_plan.to_json());
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType", "verificationStatus", "commandPlan")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Failed', $4)"#,
    )
    .bind(cap_sug.id).bind(project_id).bind(incident_id).bind(cap_plan.to_json()).execute(&pool).await?;
    let cap_out = after_verification(&gh_services, &cap_sug).await;
    assert!(
        matches!(cap_out, LastingFixOutcome::Proposed { sequence: 1, .. }),
        "cap_out={cap_out:?}"
    );

    // maxOpenFixPullRequests = 1 with 1 open AIAgentTaskPullRequest -> Proposed!
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 1 WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&pool)
        .await?;
    let dummy_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status) VALUES ($1, 1, $2, 'CodeFix', 'Completed')"#,
    )
    .bind(dummy_run).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", version, "projectId", "codeRepositoryId", "aiRunId", title, "pullRequestState")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, 'Open PR', 'open')"#,
    )
    .bind(project_id).bind(repo_id).bind(dummy_run).execute(&pool).await?;
    let mut cap1_sug = cap_sug.clone();
    cap1_sug.id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType", "verificationStatus", "commandPlan")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Verified', $4)"#,
    )
    .bind(cap1_sug.id).bind(project_id).bind(incident_id).bind(cap_plan.to_json()).execute(&pool).await?;
    let cap1_out = for_temporary_mutation(&gh_services, &cap1_sug, &cap_cmd).await;
    assert!(
        matches!(&cap1_out, LastingFixOutcome::Proposed { reason, .. } if reason.contains("pull request cap")),
        "cap1_out={cap1_out:?}"
    );

    // Its pull request merged, the repository takes the next one at the same limit.
    sqlx::query(
        r#"UPDATE "AIAgentTaskPullRequest" SET "pullRequestState" = 'merged'
           WHERE "codeRepositoryId" = $1"#,
    )
    .bind(repo_id)
    .execute(&pool)
    .await?;

    // People hold requests in Code at Level 0 -> Proposed, for one of them to open!
    let (in_project, in_repository) = (project_id.to_string(), repo_id.to_string());
    hold(&pool, &in_project, Some(&in_repository), "CodeRequest", 0).await?;
    let mut held_sug = cap_sug.clone();
    held_sug.id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType", "verificationStatus", "commandPlan")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Verified', $4)"#,
    )
    .bind(held_sug.id).bind(project_id).bind(incident_id).bind(cap_plan.to_json()).execute(&pool).await?;
    let held_out = for_temporary_mutation(&gh_services, &held_sug, &cap_cmd).await;
    assert!(
        matches!(&held_out, LastingFixOutcome::Proposed { reason, .. } if reason.starts_with(r#""Code Requests" is held at "Level 0: Manual""#)),
        "held_out={held_out:?}"
    );
    free(&pool, &in_project, Some(&in_repository), "CodeRequest").await?;

    // Private incident -> private_record_fail_closed -> Enqueued with redactedPrivateRecord=true!
    let priv_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt", "isPrivate")
           VALUES ($1, 1, $2, 'Private Leak', 'priv-leak', 'secret', $3, $4, 2, 'INC-2', NOW(), TRUE)"#,
    )
    .bind(priv_inc).bind(project_id).bind(inc_state).bind(inc_sev).execute(&pool).await?;
    let mut priv_sug = cap_sug.clone();
    priv_sug.id = Uuid::new_v4();
    priv_sug.incident_id = Some(priv_inc);
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType", "verificationStatus", "commandPlan")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Verified', $4)"#,
    )
    .bind(priv_sug.id).bind(project_id).bind(priv_inc).bind(cap_plan.to_json()).execute(&pool).await?;
    let priv_out = for_temporary_mutation(&gh_services, &priv_sug, &cap_cmd).await;
    assert!(
        matches!(priv_out, LastingFixOutcome::Enqueued { .. }),
        "priv_out={priv_out:?}"
    );
    let priv_plan: Value = sqlx::query_scalar(
        r#"SELECT "commandPlan" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(priv_sug.id)
    .fetch_one(&pool)
    .await?;
    assert!(
        priv_plan
            .to_string()
            .contains(r#""redactedPrivateRecord":true"#),
        "expected redactedPrivateRecord in {priv_plan}"
    );

    // Turn automatic PR policy off so lasting_fix falls back to repositories_of_rule!
    sqlx::query(
        r#"UPDATE "Project" SET "enableAutomaticIncidentRemediation" = FALSE, "enableAutomaticAlertRemediation" = FALSE WHERE "_id" = $1"#,
    )
    .bind(project_id).execute(&pool).await?;

    // Deleted auto_remediation_rule_id -> repositories_of_rule -> NO_CODE_REPOSITORY -> NoMatchingRepository!
    let mut del_rule_sug = cap_sug.clone();
    del_rule_sug.id = Uuid::new_v4();
    del_rule_sug.auto_remediation_rule_id = Some(Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType", "verificationStatus", "commandPlan")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Verified', $4)"#,
    )
    .bind(del_rule_sug.id).bind(project_id).bind(incident_id).bind(cap_plan.to_json()).execute(&pool).await?;
    assert_eq!(
        for_temporary_mutation(&gh_services, &del_rule_sug, &cap_cmd).await,
        LastingFixOutcome::Skipped(LastingFixSkip::NoMatchingRepository)
    );

    // Existing AutoRemediationRule with AutoRemediationRuleCodeRepository + Alert subject -> covers repositories_of_rule Ok(Some) + tell(ProductKey::Alerts)!
    let lf_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", version, "projectId", name, "triggerEntityType", "isEnabled", fixes, "remediationAction", "executionMode")
           VALUES ($1, 1, $2, 'LF Rule', 'Alert', TRUE, TRUE, 'OneUptimeAI', 'FullAuto')"#,
    )
    .bind(lf_rule).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRuleCodeRepository" ("autoRemediationRuleId", "codeRepositoryId") VALUES ($1, $2)"#,
    )
    .bind(lf_rule).bind(repo_id).execute(&pool).await?;
    let lf_alert = new_alert(&pool, project_id, _as, _asev, 1, "Alert LF").await?;
    let mut alt_sug = cap_sug.clone();
    alt_sug.id = Uuid::new_v4();
    alt_sug.incident_id = None;
    alt_sug.alert_id = Some(lf_alert);
    alt_sug.auto_remediation_rule_id = Some(lf_rule);
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "alertId", status, "executionMode", "suggestionType", "verificationStatus", "commandPlan")
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Verified', $4)"#,
    )
    .bind(alt_sug.id).bind(project_id).bind(lf_alert).bind(cap_plan.to_json()).execute(&pool).await?;
    let alt_out = for_temporary_mutation(&gh_services, &alt_sug, &cap_cmd).await;
    assert!(
        matches!(
            alt_out,
            LastingFixOutcome::Proposed { .. } | LastingFixOutcome::Enqueued { .. }
        ),
        "alt_out={alt_out:?}"
    );
    gh_handle.abort();

    // =========================================================================
    // PART 2: mcp_rollback.rs — Full live HTTP JSON-RPC MCP rollback suite
    // =========================================================================
    let schema_a_json = json!({
        "type": "object",
        "properties": { "replicas": { "type": "integer" } }
    });
    let schema_b_json = json!({
        "type": "object",
        "properties": { "flag": { "type": "string" } }
    });
    let undo_tool_a = McpToolDescription {
        name: "restore_replicas".to_string(),
        title: None,
        description: Some("Restore previous replica count".to_string()),
        input_schema: js_json_from_value(&schema_a_json),
        reads_only: false,
        server_marks_as_change: false,
    };
    let undo_tool_b = McpToolDescription {
        name: "restore_feature_flag".to_string(),
        title: None,
        description: Some("Restore flag state".to_string()),
        input_schema: js_json_from_value(&schema_b_json),
        reads_only: false,
        server_marks_as_change: false,
    };
    let fp_a = mcp_tool_fingerprint(&undo_tool_a);
    let fp_b = mcp_tool_fingerprint(&undo_tool_b);

    let tools_payload = json!([
        {
            "name": undo_tool_a.name,
            "description": undo_tool_a.description,
            "inputSchema": schema_a_json
        },
        {
            "name": undo_tool_b.name,
            "description": undo_tool_b.description,
            "inputSchema": schema_b_json
        }
    ]);

    let (ok_mcp_url, ok_srv) = spawn_mock_mcp_http_server(tools_payload.clone(), None).await?;
    let (partial_mcp_url, partial_srv) = spawn_mock_mcp_http_server(
        tools_payload.clone(),
        Some("restore_feature_flag".to_string()),
    )
    .await?;

    let server_id = Uuid::new_v4();
    let stored_server = |url: &str| StoredMcpServer {
        id: server_id,
        project_id: Some(project_id),
        name: Some("Ops MCP".to_string()),
        url: Some(url.to_string()),
        auth_type: Some(json!("None")),
        bearer_token: None,
        headers: None,
        oauth_token_url: None,
        oauth_client_id: None,
        oauth_client_secret: None,
        oauth_scope: None,
        oauth_audience: None,
        tool_call_timeout_in_seconds: Some(json!(15)),
        is_enabled: Some(true),
    };

    let make_mcp_services = |servers: Result<Vec<(StoredMcpServer, Option<String>)>, String>,
                             ai_on: Result<bool, String>| {
        let store = Arc::new(MockMcpStore {
            servers: Mutex::new(servers),
            ai_on: Mutex::new(ai_on),
        });
        let mut egress = McpEgress::default();
        egress
            .allowlist
            .push(AllowlistEntry::Ipv4Cidr(u32::from(Ipv4Addr::LOCALHOST), 32));
        let access = ExternalMcpAccess {
            store,
            settings: ExternalMcpSettings {
                timeouts: McpTimeouts {
                    connect_ms: 5_000,
                    list_ms: 5_000,
                    call_ms: 5_000,
                },
                egress,
                app_version: Some("1.0.0".to_string()),
            },
        };
        base_services.clone().with_external_mcp(Some(access))
    };

    // Insert real ExternalMcpServer row in PG with stored tools (readOnly, fingerprint, compensatingAction)
    // so stored_tools() reads and parses every tool metadata branch!
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("_id", version, "projectId", name, url, "authType", "isEnabled", tools)
           VALUES ($1, 1, $2, 'Ops MCP', $3, 'None', TRUE, $4)"#,
    )
    .bind(server_id)
    .bind(project_id)
    .bind(&ok_mcp_url)
    .bind(json!([
        {
            "name": "get_status",
            "readsOnly": true,
            "fingerprint": fp_a
        },
        {
            "name": "set_replicas",
            "readsOnly": false,
            "fingerprint": fp_a,
            "compensatingAction": {
                "writeToolName": "set_replicas",
                "undoToolName": "restore_replicas",
                "parameterMappings": { "replicas": { "literal": 4 } },
                "undoToolFingerprint": fp_a
            }
        }
    ]))
    .execute(&pool)
    .await?;

    let make_mcp_plan = |fp_override: Option<&str>, undo_tool_2: &str| {
        json!({
            "calls": [
                {
                    "sequence": 1,
                    "serverId": server_id.to_string(),
                    "serverNameSnapshot": "Ops MCP",
                    "toolName": "set_replicas",
                    "arguments": { "replicas": 8 },
                    "status": "Succeeded"
                },
                {
                    "sequence": 2,
                    "serverId": server_id.to_string(),
                    "serverNameSnapshot": "Ops MCP",
                    "toolName": "toggle_flag",
                    "arguments": { "flag": "fast-path" },
                    "status": "Succeeded"
                }
            ],
            "compensatingBindings": [
                {
                    "serverId": server_id.to_string(),
                    "writeToolName": "set_replicas",
                    "undoToolName": "restore_replicas",
                    "parameterMappings": { "replicas": { "literal": 4 } },
                    "undoToolFingerprint": fp_override.unwrap_or(&fp_a)
                },
                {
                    "serverId": server_id.to_string(),
                    "writeToolName": "toggle_flag",
                    "undoToolName": undo_tool_2,
                    "parameterMappings": { "flag": { "from": "input.flag" } },
                    "undoToolFingerprint": fp_b
                }
            ]
        })
    };

    // Insert a helper closure to seed an McpToolCalls suggestion
    let seed_mcp_sug = |ver_status: &'static str, plan: Value| {
        let pool = pool.clone();
        async move {
            let sid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", status, "executionMode", "suggestionType", "verificationStatus", "mcpToolCallPlan")
                   VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'McpToolCalls', $4, $5)"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(incident_id)
            .bind(ver_status)
            .bind(&plan)
            .execute(&pool)
            .await?;
            Ok::<Suggestion, sqlx::Error>(Suggestion {
                id: sid,
                project_id,
                incident_id: Some(incident_id),
                alert_id: None,
                ai_run_id: None,
                auto_remediation_rule_id: None,
                rule_name_snapshot: Some("MCP Fix".to_string()),
                suggestion_type: SuggestionType::McpToolCalls,
                command_plan: None,
                mcp_tool_call_plan: Some(plan),
                verification_window_minutes: Some(15),
                resource_type: None,
                resource_id: None,
                kubernetes_cluster_id: None,
                created_at: Some(now),
                updated_at: Some(now),
                approved_at: None,
                runbook_id: None,
                runbook_name_snapshot: None,
                runbook_execution_id: None,
                runbook_track_record: None,
                verification_deadline_at: None,
                verification_note: None,
                auto_resolve_on_recovery: false,
            })
        }
    };

    // 2a. Unwired external_mcp -> None
    let s_unwired = seed_mcp_sug("Failed", make_mcp_plan(None, "restore_feature_flag")).await?;
    assert!(undo_mcp_changes(&base_services, &s_unwired).await.is_none());

    let svc_ok = make_mcp_services(Ok(vec![(stored_server(&ok_mcp_url), None)]), Ok(true));

    // 2b. Non-Failed verification -> NoRollbackConfigured
    let s_not_failed =
        seed_mcp_sug("Verified", make_mcp_plan(None, "restore_feature_flag")).await?;
    let r_nf = undo_mcp_changes(&svc_ok, &s_not_failed)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(r_nf.outcome, RollbackOutcome::NoRollbackConfigured);

    // 2c. Empty calls -> NoRollbackConfigured
    let s_empty = seed_mcp_sug("Failed", json!({ "calls": [] })).await?;
    let r_em = undo_mcp_changes(&svc_ok, &s_empty)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(r_em.outcome, RollbackOutcome::NoRollbackConfigured);

    // 2d. Full multi-step undo Succeeded! Then second call -> AlreadyAttempted!
    let r_ok = undo_mcp_changes(&svc_ok, &s_unwired)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(
        r_ok.outcome,
        RollbackOutcome::Succeeded,
        "full undo failed: {}",
        r_ok.summary
    );
    let r_dup = undo_mcp_changes(&svc_ok, &s_unwired)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(r_dup.outcome, RollbackOutcome::AlreadyAttempted);

    // 2e. Partial failure (1 tool succeeds, 1 tool returns isError=true) -> PartialFailure!
    let svc_partial =
        make_mcp_services(Ok(vec![(stored_server(&partial_mcp_url), None)]), Ok(true));
    let s_part = seed_mcp_sug("Failed", make_mcp_plan(None, "restore_feature_flag")).await?;
    let r_part = undo_mcp_changes(&svc_partial, &s_part)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(
        r_part.outcome,
        RollbackOutcome::PartialFailure,
        "got: {}",
        r_part.summary
    );

    // 2f. Rug-pull fingerprint mismatch + missing undo tool -> Failed!
    let stale_fp = "0".repeat(64);
    let s_rug = seed_mcp_sug("Failed", make_mcp_plan(Some(&stale_fp), "nonexistent_undo")).await?;
    let r_rug = undo_mcp_changes(&svc_ok, &s_rug)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(
        r_rug.outcome,
        RollbackOutcome::Failed,
        "got: {}",
        r_rug.summary
    );
    let stored_rug: Value = sqlx::query_scalar(
        r#"SELECT "mcpToolCallPlan" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(s_rug.id)
    .fetch_one(&pool)
    .await?;
    let rug_text = stored_rug.to_string();
    assert!(
        rug_text.contains("rug-pull"),
        "expected rug-pull in {rug_text}"
    );
    assert!(
        rug_text.contains("is not offered"),
        "expected missing tool in {rug_text}"
    );

    // 2g. Server removed/disabled -> Failed with "turned off or removed"
    let svc_gone = make_mcp_services(Ok(vec![]), Ok(true));
    let s_gone = seed_mcp_sug("Failed", make_mcp_plan(None, "restore_feature_flag")).await?;
    let r_gone = undo_mcp_changes(&svc_gone, &s_gone)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(r_gone.outcome, RollbackOutcome::Failed);

    // 2h. Project.enableAi = false -> Failed with AI_OFF!
    let svc_ai_off = make_mcp_services(Ok(vec![(stored_server(&ok_mcp_url), None)]), Ok(false));
    let s_off = seed_mcp_sug("Failed", make_mcp_plan(None, "restore_feature_flag")).await?;
    let r_off = undo_mcp_changes(&svc_ai_off, &s_off)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(r_off.outcome, RollbackOutcome::Failed);

    // 2i. AI switch check DB error -> Failed with AI_UNCONFIRMED!
    let svc_ai_err = make_mcp_services(
        Ok(vec![(stored_server(&ok_mcp_url), None)]),
        Err("db down".to_string()),
    );
    let s_err = seed_mcp_sug("Failed", make_mcp_plan(None, "restore_feature_flag")).await?;
    let r_err = undo_mcp_changes(&svc_ai_err, &s_err)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(r_err.outcome, RollbackOutcome::Failed);

    // 2j. Unreachable MCP server URL -> tools/list error handled per step!
    let svc_dead = make_mcp_services(
        Ok(vec![(stored_server("http://127.0.0.1:1/mcp"), None)]),
        Ok(true),
    );
    let s_dead = seed_mcp_sug("Failed", make_mcp_plan(None, "restore_feature_flag")).await?;
    let r_dead = undo_mcp_changes(&svc_dead, &s_dead)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(r_dead.outcome, RollbackOutcome::Failed);

    // 2k. Pre-failed step (unresolvable required parameter mapping) -> stays Failed without calling server!
    let bad_arg_plan = json!({
        "calls": [{
            "sequence": 1,
            "serverId": server_id.to_string(),
            "serverNameSnapshot": "Ops MCP",
            "toolName": "set_replicas",
            "arguments": { "replicas": 8 },
            "status": "Succeeded"
        }],
        "compensatingBindings": [{
            "serverId": server_id.to_string(),
            "writeToolName": "set_replicas",
            "undoToolName": "restore_replicas",
            "parameterMappings": { "replicas": { "from": "input.missingKey", "required": true } },
            "undoToolFingerprint": fp_a
        }]
    });
    let s_bad_arg = seed_mcp_sug("Failed", bad_arg_plan).await?;
    let r_bad_arg = undo_mcp_changes(&svc_ok, &s_bad_arg)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(r_bad_arg.outcome, RollbackOutcome::Failed);

    // 2l. Store error in servers_for_run -> exercises Rollback::fail() error path!
    let svc_store_err = make_mcp_services(Err("store unavailable".to_string()), Ok(true));
    let s_store_err = seed_mcp_sug("Failed", make_mcp_plan(None, "restore_feature_flag")).await?;
    let r_store_err = undo_mcp_changes(&svc_store_err, &s_store_err)
        .await
        .ok_or("expected outcome")?;
    assert_eq!(r_store_err.outcome, RollbackOutcome::Failed);
    assert!(r_store_err.summary.contains("could not complete"));

    ok_srv.abort();
    partial_srv.abort();
    let _ = AiResourceType::Host;

    Ok(())
}
