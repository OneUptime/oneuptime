//! On-call user groups kept in step with who is on call (Node's
//! `WorkspaceUserGroupSync`, `SlackUserGroups` and `MicrosoftTeamsTags`), on
//! PostgreSQL, against local fakes of Slack's Web API and of Microsoft Graph,
//! the Bot Connector and Entra ID's token endpoint that answer as they do.
//! The requests OneUptime sends are pinned, and the group's row is read as
//! the schedule's card reads it: its `syncState` in Node's shape, `syncedAt`
//! and `nextSyncAt`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_notifications::model_hooks::register_model_hooks;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_user_groups::{
    request_sync_for_schedules, SyncCache, TeamsAppCredentials, WorkspaceUserGroupSync,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "user-groups-test-secret";
const SLACK_TEAM: &str = "T0ACME";
const SLACK_TOKEN: &str = "xoxb-acme-bot";
const TENANT: &str = "11111111-2222-4333-8444-555555555555";
/// The organization the server's app is registered in, which is not the project's.
const APP_TENANT: &str = "99999999-2222-4333-8444-555555555555";
const TEAM: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const THREAD: &str = "19:payments@thread.tacv2";
const GRAPH_SCOPE: &str = "https://graph.microsoft.com/.default";

// ============================================================================
// A fake Slack workspace
// ============================================================================

#[derive(Debug, Clone)]
struct SlackUser {
    id: &'static str,
    email: &'static str,
    deleted: bool,
    is_restricted: bool,
}

#[derive(Debug, Clone)]
struct SlackGroup {
    id: String,
    name: String,
    handle: String,
    users: Vec<String>,
    date_delete: i64,
}

impl SlackGroup {
    fn json(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "handle": self.handle,
            "user_count": self.users.len(), "date_delete": self.date_delete,
        })
    }
}

#[derive(Debug, Clone)]
struct SlackCall {
    method: String,
    form: Vec<(String, String)>,
    authorization: String,
    content_type: String,
}

#[derive(Debug, Default)]
struct SlackState {
    users: Vec<SlackUser>,
    groups: Vec<SlackGroup>,
    is_free_plan: bool,
    refusals: HashMap<String, String>,
    rate_limit_once: HashMap<String, u64>,
    gates: HashMap<String, Arc<Notify>>,
    calls: Vec<SlackCall>,
}

impl SlackState {
    fn methods(&self) -> Vec<String> {
        self.calls.iter().map(|call| call.method.clone()).collect()
    }

    fn forms(&self, method: &str) -> Vec<Vec<(String, String)>> {
        self.calls
            .iter()
            .filter(|call| call.method == method)
            .map(|call| call.form.clone())
            .collect()
    }

    fn group(&self, id: &str) -> Option<&SlackGroup> {
        self.groups.iter().find(|group| group.id == id)
    }
}

fn form_of(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
}

async fn slack_answer(
    State(slack): State<Arc<Mutex<SlackState>>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let method = uri.path().trim_start_matches("/api/").to_string();
    let form: Vec<(String, String)> = url::form_urlencoded::parse(&body)
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    let gate = {
        let mut slack = slack.lock();
        slack.calls.push(SlackCall {
            method: method.clone(),
            form: form.clone(),
            authorization: header("authorization"),
            content_type: header("content-type"),
        });
        slack.gates.get(&method).cloned()
    };
    if let Some(gate) = gate {
        gate.notified().await;
    }
    let field = |key: &str| {
        form.iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    };
    let mut slack = slack.lock();
    if let Some(seconds) = slack.rate_limit_once.remove(&method) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", seconds.to_string())],
            Json(json!({ "ok": false, "error": "ratelimited" })),
        )
            .into_response();
    }
    if let Some(error) = slack.refusals.get(&method) {
        return Json(json!({ "ok": false, "error": error })).into_response();
    }
    if slack.is_free_plan && method.starts_with("usergroups.") {
        return Json(json!({ "ok": false, "error": "plan_upgrade_required" })).into_response();
    }
    let user_json = |user: &SlackUser| json!({ "id": user.id, "deleted": user.deleted, "is_restricted": user.is_restricted, "is_bot": false });
    let answer = match method.as_str() {
        "usergroups.list" => {
            json!({ "ok": true, "usergroups": slack.groups.iter().map(SlackGroup::json).collect::<Vec<_>>() })
        }
        "users.info" => match slack.users.iter().find(|user| user.id == field("user")) {
            Some(user) => json!({ "ok": true, "user": user_json(user) }),
            None => json!({ "ok": false, "error": "user_not_found" }),
        },
        "users.lookupByEmail" => match slack.users.iter().find(|user| user.email == field("email"))
        {
            Some(user) => json!({ "ok": true, "user": user_json(user) }),
            None => json!({ "ok": false, "error": "users_not_found" }),
        },
        "usergroups.users.list" => match slack.group(&field("usergroup")) {
            Some(group) => json!({ "ok": true, "users": group.users }),
            None => json!({ "ok": false, "error": "no_such_subteam" }),
        },
        "usergroups.users.update" => {
            let users: Vec<String> = field("users")
                .split(',')
                .filter(|user| !user.is_empty())
                .map(str::to_string)
                .collect();
            match slack
                .groups
                .iter_mut()
                .find(|group| group.id == field("usergroup"))
            {
                Some(group) => {
                    group.users = users;
                    json!({ "ok": true, "usergroup": group.json() })
                }
                None => json!({ "ok": false, "error": "no_such_subteam" }),
            }
        }
        "usergroups.disable" | "usergroups.enable" => {
            let off = method == "usergroups.disable";
            match slack
                .groups
                .iter_mut()
                .find(|group| group.id == field("usergroup"))
            {
                Some(group) => {
                    group.date_delete = if off { 1_760_400_000 } else { 0 };
                    json!({ "ok": true, "usergroup": group.json() })
                }
                None => json!({ "ok": false, "error": "no_such_subteam" }),
            }
        }
        _ => json!({ "ok": false, "error": "unknown_method" }),
    };
    Json(answer).into_response()
}

// ============================================================================
// A fake Microsoft 365 tenant: Entra ID's tokens, the Bot Connector, Graph
// ============================================================================

#[derive(Debug, Clone)]
struct Tag {
    team: String,
    id: String,
    name: String,
    members: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
struct MsCall {
    method: String,
    path: String,
    query: String,
    body: Value,
    form: Vec<(String, String)>,
    authorization: String,
}

#[derive(Debug, Default)]
struct MsState {
    tags: Vec<Tag>,
    roster: Vec<Value>,
    refused_users: HashSet<String>,
    forbids_tags: bool,
    next_member: u32,
    calls: Vec<MsCall>,
}

impl MsState {
    fn graph(&self) -> Vec<String> {
        self.calls
            .iter()
            .filter(|call| call.path.starts_with("/v1.0/"))
            .map(|call| format!("{} {}", call.method, call.path))
            .collect()
    }

    fn tag_members(&self, id: &str) -> Vec<String> {
        self.tags
            .iter()
            .find(|tag| tag.id == id)
            .map(|tag| tag.members.iter().map(|(_, user)| user.clone()).collect())
            .unwrap_or_default()
    }
}

async fn ms_answer(
    State(ms): State<Arc<Mutex<MsState>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let form: Vec<(String, String)> = url::form_urlencoded::parse(&body)
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    let json_body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut ms = ms.lock();
    ms.calls.push(MsCall {
        method: method.to_string(),
        path: path.clone(),
        query: uri.query().unwrap_or_default().to_string(),
        body: json_body.clone(),
        form: form.clone(),
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string(),
    });
    if path.ends_with("/oauth2/v2.0/token") {
        let scope = form
            .iter()
            .find(|(key, _)| key == "scope")
            .map(|(_, value)| value.as_str())
            .unwrap_or_default();
        let token = if scope == GRAPH_SCOPE {
            "graph.token.fresh"
        } else {
            "bot.token.fresh"
        };
        return Json(json!({ "access_token": token, "expires_in": 3599, "token_type": "Bearer" }))
            .into_response();
    }
    if path.starts_with("/v3/conversations/") {
        return Json(json!({ "members": ms.roster })).into_response();
    }
    if ms.forbids_tags {
        return (
            StatusCode::FORBIDDEN,
            Json(
                json!({ "error": { "code": "Forbidden", "message": "Missing role permissions" } }),
            ),
        )
            .into_response();
    }
    let parts: Vec<&str> = path.trim_start_matches("/v1.0/teams/").split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("POST", [team, "tags"]) => {
            ms.next_member += 1;
            let id = format!("TAG-NEW-{}", ms.next_member);
            let members: Vec<(String, String)> = json_body["members"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|member| member["userId"].as_str())
                .enumerate()
                .map(|(at, user)| (format!("M-NEW-{at}"), user.to_string()))
                .collect();
            let name = json_body["displayName"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let count = members.len();
            ms.tags.push(Tag {
                team: (*team).to_string(),
                id: id.clone(),
                name: name.clone(),
                members,
            });
            (
                StatusCode::CREATED,
                Json(json!({ "id": id, "displayName": name, "memberCount": count })),
            )
                .into_response()
        }
        ("GET", [team, "tags"]) => {
            let value: Vec<Value> = ms
                .tags
                .iter()
                .filter(|tag| tag.team == *team)
                .map(|tag| json!({ "id": tag.id, "displayName": tag.name, "memberCount": tag.members.len() }))
                .collect();
            Json(json!({ "value": value })).into_response()
        }
        ("GET", [_, "tags", tag, "members"]) => match ms.tags.iter().find(|t| t.id == *tag) {
            Some(tag) => {
                let value: Vec<Value> = tag
                    .members
                    .iter()
                    .map(|(id, user)| json!({ "id": id, "userId": user }))
                    .collect();
                Json(json!({ "value": value })).into_response()
            }
            None => (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": { "code": "NotFound" } })),
            )
                .into_response(),
        },
        ("POST", [_, "tags", tag, "members"]) => {
            let user = json_body["userId"].as_str().unwrap_or_default().to_string();
            if ms.refused_users.contains(&user) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": { "code": "BadRequest" } })),
                )
                    .into_response();
            }
            ms.next_member += 1;
            let member = format!("M-{}", ms.next_member);
            let tag = tag.to_string();
            match ms.tags.iter_mut().find(|t| t.id == tag) {
                Some(found) => {
                    found.members.push((member.clone(), user.clone()));
                    (
                        StatusCode::CREATED,
                        Json(json!({ "id": member, "userId": user })),
                    )
                        .into_response()
                }
                None => (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "error": { "code": "NotFound" } })),
                )
                    .into_response(),
            }
        }
        ("DELETE", [_, "tags", tag, "members", member]) => {
            let (tag, member) = (tag.to_string(), member.to_string());
            if let Some(found) = ms.tags.iter_mut().find(|t| t.id == tag) {
                found.members.retain(|(id, _)| *id != member);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        _ => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": { "code": "NotFound" } })),
        )
            .into_response(),
    }
}

// ============================================================================
// The world: a project, its people and schedules, its connections
// ============================================================================

struct World {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    slack: Arc<Mutex<SlackState>>,
    ms: Arc<Mutex<MsState>>,
    ms_origin: String,
    project: Uuid,
    engine: Arc<WorkspaceUserGroupSync>,
}

async fn serve(router: Router) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(format!("http://{address}"))
}

async fn world() -> TestResult<Option<World>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let slack = Arc::new(Mutex::new(SlackState::default()));
    let slack_origin = serve(
        Router::new()
            .fallback(slack_answer)
            .with_state(Arc::clone(&slack)),
    )
    .await?;
    let ms = Arc::new(Mutex::new(MsState::default()));
    let ms_origin = serve(
        Router::new()
            .fallback(ms_answer)
            .with_state(Arc::clone(&ms)),
    )
    .await?;

    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{project}"))
    .execute(&pool)
    .await?;

    let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams.sign_in_origin_override = Some(ms_origin.clone());
    teams.graph_origin_override = Some(ms_origin.clone());
    teams.retry_max_attempts = 0;
    let engine = WorkspaceUserGroupSync::new(pool.clone(), Arc::clone(&service))
        .with_slack(&SlackClient::new(format!("{slack_origin}/api"), false))
        .with_teams(
            teams,
            TeamsAppCredentials {
                client_id: Some("app-client-id".into()),
                client_secret: Some("app-client-secret".into()),
                tenant_id: Some(APP_TENANT.into()),
            },
        );
    Ok(Some(World {
        _db: db,
        pool,
        service,
        slack,
        ms,
        ms_origin,
        project,
        engine: Arc::new(engine),
    }))
}

impl World {
    /// Somebody of OneUptime, a member of the project unless only invited.
    async fn person(&self, name: &str, email: &str, is_member: bool) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(email)
        .bind(name)
        .bind(format!("user-{id}"))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(id)
        .bind(is_member)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A schedule, with whoever its roster names as on call now.
    async fn schedule(&self, name: &str, on_call: Option<Uuid>) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug",
                   "currentUserIdOnRoster", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(format!("schedule-{id}"))
        .bind(on_call)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A hand-off: the roster names `on_call` now.
    async fn hand_off(&self, schedule: Uuid, on_call: Option<Uuid>) -> TestResult {
        sqlx::query(r#"UPDATE "OnCallDutyPolicySchedule" SET "currentUserIdOnRoster" = $2 WHERE "_id" = $1"#)
            .bind(schedule)
            .bind(on_call)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The project's connection to a workspace, its token encrypted as the
    /// connect flow saves it.
    async fn connect_workspace(
        &self,
        workspace_type: &str,
        workspace_project_id: &str,
        token: &str,
        misc: Value,
    ) -> TestResult {
        let table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
        let mut row = Map::new();
        row.insert("projectId".into(), json!(self.project.to_string()));
        row.insert("workspaceType".into(), json!(workspace_type));
        row.insert("workspaceProjectId".into(), json!(workspace_project_id));
        row.insert("authToken".into(), json!(token));
        row.insert("miscData".into(), misc);
        self.service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        Ok(())
    }

    async fn connect_slack(&self) -> TestResult {
        self.connect_workspace(
            "Slack",
            SLACK_TEAM,
            SLACK_TOKEN,
            json!({ "teamId": SLACK_TEAM, "teamName": "Acme" }),
        )
        .await
    }

    async fn connect_teams(&self) -> TestResult {
        let misc = json!({
            "tenantId": TENANT,
            "installedTeams": {
                THREAD: {
                    "id": THREAD, "graphTeamId": TEAM, "teamsThreadId": THREAD,
                    "name": "Payments", "serviceUrl": self.ms_origin,
                }
            }
        });
        self.connect_workspace("MicrosoftTeams", TENANT, "stale-token-without-dots", misc)
            .await
    }

    /// Somebody's own account in the workspace, connected to OneUptime.
    async fn connect_person(
        &self,
        user: Uuid,
        workspace_type: &str,
        workspace_user_id: &str,
    ) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
                   "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'user-token', '{}'::jsonb, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(user)
        .bind(workspace_type)
        .bind(workspace_user_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A group that follows `schedules`, written as the API writes it.
    async fn group(
        &self,
        workspace_type: &str,
        group_id: &str,
        team: Option<&str>,
        schedules: &[Uuid],
    ) -> TestResult<Uuid> {
        let table = find_table("WorkspaceUserGroup").ok_or("WorkspaceUserGroup")?;
        let mut row = Map::new();
        row.insert("projectId".into(), json!(self.project.to_string()));
        row.insert("workspaceType".into(), json!(workspace_type));
        row.insert("workspaceGroupId".into(), json!(group_id));
        if let Some(team) = team {
            row.insert("workspaceTeamId".into(), json!(team));
        }
        row.insert("name".into(), json!("Payments on-call"));
        row.insert(
            "onCallDutyPolicySchedules".into(),
            json!(schedules.iter().map(Uuid::to_string).collect::<Vec<_>>()),
        );
        let created = self
            .service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .ok_or("no id")?;
        Ok(Uuid::parse_str(&id)?)
    }

    async fn row(&self, group: Uuid) -> TestResult<GroupRow> {
        let row: GroupColumns = sqlx::query_as(
            r#"SELECT "syncState", "syncedAt", "nextSyncAt", "name", "handle", "workspaceGroupId"
               FROM "WorkspaceUserGroup" WHERE "_id" = $1"#,
        )
        .bind(group)
        .fetch_one(&self.pool)
        .await?;
        Ok(GroupRow {
            state: row.0.unwrap_or(Value::Null),
            synced_at: row.1,
            next_sync_at: row.2,
            name: row.3,
            handle: row.4,
            workspace_group_id: row.5,
        })
    }

    fn slack_group(&self, name: &str, handle: &str, users: &[&str]) -> String {
        let mut slack = self.slack.lock();
        let id = format!("S0{}", slack.groups.len() + 1);
        slack.groups.push(SlackGroup {
            id: id.clone(),
            name: name.into(),
            handle: handle.into(),
            users: users.iter().map(|user| (*user).to_string()).collect(),
            date_delete: 0,
        });
        id
    }
}

/// A group's row as `World::row` reads it.
type GroupColumns = (
    Option<Value>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<String>,
    Option<String>,
);

#[derive(Debug)]
struct GroupRow {
    state: Value,
    synced_at: Option<DateTime<Utc>>,
    next_sync_at: Option<DateTime<Utc>>,
    name: Option<String>,
    handle: Option<String>,
    workspace_group_id: Option<String>,
}

impl GroupRow {
    fn checked_at(&self) -> TestResult<DateTime<Utc>> {
        let text = self.state["checkedAt"].as_str().ok_or("no checkedAt")?;
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    /// Minutes from the look to the next one.
    fn minutes_to_next(&self) -> TestResult<i64> {
        let next = self.next_sync_at.ok_or("no nextSyncAt")?;
        Ok((next - self.checked_at()?).num_minutes())
    }
}

fn slack_people(slack: &Mutex<SlackState>) {
    let mut slack = slack.lock();
    for (id, email) in [
        ("U0ANA", "ana@acme.test"),
        ("U0BOB", "bob@acme.test"),
        ("U0CAROL", "carol@acme.test"),
        ("U0IVY", "ivy@acme.test"),
    ] {
        slack.users.push(SlackUser {
            id,
            email,
            deleted: false,
            is_restricted: false,
        });
    }
}

// ============================================================================
// Slack user groups
// ============================================================================

#[tokio::test]
async fn a_slack_group_holds_whoever_is_on_call_asked_of_slack_as_node_asks() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    slack_people(&world.slack);
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    world.connect_person(ana, "Slack", "U0ANA").await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    world.connect_slack().await?;
    let slack_group = world.slack_group("Payments on-call", "payments-oncall", &["U0CAROL"]);
    let group = world.group("Slack", &slack_group, None, &[primary]).await?;

    let state = world.engine.sync_now(group).await.ok_or("no state")?;

    {
        let slack = world.slack.lock();
        assert_eq!(
            slack.methods(),
            [
                "usergroups.list",
                "users.info",
                "usergroups.users.list",
                "usergroups.users.update"
            ]
        );
        assert_eq!(
            slack.forms("usergroups.list"),
            [form_of(&[
                ("include_disabled", "true"),
                ("include_count", "true"),
                ("team_id", SLACK_TEAM)
            ])]
        );
        assert_eq!(slack.forms("users.info"), [form_of(&[("user", "U0ANA")])]);
        assert_eq!(
            slack.forms("usergroups.users.list"),
            [form_of(&[
                ("usergroup", &slack_group),
                ("include_disabled", "true"),
                ("team_id", SLACK_TEAM)
            ])]
        );
        assert_eq!(
            slack.forms("usergroups.users.update"),
            [form_of(&[
                ("usergroup", &slack_group),
                ("users", "U0ANA"),
                ("include_count", "true"),
                ("team_id", SLACK_TEAM)
            ])]
        );
        for call in &slack.calls {
            assert_eq!(call.authorization, format!("Bearer {SLACK_TOKEN}"));
            assert_eq!(call.content_type, "application/x-www-form-urlencoded");
        }
        assert_eq!(
            slack.group(&slack_group).map(|g| g.users.clone()),
            Some(vec!["U0ANA".to_string()])
        );
    }

    let row = world.row(group).await?;
    assert_eq!(
        row.state,
        json!({
            "members": [{ "userId": ana.to_string(), "workspaceUserId": "U0ANA" }],
            "leftOut": [],
            "isTurnedOff": false,
            "problem": null,
            "checkedAt": row.state["checkedAt"],
        })
    );
    assert_eq!(state.members.len(), 1);
    assert_eq!(
        row.synced_at.map(|at| at.timestamp_millis()),
        Some(row.checked_at()?.timestamp_millis())
    );
    assert_eq!(row.minutes_to_next()?, 15);
    assert_eq!(
        row.handle.as_deref(),
        Some("payments-oncall"),
        "the handle Slack gives is kept"
    );
    Ok(())
}

#[tokio::test]
async fn the_job_round_shares_the_workspaces_groups_and_finds_people_by_email_but_never_the_invited(
) -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    slack_people(&world.slack);
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    let bob = world.person("Bob Lee", "bob@acme.test", true).await?;
    let ivy = world.person("Ivy Hart", "ivy@acme.test", false).await?;
    world.connect_person(ana, "Slack", "U0ANA").await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    let secondary = world.schedule("Payments Secondary", Some(bob)).await?;
    let invited = world.schedule("Payments Trainee", Some(ivy)).await?;
    world.connect_slack().await?;
    let payments = world.slack_group("Payments on-call", "payments-oncall", &[]);
    let database = world.slack_group("Database on-call", "db-oncall", &[]);
    let later = world.slack_group("Later on-call", "later-oncall", &[]);
    let first = world.group("Slack", &payments, None, &[primary]).await?;
    let second = world
        .group("Slack", &database, None, &[secondary, invited])
        .await?;
    let not_due = world.group("Slack", &later, None, &[primary]).await?;
    sqlx::query(r#"UPDATE "WorkspaceUserGroup" SET "nextSyncAt" = NOW() + INTERVAL '10 minutes' WHERE "_id" = $1"#)
        .bind(not_due)
        .execute(&world.pool)
        .await?;

    let looked = world.engine.sync_due_groups(100, &|| false).await?;

    assert_eq!(looked, 2);
    {
        let slack = world.slack.lock();
        assert_eq!(
            slack.forms("usergroups.list").len(),
            1,
            "one round reads the workspace's groups once"
        );
        assert_eq!(
            slack.forms("users.lookupByEmail"),
            [form_of(&[("email", "bob@acme.test")])]
        );
        assert!(
            !format!("{:?}", slack.calls).contains("ivy@acme.test"),
            "the invited are never asked for"
        );
        assert_eq!(
            slack.group(&payments).map(|g| g.users.clone()),
            Some(vec!["U0ANA".to_string()])
        );
        assert_eq!(
            slack.group(&database).map(|g| g.users.clone()),
            Some(vec!["U0BOB".to_string()])
        );
        assert_eq!(slack.group(&later).map(|g| g.users.len()), Some(0));
    }
    assert_eq!(world.row(second).await?.state["leftOut"], json!([]));
    assert_eq!(
        world.row(first).await?.state["members"][0]["workspaceUserId"],
        "U0ANA"
    );
    assert!(world.row(not_due).await?.state.is_null());
    Ok(())
}

#[tokio::test]
async fn nobody_on_call_turns_the_group_off_and_somebody_on_call_turns_it_back_on() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    slack_people(&world.slack);
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    let bob = world.person("Bob Lee", "bob@acme.test", true).await?;
    world.connect_person(ana, "Slack", "U0ANA").await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    world.connect_slack().await?;
    let slack_group = world.slack_group("Payments on-call", "payments-oncall", &[]);
    let group = world.group("Slack", &slack_group, None, &[primary]).await?;
    world.engine.sync_now(group).await;

    world.hand_off(primary, None).await?;
    world.slack.lock().calls.clear();
    world.engine.sync_now(group).await;
    {
        let slack = world.slack.lock();
        assert_eq!(slack.methods(), ["usergroups.list", "usergroups.disable"]);
        assert_eq!(
            slack.forms("usergroups.disable"),
            [form_of(&[
                ("usergroup", &slack_group),
                ("team_id", SLACK_TEAM)
            ])]
        );
        assert!(slack.group(&slack_group).is_some_and(|g| g.date_delete > 0));
    }
    let off = world.row(group).await?;
    assert_eq!(off.state["isTurnedOff"], true);
    assert_eq!(off.state["members"], json!([]));
    assert_eq!(off.state["problem"], Value::Null);
    assert_eq!(off.minutes_to_next()?, 15);

    // Still nobody: left off, and Slack is asked nothing more.
    world.slack.lock().calls.clear();
    world.engine.sync_now(group).await;
    assert_eq!(world.slack.lock().methods(), ["usergroups.list"]);

    world.hand_off(primary, Some(bob)).await?;
    world.slack.lock().calls.clear();
    world.engine.sync_now(group).await;
    {
        let slack = world.slack.lock();
        assert_eq!(
            slack.methods(),
            [
                "usergroups.list",
                "users.lookupByEmail",
                "usergroups.enable",
                "usergroups.users.list",
                "usergroups.users.update"
            ]
        );
        assert!(slack
            .group(&slack_group)
            .is_some_and(|g| g.date_delete == 0 && g.users == ["U0BOB"]));
    }
    assert_eq!(world.row(group).await?.state["isTurnedOff"], false);
    Ok(())
}

#[tokio::test]
async fn slacks_refusals_are_kept_in_nodes_words_and_tried_again_when_due() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    slack_people(&world.slack);
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    let bob = world.person("Bob Lee", "bob@acme.test", true).await?;
    world.connect_person(ana, "Slack", "U0ANA").await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    world.connect_slack().await?;
    let slack_group = world.slack_group("Payments on-call", "payments-oncall", &[]);
    let group = world.group("Slack", &slack_group, None, &[primary]).await?;

    // A free Slack plan: user groups need a paid one; looked at again in an hour.
    world.slack.lock().is_free_plan = true;
    world.engine.sync_now(group).await;
    let refused = world.row(group).await?;
    assert_eq!(refused.state["problem"], "PaidPlanNeeded");
    assert_eq!(refused.state["problemDetail"], "plan_upgrade_required");
    assert_eq!(refused.synced_at, None);
    assert_eq!(refused.minutes_to_next()?, 60);

    // Fixed: in step, the problem gone.
    world.slack.lock().is_free_plan = false;
    world.engine.sync_now(group).await;
    let fixed = world.row(group).await?;
    assert_eq!(fixed.state["problem"], Value::Null);
    assert!(fixed.state.get("problemDetail").is_none());

    // Slack limits the rate: the group kept as it was, looked at again when Slack says.
    world.hand_off(primary, Some(bob)).await?;
    world
        .slack
        .lock()
        .rate_limit_once
        .insert("usergroups.users.update".into(), 300);
    world.engine.sync_now(group).await;
    let limited = world.row(group).await?;
    assert_eq!(limited.state["problem"], "Unavailable");
    assert_eq!(limited.state["problemDetail"], "usergroups.users.update");
    assert_eq!(
        limited.state["members"],
        json!([{ "userId": ana.to_string(), "workspaceUserId": "U0ANA" }])
    );
    assert_eq!(limited.minutes_to_next()?, 5);
    assert_eq!(
        limited.synced_at, fixed.synced_at,
        "not in step: syncedAt stays"
    );

    // Only owners and admins may change user groups.
    world
        .slack
        .lock()
        .refusals
        .insert("usergroups.users.update".into(), "permission_denied".into());
    world.engine.sync_now(group).await;
    let admins_only = world.row(group).await?;
    assert_eq!(admins_only.state["problem"], "AdminsOnly");
    assert_eq!(admins_only.state["problemDetail"], "permission_denied");
    Ok(())
}

#[tokio::test]
async fn a_project_not_connected_asks_slack_nothing_and_a_gone_group_says_so() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    slack_people(&world.slack);
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    let group = world.group("Slack", "S0GONE", None, &[primary]).await?;

    world.engine.sync_now(group).await;
    let not_connected = world.row(group).await?;
    assert_eq!(not_connected.state["problem"], "NotConnected");
    assert_eq!(not_connected.minutes_to_next()?, 60);
    assert!(world.slack.lock().calls.is_empty());

    world.connect_slack().await?;
    world.engine.sync_now(group).await;
    assert_eq!(world.row(group).await?.state["problem"], "Gone");
    assert_eq!(world.slack.lock().methods(), ["usergroups.list"]);
    Ok(())
}

#[tokio::test]
async fn a_group_whose_last_schedule_is_deleted_is_forgotten_and_left_in_slack() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    slack_people(&world.slack);
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    world.connect_slack().await?;
    let slack_group = world.slack_group("Payments on-call", "payments-oncall", &["U0CAROL"]);
    let group = world.group("Slack", &slack_group, None, &[primary]).await?;
    sqlx::query(r#"UPDATE "WorkspaceUserGroup" SET "nextSyncAt" = NOW() + INTERVAL '10 minutes' WHERE "_id" = $1"#)
        .bind(group)
        .execute(&world.pool)
        .await?;

    // The schedule's roster changes: the group is due now.
    assert_eq!(request_sync_for_schedules(&world.pool, &[primary]).await, 1);
    let due = world.row(group).await?;
    assert!(due.next_sync_at.is_some_and(|at| at <= Utc::now()));

    sqlx::query(r#"UPDATE "OnCallDutyPolicySchedule" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(primary)
        .execute(&world.pool)
        .await?;
    assert_eq!(world.engine.sync_due_groups(100, &|| false).await?, 1);

    let kept: Option<Option<DateTime<Utc>>> =
        sqlx::query_scalar(r#"SELECT "deletedAt" FROM "WorkspaceUserGroup" WHERE "_id" = $1"#)
            .bind(group)
            .fetch_optional(&world.pool)
            .await?;
    assert!(
        kept.is_none_or(|deleted_at| deleted_at.is_some()),
        "OneUptime stops keeping it in step: its record is deleted"
    );
    let slack = world.slack.lock();
    assert!(slack.calls.is_empty(), "Slack is asked nothing");
    assert_eq!(
        slack.group(&slack_group).map(|g| g.users.clone()),
        Some(vec!["U0CAROL".to_string()])
    );
    Ok(())
}

#[tokio::test]
async fn syncs_of_one_group_never_overlap_and_a_request_while_one_runs_runs_once_more() -> TestResult
{
    let Some(world) = world().await? else {
        return Ok(());
    };
    slack_people(&world.slack);
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    let bob = world.person("Bob Lee", "bob@acme.test", true).await?;
    world.connect_person(ana, "Slack", "U0ANA").await?;
    world.connect_person(bob, "Slack", "U0BOB").await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    world.connect_slack().await?;
    let slack_group = world.slack_group("Payments on-call", "payments-oncall", &[]);
    let group = world.group("Slack", &slack_group, None, &[primary]).await?;
    let gate = Arc::new(Notify::new());
    world
        .slack
        .lock()
        .gates
        .insert("usergroups.users.update".into(), Arc::clone(&gate));

    let engine = Arc::clone(&world.engine);
    let first = tokio::spawn(async move {
        let mut cache = SyncCache::default();
        engine.request_sync(&[group], &mut cache).await;
    });
    for _ in 0..200 {
        if world
            .slack
            .lock()
            .methods()
            .contains(&"usergroups.users.update".to_string())
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    world.hand_off(primary, Some(bob)).await?;
    let (second_engine, third_engine) = (Arc::clone(&world.engine), Arc::clone(&world.engine));
    let second = tokio::spawn(async move { second_engine.sync_now(group).await });
    let third = tokio::spawn(async move { third_engine.sync_now(group).await });
    tokio::time::sleep(std::time::Duration::from_millis(1_000)).await;
    world.slack.lock().gates.clear();
    gate.notify_one();
    first.await?;
    let (second, third) = (second.await?, third.await?);

    {
        let slack = world.slack.lock();
        let updates: Vec<String> = slack
            .forms("usergroups.users.update")
            .iter()
            .filter_map(|form| {
                form.iter()
                    .find(|(key, _)| key == "users")
                    .map(|(_, users)| users.clone())
            })
            .collect();
        assert_eq!(
            updates,
            ["U0ANA", "U0BOB"],
            "the first run, then one more for both requests"
        );
        assert_eq!(
            slack.forms("usergroups.list").len(),
            1,
            "the chain shares what it read"
        );
    }
    for state in [second, third] {
        assert_eq!(
            state
                .map(|state| state.members[0].workspace_user_id.clone())
                .as_deref(),
            Some("U0BOB")
        );
    }
    Ok(())
}

// ============================================================================
// Microsoft Teams tags
// ============================================================================

fn roster_member(aad: &str, email: &str, upn: &str) -> Value {
    json!({ "id": format!("29:{aad}"), "aadObjectId": aad, "email": email, "userPrincipalName": upn, "name": aad })
}

#[tokio::test]
async fn a_teams_tag_holds_whoever_is_on_call_asked_of_graph_as_node_asks() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    let bob = world.person("Bob Lee", "Bob@Acme.test", true).await?;
    world
        .connect_person(ana, "MicrosoftTeams", "AAD-ANA")
        .await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    let secondary = world.schedule("Payments Secondary", Some(bob)).await?;
    world.connect_teams().await?;
    {
        let mut ms = world.ms.lock();
        ms.roster = vec![
            roster_member("AAD-ANA", "ana@acme.test", "ana@acme.test"),
            roster_member("AAD-BOB", "bob@acme.test", "bob@acme.test"),
            roster_member("AAD-CAROL", "", "carol@acme.test"),
        ];
        ms.tags.push(Tag {
            team: TEAM.into(),
            id: "TAG-1".into(),
            name: "Payments on-call".into(),
            members: vec![("M-CAROL".into(), "AAD-CAROL".into())],
        });
    }
    let group = world
        .group("MicrosoftTeams", "TAG-1", Some(TEAM), &[primary, secondary])
        .await?;

    world.engine.sync_now(group).await;

    {
        let ms = world.ms.lock();
        assert_eq!(
            ms.graph(),
            [
                format!("GET /v1.0/teams/{TEAM}/tags"),
                format!("GET /v1.0/teams/{TEAM}/tags/TAG-1/members"),
                format!("POST /v1.0/teams/{TEAM}/tags/TAG-1/members"),
                format!("POST /v1.0/teams/{TEAM}/tags/TAG-1/members"),
                format!("DELETE /v1.0/teams/{TEAM}/tags/TAG-1/members/M-CAROL"),
            ]
        );
        let adds: Vec<Value> = ms
            .calls
            .iter()
            .filter(|call| call.method == "POST" && call.path.ends_with("/members"))
            .map(|call| call.body.clone())
            .collect();
        assert_eq!(
            adds,
            [
                json!({ "userId": "AAD-ANA" }),
                json!({ "userId": "AAD-BOB" })
            ]
        );
        for call in ms
            .calls
            .iter()
            .filter(|call| call.path.starts_with("/v1.0/"))
        {
            assert_eq!(call.authorization, "Bearer graph.token.fresh");
        }
        let graph_token_asks: Vec<&MsCall> = ms
            .calls
            .iter()
            .filter(|call| {
                call.path == format!("/{TENANT}/oauth2/v2.0/token")
                    && call.form.contains(&("scope".into(), GRAPH_SCOPE.into()))
            })
            .collect();
        assert_eq!(graph_token_asks.len(), 1);
        assert!(graph_token_asks[0]
            .form
            .contains(&("grant_type".into(), "client_credentials".into())));
        let bot_scope = "https://api.botframework.com/.default";
        let bot_token_asks: Vec<&str> = ms
            .calls
            .iter()
            .filter(|call| call.form.contains(&("scope".into(), bot_scope.into())))
            .map(|call| call.path.as_str())
            .collect();
        assert_eq!(bot_token_asks, [format!("/{APP_TENANT}/oauth2/v2.0/token")]);
        let roster_reads: Vec<&MsCall> = ms
            .calls
            .iter()
            .filter(|call| call.path.starts_with("/v3/conversations/"))
            .collect();
        assert_eq!(roster_reads.len(), 1);
        assert_eq!(
            roster_reads[0].path,
            "/v3/conversations/19%3Apayments%40thread.tacv2/pagedmembers"
        );
        assert_eq!(roster_reads[0].query, "pageSize=500");
        assert_eq!(roster_reads[0].authorization, "Bearer bot.token.fresh");
        let mut members = ms.tag_members("TAG-1");
        members.sort();
        assert_eq!(members, ["AAD-ANA", "AAD-BOB"]);
    }

    let row = world.row(group).await?;
    assert_eq!(
        row.state["members"],
        json!([
            { "userId": ana.to_string(), "workspaceUserId": "AAD-ANA" },
            { "userId": bob.to_string(), "workspaceUserId": "AAD-BOB" },
        ])
    );
    assert_eq!(row.state["isTurnedOff"], false);
    assert_eq!(row.minutes_to_next()?, 15);
    assert!(row.synced_at.is_some());

    // The refreshed Graph token is kept on the connection, encrypted, with when it runs out.
    let (stored, expires_at): (String, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "authToken", "authTokenExpiresAt" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams'"#,
    )
    .bind(world.project)
    .fetch_one(&world.pool)
    .await?;
    assert_ne!(stored, "graph.token.fresh", "kept encrypted");
    assert!(expires_at.is_some_and(|at| at > Utc::now() + Duration::minutes(50)));
    let auth = world
        .engine
        .project_auth(
            &world.project.to_string(),
            ou_notifications::workspace_user_groups::GroupWorkspace::MicrosoftTeams,
        )
        .await?
        .ok_or("no connection")?;
    assert_eq!(auth.auth_token, "graph.token.fresh");

    // Nothing changed: nothing is written, and the kept token is used.
    world.ms.lock().calls.clear();
    world.engine.sync_now(group).await;
    let ms = world.ms.lock();
    assert!(ms.graph().iter().all(|call| call.starts_with("GET ")));
    assert!(!ms
        .calls
        .iter()
        .any(|call| call.form.contains(&("scope".into(), GRAPH_SCOPE.into()))));
    Ok(())
}

#[tokio::test]
async fn nobody_on_call_empties_a_tag_and_a_tag_teams_deleted_is_made_again() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    let dave = world.person("Dave Kim", "dave@acme.test", true).await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    let secondary = world.schedule("Payments Secondary", Some(dave)).await?;
    world.connect_teams().await?;
    {
        let mut ms = world.ms.lock();
        ms.roster = vec![roster_member("AAD-ANA", "ana@acme.test", "ana@acme.test")];
        ms.tags.push(Tag {
            team: TEAM.into(),
            id: "TAG-1".into(),
            name: "Payments on-call".into(),
            members: vec![],
        });
    }
    let group = world
        .group("MicrosoftTeams", "TAG-1", Some(TEAM), &[primary, secondary])
        .await?;
    world.engine.sync_now(group).await;
    let first = world.row(group).await?;
    assert_eq!(
        first.state["leftOut"],
        json!([{ "userId": dave.to_string(), "reason": "NotInTeam" }])
    );

    world.hand_off(primary, None).await?;
    world.engine.sync_now(group).await;
    assert!(
        world.ms.lock().tag_members("TAG-1").is_empty(),
        "everybody is taken out"
    );
    assert_eq!(world.row(group).await?.state["isTurnedOff"], true);

    // Teams deletes the tag left empty; somebody is on call again.
    world.ms.lock().tags.clear();
    world.hand_off(primary, Some(ana)).await?;
    world.engine.sync_now(group).await;
    {
        let ms = world.ms.lock();
        let made = ms
            .calls
            .iter()
            .find(|call| call.method == "POST" && call.path == format!("/v1.0/teams/{TEAM}/tags"))
            .map(|call| call.body.clone())
            .ok_or("no tag made")?;
        assert_eq!(
            made,
            json!({
                "displayName": "Payments on-call",
                "description": "Whoever is on call right now. OneUptime keeps this tag up to date.",
                "members": [{ "userId": "AAD-ANA" }],
            })
        );
    }
    let remade = world.row(group).await?;
    assert_ne!(
        remade.workspace_group_id.as_deref(),
        Some("TAG-1"),
        "the new tag's id is kept"
    );
    assert_eq!(remade.state["isTurnedOff"], false);
    assert_eq!(remade.name.as_deref(), Some("Payments on-call"));
    Ok(())
}

#[tokio::test]
async fn tags_not_allowed_in_the_tenant_say_so_and_a_tag_somebody_deleted_is_gone() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    world.connect_teams().await?;
    world.ms.lock().roster = vec![roster_member("AAD-ANA", "ana@acme.test", "ana@acme.test")];
    let group = world
        .group("MicrosoftTeams", "TAG-1", Some(TEAM), &[primary])
        .await?;

    world.ms.lock().forbids_tags = true;
    world.engine.sync_now(group).await;
    let forbidden = world.row(group).await?;
    assert_eq!(forbidden.state["problem"], "MissingPermission");
    assert_eq!(forbidden.state["problemDetail"], "Forbidden");
    assert_eq!(forbidden.minutes_to_next()?, 60);

    world.ms.lock().forbids_tags = false;
    world.engine.sync_now(group).await;
    assert_eq!(
        world.row(group).await?.state["problem"],
        "Gone",
        "one OneUptime did not empty is not made again"
    );
    assert!(!world
        .ms
        .lock()
        .calls
        .iter()
        .any(|call| call.method == "POST" && call.path.starts_with("/v1.0/")));
    Ok(())
}

#[tokio::test]
async fn changing_the_schedules_a_group_follows_makes_it_due_and_none_is_refused() -> TestResult {
    let Some(world) = world().await? else {
        return Ok(());
    };
    let ana = world.person("Ana Silva", "ana@acme.test", true).await?;
    let primary = world.schedule("Payments Primary", Some(ana)).await?;
    let secondary = world.schedule("Payments Secondary", None).await?;
    let group = world.group("Slack", "S0PAY", None, &[primary]).await?;
    sqlx::query(r#"UPDATE "WorkspaceUserGroup" SET "nextSyncAt" = NOW() + INTERVAL '10 minutes' WHERE "_id" = $1"#)
        .bind(group)
        .execute(&world.pool)
        .await?;
    let table = find_table("WorkspaceUserGroup").ok_or("WorkspaceUserGroup")?;

    let mut none = Map::new();
    none.insert("onCallDutyPolicySchedules".into(), json!([]));
    for (own_name, name) in [(None, "OneUptime"), (Some("Acme Ops"), "Acme Ops")] {
        ou_notifications::set_installation_brand(Arc::new(move || {
            ou_notifications::InstallationBrand {
                product_name: own_name.map(str::to_owned),
                ..Default::default()
            }
        }));
        let refused = world
            .service
            .update_one_by_id(table, group, none.clone(), None, &InteractionProps::root())
            .await;
        assert_eq!(
            refused.err().map(|err| err.to_string()),
            Some(format!("A user group follows at least one on-call schedule. To stop {name} from updating it, delete it instead."))
        );
    }

    let mut both = Map::new();
    both.insert(
        "onCallDutyPolicySchedules".into(),
        json!([primary.to_string(), secondary.to_string()]),
    );
    world
        .service
        .update_one_by_id(table, group, both, None, &InteractionProps::root())
        .await?;
    let row = world.row(group).await?;
    assert!(
        row.next_sync_at.is_some_and(|at| at <= Utc::now()),
        "due at once"
    );
    let followed: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "WorkspaceUserGroupOnCallDutyPolicySchedule" WHERE "workspaceUserGroupId" = $1"#,
    )
    .bind(group)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(followed, 2);
    Ok(())
}
