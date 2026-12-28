//! What two buttons on a fix's card do (#14908), asked through the routes the Dashboard calls:
//! - Dry run again sends each cloud change of a fix that waits for approval to its account's
//!   Cloud AI agent as a dry run, and writes the agent's answer beside the change;
//! - Save as Runbook writes a verified fix down as a runbook the runbook engine runs, turned off,
//!   as the person asking, and once.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::auto_remediation::cloud_dry_run::OLD_AGENT_DRY_RUN_SUMMARY;
use ou_ai::auto_remediation::resource_type::AiResourceType;
use ou_ai::{build_app_pipelines_router, AiState, LLMProviderConfig, LlmType, PgAiPipelinesStore};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, took};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use crate::support::{TestResult, World};

/// An ECS service of the AWS account the fixes change.
const ECS_SERVICE: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";

/// The AI routes as the server serves them, over the world's database with every model's hooks,
/// and who signs in.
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
    fn new(world: &'a World) -> TestResult<Self> {
        let people = Arc::new(InMemoryAuthResolver::new("fix-card-secret"));
        people.add_project(ProjectAuthState {
            project_id: world.project_id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let mut hooks = PgHookRegistry::new();
        ou_model_hooks::register_model_hooks(
            &mut hooks,
            &ou_model_hooks::ModelHookDeps::new().with_postgres(world.pool.clone()),
        )?;
        let db = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(world.pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));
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
            db,
        )))
        .with_auth_resolver(people.clone());
        state.register_project(world.project_id.to_string(), 10_000);
        Ok(Self {
            world,
            people,
            app: build_app_pipelines_router(Arc::new(state)),
        })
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

    /// `member` presses `button` (`dry-run`, `save-as-runbook`) on the fix `id`'s card: the
    /// status and the answer.
    async fn press(
        &self,
        button: &str,
        id: Uuid,
        member: &Member,
    ) -> TestResult<(StatusCode, Value)> {
        let request = Request::post(format!("/api/auto-remediation/{button}"))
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

/// An AWS account of the world's project in `mode`, which lists the service, and its Cloud AI
/// agent.
async fn aws_account(world: &World, mode: &str) -> TestResult<(Uuid, Uuid)> {
    let kind = AiResourceType::AwsAccount;
    let account = world.cloud_account(kind, "123456789012", mode).await?;
    world
        .list_in_account(account.0, ECS_SERVICE, json!({}))
        .await?;
    Ok(account)
}

/// A fix of the incident in `status`, its plan `commands`, verified when `is_verified`.
async fn fix(world: &World, status: &str, commands: Value, is_verified: bool) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
               "suggestionType", status, "executionMode", "commandPlan", "verificationStatus")
           VALUES (1, $1, $2, 'CommandPlan', $3, 'Suggest', $4,
                   CASE WHEN $5 THEN 'Verified' ELSE NULL END)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(status)
    .bind(json!({ "commands": commands }))
    .bind(is_verified)
    .fetch_one(&world.pool)
    .await?)
}

/// The change of scaling the service out to four, through `agent` of `account`.
fn scale_out(sequence: i64, (account, agent): (Uuid, Uuid)) -> Value {
    json!({
        "sequence": sequence,
        "stepType": "ResourceCommand",
        "runnerId": agent,
        "runnerNameSnapshot": "Cloud AI agent",
        "resourceType": "AwsAccount",
        "resourceId": account,
        "resourceNameSnapshot": "prod",
        "resourceCommandTier": "SafeWrite",
        "command": format!("cloud scale-out {ECS_SERVICE} --count 4"),
        "timeoutInMs": 120000,
        "rationale": "the service is saturated",
        "expectedEffect": "four tasks serve it",
        "policyVerdict": "RequiresApproval"
    })
}

/// The dry-run jobs the fix `id` handed out: step, target agent, payload.
async fn dry_run_jobs(world: &World, id: Uuid) -> TestResult<Vec<(String, Uuid, Value)>> {
    let rows: Vec<(String, Uuid, Value)> = sqlx::query_as(
        r#"SELECT "stepId", "targetResourceAiAgentId", payload FROM "RunnerJob"
           WHERE "autoRemediationSuggestionId" = $1 AND "origin" = 'AiRemediation'
             AND "stepType" = 'ResourceCommand'
           ORDER BY "createdAt""#,
    )
    .bind(id)
    .fetch_all(&world.pool)
    .await?;
    Ok(rows)
}

/// Waits, at most ten seconds, until the fix `id` handed out `count` dry-run jobs: they are sent
/// in the background, after the route answered.
async fn sent_dry_run_jobs(
    world: &World,
    id: Uuid,
    count: usize,
) -> TestResult<Vec<(String, Uuid, Value)>> {
    for _ in 0..100 {
        let jobs = dry_run_jobs(world, id).await?;
        if jobs.len() >= count {
            return Ok(jobs);
        }
        tokio::time::sleep(StdDuration::from_millis(100)).await;
    }
    Err(format!("the fix never handed out {count} dry runs").into())
}

/// The dry run kept on the fix `id`'s command `sequence`.
async fn dry_run_of(world: &World, id: Uuid, sequence: i64) -> TestResult<Value> {
    let fix = world.fix(id).await?;
    Ok(fix["commandPlan"]["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|command| command["sequence"] == sequence)
        .map(|command| command["dryRun"].clone())
        .unwrap_or(Value::Null))
}

/// Waits, at most ten seconds, until the dry run kept on the fix `id`'s command `sequence` is no
/// longer on its way: what it says then.
async fn answered_dry_run(world: &World, id: Uuid, sequence: i64) -> TestResult<Value> {
    for _ in 0..100 {
        let dry_run = dry_run_of(world, id, sequence).await?;
        if dry_run["status"] != "Running" {
            return Ok(dry_run);
        }
        tokio::time::sleep(StdDuration::from_millis(100)).await;
    }
    Err("the dry run was never answered".into())
}

/// The agent answers its dry-run job `step` with `output`, in `status`.
async fn agent_answers(
    world: &World,
    id: Uuid,
    status: &str,
    output: &str,
    error: Option<&str>,
) -> TestResult {
    let answered = sqlx::query(
        r#"UPDATE "RunnerJob" SET status = $2, output = $3, "errorMessage" = $4,
               "claimedAt" = now(), "completedAt" = now()
           WHERE "autoRemediationSuggestionId" = $1 AND status = 'Pending'"#,
    )
    .bind(id)
    .bind(status)
    .bind(output)
    .bind(error)
    .execute(&world.pool)
    .await?;
    assert_eq!(answered.rows_affected(), 1, "one dry run was waiting");
    Ok(())
}

#[tokio::test]
async fn dry_run_again_asks_the_cloud_ai_agent_and_writes_its_answer_beside_the_change(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world)?;
    let owner = server
        .member(vec![UserPermission::allow("ProjectOwner")])
        .await?;
    let account = aws_account(&world, "RequireApproval").await?;
    let id = fix(
        &world,
        "Suggested",
        json!([
            scale_out(1, account),
            {"sequence": 2, "stepType": "Bash", "runnerId": Uuid::new_v4(),
             "runnerNameSnapshot": "ops", "command": "systemctl reload nginx",
             "policyVerdict": "RequiresApproval"},
        ]),
        false,
    )
    .await?;

    // Answered once the change is marked as being checked; the job is the agent's.
    let (status, answer) = server.press("dry-run", id, &owner).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        (answer["started"].clone(), answer["changes"].clone()),
        (json!(true), json!(1))
    );
    assert_eq!(dry_run_of(&world, id, 1).await?["status"], "Running");
    let jobs = sent_dry_run_jobs(&world, id, 1).await?;
    assert_eq!(jobs.len(), 1);
    let (step, target, payload) = &jobs[0];
    assert_eq!(step, "ai-dry-run-1");
    assert_eq!(*target, account.1);
    assert_eq!(payload["program"], "cloud");
    assert_eq!(
        payload["args"],
        json!(["dry-run", "scale-out", ECS_SERVICE, "--count", "4"])
    );
    assert_eq!(payload["tier"], "Read");
    assert_eq!(payload["resourceIdentifier"], "123456789012");
    // The Bash command is no cloud change: nothing is asked of it.
    assert_eq!(dry_run_of(&world, id, 2).await?, Value::Null);

    // One dry run of a fix at a time.
    let (status, answer) = server.press("dry-run", id, &owner).await?;
    assert_eq!(
        (status, answer["started"].clone()),
        (StatusCode::OK, json!(false))
    );
    assert_eq!(dry_run_jobs(&world, id).await?.len(), 1);

    agent_answers(
        &world,
        id,
        "Succeeded",
        &format!("oneuptime-dry-run: {{\"verdict\":\"would-run\"}}\noneuptime-replaced-value: {{\"count\":\"2\"}}\nDry run: nothing was changed. cloud scale-out {ECS_SERVICE} --count 4 would run, replacing count 2.\nCall: ecs:UpdateService desiredCount=4"),
        None,
    )
    .await?;
    let dry_run = answered_dry_run(&world, id, 1).await?;
    assert_eq!(dry_run["status"], "WouldRun");
    assert_eq!(dry_run["replaced"], json!({"count": "2"}));
    assert_eq!(dry_run["summary"], "Call: ecs:UpdateService desiredCount=4");
    // The fix still waits for approval, as proposed.
    let kept = world.fix(id).await?;
    assert_eq!(kept["status"], "Suggested");

    // Asked again once answered: a new job, and an agent older than dry runs is said so.
    let (status, answer) = server.press("dry-run", id, &owner).await?;
    assert_eq!(
        (status, answer["started"].clone()),
        (StatusCode::OK, json!(true))
    );
    assert_eq!(sent_dry_run_jobs(&world, id, 2).await?.len(), 2);
    agent_answers(
        &world,
        id,
        "Failed",
        "",
        Some("\"dry-run\" is not a cloud operation"),
    )
    .await?;
    let dry_run = answered_dry_run(&world, id, 1).await?;
    assert_eq!(dry_run["status"], "Failed");
    assert_eq!(dry_run["summary"], OLD_AGENT_DRY_RUN_SUMMARY);
    Ok(())
}

#[tokio::test]
async fn dry_run_again_says_why_a_change_was_not_sent_and_refuses_a_fix_with_none() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world)?;
    let owner = server
        .member(vec![UserPermission::allow("ProjectOwner")])
        .await?;

    // The account's AI fixes are off: the change is not sent, and its dry run says why.
    let account = aws_account(&world, "Disabled").await?;
    let id = fix(&world, "Suggested", json!([scale_out(1, account)]), false).await?;
    let (status, answer) = server.press("dry-run", id, &owner).await?;
    assert_eq!(
        (status, answer["started"].clone()),
        (StatusCode::OK, json!(true)),
        "{answer}"
    );
    let dry_run = answered_dry_run(&world, id, 1).await?;
    assert_eq!(dry_run["status"], "Failed");
    assert_eq!(
        dry_run["summary"],
        "AWS account \"prod\" no longer allows AI remediation (AI fixes are turned off for it)."
    );
    assert!(dry_run_jobs(&world, id).await?.is_empty());

    // No cloud change: nothing to dry-run, and nothing is sent.
    let bash = fix(
        &world,
        "Suggested",
        json!([{"sequence": 1, "stepType": "Bash", "runnerId": Uuid::new_v4(),
                "runnerNameSnapshot": "ops", "command": "systemctl reload nginx",
                "policyVerdict": "RequiresApproval"}]),
        false,
    )
    .await?;
    let (status, answer) = server.press("dry-run", bash, &owner).await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("This fix changes no cloud account, so there is nothing to dry-run.")
        )
    );

    // A fix that no longer waits for approval is not dry-run.
    let approved = fix(&world, "Approved", json!([scale_out(1, account)]), false).await?;
    let (status, answer) = server.press("dry-run", approved, &owner).await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("Only a fix that waits for approval can be checked with a dry run.")
        )
    );
    assert!(dry_run_jobs(&world, bash).await?.is_empty());
    assert!(dry_run_jobs(&world, approved).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_change_of_what_the_inventory_does_not_list_is_not_dry_run_and_says_why() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world)?;
    let owner = server
        .member(vec![UserPermission::allow("ProjectOwner")])
        .await?;
    let account = world
        .cloud_account(
            AiResourceType::AwsAccount,
            "123456789012",
            "RequireApproval",
        )
        .await?;
    let id = fix(&world, "Suggested", json!([scale_out(1, account)]), false).await?;
    let (status, answer) = server.press("dry-run", id, &owner).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let dry_run = answered_dry_run(&world, id, 1).await?;
    assert_eq!(dry_run["status"], "Failed");
    assert_eq!(
        dry_run["summary"],
        json!(format!("The resource {ECS_SERVICE} is not in this AWS account's inventory, so OneUptime AI may not change it. One created since the last listing is listed within 30 minutes."))
    );
    assert!(dry_run_jobs(&world, id).await?.is_empty());
    Ok(())
}

/// A command of a fix that ran on a Runner, as its plan keeps it.
fn bash(sequence: i64, runner: Uuid, command: &str, status: &str) -> Value {
    json!({
        "sequence": sequence,
        "stepType": "Bash",
        "runnerId": runner,
        "runnerNameSnapshot": "ops",
        "command": command,
        "timeoutInMs": 30000,
        "rationale": "nginx stopped answering",
        "expectedEffect": "nginx serves again",
        "rollbackCommand": "systemctl stop nginx",
        "policyVerdict": "RequiresApproval",
        "execution": {"status": status}
    })
}

#[tokio::test]
async fn save_as_runbook_writes_a_turned_off_runbook_of_what_worked_once() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world)?;
    let owner = server
        .member(vec![UserPermission::allow("ProjectOwner")])
        .await?;
    let rules = rules_for_every_new(&world.pool, &world.project_id.to_string(), "Runbook").await?;
    let runner = Uuid::new_v4();
    let verified = fix(
        &world,
        "Approved",
        json!([
            bash(2, runner, "systemctl restart nginx", "Succeeded"),
            bash(1, runner, "rm -rf /var/cache/nginx", "Failed"),
        ]),
        true,
    )
    .await?;

    let (status, answer) = server.press("save-as-runbook", verified, &owner).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["runbookName"], "Fix: Checkout is down");
    let runbook = Uuid::parse_str(answer["runbookId"].as_str().unwrap_or_default())?;
    let (name, description, is_enabled, steps, created_by): (
        String,
        String,
        bool,
        Value,
        Option<Uuid>,
    ) = sqlx::query_as(
        r#"SELECT name, description, "isEnabled", steps, "createdByUserId" FROM "Runbook"
               WHERE "_id" = $1 AND "projectId" = $2"#,
    )
    .bind(runbook)
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(name, "Fix: Checkout is down");
    assert_eq!(
        description,
        "Written from the fix OneUptime AI ran for the incident (Checkout is down), which was verified when it recovered. Turned off until someone reviews each step and turns it on."
    );
    assert!(
        !is_enabled,
        "a saved fix stays off until someone reviews it"
    );
    assert_eq!(created_by, Some(owner.id));
    // The step that worked, and only it, as the runbook engine runs it.
    let read: Vec<ou_runbook::RunbookStep> = serde_json::from_value(steps.clone())?;
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].step_type, ou_runbook::RunbookStepType::Bash);
    assert_eq!(read[0].script, "systemctl restart nginx");
    assert_eq!(read[0].runner_id, Some(runner));
    assert_eq!(read[0].timeout_in_ms, 30000);
    assert_eq!(steps[0]["requireApprovalBeforeRunning"], true);
    // It took its project's label and owner rules, as `RunbookService.create` applied them.
    assert_eq!(
        ruled(&world.pool, "Runbook", &runbook.to_string()).await?,
        took(&rules)
    );
    // The fix names it, and the incident's feed says so.
    assert_eq!(
        world.fix(verified).await?["savedAsRunbookId"],
        json!(runbook)
    );
    let said = world.incident_feed().await?;
    assert!(
        said.iter().any(|entry| entry.event_type == "AutoRemediation"
            && entry.markdown == "📘 Saved OneUptime AI's verified fix as the runbook **Fix: Checkout is down**. It stays off until someone reviews its steps and turns it on."),
        "{said:?}"
    );

    // Once.
    let (status, answer) = server.press("save-as-runbook", verified, &owner).await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("This fix is saved as a runbook already. Open that runbook from the fix.")
        )
    );

    // Another fix of the same incident takes a name of its own.
    let again = fix(
        &world,
        "Approved",
        json!([bash(1, runner, "systemctl restart nginx", "Succeeded")]),
        true,
    )
    .await?;
    let (status, answer) = server.press("save-as-runbook", again, &owner).await?;
    assert_eq!(
        (status, answer["runbookName"].clone()),
        (StatusCode::OK, json!("Fix: Checkout is down (2)"))
    );
    Ok(())
}

/// Whoever reads the project's runbooks reads the saved one: a private incident or alert is named
/// in it by its number (#18807).
#[tokio::test]
async fn the_fix_of_a_private_record_is_saved_by_its_number_alone() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world)?;
    let owner = server
        .member(vec![UserPermission::allow("ProjectOwner")])
        .await?;
    sqlx::query(
        r#"UPDATE "Incident" SET "isPrivate" = TRUE, "incidentNumber" = 7,
                                 "incidentNumberWithPrefix" = 'INC-7'
           WHERE "_id" = $1"#,
    )
    .bind(world.incident_id)
    .execute(&world.pool)
    .await?;
    sqlx::query(r#"UPDATE "Alert" SET "isPrivate" = TRUE, "alertNumber" = 8 WHERE "_id" = $1"#)
        .bind(world.alert_id)
        .execute(&world.pool)
        .await?;
    let ran = || {
        json!([bash(
            1,
            Uuid::new_v4(),
            "systemctl restart nginx",
            "Succeeded"
        )])
    };
    let of_incident = fix(&world, "Approved", ran(), true).await?;
    let of_alert = fix(&world, "Approved", ran(), true).await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "incidentId" = NULL, "alertId" = $2
           WHERE "_id" = $1"#,
    )
    .bind(of_alert)
    .bind(world.alert_id)
    .execute(&world.pool)
    .await?;
    for (fix, named) in [
        (of_incident, "private incident INC-7"),
        (of_alert, "private alert #8"),
    ] {
        let (status, answer) = server.press("save-as-runbook", fix, &owner).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["runbookName"], json!(format!("Fix: {named}")));
        let runbook = Uuid::parse_str(answer["runbookId"].as_str().unwrap_or_default())?;
        let (name, slug, description): (String, String, String) =
            sqlx::query_as(r#"SELECT name, slug, description FROM "Runbook" WHERE "_id" = $1"#)
                .bind(runbook)
                .fetch_one(&world.pool)
                .await?;
        assert_eq!(name, format!("Fix: {named}"));
        assert!(!slug.contains("checkout"), "{slug}");
        assert_eq!(
            description,
            format!("Written from the fix OneUptime AI ran for {named}, which was verified when it recovered. Turned off until someone reviews each step and turns it on.")
        );
    }
    Ok(())
}

#[tokio::test]
async fn save_as_runbook_refuses_a_fix_that_was_not_verified_and_who_may_not_make_runbooks(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world)?;
    let owner = server
        .member(vec![UserPermission::allow("ProjectOwner")])
        .await?;
    let makes_no_runbooks = server
        .member(vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("CreateRunbook"),
        ])
        .await?;
    let runner = Uuid::new_v4();

    let unverified = fix(
        &world,
        "Approved",
        json!([bash(1, runner, "systemctl restart nginx", "Succeeded")]),
        false,
    )
    .await?;
    let (status, answer) = server.press("save-as-runbook", unverified, &owner).await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("Only a fix that worked can be saved as a runbook, and this one has not been verified. Wait for its verification, or write the runbook yourself under Runbooks.")
        )
    );
    let nothing_ran = fix(
        &world,
        "Approved",
        json!([bash(1, runner, "systemctl restart nginx", "Failed")]),
        true,
    )
    .await?;
    let (status, answer) = server.press("save-as-runbook", nothing_ran, &owner).await?;
    assert_eq!(
        (status, answer["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!("None of this fix's commands ran and succeeded, so there is nothing to save as a runbook.")
        )
    );
    let verified = fix(
        &world,
        "Approved",
        json!([bash(1, runner, "systemctl restart nginx", "Succeeded")]),
        true,
    )
    .await?;
    let (status, answer) = server
        .press("save-as-runbook", verified, &makes_no_runbooks)
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    let runbooks: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Runbook" WHERE "projectId" = $1"#)
            .bind(world.project_id)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(runbooks, 0);
    assert_eq!(world.fix(verified).await?["savedAsRunbookId"], Value::Null);
    Ok(())
}
