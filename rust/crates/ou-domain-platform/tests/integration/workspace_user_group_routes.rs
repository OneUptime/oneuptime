//! What the on-call schedule page's user group card calls (Node's
//! `WorkspaceUserGroupAPI`), on PostgreSQL, against a local fake of Slack's
//! Web API: who may call each route, and the status codes and bodies the
//! Dashboard's `UserGroupsAPI` reads - `{ userGroups }`, `{ groups, teams }`,
//! `{ userGroup }` and `{}`.
use crate::common;
use std::sync::Arc;

use crate::common::{
    api_key_headers, member_headers, member_with_grants, outsider_headers, send, send_json,
    TestResult,
};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_db_pg::server_products::{ProductKey, ServerProductOffReason};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::*;
use ou_domain_platform::workspace_user_group_routes::{
    USER_GROUP_PERMISSION_MESSAGE, WORKSPACE_TYPE_REQUIRED,
};
use ou_notifications::model_hooks::register_model_hooks;
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_user_groups::manager::{
    NOT_FOUND_GROUP_MESSAGE, NOT_FOUND_SCHEDULE_MESSAGE,
};
use ou_notifications::workspace_user_groups::WorkspaceUserGroupSync;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

/// `UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE`.
const AUTHENTICATION_REQUIRED: &str =
    "Authentication required. Please sign in to access this resource.";

/// `CommonAPI.assertAuthenticatedProjectPrincipal` of someone not of the project.
const NOT_AUTHORIZED_FOR_PROJECT: &str = "You are not authorized to access this project's data.";

/// `DatabaseCommonInteractionPropsUtil.READ_ONLY_CREDENTIAL_MESSAGE`.
const READ_ONLY_CREDENTIAL: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";

/// What somebody is told for a group that follows only schedules they may not change.
const GROUP_OF_OTHERS: &str = "This user group follows on-call schedules that you do not have permission to change. Ask a project admin to make this change.";

const SECRET: &str = "user-group-routes-secret";

/// A Slack workspace with one user group, `S0PAY`, and Ana in it.
#[derive(Debug, Default)]
struct Slack {
    users: Vec<String>,
    date_delete: i64,
    calls: Vec<String>,
}

async fn slack_answer(State(slack): State<Arc<Mutex<Slack>>>, uri: Uri, body: Bytes) -> Response {
    let method = uri.path().trim_start_matches("/api/").to_string();
    let form: Vec<(String, String)> = url::form_urlencoded::parse(&body)
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    let field = |key: &str| {
        form.iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    };
    let mut slack = slack.lock();
    slack.calls.push(method.clone());
    let group = |slack: &Slack| {
        json!({
            "id": "S0PAY", "name": "Payments on-call", "handle": "payments-oncall",
            "user_count": slack.users.len(), "date_delete": slack.date_delete,
        })
    };
    let answer = match method.as_str() {
        "usergroups.list" => json!({ "ok": true, "usergroups": [group(&slack)] }),
        "users.lookupByEmail" if field("email") == "ana@acme.test" => {
            json!({ "ok": true, "user": { "id": "U0ANA" } })
        }
        "users.lookupByEmail" => json!({ "ok": false, "error": "users_not_found" }),
        "usergroups.users.list" => json!({ "ok": true, "users": slack.users }),
        "usergroups.users.update" => {
            slack.users = field("users").split(',').map(str::to_string).collect();
            json!({ "ok": true, "usergroup": group(&slack) })
        }
        "usergroups.enable" => {
            slack.date_delete = 0;
            json!({ "ok": true })
        }
        "usergroups.create" if field("handle") == "taken" => {
            json!({ "ok": false, "error": "handle_already_exists" })
        }
        "usergroups.create" => json!({ "ok": true, "usergroup": group(&slack) }),
        _ => json!({ "ok": false, "error": "unknown_method" }),
    };
    Json(answer).into_response()
}

struct Fixture {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    state: Arc<PlatformDomainState>,
    slack: Arc<Mutex<Slack>>,
    project: String,
    owner: String,
    schedule: Uuid,
    ana: Uuid,
}

async fn fixture() -> TestResult<Option<Fixture>> {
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
    let slack = Arc::new(Mutex::new(Slack::default()));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let router = Router::new()
        .fallback(slack_answer)
        .with_state(Arc::clone(&slack));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let engine = WorkspaceUserGroupSync::new(pool.clone(), Arc::clone(&service))
        .with_slack(&SlackClient::new(format!("http://{address}/api"), false));

    let project = Uuid::new_v4();
    let owner = Uuid::new_v4();
    let ana = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{project}"))
    .execute(&pool)
    .await?;
    for (id, name, email) in [
        (owner, "Olga Owner", "olga@acme.test"),
        (ana, "Ana Silva", "ana@acme.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(email)
        .bind(name)
        .bind(format!("user-{id}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(id)
        .execute(&pool)
        .await?;
    }
    let schedule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug",
               "currentUserIdOnRoster", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Payments Primary', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(schedule)
    .bind(project)
    .bind(format!("primary-{schedule}"))
    .bind(ana)
    .execute(&pool)
    .await?;

    let config = PlatformConfig {
        encryption_secret: SECRET.to_owned(),
        ..PlatformConfig::default()
    };
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = PlatformDomainState::with_components(
        config,
        store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    )
    .with_hooked_service(Arc::clone(&service))
    .with_workspace_user_groups(Arc::new(engine));
    Ok(Some(Fixture {
        _db: db,
        pool,
        state: Arc::new(state),
        slack,
        project: project.to_string(),
        owner: owner.to_string(),
        schedule,
        ana,
    }))
}

impl Fixture {
    fn router(&self) -> Router {
        common::router(Arc::clone(&self.state))
    }

    fn owner(&self) -> Vec<(&str, &str)> {
        member_headers(&self.owner, &self.project, "ProjectOwner")
    }

    async fn connect_slack(&self) -> TestResult {
        let service = self.state.hooked_service.clone().ok_or("no service")?;
        let table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
        let mut row = Map::new();
        row.insert("projectId".into(), json!(self.project));
        row.insert("workspaceType".into(), json!("Slack"));
        row.insert("workspaceProjectId".into(), json!("T0ACME"));
        row.insert("authToken".into(), json!("xoxb-acme"));
        row.insert("miscData".into(), json!({ "teamId": "T0ACME" }));
        service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        Ok(())
    }
}

fn thrown(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({ "error": message }))
}

#[tokio::test]
async fn each_route_refuses_whoever_node_refused() -> TestResult {
    let Some(fixture) = fixture().await? else {
        return Ok(());
    };
    let router = fixture.router();
    let schedule_path = format!("/api/workspace-user-group/schedule/{}", fixture.schedule);
    let routes: [(Method, &str); 5] = [
        (Method::GET, schedule_path.as_str()),
        (
            Method::GET,
            "/api/workspace-user-group/available?workspaceType=Slack",
        ),
        (Method::POST, "/api/workspace-user-group/connect"),
        (Method::POST, "/api/workspace-user-group/disconnect"),
        (
            Method::POST,
            "/api/workspace-user-group/sync/5a0dd5f6-1b4b-4e4e-9b8e-6f0e0f7a1c11",
        ),
    ];
    for (method, uri) in &routes {
        let nobody = send_json(&router, method.clone(), uri, &[], &json!({})).await?;
        assert_eq!(nobody.status, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(
            nobody.json()?,
            json!({ "message": AUTHENTICATION_REQUIRED }),
            "{uri}"
        );

        let stranger = Uuid::new_v4().to_string();
        let outsider = send_json(
            &router,
            method.clone(),
            uri,
            &outsider_headers(&stranger, &fixture.project),
            &json!({}),
        )
        .await?;
        assert_eq!(
            (outsider.status, outsider.json()?),
            thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_AUTHORIZED_FOR_PROJECT),
            "{uri}"
        );
    }
    // Reading the card's groups is any member's; changing them asks what creating one asks.
    let viewer = Uuid::new_v4().to_string();
    let viewer_headers = member_headers(&viewer, &fixture.project, "Viewer");
    let read = send(&router, Method::GET, &schedule_path, &viewer_headers, None).await?;
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(read.json()?, json!({ "userGroups": [] }));
    for (method, uri) in routes.iter().skip(1) {
        let refused = send_json(&router, method.clone(), uri, &viewer_headers, &json!({})).await?;
        assert_eq!(
            (refused.status, refused.json()?),
            thrown(
                StatusCode::UNPROCESSABLE_ENTITY,
                USER_GROUP_PERMISSION_MESSAGE
            ),
            "{uri}"
        );
    }
    // A read-only API key may read a schedule's groups, but not change them.
    let read_only = common::project_api_key_headers(&fixture.project, true);
    let read = send(&router, Method::GET, &schedule_path, &read_only, None).await?;
    assert_eq!(
        (read.status, read.json()?),
        (StatusCode::OK, json!({ "userGroups": [] }))
    );
    for (method, uri) in routes.iter().skip(1) {
        let refused = send_json(&router, method.clone(), uri, &read_only, &json!({})).await?;
        assert_eq!(
            (refused.status, refused.json()?),
            thrown(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY_CREDENTIAL),
            "{uri}"
        );
    }
    // While On-Call is switched off, nothing is changed in the chat.
    fixture
        .state
        .set_product_off(ProductKey::OnCall, ServerProductOffReason::SwitchedOff);
    let off = send_json(
        &router,
        Method::POST,
        "/api/workspace-user-group/connect",
        &fixture.owner(),
        &json!({ "workspaceType": "Slack" }),
    )
    .await?;
    assert_eq!(off.status, StatusCode::FORBIDDEN);
    fixture.state.clear_disabled_products();
    assert!(fixture.slack.lock().calls.is_empty());
    Ok(())
}

#[tokio::test]
async fn what_the_request_names_is_checked_as_node_checks_it() -> TestResult {
    let Some(fixture) = fixture().await? else {
        return Ok(());
    };
    let router = fixture.router();
    let owner = fixture.owner();

    let not_an_id = send(
        &router,
        Method::GET,
        "/api/workspace-user-group/schedule/not-an-id",
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        (not_an_id.status, not_an_id.json()?),
        thrown(StatusCode::BAD_REQUEST, "A valid scheduleId is required.")
    );
    let unknown = send(
        &router,
        Method::GET,
        &format!("/api/workspace-user-group/schedule/{}", Uuid::new_v4()),
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        (unknown.status, unknown.json()?),
        thrown(StatusCode::NOT_FOUND, NOT_FOUND_SCHEDULE_MESSAGE)
    );

    let mattermost = send(
        &router,
        Method::GET,
        "/api/workspace-user-group/available?workspaceType=Mattermost",
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        (mattermost.status, mattermost.json()?),
        thrown(StatusCode::BAD_REQUEST, WORKSPACE_TYPE_REQUIRED)
    );
    let not_connected = send(
        &router,
        Method::GET,
        "/api/workspace-user-group/available?workspaceType=Slack",
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        (not_connected.status, not_connected.json()?),
        thrown(StatusCode::BAD_REQUEST, "Slack is not connected to this project. Connect it in Project Settings > Workspace > Slack first.")
    );

    let disconnect = send_json(
        &router,
        Method::POST,
        "/api/workspace-user-group/disconnect",
        &owner,
        &json!({ "workspaceUserGroupId": "x" }),
    )
    .await?;
    assert_eq!(
        (disconnect.status, disconnect.json()?),
        thrown(
            StatusCode::BAD_REQUEST,
            "A valid workspaceUserGroupId is required."
        )
    );
    let no_schedule = send_json(
        &router,
        Method::POST,
        "/api/workspace-user-group/disconnect",
        &owner,
        &json!({ "workspaceUserGroupId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(
        (no_schedule.status, no_schedule.json()?),
        thrown(
            StatusCode::BAD_REQUEST,
            "A valid onCallDutyPolicyScheduleId is required."
        )
    );
    let gone = send_json(
        &router,
        Method::POST,
        &format!("/api/workspace-user-group/sync/{}", Uuid::new_v4()),
        &owner,
        &json!({}),
    )
    .await?;
    assert_eq!(
        (gone.status, gone.json()?),
        thrown(StatusCode::NOT_FOUND, NOT_FOUND_GROUP_MESSAGE)
    );

    let no_workspace = send_json(
        &router,
        Method::POST,
        "/api/workspace-user-group/connect",
        &owner,
        &json!({ "onCallDutyPolicyScheduleId": fixture.schedule.to_string() }),
    )
    .await?;
    assert_eq!(
        (no_workspace.status, no_workspace.json()?),
        thrown(StatusCode::BAD_REQUEST, WORKSPACE_TYPE_REQUIRED)
    );
    let no_schedule_picked = send_json(
        &router,
        Method::POST,
        "/api/workspace-user-group/connect",
        &owner,
        &json!({ "workspaceType": "Slack" }),
    )
    .await?;
    assert_eq!(
        (no_schedule_picked.status, no_schedule_picked.json()?),
        thrown(
            StatusCode::BAD_REQUEST,
            "Pick the on-call schedule to connect."
        )
    );

    fixture.connect_slack().await?;
    let taken = send_json(
        &router,
        Method::POST,
        "/api/workspace-user-group/connect",
        &owner,
        &json!({
            "onCallDutyPolicyScheduleId": fixture.schedule.to_string(),
            "workspaceType": "Slack",
            "newGroupName": "Payments on-call",
            "newGroupHandle": "@Taken",
        }),
    )
    .await?;
    assert_eq!(
        (taken.status, taken.json()?),
        thrown(StatusCode::BAD_REQUEST, "Slack already uses @taken for a person, a channel or another user group. Pick another handle.")
    );
    let bad_handle = send_json(
        &router,
        Method::POST,
        "/api/workspace-user-group/connect",
        &owner,
        &json!({
            "onCallDutyPolicyScheduleId": fixture.schedule.to_string(),
            "workspaceType": "Slack",
            "newGroupName": "Payments",
            "newGroupHandle": "-pay",
        }),
    )
    .await?;
    assert_eq!(
        (bad_handle.status, bad_handle.json()?),
        thrown(StatusCode::BAD_REQUEST, "Give the new user group a handle of lower-case letters, numbers and hyphens, such as payments-oncall.")
    );
    let teams = send(
        &router,
        Method::GET,
        "/api/workspace-user-group/available?workspaceType=MicrosoftTeams",
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        (teams.status, teams.json()?),
        thrown(StatusCode::BAD_REQUEST, "Microsoft Teams is not connected to this project. Connect it in Project Settings > Workspace > Microsoft Teams first.")
    );
    Ok(())
}

#[tokio::test]
async fn a_slack_group_is_offered_connected_drawn_tried_again_and_disconnected() -> TestResult {
    let Some(fixture) = fixture().await? else {
        return Ok(());
    };
    let router = fixture.router();
    let owner = fixture.owner();
    fixture.connect_slack().await?;
    fixture.slack.lock().date_delete = 1_760_400_000;

    let offered = send(
        &router,
        Method::GET,
        "/api/workspace-user-group/available?workspaceType=Slack",
        &owner,
        None,
    )
    .await?;
    assert_eq!(offered.status, StatusCode::OK);
    assert_eq!(
        offered.json()?,
        json!({
            "groups": [{
                "workspaceGroupId": "S0PAY", "name": "Payments on-call", "handle": "payments-oncall",
                "userCount": 0, "isTurnedOff": true, "workspaceUserGroupId": null, "followsScheduleNames": [],
            }],
            "teams": [],
        })
    );

    // Connecting a group Slack has turned off turns it back on, then it holds whoever is on call.
    let connected = send_json(
        &router,
        Method::POST,
        "/api/workspace-user-group/connect",
        &owner,
        &json!({
            "onCallDutyPolicyScheduleId": fixture.schedule.to_string(),
            "workspaceType": "Slack",
            "workspaceGroupId": "S0PAY",
        }),
    )
    .await?;
    assert_eq!(connected.status, StatusCode::OK);
    let view = connected.json()?["userGroup"].clone();
    let group_id = view["workspaceUserGroupId"]
        .as_str()
        .ok_or("no id")?
        .to_string();
    let ana =
        json!({ "userId": fixture.ana.to_string(), "name": "Ana Silva", "email": "ana@acme.test" });
    assert_eq!(
        view,
        json!({
            "workspaceUserGroupId": group_id,
            "workspaceType": "Slack",
            "name": "Payments on-call",
            "handle": "payments-oncall",
            "teamName": null,
            "schedules": [{ "scheduleId": fixture.schedule.to_string(), "name": "Payments Primary", "onCallNow": ana }],
            "members": [ana],
            "leftOut": [],
            "isTurnedOff": false,
            "problem": null,
            "problemDetail": null,
            "syncedAt": view["syncedAt"],
            "checkedAt": view["checkedAt"],
        })
    );
    assert!(view["syncedAt"].is_string() && view["checkedAt"].is_string());
    {
        let slack = fixture.slack.lock();
        assert_eq!(slack.users, ["U0ANA"]);
        assert_eq!(slack.date_delete, 0);
        assert!(slack.calls.contains(&"usergroups.enable".to_string()));
    }
    let created_by: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "createdByUserId" FROM "WorkspaceUserGroup" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&group_id)?)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(
        created_by.map(|id| id.to_string()),
        Some(fixture.owner.clone()),
        "written as the caller"
    );

    let card = send(
        &router,
        Method::GET,
        &format!("/api/workspace-user-group/schedule/{}", fixture.schedule),
        &owner,
        None,
    )
    .await?;
    assert_eq!(card.status, StatusCode::OK);
    assert_eq!(
        card.json()?["userGroups"][0]["workspaceUserGroupId"],
        json!(group_id)
    );

    let offered_again = send(
        &router,
        Method::GET,
        "/api/workspace-user-group/available?workspaceType=Slack",
        &owner,
        None,
    )
    .await?;
    let group = offered_again.json()?["groups"][0].clone();
    assert_eq!(group["workspaceUserGroupId"], json!(group_id));
    assert_eq!(group["followsScheduleNames"], json!(["Payments Primary"]));

    // An API key of the project presses Try again.
    let again = send_json(
        &router,
        Method::POST,
        &format!("/api/workspace-user-group/sync/{group_id}"),
        &api_key_headers(&fixture.project),
        &json!({ "onCallDutyPolicyScheduleId": fixture.schedule.to_string() }),
    )
    .await?;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.json()?["userGroup"]["members"], json!([ana]));

    let disconnected = send_json(
        &router,
        Method::POST,
        "/api/workspace-user-group/disconnect",
        &owner,
        &json!({ "workspaceUserGroupId": group_id, "onCallDutyPolicyScheduleId": fixture.schedule.to_string() }),
    )
    .await?;
    assert_eq!(
        (disconnected.status, disconnected.json()?),
        (StatusCode::OK, json!({}))
    );
    let kept: Option<Option<chrono::DateTime<chrono::Utc>>> =
        sqlx::query_scalar(r#"SELECT "deletedAt" FROM "WorkspaceUserGroup" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&group_id)?)
            .fetch_optional(&fixture.pool)
            .await?;
    assert!(
        kept.is_none_or(|deleted_at| deleted_at.is_some()),
        "its last schedule gone, OneUptime forgets it"
    );
    assert_eq!(
        fixture.slack.lock().users,
        ["U0ANA"],
        "and leaves it in Slack as it is"
    );
    let empty = send(
        &router,
        Method::GET,
        &format!("/api/workspace-user-group/schedule/{}", fixture.schedule),
        &owner,
        None,
    )
    .await?;
    assert_eq!(empty.json()?, json!({ "userGroups": [] }));
    Ok(())
}

/// Three teams' schedules, and who changes the user group that Slack has: `limited` by a role that
/// reaches Payments Primary alone, by its label, `reader` by the same role beside one that reads
/// every schedule, and `admin`, who runs the whole project.
struct Teams {
    fixture: Fixture,
    router: Router,
    /// Payments Primary, the fixture's own.
    payments: Uuid,
    /// Checkout Primary and Security Primary.
    checkout: Uuid,
    security: Uuid,
    limited: String,
    reader: String,
    admin: String,
}

impl Teams {
    async fn new() -> TestResult<Option<Self>> {
        let Some(fixture) = fixture().await? else {
            return Ok(None);
        };
        fixture.connect_slack().await?;
        let [label, checkout, security] = [(); 3].map(|()| Uuid::new_v4());
        let project = &fixture.project;
        let mut statements = vec![
            format!(
                r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                    VALUES ('{label}', 1, '{project}', 'Payments', 'payments', '#000000')"##
            ),
            format!(
                r#"INSERT INTO "OnCallDutyPolicyScheduleLabel" ("onCallDutyPolicyScheduleId", "labelId")
                   VALUES ('{}', '{label}')"#,
                fixture.schedule
            ),
        ];
        for (schedule, name) in [(checkout, "Checkout"), (security, "Security")] {
            statements.push(format!(
                r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{schedule}', 1, '{project}', '{name} Primary', '{schedule}')"#
            ));
        }
        let [limited, reader, admin] = [(); 3].map(|()| Uuid::new_v4().to_string());
        let (every, payments) = ([], [label.to_string()]);
        let changes_payments = ("OnCallMember", &payments[..]);
        for (person, grants) in [
            (&limited, vec![changes_payments]),
            (
                &reader,
                vec![("OnCallViewer", &every[..]), changes_payments],
            ),
            (&admin, vec![("ProjectAdmin", &every[..])]),
        ] {
            statements.push(format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "slug")
                   VALUES ('{person}', 1, '{person}@acme.test', '{person}')"#
            ));
            member_with_grants(person, project, &grants);
        }
        for sql in statements {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&fixture.pool)
                .await?;
        }
        Ok(Some(Self {
            router: fixture.router(),
            payments: fixture.schedule,
            checkout,
            security,
            limited,
            reader,
            admin,
            fixture,
        }))
    }

    /// What the card's route `action` answers `person`.
    async fn ask(
        &self,
        person: &str,
        action: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let uri = format!("/api/workspace-user-group/{action}");
        let headers = [
            ("authorization", common::bearer(person)),
            ("tenantid", self.fixture.project.as_str()),
        ];
        let answer = send_json(&self.router, Method::POST, &uri, &headers, &body).await?;
        Ok((answer.status, answer.json()?))
    }

    /// `person` connects Slack's group to `schedule`.
    async fn connect(&self, person: &str, schedule: Uuid) -> TestResult<(StatusCode, Value)> {
        let body = json!({
            "onCallDutyPolicyScheduleId": schedule.to_string(),
            "workspaceType": "Slack",
            "workspaceGroupId": "S0PAY",
        });
        self.ask(person, "connect", body).await
    }

    /// `person` takes `schedule` out of the group.
    async fn disconnect(&self, person: &str, schedule: Uuid) -> TestResult<(StatusCode, Value)> {
        let body = json!({
            "workspaceUserGroupId": self.group().await?.0,
            "onCallDutyPolicyScheduleId": schedule.to_string(),
        });
        self.ask(person, "disconnect", body).await
    }

    /// `person` presses Try again.
    async fn sync(&self, person: &str) -> TestResult<(StatusCode, Value)> {
        let action = format!("sync/{}", self.group().await?.0);
        self.ask(person, &action, json!({})).await
    }

    /// The group OneUptime keeps in step: its id, who changed it last, and the rest of its record.
    async fn group(&self) -> TestResult<(String, Option<String>, Value)> {
        Ok(sqlx::query_as(
            r#"SELECT g."_id"::text, g."lastModifiedByUserId"::text, to_jsonb(g) - ARRAY[
                   'updatedAt', 'version', 'nextSyncAt', 'lastModifiedAt', 'lastModifiedByUserId',
                   'lastModifiedByActorId', 'lastModifiedByActorType']
               FROM "WorkspaceUserGroup" g WHERE g."deletedAt" IS NULL"#,
        )
        .fetch_one(&self.fixture.pool)
        .await?)
    }

    /// The schedules it follows, by name: none once OneUptime forgot it.
    async fn followed(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT s."name"::text
               FROM "WorkspaceUserGroup" g
               JOIN "WorkspaceUserGroupOnCallDutyPolicySchedule" f ON f."workspaceUserGroupId" = g."_id"
               JOIN "OnCallDutyPolicySchedule" s ON s."_id" = f."onCallDutyPolicyScheduleId"
               WHERE g."deletedAt" IS NULL ORDER BY 1"#,
        )
        .fetch_all(&self.fixture.pool)
        .await?)
    }
}

/// Somebody who changes only their own team's schedules neither connects one of them to a group
/// that only other teams' schedules keep, nor takes those out of it, nor has it looked at again.
/// They are told so before Slack is asked for anything: the group, turned off there, stays so.
#[tokio::test]
async fn a_group_of_other_teams_schedules_is_refused_before_slack_is_asked() -> TestResult {
    let Some(teams) = Teams::new().await? else {
        return Ok(());
    };
    for schedule in [teams.checkout, teams.security] {
        let (status, answer) = teams.connect(&teams.admin, schedule).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let before = (teams.group().await?, teams.followed().await?);
    assert_eq!(before.1, ["Checkout Primary", "Security Primary"]);
    teams.fixture.slack.lock().date_delete = 1_760_400_000;
    teams.fixture.slack.lock().calls.clear();

    let of_others = thrown(StatusCode::UNPROCESSABLE_ENTITY, GROUP_OF_OTHERS);
    for person in [&teams.limited, &teams.reader] {
        assert_eq!(teams.connect(person, teams.payments).await?, of_others);
    }
    // Who may not read the other teams' schedules is not told that one of them has a group.
    let not_found = thrown(StatusCode::NOT_FOUND, NOT_FOUND_GROUP_MESSAGE);
    for (person, refusal) in [(&teams.limited, not_found), (&teams.reader, of_others)] {
        assert_eq!(teams.disconnect(person, teams.checkout).await?, refusal);
        assert_eq!(teams.sync(person).await?, refusal);
    }
    // Nor is one made in Slack for a schedule that is not theirs to change.
    let new_group = json!({
        "onCallDutyPolicyScheduleId": teams.checkout.to_string(),
        "workspaceType": "Slack",
        "newGroupName": "Checkout on-call",
        "newGroupHandle": "checkout-oncall",
    });
    let (status, answer) = teams.ask(&teams.reader, "connect", new_group).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");

    assert_eq!(teams.fixture.slack.lock().calls, Vec::<String>::new());
    assert_eq!((teams.group().await?, teams.followed().await?), before);

    // The last of the group's schedules is refused them as well.
    let (status, answer) = teams.disconnect(&teams.admin, teams.security).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let of_others = thrown(StatusCode::UNPROCESSABLE_ENTITY, GROUP_OF_OTHERS);
    let refused = teams.disconnect(&teams.reader, teams.checkout).await?;
    assert_eq!(refused, of_others);
    assert_eq!(teams.followed().await?, ["Checkout Primary"]);
    Ok(())
}

/// They take their own schedule out of a group that it shares with other teams', though the group
/// is out of their reach from then on. The others stay, nothing else of the group changes, and
/// the change is recorded as theirs.
#[tokio::test]
async fn a_schedule_leaves_a_shared_group_by_whoever_may_change_it() -> TestResult {
    let Some(teams) = Teams::new().await? else {
        return Ok(());
    };
    for person in [&teams.limited, &teams.reader] {
        for schedule in [teams.checkout, teams.payments, teams.security] {
            let (status, answer) = teams.connect(&teams.admin, schedule).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        let (id, _, rest) = teams.group().await?;
        assert_eq!(teams.followed().await?.len(), 3);
        let answer = teams.disconnect(person, teams.payments).await?;
        assert_eq!(answer, (StatusCode::OK, json!({})));
        let others = ["Checkout Primary", "Security Primary"];
        assert_eq!(teams.followed().await?, others);
        assert_eq!(teams.group().await?, (id, Some(person.clone()), rest));
    }
    Ok(())
}

/// A group that only their own schedule keeps is theirs to connect, to look at again and to
/// disconnect, as before.
#[tokio::test]
async fn a_group_of_their_own_is_connected_and_disconnected_as_before() -> TestResult {
    let Some(teams) = Teams::new().await? else {
        return Ok(());
    };
    for person in [&teams.limited, &teams.reader] {
        let new_group = json!({
            "onCallDutyPolicyScheduleId": teams.payments.to_string(),
            "workspaceType": "Slack",
            "newGroupName": "Payments on-call",
            "newGroupHandle": "payments-oncall",
        });
        // Picked from Slack's groups, and made there.
        for made in [None, Some(new_group)] {
            let (status, answer) = match made {
                None => teams.connect(person, teams.payments).await?,
                Some(new_group) => teams.ask(person, "connect", new_group).await?,
            };
            assert_eq!(status, StatusCode::OK, "{answer}");
            assert_eq!(teams.followed().await?, ["Payments Primary"]);
            let (status, answer) = teams.sync(person).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let answer = teams.disconnect(person, teams.payments).await?;
            assert_eq!(answer, (StatusCode::OK, json!({})));
            assert_eq!(teams.followed().await?, Vec::<String>::new());
        }
    }
    Ok(())
}

/// A project admin does all of it for every team's schedules, as before.
#[tokio::test]
async fn a_project_admin_changes_every_teams_groups_as_before() -> TestResult {
    let Some(teams) = Teams::new().await? else {
        return Ok(());
    };
    let admin = &teams.admin;
    for (schedule, followed) in [
        (teams.checkout, &["Checkout Primary"][..]),
        (teams.payments, &["Checkout Primary", "Payments Primary"]),
    ] {
        let (status, answer) = teams.connect(admin, schedule).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(teams.followed().await?, followed);
    }
    let (status, answer) = teams.sync(admin).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let answer = teams.disconnect(admin, teams.payments).await?;
    assert_eq!(answer, (StatusCode::OK, json!({})));
    assert_eq!(teams.followed().await?, ["Checkout Primary"]);
    assert_eq!(teams.group().await?.1.as_ref(), Some(admin));
    let answer = teams.disconnect(admin, teams.checkout).await?;
    assert_eq!(answer, (StatusCode::OK, json!({})));
    assert_eq!(teams.followed().await?, Vec::<String>::new());
    Ok(())
}
