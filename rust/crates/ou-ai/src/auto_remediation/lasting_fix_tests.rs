use std::sync::Arc;

use chrono::Utc;
use ou_code_host::declared_code::{
    DeclaredCodeOwnerCandidate, DeclaredCodeOwnerReason, DeclaringRepository,
};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::auto_remediation::command_plan::{
    CommandRun, CommandRunStatus, PolicyVerdict, RollbackStatus,
};
use crate::auto_remediation::suggestion::SuggestionType;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sample_suggestion(
    id: Uuid,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    command_plan: Option<Value>,
) -> Suggestion {
    Suggestion {
        id,
        project_id,
        incident_id,
        alert_id: None,
        ai_run_id: None,
        auto_remediation_rule_id: None,
        rule_name_snapshot: None,
        suggestion_type: SuggestionType::CommandPlan,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        kubernetes_cluster_id: None,
        resource_type: None,
        resource_id: None,
        command_plan,
        mcp_tool_call_plan: None,
        verification_window_minutes: Some(15),
        created_at: Some(Utc::now()),
        updated_at: Some(Utc::now()),
        approved_at: None,
        runbook_track_record: None,
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    }
}

fn sample_cmd(
    step_type: CommandStepType,
    command: &str,
    git_ops: Option<CommandGitOps>,
) -> PlanCommand {
    PlanCommand {
        sequence: 1,
        step_type,
        runner_id: Uuid::new_v4().to_string(),
        runner_name_snapshot: "cluster-agent".to_string(),
        kubernetes_cluster_id: None,
        kubernetes_cluster_name_snapshot: None,
        kubectl_tier: None,
        resource_type: None,
        resource_id: None,
        resource_name_snapshot: None,
        resource_command_tier: None,
        managed_as_code: None,
        command: command.to_string(),
        timeout_in_ms: 30_000,
        rationale: "scale workload".to_string(),
        expected_effect: "more replicas".to_string(),
        rollback_command: None,
        policy_verdict: PolicyVerdict::AutoApproved,
        rolled_back_change_id: None,
        was_auto_executed: false,
        git_ops,
        revert_watch: None,
        git_ops_lasting_fix: None,
        dry_run: None,
        reach: None,
        track_record: None,
        execution: Some(CommandRun::new(CommandRunStatus::Succeeded)),
        rollback_execution: None,
    }
}

#[test]
fn pure_helpers_cover_verification_ended_owner_selection_and_eligibility() {
    assert!(has_verification_ended(
        Some(VerificationStatus::Verified),
        None
    ));
    assert!(has_verification_ended(
        Some(VerificationStatus::Skipped),
        None
    ));
    assert!(!has_verification_ended(
        Some(VerificationStatus::Pending),
        None
    ));
    assert!(!has_verification_ended(None, None));
    let mut plan = CommandPlan {
        commands: Vec::new(),
        execution_status: None,
        execution_started_at: None,
        execution_completed_at: None,
        rollback_status: Some(RollbackStatus::NotAttempted),
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    };
    assert!(!has_verification_ended(
        Some(VerificationStatus::Failed),
        Some(&plan)
    ));
    plan.rollback_status = Some(RollbackStatus::Completed);
    assert!(has_verification_ended(
        Some(VerificationStatus::Failed),
        Some(&plan)
    ));

    assert_eq!(
        select_automatic_owner(&[], true),
        Err(OwnerMiss::NoRepositories)
    );
    let mk_cand =
        |id: &str, reason: DeclaredCodeOwnerReason, score: u32| DeclaredCodeOwnerCandidate {
            repository: DeclaringRepository {
                id: id.to_string(),
                name: id.to_string(),
                organization_name: "acme".to_string(),
                repository_name: id.to_string(),
            },
            reason,
            score,
            matched_paths: Vec::new(),
        };
    let only_repo = vec![mk_cand("r1", DeclaredCodeOwnerReason::OnlyRepository, 10)];
    assert_eq!(
        select_automatic_owner(&only_repo, true),
        Err(OwnerMiss::NoMatchingRepository)
    );
    let has_code = vec![mk_cand("r1", DeclaredCodeOwnerReason::HasCodeOfKind, 20)];
    assert_eq!(
        select_automatic_owner(&has_code, false),
        Err(OwnerMiss::NoMatchingRepository)
    );
    assert!(select_automatic_owner(&has_code, true).is_ok());
    let tied = vec![
        mk_cand("r1", DeclaredCodeOwnerReason::NamedByTag, 100),
        mk_cand("r2", DeclaredCodeOwnerReason::NamedByTag, 100),
    ];
    assert_eq!(
        select_automatic_owner(&tied, true),
        Err(OwnerMiss::AmbiguousRepository)
    );

    assert!(!eligibility(false, None, None, None, true).may_start);
    assert!(!eligibility(true, None, None, None, true).may_start);
    assert!(
        !eligibility(
            true,
            Some(RuleEntity::Incident),
            None,
            Some("blocked"),
            true
        )
        .may_start
    );
    assert!(!eligibility(true, Some(RuleEntity::Incident), None, None, false).may_start);
}

#[tokio::test]
async fn lasting_fix_pg_paths_cover_read_stored_is_ai_on_skip_and_withdraw() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let services =
        RemediationServices::new(pool.clone(), db, Arc::new(RecordedChannels::default()));

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'LastingFixProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("lf-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    assert_eq!(is_ai_on(&pool, project_id).await?, Some(true));
    assert_eq!(is_ai_on(&pool, Uuid::new_v4()).await?, None);

    let missing_sug = sample_suggestion(Uuid::new_v4(), project_id, None, None);
    let stored_missing = read_stored(&pool, &missing_sug).await;
    assert!(stored_missing.plan.is_none());
    assert!(stored_missing.verification.is_none());

    let non_gitops = sample_cmd(CommandStepType::Kubectl, "kubectl get pods", None);
    assert_eq!(
        for_temporary_mutation(&services, &missing_sug, &non_gitops).await,
        LastingFixOutcome::Skipped(LastingFixSkip::NotEligible)
    );

    let gitops_cmd = sample_cmd(
        CommandStepType::Kubectl,
        "kubectl scale deployment/web -n prod --replicas=5",
        Some(CommandGitOps {
            controller: GitOpsController::ArgoCd,
            owner_kind: "Application".to_string(),
            owner_name: "web-app".to_string(),
            owner_namespace: Some("argocd".to_string()),
            evidence: "argocd.argoproj.io/tracking-id".to_string(),
            repository_hint: Some("acme/infra".to_string()),
            object_kind: "Deployment".to_string(),
            object_name: "web".to_string(),
            object_namespace: "prod".to_string(),
            puts_back: true,
            reconciles_on_its_own: true,
            summary: "Argo CD reconciles this Deployment".to_string(),
        }),
    );
    assert_eq!(
        for_temporary_mutation(&services, &missing_sug, &gitops_cmd).await,
        LastingFixOutcome::Skipped(LastingFixSkip::CodeNotServed)
    );

    let sug_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Outage', 'outage', $3, $4, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let rolled_plan = json!({
        "rollbackStatus": "Completed",
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "kubernetesClusterId": Uuid::new_v4().to_string(),
            "runnerId": Uuid::new_v4().to_string(),
            "runnerNameSnapshot": "cluster-agent",
            "command": "kubectl get pods",
            "timeoutInMs": 30000,
            "rationale": "inspect",
            "expectedEffect": "list",
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": false,
            "gitOpsLastingFix": {
                "status": "proposed",
                "triggerReason": "temporary-mutation",
                "repositoryId": repo_id.to_string(),
                "repositoryFullName": "acme/infra",
                "triggeredAt": "2026-10-01T00:00:00Z"
            }
        }]
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "commandPlan", "verificationStatus"
           ) VALUES ($1, 1, $2, $3, 'RolledBack', 'FullAuto', 'CommandPlan', $4, 'Failed')"#,
    )
    .bind(sug_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(&rolled_plan)
    .execute(&pool)
    .await?;

    let sug = sample_suggestion(sug_id, project_id, Some(inc_id), Some(rolled_plan));
    let stored = read_stored(&pool, &sug).await;
    assert_eq!(stored.verification, Some(VerificationStatus::Failed));
    let withdrawn = withdraw_proposal(&services, &sug).await;
    assert_eq!(withdrawn, LastingFixOutcome::Withdrawn { sequence: 1 });

    let no_subj = sample_suggestion(sug_id, project_id, None, None);
    tell(&services, &no_subj, "ignored".to_string()).await;

    Ok(())
}

#[tokio::test]
async fn a_fix_may_read_the_code_repositories_its_rule_names() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', $1) RETURNING "_id""#,
    )
    .bind(format!("acme-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let rule: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType")
           VALUES (1, $1, 'Fix checkout', 'Incident') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let allowed = |rule| repositories_of_rule(&pool, project_id, rule);

    // Without a rule, and with one that names none, every connected one.
    assert_eq!(allowed(None).await, EVERY_CODE_REPOSITORY);
    assert_eq!(allowed(Some(rule)).await, EVERY_CODE_REPOSITORY);

    let shop: Uuid = sqlx::query_scalar(
        r#"WITH shop AS (
               INSERT INTO "CodeRepository" (version, "projectId", name, slug,
                      "repositoryHostedAt", "organizationName", "repositoryName")
               VALUES (1, $1, 'shop', 'shop', 'GitHub', 'acme', 'shop') RETURNING "_id")
           INSERT INTO "AutoRemediationRuleCodeRepository" ("autoRemediationRuleId", "codeRepositoryId")
           SELECT $2, "_id" FROM shop RETURNING "codeRepositoryId""#,
    )
    .bind(project_id)
    .bind(rule)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        allowed(Some(rule)).await,
        CodeRepositoryAllowance {
            is_every_repository: false,
            repository_ids: vec![shop.to_string()],
        }
    );

    // A rule that is not there might have kept a repository out: another project's, one that
    // was deleted, and one that cannot be read.
    assert_eq!(
        repositories_of_rule(&pool, Uuid::new_v4(), Some(rule)).await,
        NO_CODE_REPOSITORY
    );
    assert_eq!(allowed(Some(Uuid::new_v4())).await, NO_CODE_REPOSITORY);
    sqlx::query(r#"ALTER TABLE "AutoRemediationRule" RENAME TO "RulesElsewhere""#)
        .execute(&pool)
        .await?;
    assert_eq!(allowed(Some(rule)).await, NO_CODE_REPOSITORY);
    Ok(())
}
