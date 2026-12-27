//! A fix is approved, or dismissed, only by who may do so, asked through the routes the Dashboard
//! calls; and a runbook that does not start leaves its fix waiting.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::auto_remediation::approval::Approver;
use ou_ai::auto_remediation::chat_actions::AiRemediationApprovalPresses;
use ou_ai::auto_remediation::chat_message::encode_action_value;
use ou_ai::auto_remediation::resource_type::AiResourceType;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::{
    build_code_task_router, CodeTaskApiState, DECLARED_CODE_NOT_DECLARED_MESSAGE,
};
use ou_ai::code_webhooks::ProductNameSource;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::unified_approval::{
    ApprovalContext, ApprovalSource, AutoRemediationApprovals, UnifiedApprovalDecisionAction,
    UnifiedApprovalDecisionRequest,
};
use ou_ai::usage::AiUsage;
use ou_ai::{
    approve_and_execute_suggestion_pg, build_app_pipelines_router, evaluate_rules_for_incident,
    AiState, LLMProviderConfig, LlmType, PgAiPipelinesStore,
};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::workspace_messaging::{WorkspaceMessageBlocks, WorkspaceType};
use ou_db_pg::{
    InteractionProps, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_notifications::chat_members::ChatMember;
use ou_notifications::remediation_approval::{
    RemediationApprovalPresses, RemediationPress, RemediationPressOutcome,
    SUBMIT_APPROVE_REMEDIATION, VIEW_APPROVE_REMEDIATION,
};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use crate::command_rounds::runner_instead_of;
use crate::support::{TestResult, World};

/// The AI routes as the server serves them - the pipelines', and Code's, which ask for a fix's
/// step in the code that declares it - over the world's database, and who signs in.
pub(crate) struct Server<'a> {
    world: &'a World,
    pub(crate) people: Arc<InMemoryAuthResolver>,
    app: Router,
}

/// Somebody signed in.
pub(crate) struct Member {
    pub(crate) id: Uuid,
    pub(crate) token: String,
}

impl<'a> Server<'a> {
    pub(crate) fn new(world: &'a World) -> Self {
        Self::with(world, |state| state)
    }

    /// The same, its AI routes given what `equip` gives them.
    pub(crate) fn with(world: &'a World, equip: impl FnOnce(AiState) -> AiState) -> Self {
        let people = Arc::new(InMemoryAuthResolver::new("approval-secret"));
        people.add_project(ProjectAuthState {
            project_id: world.project_id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let state = AiState::new(LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: None,
            base_url: None,
            model_name: None,
            is_global_provider: true,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        })
        .with_store(Arc::new(PgAiPipelinesStore::with_service(
            world.pool.clone(),
            Arc::clone(&world.services.db),
        )))
        .with_auth_resolver(people.clone());
        let state = equip(state);
        state.register_project(world.project_id.to_string(), 10_000);
        let store = Arc::new(PgAiStore::new(
            world.pool.clone(),
            Arc::clone(&world.services.db),
        ));
        let usage = AiUsage::new(
            store.clone(),
            store.clone(),
            store.clone(),
            AiDailyUsageCounter::without_valkey(),
            false,
        );
        let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
        let code = CodeTaskApiState::new(
            people.clone(),
            Arc::clone(&world.services.db),
            world.pool.clone(),
            store.clone(),
            store,
            usage,
            billing,
        );
        Self {
            world,
            people,
            app: build_app_pipelines_router(Arc::new(state))
                .merge(Router::new().nest("/api", build_code_task_router(Arc::new(code)))),
        }
    }

    /// A member of the project who was given `permissions`.
    pub(crate) async fn member(&self, permissions: Vec<UserPermission>) -> TestResult<Member> {
        let id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "User" ("_id", version, email, slug) VALUES ($1, 1, $2, $2)"#)
            .bind(id)
            .bind(format!("member-{}@example.test", id.simple()))
            .execute(&self.world.pool)
            .await?;
        let project = self.world.project_id.to_string();
        self.people.set_user_global_permissions(
            id.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project.clone()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        self.people.set_user_tenant_permissions(
            id.to_string(),
            project,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = self.people.sign_user_jwt(&UserSessionClaims {
            user_id: id.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })?;
        Ok(Member { id, token })
    }

    /// `member` posts `body` to the AI route `path`: its status, `Retry-After` and answer.
    pub(crate) async fn post(
        &self,
        path: &str,
        body: Value,
        member: &Member,
    ) -> TestResult<(StatusCode, Option<u64>, Value)> {
        let headers = [
            ("tenantid", self.world.project_id.to_string()),
            ("authorization", format!("Bearer {}", member.token)),
        ];
        self.post_with(path, body, &headers).await
    }

    /// The same, by whoever `headers` say.
    pub(crate) async fn post_with(
        &self,
        path: &str,
        body: Value,
        headers: &[(&str, String)],
    ) -> TestResult<(StatusCode, Option<u64>, Value)> {
        let mut request = Request::post(path).header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        let request = request.body(Body::from(body.to_string()))?;
        let answer = self.app.clone().oneshot(request).await?;
        let status = answer.status();
        let retry_after = answer
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok());
        let body = answer.into_body().collect().await?.to_bytes();
        Ok((status, retry_after, serde_json::from_slice(&body)?))
    }

    /// `member` presses Approve or Dismiss on the fix `id`'s card.
    async fn press(
        &self,
        what: &str,
        id: Uuid,
        member: &Member,
    ) -> TestResult<(StatusCode, Value)> {
        let request = Request::post(format!("/api/auto-remediation/{what}"))
            .header("content-type", "application/json")
            .header("tenantid", self.world.project_id.to_string())
            .header("authorization", format!("Bearer {}", member.token))
            .body(Body::from(json!({ "suggestionId": id }).to_string()))?;
        let answer = self.app.clone().oneshot(request).await?;
        let status = answer.status();
        let body = answer.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&body)?))
    }
}

/// A cluster whose AI agent is connected, where OneUptime AI's fixes are approved first.
pub(crate) async fn cluster(world: &World) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"WITH cluster AS (
               INSERT INTO "KubernetesCluster" (version, "projectId", name, slug,
                   "clusterIdentifier", "aiRemediationMode")
               VALUES (1, $1, 'production', 'production', 'production', 'RequireApproval')
               RETURNING "_id"
           ), agent AS (
               INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId",
                   "connectionStatus", "lastAliveAt", "agentVersion")
               SELECT 1, $1, "_id", 'connected', now(), '18.7.0' FROM cluster
           )
           SELECT "_id" FROM cluster"#,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?)
}

/// A fix of one kubectl command on `cluster`, waiting for approval.
async fn kubectl_fix(world: &World, cluster: Uuid) -> TestResult<Uuid> {
    let agent: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "KubernetesAiAgent" WHERE "kubernetesClusterId" = $1"#,
    )
    .bind(cluster)
    .fetch_one(&world.pool)
    .await?;
    let restart = json!({
        "sequence": 1,
        "stepType": "Kubectl",
        "runnerId": agent,
        "runnerNameSnapshot": "Kubernetes AI agent",
        "kubernetesClusterId": cluster,
        "kubernetesClusterNameSnapshot": "production",
        "command": "kubectl rollout restart deployment/checkout -n shop",
        "policyVerdict": "RequiresApproval"
    });
    fix_of(world, restart).await
}

/// The fix of the incident that makes one change, `command`, and waits for approval.
async fn fix_of(world: &World, command: Value) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
               "suggestionType", status, "executionMode", "commandPlan")
           VALUES (1, $1, $2, 'CommandPlan', 'Suggested', 'Suggest', $3) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(json!({ "commands": [command] }))
    .fetch_one(&world.pool)
    .await?)
}

async fn commands_handed_out(world: &World) -> TestResult<i64> {
    Ok(sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunnerJob""#)
        .fetch_one(&world.pool)
        .await?)
}

#[tokio::test]
async fn a_fix_of_commands_is_approved_only_by_who_may_change_their_cluster() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let fix = kubectl_fix(&world, cluster(&world).await?).await?;

    // Reads the fix and starts runbooks, and may not edit clusters.
    let runs_runbooks = server
        .member(vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("EditKubernetesCluster"),
        ])
        .await?;
    let (status, answer) = server.press("approve", fix, &runs_runbooks).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(
        answer["message"],
        json!("You do not have permission to edit Kubernetes cluster \"production\", so you cannot approve an AI plan that changes it. Ask someone who may edit the cluster to approve it, or dismiss the suggestion.")
    );
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));
    assert_eq!(commands_handed_out(&world).await?, 0);

    let edits_clusters = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let (status, answer) = server.press("approve", fix, &edits_clusters).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let fix = world.fix(fix).await?;
    assert_eq!(fix["status"], json!("Approved"));
    assert_eq!(fix["approvedByUserId"], json!(edits_clusters.id));
    Ok(())
}

#[tokio::test]
async fn a_fix_whose_agent_is_away_waits_until_it_is_back() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let cluster = cluster(&world).await?;
    let fix = kubectl_fix(&world, cluster).await?;
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let agent_is = |status: &'static str| {
        sqlx::query(r#"UPDATE "KubernetesAiAgent" SET "connectionStatus" = $1"#)
            .bind(status)
            .execute(&world.pool)
    };
    let mode_is = |mode: &'static str| {
        sqlx::query(r#"UPDATE "KubernetesCluster" SET "aiRemediationMode" = $1"#)
            .bind(mode)
            .execute(&world.pool)
    };

    agent_is("disconnected").await?;
    let (status, answer) = server.press("approve", fix, &member).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer["message"],
        json!("Command 1 cannot run now: cluster \"production\" no longer allows AI remediation (its Kubernetes AI agent is not connected). Nothing ran, and the fix still waits. Approve it again once this is put right, or dismiss it.")
    );
    agent_is("connected").await?;

    mode_is("Disabled").await?;
    let (status, answer) = server.press("approve", fix, &member).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let why = answer["message"].as_str().unwrap_or_default();
    assert!(why.contains("AI fixes are turned off for it"), "{why}");
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));
    assert_eq!(commands_handed_out(&world).await?, 0);

    mode_is("RequireApproval").await?;
    let (status, answer) = server.press("approve", fix, &member).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(world.fix(fix).await?["status"], json!("Approved"));
    Ok(())
}

#[tokio::test]
async fn a_cloud_change_is_approved_only_while_the_inventory_lists_its_resource() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let (account, agent) = world
        .cloud_account(
            AiResourceType::AwsAccount,
            "123456789012",
            "RequireApproval",
        )
        .await?;
    let service = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";
    let scale_out = json!({
        "sequence": 1,
        "stepType": "ResourceCommand",
        "runnerId": agent,
        "runnerNameSnapshot": "Cloud AI agent",
        "resourceType": "AwsAccount",
        "resourceId": account,
        "resourceNameSnapshot": "prod",
        "resourceCommandTier": "SafeWrite",
        "command": format!("cloud scale-out {service} --count 4"),
        "policyVerdict": "RequiresApproval"
    });
    let fix = fix_of(&world, scale_out).await?;
    let owner = server
        .member(vec![UserPermission::allow("ProjectOwner")])
        .await?;
    let (status, answer) = server.press("approve", fix, &owner).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer["message"],
        json!(format!("Command 1 cannot run now: The resource {service} is not in this AWS account's inventory, so OneUptime AI may not change it. One created since the last listing is listed within 30 minutes. Nothing ran, and the fix still waits. Approve it again once this is put right, or dismiss it."))
    );
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));
    assert_eq!(commands_handed_out(&world).await?, 0);

    world.list_in_account(account, service, json!({})).await?;
    let (status, answer) = server.press("approve", fix, &owner).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(world.fix(fix).await?["status"], json!("Approved"));
    Ok(())
}

#[tokio::test]
async fn a_fix_on_a_runner_is_approved_only_while_the_runner_takes_its_commands() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let runner: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runner" (version, "projectId", name, slug, key, "connectionStatus",
               "lastAlive", "canRunAiCommands")
           VALUES (1, $1, 'web-1', 'web-1', 'a-key', 'disconnected', now(), TRUE)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    let fix: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
               "suggestionType", status, "executionMode", "commandPlan")
           VALUES (1, $1, $2, 'CommandPlan', 'Suggested', 'Suggest', $3) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(json!({ "commands": [{
        "sequence": 1,
        "stepType": "Bash",
        "runnerId": runner,
        "runnerNameSnapshot": "web-1",
        "command": "systemctl restart nginx",
        "policyVerdict": "RequiresApproval"
    }]}))
    .fetch_one(&world.pool)
    .await?;
    let refusals = [
        ("", "Runner \"web-1\" is not connected"),
        (
            r#"UPDATE "Runner" SET "connectionStatus" = 'connected', "canRunAiCommands" = FALSE"#,
            "Runner \"web-1\" no longer runs commands of OneUptime AI",
        ),
        (
            r#"UPDATE "Runner" SET "canRunAiCommands" = TRUE, "deletedAt" = now()"#,
            "Runner \"web-1\" no longer exists in this project",
        ),
    ];
    for (change, why) in refusals {
        if !change.is_empty() {
            sqlx::query(change).execute(&world.pool).await?;
        }
        let (status, answer) = server.press("approve", fix, &member).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        let said = answer["message"].as_str().unwrap_or_default();
        assert!(
            said.contains(&format!("cannot run now: {why}. Nothing ran")),
            "{said}"
        );
    }
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));

    sqlx::query(r#"UPDATE "Runner" SET "deletedAt" = NULL"#)
        .execute(&world.pool)
        .await?;
    let (status, answer) = server.press("approve", fix, &member).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(world.fix(fix).await?["status"], json!("Approved"));
    Ok(())
}

/// The Runner that an older chart put in a cluster runs what was planned for it, while it is
/// there, takes OneUptime AI's commands and has no Kubernetes AI agent in its place (#18365).
#[tokio::test]
async fn a_fix_through_the_runner_in_a_cluster_is_approved_while_that_serves_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let cluster = cluster(&world).await?;
    let agent: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "KubernetesAiAgent""#)
        .fetch_one(&world.pool)
        .await?;
    let runner = runner_instead_of(&world, cluster, agent).await?;
    let restart = json!({
        "sequence": 1,
        "stepType": "Kubectl",
        "runnerId": runner,
        "runnerNameSnapshot": "kubernetes-agent/production",
        "kubernetesClusterId": cluster,
        "kubernetesClusterNameSnapshot": "production",
        "command": "kubectl rollout restart deployment/checkout -n shop",
        "policyVerdict": "RequiresApproval"
    });
    let fix = fix_of(&world, restart).await?;
    let no_longer =
        |why: &str| format!("cluster \"production\" no longer allows AI remediation ({why})");
    let refusals = [
        (
            r#"UPDATE "Runner" SET "connectionStatus" = 'disconnected'"#,
            no_longer("The previous in-cluster Runner is offline"),
        ),
        (
            r#"UPDATE "Runner" SET "connectionStatus" = 'connected', "canRunAiCommands" = FALSE"#,
            no_longer("The Runner does not accept AI commands"),
        ),
        (
            r#"UPDATE "Runner" SET "canRunAiCommands" = TRUE;
               INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId",
                   "connectionStatus", "lastAliveAt")
               SELECT 1, "projectId", "_id", 'connected', now() FROM "KubernetesCluster""#,
            "cluster \"production\" is no longer reached through Runner \"kubernetes-agent/production\", which this plan was composed for".to_string(),
        ),
    ];
    for (change, why) in refusals {
        sqlx::raw_sql(change).execute(&world.pool).await?;
        let (status, answer) = server.press("approve", fix, &member).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        let said = answer["message"].as_str().unwrap_or_default();
        assert!(
            said.contains(&format!("cannot run now: {why}. Nothing ran")),
            "{said}"
        );
    }
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));
    assert_eq!(commands_handed_out(&world).await?, 0);

    // The chart was rolled back: the agent is gone, and the Runner is there again.
    sqlx::query(r#"DELETE FROM "KubernetesAiAgent""#)
        .execute(&world.pool)
        .await?;
    let (status, answer) = server.press("approve", fix, &member).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(world.fix(fix).await?["status"], json!("Approved"));
    Ok(())
}

/// What an installation calls itself.
#[derive(Debug)]
struct Named(&'static str);

#[async_trait]
impl ProductNameSource for Named {
    async fn product_name(&self) -> Option<String> {
        Some(self.0.to_string())
    }
}

/// The message Slack and Microsoft Teams keep about a fix leads to the installation, by its own
/// name and at its own address, once somebody decided - on the fix's card, or in the inbox. An
/// API key, which approves nothing, is told so by that name.
#[tokio::test]
async fn a_decided_fix_is_spoken_of_by_the_installations_own_name_and_address() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let named = || Arc::new(Named("Acme Watch"));
    let server = Server::with(&world, |state| {
        state
            .with_workspace_messaging(world.channels.clone())
            .with_dashboard_url("https://watch.acme.example/dashboard")
            .with_product_name(named())
    });
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let cluster = cluster(&world).await?;
    let leads_to = |fix: Uuid| {
        let key = format!("RemediationFix:{fix}");
        world
            .channels
            .refreshed()
            .into_iter()
            .filter(|(_, message, _)| *message == key)
            .flat_map(|(_, _, blocks)| blocks)
            .filter_map(|block| match block {
                WorkspaceMessageBlocks::Buttons(buttons) => Some(buttons),
                _ => None,
            })
            .flatten()
            .map(|button| (button.title, button.url))
            .collect::<Vec<_>>()
    };
    let to_the_incident = [(
        "View in Acme Watch".to_string(),
        Some(format!(
            "https://watch.acme.example/dashboard/{}/incidents/{}",
            world.project_id, world.incident_id
        )),
    )];
    for what in ["approve", "dismiss"] {
        let fix = kubectl_fix(&world, cluster).await?;
        let (status, answer) = server.press(what, fix, &member).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(leads_to(fix), to_the_incident, "{what}");
    }

    let inbox = AutoRemediationApprovals::new(world.pool.clone(), Arc::clone(&world.services.db))
        .with_workspace_messaging(
            world.channels.clone(),
            Some("https://watch.acme.example/dashboard".to_string()),
        )
        .with_product_name(named());
    let mut props = InteractionProps::default();
    props.user_tenant_access_permission.insert(
        world.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
    );
    let person = ApprovalContext::new(
        &world.project_id.to_string(),
        &member.id.to_string(),
        &props,
        Utc::now(),
    );
    for action in [
        UnifiedApprovalDecisionAction::Approve,
        UnifiedApprovalDecisionAction::Dismiss,
    ] {
        let fix = kubectl_fix(&world, cluster).await?;
        let waiting = inbox
            .find(&person, &fix.to_string())
            .await?
            .ok_or("the fix is not in the inbox")?;
        let decision = UnifiedApprovalDecisionRequest {
            action,
            plan_fingerprint: waiting.plan_fingerprint.clone(),
            reason: None,
            expected_approval_step: None,
            targets: None,
            tool_decisions: None,
            from: None,
        };
        inbox
            .decide(&person, &fix.to_string(), &decision, &waiting)
            .await?;
        assert_eq!(leads_to(fix), to_the_incident, "{action:?}");
    }

    let api_key = Uuid::new_v4();
    server.people.add_project_api_key(
        api_key,
        world.project_id.to_string(),
        Uuid::new_v4().to_string(),
        "A key",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectAdmin")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let fix = kubectl_fix(&world, cluster).await?;
    let (status, _, answer) = server
        .post_with(
            "/api/auto-remediation/approve",
            json!({ "suggestionId": fix }),
            &[
                ("tenantid", world.project_id.to_string()),
                ("apikey", api_key.to_string()),
            ],
        )
        .await?;
    assert_eq!(
        (status, &answer["message"]),
        (
            StatusCode::BAD_REQUEST,
            &json!("A fix is approved by a person signed in to Acme Watch, so nothing was done.")
        )
    );
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));
    Ok(())
}

#[tokio::test]
async fn a_fix_is_not_there_for_who_may_not_read_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let fix = kubectl_fix(&world, cluster(&world).await?).await?;
    let opens_alerts = server
        .member(vec![UserPermission::allow("CreateAlert")])
        .await?;
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let not_there = Uuid::new_v4();
    for what in ["approve", "dismiss"] {
        let (status, unread) = server.press(what, fix, &opens_alerts).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{what}: {unread}");
        let (status, missing) = server.press(what, not_there, &opens_alerts).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{what}: {missing}");
        // Nothing tells a fix they may not read from one that does not exist.
        assert_eq!(
            unread["message"]
                .as_str()
                .map(|said| said.replace(&fix.to_string(), "it")),
            missing["message"]
                .as_str()
                .map(|said| said.replace(&not_there.to_string(), "it")),
            "{what}"
        );
    }
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));

    // A fix of a private incident is its owners'.
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = $1"#)
        .bind(world.incident_id)
        .execute(&world.pool)
        .await?;
    let (status, answer) = server.press("dismiss", fix, &member).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" (version, "projectId", "incidentId", "userId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(member.id)
    .execute(&world.pool)
    .await?;
    let (status, answer) = server.press("dismiss", fix, &member).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(world.fix(fix).await?["status"], json!("Dismissed"));
    Ok(())
}

#[tokio::test]
async fn who_may_start_no_runbook_decides_about_no_fix() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let fix = kubectl_fix(&world, cluster(&world).await?).await?;
    let member = server
        .member(vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("CreateRunbookExecution"),
        ])
        .await?;
    for (what, refusal) in [
        (
            "approve",
            "You do not have permission to start runbook executions in this project.",
        ),
        (
            "dismiss",
            "You do not have permission to dismiss this fix. Dismissing a fix needs the same permission as approving one: starting runbook executions in this project.",
        ),
    ] {
        let (status, answer) = server.press(what, fix, &member).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(answer["message"], json!(refusal));
    }
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));
    Ok(())
}

const RUN_REFUSED: &str = "You do not have permission to start runbook executions in this project.";

/// Two fixes of a payments incident that wait for approval, and somebody who may run what the
/// one of them runs.
struct LabelledFixes {
    /// Runs a runbook labelled payments.
    payments: Uuid,
    /// Runs a runbook labelled search.
    search: Uuid,
    /// What somebody was given who runs the payments runbooks and no others.
    runs_payments: Vec<UserPermission>,
    /// ...and who runs every runbook but the search ones, which a block takes away.
    all_but_search: Vec<UserPermission>,
}

impl LabelledFixes {
    async fn new(world: &World) -> TestResult<Self> {
        let mut fixes = Vec::new();
        for (label, runbook) in [
            ("payments", "Retry the refunds"),
            ("search", "Rebuild the index"),
        ] {
            let label: Uuid = sqlx::query_scalar(
                r##"INSERT INTO "Label" (version, "projectId", name, slug, color)
                    VALUES (1, $1, $2, $2, '#000000') RETURNING "_id""##,
            )
            .bind(world.project_id)
            .bind(label)
            .fetch_one(&world.pool)
            .await?;
            let runbook = world.runbook(runbook).await?;
            sqlx::query(r#"INSERT INTO "RunbookLabel" ("runbookId", "labelId") VALUES ($1, $2)"#)
                .bind(runbook)
                .bind(label)
                .execute(&world.pool)
                .await?;
            let fix: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
                       "suggestionType", status, "executionMode", "runbookId",
                       "runbookNameSnapshot")
                   SELECT 1, "projectId", $2, 'Runbook', 'Suggested', 'Suggest', "_id", name
                   FROM "Runbook" WHERE "_id" = $1 RETURNING "_id""#,
            )
            .bind(runbook)
            .bind(world.incident_id)
            .fetch_one(&world.pool)
            .await?;
            fixes.push((label, fix));
        }
        let [(label, payments), (blocked, search)] = fixes[..] else {
            return Err("two fixes".into());
        };
        // The incident is about payments: whoever reads it reads both fixes.
        sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
            .bind(world.incident_id)
            .bind(label)
            .execute(&world.pool)
            .await?;
        Ok(Self {
            payments,
            search,
            runs_payments: vec![UserPermission {
                label_ids: vec![label.to_string()],
                ..UserPermission::allow("ProjectMember")
            }],
            all_but_search: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block("CreateRunbookExecution").with_labels([blocked.to_string()]),
            ],
        })
    }

    /// The fix of the payments runbook was approved and started it, which the audit log says
    /// `approver` did; the other still waits.
    async fn only_payments_started(&self, world: &World, approver: Uuid) -> TestResult {
        assert_eq!(world.fix(self.payments).await?["status"], json!("Approved"));
        assert_eq!(world.fix(self.search).await?["status"], json!("Suggested"));
        let started: Vec<String> = sqlx::query_scalar(
            r#"SELECT r.name FROM "RunbookExecution" e JOIN "Runbook" r ON r."_id" = e."runbookId""#,
        )
        .fetch_all(&world.pool)
        .await?;
        assert_eq!(started, ["Retry the refunds"]);
        let by_approver = ("User".to_string(), Some(approver.to_string()));
        assert_eq!(world.runs_started_by(), [by_approver]);
        Ok(())
    }
}

/// A fix that runs a runbook is approved only by those whose grant to run runbooks reaches that
/// one: on its card.
#[tokio::test]
async fn a_fix_is_approved_on_its_card_only_by_who_may_run_its_runbook() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let fixes = LabelledFixes::new(&world).await?;
    let member = server.member(fixes.runs_payments.clone()).await?;
    let blocked = server.member(fixes.all_but_search.clone()).await?;
    let (_, answer) = server.press("approve", fixes.search, &blocked).await?;
    assert_eq!(answer["message"], json!(RUN_REFUSED));
    let (status, answer) = server.press("approve", fixes.search, &member).await?;
    assert_eq!(
        (status, &answer["message"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!(RUN_REFUSED))
    );
    let (status, answer) = server.press("approve", fixes.payments, &member).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    fixes.only_payments_started(&world, member.id).await?;

    // A fix they may not approve they may still turn down.
    let (status, answer) = server.press("dismiss", fixes.search, &member).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// The same, in the approval inbox.
#[tokio::test]
async fn a_fix_is_approved_in_the_inbox_only_by_who_may_run_its_runbook() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let fixes = LabelledFixes::new(&world).await?;
    let member = server.member(fixes.runs_payments.clone()).await?;
    let inbox = AutoRemediationApprovals::new(world.pool.clone(), Arc::clone(&world.services.db));
    let person = ApprovalContext::new(
        &world.project_id.to_string(),
        &member.id.to_string(),
        &props_of(&world, &member, fixes.runs_payments.clone()),
        Utc::now(),
    );
    let approve = async |fix: Uuid| -> TestResult<Option<String>> {
        let waiting = inbox
            .find(&person, &fix.to_string())
            .await?
            .ok_or("the fix is not in the inbox")?;
        let decision = UnifiedApprovalDecisionRequest {
            action: UnifiedApprovalDecisionAction::Approve,
            plan_fingerprint: waiting.plan_fingerprint.clone(),
            reason: None,
            expected_approval_step: None,
            targets: None,
            tool_decisions: None,
            from: None,
        };
        let decided = inbox
            .decide(&person, &fix.to_string(), &decision, &waiting)
            .await;
        Ok(decided.err().map(|refusal| refusal.to_string()))
    };
    assert_eq!(approve(fixes.search).await?.as_deref(), Some(RUN_REFUSED));
    assert_eq!(approve(fixes.payments).await?, None);
    fixes.only_payments_started(&world, member.id).await
}

/// `member` as the approval inbox and the chats know them: with `permissions` in the project.
pub(crate) fn props_of(
    world: &World,
    member: &Member,
    permissions: Vec<UserPermission>,
) -> InteractionProps {
    let project = world.project_id.to_string();
    let mut props = InteractionProps::for_user(member.id.to_string(), Some(project.clone()));
    props.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The same, from a message in `chat`: the dialog that approves a fix opens only for who may
/// approve it, and what it sends is asked again.
async fn is_approved_in_chat_only_by_who_may_run_its_runbook(chat: WorkspaceType) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let fixes = LabelledFixes::new(&world).await?;
    let presses = AiRemediationApprovalPresses::new(
        world.pool.clone(),
        Arc::clone(&world.services.db),
        world.channels.clone(),
        None,
        None,
    );
    let in_chat = async |permissions: Vec<UserPermission>| -> TestResult<ChatMember> {
        let member = server.member(permissions.clone()).await?;
        Ok(ChatMember {
            project_id: world.project_id,
            user_id: member.id,
            props: props_of(&world, &member, permissions),
        })
    };
    let member = in_chat(fixes.runs_payments.clone()).await?;
    let blocked = in_chat(fixes.all_but_search.clone()).await?;
    let owner = in_chat(vec![UserPermission::allow("ProjectOwner")]).await?;
    let press = async |member: &ChatMember, action_id: &str, value: &str| {
        presses
            .press(RemediationPress {
                member,
                action_id,
                value,
                workspace_type: chat,
            })
            .await
    };
    // What the dialog of `fix` sends, as somebody who may approve every fix gets it.
    let sent_by_the_dialog = async |fix: Uuid| -> TestResult<String> {
        let button = encode_action_value(fix, "0000000000000000", None);
        match press(&owner, VIEW_APPROVE_REMEDIATION, &button).await {
            RemediationPressOutcome::Dialog(dialog) => Ok(dialog.value),
            other => Err(format!("no dialog: {other:?}").into()),
        }
    };

    let of_search = sent_by_the_dialog(fixes.search).await?;
    for who in [&member, &blocked] {
        for action in [VIEW_APPROVE_REMEDIATION, SUBMIT_APPROVE_REMEDIATION] {
            match press(who, action, &of_search).await {
                RemediationPressOutcome::Answer { text, .. } => assert_eq!(text, RUN_REFUSED),
                other => return Err(format!("{action}: {other:?}").into()),
            }
        }
    }
    let of_payments = sent_by_the_dialog(fixes.payments).await?;
    let dialog = press(&member, VIEW_APPROVE_REMEDIATION, &of_payments).await;
    assert!(
        matches!(dialog, RemediationPressOutcome::Dialog(_)),
        "{dialog:?}"
    );
    press(&member, SUBMIT_APPROVE_REMEDIATION, &of_payments).await;
    fixes.only_payments_started(&world, member.user_id).await
}

#[tokio::test]
async fn a_fix_is_approved_in_slack_only_by_who_may_run_its_runbook() -> TestResult {
    is_approved_in_chat_only_by_who_may_run_its_runbook(WorkspaceType::Slack).await
}

#[tokio::test]
async fn a_fix_is_approved_in_microsoft_teams_only_by_who_may_run_its_runbook() -> TestResult {
    is_approved_in_chat_only_by_who_may_run_its_runbook(WorkspaceType::MicrosoftTeams).await
}

#[tokio::test]
async fn an_approved_runbook_that_does_not_start_leaves_its_fix_waiting() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let runbook = world.runbook("Restart checkout").await?;
    world
        .runbook_rule("Incident", "Checkout is down", runbook, false)
        .await?;
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "executionMode" = 'Suggest'"#)
        .execute(&world.pool)
        .await?;
    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let fix = *made.suggestion_ids.first().ok_or("a fix")?;
    let turn = |is_on: bool| {
        sqlx::query(r#"UPDATE "Runbook" SET "isEnabled" = $1"#)
            .bind(is_on)
            .execute(&world.pool)
    };
    let feeds = world.feeds();
    let approve = || {
        approve_and_execute_suggestion_pg(
            &world.pool,
            &feeds,
            world.project_id,
            fix,
            Approver::NotSignedIn(None),
            None,
            None,
            "Dashboard",
        )
    };

    // Turned off after the fix was proposed.
    turn(false).await?;
    let refused = approve().await.err().ok_or("it does not start")?;
    assert_eq!(
        refused,
        (
            StatusCode::BAD_REQUEST,
            "The proposed runbook could not be started, so nothing was approved. The runbook is turned off.".to_string()
        )
    );
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));
    let runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(runs, 0);

    turn(true).await?;
    approve()
        .await
        .map_err(|(status, why)| format!("{status}: {why}"))?;
    assert_eq!(world.fix(fix).await?["status"], json!("Approved"));
    Ok(())
}

#[tokio::test]
async fn a_rule_says_that_its_runbook_could_not_be_started() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let runbook = world.runbook("Restart checkout").await?;
    world
        .runbook_rule("Incident", "Checkout is down", runbook, false)
        .await?;
    sqlx::query(r#"UPDATE "Runbook" SET steps = '[]'"#)
        .execute(&world.pool)
        .await?;

    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert!(made.suggestion_ids.is_empty(), "{made:?}");
    let said = world.incident_feed().await?;
    assert_eq!(
        said.iter().map(|entry| entry.markdown.as_str()).collect::<Vec<&str>>(),
        ["⚡ **AI rule \"Checkout is down\" matched, but runbook \"Restart checkout\" could not be started** (it may be disabled or have no steps)."]
    );
    let decision: Value = sqlx::query_scalar(
        r#"SELECT entries FROM "AutoRemediationDecision" WHERE "incidentId" = $1"#,
    )
    .bind(world.incident_id)
    .fetch_one(&world.pool)
    .await?;
    // Under the names the Dashboard reads: it leaves out what it does not know. A rule that runs
    // its runbooks every time lets no OneUptime AI fix the incident, which it says first.
    assert_eq!(decision[0]["reason"], json!("NoAiFixRuleMatched"));
    assert_eq!(decision[1]["lane"], json!("Rule"));
    assert_eq!(decision[1]["reason"], json!("RuleRunbookNotStarted"));
    Ok(())
}

/// How many AI runs the project has.
async fn runs(world: &World) -> TestResult<i64> {
    Ok(
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1"#)
            .bind(world.project_id)
            .fetch_one(&world.pool)
            .await?,
    )
}

/// An open AI insight of the project.
async fn insight(world: &World) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AIInsight" (version, "projectId", "insightType", status, severity,
               fingerprint, title, "detailMarkdown", "firstSeenAt", "lastSeenAt")
           VALUES (1, $1, 'NewException', 'Detected', 'Medium', 'new-exception:x', 'x', 'x',
                   NOW(), NOW())
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?)
}

/// Each AI route reads its record with the person's own permissions, as Node's routes do: a
/// permission the AI routes once took for every one of them opens none whose record it does
/// not read or change.
#[tokio::test]
async fn the_ai_routes_read_their_records_with_the_persons_own_permissions() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let fix = kubectl_fix(&world, cluster(&world).await?).await?;
    let reads_runbooks = server
        .member(vec![UserPermission::allow("ReadRunbook")])
        .await?;
    let opens_alerts = server
        .member(vec![UserPermission::allow("CreateAlert")])
        .await?;
    let reads_incidents = server
        .member(vec![UserPermission::allow("ReadProjectIncident")])
        .await?;
    let edits_incidents = server
        .member(vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("EditProjectIncident"),
        ])
        .await?;
    let makes_no_runbooks = server
        .member(vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("CreateRunbook"),
        ])
        .await?;
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let fix_not_found =
        json!("Auto-remediation suggestion not found (or you do not have access to it).");
    let incident_not_found = json!("Incident not found (or you do not have access to it).");
    let on_fix = json!({ "suggestionId": fix });

    // A fix's round: read by who reads the fix.
    let round = "/api/auto-remediation/round";
    let (status, _, answer) = server.post(round, on_fix.clone(), &reads_runbooks).await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (StatusCode::BAD_REQUEST, fix_not_found.clone())
    );
    let (status, _, answer) = server.post(round, on_fix.clone(), &member).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // Its step's lasting code change, which Code answers as Node's error handler does: read by
    // who reads the fix, and none for a restart that nothing declares.
    let owner = "/api/auto-remediation/declared-code-owner";
    let on_step = json!({ "suggestionId": fix, "sequence": 1 });
    let (status, _, answer) = server.post(owner, on_step.clone(), &reads_runbooks).await?;
    assert_eq!(
        (status, answer["error"].clone()),
        (StatusCode::BAD_REQUEST, fix_not_found.clone())
    );
    let (status, _, answer) = server.post(owner, on_step, &member).await?;
    assert_eq!(
        (status, answer["error"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!(DECLARED_CODE_NOT_DECLARED_MESSAGE)
        )
    );

    // A dry run: the bar of an approval, beginning with reading the fix.
    let (status, _, answer) = server
        .post(
            "/api/auto-remediation/dry-run",
            on_fix.clone(),
            &opens_alerts,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    // Past that bar, a kubectl fix has no cloud change to dry-run (`fix_card` sends one).
    let (status, _, answer) = server
        .post("/api/auto-remediation/dry-run", on_fix.clone(), &member)
        .await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("This fix changes no cloud account, so there is nothing to dry-run.")
        )
    );

    // Save as runbook: who reads the fix, of a fix that worked (`fix_card` saves one, and
    // refuses who may not make runbooks).
    let (status, _, answer) = server
        .post(
            "/api/auto-remediation/save-as-runbook",
            on_fix.clone(),
            &makes_no_runbooks,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let runbooks: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Runbook""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(runbooks, 0);

    // Trying a fix's round again: needs a failed round (with an Error AIRun and status
    // NoneApplicable/Planning), and checks who reads the fix and may change its incident.
    let failed_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", version, "projectId", "runType", status,
               "attemptCount", "handedBackCount", "codeFixRecommendation", "triggeredByIncidentId"
           )
           VALUES ($1, 1, $2, 'RemediationExecution', 'Error', 1, 0, 'NotRecommended', $3)"#,
    )
    .bind(failed_run_id)
    .bind(world.project_id)
    .bind(world.incident_id)
    .execute(&world.pool)
    .await?;
    let failed_fix: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               version, "projectId", "incidentId", "suggestionType", status, "executionMode", "aiRunId"
           )
           VALUES (1, $1, $2, 'CommandPlan', 'NoneApplicable', 'Suggest', $3)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(failed_run_id)
    .fetch_one(&world.pool)
    .await?;
    let on_failed_fix = json!({ "suggestionId": failed_fix });

    let before = runs(&world).await?;
    let (status, _, answer) = server
        .post(
            "/api/auto-remediation/round-try-again",
            on_failed_fix.clone(),
            &edits_incidents,
        )
        .await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (StatusCode::BAD_REQUEST, fix_not_found.clone())
    );
    assert_eq!(runs(&world).await?, before);
    let (status, _, answer) = server
        .post(
            "/api/auto-remediation/round-try-again",
            on_failed_fix,
            &member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(runs(&world).await?, before + 1);

    // Try again on an incident: who reads it and may change it.
    let on_incident = json!({ "incidentId": world.incident_id });
    let (status, _, answer) = server
        .post(
            "/api/auto-remediation/try-again",
            on_incident.clone(),
            &opens_alerts,
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    let (status, _, answer) = server
        .post(
            "/api/auto-remediation/try-again",
            on_incident.clone(),
            &reads_incidents,
        )
        .await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!("You do not have permission to change this incident, so you cannot ask OneUptime AI to try fixing it again.")
        )
    );

    // Page now: who reads the incident and may page on-call policies.
    let (status, _, answer) = server
        .post(
            "/api/ai-first-responder/page-now",
            on_incident.clone(),
            &opens_alerts,
        )
        .await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (StatusCode::BAD_REQUEST, incident_not_found)
    );
    let (status, _, answer) = server
        .post(
            "/api/ai-first-responder/page-now",
            on_incident.clone(),
            &reads_incidents,
        )
        .await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!("You need permission to page on-call policies to page now.")
        )
    );
    let (status, _, answer) = server
        .post("/api/ai-first-responder/page-now", on_incident, &member)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // An AI insight: acted on by who reads it.
    let insight = insight(&world).await?;
    let verdict = json!({ "insightId": insight, "verdict": "Confirmed" });
    let (status, _, answer) = server
        .post("/api/ai-insight/verdict", verdict.clone(), &opens_alerts)
        .await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("AI insight not found (or you do not have access to it).")
        )
    );
    let (status, _, answer) = server
        .post(
            "/api/ai-insight/triage-run",
            json!({ "insightId": insight }),
            &reads_runbooks,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let (status, _, answer) = server
        .post("/api/ai-insight/verdict", verdict, &member)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// `AutoRemediationRoundRateLimit`: each person may read fixes' rounds 1,800 times and press
/// Try again 30 times in a quarter of an hour, counted where every server counts them (Code's
/// Try again in the same count); past that, 429 with `Retry-After`, in Node's words.
#[tokio::test]
async fn a_persons_reads_of_a_round_and_presses_of_try_again_are_counted() -> TestResult {
    use ou_cache::AtomicCacheBackend as _;

    let world = ou_testkit::or_skip!(World::new().await?);
    let counters = Arc::new(ou_cache::LocalCacheBackend::new(64));
    let server = Server::with(&world, |state| {
        state.with_remediation_round_counters(counters.clone())
    });
    let fix = kubectl_fix(&world, cluster(&world).await?).await?;
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let colleague = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let window = Utc::now().timestamp_millis() / (15 * 60 * 1000);
    let ttl = std::time::Duration::from_secs(30 * 60);
    let on_fix = json!({ "suggestionId": fix });

    // The member read rounds 1,800 times this window: the next read is refused.
    let reads = format!("autoremediationround:rl:read:u:{}:{window}", member.id);
    for _ in 0..1800 {
        counters.increment_with_expiry(&reads, ttl).await?;
    }
    let (status, retry_after, answer) = server
        .post("/api/auto-remediation/round", on_fix.clone(), &member)
        .await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!("You have read AI fixes too often in the last few minutes. Wait a few minutes, then try again.")
        )
    );
    assert!(retry_after.is_some_and(|seconds| (1..=15 * 60).contains(&seconds)));
    let (status, _, answer) = server
        .post("/api/auto-remediation/round", on_fix.clone(), &colleague)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // Thirty presses of Try again - Code's among them - and the next is refused before
    // anything is read or started.
    let presses = format!("autoremediationround:rl:try-again:u:{}:{window}", member.id);
    for _ in 0..30 {
        counters.increment_with_expiry(&presses, ttl).await?;
    }
    let before = runs(&world).await?;
    for (path, body) in [
        ("/api/auto-remediation/round-try-again", on_fix.clone()),
        (
            "/api/auto-remediation/try-again",
            json!({ "incidentId": world.incident_id }),
        ),
    ] {
        let (status, retry_after, answer) = server.post(path, body, &member).await?;
        assert_eq!(
            (status, answer["message"].clone()),
            (
                StatusCode::TOO_MANY_REQUESTS,
                json!("You have asked OneUptime AI to try again too many times in the last few minutes. Wait a few minutes, then try again.")
            ),
            "{path}"
        );
        assert!(retry_after.is_some());
    }
    assert_eq!(runs(&world).await?, before);
    Ok(())
}

/// A fix of one change through an MCP server that waits for its approval, and that server.
async fn fix_through_mcp(world: &World) -> TestResult<(Uuid, Uuid)> {
    let server: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ExternalMcpServer" (version, "projectId", name, url, "isEnabled")
           VALUES (1, $1, 'kagent', 'https://mcp.example.com/mcp', TRUE) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    let plan = json!({"calls": [
        {"sequence": 1, "serverId": server.to_string(), "serverNameSnapshot": "kagent",
         "toolName": "restart_deployment", "arguments": {"name": "web"}, "status": "Proposed"},
    ]});
    let fix: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId", status,
               "executionMode", "suggestionType", "ruleNameSnapshot", "mcpToolCallPlan")
           VALUES (1, $1, $2, 'Suggested', 'Suggest', 'McpToolCalls', 'Fix checkout', $3)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(&plan)
    .fetch_one(&world.pool)
    .await?;
    Ok((fix, server))
}

/// How many jobs that make `fix` are on the workers' queue.
async fn jobs_that_make(world: &World, fix: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs" WHERE queue = 'Worker'
            AND payload->>'jobName' = 'AutoRemediation:RunApprovedPlan'
            AND payload->'data'->>'suggestionId' = $1"#,
    )
    .bind(fix.to_string())
    .fetch_one(&world.pool)
    .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approving_a_fix_through_mcp_servers_queues_its_changes_while_its_servers_are_on(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (fix, server) = fix_through_mcp(&world).await?;
    let feeds = world.feeds();
    let approve = || {
        approve_and_execute_suggestion_pg(
            &world.pool,
            &feeds,
            world.project_id,
            fix,
            Approver::NotSignedIn(None),
            None,
            None,
            "Dashboard",
        )
    };

    // A server it uses was turned off since it was proposed: nothing is approved.
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(server)
        .execute(&world.pool)
        .await?;
    let refused = approve().await.err().ok_or("it is refused")?;
    assert_eq!(
        refused,
        (
            StatusCode::BAD_REQUEST,
            "The MCP server \"kagent\" this fix uses was turned off or removed, so the fix cannot be made. Turn the server on again under Project Settings → AI → External MCP Servers, or dismiss the suggestion.".to_string()
        )
    );
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));

    // On again: approved, watched from now, and its changes are on the workers' queue.
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "isEnabled" = TRUE WHERE "_id" = $1"#)
        .bind(server)
        .execute(&world.pool)
        .await?;
    let approved = approve().await.map_err(|(_, why)| why)?;
    assert_eq!(approved.status, "Approved");
    let fix_row = world.fix(fix).await?;
    assert_eq!(fix_row["status"], json!("Approved"));
    assert_eq!(fix_row["verificationStatus"], json!("Pending"));
    assert_eq!(jobs_that_make(&world, fix).await?, 1);
    assert!(world.incident_feed().await?.iter().any(|entry| entry.markdown
        == "⚡ Approved the **fix through MCP servers** (1 change). The changes are being made; verification will watch the monitors for recovery."));
    Ok(())
}

/// A fix whose job cannot be queued still waits for its approval, and can be approved again
/// (#18868).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_is_approved_only_together_with_the_job_that_makes_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (fix, _) = fix_through_mcp(&world).await?;
    let feeds = world.feeds();
    let approve = || {
        approve_and_execute_suggestion_pg(
            &world.pool,
            &feeds,
            world.project_id,
            fix,
            Approver::NotSignedIn(None),
            None,
            None,
            "Dashboard",
        )
    };
    for statement in [
        "CREATE FUNCTION refuse_job() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'the queue is full'; END; $$",
        "CREATE TRIGGER refuse_job BEFORE INSERT ON ou_jobs \
         FOR EACH ROW EXECUTE FUNCTION refuse_job()",
    ] {
        sqlx::query(statement).execute(&world.pool).await?;
    }

    let (status, why) = approve().await.err().ok_or("the approval has to fail")?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(why.contains("nothing was approved"), "{why}");
    let waiting = world.fix(fix).await?;
    assert_eq!(waiting["status"], json!("Suggested"));
    assert_eq!(waiting["approvedAt"], json!(null));
    assert_eq!(waiting["verificationStatus"], json!(null));
    assert_eq!(jobs_that_make(&world, fix).await?, 0);
    let said = world.incident_feed().await?;
    assert!(
        !said.iter().any(|entry| entry.markdown.contains("Approved")),
        "{said:?}"
    );

    sqlx::query("DROP TRIGGER refuse_job ON ou_jobs")
        .execute(&world.pool)
        .await?;
    let approved = approve().await.map_err(|(_, why)| why)?;
    assert_eq!(approved.status, "Approved");
    assert_eq!(world.fix(fix).await?["status"], json!("Approved"));
    assert_eq!(jobs_that_make(&world, fix).await?, 1);
    Ok(())
}

/// Regression test for #16083 (`AI-P0-4`):
/// - `/api/auto-remediation/round-try-again` refuses rounds with applied commands (nested
///   `execution.runnerJobId`), sent MCP changes (`Running`/`Succeeded`/`Failed`), started
///   runbooks (`runbookExecutionId`), finished/working/no-round suggestions, or resolved subjects,
///   preserving stored plans untouched.
/// - `/api/auto-remediation/round` populates real `checks`, `otherCheckCount`, structured
///   `explanation` from `explain_no_fix`, `appliedSteps`, and sanitized lifecycle `events`
///   without leaking raw tool arguments.
#[tokio::test]
async fn pg_round_try_again_blocks_applied_steps_and_round_reads_checks_and_explanation(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let cluster_id = cluster(&world).await?;
    let agent_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "KubernetesAiAgent" WHERE "kubernetesClusterId" = $1"#,
    )
    .bind(cluster_id)
    .fetch_one(&world.pool)
    .await?;
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;

    let insert_run = |status: &'static str| {
        let pool = world.pool.clone();
        let pid = world.project_id;
        let inc = world.incident_id;
        async move {
            let rid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "AIRun" (
                       "_id", version, "projectId", "runType", status,
                       "attemptCount", "handedBackCount", "codeFixRecommendation",
                       "triggeredByIncidentId", "errorMessage"
                   )
                   VALUES ($1, 1, $2, 'RemediationExecution', $3, 1, 0, 'NotRecommended', $4, 'timed out')"#,
            )
            .bind(rid)
            .bind(pid)
            .bind(status)
            .bind(inc)
            .execute(&pool)
            .await?;
            Ok::<Uuid, Box<dyn std::error::Error>>(rid)
        }
    };

    let partly_applied_msg = json!(
        "OneUptime AI made a change for this fix before it stopped, so it does not start the fix again: that could make the same change twice. Check what it changed, then finish the fix yourself."
    );

    // 1. CommandPlan with nested `execution: { status: "Succeeded", runnerJobId: "..." }`
    let run_cmd = insert_run("Error").await?;
    let cmd_plan = json!({
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "runnerId": agent_id,
            "runnerNameSnapshot": "Kubernetes AI agent",
            "kubernetesClusterId": cluster_id,
            "kubernetesClusterNameSnapshot": "production",
            "command": "kubectl rollout restart deployment/checkout -n shop",
            "policyVerdict": "AutoApproved",
            "execution": {
                "status": "Succeeded",
                "runnerJobId": Uuid::new_v4().to_string()
            }
        }]
    });
    let cmd_fix: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               version, "projectId", "incidentId", "suggestionType", status,
               "executionMode", "aiRunId", "commandPlan"
           )
           VALUES (1, $1, $2, 'CommandPlan', 'Planning', 'FullAuto', $3, $4)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(run_cmd)
    .bind(&cmd_plan)
    .fetch_one(&world.pool)
    .await?;

    let (st, _, round_body) = server
        .post(
            "/api/auto-remediation/round",
            json!({ "suggestionId": cmd_fix }),
            &member,
        )
        .await?;
    assert_eq!(st, StatusCode::OK, "{round_body}");
    assert_eq!(
        round_body["appliedSteps"],
        json!({ "commandCount": 1, "changeCount": 0, "isRunbookStarted": false }),
        "{round_body}"
    );
    assert_eq!(round_body["mayTryAgain"], json!(false), "{round_body}");

    let before_runs = runs(&world).await?;
    let (st, _, retry_body) = server
        .post(
            "/api/auto-remediation/round-try-again",
            json!({ "suggestionId": cmd_fix }),
            &member,
        )
        .await?;
    assert_eq!(
        (st, retry_body["message"].clone()),
        (StatusCode::BAD_REQUEST, partly_applied_msg.clone()),
        "{retry_body}"
    );
    assert_eq!(runs(&world).await?, before_runs);
    let preserved_plan: Option<Value> = sqlx::query_scalar(
        r#"SELECT "commandPlan" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(cmd_fix)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(preserved_plan, Some(cmd_plan));

    // 2. McpToolCalls plan with a sent call (`Running`) -> changeCount == 1, retry refused.
    let run_mcp = insert_run("Error").await?;
    let mcp_plan = json!({
        "calls": [
            {
                "sequence": 1,
                "serverId": Uuid::new_v4().to_string(),
                "serverNameSnapshot": "AWS",
                "toolName": "reboot_instance",
                "arguments": { "instanceId": "i-123" },
                "status": "Running"
            },
            {
                "sequence": 2,
                "serverId": Uuid::new_v4().to_string(),
                "serverNameSnapshot": "AWS",
                "toolName": "scale_asg",
                "arguments": { "min": 3 },
                "status": "Proposed"
            }
        ]
    });
    let mcp_fix: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               version, "projectId", "incidentId", "suggestionType", status,
               "executionMode", "aiRunId", "mcpToolCallPlan"
           )
           VALUES (1, $1, $2, 'McpToolCalls', 'NoneApplicable', 'FullAuto', $3, $4)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(run_mcp)
    .bind(&mcp_plan)
    .fetch_one(&world.pool)
    .await?;

    let (st, _, round_body) = server
        .post(
            "/api/auto-remediation/round",
            json!({ "suggestionId": mcp_fix }),
            &member,
        )
        .await?;
    assert_eq!(st, StatusCode::OK, "{round_body}");
    assert_eq!(
        round_body["appliedSteps"],
        json!({ "commandCount": 0, "changeCount": 1, "isRunbookStarted": false }),
        "{round_body}"
    );
    assert_eq!(round_body["mayTryAgain"], json!(false));

    let (st, _, retry_body) = server
        .post(
            "/api/auto-remediation/round-try-again",
            json!({ "suggestionId": mcp_fix }),
            &member,
        )
        .await?;
    assert_eq!(
        (st, retry_body["message"].clone()),
        (StatusCode::BAD_REQUEST, partly_applied_msg.clone()),
        "{retry_body}"
    );
    let preserved_mcp: Option<Value> = sqlx::query_scalar(
        r#"SELECT "mcpToolCallPlan" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(mcp_fix)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(preserved_mcp, Some(mcp_plan));

    // 3. Suggestion with `runbookExecutionId` set -> isRunbookStarted == true, retry refused.
    let run_rb = insert_run("Stale").await?;
    let runbook_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled")
           VALUES (1, $1, 'Restart API', $2, TRUE) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(format!("rb-{}", Uuid::new_v4().simple()))
    .fetch_one(&world.pool)
    .await?;
    let runbook_exec_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RunbookExecution" (
               version, "projectId", "runbookId", "runbookNameSnapshot",
               status, "triggerType", "requeueCount"
           )
           VALUES (1, $1, $2, 'Restart API', 'Running', 'AutoRemediation', 0)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(runbook_id)
    .fetch_one(&world.pool)
    .await?;
    let rb_fix: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               version, "projectId", "incidentId", "suggestionType", status,
               "executionMode", "aiRunId", "runbookId", "runbookExecutionId"
           )
           VALUES (1, $1, $2, 'Runbook', 'Planning', 'FullAuto', $3, $4, $5)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(run_rb)
    .bind(runbook_id)
    .bind(runbook_exec_id)
    .fetch_one(&world.pool)
    .await?;

    let (st, _, round_body) = server
        .post(
            "/api/auto-remediation/round",
            json!({ "suggestionId": rb_fix }),
            &member,
        )
        .await?;
    assert_eq!(st, StatusCode::OK, "{round_body}");
    assert_eq!(
        round_body["appliedSteps"],
        json!({ "commandCount": 0, "changeCount": 0, "isRunbookStarted": true }),
        "{round_body}"
    );
    assert_eq!(round_body["mayTryAgain"], json!(false));

    let (st, _, retry_body) = server
        .post(
            "/api/auto-remediation/round-try-again",
            json!({ "suggestionId": rb_fix }),
            &member,
        )
        .await?;
    assert_eq!(
        (st, retry_body["message"].clone()),
        (StatusCode::BAD_REQUEST, partly_applied_msg),
        "{retry_body}"
    );

    // 4. Clean failed round with 0 applied steps and real AIRunEvents:
    //    /round populates checks, otherCheckCount, structured explanation, sanitized events;
    //    /round-try-again succeeds atomically and creates a new Queued AIRun.
    let run_clean = insert_run("Error").await?;
    let clean_fix: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               version, "projectId", "incidentId", "suggestionType", status,
               "executionMode", "aiRunId", "rationaleMarkdown"
           )
           VALUES (1, $1, $2, 'CommandPlan', 'NoneApplicable', 'Suggest', $3, 'raw fallback markdown')
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(run_clean)
    .fetch_one(&world.pool)
    .await?;

    type TestRunEvent<'a> = (i32, &'a str, Option<&'a str>, Option<Value>, Option<Value>);
    let events_to_insert: Vec<TestRunEvent<'_>> = vec![
        (
            1,
            "RunStarted",
            None,
            Some(json!({"secretPrompt": "must-not-leak"})),
            None,
        ),
        (
            2,
            "ToolCallStarted",
            Some("run_kubectl"),
            Some(
                json!({"command": "kubectl get pods -n shop", "rationale": "Check crashing pods"}),
            ),
            None,
        ),
        (
            3,
            "ToolCallCompleted",
            Some("run_kubectl"),
            None,
            Some(json!({"rowCount": 1})),
        ),
        (
            4,
            "ToolCallStarted",
            Some("call_mcp_tool"),
            Some(
                json!({"server": "Datadog", "tool": "get_monitors", "rationale": "Check monitors", "arguments": {"apiKey": "leaked-arg"}}),
            ),
            None,
        ),
        (
            5,
            "ToolCallCompleted",
            Some("call_mcp_tool"),
            None,
            Some(json!({"rowCount": 1, "citationLabel": "Datadog · get_monitors"})),
        ),
        (
            6,
            "ToolCallCompleted",
            Some("search_logs"),
            Some(json!({"query": "OOMKilled"})),
            Some(json!({"rowCount": 12})),
        ),
        (
            7,
            "ToolCallCompleted",
            Some("explain_no_fix"),
            Some(json!({
                "reason": "Memory limit is pinned by Helm values; pod restart alone loops.",
                "ruledOutFixes": [{
                    "fix": "Restart checkout deployment",
                    "commands": ["kubectl rollout restart deployment/checkout -n shop"],
                    "whyNot": "Pods immediately OOMKill again under current traffic."
                }]
            })),
            Some(json!({"rowCount": 1})),
        ),
        (
            8,
            "RunFailed",
            Some("internal_tool"),
            Some(json!({"secret": "do-not-expose"})),
            Some(json!({
                "attemptEnd": {"outcome": "TimedOut"},
                "errorMessage": "Model timed out",
                "debugTrace": "strip-this"
            })),
        ),
    ];
    for (seq, event_type, tool_name, tool_args, result_summary) in events_to_insert {
        sqlx::query(
            r#"INSERT INTO "AIRunEvent" (
                   version, "projectId", "aiRunId", sequence, "eventType",
                   "toolName", "toolArguments", "resultSummary"
               )
               VALUES (1, $1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(world.project_id)
        .bind(run_clean)
        .bind(seq)
        .bind(event_type)
        .bind(tool_name)
        .bind(tool_args)
        .bind(result_summary)
        .execute(&world.pool)
        .await?;
    }

    let (st, _, round_body) = server
        .post(
            "/api/auto-remediation/round",
            json!({ "suggestionId": clean_fix }),
            &member,
        )
        .await?;
    assert_eq!(st, StatusCode::OK, "{round_body}");
    assert_eq!(
        round_body["appliedSteps"],
        json!({ "commandCount": 0, "changeCount": 0, "isRunbookStarted": false })
    );
    assert_eq!(round_body["mayTryAgain"], json!(true), "{round_body}");
    assert_eq!(round_body["otherCheckCount"], json!(1), "{round_body}");
    assert_eq!(
        round_body["checks"].as_array().map(Vec::len),
        Some(2),
        "{round_body}"
    );
    assert_eq!(
        round_body["checks"][0]["command"],
        json!("kubectl get pods -n shop")
    );
    assert_eq!(round_body["checks"][0]["status"], json!("ran"));
    assert_eq!(
        round_body["checks"][1]["mcpTool"],
        json!({ "server": "Datadog", "tool": "get_monitors" })
    );
    assert_eq!(round_body["checks"][1]["status"], json!("ran"));
    assert_eq!(
        round_body["explanation"],
        json!({
            "reason": "Memory limit is pinned by Helm values; pod restart alone loops.",
            "ruledOutFixes": [{
                "fix": "Restart checkout deployment",
                "commands": ["kubectl rollout restart deployment/checkout -n shop"],
                "whyNot": "Pods immediately OOMKill again under current traffic."
            }]
        })
    );
    // Lifecycle events only, with zero raw toolArguments or non-allowlisted fields leaked.
    let serialized_round = serde_json::to_string(&round_body)?;
    for secret in [
        "must-not-leak",
        "leaked-arg",
        "do-not-expose",
        "strip-this",
        "llmProviderId",
    ] {
        assert!(
            !serialized_round.contains(secret),
            "round payload leaked '{secret}': {serialized_round}"
        );
    }
    assert_eq!(round_body["events"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        round_body["events"][1]["resultSummary"],
        json!({
            "attemptEnd": { "outcome": "TimedOut" },
            "errorMessage": "Model timed out"
        })
    );

    // Clean failed round retries cleanly and atomically updates status -> Planning + new aiRunId.
    let before_clean_retry = runs(&world).await?;
    let (st, _, retry_body) = server
        .post(
            "/api/auto-remediation/round-try-again",
            json!({ "suggestionId": clean_fix }),
            &member,
        )
        .await?;
    assert_eq!(st, StatusCode::OK, "{retry_body}");
    let new_run_id = retry_body["runId"]
        .as_str()
        .ok_or("missing runId in round-try-again response")?;
    assert_ne!(new_run_id, run_clean.to_string());
    assert_eq!(runs(&world).await?, before_clean_retry + 1);
    let updated_fix = world.fix(clean_fix).await?;
    assert_eq!(updated_fix["status"], json!("Planning"));
    assert_eq!(updated_fix["aiRunId"], json!(new_run_id));

    // Pressing Try again immediately while the new run is Queued MUST be refused (`StillWorking`).
    let (st, _, second_retry) = server
        .post(
            "/api/auto-remediation/round-try-again",
            json!({ "suggestionId": clean_fix }),
            &member,
        )
        .await?;
    assert_eq!(
        (st, second_retry["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("OneUptime AI is still working on this fix.")
        )
    );

    Ok(())
}
