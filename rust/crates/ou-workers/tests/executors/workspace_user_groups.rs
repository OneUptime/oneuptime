//! `WorkspaceUserGroup:SyncUserGroups`, run as the worker runs it: the due
//! on-call user groups take whoever is on call - Slack is asked as Node
//! asked it (a local fake answers) - and each group's row says how it went,
//! in Node's shape, with its next look.

use crate::fixtures::{deps, run_job, TestResult};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::Uri;
use axum::response::IntoResponse;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, InteractionProps};
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_user_groups::WorkspaceUserGroupSync;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const JOB: &str = "WorkspaceUserGroup:SyncUserGroups";

/// What the fake Slack was asked: each method with its form.
type Calls = Arc<Mutex<Vec<(String, Vec<(String, String)>)>>>;

async fn fake_slack(calls: Calls) -> Result<String, Box<dyn std::error::Error>> {
    let answer = |State(calls): State<Calls>, uri: Uri, body: Bytes| async move {
        let method = uri.path().trim_start_matches("/api/").to_string();
        let form: Vec<(String, String)> = url::form_urlencoded::parse(&body)
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        calls.lock().push((method.clone(), form));
        let group = json!({ "id": "S0PAY", "name": "Payments on-call", "handle": "payments-oncall", "date_delete": 0 });
        Json(match method.as_str() {
            "usergroups.list" => json!({ "ok": true, "usergroups": [group] }),
            "users.info" => json!({ "ok": true, "user": { "id": "U0ANA" } }),
            "usergroups.users.list" => json!({ "ok": true, "users": ["U0CAROL"] }),
            "usergroups.users.update" => json!({ "ok": true, "usergroup": group }),
            _ => json!({ "ok": false, "error": "unknown_method" }),
        })
        .into_response()
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let router = Router::new().fallback(answer).with_state(calls);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(format!("http://{address}/api"))
}

/// A project with Ana on call in its Payments schedule, connected to Slack
/// unless `connected` is false, and a user group that follows the schedule.
async fn seed(
    pool: &PgPool,
    deps: &ExecutorDeps,
    connected: bool,
) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
    let (project, ana, schedule, group) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{project}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'ana@acme.test', 'Ana Silva', $2, NOW(), NOW(), 1)"#,
    )
    .bind(ana)
    .bind(format!("ana-{ana}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(ana)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
               "workspaceType", "workspaceUserId", "authToken", "miscData")
           VALUES ($1, 1, $2, $3, 'Slack', 'U0ANA', 'user-token', '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(ana)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug",
               "currentUserIdOnRoster", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Payments Primary', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(schedule)
    .bind(project)
    .bind(format!("primary-{schedule}"))
    .bind(ana)
    .execute(pool)
    .await?;
    if connected {
        let table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
        let mut row = Map::new();
        row.insert("projectId".into(), json!(project.to_string()));
        row.insert("workspaceType".into(), json!("Slack"));
        row.insert("workspaceProjectId".into(), json!("T0ACME"));
        row.insert("authToken".into(), json!("xoxb-acme"));
        row.insert("miscData".into(), json!({ "teamId": "T0ACME" }));
        deps.service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
    }
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserGroup" ("_id", "projectId", "workspaceType", "workspaceGroupId",
               "name", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Slack', 'S0PAY', 'Payments on-call', NOW(), NOW(), 1)"#,
    )
    .bind(group)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserGroupOnCallDutyPolicySchedule" ("workspaceUserGroupId", "onCallDutyPolicyScheduleId")
           VALUES ($1, $2)"#,
    )
    .bind(group)
    .bind(schedule)
    .execute(pool)
    .await?;
    Ok((group, ana))
}

async fn state_of(
    pool: &PgPool,
    group: Uuid,
) -> Result<(Value, Option<DateTime<Utc>>, Option<DateTime<Utc>>), sqlx::Error> {
    let (state, synced_at, next_sync_at): (Option<Value>, Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
        sqlx::query_as(r#"SELECT "syncState", "syncedAt", "nextSyncAt" FROM "WorkspaceUserGroup" WHERE "_id" = $1"#)
            .bind(group)
            .fetch_one(pool)
            .await?;
    Ok((state.unwrap_or(Value::Null), synced_at, next_sync_at))
}

/// The job puts whoever is on call in the group, as Slack's own
/// `usergroups.users.update`, and the row says so in Node's shape.
#[tokio::test]
async fn the_job_puts_whoever_is_on_call_in_the_slack_group() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let calls: Calls = Arc::default();
    let slack = fake_slack(Arc::clone(&calls)).await?;
    let (group, ana) = seed(&pool, &deps, true).await?;
    let engine = WorkspaceUserGroupSync::new(pool.clone(), Arc::clone(&deps.service))
        .with_slack(&SlackClient::new(slack, false));
    let deps = deps.with_workspace_user_groups(Arc::new(engine));

    let result = run_job(&deps, JOB, JobDeadline::none()).await?;

    assert_eq!(result.records_processed, 1);
    let methods: Vec<String> = calls
        .lock()
        .iter()
        .map(|(method, _)| method.clone())
        .collect();
    assert_eq!(
        methods,
        [
            "usergroups.list",
            "users.info",
            "usergroups.users.list",
            "usergroups.users.update"
        ]
    );
    let update = calls.lock()[3].1.clone();
    assert!(update.contains(&("usergroup".to_string(), "S0PAY".to_string())));
    assert!(update.contains(&("users".to_string(), "U0ANA".to_string())));
    let (state, synced_at, next_sync_at) = state_of(&pool, group).await?;
    assert_eq!(
        state["members"],
        json!([{ "userId": ana.to_string(), "workspaceUserId": "U0ANA" }])
    );
    assert_eq!(state["leftOut"], json!([]));
    assert_eq!(state["isTurnedOff"], false);
    assert_eq!(state["problem"], Value::Null);
    assert!(state["checkedAt"].is_string());
    let synced_at = synced_at.ok_or("in step: syncedAt is set")?;
    let minutes = (next_sync_at.ok_or("no next look")? - synced_at).num_minutes();
    assert_eq!(minutes, 15);

    // Checked a moment ago: not due, nothing asked.
    calls.lock().clear();
    assert_eq!(
        run_job(&deps, JOB, JobDeadline::none())
            .await?
            .records_processed,
        0
    );
    assert!(calls.lock().is_empty());
    Ok(())
}

/// With no engine of the server's, the job makes one from its stores: a
/// group of a project not connected to Slack says so, and is looked at again
/// in an hour - nothing is stamped as synced.
#[tokio::test]
async fn a_group_of_a_project_not_connected_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let (group, _) = seed(&pool, &deps, false).await?;

    assert_eq!(
        run_job(&deps, JOB, JobDeadline::none())
            .await?
            .records_processed,
        1
    );

    let (state, synced_at, next_sync_at) = state_of(&pool, group).await?;
    assert_eq!(state["problem"], "NotConnected");
    assert_eq!(state["members"], json!([]));
    assert_eq!(synced_at, None);
    let checked_at =
        DateTime::parse_from_rfc3339(state["checkedAt"].as_str().ok_or("no checkedAt")?)?;
    assert_eq!(
        (next_sync_at.ok_or("no next look")? - checked_at.with_timezone(&Utc)).num_minutes(),
        60
    );
    Ok(())
}
