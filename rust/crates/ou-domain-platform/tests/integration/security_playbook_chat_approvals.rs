//! A playbook step's Approve, Approve Some… and Reject, pressed in Slack and Microsoft Teams,
//! decide the step as the OneUptime member the chat account is connected to, through the run's
//! own decision (`WorkspaceSecurityPlaybookApprovalActions`, `SecurityPlaybookRunDecision`):
//! against a real PostgreSQL, with requests signed as Slack and the Bot Framework sign them and
//! button values signed as this installation signs them.
//!
//! A member who may decide decides, and the run, its step, the case's timeline and the queue say
//! so. Everybody else is told why and changes nothing: a member whose role only reads, the run's
//! own starter (who may reject, never approve), a press after somebody decided, a value this
//! installation did not sign, and a message whose step changed since it was sent.

use std::sync::Arc;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{KeyPair, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::workspace_messaging::{PlaybookApproval, WorkspaceMessaging};
use ou_db_pg::{
    find_table, AuditEmitter, AuditEvent, InteractionProps, PermissionScope, PgService,
    PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::security_playbook_decision::{
    decide_step, PlatformPlaybookApprovalEvidenceReader, PlatformPlaybookApprovalPresses,
    StepDecision, RUN_CHANGE_REFUSED_MESSAGE, RUN_NOT_FOUND_MESSAGE,
};
use ou_domain_platform::security_protected_addresses::ProtectedAddresses;
use ou_domain_platform::PlatformError;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_model_hooks::runbook_access::RUNBOOK_RUN_REFUSED_MESSAGE;
use ou_notifications::playbook_approval::{
    encode_value, targets_digest, ApprovalRound, ApprovalSigningKey, APPROVE, REJECT,
    SUBMIT_APPROVE_SOME, VIEW_APPROVE_SOME,
};
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{BotFrameworkTokenVerifier, MicrosoftTeamsCloud};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use sqlx::PgPool;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type BoxError = Box<dyn std::error::Error>;

const SLACK_SECRET: &str = "playbook-approvals-signing-secret";
const TOKEN_SIGNING_KEY: &str = "4f3c2b1a09f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a39281706f5e";
const SLACK_TEAM: &str = "T0PLAYBOOK";
const TEAMS_TENANT: &str = "tenant-playbook-approvals";
const BOT_APP_ID: &str = "00000000-0000-0000-0000-00000000b0a7";
const ACTION: &str = "Suspend Okta User";

const ADA: &str = "U0ADA";
const BEN: &str = "U0BEN";
const VIC: &str = "U0VIC";
const SAM: &str = "U0SAM";
const STRANGER: &str = "U0STRANGER";
const ADA_TEAMS: &str = "aad-ada";
const BEN_TEAMS: &str = "aad-ben";
const VIC_TEAMS: &str = "aad-vic";

/// What the fake Slack Web API was asked: (path, body).
type Asked = Arc<Mutex<Vec<(String, Value)>>>;

/// A project with its people, its case and a run waiting for approval of its second step.
struct World {
    pool: PgPool,
    service: Arc<PgService>,
    project: Uuid,
    case: Uuid,
    run: Uuid,
    connection: Uuid,
    ada: Uuid,
}

async fn exec(pool: &PgPool, sql: &str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(pool)
        .await
        .map(|_| ())
}

fn targets() -> Value {
    json!([
        { "type": "User", "value": "alice@acme.com", "reason": "Grouped On", "state": "Proposed" },
        { "type": "User", "value": "bob@acme.com", "reason": "Grouped On", "state": "Proposed" },
        { "type": "User", "value": "ceo@acme.com", "reason": "Grouped On", "state": "Protected" }
    ])
}

async fn world(pool: PgPool) -> Result<World, BoxError> {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "playbook-approvals-test-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let [project, case, run, connection, ada, ben, vic, sam] = [(); 8].map(|()| Uuid::new_v4());
    let s = project.simple();
    let mut people = String::new();
    for (user, name, permission) in [
        (ada, "Ada Approver", "SecurityMember"),
        (ben, "Ben Approver", "SecurityMember"),
        (vic, "Vic Viewer", "SecurityViewer"),
        (sam, "Sam Starter", "SecurityMember"),
    ] {
        let team = Uuid::new_v4();
        people.push_str(&format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
               VALUES ('{user}', 1, '{u}@example.com', '{name}', 'u-{u}', NOW(), NOW());
               INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ('{team}', '{project}', '{permission} {u}', 't-{t}', NOW(), NOW(), 1);
               INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
               VALUES (gen_random_uuid(), 1, '{project}', '{team}', '{permission}', false, 'All');
               INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES (gen_random_uuid(), '{project}', '{team}', '{user}', TRUE, NOW(), NOW(), 1);"#,
            u = user.simple(),
            t = team.simple(),
        ));
    }
    exec(
        &pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{project}', 'Payments', 'p-{s}', 1, 'System', NOW(), NOW());
               {people}
               INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{project}', 'New', 'new-{s}', '#ef4444', 1, true, 1, 'System', NOW(), NOW());
               INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isMediumPriority", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{project}', 'Medium', 'medium-{s}', '#eab308', 3, true, 1, 'System', NOW(), NOW());
               INSERT INTO "SecurityCase" ("_id", "projectId", "title", "source", "securityCaseStatusId", "securityCasePriorityId", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT '{case}', '{project}', 'Credential stuffing', 'Manual', status."_id", priority."_id", 1, 'System', NOW(), NOW()
               FROM "SecurityCaseStatus" status, "SecurityCasePriority" priority
               WHERE status."projectId" = '{project}' AND priority."projectId" = '{project}';"#
        ),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "version", "projectId", "securityCaseId", "playbookName", "trigger",
               "status", "steps", "stepResults", "currentStepIndex", "triggeredByUserId",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Contain account takeover', 'Manual', 'Waiting for Approval',
                     $4, $5, 1, $6, 'System', NOW(), NOW())"#,
    )
    .bind(run)
    .bind(project)
    .bind(case)
    .bind(json!([
        { "id": "notify", "action": "Notify Case Owners", "config": {} },
        { "id": "suspend", "action": ACTION, "requiresApproval": true, "config": { "connectionId": connection.to_string() } }
    ]))
    .bind(json!([
        { "stepId": "notify", "action": "Notify Case Owners", "status": "Succeeded" },
        { "stepId": "suspend", "action": ACTION, "status": "Waiting for Approval", "targets": targets() }
    ]))
    .bind(sam)
    .execute(&pool)
    .await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    for (workspace_type, workspace_id) in [("Slack", SLACK_TEAM), ("MicrosoftTeams", TEAMS_TENANT)]
    {
        let table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
        let mut row = Map::new();
        row.insert("projectId".to_owned(), json!(project.to_string()));
        row.insert("workspaceType".to_owned(), json!(workspace_type));
        row.insert("workspaceProjectId".to_owned(), json!(workspace_id));
        row.insert("authToken".to_owned(), json!("xoxb-playbook-approvals"));
        row.insert("miscData".to_owned(), json!({}));
        service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
    }
    let mut accounts = String::new();
    for (user, workspace_type, account) in [
        (ada, "Slack", ADA),
        (ben, "Slack", BEN),
        (vic, "Slack", VIC),
        (sam, "Slack", SAM),
        (ada, "MicrosoftTeams", ADA_TEAMS),
        (ben, "MicrosoftTeams", BEN_TEAMS),
        (vic, "MicrosoftTeams", VIC_TEAMS),
    ] {
        accounts.push_str(&format!(
            r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt", "version")
               VALUES (gen_random_uuid(), '{project}', '{user}', '{workspace_type}', '{account}', 'xoxp-user', '{{}}'::jsonb, NOW(), NOW(), 1);"#
        ));
    }
    exec(&pool, &accounts).await?;
    Ok(World {
        pool,
        service,
        project,
        case,
        run,
        connection,
        ada,
    })
}

impl World {
    /// The approval the step's message asks about, as the message drew it.
    fn round(&self) -> ApprovalRound {
        let targets = targets();
        ApprovalRound {
            project_id: self.project,
            run_id: self.run,
            security_case_id: self.case,
            step_index: 1,
            step_id: "suspend".to_owned(),
            targets_digest: targets_digest(
                ACTION,
                Some(&json!(self.connection.to_string())),
                targets.as_array().map(Vec::as_slice).unwrap_or_default(),
            ),
        }
    }

    fn value(&self) -> String {
        encode_value(&self.round(), TOKEN_SIGNING_KEY)
    }

    /// The run: its status and the waiting step's result.
    async fn run(&self) -> Result<(String, Value), sqlx::Error> {
        let (status, results): (String, Value) = sqlx::query_as(
            r#"SELECT "status", "stepResults" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
        )
        .bind(self.run)
        .fetch_one(&self.pool)
        .await?;
        Ok((status, results[1].clone()))
    }

    /// The lines the decisions wrote on the case's timeline: (line, who, color).
    async fn decided_lines(&self) -> Result<Vec<(String, Option<Uuid>, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "userId", "displayColor" FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'ApprovalDecided'
               ORDER BY "createdAt""#,
        )
        .bind(self.case)
        .fetch_all(&self.pool)
        .await
    }

    /// How many runs of the playbook are queued for the engine.
    async fn queued_runs(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "payload"->>'jobName' = 'SecurityPlaybooks:RunPlaybook'
               AND "payload"->'data'->>'runId' = $1"#,
        )
        .bind(self.run.to_string())
        .fetch_one(&self.pool)
        .await
    }
}

impl World {
    /// Decides the step as somebody of the project who holds `rows`: what the run comes to.
    async fn decide_holding(
        &self,
        rows: &[UserPermission],
        approved: bool,
    ) -> Result<&'static str, PlatformError> {
        let project = self.project.to_string();
        let mut props = InteractionProps::for_user(self.ada.to_string(), Some(project.clone()));
        let access = UserTenantAccessPermission {
            permissions: rows.to_vec(),
            is_sso_sign_in_awaited: false,
        };
        props.user_tenant_access_permission.insert(project, access);
        let decision = StepDecision {
            project_id: self.project,
            run_id: self.run,
            user_id: self.ada,
            approved,
            comment: "",
            targets: None,
            expected: None,
            from: None,
            audit: Some((self.service.as_ref(), &props)),
        };
        Ok(decide_step(&self.pool, None, &decision).await?.status)
    }
}

/// A fake Slack Web API, recording what it was asked.
async fn fake_slack() -> Result<(String, Asked), BoxError> {
    let asked: Asked = Arc::default();
    let record = Arc::clone(&asked);
    let app = Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
        let record = Arc::clone(&record);
        async move {
            let body = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
            record.lock().push((uri.path().to_owned(), body));
            Json(json!({ "ok": true }))
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((url, asked))
}

fn app(world: &World, slack_url: &str, verifier: Option<BotFrameworkTokenVerifier>) -> Router {
    app_with("everything", world, slack_url, verifier)
}

/// The same of a server that has only these products switched on.
fn app_with(
    products: &str,
    world: &World,
    slack_url: &str,
    verifier: Option<BotFrameworkTokenVerifier>,
) -> Router {
    let presses =
        PlatformPlaybookApprovalPresses::new(world.pool.clone(), Arc::clone(&world.service));
    let products = ServerProducts::new(Arc::clone(&world.service), products, false);
    notification_router(Arc::new(
        NotificationRouterState {
            slack_signing_secret: Some(SLACK_SECRET.to_owned()),
            slack_client: Some(Arc::new(SlackClient::new(slack_url.to_owned(), false))),
            bot_verifier: verifier.map(Arc::new),
            token_signing_key: Some(TOKEN_SIGNING_KEY.to_owned()),
            playbook_approvals: Some(Arc::new(presses)),
            server_products: Some(products),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(world.pool.clone(), Arc::clone(&world.service), None),
    ))
}

async fn send(app: &Router, request: Request<Body>) -> Result<(StatusCode, Value), BoxError> {
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await?;
    Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

/// A Slack interaction, signed as Slack signs it.
async fn slack(app: &Router, payload: &Value) -> Result<Value, BoxError> {
    let body = format!(
        "payload={}",
        url::form_urlencoded::byte_serialize(payload.to_string().as_bytes()).collect::<String>()
    );
    let timestamp = Utc::now().timestamp();
    let mut mac = Hmac::<Sha256>::new_from_slice(SLACK_SECRET.as_bytes())?;
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    let signature = format!("v0={}", hex::encode(mac.finalize().into_bytes()));
    let request = Request::builder()
        .method("POST")
        .uri("/api/slack/actions")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("x-slack-request-timestamp", timestamp.to_string())
        .header("x-slack-signature", signature)
        .body(Body::from(body))?;
    let (status, answer) = send(app, request).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(answer)
}

/// A press of a button of the step's message, by the Slack account `person`: what they are told
/// via `response_url` once the background action completes (#21679).
async fn press(
    app: &Router,
    slack_url: &str,
    asked: &Asked,
    person: &str,
    action_id: &str,
    value: &str,
) -> Result<String, BoxError> {
    let before = asked.lock().len();
    let _ = slack(
        app,
        &json!({
            "type": "block_actions",
            "team": { "id": SLACK_TEAM },
            "user": { "id": person },
            "response_url": format!("{slack_url}/response-url"),
            "trigger_id": format!("trigger-{}", Uuid::new_v4().simple()),
            "actions": [{ "action_id": action_id, "value": value }]
        }),
    )
    .await?;
    ou_notifications::router::finish_slack_background_actions().await;
    let calls = asked.lock();
    let reply = calls[before..]
        .iter()
        .find(|(path, _)| path == "/response-url")
        .and_then(|(_, body)| body["text"].as_str())
        .unwrap_or_default()
        .to_owned();
    Ok(reply)
}

/// Approve Some's form, submitted by `person` with the boxes of `ticked` ticked.
async fn submit_form(
    app: &Router,
    person: &str,
    value: &str,
    ticked: &[usize],
) -> Result<Value, BoxError> {
    let mut values = Map::new();
    for index in 0..2 {
        let field = format!("approveTarget{index}");
        let selected = if ticked.contains(&index) {
            json!([{ "value": "value" }])
        } else {
            json!([])
        };
        values.insert(
            field.clone(),
            json!({ field: { "selected_options": selected } }),
        );
    }
    slack(
        app,
        &json!({
            "type": "view_submission",
            "team": { "id": SLACK_TEAM },
            "user": { "id": person },
            "view": {
                "callback_id": SUBMIT_APPROVE_SOME,
                "private_metadata": value,
                "state": { "values": values }
            }
        }),
    )
    .await
}

const APPROVED: &str =
    "You approved it. The step is running now, and this message shows how it goes.";
const MAY_NOT: &str = "You do not have permission to approve this playbook step. It takes a role that can run security playbooks: Project Owner, Project Admin, Security Admin, Security Member, or a role that can edit playbook runs.";

#[tokio::test]
async fn a_member_approves_from_slack_and_a_late_press_is_told_who_did() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let (slack_url, asked) = fake_slack().await?;
    let app = app(&world, &slack_url, None);

    assert_eq!(
        press(&app, &slack_url, &asked, ADA, APPROVE, &world.value()).await?,
        APPROVED
    );

    let (status, step) = world.run().await?;
    assert_eq!(status, "Queued");
    assert_eq!(step["status"], "Pending");
    assert_eq!(step["approval"]["decision"], "Approved");
    assert_eq!(step["approval"]["decidedByUserId"], world.ada.to_string());
    assert_eq!(
        step["approval"]["targets"],
        json!(["alice@acme.com", "bob@acme.com"])
    );
    // Approved targets stay proposed until the engine acts on them.
    assert_eq!(step["targets"], targets());
    assert_eq!(
        world.decided_lines().await?,
        vec![(
            "👍 Approved step 2 (Suspend the user in Okta) of playbook **Contain account takeover** for `alice@acme.com`, `bob@acme.com`, from Slack.".to_owned(),
            Some(world.ada),
            "#22c55e".to_owned()
        )]
    );
    assert_eq!(world.queued_runs().await?, 1);

    // Somebody else presses the same message a moment later: told who decided, nothing more.
    let late = press(&app, &slack_url, &asked, BEN, APPROVE, &world.value()).await?;
    assert!(
        late.starts_with("Already approved by Ada Approver at "),
        "{late}"
    );
    assert!(late.ends_with(", so nothing more was done."), "{late}");
    assert_eq!(world.decided_lines().await?.len(), 1);
    assert_eq!(world.queued_runs().await?, 1);
    Ok(())
}

#[tokio::test]
async fn nobody_else_decides_from_slack() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let (slack_url, asked) = fake_slack().await?;
    let app = app(&world, &slack_url, None);
    let value = world.value();

    // A member whose role only reads.
    assert_eq!(
        press(&app, &slack_url, &asked, VIC, APPROVE, &value).await?,
        MAY_NOT
    );
    assert_eq!(
        press(&app, &slack_url, &asked, VIC, REJECT, &value).await?,
        MAY_NOT.replace("approve this", "reject this")
    );
    // The run's own starter may not approve it.
    assert_eq!(
        press(&app, &slack_url, &asked, SAM, APPROVE, &value).await?,
        "You started this run, so someone else must approve its steps."
    );
    // An account connected to nobody in OneUptime.
    assert_eq!(
        press(&app, &slack_url, &asked, STRANGER, APPROVE, &value).await?,
        "Connect your Slack account to approve this playbook step"
    );
    // A value signed with another key, or changed by a character.
    let forged = encode_value(&world.round(), "another-installation");
    let not_readable = "This button does not name an approval OneUptime can check, so nothing was done. Open the case in OneUptime to decide there.";
    assert_eq!(
        press(&app, &slack_url, &asked, ADA, APPROVE, &forged).await?,
        not_readable
    );
    let mut round = world.round();
    round.targets_digest = "abcdefghijklmnopqrstuv".to_owned();
    let tampered = encode_value(&round, TOKEN_SIGNING_KEY).replacen("spa1.", "spa1.e", 1);
    assert_eq!(
        press(&app, &slack_url, &asked, ADA, APPROVE, &tampered).await?,
        not_readable
    );

    // A message drawn before the step changed: nothing is decided from it.
    let changed = encode_value(&round, TOKEN_SIGNING_KEY);
    assert_eq!(
        press(&app, &slack_url, &asked, ADA, APPROVE, &changed).await?,
        "This approval changed after the message was sent, so nothing was done. Open the case in OneUptime to decide there."
    );

    let (status, step) = world.run().await?;
    assert_eq!(status, "Waiting for Approval");
    assert!(step.get("approval").is_none(), "{step}");
    assert!(world.decided_lines().await?.is_empty());
    assert_eq!(world.queued_runs().await?, 0);

    // The starter may reject it: the run ends.
    assert_eq!(
        press(&app, &slack_url, &asked, SAM, REJECT, &value).await?,
        "You rejected it. The run has ended, and nothing was done."
    );
    let (status, step) = world.run().await?;
    assert_eq!(status, "Cancelled");
    assert_eq!(step["status"], "Rejected");
    assert_eq!(step["approval"]["decision"], "Rejected");
    assert_eq!(world.queued_runs().await?, 0);
    Ok(())
}

/// The decision itself asks who decides, so it holds wherever a step is decided: whoever may not
/// change this run neither approves nor rejects its step, and nothing of it is written.
#[tokio::test]
async fn a_step_is_decided_by_whoever_may_change_its_run_and_by_nobody_else() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool.clone()).await?;
    let (project, case, run) = (world.project, world.case, world.run);
    let [payments, search, state, severity, incident] = [(); 5].map(|()| Uuid::new_v4());
    // The labels of the incident a case declared say who reaches the case and its runs.
    exec(
        &pool,
        &format!(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES
                   ('{payments}', 1, '{project}', 'Payments', 'payments', '#000000'),
                   ('{search}', 1, '{project}', 'Search', 'search', '#000000');
               INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color",
                   "order", "isCreatedState")
               VALUES ('{state}', 1, '{project}', 'Investigating', 'investigating', '#ef4444', 1,
                   true);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug",
                   "color", "order")
               VALUES ('{severity}', 1, '{project}', 'Sev1', 'sev1', '#ef4444', 1);
               INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId")
               VALUES ('{incident}', 1, '{project}', 'Sign-ins under attack', 'sign-ins',
                   '{state}', '{severity}');
               INSERT INTO "IncidentLabel" ("incidentId", "labelId")
               VALUES ('{incident}', '{payments}');
               UPDATE "SecurityCase" SET "incidentId" = '{incident}' WHERE "_id" = '{case}';"#
        ),
    )
    .await?;
    let viewer = UserPermission::allow("SecurityViewer");
    let member = UserPermission::allow("SecurityMember");
    let of = |label: Uuid| member.clone().with_labels([label.to_string()]);
    let changes_none_of =
        |label: Uuid| UserPermission::block("EditSecurityCase").with_labels([label.to_string()]);

    let refused = [
        ("reads runs alone", vec![viewer.clone()]),
        (
            "runs playbooks on what they own, and a case has no owners",
            vec![
                viewer.clone(),
                member.clone().with_scope(PermissionScope::Owned),
            ],
        ),
        (
            "runs playbooks on the cases of Search",
            vec![viewer.clone(), of(search)],
        ),
        (
            "is kept from the cases of Payments",
            vec![member.clone(), changes_none_of(payments)],
        ),
        (
            "is kept from every run",
            vec![
                member.clone(),
                UserPermission::block("EditSecurityPlaybookRun"),
            ],
        ),
    ];
    for (who, rows) in &refused {
        for approved in [true, false] {
            let answer = world.decide_holding(rows, approved).await;
            assert!(
                matches!(&answer, Err(PlatformError::NotAuthorized(why)) if why == RUN_CHANGE_REFUSED_MESSAGE),
                "who {who}: {answer:?}"
            );
        }
    }
    // Whoever may not read the case is told of no run.
    let answer = world.decide_holding(&[of(search)], true).await;
    assert!(
        matches!(&answer, Err(PlatformError::NotFound(why)) if why == RUN_NOT_FOUND_MESSAGE),
        "{answer:?}"
    );
    let (status, step) = world.run().await?;
    assert_eq!(status, "Waiting for Approval");
    assert_eq!(step["status"], json!("Waiting for Approval"));
    assert_eq!(world.queued_runs().await?, 0);
    assert!(world.decided_lines().await?.is_empty());

    // And those whose permission reaches the run decide on it.
    let waiting: Value =
        sqlx::query_scalar(r#"SELECT "stepResults" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(run)
            .fetch_one(&pool)
            .await?;
    for (rows, approved, comes_to) in [
        (vec![viewer, of(payments)], false, "Cancelled"),
        (
            vec![member.clone(), changes_none_of(search)],
            true,
            "Queued",
        ),
    ] {
        sqlx::query(
            r#"UPDATE "SecurityPlaybookRun"
               SET "status" = 'Waiting for Approval', "stepResults" = $2, "completedAt" = NULL
               WHERE "_id" = $1"#,
        )
        .bind(run)
        .bind(&waiting)
        .execute(&pool)
        .await?;
        assert_eq!(world.decide_holding(&rows, approved).await?, comes_to);
        assert_eq!(world.run().await?.0, comes_to);
    }
    Ok(())
}

#[tokio::test]
async fn approve_some_in_slack_leaves_out_the_targets_left_unticked() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let (slack_url, asked) = fake_slack().await?;
    let app = app(&world, &slack_url, None);
    let value = world.value();

    // Approve Some… opens the form of the proposed targets, every one ticked.
    assert_eq!(
        press(&app, &slack_url, &asked, ADA, VIEW_APPROVE_SOME, &value).await?,
        ""
    );
    let opened: Vec<Value> = asked
        .lock()
        .iter()
        .filter(|(path, _)| path.ends_with("views.open"))
        .map(|(_, body)| body.clone())
        .collect();
    assert_eq!(opened.len(), 1, "{opened:?}");
    let view = &opened[0]["view"];
    assert_eq!(view["callback_id"], SUBMIT_APPROVE_SOME);
    let boxes: Vec<&str> = view["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["element"]["options"][0]["text"]["text"].as_str())
        .collect();
    assert_eq!(boxes, vec!["alice@acme.com", "bob@acme.com"]);
    let form_value = view["private_metadata"]
        .as_str()
        .unwrap_or_default()
        .to_owned();

    // None ticked: the form stays open and says why.
    let kept_none = submit_form(&app, ADA, &form_value, &[]).await?;
    assert_eq!(kept_none["response_action"], "errors");
    assert_eq!(
        kept_none["errors"]["approveTarget0"],
        "Keep at least one ticked to approve the step, or reject it."
    );
    assert_eq!(world.run().await?.0, "Waiting for Approval");

    // Bob kept, Alice left out.
    let kept_bob = submit_form(&app, ADA, &form_value, &[1]).await?;
    assert_eq!(kept_bob["response_action"], "clear");
    let (status, step) = world.run().await?;
    assert_eq!(status, "Queued");
    let states: Vec<(&str, &str)> = step["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|target| Some((target["value"].as_str()?, target["state"].as_str()?)))
        .collect();
    assert_eq!(
        states,
        vec![
            ("alice@acme.com", "Left Out"),
            ("bob@acme.com", "Proposed"),
            ("ceo@acme.com", "Protected")
        ]
    );
    assert_eq!(step["approval"]["targets"], json!(["bob@acme.com"]));
    assert_eq!(
        world.decided_lines().await?[0].0,
        "👍 Approved step 2 (Suspend the user in Okta) of playbook **Contain account takeover** for `bob@acme.com`, leaving out `alice@acme.com`, from Slack."
    );
    Ok(())
}

// ----------------------------------------------------------------------------
// Microsoft Teams
// ----------------------------------------------------------------------------

/// The Bot Framework's signing key, and the OpenID metadata and keys a verifier reads.
async fn bot_keys() -> Result<(RsaKeyPair, String), BoxError> {
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_key = key_pair.public_key();
    let keys = json!({
        "keys": [{
            "kid": "bot-key-1",
            "kty": "RSA",
            "n": URL_SAFE_NO_PAD.encode(public_key.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(public_key.exponent().big_endian_without_leading_zero()),
            "endorsements": ["msteams"]
        }]
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let metadata = json!({ "jwks_uri": format!("{base}/keys") });
    let app = Router::new()
        .route("/openid", get(move || async move { Json(metadata) }))
        .route("/keys", get(move || async move { Json(keys) }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((key_pair, format!("{base}/openid")))
}

fn bot_token(key_pair: &RsaKeyPair) -> Result<String, BoxError> {
    let now = Utc::now().timestamp();
    let header = json!({ "alg": "RS256", "kid": "bot-key-1", "typ": "JWT" });
    let claims = json!({
        "iss": "https://api.botframework.com",
        "aud": BOT_APP_ID,
        "exp": now + 600,
        "nbf": now - 60,
        "serviceurl": "https://smba.trafficmanager.net/teams/"
    });
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let mut signature = vec![0u8; key_pair.public_modulus_len()];
    key_pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signing_input.as_bytes(),
        &mut signature,
    )?;
    Ok(format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature)
    ))
}

/// A press of a card's button in Microsoft Teams, by the account `person`: the card answered.
async fn teams_press(
    app: &Router,
    key_pair: &RsaKeyPair,
    person: &str,
    data: Value,
) -> Result<Value, BoxError> {
    let activity = json!({
        "type": "invoke",
        "channelId": "msteams",
        "from": { "id": format!("29:{person}"), "aadObjectId": person },
        "conversation": { "id": "19:security@thread.tacv2", "tenantId": TEAMS_TENANT },
        "value": { "action": { "data": data } }
    });
    let request = Request::builder()
        .method("POST")
        .uri("/api/microsoft-bot/messages")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {}", bot_token(key_pair)?))
        .body(Body::from(activity.to_string()))?;
    let (status, answer) = send(app, request).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(answer["value"].clone())
}

#[tokio::test]
async fn a_member_decides_from_microsoft_teams_and_nobody_else_does() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let (slack_url, _asked) = fake_slack().await?;
    let (key_pair, openid) = bot_keys().await?;
    let verifier =
        BotFrameworkTokenVerifier::new(MicrosoftTeamsCloud::Commercial, BOT_APP_ID, Some(openid));
    let app = app(&world, &slack_url, Some(verifier));
    let value = world.value();
    let press = |action: &str| json!({ "actionId": action, "actionValue": value });

    // A member whose role only reads changes nothing.
    let refused = teams_press(&app, &key_pair, VIC_TEAMS, press(APPROVE)).await?;
    assert!(refused.to_string().contains(MAY_NOT), "{refused}");
    assert_eq!(world.run().await?.0, "Waiting for Approval");

    // Approve Some… answers with the card of the proposed targets, every one ticked.
    let form = teams_press(&app, &key_pair, ADA_TEAMS, press(VIEW_APPROVE_SOME)).await?;
    let toggles: Vec<&Value> = form["body"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "Input.Toggle")
        .collect();
    assert_eq!(toggles.len(), 2, "{form}");
    assert_eq!(
        toggles[0]["title"],
        "alice@acme.com: the case is grouped on it"
    );
    assert_eq!(form["actions"][0]["data"]["actionId"], SUBMIT_APPROVE_SOME);
    let form_value = form["actions"][0]["data"]["actionValue"].clone();

    // Rejected from the message instead: the run ends, and the timeline says where.
    let rejected = teams_press(&app, &key_pair, ADA_TEAMS, press(REJECT)).await?;
    assert!(
        rejected
            .to_string()
            .contains("You rejected it. The run has ended, and nothing was done."),
        "{rejected}"
    );
    let (status, step) = world.run().await?;
    assert_eq!(status, "Cancelled");
    assert_eq!(step["approval"]["decision"], "Rejected");
    assert_eq!(
        world.decided_lines().await?,
        vec![(
            "👎 Rejected step 2 (Suspend the user in Okta) of playbook **Contain account takeover**, from Microsoft Teams, which ends the run.".to_owned(),
            Some(world.ada),
            "#ef4444".to_owned()
        )]
    );

    // The form submitted after: told who decided, nothing more.
    let late = teams_press(
        &app,
        &key_pair,
        BEN_TEAMS,
        json!({
            "actionId": SUBMIT_APPROVE_SOME,
            "actionValue": form_value,
            "approveTarget0": "true",
            "approveTarget1": "false"
        }),
    )
    .await?;
    assert!(
        late.to_string()
            .contains("Already rejected by Ada Approver at "),
        "{late}"
    );
    assert_eq!(world.run().await?.0, "Cancelled");
    assert_eq!(world.queued_runs().await?, 0);
    Ok(())
}

/// #18113: Approve Some's form and the answer to a press are in the language of the account of
/// whoever pressed, in Slack and in Microsoft Teams.
/// While Security Events is switched off on the server, a step is decided in no chat: whoever
/// presses is told so, connected or not, and the run waits on.
#[tokio::test]
async fn no_step_is_decided_while_security_events_is_switched_off() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let (slack_url, asked) = fake_slack().await?;
    let (key_pair, openid) = bot_keys().await?;
    let verifier =
        BotFrameworkTokenVerifier::new(MicrosoftTeamsCloud::Commercial, BOT_APP_ID, Some(openid));
    let app = app_with("monitors", &world, &slack_url, Some(verifier));
    let value = world.value();
    let off = "Security Events is switched off on this server. A server admin can switch it on in Admin Dashboard &gt; Settings &gt; Products. Nothing was deleted.";
    for person in [ADA, STRANGER] {
        for action in [APPROVE, VIEW_APPROVE_SOME, REJECT] {
            let told = press(&app, &slack_url, &asked, person, action, &value).await?;
            assert_eq!(told, off, "{action} by {person}");
        }
    }
    for person in [ADA_TEAMS, "aad-stranger"] {
        let approve = json!({ "actionId": APPROVE, "actionValue": value });
        let told = teams_press(&app, &key_pair, person, approve).await?;
        let off = "Security Events is switched off on this server.";
        assert!(told.to_string().contains(off), "{person}: {told}");
    }

    let (status, step) = world.run().await?;
    assert_eq!(status, "Waiting for Approval");
    assert!(step.get("approval").is_none(), "{step}");
    assert!(world.decided_lines().await?.is_empty());
    assert_eq!(world.queued_runs().await?, 0);
    Ok(())
}

#[tokio::test]
async fn the_form_and_the_answer_are_in_the_language_of_whoever_pressed() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    for (name, language) in [
        ("Ada Approver", "de"),
        ("Ben Approver", "ja"),
        ("Sam Starter", "de"),
    ] {
        sqlx::query(r#"UPDATE "User" SET "language" = $2 WHERE "name" = $1"#)
            .bind(name)
            .bind(language)
            .execute(&world.pool)
            .await?;
    }
    let (slack_url, asked) = fake_slack().await?;
    let (key_pair, openid) = bot_keys().await?;
    let verifier =
        BotFrameworkTokenVerifier::new(MicrosoftTeamsCloud::Commercial, BOT_APP_ID, Some(openid));
    let app = app(&world, &slack_url, Some(verifier));
    let value = world.value();

    // The form in Slack, and why it stays open with nothing ticked.
    assert_eq!(
        press(&app, &slack_url, &asked, ADA, VIEW_APPROVE_SOME, &value).await?,
        ""
    );
    let view = asked
        .lock()
        .iter()
        .find(|(path, _)| path.ends_with("views.open"))
        .map(|(_, body)| body["view"].clone())
        .ok_or("no form was opened")?;
    assert_eq!(view["title"]["text"], "Teilweise genehmigen");
    assert_eq!(view["submit"]["text"], "Genehmigen");
    assert_eq!(view["close"]["text"], "Abbrechen");
    let says = view["blocks"][0]["text"]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(says.contains("Benutzer in Okta sperren"), "{says}");
    assert!(
        says.contains("Entfernen Sie den Haken bei allem, was der Schritt nicht anrühren soll."),
        "{says}"
    );
    assert_eq!(
        view["blocks"][1]["label"]["text"],
        "alice@acme.com: der Fall ist danach gruppiert"
    );
    let form_value = view["private_metadata"].as_str().unwrap_or_default();
    let kept_none = submit_form(&app, ADA, form_value, &[]).await?;
    assert_eq!(
        kept_none["errors"]["approveTarget0"],
        "Lassen Sie mindestens einen angehakt, um den Schritt zu genehmigen, oder lehnen Sie ihn ab."
    );

    // Its card in Microsoft Teams, for somebody else.
    let card = teams_press(
        &app,
        &key_pair,
        BEN_TEAMS,
        json!({ "actionId": VIEW_APPROVE_SOME, "actionValue": value }),
    )
    .await?;
    assert_eq!(card["body"][0]["text"], "一部を承認");
    assert_eq!(
        card["body"][3]["title"],
        "alice@acme.com：ケースはこの値でグループ化されています"
    );
    assert_eq!(card["actions"][0]["title"], "承認");

    // Refused, approved and too late: each in their own language.
    assert_eq!(
        press(&app, &slack_url, &asked, SAM, APPROVE, &value).await?,
        "Sie haben diese Ausführung gestartet, daher muss jemand anderes ihre Schritte genehmigen."
    );
    assert_eq!(
        press(&app, &slack_url, &asked, ADA, APPROVE, &value).await?,
        "Sie haben genehmigt. Der Schritt läuft jetzt, und diese Nachricht zeigt, wie er verläuft."
    );
    let late = press(&app, &slack_url, &asked, BEN, APPROVE, &value).await?;
    assert!(late.starts_with("Ada Approver が "), "{late}");
    assert!(
        late.ends_with(" にすでに承認したため、これ以上は何も行われませんでした。"),
        "{late}"
    );
    Ok(())
}

#[derive(Default)]
struct RecordingAuditEmitter {
    events: Arc<Mutex<Vec<AuditEvent>>>,
}

#[async_trait::async_trait]
impl AuditEmitter for RecordingAuditEmitter {
    async fn emit_audit(&self, event: AuditEvent) {
        self.events.lock().push(event);
    }
}

/// Approving a step that runs a runbook starts it, so whoever a block keeps from running that
/// runbook does not approve it. They may still reject it.
#[tokio::test]
async fn whoever_is_blocked_from_running_a_steps_runbook_does_not_approve_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool.clone()).await?;
    let (project, run) = (world.project, world.run);
    let [payments, search, runbook] = [(); 3].map(|()| Uuid::new_v4());
    exec(
        &pool,
        &format!(
            r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES
                    ('{payments}', 1, '{project}', 'payments', 'payments', '#000000'),
                    ('{search}', 1, '{project}', 'search', 'search', '#000000');
                INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
                VALUES ('{runbook}', 1, '{project}', 'Retry the refunds', 'retry-the-refunds', TRUE, '[]');
                INSERT INTO "RunbookLabel" ("runbookId", "labelId") VALUES ('{runbook}', '{payments}');"##
        ),
    )
    .await?;
    let waits = format!(
        r#"UPDATE "SecurityPlaybookRun"
           SET "status" = 'Waiting for Approval', "currentStepIndex" = 0, "completedAt" = NULL,
               "steps" = '[{{ "id": "run", "action": "Run Runbook", "requiresApproval": true, "config": {{ "runbookId": "{runbook}" }} }}]',
               "stepResults" = '[{{ "stepId": "run", "action": "Run Runbook", "status": "Waiting for Approval" }}]'
           WHERE "_id" = '{run}'"#
    );
    let blocked_from = |label: Uuid| {
        [
            UserPermission::allow("SecurityMember"),
            UserPermission::block("CreateRunbookExecution").with_labels([label.to_string()]),
        ]
    };

    exec(&pool, &waits).await?;
    let refused = world.decide_holding(&blocked_from(payments), true).await;
    assert!(
        matches!(&refused, Err(PlatformError::NotAuthorized(why)) if why == RUNBOOK_RUN_REFUSED_MESSAGE),
        "{refused:?}"
    );
    assert_eq!(world.run().await?.0, "Waiting for Approval");
    let rejected = world.decide_holding(&blocked_from(payments), false).await;
    assert_eq!(rejected?, "Cancelled");

    // A block for another label leaves the runbook to them.
    exec(&pool, &waits).await?;
    let approved = world.decide_holding(&blocked_from(search), true).await;
    assert_eq!(approved?, "Queued");
    Ok(())
}

/// #15277: approving/rejecting records an Update audit log entry on `SecurityPlaybookRun`, nudges
/// OneUptime AI (`aiNextLookAt`) only when `aiResponseState` is active (`Working`/`WaitingForPeople`),
/// and the approval's message in a channel includes catalogue title, source,
/// evidence lines (requests + not protected + not own address), and undo instructions.
#[tokio::test]
async fn approval_records_audit_nudges_ai_and_renders_evidence_and_undo() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool.clone()).await?;

    // Set up a Block Address step waiting for approval with a matching detection outcome.
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun"
           SET "steps" = $2, "stepResults" = $3, "currentStepIndex" = 0,
               "securityPlaybookId" = NULL, "trigger" = 'OneUptime AI'
           WHERE "_id" = $1"#,
    )
    .bind(world.run)
    .bind(json!([{
        "id": "block-1",
        "action": "Block Address",
        "requiresApproval": true,
        "config": { "duration": "24h" }
    }]))
    .bind(json!([{
        "stepId": "block-1",
        "action": "Block Address",
        "status": "Waiting for Approval",
        "targets": [{
            "type": "IP Address",
            "value": "198.51.100.42",
            "reason": "Grouped On",
            "state": "Proposed"
        }]
    }]))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityDetection"
           ("_id", "version", "projectId", "securityCaseId", "source", "title", "severity",
            "fingerprint", "firstSeenAt", "lastSeenAt", "matchedEvents", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Detection Rule', 'SQLi burst', 'High', 'fp-sqli-burst', NOW(), NOW(), $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(world.project)
    .bind(world.case)
    .bind(json!({
        "outcomes": {
            "Rejected": 1,
            "Reached App": 2,
            "Errored": 1,
            "Reached Database": 0
        }
    }))
    .execute(&pool)
    .await?;

    // Give the Slack WorkspaceProjectAuthToken a botUserId and a case number, as in production.
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = '{"botUserId": "U_BOT"}'::jsonb
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
    )
    .bind(world.project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "caseNumber" = 42, "caseNumberWithPrefix" = 'SC-42' WHERE "_id" = $1"#,
    )
    .bind(world.case)
    .execute(&pool)
    .await?;

    // Add a Slack rule + mock Slack API so we verify the real chat.postMessage payload!
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", "version", "projectId", "name", "eventType", "workspaceType", "notificationRule", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Security approvals', 'Security Case', 'Slack', $3, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(world.project)
    .bind(json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "secops" }))
    .execute(&pool)
    .await?;

    let posted_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let posted_sink = Arc::clone(&posted_bodies);
    let slack_listener = TcpListener::bind("127.0.0.1:0").await?;
    let slack_base = format!("http://{}/api", slack_listener.local_addr()?);
    let slack_router = Router::new()
        .route(
            "/api/conversations.list",
            get(|| async {
                Json(json!({
                    "ok": true,
                    "channels": [{ "id": "C_SECOPS", "name": "secops" }]
                }))
            })
            .post(|| async {
                Json(json!({
                    "ok": true,
                    "channels": [{ "id": "C_SECOPS", "name": "secops" }]
                }))
            }),
        )
        .route(
            "/api/chat.postMessage",
            post(move |Json(body): Json<Value>| {
                let sink = Arc::clone(&posted_sink);
                async move {
                    sink.lock().push(body.clone());
                    Json(json!({
                        "ok": true,
                        "channel": body["channel"],
                        "ts": "1700000000.000100"
                    }))
                }
            }),
        )
        .fallback(|| async { Json(json!({ "ok": true })) });
    tokio::spawn(async move {
        let _ = axum::serve(slack_listener, slack_router).await;
    });

    // Build LiveWorkspaceMessaging with PlatformPlaybookApprovalEvidenceReader and check rendered card!
    let protected = Arc::new(ProtectedAddresses::new(
        pool.clone(),
        String::new(),
        SsrfPolicy::default(),
    ));
    let reader = Arc::new(PlatformPlaybookApprovalEvidenceReader::new(None, protected));
    let emitter = RecordingAuditEmitter::default();
    let recorded_events = Arc::clone(&emitter.events);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "playbook-approvals-test-secret".to_owned(),
            audit_emitter: Some(Arc::new(emitter)),
            ..PgServiceConfig::default()
        },
    ));
    let messaging = LiveWorkspaceMessaging::new(
        pool.clone(),
        Arc::clone(&service),
        "https://app.test".to_string(),
    )
    .with_slack_client(SlackClient::new(slack_base, false))
    .with_ssrf_policy(SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    })
    .with_approval_signing_key(ApprovalSigningKey::known(TOKEN_SIGNING_KEY))
    .with_playbook_approval_evidence(reader);

    let posted_count = messaging
        .post_playbook_approval(&PlaybookApproval {
            project_id: world.project.to_string(),
            run_id: world.run.to_string(),
            step_index: 0,
        })
        .await;
    assert_eq!(posted_count, 1, "expected Slack approval post");
    let posts = posted_bodies.lock().clone();
    assert_eq!(posts.len(), 1);
    let markdown = posts[0].to_string();
    assert!(
        markdown.contains("Block the address"),
        "expected catalogue action title in card: {markdown}"
    );
    assert!(
        markdown.contains("Asked by OneUptime AI, which is working the case."),
        "expected OneUptime AI source sentence in card: {markdown}"
    );
    assert!(
        markdown.contains(
            "4 requests behind the case: Turned away: 1, Reached the app: 2, and Errored: 1"
        ),
        "expected request outcomes evidence line in card: {markdown}"
    );
    assert!(
        markdown.contains("Nothing it acts on is on your protected list."),
        "expected not-protected evidence line in card: {markdown}"
    );
    assert!(
        markdown.contains("Not one of your addresses: `198.51.100.42`"),
        "expected not-own-address evidence line in card: {markdown}"
    );
    assert!(
        markdown
            .contains("Can be undone: each one, with *Lift the block on the address* on the case."),
        "expected undo instructions in card: {markdown}"
    );

    // Put the case in WaitingForPeople so approving nudges aiNextLookAt!
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiResponseState" = 'WaitingForPeople', "aiNextLookAt" = NULL WHERE "_id" = $1"#,
    )
    .bind(world.case)
    .execute(&pool)
    .await?;

    let (ada, project) = (world.ada.to_string(), world.project.to_string());
    let props = props_of_person_in_project(&pool, &ada, &project).await?;
    decide_step(
        &pool,
        None,
        &StepDecision {
            project_id: world.project,
            run_id: world.run,
            user_id: world.ada,
            approved: true,
            comment: "Looks malicious",
            targets: None,
            expected: None,
            from: None,
            audit: Some((service.as_ref(), &props)),
        },
    )
    .await?;

    // 1. Audit log event recorded for SecurityPlaybookRun update!
    let events = recorded_events.lock().clone();
    assert!(
        events
            .iter()
            .any(|e| e.table_name == "SecurityPlaybookRun" && e.record_id == world.run.to_string()),
        "expected Update audit event for SecurityPlaybookRun, got: {events:?}"
    );

    // 2. SecurityCase.aiNextLookAt was nudged to NOW()!
    let nudged: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "aiNextLookAt" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(world.case)
            .fetch_one(&pool)
            .await?;
    assert!(
        nudged.is_some(),
        "expected SecurityCase.aiNextLookAt to be set when aiResponseState is WaitingForPeople"
    );

    // 3. When aiResponseState is Finished, aiNextLookAt is NOT set!
    let finished_case = Uuid::new_v4();
    let finished_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase"
           ("_id", "version", "projectId", "title", "source", "caseNumber", "caseNumberWithPrefix",
            "securityCaseStatusId", "securityCasePriorityId", "aiResponseState", "aiNextLookAt",
            "createdAt", "updatedAt")
           SELECT $1, 1, $2, 'Already done', 'Manual', 99, 'SEC-99',
                  "securityCaseStatusId", "securityCasePriorityId", 'Finished', NULL, NOW(), NOW()
           FROM "SecurityCase" WHERE "_id" = $3"#,
    )
    .bind(finished_case)
    .bind(world.project)
    .bind(world.case)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun"
           ("_id", "version", "projectId", "securityCaseId", "playbookName", "trigger", "status",
            "steps", "stepResults", "currentStepIndex", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Test', 'Manual', 'Waiting for Approval', $4, $5, 0, NOW(), NOW())"#,
    )
    .bind(finished_run)
    .bind(world.project)
    .bind(finished_case)
    .bind(json!([{ "id": "b1", "action": "Block Address", "requiresApproval": true, "config": {} }]))
    .bind(json!([{ "stepId": "b1", "action": "Block Address", "status": "Waiting for Approval", "targets": [] }]))
    .execute(&pool)
    .await?;

    decide_step(
        &pool,
        None,
        &StepDecision {
            project_id: world.project,
            run_id: finished_run,
            user_id: world.ada,
            approved: false,
            comment: "",
            targets: None,
            expected: None,
            from: None,
            audit: Some((service.as_ref(), &props)),
        },
    )
    .await?;
    let still_null: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "aiNextLookAt" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(finished_case)
            .fetch_one(&pool)
            .await?;
    assert!(
        still_null.is_none(),
        "aiNextLookAt must stay NULL when aiResponseState is Finished"
    );

    Ok(())
}
