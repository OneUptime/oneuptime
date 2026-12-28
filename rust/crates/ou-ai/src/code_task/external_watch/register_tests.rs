//! Live PostgreSQL and mock host-state tests covering `code_task/external_watch/register.rs`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_base_api::InMemoryAuthResolver;
use ou_code_host::linked_pull_requests::{
    LinkedPullRequestReadProblem, LinkedPullRequestState, LinkedPullRequestStates, LinkedRepository,
};
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::daily_usage::AiDailyUsageCounter;
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubLinkedPrStates {
    outcome: Result<LinkedPullRequestState, LinkedPullRequestReadProblem>,
}

#[async_trait]
impl LinkedPullRequestStates for StubLinkedPrStates {
    async fn read_state(
        &self,
        _repository: &LinkedRepository,
        _number: i64,
    ) -> Result<LinkedPullRequestState, LinkedPullRequestReadProblem> {
        self.outcome.clone()
    }
}

fn make_state(
    pool: sqlx::PgPool,
    linked: Option<Arc<dyn LinkedPullRequestStates>>,
) -> CodeTaskApiState {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "ext-watch-reg-test".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let auth = Arc::new(InMemoryAuthResolver::new("jwt-secret-ext-watch"));
    let mut state = CodeTaskApiState::new(
        auth,
        service,
        pool,
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    );
    state.linked_pull_requests = linked;
    state
}

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[tokio::test]
async fn covers_external_watch_targets_host_states_and_existing_updates_on_live_postgres(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let exc_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    let insight_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout', $3)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("checkout-{svc_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'checkout', $3, 'GitHub', 'acme', 'checkout', 'main', 'inst-1')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("repo-{repo_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "exceptionType", "message", "fingerprint")
           VALUES ($1, 1, $2, $3, 'TypeError', 'boom', 'fp-ext-1')"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let mon_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Investigating', $3, '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("is-{inc_state_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev 1', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("isev-{inc_sev_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber",
               "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Outage', $3, 1, $4, $5)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{inc_id}"))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, TRUE)"#,
    )
    .bind(alert_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .bind(format!("asev-{alert_sev_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumber",
               "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, 'High error', 1, $3, $4)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', 1)"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .bind(format!("ms-{mon_status_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'API Health', $3, 'API', $4)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(format!("mon-{mon_id}"))
    .bind(mon_status_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "title", "detailMarkdown", "insightType",
               "severity", "status", "fingerprint", "telemetryServiceId", "telemetryExceptionId",
               "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, 'Slow op', 'Detail markdown', 'TraceSlowOperation', 'High', 'Open', 'fp-i1', $3, $4, NOW(), NOW())"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .bind(svc_id)
    .bind(exc_id)
    .execute(&pool)
    .await?;

    let owner = owner_props(project_id, user_id);
    let root = InteractionProps::root();
    let state = make_state(pool.clone(), None);

    // 1. resolve_targets: missing exception / service / incident / alert / monitor / insight -> NotFound.
    for asked in [
        WatchAsked {
            exception_id: Some(Uuid::new_v4()),
            ..WatchAsked::default()
        },
        WatchAsked {
            service_id: Some(Uuid::new_v4()),
            ..WatchAsked::default()
        },
        WatchAsked {
            incident_id: Some(Uuid::new_v4()),
            ..WatchAsked::default()
        },
        WatchAsked {
            alert_id: Some(Uuid::new_v4()),
            ..WatchAsked::default()
        },
        WatchAsked {
            monitor_ids: Some(vec![Uuid::new_v4().to_string()]),
            ..WatchAsked::default()
        },
        WatchAsked {
            insight_id: Some(Uuid::new_v4()),
            ..WatchAsked::default()
        },
    ] {
        assert!(matches!(
            resolve_targets(&state, &owner, project_id, &asked).await,
            Err(DbError::NotFound(_))
        ));
    }

    // Valid resolve_targets with fingerprint lookup + incident + alert + monitor + non-root insight narrowing!
    let resolved = resolve_targets(
        &state,
        &owner,
        project_id,
        &WatchAsked {
            exception_fingerprint: Some("fp-ext-1".to_string()),
            incident_id: Some(inc_id),
            alert_id: Some(alert_id),
            monitor_ids: Some(vec![mon_id.to_string()]),
            insight_id: Some(insight_id),
            ..WatchAsked::default()
        },
    )
    .await?;
    assert_eq!(
        resolved.exception_id.as_deref(),
        Some(exc_id.to_string().as_str())
    );
    assert_eq!(
        resolved.service_id.as_deref(),
        Some(svc_id.to_string().as_str())
    );
    assert_eq!(resolved.insight_type.as_deref(), Some("TraceSlowOperation"));
    assert_eq!(resolved.incident_ids, vec![inc_id.to_string()]);
    assert_eq!(resolved.alert_ids, vec![alert_id.to_string()]);

    // 2. read_host_pull_request_state: NotFound -> Err(NotFound), Other -> Ok(None), Ok -> Ok(Some).
    let state_not_found = make_state(
        pool.clone(),
        Some(Arc::new(StubLinkedPrStates {
            outcome: Err(LinkedPullRequestReadProblem::NotFound),
        })),
    );
    assert!(matches!(
        read_host_pull_request_state(&state_not_found, project_id, repo_id, 99).await,
        Err(DbError::NotFound(_))
    ));
    let state_transient = make_state(
        pool.clone(),
        Some(Arc::new(StubLinkedPrStates {
            outcome: Err(LinkedPullRequestReadProblem::ReadFailed(
                "timeout".to_string(),
            )),
        })),
    );
    assert!(
        read_host_pull_request_state(&state_transient, project_id, repo_id, 99)
            .await?
            .is_none()
    );
    let state_merged = make_state(
        pool.clone(),
        Some(Arc::new(StubLinkedPrStates {
            outcome: Ok(LinkedPullRequestState {
                state: ou_code_host::pull_request_state::PullRequestState::Merged,
                merge_commit_sha: Some("abcdef1234567890abcdef1234567890abcdef12".to_string()),
                merged_at: Some(Utc::now()),
            }),
        })),
    );
    assert!(
        read_host_pull_request_state(&state_merged, project_id, repo_id, 99)
            .await?
            .is_some()
    );

    // 3. Full watch_pull_request: first register open PR, then re-register as merged with metadata updates!
    let mut open_body = Map::new();
    open_body.insert("codeRepositoryId".to_string(), json!(repo_id.to_string()));
    open_body.insert("pullRequestNumber".to_string(), json!(55));
    open_body.insert("serviceId".to_string(), json!(svc_id.to_string()));
    open_body.insert("title".to_string(), json!("Fix slow query"));
    let first = watch_pull_request(&state, &owner, project_id, &open_body, Utc::now()).await?;
    assert_eq!(first["alreadyRegistered"], json!(false));
    assert_eq!(first["pullRequestState"], json!("open"));

    let mut update_body = open_body.clone();
    update_body.insert("description".to_string(), json!("Adds composite index"));
    update_body.insert("headRefName".to_string(), json!("fix/index"));
    update_body.insert("baseRefName".to_string(), json!("main"));
    update_body.insert(
        "mergeCommitSha".to_string(),
        json!("1234567890abcdef1234567890abcdef12345678"),
    );
    update_body.insert("mergedAt".to_string(), json!(Utc::now().to_rfc3339()));
    update_body.insert("incidentId".to_string(), json!(inc_id.to_string()));
    update_body.insert("alertId".to_string(), json!(alert_id.to_string()));
    let second = watch_pull_request(&state, &owner, project_id, &update_body, Utc::now()).await?;
    assert_eq!(second["alreadyRegistered"], json!(true));
    assert_eq!(second["pullRequestState"], json!("merged"));
    assert_eq!(second["productionStatus"], json!("AwaitingDeploy"));

    // Re-registering an already-merged PR with existing productionStatus keeps status and updates metadata cleanly.
    let third = watch_pull_request(&state, &root, project_id, &update_body, Utc::now()).await?;
    assert_eq!(third["alreadyRegistered"], json!(true));

    // Closed PR cannot be re-registered unless merged or open on host.
    sqlx::query(
        r#"UPDATE "AIAgentTaskPullRequest" SET "pullRequestState" = 'closed'
           WHERE "projectId" = $1 AND "codeRepositoryId" = $2 AND "pullRequestNumber" = 55"#,
    )
    .bind(project_id)
    .bind(repo_id)
    .execute(&pool)
    .await?;
    assert!(matches!(
        watch_pull_request(&state, &owner, project_id, &open_body, Utc::now()).await,
        Err(DbError::BadData(_))
    ));

    // Additional plan edge branches: infer_metric_kind, infer_log_kind, Telemetry candidates & DeployGuardrail refusal.
    assert_eq!(
        infer_metric_kind(&PlanInput {
            metric_name: Some("m".to_string()),
            bucket_problem: Some("Coarse".to_string()),
            ..PlanInput::default()
        }),
        Some("HistogramBuckets")
    );
    assert_eq!(
        infer_log_kind(&PlanInput {
            span_name: Some("GET /x".to_string()),
            ..PlanInput::default()
        }),
        "SilentFailures"
    );
    assert!(resolve_external_watch_plan(
        &PlanInput {
            check_type: Some("DeployGuardrail"),
            ..PlanInput::default()
        },
        Utc::now()
    )
    .is_err());

    Ok(())
}
