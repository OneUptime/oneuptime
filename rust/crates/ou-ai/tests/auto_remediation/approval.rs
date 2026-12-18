//! A fix is approved, or dismissed, only by who may do so, asked through the routes the Dashboard
//! calls; and a runbook that does not start leaves its fix waiting.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::auto_remediation::approval::Approver;
use ou_ai::{
    approve_and_execute_suggestion_pg, build_app_pipelines_router, evaluate_rules_for_incident,
    AiState, LLMProviderConfig, LlmType, PgAiPipelinesStore,
};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use crate::support::{TestResult, World};

/// The AI routes as the server serves them, over the world's database, and who signs in.
struct Server<'a> {
    world: &'a World,
    people: Arc<InMemoryAuthResolver>,
    app: Router,
}

/// Somebody signed in.
struct Member {
    id: Uuid,
    token: String,
}

impl<'a> Server<'a> {
    fn new(world: &'a World) -> Self {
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
        state.register_project(world.project_id.to_string(), 10_000);
        Self {
            world,
            people,
            app: build_app_pipelines_router(Arc::new(state)),
        }
    }

    /// A member of the project who was given `permissions`.
    async fn member(&self, permissions: Vec<UserPermission>) -> TestResult<Member> {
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
async fn cluster(world: &World) -> TestResult<Uuid> {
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
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
               "suggestionType", status, "executionMode", "commandPlan")
           VALUES (1, $1, $2, 'CommandPlan', 'Suggested', 'Suggest', $3) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(json!({ "commands": [{
        "sequence": 1,
        "stepType": "Kubectl",
        "runnerId": agent,
        "runnerNameSnapshot": "Kubernetes AI agent",
        "kubernetesClusterId": cluster,
        "kubernetesClusterNameSnapshot": "production",
        "command": "kubectl rollout restart deployment/checkout -n shop",
        "policyVerdict": "RequiresApproval"
    }]}))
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
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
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
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        assert_eq!(answer["message"], json!(refusal));
    }
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));
    Ok(())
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
    let approve = || {
        approve_and_execute_suggestion_pg(
            &world.pool,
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
    // Under the names the Dashboard reads: it leaves out what it does not know.
    assert_eq!(decision[0]["lane"], json!("Rule"));
    assert_eq!(decision[0]["reason"], json!("RuleRunbookNotStarted"));
    Ok(())
}
