//! An imported on-call policy holds its workspace announcement until its escalation rules and owner
//! teams are written (`ToolImportApplier::create_policy`, #14706), so a Slack rule filtering on
//! `On-Call Policy Owner` matches an imported owner team, opens the channel, and posts "On-Call
//! Policy Created" once.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::props::{PlanType, UserPermission, UserTenantAccessPermission};
use ou_db_pg::workspace_messaging::{WorkspaceMessaging, WorkspaceMessagingRelay};
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_domain_platform::tool_import::applier::{self, ApplyInput};
use ou_domain_platform::tool_import::types::{
    item_key, ImportedPolicy, ImportedPolicyLevel, ImportedTeam, ToolImportAction,
    ToolImportItemSummary, ToolImportOutcome, ToolImportPlan, ToolImportPlanItem,
    ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_workers::consumers::record_created_follow_up::{
    FollowUpHandlerKind, RecordCreatedFollowUpConsumer,
};
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::{ExecutorDeps, PgQueueBackend};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, Clone)]
struct SlackCall {
    path: String,
    body: Value,
}

#[derive(Debug, Default)]
struct FakeSlack {
    calls: Vec<SlackCall>,
    next: u32,
}

type SharedSlack = Arc<Mutex<FakeSlack>>;

async fn fake_slack_answer(
    State(shared): State<SharedSlack>,
    _method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(&body)
                .map(|(k, v)| (k.to_string(), json!(v)))
                .collect(),
        )
    });
    let mut state = shared.lock();
    state.calls.push(SlackCall {
        path: path.clone(),
        body: parsed.clone(),
    });
    state.next += 1;
    let next = state.next;
    match path.as_str() {
        "/api/conversations.create" => Json(json!({
            "ok": true,
            "channel": { "id": format!("C{next}"), "name": parsed["name"] }
        }))
        .into_response(),
        "/api/conversations.members" => Json(json!({
            "ok": true,
            "members": ["U_BOT"]
        }))
        .into_response(),
        "/api/chat.postMessage" => Json(json!({
            "ok": true,
            "channel": parsed["channel"],
            "ts": format!("{next}.1")
        }))
        .into_response(),
        _ => Json(json!({ "ok": true })).into_response(),
    }
}

fn post_words(body: &Value) -> String {
    let mut out = String::new();
    if let Some(text) = body["text"].as_str() {
        out.push_str(text);
        out.push('\n');
    }
    if let Some(blocks) = body["blocks"].as_array() {
        for block in blocks {
            if let Some(text) = block["text"]["text"].as_str() {
                out.push_str(text);
                out.push('\n');
            }
            if let Some(elements) = block["elements"].as_array() {
                for element in elements {
                    if let Some(text) = element["text"].as_str() {
                        out.push_str(text);
                        out.push('\n');
                    }
                }
            }
        }
    }
    out
}

#[tokio::test]
async fn imported_on_call_policy_holds_announcement_until_owner_teams_exist_and_posts_once(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgQueueBackend::new(pool.clone()).ensure_schema().await?;

    let slack = SharedSlack::default();
    let app = Router::new()
        .fallback(fake_slack_answer)
        .with_state(Arc::clone(&slack));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let relay = WorkspaceMessagingRelay::new();
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default()
            .with_postgres(pool.clone())
            .with_workspace_messaging(relay.clone())
            .with_dashboard_url(DashboardUrl::new(true, "ou.test")),
    )?;
    let incident_deps = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_workspace_messaging(relay.clone())
        .with_dashboard_url(DashboardUrl::new(true, "ou.test"));
    register_incident_hooks(&mut hooks, &incident_deps)?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "import-policy-announcement-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let engine = LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), "https://ou.test")
        .with_slack_client(SlackClient::new(format!("{base}/api"), false))
        .with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        })
        .with_topic_settle_time(Duration::ZERO);
    relay.fill(Arc::new(engine) as Arc<dyn WorkspaceMessaging>);

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Acme', 'acme')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Importer', 'importer@acme.test', $2)"#,
    )
    .bind(user_id)
    .bind(user_id.to_string())
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Payments Team', 'payments-team')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
               ("_id", "version", "projectId", "workspaceType", "authToken",
                "workspaceProjectId", "miscData")
           VALUES ($1, 1, $2, 'Slack', 'xoxb', 'T_ACME', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({ "botUserId": "U_BOT" }))
    .execute(&pool)
    .await?;

    // Rule matches ONLY when the imported owner team is already linked to the policy.
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
               ("_id", "version", "projectId", "name", "eventType", "workspaceType",
                "notificationRule")
           VALUES ($1, 1, $2, 'Payments Policies', 'On-Call Duty Policy', 'Slack', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "filterCondition": "All",
        "filters": [{
            "checkOn": "On-Call Policy Owner",
            "conditionType": "Contains Any",
            "value": [team_id.to_string()],
        }],
        "shouldCreateNewChannel": true,
    }))
    .execute(&pool)
    .await?;

    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::PagerDuty, now.to_rfc3339());
    snapshot.teams.push(ImportedTeam {
        source_id: "team-payments".to_string(),
        name: "Payments Team".to_string(),
        description: None,
        member_source_ids: Vec::new(),
        notes: Vec::new(),
    });
    snapshot.policies.push(ImportedPolicy {
        source_id: "pol-payments".to_string(),
        name: "Payments Primary".to_string(),
        description: Some("Imported from PagerDuty".to_string()),
        owner_team_source_ids: vec!["team-payments".to_string()],
        levels: vec![ImportedPolicyLevel {
            escalate_after_minutes: 15.0,
            person_source_ids: Vec::new(),
            team_source_ids: vec!["team-payments".to_string()],
            schedule_source_ids: Vec::new(),
            rotation_keys_by_schedule: BTreeMap::new(),
        }],
        repeat_times: 1,
        is_unreadable: None,
        notes: Vec::new(),
    });

    sqlx::query(
        r#"INSERT INTO "ToolImportRun"
               ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "status",
                "snapshot", "createdByUserId", "createdByActorType", "createdByActorId")
           VALUES ($1, $2, $2, 1, $3, 'PagerDuty', 'Importing', $4, $5, 'User', $5)"#,
    )
    .bind(run_id)
    .bind(now)
    .bind(project_id)
    .bind(serde_json::to_value(&snapshot)?)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let team_key = item_key(Kind::Team, "team-payments");
    let policy_key = item_key(Kind::OnCallPolicy, "pol-payments");
    let plan = ToolImportPlan {
        source: ToolImportSource::PagerDuty,
        account_name: None,
        read_at: now.to_rfc3339(),
        items: vec![
            ToolImportPlanItem {
                key: team_key.clone(),
                kind: Kind::Team,
                source_id: "team-payments".to_string(),
                name: "Payments Team".to_string(),
                action: ToolImportAction::Match,
                reason: None,
                notes: Vec::new(),
                existing_record_id: Some(team_id.to_string()),
                additional_record_ids: None,
                is_selectable: false,
                is_selected_by_default: false,
                summary: ToolImportItemSummary::default(),
                references: Vec::new(),
            },
            ToolImportPlanItem {
                key: policy_key.clone(),
                kind: Kind::OnCallPolicy,
                source_id: "pol-payments".to_string(),
                name: "Payments Primary".to_string(),
                action: ToolImportAction::Create,
                reason: None,
                notes: Vec::new(),
                existing_record_id: None,
                additional_record_ids: None,
                is_selectable: true,
                is_selected_by_default: true,
                summary: ToolImportItemSummary::default(),
                references: vec![team_key],
            },
        ],
        invite_teams: Vec::new(),
        default_invite_team_id: None,
        notes: Vec::new(),
    };

    let mut props = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );

    let report = applier::apply(ApplyInput {
        service: &service,
        pool: &pool,
        props,
        project_id: project_id.to_string(),
        run_id: run_id.to_string(),
        source: ToolImportSource::PagerDuty,
        snapshot: &snapshot,
        plan: &plan,
        selected_keys: HashSet::from([policy_key]),
        invite_team_id: None,
        is_limited_to_one_level_per_policy: false,
        subscribers_consent: false,
        can_let_subscribers_choose_resources: false,
        can_create_status_page_groups: false,
        now,
        progress: None,
    })
    .await
    .map_err(|stop| format!("apply stopped unexpectedly: {stop:?}"))?;

    let policy_item = report
        .items
        .iter()
        .find(|item| item.kind == Kind::OnCallPolicy)
        .ok_or("policy item missing from report")?;
    assert_eq!(policy_item.outcome, ToolImportOutcome::Created);
    let policy_id = policy_item
        .record_ids
        .first()
        .map(String::as_str)
        .ok_or("policy record_id missing")?;

    // Owner team and escalation rule were written before the follow-up job runs.
    let owner_teams: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "teamId" FROM "OnCallDutyPolicyOwnerTeam"
           WHERE "onCallDutyPolicyId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(owner_teams, vec![team_id]);

    let rules_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRule"
           WHERE "onCallDutyPolicyId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rules_count, 1);

    // Nothing posted to Slack before the follow-up job runs.
    assert!(
        slack
            .lock()
            .calls
            .iter()
            .all(|call| !call.path.ends_with("/chat.postMessage")),
        "nothing should be posted before RecordCreatedFollowUp runs"
    );

    // Exactly one RecordCreatedFollowUp job was enqueued for the imported policy.
    let payloads: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "payload" FROM "ou_jobs"
           WHERE "queue" = 'RecordCreatedFollowUp'
             AND "payload"->>'jobName' = 'RecordCreatedFollowUp'
             AND "payload"->'data'->>'recordId' ILIKE $1"#,
    )
    .bind(policy_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        payloads.len(),
        1,
        "expected exactly one RecordCreatedFollowUp job: {payloads:?}"
    );

    // Execute the queued RecordCreatedFollowUp job.
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache)
        .with_env(EnvSource::from_pairs([
            ("HOST", "ou.test"),
            ("HTTP_PROTOCOL", "https"),
        ]))
        .with_workspace_messaging(Arc::new(relay.clone()) as Arc<dyn WorkspaceMessaging>);
    let consumer = RecordCreatedFollowUpConsumer::new(deps, FollowUpHandlerKind::RecordCreated);
    let context = WorkerJobContext::new(
        "RecordCreatedFollowUp",
        QueueName::RecordCreatedFollowUp,
        payloads[0].clone(),
        JobDeadline::none(),
    );
    consumer
        .run(context)
        .await
        .map_err(|error| format!("{error:?}"))?;

    // Wait briefly for any async message flush, then inspect Slack calls.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let calls = slack.lock().calls.clone();
    let created_channels: Vec<_> = calls
        .iter()
        .filter(|call| call.path.ends_with("/conversations.create"))
        .collect();
    assert_eq!(
        created_channels.len(),
        1,
        "owner-team rule should match and open one channel: {calls:?}"
    );

    let posts: Vec<_> = calls
        .iter()
        .filter(|call| call.path.ends_with("/chat.postMessage"))
        .collect();
    let created_posts: Vec<_> = posts
        .iter()
        .filter(|call| {
            let text = post_words(&call.body);
            text.contains("On-Call Policy Created") && text.contains("Payments Primary")
        })
        .collect();
    assert_eq!(
        created_posts.len(),
        1,
        "On-Call Policy Created should be posted once: {posts:?}"
    );

    Ok(())
}
